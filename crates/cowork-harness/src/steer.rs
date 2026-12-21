use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cowork_config::sync::Mutex;
use cowork_inference::ContentBlock;
use cowork_protocol::{JsonRpcLiteError, SessionSteerAcceptedNotification, error_codes};
use cowork_providers::codex_app_server::{
    CodexAppServerClient, CodexTurnObserver, CodexTurnSteerParams, codex_steer_input,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::interactions::HarnessEventSink;

#[derive(Debug, Clone)]
pub struct SteerEntry {
    pub request_id: String,
    pub text: String,
    pub client_message_id: Option<String>,
    /// Materialized user content (text + attachment media). Empty means plain `text`.
    pub content: Vec<ContentBlock>,
    /// The live native Codex turn accepted this steer via `turn/steer`, so the provider has
    /// already consumed it: the harness only records it in history and must not resubmit it.
    pub delivered_natively: bool,
}

#[derive(Debug, Clone)]
struct SteerIdempotencyRecord {
    client_message_id: String,
    dedupe_key: String,
    request_id: String,
}

struct ActiveCodexBinding {
    client: Arc<CodexAppServerClient>,
    codex_thread_id: String,
    codex_turn_id: Option<String>,
}

/// Pending steers plus the admission flag, guarded by one lock so "admission open? → enqueue"
/// is atomic with respect to [`SteerCoordinator::close_admission`]: once closure returns, no
/// enqueue can still succeed, and every enqueue that did succeed is visible to the final drain.
#[derive(Default)]
struct SteerQueue {
    entries: VecDeque<SteerEntry>,
    /// Steer request IDs whose native Codex `turn/steer` RPC is still in flight.
    native_in_flight_ids: HashSet<String>,
    /// Set once the turn stops admitting steers (it is settling); later `turn/steer` requests are
    /// rejected instead of being queued where nothing would ever drain them.
    admission_closed: bool,
}

/// Default bounded wait for in-flight native Codex `turn/steer` RPCs to settle. Exceeds
/// `CodexAppServerClient`'s 30s RPC timeout so slow native steers resolve before settlement.
const DEFAULT_NATIVE_SETTLEMENT_TIMEOUT: Duration = Duration::from_secs(35);

struct InFlightSteerGuard {
    queue: Arc<Mutex<SteerQueue>>,
    in_flight: Arc<AtomicUsize>,
    settled: Arc<tokio::sync::Notify>,
    steer_req_id: Option<String>,
}

impl InFlightSteerGuard {
    fn finish(mut self, accepted: bool) {
        if let Some(req_id) = self.steer_req_id.take() {
            {
                let mut q = self.queue.lock();
                if accepted && let Some(e) = q.entries.iter_mut().find(|e| e.request_id == req_id) {
                    e.delivered_natively = true;
                }
                q.native_in_flight_ids.remove(&req_id);
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.settled.notify_waiters();
        }
    }
}

impl Drop for InFlightSteerGuard {
    fn drop(&mut self) {
        if let Some(req_id) = self.steer_req_id.take() {
            self.queue.lock().native_in_flight_ids.remove(&req_id);
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.settled.notify_waiters();
        }
    }
}

pub struct SteerCoordinator {
    thread_id: String,
    turn_id: String,
    sink: Arc<dyn HarnessEventSink>,
    queue: Arc<Mutex<SteerQueue>>,
    /// Native Codex `turn/steer` requests still awaiting a response.
    native_in_flight: Arc<AtomicUsize>,
    native_settled: Arc<tokio::sync::Notify>,
    native_settlement_timeout: Duration,
    idempotency: Mutex<VecDeque<SteerIdempotencyRecord>>,
    codex_binding: Mutex<Option<ActiveCodexBinding>>,
    pending: tokio::sync::Notify,
}

/// Rejection message for steers still queued when a turn is interrupted.
pub const STEER_REJECTED_INTERRUPTED: &str =
    "Turn was interrupted before pending steers could be accepted.";
/// Rejection message for steers still queued when a turn exhausts its step budget.
pub const STEER_REJECTED_MAX_STEPS: &str =
    "Active turn reached its max step budget and can no longer accept steering.";
/// Rejection message for steers still queued when a turn ends for any other reason.
pub const STEER_REJECTED_TURN_ENDED: &str =
    "Active turn ended before pending steers could be accepted.";

impl SteerCoordinator {
    pub fn new(
        thread_id: impl Into<String>,
        turn_id: impl Into<String>,
        sink: Arc<dyn HarnessEventSink>,
        _reserved: Option<()>,
    ) -> Self {
        Self {
            thread_id: thread_id.into(),
            turn_id: turn_id.into(),
            sink,
            queue: Arc::new(Mutex::new(SteerQueue::default())),
            native_in_flight: Arc::new(AtomicUsize::new(0)),
            native_settled: Arc::new(tokio::sync::Notify::new()),
            native_settlement_timeout: DEFAULT_NATIVE_SETTLEMENT_TIMEOUT,
            idempotency: Mutex::new(VecDeque::new()),
            codex_binding: Mutex::new(None),
            pending: tokio::sync::Notify::new(),
        }
    }

    #[doc(hidden)]
    pub fn with_native_settlement_timeout_for_tests(mut self, timeout: Duration) -> Self {
        self.native_settlement_timeout = timeout;
        self
    }

    pub fn turn_id(&self) -> &str {
        &self.turn_id
    }

    pub fn enqueue_steer(
        &self,
        text: String,
        client_message_id: Option<String>,
    ) -> Result<Value, JsonRpcLiteError> {
        self.enqueue_steer_with_content(text, Vec::new(), None, client_message_id)
    }

    /// Enqueues a steer whose user message carries structured `content` (e.g. materialized
    /// attachments). `dedupe_key` identifies the raw payload for `clientMessageId` replay checks
    /// (defaults to the trimmed text).
    pub fn enqueue_steer_with_content(
        &self,
        text: String,
        content: Vec<ContentBlock>,
        dedupe_key: Option<String>,
        client_message_id: Option<String>,
    ) -> Result<Value, JsonRpcLiteError> {
        let trimmed = text.trim().to_owned();
        let dedupe_key = dedupe_key.unwrap_or_else(|| trimmed.clone());
        if trimmed.is_empty() {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                "Steer message text must not be empty.",
            ));
        }

        if let Some(cid) = client_message_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut ledger = self.idempotency.lock();
            if let Some(prev) = ledger.iter().find(|r| r.client_message_id == cid) {
                if prev.dedupe_key == dedupe_key {
                    return Ok(json!({
                        "turnId": self.turn_id,
                        "steerRequestId": prev.request_id,
                        "replayed": true,
                    }));
                }
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_REQUEST,
                    format!("Steer clientMessageId '{cid}' was already used with different text."),
                ));
            }
            let req_id = format!("steer_{}", Uuid::new_v4());
            // The ledger lock stays held across admission so a concurrent replay cannot observe a
            // half-admitted id; the id is only recorded once the steer was actually admitted, so
            // a steer refused after closure is never "replayed" as accepted.
            let result = self.push_entry(SteerEntry {
                request_id: req_id.clone(),
                text: trimmed,
                client_message_id: Some(cid.to_owned()),
                content,
                delivered_natively: false,
            })?;
            if ledger.len() >= 128 {
                ledger.pop_front();
            }
            ledger.push_back(SteerIdempotencyRecord {
                client_message_id: cid.to_owned(),
                dedupe_key,
                request_id: req_id,
            });
            return Ok(result);
        }

        let req_id = format!("steer_{}", Uuid::new_v4());
        self.push_entry(SteerEntry {
            request_id: req_id,
            text: trimmed,
            client_message_id: None,
            content,
            delivered_natively: false,
        })
    }

    /// Stops admitting new steers. Called when the turn starts settling so a steer accepted after
    /// the final drain cannot be silently lost.
    ///
    /// Closure takes the same lock as admission + insertion, so once this returns every steer
    /// that was admitted is already queued (and its `steerAccepted` emitted), and every later
    /// `turn/steer` is refused. The queue then only shrinks, so a subsequent
    /// [`Self::settle_native_deliveries`] + [`Self::take_natively_delivered`] +
    /// [`Self::drain_pending`] sees every admitted steer exactly once.
    pub fn close_admission(&self) {
        self.queue.lock().admission_closed = true;
    }

    pub fn is_admission_closed(&self) -> bool {
        self.queue.lock().admission_closed
    }

    /// Admits `entry` if the turn still accepts steering. The admission check, the queue
    /// insertion, the `steerAccepted` notification and the native in-flight registration all
    /// happen under the queue lock, so they are atomic with respect to [`Self::close_admission`]
    /// and the final drain: a steer is either queued-and-acknowledged before closure (and then
    /// recorded or rejected by the turn's settlement) or refused with an error, never both.
    fn push_entry(&self, entry: SteerEntry) -> Result<Value, JsonRpcLiteError> {
        let req_id = entry.request_id.clone();
        let mut queue = self.queue.lock();
        if queue.admission_closed {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_REQUEST,
                "Active turn no longer accepts steering.",
            ));
        }

        let mut notif = SessionSteerAcceptedNotification::new(
            self.thread_id.clone(),
            self.turn_id.clone(),
            entry.text.clone(),
        )
        .with_steer_request_id(req_id.clone());
        if let Some(cid) = entry.client_message_id.clone() {
            notif = notif.with_client_message_id(cid);
        }

        // Emitted before the lock is released so a rejection from the turn's final drain can
        // never reach the client ahead of the acceptance it refers to.
        self.sink
            .send_notification("cowork/session/steerAccepted", notif.to_json_value());

        if let Some(binding) = self.codex_binding.lock().as_ref() {
            self.forward_native(binding, &entry, &mut queue.native_in_flight_ids);
        }
        queue.entries.push_back(entry);
        drop(queue);
        self.pending.notify_one();

        Ok(json!({
            "turnId": self.turn_id,
            "steerRequestId": req_id,
        }))
    }

    // Called under the queue lock both at admission and when a native turn first binds.
    fn forward_native(
        &self,
        binding: &ActiveCodexBinding,
        entry: &SteerEntry,
        in_flight: &mut HashSet<String>,
    ) {
        let Some(expected_turn_id) = binding.codex_turn_id.clone() else {
            return;
        };
        if entry.delivered_natively || in_flight.contains(&entry.request_id) {
            return;
        }
        // Unsupported attachments must be sent with their full content at the next step.
        let Some(input) = codex_steer_input(&entry.text, &entry.content) else {
            return;
        };
        let params = CodexTurnSteerParams {
            thread_id: binding.codex_thread_id.clone(),
            expected_turn_id,
            input_text: entry.text.clone(),
            input,
        };
        in_flight.insert(entry.request_id.clone());
        self.native_in_flight.fetch_add(1, Ordering::SeqCst);
        let guard = InFlightSteerGuard {
            queue: Arc::clone(&self.queue),
            in_flight: Arc::clone(&self.native_in_flight),
            settled: Arc::clone(&self.native_settled),
            steer_req_id: Some(entry.request_id.clone()),
        };
        let reply = binding.client.steer_turn(params);
        tokio::spawn(async move {
            guard.finish(reply.await.is_ok());
        });
    }

    /// Wake the current API generation even when no new tokens are coming in.
    pub(crate) async fn wait_for_pending(&self) {
        while !self.has_pending() {
            self.pending.notified().await;
        }
    }

    /// A native turn can keep running for minutes after it accepts a steer.
    pub(crate) async fn next_native_delivery(&self) -> Vec<SteerEntry> {
        loop {
            let settled = self.native_settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            let delivered = self.take_natively_delivered();
            if !delivered.is_empty() {
                return delivered;
            }
            settled.await;
        }
    }

    /// Drains queued steers that are still owed to the provider: excludes steers already
    /// accepted natively (`delivered_natively`) and steers whose native `turn/steer` RPC is still
    /// in flight, so an accepted or in-flight steer is never double-submitted or falsely rejected.
    pub fn drain_pending(&self) -> Vec<SteerEntry> {
        let mut q = self.queue.lock();
        let mut drained = Vec::new();
        let mut retained = VecDeque::new();
        while let Some(entry) = q.entries.pop_front() {
            if !entry.delivered_natively && !q.native_in_flight_ids.contains(&entry.request_id) {
                drained.push(entry);
            } else {
                retained.push_back(entry);
            }
        }
        q.entries = retained;
        drained
    }

    /// Waits (bounded) for in-flight native `turn/steer` requests to resolve so each queued
    /// entry is known to be either natively delivered or still owed to the provider.
    pub async fn settle_native_deliveries(&self) {
        let deadline = tokio::time::Instant::now() + self.native_settlement_timeout;
        while self.native_in_flight.load(Ordering::SeqCst) > 0 {
            let notified = self.native_settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.native_in_flight.load(Ordering::SeqCst) == 0 {
                break;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                break;
            }
        }
    }

    /// Drains queued steers whose native `turn/steer` RPC is still in flight (e.g. after
    /// [`Self::settle_native_deliveries`] timed out at turn end) and clears
    /// `native_in_flight_ids` so they can be rejected instead of silently lost. Already
    /// natively delivered entries are retained for [`Self::take_natively_delivered`]. Does not
    /// decrement `native_in_flight` because each active [`InFlightSteerGuard`] owns its
    /// increment and will decrement it when the RPC finishes or drops.
    pub fn drain_unsettled_native(&self) -> Vec<SteerEntry> {
        let mut q = self.queue.lock();
        let SteerQueue {
            entries,
            native_in_flight_ids,
            ..
        } = &mut *q;
        let mut unsettled = Vec::new();
        let mut retained = VecDeque::new();
        while let Some(entry) = entries.pop_front() {
            if native_in_flight_ids.remove(&entry.request_id) && !entry.delivered_natively {
                unsettled.push(entry);
            } else {
                retained.push_back(entry);
            }
        }
        *entries = retained;
        native_in_flight_ids.clear();
        unsettled
    }

    /// Removes and returns the steers the native Codex turn already accepted.
    pub fn take_natively_delivered(&self) -> Vec<SteerEntry> {
        let mut q = self.queue.lock();
        // Replies can arrive out of order. A later acknowledgement cannot overtake
        // an earlier in-flight RPC in the transcript or the continuation history.
        let SteerQueue {
            entries,
            native_in_flight_ids,
            ..
        } = &mut *q;
        let mut delivered = Vec::new();
        let mut blocked = false;
        let mut retained = VecDeque::new();
        while let Some(entry) = entries.pop_front() {
            blocked |= native_in_flight_ids.contains(&entry.request_id);
            if !blocked && entry.delivered_natively {
                delivered.push(entry);
            } else {
                retained.push_back(entry);
            }
        }
        *entries = retained;
        delivered
    }

    /// Whether a steer is still owed to the provider (natively delivered and still-in-flight
    /// steers are not).
    pub fn has_pending(&self) -> bool {
        let q = self.queue.lock();
        q.entries
            .iter()
            .any(|e| !e.delivered_natively && !q.native_in_flight_ids.contains(&e.request_id))
    }

    /// Clears the active native Codex turn binding (e.g. between steps or when a turn ends) so
    /// steers arriving after a step finishes are not forwarded to the ended `codex_turn_id`.
    pub fn clear_codex_binding(&self) {
        *self.codex_binding.lock() = None;
    }

    /// Test hook: marks a queued steer as having a native `turn/steer` RPC currently in flight
    /// and returns a RAII guard whose drop clears the in-flight state (simulating panic/finish).
    #[doc(hidden)]
    pub fn mark_native_in_flight_for_tests(&self, request_id: &str) -> impl Drop {
        self.queue
            .lock()
            .native_in_flight_ids
            .insert(request_id.to_owned());
        self.native_in_flight.fetch_add(1, Ordering::SeqCst);
        InFlightSteerGuard {
            queue: Arc::clone(&self.queue),
            in_flight: Arc::clone(&self.native_in_flight),
            settled: Arc::clone(&self.native_settled),
            steer_req_id: Some(request_id.to_owned()),
        }
    }

    #[doc(hidden)]
    pub fn native_in_flight_count_for_tests(&self) -> usize {
        self.native_in_flight.load(Ordering::SeqCst)
    }

    #[doc(hidden)]
    pub fn has_codex_binding_for_tests(&self) -> bool {
        self.codex_binding.lock().is_some()
    }

    /// Test hook: marks a queued steer as accepted by the native Codex turn.
    #[doc(hidden)]
    pub fn mark_natively_delivered_for_tests(&self, request_id: &str) {
        if let Some(e) = self
            .queue
            .lock()
            .entries
            .iter_mut()
            .find(|e| e.request_id == request_id)
        {
            e.delivered_natively = true;
        }
        self.native_settled.notify_waiters();
    }

    pub fn interrupt_codex_if_bound(&self) {
        if let Some(binding) = self.codex_binding.lock().as_ref() {
            let client = Arc::clone(&binding.client);
            let thread = binding.codex_thread_id.clone();
            let turn = binding.codex_turn_id.clone();
            tokio::spawn(async move {
                let _ = client.interrupt_turn(&thread, turn.as_deref()).await;
            });
        }
    }
}

impl CodexTurnObserver for SteerCoordinator {
    fn on_turn_started(
        &self,
        client: Arc<CodexAppServerClient>,
        codex_thread_id: &str,
        codex_turn_id: Option<&str>,
    ) {
        // Cover the gap between taking the request history and receiving turn/start. Admission
        // takes the same locks in the same order, so a racing steer goes through exactly one path.
        let mut queue = self.queue.lock();
        if queue.admission_closed {
            return;
        }
        let mut slot = self.codex_binding.lock();
        let binding = ActiveCodexBinding {
            client,
            codex_thread_id: codex_thread_id.to_owned(),
            codex_turn_id: codex_turn_id.map(str::to_owned),
        };
        let SteerQueue {
            entries,
            native_in_flight_ids,
            ..
        } = &mut *queue;
        for entry in entries {
            self.forward_native(&binding, entry, native_in_flight_ids);
        }
        *slot = Some(binding);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NullSink;

    impl HarnessEventSink for NullSink {
        fn send_notification(&self, _method: &str, _params: Value) {}
        fn send_server_request(&self, _request_id: &str, _method: &str, _params: Value) {}
    }

    #[test]
    fn drain_unsettled_native_removes_stuck_entries_and_unblocks_delivered_tail() {
        let steer = SteerCoordinator::new("thr", "turn", Arc::new(NullSink), None);
        let r1 = steer
            .enqueue_steer("stuck".into(), Some("c1".into()))
            .unwrap();
        let id1 = r1["steerRequestId"].as_str().unwrap().to_owned();
        let guard = steer.mark_native_in_flight_for_tests(&id1);

        let r2 = steer
            .enqueue_steer("delivered behind".into(), None)
            .unwrap();
        let id2 = r2["steerRequestId"].as_str().unwrap().to_owned();
        steer.mark_natively_delivered_for_tests(&id2);

        let r3 = steer.enqueue_steer("pending".into(), None).unwrap();
        let id3 = r3["steerRequestId"].as_str().unwrap().to_owned();

        assert!(steer.take_natively_delivered().is_empty());

        let unsettled = steer.drain_unsettled_native();
        assert_eq!(unsettled.len(), 1);
        assert_eq!(unsettled[0].request_id, id1);
        assert_eq!(unsettled[0].client_message_id.as_deref(), Some("c1"));
        assert!(steer.drain_unsettled_native().is_empty());

        let delivered = steer.take_natively_delivered();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].request_id, id2);

        let pending = steer.drain_pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].request_id, id3);

        // Dropping the late guard must not underflow or resurrect the drained entry.
        drop(guard);
        assert_eq!(steer.native_in_flight_count_for_tests(), 0);
        assert!(steer.drain_pending().is_empty());
        assert!(steer.take_natively_delivered().is_empty());
    }

    #[tokio::test]
    async fn next_native_delivery_and_settle_wake_when_notified() {
        let steer = Arc::new(
            SteerCoordinator::new("thr", "turn", Arc::new(NullSink), None)
                .with_native_settlement_timeout_for_tests(Duration::from_secs(5)),
        );
        let r = steer.enqueue_steer("hi".into(), None).unwrap();
        let id = r["steerRequestId"].as_str().unwrap().to_owned();
        let guard = steer.mark_native_in_flight_for_tests(&id);

        let steer_settle = Arc::clone(&steer);
        let settle_task = tokio::spawn(async move {
            steer_settle.settle_native_deliveries().await;
        });
        let steer_next = Arc::clone(&steer);
        let next_task = tokio::spawn(async move { steer_next.next_native_delivery().await });

        tokio::task::yield_now().await;
        steer.mark_natively_delivered_for_tests(&id);
        drop(guard);

        tokio::time::timeout(Duration::from_secs(2), settle_task)
            .await
            .expect("settle woke")
            .unwrap();
        let delivered = tokio::time::timeout(Duration::from_secs(2), next_task)
            .await
            .expect("next_native_delivery woke")
            .unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].request_id, id);
    }
}
