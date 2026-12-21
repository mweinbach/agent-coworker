use std::collections::{HashMap, HashSet, VecDeque};

use cowork_config::sync::Mutex;
use cowork_protocol::is_evictable_stream_delta;
use serde::Serialize;
use serde_json::Value;

use crate::MAX_OUTBOUND_QUEUE_CAPACITY;

/// Result of attempting an immediate non-blocking write to a transport sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendSinkOutcome {
    /// Frame was accepted by the underlying socket buffer.
    Accepted,
    /// Socket is currently backpressured; frame was NOT written and must remain queued.
    Backpressured,
    /// Socketaccepted this frame, AND signaled that subsequent frames should pause until drain.
    AcceptedThenBackpressured,
    /// Underlying socket is closed; drop connection queue.
    Closed,
}

/// Result of enqueueing or sending an outbound frame through [`SocketSendQueue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendEnqueueOutcome {
    /// Frame was sent, queued, or safely dropped (delta-only eviction / opt-out).
    Ok,
    /// Non-delta ("important") queue reached capacity; slow consumer must be disconnected for resync.
    Overflowed,
}

#[derive(Debug, Clone)]
struct QueuedFrame {
    serialized: String,
    is_delta: bool,
}

#[derive(Debug, Default)]
struct ConnectionQueueState {
    queue: VecDeque<QueuedFrame>,
    paused_for_drain: bool,
    overflowed: bool,
    opt_out_methods: HashSet<String>,
    tool_retry_lineage: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendQueueStats {
    pub queued_sends: u64,
    pub dropped_deltas: u64,
    pub dropped_important: u64,
    pub serialization_failures: u64,
    pub send_failures: u64,
    pub external_sink_failures: u64,
    pub max_queue_depth: usize,
    pub queue_depth_by_connection: HashMap<String, usize>,
}

/// Maximum number of recently removed connection IDs remembered so a racing `send`,
/// `send_prepared`, or `set_connection_capabilities` cannot resurrect a disconnected queue entry.
const MAX_REMOVED_CONNECTION_TOMBSTONES: usize = 1024;

#[derive(Debug)]
struct InnerQueue {
    max_capacity: usize,
    queued_sends: u64,
    dropped_deltas: u64,
    dropped_important: u64,
    serialization_failures: u64,
    send_failures: u64,
    external_sink_failures: u64,
    max_queue_depth: usize,
    connections: HashMap<String, ConnectionQueueState>,
    removed: HashSet<String>,
    removed_order: VecDeque<String>,
}

impl InnerQueue {
    fn record_removed(&mut self, connection_id: &str) {
        self.connections.remove(connection_id);
        if self.removed.insert(connection_id.to_owned()) {
            self.removed_order.push_back(connection_id.to_owned());
            while self.removed_order.len() > MAX_REMOVED_CONNECTION_TOMBSTONES {
                let Some(oldest) = self.removed_order.pop_front() else {
                    break;
                };
                self.removed.remove(&oldest);
            }
        }
    }
}

/// Bounded per-connection outbound queue (`500` cap) that evicts only streaming deltas under backpressure.
#[derive(Debug)]
pub struct SocketSendQueue {
    inner: Mutex<InnerQueue>,
}

/// Caches per-capability JSON serialization of one outbound broadcast frame across recipients.
pub struct PreparedBroadcastFrame<'a> {
    payload: &'a Value,
    method: Option<&'a str>,
    is_notification: bool,
    /// Cached `(serialized, is_delta)` for `tool_retry_lineage = false` and `true`.
    encoded: [Option<Option<(String, bool)>>; 2],
}

impl<'a> PreparedBroadcastFrame<'a> {
    pub fn new(payload: &'a Value) -> Self {
        let method = payload.get("method").and_then(Value::as_str);
        let is_notification = payload.get("id").is_none();
        Self {
            payload,
            method,
            is_notification,
            encoded: [None, None],
        }
    }

    fn encode_for(&mut self, retry_lineage: bool) -> Result<Option<(&str, bool)>, ()> {
        let slot = usize::from(retry_lineage);
        if self.encoded[slot].is_none() {
            let Some(effective) =
                cowork_protocol::project_tool_retry_compatibility(retry_lineage, self.payload)
            else {
                self.encoded[slot] = Some(None);
                return Ok(None);
            };
            let is_delta = is_evictable_stream_delta(&effective);
            let serialized = serde_json::to_string(&effective).map_err(|_| ())?;
            self.encoded[slot] = Some(Some((serialized, is_delta)));
        }
        Ok(self.encoded[slot]
            .as_ref()
            .and_then(|opt| opt.as_ref().map(|(s, d)| (s.as_str(), *d))))
    }
}

impl Default for SocketSendQueue {
    fn default() -> Self {
        Self::new(MAX_OUTBOUND_QUEUE_CAPACITY)
    }
}

impl SocketSendQueue {
    pub fn new(max_capacity: usize) -> Self {
        Self {
            inner: Mutex::new(InnerQueue {
                max_capacity: max_capacity.max(1),
                queued_sends: 0,
                dropped_deltas: 0,
                dropped_important: 0,
                serialization_failures: 0,
                send_failures: 0,
                external_sink_failures: 0,
                max_queue_depth: 0,
                connections: HashMap::new(),
                removed: HashSet::new(),
                removed_order: VecDeque::new(),
            }),
        }
    }

    /// Clears any prior removal tombstone so a re-registered connection ID can queue frames again.
    pub fn register_connection(&self, connection_id: &str) {
        let mut guard = self.inner.lock();
        if guard.removed.remove(connection_id)
            && let Some(pos) = guard
                .removed_order
                .iter()
                .position(|id| id == connection_id)
        {
            guard.removed_order.remove(pos);
        }
    }

    pub fn set_connection_capabilities(
        &self,
        connection_id: &str,
        opt_out_methods: HashSet<String>,
        tool_retry_lineage: bool,
    ) {
        let mut guard = self.inner.lock();
        if guard.removed.contains(connection_id) {
            return;
        }
        let state = guard
            .connections
            .entry(connection_id.to_owned())
            .or_default();
        state.opt_out_methods = opt_out_methods;
        state.tool_retry_lineage = tool_retry_lineage;
    }

    pub fn remove_connection(&self, connection_id: &str) {
        self.inner.lock().record_removed(connection_id);
    }

    pub fn tool_retry_lineage_enabled(&self, connection_id: &str) -> bool {
        self.inner
            .lock()
            .connections
            .get(connection_id)
            .is_some_and(|s| s.tool_retry_lineage)
    }

    pub fn is_overflowed(&self, connection_id: &str) -> bool {
        self.inner
            .lock()
            .connections
            .get(connection_id)
            .is_some_and(|s| s.overflowed)
    }

    /// Sends or queues a JSON-RPC-lite payload, enforcing FIFO ordering and delta-only eviction up to capacity.
    ///
    /// Never silently discards a non-delta ("important") frame while keeping the connection alive:
    /// if the queue is already full of non-delta frames and another non-delta frame arrives, marks
    /// the connection overflowed and returns [`SendEnqueueOutcome::Overflowed`] so the transport
    /// disconnects the slow consumer for clean resync (`SRV-12`).
    pub fn send<F>(
        &self,
        connection_id: &str,
        payload: &Value,
        mut try_write: F,
    ) -> SendEnqueueOutcome
    where
        F: FnMut(&str) -> SendSinkOutcome,
    {
        let mut guard = self.inner.lock();
        if guard.removed.contains(connection_id) {
            return SendEnqueueOutcome::Ok;
        }
        let max_capacity = guard.max_capacity;

        // Check overflow, notification opt-out & toolRetryLineage projection
        let (overflowed, opted_out, retry_lineage) = guard
            .connections
            .get(connection_id)
            .map(|s| {
                let opted_out = payload
                    .get("method")
                    .and_then(Value::as_str)
                    .is_some_and(|m| payload.get("id").is_none() && s.opt_out_methods.contains(m));
                (s.overflowed, opted_out, s.tool_retry_lineage)
            })
            .unwrap_or((false, false, false));

        if overflowed {
            return SendEnqueueOutcome::Overflowed;
        }
        if opted_out {
            return SendEnqueueOutcome::Ok;
        }

        let Some(effective_payload) =
            cowork_protocol::project_tool_retry_compatibility(retry_lineage, payload)
        else {
            return SendEnqueueOutcome::Ok;
        };

        let is_delta = is_evictable_stream_delta(&effective_payload);
        let Ok(serialized) = serde_json::to_string(&effective_payload) else {
            guard.serialization_failures += 1;
            return SendEnqueueOutcome::Ok;
        };

        let has_backlog = guard
            .connections
            .get(connection_id)
            .is_some_and(|s| s.paused_for_drain || !s.queue.is_empty());

        if !has_backlog {
            match try_write(&serialized) {
                SendSinkOutcome::Accepted => return SendEnqueueOutcome::Ok,
                SendSinkOutcome::AcceptedThenBackpressured => {
                    guard
                        .connections
                        .entry(connection_id.to_owned())
                        .or_default()
                        .paused_for_drain = true;
                    return SendEnqueueOutcome::Ok;
                }
                SendSinkOutcome::Closed => {
                    guard.record_removed(connection_id);
                    return SendEnqueueOutcome::Ok;
                }
                SendSinkOutcome::Backpressured => {}
            }
        }

        let mut dropped_deltas_inc = 0u64;
        let mut queued_inc = 0u64;
        let mut overflowed_now = false;
        let mut new_depth = 0usize;

        {
            let state = guard
                .connections
                .entry(connection_id.to_owned())
                .or_default();
            state.paused_for_drain = true;

            if state.queue.len() >= max_capacity {
                if let Some(oldest_delta_idx) = state.queue.iter().position(|item| item.is_delta) {
                    state.queue.remove(oldest_delta_idx);
                    dropped_deltas_inc += 1;
                } else if is_delta {
                    // Queue is full of non-delta important items: drop the incoming delta!
                    dropped_deltas_inc += 1;
                    guard.dropped_deltas += dropped_deltas_inc;
                    return SendEnqueueOutcome::Ok;
                } else {
                    // Queue is full of non-delta important items and incoming is also important:
                    // never silently lose RPC responses/approvals; mark overflow to disconnect.
                    state.overflowed = true;
                    state.queue.clear();
                    overflowed_now = true;
                }
            }

            if !overflowed_now {
                state.queue.push_back(QueuedFrame {
                    serialized,
                    is_delta,
                });
                new_depth = state.queue.len();
                queued_inc += 1;
            }
        }

        guard.dropped_deltas += dropped_deltas_inc;
        if overflowed_now {
            guard.dropped_important += 1;
            return SendEnqueueOutcome::Overflowed;
        }
        guard.queued_sends += queued_inc;
        if new_depth > guard.max_queue_depth {
            guard.max_queue_depth = new_depth;
        }
        SendEnqueueOutcome::Ok
    }

    /// Sends a pre-prepared broadcast frame, avoiding redundant JSON serialization across subscribers.
    pub fn send_prepared<F>(
        &self,
        connection_id: &str,
        prepared: &mut PreparedBroadcastFrame<'_>,
        mut try_write: F,
    ) -> SendEnqueueOutcome
    where
        F: FnMut(&str) -> SendSinkOutcome,
    {
        let mut guard = self.inner.lock();
        if guard.removed.contains(connection_id) {
            return SendEnqueueOutcome::Ok;
        }
        let max_capacity = guard.max_capacity;
        let (overflowed, opted_out, retry_lineage) = guard
            .connections
            .get(connection_id)
            .map(|s| {
                let opted_out = prepared.is_notification
                    && prepared
                        .method
                        .is_some_and(|m| s.opt_out_methods.contains(m));
                (s.overflowed, opted_out, s.tool_retry_lineage)
            })
            .unwrap_or((false, false, false));
        if overflowed {
            return SendEnqueueOutcome::Overflowed;
        }
        if opted_out {
            return SendEnqueueOutcome::Ok;
        }
        let encoded = match prepared.encode_for(retry_lineage) {
            Ok(Some((s, is_delta))) => (s, is_delta),
            Ok(None) => return SendEnqueueOutcome::Ok,
            Err(()) => {
                guard.serialization_failures += 1;
                return SendEnqueueOutcome::Ok;
            }
        };
        let (serialized, is_delta) = encoded;
        let has_backlog = guard
            .connections
            .get(connection_id)
            .is_some_and(|s| s.paused_for_drain || !s.queue.is_empty());
        if !has_backlog {
            match try_write(serialized) {
                SendSinkOutcome::Accepted => return SendEnqueueOutcome::Ok,
                SendSinkOutcome::AcceptedThenBackpressured => {
                    guard
                        .connections
                        .entry(connection_id.to_owned())
                        .or_default()
                        .paused_for_drain = true;
                    return SendEnqueueOutcome::Ok;
                }
                SendSinkOutcome::Closed => {
                    guard.record_removed(connection_id);
                    return SendEnqueueOutcome::Ok;
                }
                SendSinkOutcome::Backpressured => {}
            }
        }
        let mut dropped_deltas_inc = 0u64;
        let mut overflowed_now = false;
        let mut new_depth = 0usize;
        {
            let state = guard
                .connections
                .entry(connection_id.to_owned())
                .or_default();
            state.paused_for_drain = true;
            if state.queue.len() >= max_capacity {
                if let Some(oldest_delta_idx) = state.queue.iter().position(|item| item.is_delta) {
                    state.queue.remove(oldest_delta_idx);
                    dropped_deltas_inc += 1;
                } else if is_delta {
                    dropped_deltas_inc += 1;
                    guard.dropped_deltas += dropped_deltas_inc;
                    return SendEnqueueOutcome::Ok;
                } else {
                    state.overflowed = true;
                    state.queue.clear();
                    overflowed_now = true;
                }
            }
            if !overflowed_now {
                state.queue.push_back(QueuedFrame {
                    serialized: serialized.to_owned(),
                    is_delta,
                });
                new_depth = state.queue.len();
            }
        }
        guard.dropped_deltas += dropped_deltas_inc;
        if overflowed_now {
            guard.dropped_important += 1;
            return SendEnqueueOutcome::Overflowed;
        }
        guard.queued_sends += 1;
        if new_depth > guard.max_queue_depth {
            guard.max_queue_depth = new_depth;
        }
        SendEnqueueOutcome::Ok
    }

    /// Flushes queued frames in FIFO order until empty or backpressured again.
    pub fn flush<F>(&self, connection_id: &str, mut try_write: F)
    where
        F: FnMut(&str) -> SendSinkOutcome,
    {
        let mut guard = self.inner.lock();
        let Some(state) = guard.connections.get_mut(connection_id) else {
            return;
        };

        state.paused_for_drain = false;
        while let Some(front) = state.queue.front() {
            match try_write(&front.serialized) {
                SendSinkOutcome::Accepted => {
                    state.queue.pop_front();
                }
                SendSinkOutcome::AcceptedThenBackpressured => {
                    state.queue.pop_front();
                    state.paused_for_drain = true;
                    break;
                }
                SendSinkOutcome::Backpressured => {
                    state.paused_for_drain = true;
                    break;
                }
                SendSinkOutcome::Closed => {
                    guard.record_removed(connection_id);
                    return;
                }
            }
        }
    }

    pub fn stats(&self) -> SendQueueStats {
        let guard = self.inner.lock();
        let mut depth = HashMap::new();
        for (conn_id, state) in &guard.connections {
            if !state.queue.is_empty() {
                depth.insert(conn_id.clone(), state.queue.len());
            }
        }
        SendQueueStats {
            queued_sends: guard.queued_sends,
            dropped_deltas: guard.dropped_deltas,
            dropped_important: guard.dropped_important,
            serialization_failures: guard.serialization_failures,
            send_failures: guard.send_failures,
            external_sink_failures: guard.external_sink_failures,
            max_queue_depth: guard.max_queue_depth,
            queue_depth_by_connection: depth,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn removed_connection_is_not_resurrected_until_reregistered() {
        let queue = SocketSendQueue::new(4);
        let payload = json!({ "id": 1, "result": { "ok": true } });
        let mut prepared = PreparedBroadcastFrame::new(&payload);

        // Sending without prior `register_connection` remains supported for existing callers.
        assert_eq!(
            queue.send("conn-1", &payload, |_| SendSinkOutcome::Backpressured),
            SendEnqueueOutcome::Ok
        );
        assert!(queue.inner.lock().connections.contains_key("conn-1"));

        queue.remove_connection("conn-1");
        assert!(!queue.inner.lock().connections.contains_key("conn-1"));

        // Duplicate removal does not duplicate FIFO order entries.
        queue.remove_connection("conn-1");
        {
            let guard = queue.inner.lock();
            assert_eq!(guard.removed.len(), 1);
            assert_eq!(guard.removed_order.len(), 1);
        }

        // Racing capability updates, `send`, and `send_prepared` must not resurrect the entry.
        queue.set_connection_capabilities("conn-1", HashSet::from(["foo".to_owned()]), true);
        let mut sink_called = false;
        assert_eq!(
            queue.send("conn-1", &payload, |_| {
                sink_called = true;
                SendSinkOutcome::AcceptedThenBackpressured
            }),
            SendEnqueueOutcome::Ok
        );
        assert_eq!(
            queue.send_prepared("conn-1", &mut prepared, |_| {
                sink_called = true;
                SendSinkOutcome::Backpressured
            }),
            SendEnqueueOutcome::Ok
        );
        assert!(!sink_called);
        assert!(!queue.inner.lock().connections.contains_key("conn-1"));
        assert!(!queue.tool_retry_lineage_enabled("conn-1"));

        // Re-registering the same ID clears the tombstone and removes it from `removed_order`.
        queue.register_connection("conn-1");
        {
            let guard = queue.inner.lock();
            assert!(guard.removed.is_empty());
            assert!(guard.removed_order.is_empty());
        }
        queue.set_connection_capabilities("conn-1", HashSet::new(), true);
        assert!(queue.tool_retry_lineage_enabled("conn-1"));
        assert_eq!(
            queue.send("conn-1", &payload, |_| SendSinkOutcome::Backpressured),
            SendEnqueueOutcome::Ok
        );
        assert_eq!(
            queue.stats().queue_depth_by_connection.get("conn-1"),
            Some(&1)
        );
    }

    #[test]
    fn closed_sink_and_tombstone_bound_are_enforced() {
        let queue = SocketSendQueue::new(4);
        let payload = json!({ "id": 1, "result": {} });

        assert_eq!(
            queue.send("closed-send", &payload, |_| SendSinkOutcome::Closed),
            SendEnqueueOutcome::Ok
        );
        assert_eq!(
            queue.send("closed-send", &payload, |_| SendSinkOutcome::Backpressured),
            SendEnqueueOutcome::Ok
        );
        assert!(!queue.inner.lock().connections.contains_key("closed-send"));

        let mut prepared = PreparedBroadcastFrame::new(&payload);
        assert_eq!(
            queue.send_prepared("closed-prep", &mut prepared, |_| SendSinkOutcome::Closed),
            SendEnqueueOutcome::Ok
        );
        assert_eq!(
            queue.send_prepared("closed-prep", &mut prepared, |_| {
                SendSinkOutcome::Backpressured
            }),
            SendEnqueueOutcome::Ok
        );
        assert!(!queue.inner.lock().connections.contains_key("closed-prep"));

        assert_eq!(
            queue.send("closed-flush", &payload, |_| SendSinkOutcome::Backpressured),
            SendEnqueueOutcome::Ok
        );
        queue.flush("closed-flush", |_| SendSinkOutcome::Closed);
        queue.set_connection_capabilities("closed-flush", HashSet::new(), true);
        assert!(!queue.inner.lock().connections.contains_key("closed-flush"));

        for i in 0..(MAX_REMOVED_CONNECTION_TOMBSTONES + 16) {
            queue.remove_connection(&format!("conn-{i}"));
        }
        let guard = queue.inner.lock();
        assert_eq!(guard.removed.len(), MAX_REMOVED_CONNECTION_TOMBSTONES);
        assert_eq!(guard.removed_order.len(), MAX_REMOVED_CONNECTION_TOMBSTONES);
    }
}
