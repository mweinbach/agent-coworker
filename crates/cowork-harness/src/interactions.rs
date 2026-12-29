use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cowork_config::sync::Mutex;
use cowork_protocol::{JsonRpcLiteError, SessionLogNotification, VIEW_SHOW, error_codes};
use cowork_tools::{
    ASK_SKIP_TOKEN, ApprovalDecisionRequest, ApprovalHandler, NO_DESKTOP_WINDOW,
    StructuredUserQuestion,
};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

const MAX_RECEIPT_LEDGER_SIZE: usize = 128;
const RECEIPT_TTL: Duration = Duration::from_secs(300);

/// Fail-safe backstop for an abandoned prompt. Transient disconnects are already covered:
/// pending prompts are replayed to a reconnecting client, so this only fires when nobody ever
/// answers (e.g. a headless client died, or a turn was orphaned). On expiry an approval denies
/// and an ask rejects, so the turn unblocks instead of hanging forever and holding the thread
/// busy. Generous by default so a human who steps away is not auto-denied mid-thought.
pub const DEFAULT_PROMPT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

const ASK_TIMEOUT_MESSAGE: &str = "Ask prompt timed out without a response.";

pub trait HarnessEventSink: Send + Sync {
    fn send_notification(&self, method: &str, params: Value);
    fn send_server_request(&self, request_id: &str, method: &str, params: Value);

    /// True when a `cowork-desktop` window follows this thread and can take `cowork/view/show`.
    fn view_show_ready(&self) -> bool {
        false
    }

    /// Called once per model call (one harness step, after all of its retry attempts settle),
    /// so the owner can trace it. Everything is borrowed: a sink that does not trace pays
    /// nothing. The default ignores it.
    fn record_model_call(&self, _call: &ModelCallRecord<'_>) {}
}

/// One settled model call, as reported to [`HarnessEventSink::record_model_call`].
#[derive(Debug, Clone, Copy)]
pub struct ModelCallRecord<'a> {
    /// 1-based step number within the turn (TS `llm.step_number`).
    pub step_number: usize,
    pub provider: cowork_config::ProviderName,
    pub model_id: &'a str,
    /// Wall clock for the whole step, including harness-owned retries.
    pub duration_ms: u64,
    /// The request: system prompt and the messages sent to the provider.
    pub system_prompt: &'a str,
    pub messages: &'a [cowork_inference::CanonicalMessage],
    pub outcome: ModelCallOutcome<'a>,
}

#[derive(Debug, Clone, Copy)]
pub enum ModelCallOutcome<'a> {
    Completed {
        assistant: &'a cowork_inference::CanonicalMessage,
        usage: &'a cowork_inference::TurnUsage,
    },
    Failed {
        message: &'a str,
        code: Option<&'a str>,
        aborted: bool,
    },
}

enum PendingPrompt {
    Approval {
        method: String,
        params: Value,
        tx: oneshot::Sender<Result<bool, String>>,
    },
    UserInput {
        method: String,
        params: Value,
        tx: oneshot::Sender<Result<String, String>>,
    },
    ViewShow {
        method: String,
        params: Value,
        tx: oneshot::Sender<Result<Value, String>>,
    },
}

struct CompletedReceipt {
    request_id: String,
    normalized_response: Value,
    recorded_at: Instant,
}

struct InteractionState {
    pending: HashMap<String, PendingPrompt>,
    receipts: VecDeque<CompletedReceipt>,
}

impl InteractionState {
    fn prune_expired_receipts(&mut self, now: Instant) {
        while self
            .receipts
            .front()
            .is_some_and(|r| now.duration_since(r.recorded_at) > RECEIPT_TTL)
        {
            self.receipts.pop_front();
        }
    }
}

pub struct InteractionManager {
    thread_id: String,
    turn_id: Option<String>,
    sink: Arc<dyn HarnessEventSink>,
    yolo: AtomicBool,
    require_file_change_approval: AtomicBool,
    /// Serializes prompt emission/resolution/cancellation/re-emission so `serverRequest/resolved`
    /// cannot overtake an emitted or re-emitted prompt, without holding `state` across sink
    /// callbacks.
    /// Lock order: `emit_lock` -> `state`, and `emit_lock` -> sink (never `state` -> sink or
    /// `state` -> `emit_lock`).
    emit_lock: Mutex<()>,
    state: Mutex<InteractionState>,
    /// `None` disables the abandoned-prompt backstop.
    prompt_timeout: Option<Duration>,
    /// How long a desktop window has to take `cowork/view/show`.
    view_show_take: Duration,
    /// How long that window has to open the file.
    view_show_open: Duration,
}

#[derive(Clone, Copy)]
enum PromptKind {
    Approval,
    Ask,
}

struct PendingPromptGuard<'a> {
    manager: &'a InteractionManager,
    request_id: &'a str,
    kind: PromptKind,
    armed: bool,
}

impl Drop for PendingPromptGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _emit = self.manager.emit_lock.lock();
        let removed = self
            .manager
            .state
            .lock()
            .pending
            .remove(self.request_id)
            .is_some();
        if removed {
            let mut params = Map::new();
            params.insert(
                "threadId".to_owned(),
                Value::String(self.manager.thread_id.clone()),
            );
            params.insert(
                "requestId".to_owned(),
                Value::String(self.request_id.to_owned()),
            );
            if let PromptKind::Approval = self.kind {
                params.insert(
                    "response".to_owned(),
                    json!({ "kind": "approval", "approved": false }),
                );
            }
            self.manager
                .sink
                .send_notification("serverRequest/resolved", Value::Object(params));
        }
    }
}

impl InteractionManager {
    pub fn new(thread_id: impl Into<String>, sink: Arc<dyn HarnessEventSink>) -> Self {
        Self {
            thread_id: thread_id.into(),
            turn_id: None,
            sink,
            yolo: AtomicBool::new(false),
            require_file_change_approval: AtomicBool::new(false),
            emit_lock: Mutex::new(()),
            state: Mutex::new(InteractionState {
                pending: HashMap::new(),
                receipts: VecDeque::new(),
            }),
            prompt_timeout: Some(DEFAULT_PROMPT_TIMEOUT),
            view_show_take: Duration::from_millis(1_500),
            view_show_open: Duration::from_millis(20_000),
        }
    }

    /// Overrides how long `showFile` waits for a desktop window and for the file to open.
    pub fn with_view_show_timeouts(mut self, take: Duration, open: Duration) -> Self {
        self.view_show_take = take;
        self.view_show_open = open;
        self
    }

    /// Overrides the abandoned-prompt timeout (default [`DEFAULT_PROMPT_TIMEOUT`]). `None` or a
    /// zero duration disables it.
    pub fn with_prompt_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.prompt_timeout = timeout.filter(|d| !d.is_zero());
        self
    }

    pub fn with_turn_id(mut self, turn_id: impl Into<String>) -> Self {
        let tid = turn_id.into();
        if !tid.trim().is_empty() {
            self.turn_id = Some(tid);
        }
        self
    }

    pub fn with_yolo(mut self, yolo: bool) -> Self {
        self.yolo = AtomicBool::new(yolo);
        self
    }

    pub fn with_file_change_approval(mut self, required: bool) -> Self {
        self.require_file_change_approval = AtomicBool::new(required);
        self
    }

    pub fn matches_approval_policy(&self, yolo: bool, require_file_change_approval: bool) -> bool {
        self.yolo.load(Ordering::Acquire) == yolo
            && self.require_file_change_approval.load(Ordering::Acquire)
                == require_file_change_approval
    }

    pub fn set_approval_policy(&self, yolo: bool, require_file_change_approval: bool) {
        self.yolo.store(yolo, Ordering::Release);
        self.require_file_change_approval
            .store(require_file_change_approval, Ordering::Release);
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    pub fn owns_request_id(&self, request_id: &str) -> bool {
        let mut state = self.state.lock();
        if state.pending.contains_key(request_id) {
            return true;
        }
        state.prune_expired_receipts(Instant::now());
        state.receipts.iter().any(|r| r.request_id == request_id)
    }

    pub fn has_pending(&self) -> bool {
        !self.state.lock().pending.is_empty()
    }

    pub fn has_pending_approval(&self) -> bool {
        self.state
            .lock()
            .pending
            .values()
            .any(|p| matches!(p, PendingPrompt::Approval { .. }))
    }

    pub fn has_pending_ask(&self) -> bool {
        self.state
            .lock()
            .pending
            .values()
            .any(|p| matches!(p, PendingPrompt::UserInput { .. }))
    }

    /// Returns `(has_pending_approval, has_pending_ask)` from a single `state` lock acquisition.
    pub fn pending_flags(&self) -> (bool, bool) {
        let state = self.state.lock();
        let mut has_approval = false;
        let mut has_ask = false;
        for prompt in state.pending.values() {
            match prompt {
                PendingPrompt::Approval { .. } => has_approval = true,
                PendingPrompt::UserInput { .. } => has_ask = true,
                PendingPrompt::ViewShow { .. } => {}
            }
        }
        (has_approval, has_ask)
    }

    pub fn replay_pending_requests(&self) {
        let items: Vec<(String, String, Value)> = self
            .state
            .lock()
            .pending
            .iter()
            .filter_map(|(id, p)| match p {
                PendingPrompt::Approval { method, params, .. }
                | PendingPrompt::UserInput { method, params, .. } => {
                    Some((id.clone(), method.clone(), params.clone()))
                }
                PendingPrompt::ViewShow { .. } => None,
            })
            .collect();
        for (id, method, params) in items {
            self.sink.send_server_request(&id, &method, params);
        }
    }

    pub fn cancel_all_pending(&self, reason: &str) {
        let _emit = self.emit_lock.lock();
        let drained: Vec<(String, PendingPrompt)> = self.state.lock().pending.drain().collect();
        for (req_id, prompt) in drained {
            match prompt {
                PendingPrompt::Approval { tx, .. } => {
                    let _ = tx.send(Err(reason.to_owned()));
                    self.sink.send_notification(
                        "serverRequest/resolved",
                        json!({
                            "threadId": self.thread_id,
                            "requestId": req_id,
                            "response": { "kind": "approval", "approved": false },
                        }),
                    );
                }
                PendingPrompt::UserInput { tx, .. } => {
                    let _ = tx.send(Err(reason.to_owned()));
                    self.sink.send_notification(
                        "serverRequest/resolved",
                        json!({
                            "threadId": self.thread_id,
                            "requestId": req_id,
                            "response": { "kind": "ask", "answer": ASK_SKIP_TOKEN },
                        }),
                    );
                }
                PendingPrompt::ViewShow { tx, .. } => {
                    let _ = tx.send(Err(reason.to_owned()));
                }
            }
        }
    }

    /// Resolves an inbound client response (`{ id, result }`) for a server-initiated request.
    /// Enforces 5-minute / 128-entry receipt idempotency, rejects conflicting duplicate payloads
    /// (`-32602`), rejects unknown IDs (`-32600`), validates non-empty answers (or `ASK_SKIP_TOKEN`),
    /// and broadcasts `serverRequest/resolved`.
    pub fn resolve_client_response(
        &self,
        request_id: &str,
        result: &Value,
    ) -> Result<Value, JsonRpcLiteError> {
        let _emit = self.emit_lock.lock();
        let normalized_response = {
            let mut state = self.state.lock();
            let now = Instant::now();
            state.prune_expired_receipts(now);
            if let Some(prev) = state.receipts.iter().find(|r| r.request_id == request_id) {
                let kind = prev
                    .normalized_response
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let candidate = match kind {
                    "approval" => parse_approval_decision(result)
                        .map(|approved| json!({ "kind": "approval", "approved": approved })),
                    "ask" => parse_single_user_input_answer(result)
                        .ok()
                        .map(|answer| json!({ "kind": "ask", "answer": answer })),
                    "view" => Some(parse_view_shown(result)),
                    _ => None,
                };
                if candidate.as_ref() == Some(&prev.normalized_response) {
                    return Ok(json!({
                        "requestId": request_id,
                        "status": "already_applied",
                        "response": prev.normalized_response,
                    }));
                }
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_PARAMS,
                    format!("Conflicting duplicate response for server request '{request_id}'."),
                ));
            }

            let Some(entry) = state.pending.remove(request_id) else {
                // A late `cowork/view/show` reply is not a client mistake.
                if request_id.starts_with("show_") {
                    return Ok(json!({
                        "requestId": request_id,
                        "status": "already_applied",
                    }));
                }
                return Err(JsonRpcLiteError::new(
                    error_codes::INVALID_REQUEST,
                    format!("Unknown or expired server requestId '{request_id}'."),
                ));
            };

            let normalized_response = match entry {
                PendingPrompt::Approval { method, params, tx } => {
                    match parse_approval_decision(result) {
                        Some(approved) => {
                            let _ = tx.send(Ok(approved));
                            json!({ "kind": "approval", "approved": approved })
                        }
                        None => {
                            state.pending.insert(
                                request_id.to_owned(),
                                PendingPrompt::Approval { method, params, tx },
                            );
                            return Err(JsonRpcLiteError::new(
                                error_codes::INVALID_PARAMS,
                                "Approval response must include boolean 'approved' or 'decision' ('accept'/'decline').",
                            ));
                        }
                    }
                }
                PendingPrompt::UserInput { method, params, tx } => {
                    match parse_single_user_input_answer(result) {
                        Ok(answer) => {
                            let _ = tx.send(Ok(answer.clone()));
                            json!({ "kind": "ask", "answer": answer })
                        }
                        Err(validation_msg) => {
                            // Put the prompt back and drop `state` before calling the sink so
                            // callers locking `emit_gate`/`sessions` -> `state` cannot deadlock;
                            // `_emit` stays held across `send_server_request` so a concurrent
                            // `cancel_all_pending` cannot emit `serverRequest/resolved` ahead of
                            // the re-emitted prompt.
                            state.pending.insert(
                                request_id.to_owned(),
                                PendingPrompt::UserInput {
                                    method: method.clone(),
                                    params: params.clone(),
                                    tx,
                                },
                            );
                            drop(state);
                            self.sink.send_server_request(request_id, &method, params);
                            return Err(JsonRpcLiteError::new(
                                error_codes::INVALID_PARAMS,
                                validation_msg,
                            ));
                        }
                    }
                }
                PendingPrompt::ViewShow { tx, .. } => {
                    let shown = parse_view_shown(result);
                    let _ = tx.send(Ok(shown.clone()));
                    // Not journaled and not a question: a late extra reply is not a conflict.
                    drop(state);
                    return Ok(json!({
                        "requestId": request_id,
                        "status": "applied",
                        "response": { "kind": "view", "shown": shown },
                    }));
                }
            };

            if state.receipts.len() >= MAX_RECEIPT_LEDGER_SIZE {
                state.receipts.pop_front();
            }
            state.receipts.push_back(CompletedReceipt {
                request_id: request_id.to_owned(),
                normalized_response: normalized_response.clone(),
                recorded_at: now,
            });
            normalized_response
        };

        if normalized_response.get("kind").and_then(Value::as_str) != Some("view") {
            self.sink.send_notification(
                "serverRequest/resolved",
                json!({
                    "threadId": self.thread_id,
                    "requestId": request_id,
                    "response": normalized_response,
                }),
            );
        }

        Ok(json!({
            "requestId": request_id,
            "status": "applied",
            "response": normalized_response,
        }))
    }

    /// Waits for the client's answer to a pending prompt, bounded by the abandoned-prompt
    /// timeout. On expiry the request is removed, resolved (approval: denied, ask: rejected) and
    /// `serverRequest/resolved` is broadcast so clients drop the stale prompt.
    async fn await_prompt<T>(
        &self,
        request_id: &str,
        kind: PromptKind,
        mut rx: oneshot::Receiver<Result<T, String>>,
        cancelled_message: &str,
    ) -> Result<T, String>
    where
        T: TimedOutPrompt,
    {
        let mut guard = PendingPromptGuard {
            manager: self,
            request_id,
            kind,
            armed: true,
        };
        let Some(timeout) = self.prompt_timeout else {
            let outcome = rx.await.map_err(|_| cancelled_message.to_owned())?;
            guard.armed = false;
            return outcome;
        };
        match tokio::time::timeout(timeout, &mut rx).await {
            Ok(res) => {
                guard.armed = false;
                res.map_err(|_| cancelled_message.to_owned())?
            }
            Err(_) => {
                // Only act if still pending: a response (or cancellation) that won the race has
                // already removed the entry and sent on the channel. Scope `_emit` outside the
                // fallback `rx.await` so the guard is never held across an await point.
                let timed_out = {
                    let _emit = self.emit_lock.lock();
                    if self.state.lock().pending.remove(request_id).is_some() {
                        guard.armed = false;
                        let response = match kind {
                            PromptKind::Approval => {
                                Some(json!({ "kind": "approval", "approved": false }))
                            }
                            PromptKind::Ask => None,
                        };
                        let mut params = Map::new();
                        params.insert("threadId".to_owned(), Value::String(self.thread_id.clone()));
                        params.insert("requestId".to_owned(), Value::String(request_id.to_owned()));
                        if let Some(response) = response {
                            params.insert("response".to_owned(), response);
                        }
                        self.sink
                            .send_notification("serverRequest/resolved", Value::Object(params));
                        true
                    } else {
                        false
                    }
                };
                if !timed_out {
                    let outcome = rx.await.map_err(|_| cancelled_message.to_owned())?;
                    guard.armed = false;
                    return outcome;
                }
                let label = match kind {
                    PromptKind::Approval => "approval",
                    PromptKind::Ask => "ask",
                };
                let suffix = match kind {
                    PromptKind::Approval => "; denying",
                    PromptKind::Ask => "",
                };
                let log = SessionLogNotification::warn(
                    self.thread_id.clone(),
                    format!("[warn] {label} {request_id} timed out without a response{suffix}"),
                );
                self.sink
                    .send_notification("cowork/log", log.to_json_value());
                T::timed_out()
            }
        }
    }

    /// Inserts `prompt` into `pending` and emits the initial server request while holding
    /// `emit_lock` (dropping `state` before invoking `sink`) so a concurrent `cancel_all_pending`
    /// cannot emit `serverRequest/resolved` ahead of the prompt.
    fn insert_and_emit_prompt(&self, request_id: &str, prompt: PendingPrompt) {
        let (method, params) = match &prompt {
            PendingPrompt::Approval { method, params, .. }
            | PendingPrompt::UserInput { method, params, .. }
            | PendingPrompt::ViewShow { method, params, .. } => (method.clone(), params.clone()),
        };
        let _emit = self.emit_lock.lock();
        let mut state = self.state.lock();
        state.pending.insert(request_id.to_owned(), prompt);
        drop(state);
        self.sink.send_server_request(request_id, &method, params);
    }

    fn build_base_request_params(&self, request_id: &str, item_id: String) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("threadId".to_owned(), Value::String(self.thread_id.clone()));
        if let Some(ref tid) = self.turn_id {
            map.insert("turnId".to_owned(), Value::String(tid.clone()));
        }
        map.insert("requestId".to_owned(), Value::String(request_id.to_owned()));
        map.insert("itemId".to_owned(), Value::String(item_id));
        map
    }
}

/// Outcome of a prompt nobody answered before the abandoned-prompt timeout.
trait TimedOutPrompt: Sized {
    fn timed_out() -> Result<Self, String>;
}

impl TimedOutPrompt for bool {
    /// Fail safe: an abandoned approval denies, never silently runs.
    fn timed_out() -> Result<Self, String> {
        Ok(false)
    }
}

impl TimedOutPrompt for String {
    fn timed_out() -> Result<Self, String> {
        Err(ASK_TIMEOUT_MESSAGE.to_owned())
    }
}

/// Normalizes an approval reply to approve/deny, or `None` when the payload is invalid.
///
/// Legacy parity (`transportAdapter.ts`): ANY denial signal wins. `approved: false` or an
/// explicit denying `decision` rejects even when the other field says approve, so
/// `{"approved": true, "decision": "decline"}` denies. A `decision` that is present but not
/// recognized makes the payload invalid (the legacy schema was a closed enum) unless a denial
/// signal already settled it.
fn parse_approval_decision(result: &Value) -> Option<bool> {
    let approved = result.get("approved").and_then(Value::as_bool);
    let decision = result
        .get("decision")
        .filter(|d| !d.is_null())
        .map(|d| match d.as_str() {
            Some("accept" | "acceptForSession" | "approve" | "approved") => Some(true),
            Some("decline" | "reject" | "cancel" | "deny" | "rejected") => Some(false),
            _ => None,
        });
    if approved == Some(false) || decision == Some(Some(false)) {
        return Some(false);
    }
    if decision == Some(None) {
        return None;
    }
    if approved == Some(true) || decision == Some(Some(true)) {
        return Some(true);
    }
    result.as_bool()
}

/// Joins the text of `text` / `inputText` content parts (legacy `extractJsonRpcTextInput`).
fn extract_content_text(content: &[Value]) -> String {
    content
        .iter()
        .filter_map(|part| match part.get("type").and_then(Value::as_str) {
            Some("text" | "inputText") => part.get("text").and_then(Value::as_str),
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

fn parse_single_user_input_answer(result: &Value) -> Result<String, String> {
    if result.get("skipped").and_then(Value::as_bool) == Some(true) {
        return Ok(ASK_SKIP_TOKEN.to_owned());
    }

    if let Some(ans_str) = result.get("answer").and_then(Value::as_str) {
        if ans_str.trim().is_empty() {
            return Err(format!(
                "Answer cannot be empty. Provide a response or '{ASK_SKIP_TOKEN}' to skip."
            ));
        }
        return Ok(ans_str.to_owned());
    }

    // Content-part replies: `{"content": [{"type": "text", "text": "Looks good"}]}`.
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        let text = extract_content_text(content);
        if text.is_empty() {
            return Err(format!(
                "Answer cannot be empty. Provide a response or '{ASK_SKIP_TOKEN}' to skip."
            ));
        }
        return Ok(text);
    }

    if let Some(s) = result.as_str() {
        if s.trim().is_empty() {
            return Err(format!(
                "Answer cannot be empty. Provide a response or '{ASK_SKIP_TOKEN}' to skip."
            ));
        }
        return Ok(s.to_owned());
    }

    if let Some(ans_obj) = result.get("answers").and_then(Value::as_object)
        && let Some((_, val)) = ans_obj.iter().next()
    {
        let extracted = match val {
            Value::String(s) => s.clone(),
            Value::Object(o) => o
                .get("answers")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            Value::Array(a) => a
                .first()
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            _ => String::new(),
        };
        if extracted.trim().is_empty() {
            return Err(format!(
                "Answer cannot be empty. Provide a response or '{ASK_SKIP_TOKEN}' to skip."
            ));
        }
        return Ok(extracted);
    }

    Err("User input response must include 'answer', text 'content', or 'skipped: true'.".to_owned())
}

fn parse_view_shown(result: &Value) -> Value {
    let status = result.get("status").and_then(Value::as_str).unwrap_or("");
    let detail = result
        .get("detail")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match status {
        "shown" | "opened" | "offered" | "later" | "failed" => {
            let mut shown = json!({ "status": status });
            if let Some(detail) = detail {
                shown["detail"] = Value::String(detail.to_owned());
            }
            shown
        }
        _ => json!({
            "status": "failed",
            "detail": "The app couldn't show it."
        }),
    }
}

#[async_trait]
impl ApprovalHandler for InteractionManager {
    async fn approve_command(&self, req: ApprovalDecisionRequest) -> Result<bool, String> {
        if self.yolo.load(Ordering::Acquire) {
            return Ok(true);
        }
        let request_id = format!("req_cmd_{}", Uuid::new_v4());
        let method = "item/commandExecution/requestApproval".to_owned();
        let is_sandbox_escalation = req.reason == "sandbox_denied";
        let reason = if is_sandbox_escalation {
            "sandbox_denied_escalation".to_owned()
        } else if req.reason.trim().is_empty() {
            "requires_manual_review".to_owned()
        } else {
            req.reason
        };

        let mut params_map =
            self.build_base_request_params(&request_id, format!("commandExecution:{request_id}"));
        params_map.insert("command".to_owned(), Value::String(req.command));
        params_map.insert("dangerous".to_owned(), Value::Bool(true));
        params_map.insert("reason".to_owned(), Value::String(reason));
        if let Some(title) = req.title.filter(|s| !s.trim().is_empty()) {
            params_map.insert("title".to_owned(), Value::String(title));
        }
        if let Some(detail) = req.detail.filter(|s| !s.trim().is_empty()) {
            params_map.insert("detail".to_owned(), Value::String(detail));
        }
        if let Some(cat) = req
            .category
            .filter(|c| matches!(c.as_str(), "filesystem" | "network"))
        {
            params_map.insert("category".to_owned(), Value::String(cat));
        }
        let params = Value::Object(params_map);

        let (tx, rx) = oneshot::channel();
        self.insert_and_emit_prompt(&request_id, PendingPrompt::Approval { method, params, tx });
        self.await_prompt(
            &request_id,
            PromptKind::Approval,
            rx,
            "Approval prompt cancelled.",
        )
        .await
    }

    async fn approve_file_change(&self, path: &Path, reason: Option<&str>) -> Result<bool, String> {
        if self.yolo.load(Ordering::Acquire)
            || !self.require_file_change_approval.load(Ordering::Acquire)
        {
            return Ok(true);
        }
        let request_id = format!("req_file_{}", Uuid::new_v4());
        let method = "item/commandExecution/requestApproval".to_owned();
        let reason_str = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("requires_manual_review")
            .to_owned();

        let mut params_map =
            self.build_base_request_params(&request_id, format!("commandExecution:{request_id}"));
        params_map.insert(
            "command".to_owned(),
            Value::String(format!("apply_patch {}", path.display())),
        );
        params_map.insert("dangerous".to_owned(), Value::Bool(false));
        params_map.insert("reason".to_owned(), Value::String(reason_str));
        params_map.insert(
            "detail".to_owned(),
            Value::String(format!("Modify file {}", path.display())),
        );
        params_map.insert(
            "category".to_owned(),
            Value::String("filesystem".to_owned()),
        );
        let params = Value::Object(params_map);

        let (tx, rx) = oneshot::channel();
        self.insert_and_emit_prompt(&request_id, PendingPrompt::Approval { method, params, tx });
        self.await_prompt(
            &request_id,
            PromptKind::Approval,
            rx,
            "File approval prompt cancelled.",
        )
        .await
    }

    async fn ask_user(
        &self,
        question: &str,
        options: Option<Vec<String>>,
    ) -> Result<String, String> {
        let request_id = format!("req_ask_{}", Uuid::new_v4());
        let method = "item/tool/requestUserInput".to_owned();
        let mut params_map =
            self.build_base_request_params(&request_id, format!("requestUserInput:{request_id}"));
        params_map.insert("question".to_owned(), Value::String(question.to_owned()));
        if let Some(opts) = options {
            params_map.insert(
                "options".to_owned(),
                Value::Array(opts.into_iter().map(Value::String).collect()),
            );
        }
        let params = Value::Object(params_map);

        let (tx, rx) = oneshot::channel();
        self.insert_and_emit_prompt(&request_id, PendingPrompt::UserInput { method, params, tx });
        self.await_prompt(
            &request_id,
            PromptKind::Ask,
            rx,
            "User input prompt cancelled.",
        )
        .await
    }

    async fn ask_user_structured(
        &self,
        questions: Vec<StructuredUserQuestion>,
    ) -> Result<BTreeMap<String, String>, String> {
        let mut out = BTreeMap::new();
        for q in questions {
            let opt_labels = q
                .options
                .map(|opts| opts.into_iter().map(|o| o.label).collect::<Vec<_>>());
            let ans = self.ask_user(&q.question, opt_labels).await?;
            out.insert(q.id, ans);
        }
        Ok(out)
    }

    async fn show_file(&self, view: Value) -> Result<Value, String> {
        let take = self.view_show_take;
        let began = Instant::now();
        while !self.sink.view_show_ready() {
            if began.elapsed() >= take {
                return Err(NO_DESKTOP_WINDOW.to_owned());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let request_id = format!("show_{}", Uuid::new_v4());
        let method = VIEW_SHOW.to_owned();
        let mut params = Map::new();
        params.insert("threadId".to_owned(), Value::String(self.thread_id.clone()));
        if let Some(ref tid) = self.turn_id {
            params.insert("turnId".to_owned(), Value::String(tid.clone()));
        }
        params.insert("requestId".to_owned(), Value::String(request_id.clone()));
        match view {
            Value::Object(fields) => {
                for (key, value) in fields {
                    params.entry(key).or_insert(value);
                }
            }
            _ => return Err("Invalid request.".to_owned()),
        }
        let params = Value::Object(params);

        let (tx, rx) = oneshot::channel();
        self.insert_and_emit_prompt(&request_id, PendingPrompt::ViewShow { method, params, tx });

        match tokio::time::timeout(self.view_show_open, rx).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err("Turn interrupted.".to_owned()),
            Err(_) => {
                let _emit = self.emit_lock.lock();
                self.state.lock().pending.remove(&request_id);
                Ok(json!({
                    "status": "opened",
                    "detail": "It is still opening."
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct RecordingSink {
        notifications: Mutex<Vec<(String, Value)>>,
        requests: Mutex<Vec<(String, String, Value)>>,
        view_show: AtomicBool,
    }

    impl HarnessEventSink for RecordingSink {
        fn send_notification(&self, method: &str, params: Value) {
            self.notifications.lock().push((method.to_owned(), params));
        }
        fn send_server_request(&self, request_id: &str, method: &str, params: Value) {
            self.requests
                .lock()
                .push((request_id.to_owned(), method.to_owned(), params));
        }
        fn view_show_ready(&self) -> bool {
            self.view_show.load(Ordering::Acquire)
        }
    }

    impl RecordingSink {
        fn resolved_for(&self, request_id: &str) -> Vec<Value> {
            self.notifications
                .lock()
                .iter()
                .filter(|(m, p)| m == "serverRequest/resolved" && p["requestId"] == request_id)
                .map(|(_, p)| p.clone())
                .collect()
        }

        fn only_request_id(&self) -> String {
            let requests = self.requests.lock();
            assert_eq!(requests.len(), 1, "exactly one server request expected");
            requests[0].0.clone()
        }
    }

    const SHORT: Duration = Duration::from_millis(50);

    fn manager(timeout: Option<Duration>) -> (Arc<RecordingSink>, InteractionManager) {
        let sink = Arc::new(RecordingSink::default());
        let im = InteractionManager::new("thread-1", sink.clone() as Arc<dyn HarnessEventSink>)
            .with_turn_id("turn-1")
            .with_file_change_approval(true)
            .with_prompt_timeout(timeout);
        (sink, im)
    }

    fn command_request() -> ApprovalDecisionRequest {
        ApprovalDecisionRequest {
            title: None,
            command: "rm -rf build".to_owned(),
            reason: String::new(),
            detail: None,
            category: None,
            cwd: std::env::temp_dir(),
        }
    }

    #[test]
    fn default_prompt_timeout_matches_legacy_thirty_minutes() {
        assert_eq!(DEFAULT_PROMPT_TIMEOUT, Duration::from_secs(1800));
        let (_, im) = manager(Some(DEFAULT_PROMPT_TIMEOUT));
        assert_eq!(im.prompt_timeout, Some(DEFAULT_PROMPT_TIMEOUT));
        let im = InteractionManager::new("t", Arc::new(RecordingSink::default()));
        assert_eq!(im.prompt_timeout, Some(DEFAULT_PROMPT_TIMEOUT));
        let (_, im) = manager(Some(Duration::ZERO));
        assert_eq!(
            im.prompt_timeout, None,
            "a zero timeout disables the backstop"
        );
    }

    #[tokio::test]
    async fn abandoned_ask_times_out_rejects_and_broadcasts_resolution() {
        let (sink, im) = manager(Some(SHORT));
        let result = im.ask_user("Which branch?", None).await;
        assert_eq!(result, Err(ASK_TIMEOUT_MESSAGE.to_owned()));

        let request_id = sink.only_request_id();
        assert!(!im.has_pending_ask());
        assert!(!im.owns_request_id(&request_id));
        let resolved = sink.resolved_for(&request_id);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0]["threadId"], "thread-1");
        assert!(
            resolved[0].get("response").is_none(),
            "a timed-out ask carries no response (legacy parity)"
        );

        // A late answer after expiry is treated as unknown/expired.
        let late = im
            .resolve_client_response(&request_id, &json!({ "answer": "main" }))
            .expect_err("expired request");
        assert_eq!(late.code, error_codes::INVALID_REQUEST);
    }

    #[tokio::test]
    async fn abandoned_command_approval_times_out_as_denied() {
        let (sink, im) = manager(Some(SHORT));
        let result = im.approve_command(command_request()).await;
        assert_eq!(
            result,
            Ok(false),
            "an abandoned approval must deny, never run"
        );

        let request_id = sink.only_request_id();
        assert!(!im.has_pending_approval());
        let resolved = sink.resolved_for(&request_id);
        assert_eq!(resolved.len(), 1);
        assert_eq!(
            resolved[0]["response"],
            json!({ "kind": "approval", "approved": false })
        );
    }

    #[tokio::test]
    async fn abandoned_file_change_approval_times_out_as_denied() {
        let (sink, im) = manager(Some(SHORT));
        let result = im
            .approve_file_change(Path::new("/tmp/x.txt"), Some("edit"))
            .await;
        assert_eq!(result, Ok(false));

        let request_id = sink.only_request_id();
        assert!(!im.has_pending_approval());
        assert_eq!(
            sink.resolved_for(&request_id)[0]["response"],
            json!({ "kind": "approval", "approved": false })
        );
    }

    #[tokio::test]
    async fn answer_before_timeout_wins_and_timeout_does_not_fire() {
        let (sink, im) = manager(Some(Duration::from_millis(300)));
        let im = Arc::new(im);
        let waiter = {
            let im = Arc::clone(&im);
            tokio::spawn(async move { im.approve_command(command_request()).await })
        };
        let request_id = loop {
            if let Some(id) = sink.requests.lock().first().map(|r| r.0.clone()) {
                break id;
            }
            tokio::task::yield_now().await;
        };
        im.resolve_client_response(&request_id, &json!({ "decision": "accept" }))
            .expect("answer applied");
        assert_eq!(waiter.await.unwrap(), Ok(true));

        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            sink.resolved_for(&request_id).len(),
            1,
            "only the client's resolution is broadcast; no timeout fires afterwards"
        );
    }

    #[tokio::test]
    async fn disabled_timeout_keeps_waiting_for_an_answer() {
        let (sink, im) = manager(None);
        let im = Arc::new(im);
        let waiter = {
            let im = Arc::clone(&im);
            tokio::spawn(async move { im.ask_user("Continue?", None).await })
        };
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!waiter.is_finished());
        assert!(im.has_pending_ask());
        let request_id = sink.only_request_id();
        im.resolve_client_response(&request_id, &json!({ "answer": "yes" }))
            .expect("answer applied");
        assert_eq!(waiter.await.unwrap(), Ok("yes".to_owned()));
    }

    #[tokio::test]
    async fn approval_policy_updates_and_has_pending_reflect_live_state() {
        let sink = Arc::new(RecordingSink::default());
        let im = Arc::new(
            InteractionManager::new("thread-1", sink.clone() as Arc<dyn HarnessEventSink>)
                .with_yolo(true)
                .with_prompt_timeout(None),
        );
        assert!(!im.has_pending());
        assert!(im.matches_approval_policy(true, false));
        assert!(!im.matches_approval_policy(false, false));
        assert_eq!(im.approve_command(command_request()).await, Ok(true));
        assert_eq!(
            im.approve_file_change(Path::new("a.txt"), None).await,
            Ok(true)
        );
        assert!(sink.requests.lock().is_empty());

        im.set_approval_policy(false, true);
        assert!(im.matches_approval_policy(false, true));
        assert!(!im.matches_approval_policy(true, false));

        let cmd_waiter = {
            let im = Arc::clone(&im);
            tokio::spawn(async move { im.approve_command(command_request()).await })
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let cmd_req_id = loop {
            if let Some(req) = sink.requests.lock().first() {
                break req.0.clone();
            }
            assert!(
                Instant::now() < deadline,
                "command approval was not emitted"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert!(im.has_pending());
        im.resolve_client_response(&cmd_req_id, &json!({ "decision": "decline" }))
            .expect("decline applied");
        assert_eq!(cmd_waiter.await.unwrap(), Ok(false));
        assert!(!im.has_pending());

        let file_waiter = {
            let im = Arc::clone(&im);
            tokio::spawn(async move {
                im.approve_file_change(Path::new("a.txt"), Some("edit"))
                    .await
            })
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let file_req_id = loop {
            if let Some(req) = sink.requests.lock().get(1) {
                break req.0.clone();
            }
            assert!(Instant::now() < deadline, "file approval was not emitted");
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert!(im.has_pending());
        im.resolve_client_response(&file_req_id, &json!({ "decision": "accept" }))
            .expect("accept applied");
        assert_eq!(file_waiter.await.unwrap(), Ok(true));
        assert!(!im.has_pending());
    }

    #[tokio::test]
    async fn invalid_ask_reemit_orders_before_concurrent_cancel_without_holding_state() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::{OnceLock, Weak, mpsc};

        struct OrderingSink {
            manager: OnceLock<Weak<InteractionManager>>,
            first_req_id: Mutex<Option<String>>,
            request_calls: AtomicUsize,
            reemit_entered_tx: Mutex<Option<mpsc::Sender<()>>>,
            events: Mutex<Vec<&'static str>>,
        }

        impl HarnessEventSink for OrderingSink {
            fn send_notification(&self, method: &str, _params: Value) {
                if method == "serverRequest/resolved" {
                    self.events.lock().push("resolved");
                }
            }

            fn send_server_request(&self, request_id: &str, _method: &str, _params: Value) {
                if self.request_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    *self.first_req_id.lock() = Some(request_id.to_owned());
                    return;
                }
                // Reading `pending_flags` inside the sink must not deadlock (`state` is unlocked).
                let im = self
                    .manager
                    .get()
                    .and_then(Weak::upgrade)
                    .expect("manager registered");
                assert_eq!(im.pending_flags(), (false, true));
                if let Some(tx) = self.reemit_entered_tx.lock().take() {
                    let _ = tx.send(());
                }
                std::thread::sleep(Duration::from_millis(40));
                self.events.lock().push("reemit");
            }
        }

        let (reemit_entered_tx, reemit_entered_rx) = mpsc::channel();
        let sink = Arc::new(OrderingSink {
            manager: OnceLock::new(),
            first_req_id: Mutex::new(None),
            request_calls: AtomicUsize::new(0),
            reemit_entered_tx: Mutex::new(Some(reemit_entered_tx)),
            events: Mutex::new(Vec::new()),
        });
        let im = Arc::new(
            InteractionManager::new("thread-1", sink.clone() as Arc<dyn HarnessEventSink>)
                .with_prompt_timeout(None),
        );
        assert!(sink.manager.set(Arc::downgrade(&im)).is_ok());

        let waiter = {
            let im = Arc::clone(&im);
            tokio::spawn(async move { im.ask_user("Name?", None).await })
        };
        let req_id = loop {
            if let Some(id) = sink.first_req_id.lock().clone() {
                break id;
            }
            tokio::task::yield_now().await;
        };

        let canceller = {
            let im = Arc::clone(&im);
            std::thread::spawn(move || {
                reemit_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("re-emit entered");
                im.cancel_all_pending("cancelled");
            })
        };

        let err = im
            .resolve_client_response(&req_id, &json!({ "answer": "   " }))
            .expect_err("blank answer must fail validation");
        assert_eq!(err.code, error_codes::INVALID_PARAMS);

        canceller.join().expect("canceller thread finished");
        assert_eq!(waiter.await.unwrap(), Err("cancelled".to_owned()));
        assert_eq!(im.pending_flags(), (false, false));
        assert_eq!(*sink.events.lock(), vec!["reemit", "resolved"]);
    }

    #[tokio::test]
    async fn initial_prompt_emit_orders_before_concurrent_cancel_without_holding_state() {
        use std::sync::{OnceLock, Weak, mpsc};

        struct OrderingSink {
            manager: OnceLock<Weak<InteractionManager>>,
            emit_entered_tx: Mutex<Option<mpsc::Sender<()>>>,
            events: Mutex<Vec<&'static str>>,
        }

        impl HarnessEventSink for OrderingSink {
            fn send_notification(&self, method: &str, _params: Value) {
                if method == "serverRequest/resolved" {
                    self.events.lock().push("resolved");
                }
            }

            fn send_server_request(&self, _request_id: &str, _method: &str, _params: Value) {
                // Reading `pending_flags` inside the sink must not deadlock (`state` is unlocked).
                let im = self
                    .manager
                    .get()
                    .and_then(Weak::upgrade)
                    .expect("manager registered");
                assert_eq!(im.pending_flags(), (true, false));
                if let Some(tx) = self.emit_entered_tx.lock().take() {
                    let _ = tx.send(());
                }
                std::thread::sleep(Duration::from_millis(40));
                self.events.lock().push("emit");
            }
        }

        let (emit_entered_tx, emit_entered_rx) = mpsc::channel();
        let sink = Arc::new(OrderingSink {
            manager: OnceLock::new(),
            emit_entered_tx: Mutex::new(Some(emit_entered_tx)),
            events: Mutex::new(Vec::new()),
        });
        let im = Arc::new(
            InteractionManager::new("thread-1", sink.clone() as Arc<dyn HarnessEventSink>)
                .with_prompt_timeout(None),
        );
        assert!(sink.manager.set(Arc::downgrade(&im)).is_ok());

        let canceller = {
            let im = Arc::clone(&im);
            std::thread::spawn(move || {
                emit_entered_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("emit entered");
                im.cancel_all_pending("cancelled");
            })
        };

        let result = im.approve_command(command_request()).await;
        canceller.join().expect("canceller thread finished");
        assert_eq!(result, Err("cancelled".to_owned()));
        assert_eq!(im.pending_flags(), (false, false));
        assert_eq!(*sink.events.lock(), vec!["emit", "resolved"]);
    }

    #[tokio::test]
    async fn show_file_fails_when_no_desktop_window_follows_the_chat() {
        let (sink, im) = manager(None);
        let im = im.with_view_show_timeouts(Duration::from_millis(20), Duration::from_millis(50));
        let result = im.show_file(json!({ "path": "/project/notes.md" })).await;
        assert_eq!(result, Err(NO_DESKTOP_WINDOW.to_owned()));
        assert!(sink.requests.lock().is_empty());
        assert_eq!(im.pending_flags(), (false, false));
    }

    #[tokio::test]
    async fn show_file_sends_only_a_view_show_request_and_applies_the_client_reply() {
        let (sink, im) = manager(None);
        sink.view_show.store(true, Ordering::Release);
        let waiter = {
            let im = Arc::new(im);
            let handle = Arc::clone(&im);
            let join = tokio::spawn(async move {
                handle
                    .show_file(json!({ "path": "/project/notes.md", "line": 14 }))
                    .await
            });
            (im, join)
        };
        let request_id = loop {
            if let Some((id, method, params)) = sink.requests.lock().first().cloned() {
                assert_eq!(method, VIEW_SHOW);
                assert_eq!(params["threadId"], "thread-1");
                assert_eq!(params["path"], "/project/notes.md");
                assert_eq!(params["line"], 14);
                assert!(id.starts_with("show_"), "{id}");
                break id;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(waiter.0.pending_flags(), (false, false));
        let applied = waiter
            .0
            .resolve_client_response(
                &request_id,
                &json!({ "status": "shown", "detail": "line 14" }),
            )
            .unwrap();
        assert_eq!(applied["status"], "applied");
        let result = waiter.1.await.unwrap().unwrap();
        assert_eq!(result, json!({ "status": "shown", "detail": "line 14" }));
        assert!(sink.resolved_for(&request_id).is_empty());
        assert!(!waiter.0.has_pending());
    }

    #[tokio::test]
    async fn show_file_is_not_replayed_and_a_late_reply_is_not_a_client_error() {
        let (sink, im) = manager(None);
        sink.view_show.store(true, Ordering::Release);
        let im = Arc::new(im);
        let join = {
            let im = Arc::clone(&im);
            tokio::spawn(async move { im.show_file(json!({ "path": "/project/a.rs" })).await })
        };
        let request_id = loop {
            if let Some(id) = sink.requests.lock().first().map(|r| r.0.clone()) {
                break id;
            }
            tokio::task::yield_now().await;
        };
        im.replay_pending_requests();
        assert_eq!(sink.requests.lock().len(), 1);
        im.resolve_client_response(&request_id, &json!({ "status": "opened" }))
            .unwrap();
        assert_eq!(join.await.unwrap().unwrap()["status"], "opened");
        let late = im.resolve_client_response(&request_id, &json!({ "status": "shown" }));
        assert_eq!(late.unwrap()["status"], "already_applied");
    }
}
