use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use base64_helper::decode_base64_permissive;
use cowork_config::sync::{Mutex, RwLock};
use cowork_config::{
    AgentConfig, ChildModelRoutingMode, EDITABLE_PROVIDER_OPTION_SECTIONS, LoadConfigOptions,
    ModelRegistry, ProjectConfigPatch, ProviderName, ToolCallingPatch, ToolCallingStrategy,
    canonicalize_sync, get_ai_coworker_paths, get_one_off_chats_root, is_inside,
    legacy_model_alias, load_config, normalize_child_routing_config, normalize_lexical_path,
    persist_project_config_patch, reconcile_reasoning_provider_options, same_workspace_path,
};
use cowork_protocol::{
    CommandInfo, CreationPreflightParams, CreationPreflightResult, CreationReadinessCheck,
    CreationRepairAction, HarnessContextInput, JsonRpcLiteError, JsonRpcLiteId,
    JsonRpcLiteNotification, JsonRpcLiteOutbound, JsonRpcLiteRequest, JsonRpcThread,
    PersistedJournalEventView, ProjectedTurn, ReplayHealth, RuntimeDiagnosticsDbLocks,
    RuntimeDiagnosticsJournal, RuntimeDiagnosticsPayload, RuntimeDiagnosticsProgress,
    RuntimeDiagnosticsReadResult, RuntimeDiagnosticsSendQueue, RuntimeDiagnosticsStartup,
    ThreadStatus, ThreadTurnProjector, TurnInput, TurnStartParams, error_codes,
};
use cowork_storage::{
    PersistedSessionMutation, PersistedSessionRecord, PersistedSessionSnapshotData,
    PersistedThreadMetadata, PersistedThreadMetadataPatch, SessionDb, SessionKind,
    SessionPersistenceStatus, SessionTitleSource, ThreadJournal, ThreadJournalEventInput,
    ThreadSection, UpsertThreadSectionInput,
};
use regex::Regex;
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use crate::http_desktop::WebDesktopService;
use crate::send_queue::{SendEnqueueOutcome, SendSinkOutcome, SocketSendQueue};
use crate::startup::MobileH3AdminState;

/// Atomically removes `key` when `pred(key, value)` holds under `map`'s write lock, returning
/// the removed `(K, V)` so the caller drops `V` after the lock is released.
pub(crate) fn map_remove_if<K, V, Q>(
    map: &RwLock<HashMap<K, V>>,
    key: &Q,
    pred: impl FnOnce(&K, &V) -> bool,
) -> Option<(K, V)>
where
    K: Eq + std::hash::Hash + std::borrow::Borrow<Q>,
    Q: Eq + std::hash::Hash + ?Sized,
{
    let mut guard = map.write();
    if guard.get_key_value(key).is_some_and(|(k, v)| pred(k, v)) {
        guard.remove_entry(key)
    } else {
        None
    }
}

pub const DEFAULT_IDLE_EVICTION_SWEEP_INTERVAL: Duration = Duration::from_secs(60);
pub const DEFAULT_SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const THREAD_READ_JOURNAL_BATCH_SIZE: usize = 250;
/// Workspace RPCs whose `cwd` may name a directory that is not a workspace yet.
const UNREGISTERED_WORKSPACE_METHODS: &[&str] = &["cowork/creation/preflight"];
/// TS `MAX_ATTACHMENT_UPLOAD_BASE64_SIZE`: the base64 length of a 100 MB upload.
const MAX_ATTACHMENT_UPLOAD_BASE64_SIZE: usize = (100usize * 1024 * 1024).div_ceil(3) * 4;

fn fallback_backup_dir_name() -> String {
    #[cfg(unix)]
    {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        format!("cowork-session-backups-{}", unsafe { libc::geteuid() })
    }
    #[cfg(not(unix))]
    {
        "cowork-session-backups".to_owned()
    }
}

/// Turn id of the synthetic leading turn `thread/read` uses for unjournaled seed messages
/// (matches the TS thread-management `readThread` "seed" turn).
const SEED_TURN_ID: &str = "seed";

/// Journal marker recording how many stored messages a thread already had when its first
/// journaled turn started, for threads created without a `thread/started` marker (legacy
/// `sessions/*.json` imports, external conversation imports, sessions persisted before any
/// journaling). `internal/` events are never replayed to clients.
const THREAD_SEED_EVENT: &str = "internal/threadSeed";

/// How many conversation messages precede the journal: `thread.messageCount` from a
/// `thread/started` payload (non-zero for forks, which copy the source's messages without
/// journaling them) or `messageCount` from a [`THREAD_SEED_EVENT`] marker.
fn journal_seed_message_count(event_type: &str, payload: &Value) -> Option<usize> {
    let count = match event_type {
        "thread/started" => payload.pointer("/thread/messageCount"),
        THREAD_SEED_EVENT => payload.get("messageCount"),
        _ => return None,
    };
    count
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

/// A user/assistant text message from a thread's persisted history.
struct SeedMessage {
    id: String,
    role: &'static str,
    ts: String,
    text: String,
    annotations: Vec<Value>,
}

/// Persisted user/assistant text messages the journal does not cover.
///
/// Before any journal activity the whole history is shown. Afterwards only the prefix that
/// predates the journal (the `thread/started` `messageCount` of a fork's copied conversation,
/// or the [`THREAD_SEED_EVENT`] count of an imported/pre-journal thread) is kept; later
/// messages are already represented by journal items, so they are never duplicated. Messages
/// are append-only, so that prefix is stable.
fn unjournaled_seed_messages(
    thread_id: &str,
    messages: &[Value],
    seed_message_count: Option<usize>,
    journal_has_items: bool,
    fallback_ts: &str,
) -> Vec<SeedMessage> {
    let seed_len = if journal_has_items {
        seed_message_count.unwrap_or(0).min(messages.len())
    } else {
        messages.len()
    };
    messages[..seed_len]
        .iter()
        .enumerate()
        .filter_map(|(idx, msg)| {
            let role = match msg.get("role").and_then(Value::as_str)? {
                "user" => "user",
                "assistant" => "assistant",
                _ => return None,
            };
            let text = match msg.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(arr)) => arr
                    .iter()
                    // Reasoning parts (`ContentBlock::Thinking`, legacy `reasoning`) carry the
                    // model's chain of thought, never visible assistant text.
                    .filter(|p| !is_reasoning_part(p))
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            };
            if text.is_empty() {
                return None;
            }
            let id = msg
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("msg:{thread_id}:{idx}"));
            let ts = msg
                .get("createdAt")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(fallback_ts)
                .to_owned();
            let mut annotations: Vec<Value> = msg
                .get("annotations")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if role == "assistant"
                && let Some(arr) = msg.get("content").and_then(Value::as_array)
            {
                for part in arr {
                    if is_reasoning_part(part) {
                        continue;
                    }
                    if let Some(cits) = part.get("citations").and_then(Value::as_array) {
                        for c in cits {
                            if let Some(url) = c
                                .get("url")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|u| !u.is_empty())
                            {
                                let mut ann = Map::new();
                                ann.insert("type".to_owned(), json!("url_citation"));
                                ann.insert("url".to_owned(), json!(url));
                                if let Some(title) = c
                                    .get("title")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    ann.insert("title".to_owned(), json!(title));
                                }
                                if let Some(cited) = c
                                    .get("citedText")
                                    .or_else(|| c.get("cited_text"))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    ann.insert("cited_text".to_owned(), json!(cited));
                                }
                                annotations.push(Value::Object(ann));
                            }
                        }
                    }
                }
            }
            Some(SeedMessage {
                id,
                role,
                ts,
                text,
                annotations,
            })
        })
        .collect()
}

fn is_reasoning_part(part: &Value) -> bool {
    matches!(
        part.get("type").and_then(Value::as_str),
        Some("thinking" | "reasoning" | "redacted_thinking" | "redactedThinking")
    )
}

/// Projects seed messages as a completed leading `thread/read` turn of journal-shaped items.
fn seed_projected_turn(seed: Vec<SeedMessage>) -> Option<ProjectedTurn> {
    if seed.is_empty() {
        return None;
    }
    let items = seed
        .into_iter()
        .map(|m| {
            if m.role == "user" {
                json!({
                    "id": m.id,
                    "type": "userMessage",
                    "content": [{ "type": "text", "text": m.text }],
                })
            } else {
                let mut item = json!({ "id": m.id, "type": "agentMessage", "text": m.text });
                if !m.annotations.is_empty() {
                    item["annotations"] = Value::Array(m.annotations);
                }
                item
            }
        })
        .collect();
    Some(ProjectedTurn {
        id: SEED_TURN_ID.to_owned(),
        status: "completed".to_owned(),
        items,
    })
}

mod base64_helper {
    use data_encoding::{BASE64, BASE64_NOPAD, BASE64URL, BASE64URL_NOPAD};

    pub fn decode_base64_permissive(raw: &str) -> Result<Vec<u8>, String> {
        let trimmed = raw.trim();
        let payload = trimmed
            .split_once(";base64,")
            .map(|(_, b)| b)
            .unwrap_or(trimmed);
        let cleaned: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
        BASE64
            .decode(cleaned.as_bytes())
            .or_else(|_| BASE64_NOPAD.decode(cleaned.as_bytes()))
            .or_else(|_| BASE64URL.decode(cleaned.as_bytes()))
            .or_else(|_| BASE64URL_NOPAD.decode(cleaned.as_bytes()))
            .map_err(|e| format!("Invalid base64 payload: {e}"))
    }
}

/// A root session's model switch, captured under the session lock for the workspace write.
struct RootModelSelection {
    cwd: PathBuf,
    prev_provider: ProviderName,
    prev_model: String,
    provider: ProviderName,
    model: String,
    overrides: Map<String, Value>,
}

/// Serializes a thread's journaled live emissions against `thread/resume`'s replay cut.
///
/// The turn sink journals every notification and server request asynchronously (through the
/// turn's journal writer) and broadcasts it to the thread's subscribers in the same step. Both
/// happen under [`ThreadEmitGate::lock`], and the journal write stays counted in `unpersisted`
/// until it is durable. `thread/resume` takes the lock once `unpersisted` is zero, so every
/// event it has not been sent live is already in the journal slice it reads, and every later
/// event reaches it live because it subscribes before releasing the lock (TS did journal replay
/// and subscribe in one synchronous step).
#[derive(Default)]
pub(crate) struct ThreadEmitGate {
    state: Mutex<ThreadEmitGateState>,
    unpersisted: std::sync::atomic::AtomicUsize,
    persisted: Notify,
}

#[derive(Default)]
pub(crate) struct ThreadEmitGateState {
    /// Server requests already journaled and broadcast that are not resolved yet. A prompt the
    /// interaction manager registered but has not emitted is left for its own live broadcast.
    pub(crate) emitted_requests: HashSet<String>,
}

impl ThreadEmitGate {
    pub(crate) fn lock(&self) -> cowork_config::sync::MutexGuard<'_, ThreadEmitGateState> {
        self.state.lock()
    }

    /// Counts an emitted event whose journal write is not durable yet. Called under
    /// [`Self::lock`] so the resume cut never observes a broadcast without its pending write.
    pub(crate) fn begin_journal_write(&self) {
        self.unpersisted
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn finish_journal_writes(&self, count: usize) {
        if self
            .unpersisted
            .fetch_sub(count, std::sync::atomic::Ordering::SeqCst)
            == count
        {
            self.persisted.notify_waiters();
        }
    }

    fn all_persisted(&self) -> bool {
        self.unpersisted.load(std::sync::atomic::Ordering::SeqCst) == 0
    }

    /// Waits (until `deadline`) for every emitted event to be durable in the journal.
    async fn wait_until_persisted(&self, deadline: Instant) {
        loop {
            let persisted = self.persisted.notified();
            tokio::pin!(persisted);
            persisted.as_mut().enable();
            if self.all_persisted()
                || tokio::time::timeout_at(deadline.into(), persisted)
                    .await
                    .is_err()
            {
                return;
            }
        }
    }
}

/// Upper bound on how long `thread/resume` waits for in-flight journal writes before replaying
/// whatever is durable (a stalled journal must not wedge the resume).
const RESUME_JOURNAL_SETTLE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct LiveSession {
    pub id: String,
    pub session_kind: SessionKind,
    pub parent_session_id: Option<String>,
    pub role: Option<String>,
    pub mode: Option<String>,
    pub depth: Option<i64>,
    pub nickname: Option<String>,
    pub task_type: Option<String>,
    pub target_paths: Option<Vec<String>>,
    pub profile: Option<Value>,
    pub requested_model: Option<String>,
    pub effective_model: Option<String>,
    pub execution_state: Option<cowork_storage::AgentExecutionState>,
    pub sandbox: Option<cowork_config::SandboxConfig>,
    pub cwd: String,
    /// Session `outputDirectory` / `uploadsDirectory` as stored in `sessions.db`: the resolved
    /// workspace config values recorded at creation (`None` when defaulted). Resumed sessions
    /// keep them (`AgentSessionFromPersisted.ts` parity); see `apply_session_io_dirs`.
    pub output_directory: Option<String>,
    pub uploads_directory: Option<String>,
    pub provider: ProviderName,
    pub model: String,
    pub title: String,
    pub title_source: SessionTitleSource,
    pub title_model: Option<String>,
    pub last_message_preview: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: usize,
    pub last_event_seq: u64,
    pub busy: bool,
    pub has_pending_ask: bool,
    pub has_pending_approval: bool,
    pub enable_mcp: bool,
    pub warn_at_usd: Option<f64>,
    pub stop_at_usd: Option<f64>,
    pub cost_tracker_snapshot: Option<Value>,
    /// Cost tracker shared with the running turn, while one runs. Until that turn ends it, not
    /// `cost_tracker_snapshot`, is the session's usage and budget state, so budget changes
    /// govern the turn's remaining steps (TS parity: one tracker per session).
    pub active_cost_tracker: Option<cowork_harness::SharedTurnCostTracker>,
    pub provider_state: Option<Value>,
    pub todos: Vec<Value>,
    pub workflow_runs: Vec<Value>,
    pub last_memory_generated_index: Option<usize>,
    pub requested_reasoning_effort: Option<String>,
    pub effective_reasoning_effort: Option<String>,
    pub harness_context: Option<Value>,
    pub config_overrides: Map<String, Value>,
    pub messages: Vec<Value>,
    /// The running turn's accepted user message, until that turn stores its own transcript.
    /// Every persist meanwhile writes it after `messages`, so a server that dies mid-turn
    /// leaves the request in the model's history. It stays out of `messages` because thread
    /// reads show that turn from its journaled items.
    pub pending_turn_message: Option<Value>,
    /// The stored system prompt of a non-root (child agent) session, carried so metadata
    /// persists (title, model, config, ...) write it back unchanged. Always empty for root
    /// sessions, which rebuild their prompt every turn (`AgentSessionFromPersisted.ts`
    /// `regenerateRootSystemPrompt` parity); a child's role/profile prompt plus any spawn-time
    /// `systemPromptSuffix` cannot be rebuilt, so `AgentControl` restores it from this column.
    pub system_prompt: String,
    pub subscribers: HashSet<String>,
    pub idle_since: Option<Instant>,
    /// Durable lifecycle status (`sessions.status`). Hydration keeps the stored value so
    /// metadata persists never reopen a closed child agent; only an explicit
    /// `AgentControl::resume` or a direct user turn (`runUserMessageTurn.ts` parity) reopens it.
    pub persistence_status: SessionPersistenceStatus,
    /// `sessions.last_event_seq` as of this cache's last read or write of the row. A larger
    /// stored value means another writer (the parent's `AgentControl`, for a child) committed
    /// since; only then is the child's run state taken from the row.
    pub stored_seq: u64,
}

impl LiveSession {
    pub(crate) fn effective_session_usage_snapshot(&self) -> Option<Value> {
        let current = match &self.active_cost_tracker {
            Some(active) => active.with_tracker(|t| serde_json::to_value(t.get_snapshot()).ok()),
            None => self.cost_tracker_snapshot.clone(),
        };
        if let Some(snap) =
            current.and_then(|snap| with_session_budget(snap, self.warn_at_usd, self.stop_at_usd))
        {
            return Some(snap);
        }

        if self.warn_at_usd.is_some() || self.stop_at_usd.is_some() {
            let tracker = cowork_inference::SessionCostTracker::new(
                self.id.clone(),
                Some(cowork_inference::BudgetThresholds {
                    warn_at_usd: self.warn_at_usd,
                    stop_at_usd: self.stop_at_usd,
                }),
            );
            return serde_json::to_value(tracker.get_snapshot()).ok();
        }

        None
    }

    pub(crate) fn to_snapshot_data(&self) -> PersistedSessionSnapshotData {
        PersistedSessionSnapshotData {
            session_kind: self.session_kind,
            parent_session_id: self.parent_session_id.clone(),
            role: self.role.clone(),
            mode: self.mode.clone(),
            depth: self.depth,
            nickname: self.nickname.clone(),
            task_type: self.task_type.clone(),
            target_paths: self.target_paths.clone(),
            profile: self.profile.clone(),
            requested_model: self
                .requested_model
                .clone()
                .or_else(|| Some(self.model.clone())),
            effective_model: self
                .effective_model
                .clone()
                .or_else(|| Some(self.model.clone())),
            requested_reasoning_effort: self.requested_reasoning_effort.clone(),
            effective_reasoning_effort: self.effective_reasoning_effort.clone(),
            execution_state: self.execution_state,
            last_message_preview: self.last_message_preview.clone(),
            title: self.title.clone(),
            title_source: self.title_source,
            title_model: self.title_model.clone(),
            provider: self.provider,
            model: self.model.clone(),
            working_directory: self.cwd.clone(),
            output_directory: self.output_directory.clone(),
            uploads_directory: self.uploads_directory.clone(),
            provider_options: self.config_overrides.get("providerOptions").cloned(),
            sandbox: self.sandbox.clone(),
            enable_mcp: self.enable_mcp,
            backups_enabled_override: self
                .config_overrides
                .get("backupsEnabled")
                .and_then(Value::as_bool),
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            status: self.persistence_status,
            has_pending_ask: self.has_pending_ask,
            has_pending_approval: self.has_pending_approval,
            system_prompt: self.system_prompt.clone(),
            messages: self
                .messages
                .iter()
                .chain(&self.pending_turn_message)
                .cloned()
                .collect(),
            // Storage defaults an absent cursor to the whole transcript, which must not count
            // a request the memory generator has not seen answered.
            last_memory_generated_index: self.last_memory_generated_index.or_else(|| {
                self.pending_turn_message
                    .is_some()
                    .then_some(self.messages.len())
            }),
            provider_state: self.provider_state.clone(),
            todos: self.todos.clone(),
            harness_context: self.harness_context.clone(),
            cost_tracker: self.effective_session_usage_snapshot(),
        }
    }

    /// The thread's stored `providerOptions` override, with endpoint, header and credential
    /// overrides removed (only `lmstudio.baseUrl` survives).
    ///
    /// SECURITY BOUNDARY: every consumer that turns session overrides into a provider request
    /// reads them through this accessor, so an override persisted before client-side filtering
    /// (or injected through any other path) can never send the saved API key to a
    /// client-chosen URL.
    pub(crate) fn provider_options_override(&self) -> Option<Map<String, Value>> {
        let mut po = self
            .config_overrides
            .get("providerOptions")?
            .as_object()?
            .clone();
        cowork_config::strip_provider_option_endpoints(&mut po);
        Some(po)
    }

    /// Takes over the child-agent state a reconciled persist wrote from the stored row (see
    /// [`adopt_stored_child_agent_state`]), so this cache matches `sessions.db` again.
    fn adopt_child_agent_state(
        &mut self,
        written: &PersistedSessionSnapshotData,
        stored_usage: Option<Value>,
    ) {
        self.messages = written.messages.clone();
        self.message_count = self.messages.len();
        self.persistence_status = written.status;
        self.execution_state = written.execution_state;
        self.last_message_preview = written.last_message_preview.clone();
        self.provider_state = written.provider_state.clone();
        if let Some(usage) = stored_usage
            && self.active_cost_tracker.is_none()
        {
            self.cost_tracker_snapshot = Some(usage);
        }
    }

    /// Refreshes a child agent's run state from its stored row before this server runs a turn
    /// on it, when another writer (the parent's `AgentControl` running a follow-up) committed
    /// since this cache last saw the row; the turn then starts from the newest transcript.
    pub(crate) fn refresh_child_run_state(&mut self, stored: &PersistedSessionRecord) {
        if stored.last_event_seq <= self.stored_seq {
            return;
        }
        self.messages = stored.messages.clone();
        self.message_count = self.messages.len();
        self.persistence_status = stored.status;
        self.execution_state = stored.execution_state;
        self.last_message_preview = stored.last_message_preview.clone();
        // The continuation handle belongs to the transcript it was saved with (a Codex CLI
        // thread id carries no fingerprint guarding it against a changed transcript).
        self.provider_state = stored.provider_state.clone();
        if self.active_cost_tracker.is_none()
            && let Some(usage) = stored
                .cost_tracker
                .clone()
                .and_then(stored_session_usage_snapshot)
        {
            self.cost_tracker_snapshot = Some(usage);
        }
        self.stored_seq = stored.last_event_seq;
    }

    /// Adopt another process's committed root session without replacing this runtime's
    /// subscription and session-only settings. Called when idle or to discard a rejected turn.
    fn refresh_root(&mut self, mut fresh: Self) {
        fresh.subscribers = std::mem::take(&mut self.subscribers);
        fresh.idle_since = self.idle_since;
        // A running turn keeps its hold on the session and its accepted message.
        fresh.busy = self.busy;
        fresh.active_cost_tracker = self.active_cost_tracker.take();
        fresh.pending_turn_message = self.pending_turn_message.take();
        for (key, value) in std::mem::take(&mut self.config_overrides) {
            if !matches!(
                key.as_str(),
                "providerOptions"
                    | "backupsEnabled"
                    | "toolCalling"
                    | "codeMode"
                    | "deferredToolSearch"
            ) {
                fresh.config_overrides.insert(key, value);
            }
        }
        *self = fresh;
    }

    pub(crate) fn from_persisted(record: PersistedSessionRecord) -> Self {
        let warn_at_usd = record
            .cost_tracker
            .as_ref()
            .and_then(|c| {
                c.pointer("/budgetStatus/warnAtUsd")
                    .or_else(|| c.get("warnAtUsd"))
            })
            .and_then(Value::as_f64);
        let stop_at_usd = record
            .cost_tracker
            .as_ref()
            .and_then(|c| {
                c.pointer("/budgetStatus/stopAtUsd")
                    .or_else(|| c.get("stopAtUsd"))
            })
            .and_then(Value::as_f64);
        let cost_tracker_snapshot = record.cost_tracker.and_then(stored_session_usage_snapshot);
        // Legacy model alias migration (`AgentSessionFromPersisted.ts` parity): resume on the
        // aliased model and drop continuation state that belongs to the old model id.
        let (model, provider_state) = match legacy_model_alias(record.provider, &record.model)
            .filter(|alias| {
                !record.provider.is_runtime_discovery_provider() && *alias != record.model.trim()
            }) {
            Some(alias) => (alias.to_owned(), None),
            None => (record.model, record.provider_state),
        };
        let mut config_overrides = Map::new();
        // SECURITY BOUNDARY: a stored override may predate client-side filtering; never let
        // it redirect provider endpoints, headers or credentials after a resume.
        if let Some(Value::Object(mut po)) = record.provider_options {
            cowork_config::strip_provider_option_endpoints(&mut po);
            config_overrides.insert("providerOptions".to_owned(), Value::Object(po));
        }
        if let Some(b) = record.backups_enabled_override {
            config_overrides.insert("backupsEnabled".to_owned(), Value::Bool(b));
        }
        Self {
            id: record.session_id,
            session_kind: record.session_kind,
            parent_session_id: record.parent_session_id,
            role: record.role,
            mode: record.mode,
            depth: record.depth,
            nickname: record.nickname,
            task_type: record.task_type,
            target_paths: record.target_paths,
            profile: record.profile,
            requested_model: record.requested_model,
            effective_model: record.effective_model,
            execution_state: record.execution_state,
            sandbox: record.sandbox,
            cwd: record.working_directory,
            output_directory: record.output_directory,
            uploads_directory: record.uploads_directory,
            provider: record.provider,
            model,
            title: record.title,
            title_source: record.title_source,
            title_model: record.title_model,
            last_message_preview: record.last_message_preview,
            created_at: record.created_at,
            updated_at: record.updated_at,
            message_count: record.message_count,
            last_event_seq: record.last_event_seq,
            busy: false,
            has_pending_ask: record.has_pending_ask,
            has_pending_approval: record.has_pending_approval,
            enable_mcp: record.enable_mcp,
            warn_at_usd,
            stop_at_usd,
            cost_tracker_snapshot,
            active_cost_tracker: None,
            provider_state,
            todos: record.todos,
            workflow_runs: Vec::new(),
            last_memory_generated_index: record.last_memory_generated_index,
            requested_reasoning_effort: record.requested_reasoning_effort,
            effective_reasoning_effort: record.effective_reasoning_effort,
            harness_context: record.harness_context,
            config_overrides,
            messages: record.messages,
            pending_turn_message: None,
            system_prompt: if record.session_kind == SessionKind::Root {
                String::new()
            } else {
                record.system_prompt
            },
            subscribers: HashSet::new(),
            idle_since: Some(Instant::now()),
            persistence_status: record.status,
            stored_seq: record.last_event_seq,
        }
    }
}

/// A stored session usage snapshot in the shape the session cost tracker restores from (it has
/// a `sessionId` and a `budgetStatus`), without the legacy top-level budget keys.
fn stored_session_usage_snapshot(mut usage: Value) -> Option<Value> {
    if usage.get("sessionId").and_then(Value::as_str).is_none()
        || usage
            .get("budgetStatus")
            .and_then(Value::as_object)
            .is_none()
    {
        return None;
    }
    if let Some(obj) = usage.as_object_mut() {
        obj.remove("warnAtUsd");
        obj.remove("stopAtUsd");
    }
    Some(usage)
}

/// `usage` (a cost tracker snapshot) with the session's budget thresholds as its
/// `budgetStatus`; `None` when `usage` is not a restorable snapshot.
fn with_session_budget(
    usage: Value,
    warn_at_usd: Option<f64>,
    stop_at_usd: Option<f64>,
) -> Option<Value> {
    let mut usage = stored_session_usage_snapshot(usage)?;
    if let Some(bs) = usage.get_mut("budgetStatus").and_then(Value::as_object_mut) {
        bs.insert("warnAtUsd".to_owned(), json!(warn_at_usd));
        bs.insert("stopAtUsd".to_owned(), json!(stop_at_usd));
        bs.insert(
            "configured".to_owned(),
            json!(warn_at_usd.is_some() || stop_at_usd.is_some()),
        );
    }
    Some(usage)
}

/// Reconciles a child agent's snapshot against its stored row before a write that does not
/// own the child's run state. The parent's `AgentControl` runs the child's turns and closes or
/// resumes it, persisting the transcript, lifecycle status, execution state, preview and usage
/// directly; the server's `LiveSession` copy of those is only a cache. Keeping the stored values
/// means a metadata update never rolls back a later follow-up turn and never reopens a closed
/// child. Nothing is adopted unless the row moved past `known_seq` (the cache's
/// [`LiveSession::stored_seq`]): when it did not, the cache is at least as new, e.g. a direct
/// turn that finished but is not yet persisted. Returns the adopted usage snapshot (without the
/// session budget, which the server owns and overlays here).
fn adopt_stored_child_agent_state(
    stored: Option<&PersistedSessionRecord>,
    snap: &mut PersistedSessionSnapshotData,
    known_seq: u64,
    warn_at_usd: Option<f64>,
    stop_at_usd: Option<f64>,
) -> Option<Value> {
    let stored = stored.filter(|stored| stored.last_event_seq > known_seq)?;
    snap.messages = stored.messages.clone();
    snap.status = stored.status;
    snap.execution_state = stored.execution_state;
    snap.last_message_preview = stored.last_message_preview.clone();
    // The provider continuation handle belongs to whichever transcript it was saved with.
    snap.provider_state = stored.provider_state.clone();
    let usage = stored
        .cost_tracker
        .clone()
        .and_then(stored_session_usage_snapshot)?;
    snap.cost_tracker = with_session_budget(usage.clone(), warn_at_usd, stop_at_usd);
    Some(usage)
}

#[derive(Clone)]
pub(crate) struct WsSinkEntry {
    pub(crate) tx: mpsc::Sender<String>,
    pub(crate) ready: Arc<std::sync::atomic::AtomicBool>,
    /// Set when `initialize` names the client `cowork-desktop`.
    pub(crate) shows_files: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) overflow_cancel: tokio_util::sync::CancellationToken,
}

const CLOSED_CONNECTION_TOMBSTONE_TTL: Duration = Duration::from_secs(10 * 60);
const CLOSED_CONNECTION_TOMBSTONE_PRUNE_THRESHOLD: usize = 2048;
pub(crate) type SkillImprovementHandle = (
    Arc<cowork_harness::skill_improvement::SkillImprovementService>,
    Option<tokio::task::JoinHandle<()>>,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionAccessFlags {
    pub workspace_control_events_allowed: bool,
    pub task_read_allowed: bool,
    pub task_mutation_allowed: bool,
}

impl Default for ConnectionAccessFlags {
    fn default() -> Self {
        Self {
            workspace_control_events_allowed: true,
            task_read_allowed: true,
            task_mutation_allowed: true,
        }
    }
}

/// RAII guard holding `LiveSession::busy = true` (with `idle_since` cleared) while a mutating
/// operation runs on a thread, restoring `idle_since` when unsubscribed and waking
/// [`ServerRuntimeState::turn_settled_notify`] on drop.
pub(crate) struct SessionBusyClaimGuard {
    live: Arc<Mutex<LiveSession>>,
    turn_settled_notify: Arc<Notify>,
}

impl SessionBusyClaimGuard {
    pub(crate) fn live(&self) -> &Arc<Mutex<LiveSession>> {
        &self.live
    }
}

impl Drop for SessionBusyClaimGuard {
    fn drop(&mut self) {
        {
            let mut live = self.live.lock();
            live.busy = false;
            if live.subscribers.is_empty() {
                live.idle_since = Some(Instant::now());
            }
        }
        self.turn_settled_notify.notify_waiters();
    }
}

pub struct ServerRuntimeState {
    pub working_directory: PathBuf,
    pub homedir: PathBuf,
    pub built_in_dir: PathBuf,
    pub env: HashMap<String, String>,
    pub yolo: bool,
    pub started_at: Instant,
    pub session_db: Arc<SessionDb>,
    pub journal: Arc<ThreadJournal>,
    pub send_queue: Arc<SocketSendQueue>,
    pub desktop_service: Option<Arc<WebDesktopService>>,
    pub mobile_h3: RwLock<Option<Arc<MobileH3AdminState>>>,
    pub browser_access_token: Option<String>,
    pub network_exposed_listener: bool,
    pub max_pending_requests: usize,
    pub worktree_service: Arc<cowork_tools::WorktreeService>,
    pub mcp_tool_cache: Arc<cowork_mcp::WorkspaceMcpToolCache>,
    pub artifact_store: Arc<cowork_storage::ArtifactVersionStore>,
    pub task_coordinator: Arc<cowork_harness::tasks::TaskCoordinator>,
    pub task_subscribers: Arc<crate::task_routes::WorkspaceTaskSubscribers>,
    pub canvas_documents: Arc<cowork_harness::canvas::CanvasDocumentPersistenceService>,
    pub backup_manager: Arc<cowork_harness::backups::WorkspaceBackupManager>,
    pub observability: Arc<crate::observability::ServerObservability>,
    pub(crate) workspace_list_revision: std::sync::atomic::AtomicU64,
    pub(crate) skill_improvement: Mutex<Option<SkillImprovementHandle>>,
    pub(crate) task_notif_runtime: Arc<Mutex<Option<Weak<ServerRuntimeState>>>>,
    pub(crate) turn_settled_notify: Arc<Notify>,
    pub(crate) skill_mutation_bus: Mutex<Option<Arc<cowork_harness::SkillMutationBus>>>,
    pub(crate) skill_watcher_seq: std::sync::atomic::AtomicU64,
    pub(crate) agent_controls: RwLock<HashMap<String, Arc<cowork_harness::AgentControl>>>,
    runtime_env_overlay: RwLock<HashMap<String, String>>,
    runtime_summary: RwLock<Option<String>>,
    /// Managed runtime refused by [`Self::effective_tool_env`]'s integrity re-check; its
    /// entries stay stripped from every later tool env.
    runtime_refused_dir: RwLock<Option<PathBuf>>,
    pub(crate) runtime_trusted_keys: RwLock<cowork_env::TrustedKeyRing>,
    runtime_lease: Mutex<Option<cowork_env::RuntimeConsumerLease>>,
    startup_state: Mutex<RuntimeDiagnosticsStartup>,
    startup_notify: Arc<Notify>,
    bootstrap_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub(crate) oauth_manager: Arc<cowork_providers::PkceOAuthManager>,
    pub(crate) oauth_challenges_by_provider: RwLock<HashMap<(ProviderName, String), String>>,
    pub(crate) codex_pool: Arc<cowork_providers::codex_app_server::CodexAppServerPool>,
    pub(crate) pending_codex_logins:
        RwLock<HashMap<(ProviderName, String), crate::provider_routes::PendingCodexLogin>>,
    pub(crate) active_turns: RwLock<HashMap<String, crate::jsonrpc_turn::ActiveTurnControl>>,
    /// Sessions deleted (or being deleted) by `cowork/session/delete`. Session ids are never
    /// reused, so a tombstone makes late writers (a cancelled turn's final persist, title or
    /// memory jobs) no-ops instead of resurrecting the deleted rows.
    deleted_sessions: RwLock<HashSet<String>>,
    /// Set (under the `deleted_sessions` write lock) once shutdown starts; no turn is admitted
    /// afterwards.
    shutting_down: std::sync::atomic::AtomicBool,
    /// Per-thread advanced-memory generation queue (TS `AgentSession.memoryGenerationQueue`).
    /// An entry exists only while a generation holds or waits on it; the last guard to release
    /// removes it (see `MemoryGenerationGuard`).
    pub(crate) memory_generation_locks: RwLock<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub(crate) interaction_managers:
        RwLock<HashMap<String, Arc<cowork_harness::InteractionManager>>>,
    /// Interaction managers replaced by a later turn, kept (bounded by count and the receipt
    /// window) so a retried answer to an already-resolved server request is still recognized as
    /// a duplicate after the next turn starts (see `retire_interaction_manager`).
    #[allow(clippy::type_complexity)]
    pub(crate) retired_interaction_managers: RwLock<
        HashMap<
            String,
            std::collections::VecDeque<(Instant, Arc<cowork_harness::InteractionManager>)>,
        >,
    >,
    /// Setup-phase interrupt flags of reserved turns: `turn/start` reserves the thread before its
    /// async setup and publishes `active_turns` only once the runner exists, so a
    /// `turn/interrupt` in between sets this flag and the turn ends before its first step.
    pub(crate) turn_setup_interrupts: RwLock<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
    /// Serializes each session's `persist_live_session` writes.
    pub(crate) session_persist_locks: RwLock<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Per-thread emission/resume cut (see [`ThreadEmitGate`]).
    pub(crate) thread_emit_gates: RwLock<HashMap<String, Arc<ThreadEmitGate>>>,
    pub(crate) idempotency_ledgers:
        RwLock<HashMap<String, Arc<cowork_harness::TurnIdempotencyLedger>>>,
    pub(crate) sessions: RwLock<HashMap<String, Arc<Mutex<LiveSession>>>>,
    pub(crate) creation_keys: RwLock<HashMap<String, String>>,
    pub(crate) ws_sinks: RwLock<HashMap<String, WsSinkEntry>>,
    pub(crate) closed_connections: RwLock<HashMap<String, Instant>>,
    pub(crate) connection_access: RwLock<HashMap<String, ConnectionAccessFlags>>,
    pub(crate) workspace_state_ids: RwLock<HashMap<String, String>>,
    pub(crate) workspace_subscribers: RwLock<HashMap<String, HashSet<String>>>,
    /// Short-TTL cache for per-workspace `PromptProviderCatalog` snapshots built at turn start.
    #[allow(clippy::type_complexity)]
    pub(crate) prompt_provider_catalog_cache: RwLock<
        HashMap<
            PathBuf,
            (
                Instant,
                cowork_harness::system_prompt::PromptProviderCatalog,
            ),
        >,
    >,
    /// In-flight background Google Gemini reasoning-effort probes keyed by `(base_url_key, lower_model_id)`.
    pub(crate) google_reasoning_probes_in_flight: RwLock<HashSet<(String, String)>>,
}

impl ServerRuntimeState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        working_directory: PathBuf,
        homedir: PathBuf,
        built_in_dir: PathBuf,
        env: HashMap<String, String>,
        yolo: bool,
        session_db: Arc<SessionDb>,
        journal: Arc<ThreadJournal>,
        desktop_service: Option<Arc<WebDesktopService>>,
        mobile_h3: Option<Arc<MobileH3AdminState>>,
        browser_access_token: Option<String>,
        network_exposed_listener: bool,
        max_pending_requests: usize,
    ) -> Self {
        let runtime_disabled = matches!(
            env.get("COWORK_DISABLE_RUNTIME")
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref(),
            Some("1" | "true" | "yes" | "on")
        );
        let ai_paths = get_ai_coworker_paths(Some(&homedir), &env);
        let artifact_store = Arc::new(cowork_storage::ArtifactVersionStore::new(
            cowork_storage::ArtifactVersionStoreOptions {
                root_dir: Some(ai_paths.root_dir.join("artifacts")),
                homedir: Some(homedir.clone()),
            },
        ));
        let task_subscribers = Arc::new(crate::task_routes::WorkspaceTaskSubscribers::new());
        let task_notif_runtime: Arc<Mutex<Option<Weak<ServerRuntimeState>>>> =
            Arc::new(Mutex::new(None));
        let subs_for_sink = Arc::clone(&task_subscribers);
        let rt_slot_for_sink = Arc::clone(&task_notif_runtime);
        let task_notify: cowork_harness::tasks::TaskNotificationSink = Arc::new(move |notif| {
            let weak_opt = rt_slot_for_sink.lock().clone();
            if let Some(rt) = weak_opt.and_then(|w| w.upgrade()) {
                subs_for_sink.notify(&rt, notif);
            }
        });
        let task_coordinator = cowork_harness::tasks::TaskCoordinator::new(
            cowork_harness::tasks::TaskCoordinatorOptions {
                session_db: Arc::clone(&session_db),
                notify: Some(task_notify),
                artifact_store: Some(Arc::clone(&artifact_store)),
                quiesce_task_threads: None,
            },
        )
        .expect("TaskCoordinator::new is infallible with explicit artifact_store");
        let worktree_service = Arc::new(cowork_tools::WorktreeService::with_cowork_home(
            ai_paths.root_dir.clone(),
            env.clone(),
        ));
        let canvas_documents = Arc::new(
            cowork_harness::canvas::CanvasDocumentPersistenceService::new(
                ai_paths.root_dir.clone(),
            ),
        );
        let fallback_backup_tmp = env
            .get("TMPDIR")
            .or_else(|| env.get("TMP"))
            .or_else(|| env.get("TEMP"))
            .map(PathBuf::from)
            .unwrap_or_else(|| ai_paths.root_dir.join("tmp"))
            .join(fallback_backup_dir_name());
        let backup_manager = Arc::new(
            cowork_harness::backups::WorkspaceBackupManager::with_fallback_root(
                ai_paths.root_dir.clone(),
                fallback_backup_tmp,
            ),
        );
        let initial_cfg = {
            let mut cfg_env = env.clone();
            cfg_env.insert(
                "AGENT_WORKING_DIR".to_owned(),
                working_directory.to_string_lossy().into_owned(),
            );
            load_config(LoadConfigOptions {
                cwd: Some(working_directory.clone()),
                homedir: Some(homedir.clone()),
                built_in_dir: Some(built_in_dir.clone()),
                env: Some(cfg_env),
            })
            .ok()
        };
        let observability = Arc::new(crate::observability::ServerObservability::new(
            &ai_paths.root_dir,
            &homedir,
            &working_directory,
            &env,
            initial_cfg.as_ref(),
        ));
        observability.record_server_event(
            "info",
            "server.started",
            None,
            Some(&json!({
                "yolo": yolo,
                "networkExposed": network_exposed_listener,
            })),
        );
        {
            let mut props = std::collections::BTreeMap::new();
            props.insert("status".to_owned(), Value::String("ready".to_owned()));
            props.insert("yoloEnabled".to_owned(), Value::Bool(yolo));
            observability.capture_product_event("workspace_server_started", &props);
        }
        Self {
            working_directory,
            homedir,
            built_in_dir,
            env,
            yolo,
            started_at: Instant::now(),
            session_db,
            journal,
            send_queue: Arc::new(SocketSendQueue::default()),
            desktop_service,
            mobile_h3: RwLock::new(mobile_h3),
            browser_access_token,
            network_exposed_listener,
            max_pending_requests,
            worktree_service,
            mcp_tool_cache: Arc::new(cowork_mcp::WorkspaceMcpToolCache::new()),
            artifact_store,
            task_coordinator,
            task_subscribers,
            canvas_documents,
            backup_manager,
            observability,
            workspace_list_revision: std::sync::atomic::AtomicU64::new(0),
            skill_improvement: Mutex::new(None),
            task_notif_runtime,
            turn_settled_notify: Arc::new(Notify::new()),
            skill_mutation_bus: Mutex::new(None),
            skill_watcher_seq: std::sync::atomic::AtomicU64::new(0),
            agent_controls: RwLock::new(HashMap::new()),
            runtime_env_overlay: RwLock::new(HashMap::new()),
            runtime_summary: RwLock::new(None),
            runtime_refused_dir: RwLock::new(None),
            runtime_trusted_keys: RwLock::new(cowork_env::TrustedKeyRing::with_official_defaults()),
            runtime_lease: Mutex::new(None),
            startup_state: Mutex::new(RuntimeDiagnosticsStartup {
                ready: runtime_disabled,
                error: None,
                progress: None,
            }),
            startup_notify: Arc::new(Notify::new()),
            bootstrap_task: Mutex::new(None),
            oauth_manager: Arc::new(cowork_providers::PkceOAuthManager::new()),
            oauth_challenges_by_provider: RwLock::new(HashMap::new()),
            codex_pool: Arc::new(cowork_providers::codex_app_server::CodexAppServerPool::new()),
            pending_codex_logins: RwLock::new(HashMap::new()),
            active_turns: RwLock::new(HashMap::new()),
            deleted_sessions: RwLock::new(HashSet::new()),
            shutting_down: std::sync::atomic::AtomicBool::new(false),
            memory_generation_locks: RwLock::new(HashMap::new()),
            interaction_managers: RwLock::new(HashMap::new()),
            retired_interaction_managers: RwLock::new(HashMap::new()),
            turn_setup_interrupts: RwLock::new(HashMap::new()),
            thread_emit_gates: RwLock::new(HashMap::new()),
            session_persist_locks: RwLock::new(HashMap::new()),
            idempotency_ledgers: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            creation_keys: RwLock::new(HashMap::new()),
            ws_sinks: RwLock::new(HashMap::new()),
            closed_connections: RwLock::new(HashMap::new()),
            connection_access: RwLock::new(HashMap::new()),
            workspace_state_ids: RwLock::new(HashMap::new()),
            workspace_subscribers: RwLock::new(HashMap::new()),
            prompt_provider_catalog_cache: RwLock::new(HashMap::new()),
            google_reasoning_probes_in_flight: RwLock::new(HashSet::new()),
        }
    }

    pub fn active_session_count(&self) -> usize {
        self.sessions.read().len()
    }

    /// The model registry for this runtime's built-in dir. It follows the active models.dev
    /// catalog, so a background catalog refresh reaches turn validation as well as the picker.
    pub fn model_registry(&self) -> Arc<ModelRegistry> {
        ModelRegistry::shared(&self.built_in_dir)
    }

    /// Returns a cached `PromptProviderCatalog` (10s TTL) for `cwd` so consecutive turns avoid
    /// re-scanning all 16 provider stores and running Bedrock auth probes.
    pub(crate) async fn cached_prompt_provider_catalog(
        &self,
        cwd: &Path,
    ) -> cowork_harness::system_prompt::PromptProviderCatalog {
        const TTL: Duration = Duration::from_secs(10);
        let cached = self
            .prompt_provider_catalog_cache
            .read()
            .get(cwd)
            .filter(|(ts, _)| ts.elapsed() < TTL)
            .map(|(_, catalog)| catalog.clone());
        if let Some(catalog) = cached {
            return catalog;
        }
        let catalog = cowork_harness::system_prompt::PromptProviderCatalog::from_snapshot(
            cowork_providers::read_provider_catalog_snapshot(
                &self.catalog_build_options(cwd, false),
            )
            .await,
        );
        let prev = self
            .prompt_provider_catalog_cache
            .write()
            .insert(cwd.to_path_buf(), (Instant::now(), catalog.clone()));
        drop(prev);
        catalog
    }

    pub(crate) fn invalidate_prompt_provider_catalog_cache(&self) {
        let cleared = std::mem::take(&mut *self.prompt_provider_catalog_cache.write());
        drop(cleared);
    }

    pub fn load_workspace_config(&self, cwd: &Path) -> anyhow::Result<AgentConfig> {
        let mut env = self.env.clone();
        env.insert(
            "AGENT_WORKING_DIR".to_owned(),
            cwd.to_string_lossy().into_owned(),
        );
        Ok(load_config(LoadConfigOptions {
            cwd: Some(cwd.to_path_buf()),
            homedir: Some(self.homedir.clone()),
            built_in_dir: Some(self.built_in_dir.clone()),
            env: Some(env),
        })?)
    }

    pub fn register_ws_sink(
        &self,
        connection_id: &str,
        tx: mpsc::Sender<String>,
    ) -> tokio_util::sync::CancellationToken {
        let overflow_cancel = tokio_util::sync::CancellationToken::new();
        self.closed_connections.write().remove(connection_id);
        self.send_queue.register_connection(connection_id);
        let prev = self.ws_sinks.write().insert(
            connection_id.to_owned(),
            WsSinkEntry {
                tx,
                ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                shows_files: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                overflow_cancel: overflow_cancel.clone(),
            },
        );
        drop(prev);
        overflow_cancel
    }

    pub fn mark_connection_ready(&self, connection_id: &str) {
        if let Some(entry) = self.ws_sinks.read().get(connection_id) {
            entry
                .ready
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub fn set_connection_shows_files(&self, connection_id: &str, shows: bool) {
        if let Some(entry) = self.ws_sinks.read().get(connection_id) {
            entry
                .shows_files
                .store(shows, std::sync::atomic::Ordering::Release);
        }
    }

    /// A `cowork-desktop` window that follows `thread_id` and has finished `initialized`.
    pub fn has_desktop_thread_subscriber(&self, thread_id: &str) -> bool {
        let recipients: Vec<String> = self
            .get_live_thread(thread_id)
            .map(|arc| arc.lock().subscribers.iter().cloned().collect())
            .unwrap_or_default();
        let sinks = self.ws_sinks.read();
        recipients.iter().any(|cid| {
            sinks.get(cid).is_some_and(|entry| {
                entry.shows_files.load(std::sync::atomic::Ordering::Acquire)
                    && entry.ready.load(std::sync::atomic::Ordering::Acquire)
            })
        })
    }

    pub fn ready_ws_connection_ids(&self) -> Vec<String> {
        self.ws_sinks
            .read()
            .iter()
            .filter(|(_, entry)| entry.ready.load(std::sync::atomic::Ordering::Acquire))
            .map(|(cid, _)| cid.clone())
            .collect()
    }

    pub fn is_connection_closed(&self, connection_id: &str) -> bool {
        self.closed_connections.read().contains_key(connection_id)
    }

    pub fn set_mobile_h3(&self, mobile_h3: Option<Arc<MobileH3AdminState>>) {
        *self.mobile_h3.write() = mobile_h3;
    }

    pub fn mobile_h3(&self) -> Option<Arc<MobileH3AdminState>> {
        self.mobile_h3.read().clone()
    }

    pub fn set_connection_access(&self, connection_id: &str, flags: ConnectionAccessFlags) {
        if self.is_connection_closed(connection_id) {
            return;
        }
        let previous = self
            .connection_access
            .write()
            .insert(connection_id.to_owned(), flags);
        if self.is_connection_closed(connection_id) {
            self.connection_access.write().remove(connection_id);
            return;
        }
        // Mobile requests reapply the current grants on every RPC.
        if previous == Some(flags) {
            return;
        }
        if !flags.task_read_allowed {
            self.task_subscribers.remove_connection(connection_id);
        }
        if !flags.workspace_control_events_allowed {
            for subscribers in self.workspace_subscribers.write().values_mut() {
                subscribers.remove(connection_id);
            }
        }
    }

    pub(crate) fn add_workspace_subscriber(&self, connection_id: &str, key: &str) -> bool {
        let allowed = || {
            !self.is_connection_closed(connection_id)
                && self.is_workspace_control_events_allowed(connection_id)
        };
        if !allowed() {
            return false;
        }
        self.workspace_subscribers
            .write()
            .entry(key.to_owned())
            .or_default()
            .insert(connection_id.to_owned());
        // A disconnect or a change of mobile grants can race the insertion.
        if !allowed() {
            if let Some(subscribers) = self.workspace_subscribers.write().get_mut(key) {
                subscribers.remove(connection_id);
            }
            return false;
        }
        true
    }

    pub fn is_workspace_control_events_allowed(&self, connection_id: &str) -> bool {
        self.connection_access
            .read()
            .get(connection_id)
            .map(|r| r.workspace_control_events_allowed)
            .unwrap_or(true)
    }

    pub fn is_task_read_allowed(&self, connection_id: &str) -> bool {
        self.connection_access
            .read()
            .get(connection_id)
            .map(|r| r.task_read_allowed)
            .unwrap_or(true)
    }

    pub fn remove_connection(&self, connection_id: &str) {
        // Tombstone FIRST before sweeping subscribers so any concurrent `subscribe` /
        // `subscribe_workspace_control` racing disconnect cannot re-insert a zombie id (`SRV-16`).
        let now = Instant::now();
        {
            let mut closed = self.closed_connections.write();
            closed.insert(connection_id.to_owned(), now);
            if closed.len() > CLOSED_CONNECTION_TOMBSTONE_PRUNE_THRESHOLD {
                closed.retain(|_, ts| ts.elapsed() < CLOSED_CONNECTION_TOMBSTONE_TTL);
            }
        }
        let sink = self.ws_sinks.write().remove(connection_id);
        if let Some(sink) = sink {
            sink.overflow_cancel.cancel();
        }
        self.connection_access.write().remove(connection_id);
        self.send_queue.remove_connection(connection_id);
        self.task_subscribers.remove_connection(connection_id);
        for subscribers in self.workspace_subscribers.write().values_mut() {
            subscribers.remove(connection_id);
        }
        let live_sessions: Vec<_> = self.sessions.read().values().cloned().collect();
        for live_arc in live_sessions {
            let mut live = live_arc.lock();
            if live.subscribers.remove(connection_id) && live.subscribers.is_empty() {
                live.idle_since = Some(now);
            }
        }
    }

    pub fn send_to_connection(&self, connection_id: &str, outbound: &JsonRpcLiteOutbound) {
        let Ok(payload) = serde_json::to_value(outbound) else {
            return;
        };
        self.send_value_to_connection(connection_id, &payload);
    }

    /// Sends `cowork/view/show` only to desktop subscribers of this thread.
    pub(crate) fn broadcast_view_show(
        &self,
        thread_id: &str,
        fallback_connection_id: Option<&str>,
        outbound: &JsonRpcLiteOutbound,
    ) {
        let mut recipients: Vec<String> = self
            .get_live_thread(thread_id)
            .map(|arc| arc.lock().subscribers.iter().cloned().collect())
            .unwrap_or_default();
        if let Some(fb) = fallback_connection_id
            && !recipients.iter().any(|c| c == fb)
        {
            recipients.push(fb.to_owned());
        }
        recipients.retain(|cid| {
            self.ws_sinks.read().get(cid).is_some_and(|entry| {
                entry.shows_files.load(std::sync::atomic::Ordering::Acquire)
                    && entry.ready.load(std::sync::atomic::Ordering::Acquire)
            })
        });
        if recipients.is_empty() {
            return;
        }
        let Ok(payload) = serde_json::to_value(outbound) else {
            return;
        };
        self.broadcast_value_to_connections(&recipients, &payload);
    }

    pub(crate) fn broadcast_to_thread(
        &self,
        thread_id: &str,
        fallback_connection_id: Option<&str>,
        outbound: &JsonRpcLiteOutbound,
    ) {
        let mut recipients: Vec<String> = self
            .get_live_thread(thread_id)
            .map(|arc| arc.lock().subscribers.iter().cloned().collect())
            .unwrap_or_default();
        if let Some(fb) = fallback_connection_id
            && !recipients.iter().any(|c| c == fb)
        {
            recipients.push(fb.to_owned());
        }
        if recipients.is_empty() {
            return;
        }
        let Ok(payload) = serde_json::to_value(outbound) else {
            return;
        };
        self.broadcast_value_to_connections(&recipients, &payload);
    }

    pub fn broadcast_to_all(&self, outbound: &JsonRpcLiteOutbound) {
        let mut cids = self.ready_ws_connection_ids();
        // Watcher events and post-save notifications share this delivery path.
        if matches!(outbound, JsonRpcLiteOutbound::Notification(n)
            if n.method == crate::workspace_file_monitor::WORKSPACE_FILE_CHANGED_METHOD)
        {
            cids.retain(|cid| self.is_workspace_control_events_allowed(cid));
        }
        if cids.is_empty() {
            return;
        }
        let Ok(payload) = serde_json::to_value(outbound) else {
            return;
        };
        self.broadcast_value_to_connections(&cids, &payload);
    }

    pub(crate) fn broadcast_value_to_connections(&self, cids: &[String], payload: &Value) {
        if cids.len() == 1 {
            self.send_value_to_connection(&cids[0], payload);
            return;
        }
        let mut prepared = crate::send_queue::PreparedBroadcastFrame::new(payload);
        let mut overflowed_cids = Vec::new();
        for cid in cids {
            if self.is_connection_closed(cid) {
                continue;
            }
            let Some(tx) = self.ws_sinks.read().get(cid).map(|r| r.tx.clone()) else {
                continue;
            };
            if self.is_connection_closed(cid) {
                continue;
            }
            let outcome = self
                .send_queue
                .send_prepared(cid, &mut prepared, |serialized| {
                    match tx.try_send(serialized.to_owned()) {
                        Ok(()) => SendSinkOutcome::Accepted,
                        Err(mpsc::error::TrySendError::Full(_)) => SendSinkOutcome::Backpressured,
                        Err(mpsc::error::TrySendError::Closed(_)) => SendSinkOutcome::Closed,
                    }
                });
            if outcome == SendEnqueueOutcome::Overflowed {
                overflowed_cids.push(cid.clone());
            } else if self.is_connection_closed(cid) {
                self.send_queue.remove_connection(cid);
            }
        }
        for cid in overflowed_cids {
            self.disconnect_overflowed_connection(&cid);
        }
    }

    fn disconnect_overflowed_connection(&self, connection_id: &str) {
        tracing::warn!(
            connection_id = %connection_id,
            "disconnecting slow WebSocket consumer after non-delta send queue overflow"
        );
        self.remove_connection(connection_id);
    }

    pub fn broadcast_workspace_list_changed(&self) {
        let rev = self
            .workspace_list_revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        let outbound = JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
            method: "workspace/listChanged".to_owned(),
            params: Some(
                cowork_protocol::WorkspaceListChangedNotification::new(rev).to_json_value(),
            ),
        });
        self.broadcast_to_all(&outbound);
    }

    pub(crate) fn emit_session_backup_state(
        &self,
        thread_id: &str,
        fallback_conn_id: Option<&str>,
        reason: &str,
        backup: &cowork_harness::backups::SessionBackupPublicState,
    ) {
        let evt = cowork_harness::backups::SessionBackupStateEvent {
            event_type: "session_backup_state".to_owned(),
            session_id: thread_id.to_owned(),
            reason: reason.to_owned(),
            backup: backup.clone(),
        };
        if let Ok(val) = serde_json::to_value(&evt) {
            let outbound = JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                method: "cowork/session/backupState".to_owned(),
                params: Some(val),
            });
            self.broadcast_to_thread(thread_id, fallback_conn_id, &outbound);
        }
    }

    pub(crate) fn interrupt_session_for_quiesce(&self, session_id: &str, reason: &str) {
        self.interrupt_turn_setup(session_id);
        // Release the `active_turns` read guard before interrupting or cancelling
        // pending interactions to preserve lock order (matching `handle_turn_steer`).
        let active = self.active_turns.read().get(session_id).map(|ctrl| {
            (
                ctrl.cancel.clone(),
                Arc::clone(&ctrl.steer),
                Arc::clone(&ctrl.interactions),
            )
        });
        if let Some((cancel, steer, interactions)) = active {
            cancel.interrupt(reason);
            steer.interrupt_codex_if_bound();
            interactions.cancel_all_pending(reason);
        }
        if let Some(live_arc) = self.get_live_thread(session_id) {
            let mut live = live_arc.lock();
            live.provider_state = None;
            live.has_pending_approval = false;
            live.has_pending_ask = false;
        }
    }

    pub fn send_value_to_connection(&self, connection_id: &str, payload: &Value) {
        if self.is_connection_closed(connection_id) {
            return;
        }
        let Some(tx) = self
            .ws_sinks
            .read()
            .get(connection_id)
            .map(|r| r.tx.clone())
        else {
            return;
        };
        if self.is_connection_closed(connection_id) {
            return;
        }
        let outcome = self.send_queue.send(connection_id, payload, |serialized| {
            match tx.try_send(serialized.to_owned()) {
                Ok(()) => SendSinkOutcome::Accepted,
                Err(mpsc::error::TrySendError::Full(_)) => SendSinkOutcome::Backpressured,
                Err(mpsc::error::TrySendError::Closed(_)) => SendSinkOutcome::Closed,
            }
        });
        if outcome == SendEnqueueOutcome::Overflowed {
            self.disconnect_overflowed_connection(connection_id);
        } else if self.is_connection_closed(connection_id) {
            self.send_queue.remove_connection(connection_id);
        }
    }

    pub fn flush_connection_queue(&self, connection_id: &str) {
        let Some(tx) = self
            .ws_sinks
            .read()
            .get(connection_id)
            .map(|r| r.tx.clone())
        else {
            self.send_queue.remove_connection(connection_id);
            return;
        };
        self.send_queue.flush(connection_id, |serialized| {
            match tx.try_send(serialized.to_owned()) {
                Ok(()) => SendSinkOutcome::Accepted,
                Err(mpsc::error::TrySendError::Full(_)) => SendSinkOutcome::Backpressured,
                Err(mpsc::error::TrySendError::Closed(_)) => SendSinkOutcome::Closed,
            }
        });
    }

    /// Resolves and validates `cwd` for JSON-RPC methods (`requireWorkspacePath` parity).
    pub fn resolve_workspace_path(
        &self,
        raw_cwd: Option<&str>,
        method: &str,
    ) -> Result<PathBuf, String> {
        let fallback = canonicalize_sync(&self.working_directory);
        let Some(raw) = raw_cwd.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(fallback);
        };
        // `task/*` (`shared.ts` `requireWorkspacePath` parity): an explicit cwd must be an
        // absolute, canonical path equal to the server workspace. Desktop-registered project
        // workspaces are authorized separately by `resolve_project_task_workspace`.
        if method.starts_with("task/") {
            let resolved = Self::resolve_canonical_task_workspace_path(raw, method)?;
            // On Windows the resolver keeps the path as given (TS `path.resolve` form, e.g. an
            // 8.3 short name or no `\\?\` prefix) once link components are ruled out, while
            // `fallback` is `std::fs::canonicalize`d, so compare the physical directory instead.
            if resolved == fallback || (cfg!(windows) && canonicalize_sync(&resolved) == fallback) {
                return Ok(fallback);
            }
            return Err(format!("{method} cwd must match an authorized workspace"));
        }
        let candidate = Path::new(raw);
        let resolved_input = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.working_directory.join(candidate)
        };
        let meta = std::fs::metadata(&resolved_input)
            .map_err(|_| format!("{method} cwd is not a directory: {raw}"))?;
        if !meta.is_dir() {
            return Err(format!("{method} cwd is not a directory: {raw}"));
        }
        let canonical = canonicalize_sync(&resolved_input);

        if method == "create_thread" {
            if self.is_create_thread_workspace(&canonical) {
                return Ok(canonical);
            }
            return Err(format!(
                "{method} cwd must match a registered project workspace or a managed one-off chat"
            ));
        }
        // Creation preflight inspects a directory the user is about to turn into a workspace.
        if UNREGISTERED_WORKSPACE_METHODS.contains(&method) {
            return Ok(canonical);
        }

        // Every other workspace-scoped RPC (thread start/list, uploads, defaults, memory,
        // documents, backups, provider settings, ...) acts only on an authorized workspace: the
        // server workspace, a managed one-off chat or worktree, or a desktop-registered project.
        // Any other host directory would let a client read or write outside its workspaces.
        let one_off_root = canonicalize_sync(&get_one_off_chats_root(&self.homedir));
        let wt_root = canonicalize_sync(&self.worktree_service.worktrees_root());
        if canonical == fallback
            || is_inside(&one_off_root, &canonical)
            || is_inside(&wt_root, &canonical)
            || self.is_create_thread_workspace(&canonical)
        {
            return Ok(canonical);
        }
        if method == "thread/list"
            && let Some(svc) = &self.desktop_service
            && svc
                .workspace_entries(&self.working_directory)
                .iter()
                .any(|w| canonicalize_sync(Path::new(&w.path)) == canonical)
        {
            return Ok(canonical);
        }
        if method == "thread/start" || method == "thread/list" {
            return Err(format!(
                "{method} cwd must match the server workspace or a one-off chat workspace"
            ));
        }
        Err(format!("{method} cwd must match an authorized workspace"))
    }

    /// Whether a canonical directory is a target for the model-callable `create_thread` tool
    /// (TS `LocalThreadHost.resolveCreateTarget` parity: a known `project` workspace or a
    /// managed one-off chat). Accepted: the server workspace, a desktop-registered `project`
    /// workspace (exact canonical match), a directory inside the managed one-off chats root,
    /// or a managed worktree inside the server's worktrees root. `canonical` must already be
    /// symlink-resolved, so a link inside an allowed root that points elsewhere is rejected.
    pub(crate) fn is_create_thread_workspace(&self, canonical: &Path) -> bool {
        if canonical == canonicalize_sync(&self.working_directory) {
            return true;
        }
        let one_off_root = canonicalize_sync(&get_one_off_chats_root(&self.homedir));
        let wt_root = canonicalize_sync(&self.worktree_service.worktrees_root());
        let strictly_inside = |root: &Path| canonical != root && is_inside(root, canonical);
        if strictly_inside(&one_off_root) || strictly_inside(&wt_root) {
            return true;
        }
        let Some(svc) = self.desktop_service.as_deref() else {
            return false;
        };
        let (workspaces, _) = crate::http_desktop::build_workspace_summaries(
            &self.working_directory,
            &self.homedir,
            Some(svc),
        );
        workspaces.iter().any(|w| {
            w.workspace_kind == "project" && canonicalize_sync(Path::new(&w.path)) == canonical
        })
    }

    /// Requires an absolute, existing, already-canonical directory path
    /// (`resolveCanonicalTaskWorkspacePath` parity).
    pub(crate) fn resolve_canonical_task_workspace_path(
        raw: &str,
        method: &str,
    ) -> Result<PathBuf, String> {
        let candidate = Path::new(raw);
        if !candidate.is_absolute() {
            return Err(format!("{method} cwd must use an absolute workspace path"));
        }
        let resolved_input = normalize_lexical_path(candidate);
        if !resolved_input.is_dir() {
            return Err(format!("{method} cwd is not a directory: {raw}"));
        }
        // TS compared `path.resolve(cwd)` with Node's JS `realpathSync`, which on Windows only
        // follows symlinks/junctions: 8.3 short names and the missing `\\?\` prefix that
        // `std::fs::canonicalize` would add are not aliases, so Windows checks link components.
        if cfg!(windows) {
            if cowork_config::path_has_link_component(&resolved_input) {
                return Err(format!(
                    "{method} cwd must use the canonical workspace path"
                ));
            }
            return Ok(resolved_input);
        }
        let canonical = canonicalize_sync(&resolved_input);
        if canonical != resolved_input {
            return Err(format!(
                "{method} cwd must use the canonical workspace path"
            ));
        }
        Ok(canonical)
    }

    fn thread_metadata_or_default(&self, thread_id: &str) -> PersistedThreadMetadata {
        self.session_db
            .get_thread_metadata(thread_id)
            .ok()
            .flatten()
            .unwrap_or(PersistedThreadMetadata {
                thread_id: thread_id.to_owned(),
                pinned: false,
                pinned_at: None,
                archived: false,
                archived_at: None,
                project_id: None,
                project_path: None,
                section_id: None,
                unread: false,
                updated_at: String::new(),
            })
    }

    fn journal_tail_seq(&self, thread_id: &str) -> u64 {
        self.journal
            .get_health(thread_id)
            .map(|h| h.tail_seq)
            .unwrap_or(0)
    }

    pub fn build_thread_from_live(&self, live: &LiveSession) -> JsonRpcThread {
        let meta = self.thread_metadata_or_default(&live.id);
        Self::live_thread_summary(live, meta, self.journal_tail_seq(&live.id))
    }

    fn live_thread_summary(
        live: &LiveSession,
        meta: PersistedThreadMetadata,
        journal_tail: u64,
    ) -> JsonRpcThread {
        let effective_seq = live.last_event_seq.max(journal_tail);
        JsonRpcThread {
            id: live.id.clone(),
            title: live.title.clone(),
            preview: live.last_message_preview.clone().unwrap_or_default(),
            model_provider: live.provider.as_str().to_owned(),
            model: live.model.clone(),
            cwd: live.cwd.clone(),
            created_at: live.created_at.clone(),
            updated_at: live.updated_at.clone(),
            message_count: live.message_count,
            last_event_seq: effective_seq,
            has_pending_ask: live.has_pending_ask,
            has_pending_approval: live.has_pending_approval,
            status: ThreadStatus {
                status_type: if live.busy { "running" } else { "loaded" }.to_owned(),
            },
            pinned: meta.pinned,
            pinned_at: meta.pinned_at,
            archived: meta.archived,
            archived_at: meta.archived_at,
            project_id: meta.project_id,
            section_id: meta.section_id,
            unread: meta.unread,
            turns: None,
        }
    }

    pub fn build_thread_from_record(&self, record: &PersistedSessionRecord) -> JsonRpcThread {
        let meta = self.thread_metadata_or_default(&record.session_id);
        let effective_seq = record
            .last_event_seq
            .max(self.journal_tail_seq(&record.session_id));
        JsonRpcThread {
            id: record.session_id.clone(),
            title: record.title.clone(),
            preview: record.last_message_preview.clone().unwrap_or_default(),
            model_provider: record.provider.as_str().to_owned(),
            model: record.model.clone(),
            cwd: record.working_directory.clone(),
            created_at: record.created_at.clone(),
            updated_at: record.updated_at.clone(),
            message_count: record.message_count,
            last_event_seq: effective_seq,
            has_pending_ask: record.has_pending_ask,
            has_pending_approval: record.has_pending_approval,
            status: ThreadStatus {
                status_type: "notLoaded".to_owned(),
            },
            pinned: meta.pinned,
            pinned_at: meta.pinned_at,
            archived: meta.archived,
            archived_at: meta.archived_at,
            project_id: meta.project_id,
            section_id: meta.section_id,
            unread: meta.unread,
            turns: None,
        }
    }

    fn project_feed_from_journal_or_messages(
        &self,
        thread_id: &str,
        messages: &[Value],
        todos: &[Value],
        fallback_ts: &str,
    ) -> Vec<Value> {
        let mut projector = ThreadTurnProjector::new();
        let mut item_ts_by_id: HashMap<String, String> = HashMap::new();
        let mut cursor = 0u64;
        let mut seed_message_count = None;
        loop {
            let batch = self
                .journal
                .list(thread_id, cursor, Some(THREAD_READ_JOURNAL_BATCH_SIZE))
                .unwrap_or_default();
            if batch.is_empty() {
                break;
            }
            for ev in &batch {
                if seed_message_count.is_none() {
                    seed_message_count = journal_seed_message_count(&ev.event_type, &ev.payload);
                }
                if let Some(raw_id) = ev
                    .payload
                    .pointer("/item/id")
                    .and_then(Value::as_str)
                    .or_else(|| ev.payload.get("itemId").and_then(Value::as_str))
                    .or(ev.item_id.as_deref())
                {
                    item_ts_by_id
                        .entry(raw_id.to_owned())
                        .or_insert_with(|| ev.ts.clone());
                }
                projector.handle(&PersistedJournalEventView {
                    event_type: &ev.event_type,
                    turn_id: ev.turn_id.as_deref(),
                    item_id: ev.item_id.as_deref(),
                    payload: &ev.payload,
                });
            }
            if let Some(last) = batch.last() {
                cursor = last.seq;
            }
            if batch.len() < THREAD_READ_JOURNAL_BATCH_SIZE {
                break;
            }
        }

        let mut feed = Vec::new();
        for turn in projector.build() {
            for item in turn.items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let Some(id) = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                else {
                    continue;
                };
                let base_id = id
                    .rsplit_once(':')
                    .map(|(prefix, suffix)| {
                        if suffix.chars().all(|c| c.is_ascii_digit())
                            && item_ts_by_id.contains_key(prefix)
                        {
                            prefix
                        } else {
                            id
                        }
                    })
                    .unwrap_or(id);
                let ts = item_ts_by_id
                    .get(id)
                    .or_else(|| item_ts_by_id.get(base_id))
                    .map(String::as_str)
                    .unwrap_or(fallback_ts);

                match obj.get("type").and_then(Value::as_str) {
                    Some("userMessage") => {
                        let text = obj
                            .get("content")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                                    .filter(|s| !s.is_empty())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .unwrap_or_default();
                        let mut entry = json!({
                            "id": id,
                            "kind": "message",
                            "role": "user",
                            "ts": ts,
                            "text": text,
                        });
                        // Keep annotations (e.g. `cowork.toolRetryTurn`) so hidden retry
                        // prompts stay hidden after a reload.
                        if let Some(ann) = obj
                            .get("annotations")
                            .filter(|a| a.as_array().is_some_and(|a| !a.is_empty()))
                        {
                            entry["annotations"] = ann.clone();
                        }
                        feed.push(entry);
                    }
                    Some("agentMessage") => {
                        let text = obj.get("text").and_then(Value::as_str).unwrap_or_default();
                        let mut entry = json!({
                            "id": id,
                            "kind": "message",
                            "role": "assistant",
                            "ts": ts,
                            "text": text,
                        });
                        if let Some(ann) = obj
                            .get("annotations")
                            .filter(|a| a.as_array().is_some_and(|a| !a.is_empty()))
                        {
                            entry["annotations"] = ann.clone();
                        }
                        if let Some(cits) = obj
                            .get("citations")
                            .filter(|c| c.as_array().is_some_and(|c| !c.is_empty()))
                        {
                            entry["citations"] = cits.clone();
                        }
                        feed.push(entry);
                    }
                    Some("reasoning") => {
                        let text = obj.get("text").and_then(Value::as_str).unwrap_or_default();
                        if text.trim().is_empty() {
                            continue;
                        }
                        let mode = match obj.get("mode").and_then(Value::as_str) {
                            Some("summary") => "summary",
                            _ => "reasoning",
                        };
                        feed.push(json!({
                            "id": id,
                            "kind": "reasoning",
                            "mode": mode,
                            "ts": ts,
                            "text": text,
                        }));
                    }
                    Some("toolCall") => {
                        let name = obj
                            .get("toolName")
                            .or_else(|| obj.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let state = obj
                            .get("state")
                            .and_then(Value::as_str)
                            .filter(|s| {
                                matches!(
                                    *s,
                                    "input-streaming"
                                        | "input-available"
                                        | "approval-requested"
                                        | "output-available"
                                        | "output-error"
                                        | "output-denied"
                                )
                            })
                            .unwrap_or("output-available");
                        let mut tool_item = Map::new();
                        tool_item.insert("id".to_owned(), json!(id));
                        tool_item.insert("kind".to_owned(), json!("tool"));
                        tool_item.insert("ts".to_owned(), json!(ts));
                        tool_item.insert("name".to_owned(), json!(name));
                        tool_item.insert("state".to_owned(), json!(state));
                        if let Some(args) = obj.get("args").or_else(|| obj.get("input")) {
                            tool_item.insert("args".to_owned(), args.clone());
                        }
                        if let Some(title) = obj
                            .get("title")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            tool_item.insert("title".to_owned(), json!(title));
                        }
                        if let Some(res) = obj.get("result").or_else(|| obj.get("output")) {
                            tool_item.insert("result".to_owned(), res.clone());
                        }
                        if let Some(cits) = obj
                            .get("citations")
                            .filter(|c| c.as_array().is_some_and(|c| !c.is_empty()))
                        {
                            tool_item.insert("citations".to_owned(), cits.clone());
                        }
                        if let Some(retry_of) = obj
                            .get("retryOf")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            tool_item.insert("retryOf".to_owned(), json!(retry_of));
                        }
                        if let Some(digest) = obj.get("inputDigest").and_then(Value::as_object)
                            && digest.get("algorithm").and_then(Value::as_str) == Some("sha256")
                            && digest
                                .get("value")
                                .and_then(Value::as_str)
                                .is_some_and(|v| {
                                    v.len() == 64
                                        && v.bytes().all(|b| {
                                            b.is_ascii_hexdigit() && !b.is_ascii_uppercase()
                                        })
                                })
                            && digest
                                .get("canonicalBytes")
                                .and_then(Value::as_u64)
                                .is_some()
                        {
                            tool_item.insert(
                                "inputDigest".to_owned(),
                                json!({
                                    "algorithm": "sha256",
                                    "value": digest["value"],
                                    "canonicalBytes": digest["canonicalBytes"],
                                }),
                            );
                        }
                        if let Some(completed_at) = obj
                            .get("completedAt")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            tool_item.insert("completedAt".to_owned(), json!(completed_at));
                        }
                        if let Some(app) = obj.get("approval").and_then(Value::as_object)
                            && let Some(aid) = app
                                .get("approvalId")
                                .and_then(Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                        {
                            let mut app_map = Map::new();
                            app_map.insert("approvalId".to_owned(), json!(aid));
                            if let Some(reason) = app.get("reason") {
                                app_map.insert("reason".to_owned(), reason.clone());
                            }
                            if let Some(tc) = app.get("toolCall") {
                                app_map.insert("toolCall".to_owned(), tc.clone());
                            }
                            tool_item.insert("approval".to_owned(), Value::Object(app_map));
                        }
                        feed.push(Value::Object(tool_item));
                    }
                    _ => {}
                }
            }
        }

        // Forks (and pre-journal history) carry conversation messages the journal never saw;
        // keep that unjournaled prefix ahead of the journal-derived items so the first
        // follow-up turn doesn't drop it.
        let seed = unjournaled_seed_messages(
            thread_id,
            messages,
            seed_message_count,
            !feed.is_empty(),
            fallback_ts,
        );
        if !seed.is_empty() {
            let journal_items = std::mem::take(&mut feed);
            feed.extend(seed.into_iter().map(|m| {
                let mut entry = json!({
                    "id": m.id,
                    "kind": "message",
                    "role": m.role,
                    "ts": m.ts,
                    "text": m.text,
                });
                if !m.annotations.is_empty() {
                    entry["annotations"] = Value::Array(m.annotations);
                }
                entry
            }));
            feed.extend(journal_items);
        }

        let valid_todos: Vec<Value> = todos
            .iter()
            .filter(|t| {
                t.get("content").and_then(Value::as_str).is_some()
                    && matches!(
                        t.get("status").and_then(Value::as_str),
                        Some("pending" | "in_progress" | "completed")
                    )
                    && t.get("activeForm").and_then(Value::as_str).is_some()
            })
            .map(|t| {
                json!({
                    "content": t["content"],
                    "status": t["status"],
                    "activeForm": t["activeForm"],
                })
            })
            .collect();
        if !valid_todos.is_empty() {
            feed.push(json!({
                "id": format!("todos:{thread_id}"),
                "kind": "todos",
                "ts": fallback_ts,
                "todos": valid_todos,
            }));
        }

        feed
    }

    fn derive_last_turn_usage(session_usage: Option<&Value>) -> Value {
        session_usage
            .and_then(|su| su.get("turns"))
            .and_then(Value::as_array)
            .and_then(|turns| turns.last())
            .and_then(|last| {
                let turn_id = last
                    .get("turnId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())?;
                let mut usage = last.get("usage")?.clone();
                if let Some(cost) = last.get("estimatedCostUsd").filter(|v| !v.is_null())
                    && let Some(uobj) = usage.as_object_mut()
                {
                    uobj.insert("estimatedCostUsd".to_owned(), cost.clone());
                }
                Some(json!({
                    "turnId": turn_id,
                    "usage": usage,
                }))
            })
            .unwrap_or(Value::Null)
    }

    pub(crate) fn build_session_snapshot_for_live(&self, live: &LiveSession) -> Value {
        let effective_seq = live.last_event_seq.max(self.journal_tail_seq(&live.id));
        let feed = self.project_feed_from_journal_or_messages(
            &live.id,
            &live.messages,
            &live.todos,
            &live.updated_at,
        );
        let valid_todos: Vec<Value> = live
            .todos
            .iter()
            .filter(|t| {
                t.get("content").and_then(Value::as_str).is_some()
                    && matches!(
                        t.get("status").and_then(Value::as_str),
                        Some("pending" | "in_progress" | "completed")
                    )
                    && t.get("activeForm").and_then(Value::as_str).is_some()
            })
            .map(|t| {
                json!({
                    "content": t["content"],
                    "status": t["status"],
                    "activeForm": t["activeForm"],
                })
            })
            .collect();
        let agent_ctrl = self.agent_controls.read().get(&live.id).cloned();
        let agents = agent_ctrl
            .and_then(|ctrl| serde_json::to_value(ctrl.list(true)).ok())
            .unwrap_or_else(|| json!([]));
        let session_usage = live.effective_session_usage_snapshot();
        let last_turn_usage = Self::derive_last_turn_usage(session_usage.as_ref());

        json!({
            "sessionId": live.id,
            "title": live.title,
            "titleSource": live.title_source.as_str(),
            "titleModel": live.title_model,
            "provider": live.provider.as_str(),
            "model": live.model,
            "sessionKind": live.session_kind.as_str(),
            "parentSessionId": live.parent_session_id,
            "role": live.role,
            "mode": live.mode,
            "depth": live.depth,
            "nickname": live.nickname,
            "taskType": live.task_type,
            "targetPaths": live.target_paths,
            "profile": live.profile,
            "requestedModel": live.requested_model.clone().or_else(|| Some(live.model.clone())),
            "effectiveModel": live.effective_model.clone().or_else(|| Some(live.model.clone())),
            "requestedReasoningEffort": live.requested_reasoning_effort,
            "effectiveReasoningEffort": live.effective_reasoning_effort,
            "executionState": live.execution_state.map(|s| s.as_str()),
            "lastMessagePreview": live.last_message_preview,
            "createdAt": live.created_at,
            "updatedAt": live.updated_at,
            "messageCount": live.message_count,
            "lastEventSeq": effective_seq,
            "feed": feed,
            "agents": agents,
            "workflowRuns": live.workflow_runs,
            "todos": valid_todos,
            "sessionUsage": session_usage,
            "lastTurnUsage": last_turn_usage,
            "hasPendingAsk": live.has_pending_ask,
            "hasPendingApproval": live.has_pending_approval,
        })
    }

    /// At admission, refresh idle root chats shared with another CLI/server. Keep the
    /// canonical history paired with its revision; a subsequent commit still needs the CAS.
    pub(crate) async fn refresh_idle_root(
        &self,
        live_arc: &Arc<Mutex<LiveSession>>,
    ) -> anyhow::Result<()> {
        let thread_id = {
            let live = live_arc.lock();
            if live.session_kind != SessionKind::Root {
                return Ok(());
            }
            live.id.clone()
        };
        let persist_lock = Arc::clone(
            self.session_persist_locks
                .write()
                .entry(thread_id.clone())
                .or_default(),
        );
        let _persisting = persist_lock.lock().await;
        let mut live = live_arc.lock();
        if !live.busy
            && !self.active_turns.read().contains_key(&thread_id)
            && let Some(record) = self
                .session_db
                .get_newer_session_record(&thread_id, live.stored_seq)?
        {
            live.refresh_root(self.hydrate_session(record));
        }
        Ok(())
    }

    /// Writes the session's full snapshot from its live state.
    ///
    /// For a child agent session that this server is not running a turn on, the transcript and
    /// run state are reconciled against the stored row first ([`adopt_stored_child_agent_state`])
    /// and adopted back into the cache: the parent's `AgentControl` persists those directly, so
    /// the cached copy can be older than `sessions.db`. Use
    /// [`Self::persist_live_session_after_turn`] for the write that stores a turn's own result.
    pub(crate) async fn persist_live_session(
        &self,
        live_arc: &Arc<Mutex<LiveSession>>,
        event_type: &str,
    ) -> anyhow::Result<()> {
        self.persist_live_session_with(live_arc, event_type, false)
            .await
    }

    /// [`Self::persist_live_session`] for the end of a turn this server ran on the session: the
    /// live transcript is the newest copy and is written as is.
    pub(crate) async fn persist_live_session_after_turn(
        &self,
        live_arc: &Arc<Mutex<LiveSession>>,
        event_type: &str,
    ) -> anyhow::Result<()> {
        self.persist_live_session_with(live_arc, event_type, true)
            .await
    }

    async fn persist_live_session_with(
        &self,
        live_arc: &Arc<Mutex<LiveSession>>,
        event_type: &str,
        live_is_authoritative: bool,
    ) -> anyhow::Result<()> {
        // One persist per session at a time, snapshotting only once it holds the lock
        // (`PersistenceManager.queuePersistSessionSnapshot` serialized them): otherwise an older
        // snapshot taken before a concurrent persist could land after it and roll back newer
        // state such as a finished turn.
        let lock_id = live_arc.lock().id.clone();
        let persist_lock = Arc::clone(
            self.session_persist_locks
                .write()
                .entry(lock_id)
                .or_default(),
        );
        let _persisting = persist_lock.lock().await;
        let (session_id, snapshot_data, root_revision, child_budget) = {
            let live = live_arc.lock();
            let reconcile_child =
                !live_is_authoritative && live.session_kind != SessionKind::Root && !live.busy;
            (
                live.id.clone(),
                live.to_snapshot_data(),
                (live.session_kind == SessionKind::Root).then_some(live.stored_seq),
                reconcile_child.then_some((live.stored_seq, live.warn_at_usd, live.stop_at_usd)),
            )
        };
        if self.is_session_deleted(&session_id) {
            return Ok(());
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mutation = PersistedSessionMutation {
            session_id: session_id.clone(),
            event_type: event_type.to_owned(),
            event_ts: Some(now),
            direction: Some("server".to_owned()),
            payload: None,
            snapshot: snapshot_data,
        };
        let seq = match child_budget {
            None => match self
                .session_db
                .persist_session_mutation_at_revision(mutation, root_revision)
                .await
            {
                Ok(seq) => seq,
                Err(err @ cowork_storage::StorageError::Conflict(_)) => {
                    if let Some(record) = self.session_db.get_session_record(&session_id)? {
                        let mut live = live_arc.lock();
                        if live_is_authoritative
                            || (!live.busy && !self.active_turns.read().contains_key(&session_id))
                        {
                            live.refresh_root(self.hydrate_session(record));
                        }
                    }
                    return Err(err.into());
                }
                Err(err) => return Err(err.into()),
            },
            Some((known_seq, warn_at_usd, stop_at_usd)) => {
                let mut stored_usage = None;
                let (seq, written) = self
                    .session_db
                    .persist_session_mutation_reconciled(mutation, |stored, snap| {
                        stored_usage = adopt_stored_child_agent_state(
                            stored,
                            snap,
                            known_seq,
                            warn_at_usd,
                            stop_at_usd,
                        );
                    })
                    .await?;
                let mut live = live_arc.lock();
                if seq > 0 && !live.busy {
                    live.adopt_child_agent_state(&written, stored_usage);
                }
                seq
            }
        };
        let effective_seq = seq.max(self.journal_tail_seq(&session_id));
        let snapshot_json = {
            let mut live = live_arc.lock();
            live.last_event_seq = live.last_event_seq.max(effective_seq);
            if seq > 0 {
                live.stored_seq = live.stored_seq.max(seq);
            }
            self.build_session_snapshot_for_live(&live)
        };
        // The session row above is the saved turn; the snapshot is a projection rebuilt by the
        // next persist, so failing to write it must not report the turn as lost.
        if let Err(error) = self
            .session_db
            .persist_session_snapshot_at_revision(&session_id, &snapshot_json, Some(seq))
            .await
        {
            tracing::warn!(%session_id, %error, "Could not save the session snapshot");
        }
        // A delete may have committed between the check above and these writes; undo them so
        // the deleted session cannot reappear.
        if self.is_session_deleted(&session_id) {
            self.session_db.delete_session(&session_id).await?;
        }
        Ok(())
    }

    /// Journals a [`THREAD_SEED_EVENT`] marker before the first journaled turn of a thread that
    /// has stored messages but an empty journal (imported or pre-journal threads never got a
    /// `thread/started` marker). Without it, once the turn journals items the stored prefix would
    /// be treated as covered by the journal and vanish from `thread/read` and the snapshot feed.
    /// Threads created by this server already start their journal with `thread/started`.
    pub(crate) async fn ensure_journal_seed_marker(&self, live_arc: &Arc<Mutex<LiveSession>>) {
        let (thread_id, message_count) = {
            let live = live_arc.lock();
            (live.id.clone(), live.messages.len())
        };
        if message_count == 0 {
            return;
        }
        self.journal.wait_for_idle(&thread_id).await;
        if !matches!(self.journal.list(&thread_id, 0, Some(1)), Ok(events) if events.is_empty()) {
            return;
        }
        let _ = self
            .journal
            .enqueue(ThreadJournalEventInput {
                thread_id: thread_id.clone(),
                ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                event_type: THREAD_SEED_EVENT.to_owned(),
                turn_id: None,
                item_id: None,
                request_id: None,
                payload: json!({ "threadId": thread_id, "messageCount": message_count }),
            })
            .await;
    }

    pub(crate) fn is_session_deleted(&self, session_id: &str) -> bool {
        self.deleted_sessions.read().contains(session_id)
    }

    /// Hold across publication of a setup reservation or active runner. A delete that wins
    /// first excludes both; one that follows publication can see and cancel the turn.
    pub(crate) fn turn_admission_guard(
        &self,
        thread_id: &str,
    ) -> Result<cowork_config::sync::RwLockReadGuard<'_, HashSet<String>>, JsonRpcLiteError> {
        let deleted = self.deleted_sessions.read();
        if deleted.contains(thread_id) {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_PARAMS,
                format!("Unknown thread: {thread_id}"),
            ));
        }
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(JsonRpcLiteError::new(
                error_codes::INVALID_REQUEST,
                "The server is shutting down.",
            ));
        }
        Ok(deleted)
    }

    /// Starts a new thread or returns the existing thread bound to `(cwd, clientThreadId)`.
    pub async fn start_or_get_thread(
        &self,
        cwd: &Path,
        client_thread_id: Option<&str>,
        provider_override: Option<&str>,
        model_override: Option<&str>,
        connection_id: &str,
    ) -> Result<(JsonRpcThread, bool), String> {
        let cwd_str = cwd.to_string_lossy().into_owned();
        let creation_key = client_thread_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|cid| format!("{cwd_str}\0{cid}"));

        let existing_id = creation_key
            .as_ref()
            .and_then(|key| self.creation_keys.read().get(key).cloned());
        if let Some(existing_id) = existing_id
            && let Some(live_arc) = self.try_load_thread(&existing_id)?
        {
            self.subscribe(connection_id, &existing_id);
            let thread = self.build_thread_from_live(&live_arc.lock());
            return Ok((thread, false));
        }

        let winning_id = Uuid::new_v4().to_string();

        let cfg = self
            .load_workspace_config(cwd)
            .map_err(|e| format!("Failed to load workspace config: {e}"))?;
        let provider = match provider_override.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => ProviderName::parse(p).ok_or_else(|| format!("Unknown provider: {p}"))?,
            None => cfg.provider,
        };
        let model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if provider == cfg.provider {
                    cfg.model.clone()
                } else {
                    self.model_registry()
                        .default_model_for_config(
                            provider,
                            &self.homedir,
                            &self.env,
                            cfg.provider_options.as_ref(),
                        )
                        .id
                }
            });

        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut subscribers = HashSet::new();
        subscribers.insert(connection_id.to_owned());
        let (output_directory, uploads_directory) =
            crate::jsonrpc_turn::config_io_dir_strings(&cfg);

        let live = LiveSession {
            id: winning_id.clone(),
            session_kind: SessionKind::Root,
            parent_session_id: None,
            role: None,
            mode: None,
            depth: None,
            nickname: None,
            task_type: None,
            target_paths: None,
            profile: None,
            requested_model: None,
            effective_model: None,
            execution_state: None,
            sandbox: None,
            cwd: cwd_str,
            output_directory,
            uploads_directory,
            provider,
            model,
            title: "New session".to_owned(),
            title_source: SessionTitleSource::Default,
            title_model: None,
            last_message_preview: None,
            created_at: now.clone(),
            updated_at: now.clone(),
            message_count: 0,
            last_event_seq: 0,
            busy: false,
            has_pending_ask: false,
            has_pending_approval: false,
            enable_mcp: cfg.enable_mcp,
            warn_at_usd: None,
            stop_at_usd: None,
            cost_tracker_snapshot: None,
            active_cost_tracker: None,
            provider_state: None,
            todos: Vec::new(),
            workflow_runs: Vec::new(),
            last_memory_generated_index: None,
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            harness_context: None,
            config_overrides: Map::new(),
            messages: Vec::new(),
            pending_turn_message: None,
            system_prompt: String::new(),
            subscribers,
            idle_since: None,
            persistence_status: SessionPersistenceStatus::Active,
            stored_seq: 0,
        };

        // With a `clientThreadId`, the key binding and the initial session row commit in one
        // SQLite transaction. A creator that loses the race (in this process or another one
        // sharing `sessions.db`) loads the committed thread instead of installing a second empty
        // one whose later persists would overwrite the winner's saved work.
        let initial_seq = match &creation_key {
            Some(key) => {
                let initial = PersistedSessionMutation {
                    session_id: winning_id.clone(),
                    event_type: "thread/started".to_owned(),
                    event_ts: Some(now.clone()),
                    direction: Some("server".to_owned()),
                    payload: None,
                    snapshot: live.to_snapshot_data(),
                };
                let (bound, created_seq) = self
                    .session_db
                    .bind_thread_creation_key_with_session(key, initial)
                    .await
                    .map_err(|e| format!("Failed to bind thread creation key: {e}"))?;
                // If the bound session was deleted concurrently before we cached it, do not
                // re-install it in `creation_keys` or `sessions` (`SRV-19`).
                if self.is_session_deleted(&bound) {
                    return Err(format!("Unknown thread: {bound}"));
                }
                self.creation_keys
                    .write()
                    .insert(key.clone(), bound.clone());
                if self.is_session_deleted(&bound) {
                    self.creation_keys.write().retain(|_, v| v != &bound);
                    return Err(format!("Unknown thread: {bound}"));
                }
                let Some(seq) = created_seq else {
                    let existing = self
                        .subscribe(connection_id, &bound)
                        .ok_or_else(|| format!("Unknown thread: {bound}"))?;
                    let thread = self.build_thread_from_live(&existing.lock());
                    return Ok((thread, false));
                };
                Some(seq)
            }
            None => None,
        };

        // Check tombstone before inserting into `self.sessions` (`SRV-19`).
        if self.is_session_deleted(&winning_id) {
            self.creation_keys.write().retain(|_, v| v != &winning_id);
            return Err(format!("Unknown thread: {winning_id}"));
        }

        // Once the keyed row is committed, a concurrent joiner may hydrate it before this
        // creator installs its instance; keep whichever was installed first so every caller
        // shares one subscriber set and one `busy` reservation.
        let created = Arc::new(Mutex::new(live));
        let installed = Arc::clone(
            self.sessions
                .write()
                .entry(winning_id.clone())
                .or_insert_with(|| Arc::clone(&created)),
        );
        if self.is_session_deleted(&winning_id) {
            drop(map_remove_if(&self.sessions, &winning_id, |_, v| {
                Arc::ptr_eq(v, &created)
            }));
            self.creation_keys.write().retain(|_, v| v != &winning_id);
            return Err(format!("Unknown thread: {winning_id}"));
        }
        let live_arc = if Arc::ptr_eq(&installed, &created) {
            installed
        } else {
            self.subscribe(connection_id, &winning_id)
                .ok_or_else(|| format!("Unknown thread: {winning_id}"))?
        };
        match initial_seq {
            None => self.persist_live_session(&live_arc, "thread/started").await,
            Some(seq) => self.persist_created_session_snapshot(&live_arc, seq).await,
        }
        .map_err(|e| format!("Failed to persist thread: {e}"))?;

        if self.is_session_deleted(&winning_id) {
            drop(map_remove_if(&self.sessions, &winning_id, |_, v| {
                Arc::ptr_eq(v, &live_arc)
            }));
            self.creation_keys.write().retain(|_, v| v != &winning_id);
            return Err(format!("Unknown thread: {winning_id}"));
        }

        let thread = self.build_thread_from_live(&live_arc.lock());
        let _ = self
            .journal
            .enqueue(ThreadJournalEventInput {
                thread_id: winning_id,
                ts: now,
                event_type: "thread/started".to_owned(),
                turn_id: None,
                item_id: None,
                request_id: None,
                payload: json!({ "thread": thread }),
            })
            .await;

        Ok((thread, true))
    }

    /// Finishes persisting a session whose initial row `start_or_get_thread` committed together
    /// with its creation key (at event sequence `seq`): records that sequence on the live
    /// session and writes its snapshot, serialized with other persists of the session.
    async fn persist_created_session_snapshot(
        &self,
        live_arc: &Arc<Mutex<LiveSession>>,
        seq: u64,
    ) -> anyhow::Result<()> {
        let session_id = live_arc.lock().id.clone();
        let persist_lock = Arc::clone(
            self.session_persist_locks
                .write()
                .entry(session_id.clone())
                .or_default(),
        );
        let _persisting = persist_lock.lock().await;
        if self.is_session_deleted(&session_id) {
            return Ok(());
        }
        let effective_seq = seq.max(self.journal_tail_seq(&session_id));
        let snapshot_json = {
            let mut live = live_arc.lock();
            live.last_event_seq = live.last_event_seq.max(effective_seq);
            live.stored_seq = live.stored_seq.max(seq);
            self.build_session_snapshot_for_live(&live)
        };
        self.session_db
            .persist_session_snapshot_at_revision(&session_id, &snapshot_json, Some(seq))
            .await?;
        // A delete may have committed meanwhile; undo the write so it cannot reappear.
        if self.is_session_deleted(&session_id) {
            self.session_db.delete_session(&session_id).await?;
        }
        Ok(())
    }

    /// `(outputDirectory, uploadsDirectory)` to record on a session created in `cwd`: the
    /// workspace config values at creation (forks also start from the target workspace config,
    /// `localThreadHost.forkThread` parity).
    pub(crate) fn new_session_io_dirs(&self, cwd: &Path) -> (Option<String>, Option<String>) {
        self.load_workspace_config(cwd)
            .map(|cfg| crate::jsonrpc_turn::config_io_dir_strings(&cfg))
            .unwrap_or_default()
    }

    /// Stored `(outputDirectory, uploadsDirectory)` of a live or persisted session (child
    /// agents inherit their parent's, `modelRouter.ts` `...parentConfig` parity).
    pub(crate) fn session_io_dirs(&self, session_id: &str) -> (Option<String>, Option<String>) {
        if let Some(live) = self.get_live_thread(session_id) {
            let live = live.lock();
            return (
                live.output_directory.clone(),
                live.uploads_directory.clone(),
            );
        }
        self.session_db
            .get_session_record(session_id)
            .ok()
            .flatten()
            .map(|r| (r.output_directory, r.uploads_directory))
            .unwrap_or_default()
    }

    pub fn get_live_thread(&self, thread_id: &str) -> Option<Arc<Mutex<LiveSession>>> {
        self.sessions.read().get(thread_id).cloned()
    }

    /// Gets a live thread or rehydrates it from `SessionDb` if previously evicted.
    pub fn load_thread(&self, thread_id: &str) -> Option<Arc<Mutex<LiveSession>>> {
        self.try_load_thread(thread_id).ok().flatten()
    }

    fn try_load_thread(&self, thread_id: &str) -> Result<Option<Arc<Mutex<LiveSession>>>, String> {
        if self.is_session_deleted(thread_id) {
            return Ok(None);
        }
        if let Some(existing) = self.get_live_thread(thread_id) {
            return Ok(Some(existing));
        }
        let Some(record) = self
            .session_db
            .get_session_record(thread_id)
            .map_err(|e| format!("Failed to load thread {thread_id}: {e}"))?
        else {
            return Ok(None);
        };
        let live = self.hydrate_session(record);
        let hydrated = Arc::new(Mutex::new(live));
        // Requests run concurrently, so another caller may have hydrated (or created) this
        // thread since the miss above. Keep whichever instance was installed first so every
        // caller shares one subscriber set and one `busy` reservation; a losing hydration is
        // plain data with no side effects and is simply dropped.
        let installed = Arc::clone(
            self.sessions
                .write()
                .entry(thread_id.to_owned())
                .or_insert_with(|| Arc::clone(&hydrated)),
        );
        // A delete tombstones before it drops the live entry; re-check so a hydration that
        // raced past the check above cannot leave a deleted thread live.
        if self.is_session_deleted(thread_id) {
            if Arc::ptr_eq(&installed, &hydrated) {
                drop(map_remove_if(&self.sessions, thread_id, |_, v| {
                    Arc::ptr_eq(v, &installed)
                }));
            }
            return Ok(None);
        }
        Ok(Some(installed))
    }

    /// Claims `live.busy` on `thread_id` only if it is currently loaded in memory.
    /// Returns `Ok(None)` when unloaded (unless a turn is active or in setup).
    pub(crate) fn try_claim_session_busy_if_loaded(
        &self,
        thread_id: &str,
    ) -> Result<Option<SessionBusyClaimGuard>, String> {
        loop {
            if self.turn_setup_interrupts.read().contains_key(thread_id) {
                return Err("Agent is busy".to_owned());
            }
            let Some(live_arc) = self.get_live_thread(thread_id) else {
                if self.turn_setup_interrupts.read().contains_key(thread_id)
                    || self.active_turns.read().contains_key(thread_id)
                {
                    return Err("Agent is busy".to_owned());
                }
                return Ok(None);
            };
            {
                let mut live = live_arc.lock();
                if live.busy || self.active_turns.read().contains_key(thread_id) {
                    return Err("Agent is busy".to_owned());
                }
                live.busy = true;
                live.idle_since = None;
            }
            let guard = SessionBusyClaimGuard {
                live: Arc::clone(&live_arc),
                turn_settled_notify: Arc::clone(&self.turn_settled_notify),
            };
            // Re-check after releasing `live_arc.lock()` (preserving `sessions -> live` lock
            // order) so an idle eviction racing our claim cannot leave us holding a detached
            // `LiveSession` instead of the active map entry.
            if self
                .get_live_thread(thread_id)
                .is_some_and(|current| Arc::ptr_eq(&current, &live_arc))
            {
                return Ok(Some(guard));
            }
            drop(guard);
        }
    }

    /// Loads `thread_id` from `SessionDb` if needed and claims `live.busy` on the active entry.
    /// Returns `Ok(None)` when the thread does not exist (unless a turn is active or in setup).
    pub(crate) fn try_claim_session_busy(
        &self,
        thread_id: &str,
    ) -> Result<Option<SessionBusyClaimGuard>, String> {
        loop {
            if let Some(guard) = self.try_claim_session_busy_if_loaded(thread_id)? {
                return Ok(Some(guard));
            }
            if self.try_load_thread(thread_id)?.is_none() {
                if self.turn_setup_interrupts.read().contains_key(thread_id)
                    || self.active_turns.read().contains_key(thread_id)
                {
                    return Err("Agent is busy".to_owned());
                }
                return Ok(None);
            }
        }
    }

    /// Validates that `thread_id` exists and registers `connection_id` as a subscriber, mirroring
    /// `turn/start`. Used by thread-targeting methods that do not otherwise attach a live session.
    pub fn ensure_thread_subscription(
        &self,
        connection_id: &str,
        thread_id: &str,
    ) -> Result<(), JsonRpcLiteError> {
        let live = if connection_id == "internal" || connection_id.is_empty() {
            self.load_thread(thread_id)
        } else {
            self.subscribe(connection_id, thread_id)
        };
        live.map(|_| ()).ok_or_else(|| {
            JsonRpcLiteError::new(
                cowork_protocol::error_codes::INVALID_PARAMS,
                format!("Unknown thread: {thread_id}"),
            )
        })
    }

    fn hydrate_session(&self, record: PersistedSessionRecord) -> LiveSession {
        let mut live = LiveSession::from_persisted(record);
        if let Some(snap) = self
            .session_db
            .get_session_snapshot(&live.id)
            .ok()
            .flatten()
            && let Some(runs) = snap.get("workflowRuns").and_then(Value::as_array)
        {
            live.workflow_runs = runs.clone();
        }
        live
    }

    pub fn subscribe(
        &self,
        connection_id: &str,
        thread_id: &str,
    ) -> Option<Arc<Mutex<LiveSession>>> {
        if self.is_connection_closed(connection_id) {
            return None;
        }
        loop {
            let live_arc = self.load_thread(thread_id)?;
            {
                let mut live = live_arc.lock();
                if self.is_connection_closed(connection_id) {
                    return None;
                }
                live.subscribers.insert(connection_id.to_owned());
                live.idle_since = None;
            }
            // Idle eviction checks `subscribers` and removes atomically, so if the instance is
            // still installed the registration is visible to every later caller. Otherwise it
            // was evicted before we registered: rehydrate and register on the new instance.
            if self
                .get_live_thread(thread_id)
                .is_some_and(|current| Arc::ptr_eq(&current, &live_arc))
            {
                return Some(live_arc);
            }
        }
    }

    pub fn unsubscribe(&self, connection_id: &str, thread_id: &str) -> &'static str {
        if let Some(live_arc) = self.get_live_thread(thread_id) {
            let mut live = live_arc.lock();
            if live.subscribers.remove(connection_id) {
                if live.subscribers.is_empty() {
                    live.idle_since = Some(Instant::now());
                }
                return "unsubscribed";
            }
            return "notSubscribed";
        }
        if self
            .session_db
            .get_session_record(thread_id)
            .ok()
            .flatten()
            .is_some()
        {
            "notSubscribed"
        } else {
            "notLoaded"
        }
    }

    /// Evicts unsubscribed, non-busy sessions idle for at least `max_idle` from memory without deleting `sessions.db` rows.
    pub fn evict_idle_sessions(&self, max_idle: Duration) -> usize {
        let mut to_evict = Vec::new();
        let snapshot: Vec<(String, Arc<Mutex<LiveSession>>)> = self
            .sessions
            .read()
            .iter()
            .map(|(k, v)| (k.clone(), Arc::clone(v)))
            .collect();
        for (id, live_arc) in snapshot {
            let has_running_children = self
                .agent_controls
                .read()
                .get(&id)
                .cloned()
                .is_some_and(|ctrl| ctrl.list(false).iter().any(|a| a.busy));
            if has_running_children {
                continue;
            }
            let live = live_arc.lock();
            if live.subscribers.is_empty()
                && !live.busy
                && !self.active_turns.read().contains_key(&id)
                && live
                    .idle_since
                    .is_some_and(|since| since.elapsed() >= max_idle)
            {
                to_evict.push(id);
            }
        }
        let mut count = 0;
        for id in to_evict {
            let prev_im = self.interaction_managers.read().get(&id).cloned();
            let has_running_children = self
                .agent_controls
                .read()
                .get(&id)
                .cloned()
                .is_some_and(|ctrl| ctrl.list(false).iter().any(|a| a.busy));
            // Check and remove under the map's write lock so a concurrent `subscribe` either
            // registers first (and keeps the session) or observes the eviction and rehydrates.
            let evicted = if !has_running_children
                && !self.turn_setup_interrupts.read().contains_key(&id)
                && !self.active_turns.read().contains_key(&id)
            {
                map_remove_if(&self.sessions, &id, |_, v| {
                    let l = v.lock();
                    l.subscribers.is_empty()
                        && !l.busy
                        && !self.active_turns.read().contains_key(&id)
                })
            } else {
                None
            };
            if let Some(evicted_session) = evicted {
                drop(evicted_session);
                // Preserve `sessions -> active_turns -> interaction_managers` lock order and drop
                // removed `Arc`s only after the map locks release. Prune auxiliary per-thread
                // maps only while `id` stays absent from `sessions`, `turn_setup_interrupts`, and
                // `active_turns`, and no external holder shares the `Arc`.
                let pruned = {
                    let sessions = self.sessions.read();
                    if !sessions.contains_key(&id)
                        && !self.turn_setup_interrupts.read().contains_key(&id)
                    {
                        let active_turns = self.active_turns.read();
                        if !active_turns.contains_key(&id) {
                            let has_running_children = self
                                .agent_controls
                                .read()
                                .get(&id)
                                .cloned()
                                .is_some_and(|ctrl| ctrl.list(false).iter().any(|a| a.busy));
                            let im = if let Some(prev_im) = prev_im
                                && !has_running_children
                            {
                                map_remove_if(&self.interaction_managers, &id, |_, im| {
                                    Arc::ptr_eq(im, &prev_im) && !im.has_pending()
                                })
                            } else {
                                None
                            };
                            let ledger = map_remove_if(&self.idempotency_ledgers, &id, |_, v| {
                                Arc::strong_count(v) == 1
                            });
                            let gate = map_remove_if(&self.thread_emit_gates, &id, |_, v| {
                                Arc::strong_count(v) == 1
                                    && v.all_persisted()
                                    && v.lock().emitted_requests.is_empty()
                            });
                            let persist_lock =
                                map_remove_if(&self.session_persist_locks, &id, |_, v| {
                                    Arc::strong_count(v) == 1
                                });
                            let ctrl = if !has_running_children {
                                map_remove_if(&self.agent_controls, &id, |_, v| {
                                    Arc::strong_count(v) == 1
                                        && !v.list(false).iter().any(|a| a.busy)
                                })
                            } else {
                                None
                            };
                            Some((im, ledger, gate, persist_lock, ctrl))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                drop(pruned);
                let cache = Arc::clone(&self.mcp_tool_cache);
                let evicted_id = id.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        cache.close_session(&evicted_id).await;
                    });
                }
                count += 1;
            }
        }
        self.prune_retired_interaction_managers();
        count
    }

    pub fn build_replay_health(&self, thread_id: &str, after_seq: u64) -> Option<ReplayHealth> {
        let health = match self.journal.get_health(thread_id) {
            Ok(health) => health,
            Err(err) => {
                tracing::warn!(
                    thread_id,
                    error = %err,
                    "failed to read thread journal health; requiring snapshot"
                );
                return Some(ReplayHealth {
                    trusted: false,
                    snapshot_required: true,
                    reason: "journal_read_failed".to_owned(),
                    tail_seq: 0,
                    failed_write_count: 0,
                    dropped_event_count: 0,
                });
            }
        };
        let reason = if !health.trusted {
            "journal_write_failed"
        } else if after_seq > health.tail_seq {
            "after_seq_beyond_tail"
        } else {
            "ok"
        };
        Some(ReplayHealth {
            trusted: reason == "ok",
            snapshot_required: reason != "ok",
            reason: reason.to_owned(),
            tail_seq: health.tail_seq,
            failed_write_count: health.failed_write_count,
            dropped_event_count: health.dropped_event_count,
        })
    }

    pub async fn resume_thread(
        &self,
        conn: &crate::jsonrpc::ConnectionRpcState,
        thread_id: &str,
        after_seq: u64,
    ) -> Result<(JsonRpcThread, Option<ReplayHealth>), String> {
        let connection_id = &conn.connection_id;
        let Some(mut live_arc) = self.try_load_thread(thread_id)? else {
            return Err(format!("Unknown thread: {thread_id}"));
        };
        let replay = conn.replay_gate.lock().await;
        let gate = self.thread_emit_gate(thread_id);
        let settle_deadline = tokio::time::Instant::now() + RESUME_JOURNAL_SETTLE_TIMEOUT;
        loop {
            self.journal.wait_for_idle(thread_id).await;
            let persisted = gate.persisted.notified();
            tokio::pin!(persisted);
            persisted.as_mut().enable();
            // Every event emitted before this point is either still being written (wait for it)
            // or durable; nothing can be emitted while the gate is held. The check runs under the
            // lock: an emitter counts its write and broadcasts under it, so a check made before
            // locking could miss an event broadcast in between, absent from both the journal slice
            // and the live stream.
            let emitted = gate.lock();
            let all_persisted = gate.all_persisted();
            let timed_out = !all_persisted && tokio::time::Instant::now() >= settle_deadline;
            if all_persisted || timed_out {
                let mut replay_health = self.build_replay_health(thread_id, after_seq);
                if timed_out {
                    let (tail_seq, failed_write_count, dropped_event_count) = replay_health
                        .as_ref()
                        .map(|h| (h.tail_seq, h.failed_write_count, h.dropped_event_count))
                        .unwrap_or_else(|| (self.journal_tail_seq(thread_id), 0, 0));
                    replay_health = Some(ReplayHealth {
                        trusted: false,
                        snapshot_required: true,
                        reason: "journal_settle_timeout".to_owned(),
                        tail_seq,
                        failed_write_count,
                        dropped_event_count,
                    });
                }
                let mut replayed_request_ids = HashSet::new();
                if after_seq > 0
                    && replay_health.as_ref().is_some_and(|h| h.trusted)
                    && let Ok(events) = self.journal.list(thread_id, after_seq, None)
                {
                    for ev in events {
                        self.replay_journal_event(connection_id, thread_id, ev, &mut |id| {
                            replayed_request_ids.insert(id.to_owned());
                        });
                    }
                }
                if let Some(subscribed) = self.subscribe(connection_id, thread_id) {
                    live_arc = subscribed;
                }
                // Prompts still awaiting an answer that the journal slice did not carry go to the
                // resuming connection only: they are already journaled and were broadcast to the
                // other subscribers (TS `pendingPromptEvents` / `skipPendingPromptRequestIds`).
                let im = self.interaction_managers.read().get(thread_id).cloned();
                if let Some(im) = im {
                    for (request_id, method, params) in
                        crate::jsonrpc_turn::capture_pending_server_requests(&im)
                    {
                        if replayed_request_ids.contains(&request_id)
                            || !emitted.emitted_requests.contains(&request_id)
                        {
                            continue;
                        }
                        let frame = JsonRpcLiteOutbound::ServerRequest(JsonRpcLiteRequest {
                            id: JsonRpcLiteId::String(request_id),
                            method,
                            params: Some(params),
                        });
                        self.send_to_connection(connection_id, &frame);
                    }
                }
                let thread = self.build_thread_from_live(&live_arc.lock());
                drop(emitted);
                drop(replay);
                return Ok((thread, replay_health));
            }
            drop(emitted);
            let _ = tokio::time::timeout_at(settle_deadline, persisted).await;
        }
    }

    /// Sends one journaled event to `connection_id` as its original frame; `request:*` events
    /// become server requests and report their id through `on_request`.
    fn replay_journal_event(
        &self,
        connection_id: &str,
        thread_id: &str,
        ev: cowork_storage::PersistedThreadJournalEvent,
        on_request: &mut dyn FnMut(&str),
    ) {
        if ev.event_type.starts_with("internal/") {
            return;
        }
        if let Some(req_method) = ev.event_type.strip_prefix("request:") {
            let req_id = ev
                .request_id
                .unwrap_or_else(|| format!("{thread_id}:{}", ev.seq));
            on_request(&req_id);
            let frame = JsonRpcLiteOutbound::ServerRequest(JsonRpcLiteRequest {
                id: JsonRpcLiteId::String(req_id),
                method: req_method.to_owned(),
                params: Some(ev.payload),
            });
            self.send_to_connection(connection_id, &frame);
            return;
        }
        let frame = JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
            method: ev.event_type,
            params: Some(ev.payload),
        });
        self.send_to_connection(connection_id, &frame);
    }

    pub(crate) fn thread_emit_gate(&self, thread_id: &str) -> Arc<ThreadEmitGate> {
        Arc::clone(
            self.thread_emit_gates
                .write()
                .entry(thread_id.to_owned())
                .or_default(),
        )
    }

    pub async fn read_or_hydrate_thread(
        &self,
        thread_id: &str,
        after_seq: u64,
        include_turns: bool,
    ) -> Result<Value, String> {
        if self.is_session_deleted(thread_id) {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        // Coordinate all 4 reads (`thread`, `coworkSnapshot`, `turns`, `replayHealth`) under
        // `ThreadEmitGate` after draining pending journal writes so a single `thread/read`
        // response reflects one consistent logical cursor (`SRV-14`).
        let gate = self.thread_emit_gate(thread_id);
        let settle_deadline = tokio::time::Instant::now() + RESUME_JOURNAL_SETTLE_TIMEOUT;
        let (_emitted_guard, timed_out) = loop {
            self.journal.wait_for_idle(thread_id).await;
            let persisted = gate.persisted.notified();
            tokio::pin!(persisted);
            persisted.as_mut().enable();
            let emitted = gate.lock();
            let all_persisted = gate.all_persisted();
            let timed_out = !all_persisted && tokio::time::Instant::now() >= settle_deadline;
            if all_persisted || timed_out {
                break (emitted, timed_out);
            }
            drop(emitted);
            let _ = tokio::time::timeout_at(settle_deadline, persisted).await;
        };

        let live_opt = self.get_live_thread(thread_id);
        let record_opt = if live_opt.is_some() {
            None
        } else {
            self.session_db
                .get_session_record(thread_id)
                .map_err(|e| format!("Failed to load thread {thread_id}: {e}"))?
        };

        let mut thread = if let Some(live_arc) = &live_opt {
            self.build_thread_from_live(&live_arc.lock())
        } else if let Some(rec) = &record_opt {
            self.build_thread_from_record(rec)
        } else {
            return Err(format!("Unknown thread: {thread_id}"));
        };

        let snapshot = if let Some(live_arc) = &live_opt {
            self.build_session_snapshot_for_live(&live_arc.lock())
        } else {
            let stored = self
                .session_db
                .get_session_snapshot(thread_id)
                .ok()
                .flatten()
                .filter(|v| {
                    v.get("sessionId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                        && v.get("feed").and_then(Value::as_array).is_some()
                });
            let mut snap = stored
                .or_else(|| {
                    self.session_db
                        .project_legacy_snapshot(thread_id)
                        .ok()
                        .flatten()
                })
                .unwrap_or(Value::Null);
            if let Some(obj) = snap.as_object_mut() {
                obj.entry("workflowRuns")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(su) = obj.get_mut("sessionUsage")
                    && !su.is_null()
                    && (su.get("sessionId").is_none() || su.get("budgetStatus").is_none())
                {
                    *su = Value::Null;
                    obj.insert("lastTurnUsage".to_owned(), Value::Null);
                }
            }
            snap
        };

        let mut journal_tail_seq = after_seq;
        if include_turns {
            let mut projector = ThreadTurnProjector::new();
            let mut seed_message_count = None;
            loop {
                let batch = self
                    .journal
                    .list(
                        thread_id,
                        journal_tail_seq,
                        Some(THREAD_READ_JOURNAL_BATCH_SIZE),
                    )
                    .unwrap_or_default();
                if batch.is_empty() {
                    break;
                }
                for ev in &batch {
                    if seed_message_count.is_none() {
                        seed_message_count =
                            journal_seed_message_count(&ev.event_type, &ev.payload);
                    }
                    projector.handle(&PersistedJournalEventView {
                        event_type: &ev.event_type,
                        turn_id: ev.turn_id.as_deref(),
                        item_id: ev.item_id.as_deref(),
                        payload: &ev.payload,
                    });
                }
                if let Some(last) = batch.last() {
                    journal_tail_seq = last.seq;
                }
                if batch.len() < THREAD_READ_JOURNAL_BATCH_SIZE {
                    break;
                }
            }
            let mut turns = projector.build();
            // A full read (not an `afterSeq` delta) leads with the unjournaled seed conversation
            // (e.g. a fork's copied messages), mirroring the snapshot feed.
            if after_seq == 0 {
                let journal_has_items = turns.iter().any(|t| !t.items.is_empty());
                let seed_turn = |messages: &[Value], fallback_ts: &str| {
                    seed_projected_turn(unjournaled_seed_messages(
                        thread_id,
                        messages,
                        seed_message_count,
                        journal_has_items,
                        fallback_ts,
                    ))
                };
                let seed = if let Some(live_arc) = &live_opt {
                    let live = live_arc.lock();
                    seed_turn(&live.messages, &live.updated_at)
                } else {
                    record_opt
                        .as_ref()
                        .and_then(|rec| seed_turn(&rec.messages, &rec.updated_at))
                };
                if let Some(seed) = seed {
                    turns.insert(0, seed);
                }
            }
            thread.turns = Some(turns);
        }

        let mut replay_health = self.build_replay_health(thread_id, journal_tail_seq);
        if timed_out {
            let (tail_seq, failed_write_count, dropped_event_count) = replay_health
                .as_ref()
                .map(|h| (h.tail_seq, h.failed_write_count, h.dropped_event_count))
                .unwrap_or_else(|| (journal_tail_seq.max(self.journal_tail_seq(thread_id)), 0, 0));
            replay_health = Some(ReplayHealth {
                trusted: false,
                snapshot_required: true,
                reason: "journal_settle_timeout".to_owned(),
                tail_seq,
                failed_write_count,
                dropped_event_count,
            });
        }
        let mut resp = Map::new();
        resp.insert(
            "thread".to_owned(),
            serde_json::to_value(&thread).unwrap_or(Value::Null),
        );
        resp.insert("coworkSnapshot".to_owned(), snapshot);
        if include_turns {
            resp.insert("journalTailSeq".to_owned(), json!(journal_tail_seq));
        }
        if let Some(rh) = replay_health {
            resp.insert(
                "replayHealth".to_owned(),
                serde_json::to_value(rh).unwrap_or(Value::Null),
            );
        }
        Ok(Value::Object(resp))
    }

    pub fn list_workspace_threads(
        &self,
        cwd: &Path,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> (Vec<JsonRpcThread>, usize) {
        let mut threads = self.list_root_threads(Some(&cwd.to_string_lossy()));
        threads.sort_unstable_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        let total = threads.len();
        (
            threads
                .into_iter()
                .skip(offset.unwrap_or(0))
                .take(limit.unwrap_or(usize::MAX))
                .collect(),
            total,
        )
    }

    pub(crate) fn list_root_threads(&self, cwd: Option<&str>) -> Vec<JsonRpcThread> {
        let mut listing = self
            .session_db
            .list_root_thread_summaries(cwd)
            .unwrap_or_default();
        let mut stored: HashMap<_, _> = std::mem::take(&mut listing.rows)
            .into_iter()
            .map(|row| (row.session.session_id.clone(), row))
            .collect();
        let mut threads = Vec::with_capacity(stored.len());
        let live_sessions: Vec<_> = self.sessions.read().values().cloned().collect();
        for live_arc in live_sessions {
            let live = live_arc.lock();
            if live.session_kind != SessionKind::Root
                || live.parent_session_id.is_some()
                || live.role.is_some()
            {
                continue;
            }
            if !(live.busy
                || live.message_count > 0
                || live.title_source != SessionTitleSource::Default
                || live.has_pending_ask
                || live.has_pending_approval)
            {
                continue;
            }
            // Project membership comes from storage, not `live.cwd`: moving a chat to another
            // project keeps its execution cwd.
            if let Some(row) = stored.remove(&live.id) {
                threads.push(Self::live_thread_summary(
                    &live,
                    row.metadata,
                    row.journal_tail_seq,
                ));
            } else if listing.includes_live_without_row(&live.id, &live.cwd)
                && !self.task_coordinator.is_task_thread(&live.id)
            {
                // A live thread need not have had a durable session row at the time of the read.
                threads.push(self.build_thread_from_live(&live));
            }
        }
        for row in stored.into_values() {
            let s = row.session;
            if !(row
                .execution_state
                .is_some_and(|state| state.is_transient())
                || s.message_count > 0
                || s.title_source != SessionTitleSource::Default
                || s.has_pending_ask
                || s.has_pending_approval)
            {
                continue;
            }
            threads.push(JsonRpcThread {
                id: s.session_id,
                title: s.title,
                preview: row.last_message_preview,
                model_provider: s.provider.as_str().to_owned(),
                model: s.model,
                cwd: row.working_directory,
                created_at: s.created_at,
                updated_at: s.updated_at,
                message_count: s.message_count,
                last_event_seq: s.last_event_seq.max(row.journal_tail_seq),
                has_pending_ask: s.has_pending_ask,
                has_pending_approval: s.has_pending_approval,
                status: ThreadStatus {
                    status_type: "notLoaded".to_owned(),
                },
                pinned: row.metadata.pinned,
                pinned_at: row.metadata.pinned_at,
                archived: row.metadata.archived,
                archived_at: row.metadata.archived_at,
                project_id: row.project_id,
                section_id: row.section_id,
                unread: row.unread,
                turns: None,
            });
        }
        threads
    }

    pub async fn set_thread_pinned(
        &self,
        thread_id: &str,
        pinned: bool,
    ) -> Result<JsonRpcThread, String> {
        if self.task_coordinator.is_task_thread(thread_id) {
            return Err("Task-owned threads are not managed by thread-management tools".to_owned());
        }
        if self.load_thread(thread_id).is_none() {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.session_db
            .upsert_thread_metadata(PersistedThreadMetadataPatch {
                thread_id: thread_id.to_owned(),
                pinned: Some(pinned),
                pinned_at: Some(pinned.then(|| now.clone())),
                archived: None,
                archived_at: None,
                updated_at: Some(now),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        // A concurrent delete can remove the thread while the metadata write is in flight.
        let Some(live_arc) = self.load_thread(thread_id) else {
            return Err(format!("Unknown thread: {thread_id}"));
        };
        let out = self.build_thread_from_live(&live_arc.lock());
        Ok(out)
    }

    pub async fn set_thread_archived(
        &self,
        thread_id: &str,
        archived: bool,
    ) -> Result<JsonRpcThread, String> {
        if self.task_coordinator.is_task_thread(thread_id) {
            return Err("Task-owned threads are not managed by thread-management tools".to_owned());
        }
        if self.load_thread(thread_id).is_none() {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.session_db
            .upsert_thread_metadata(PersistedThreadMetadataPatch {
                thread_id: thread_id.to_owned(),
                pinned: None,
                pinned_at: None,
                archived: Some(archived),
                archived_at: Some(archived.then(|| now.clone())),
                updated_at: Some(now),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        // A concurrent delete can remove the thread while the metadata write is in flight.
        let Some(live_arc) = self.load_thread(thread_id) else {
            return Err(format!("Unknown thread: {thread_id}"));
        };
        let out = self.build_thread_from_live(&live_arc.lock());
        Ok(out)
    }

    pub(crate) fn ensure_thread_execution_workspace(&self, thread_id: &str) -> Result<(), String> {
        let cwd = if let Some(live_arc) = self.try_load_thread(thread_id)? {
            live_arc.lock().cwd.clone()
        } else {
            let record = self
                .session_db
                .get_session_record(thread_id)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("Unknown thread: {thread_id}"))?;
            record.working_directory
        };
        if same_workspace_path(&cwd, &self.working_directory.to_string_lossy()) {
            return Ok(());
        }
        let canonical = canonicalize_sync(Path::new(&cwd));
        let one_off_root = canonicalize_sync(&get_one_off_chats_root(&self.homedir));
        let worktree_root = canonicalize_sync(&self.worktree_service.worktrees_root());
        if is_inside(&one_off_root, &canonical) || is_inside(&worktree_root, &canonical) {
            Ok(())
        } else {
            Err("Chat content must be handled by its execution workspace".to_owned())
        }
    }

    pub(crate) fn manageable_thread_snapshot(
        &self,
        thread_id: &str,
    ) -> Result<JsonRpcThread, String> {
        if self.task_coordinator.is_task_thread(thread_id) {
            return Err("Task-owned threads are not managed by thread-management tools".to_owned());
        }
        if let Some(live_arc) = self.try_load_thread(thread_id)? {
            let live = live_arc.lock();
            if live.session_kind != SessionKind::Root
                || live.parent_session_id.is_some()
                || live.role.is_some()
            {
                return Err("Only root chats can be organized".to_owned());
            }
            return Ok(self.build_thread_from_live(&live));
        }
        let record = self
            .session_db
            .get_session_record(thread_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("Unknown thread: {thread_id}"))?;
        if record.session_kind != SessionKind::Root
            || record.parent_session_id.is_some()
            || record.role.is_some()
        {
            return Err("Only root chats can be organized".to_owned());
        }
        Ok(self.build_thread_from_record(&record))
    }

    pub async fn set_thread_project(
        &self,
        thread_id: &str,
        project_id: Option<String>,
        project_path: Option<String>,
    ) -> Result<JsonRpcThread, String> {
        self.manageable_thread_snapshot(thread_id)?;
        self.session_db
            .set_thread_project_override(thread_id, project_id, project_path)
            .await
            .map_err(|error| error.to_string())?;
        self.manageable_thread_snapshot(thread_id)
    }

    pub async fn set_thread_unread(
        &self,
        thread_id: &str,
        unread: bool,
    ) -> Result<JsonRpcThread, String> {
        self.manageable_thread_snapshot(thread_id)?;
        self.session_db
            .set_thread_unread(thread_id, unread)
            .await
            .map_err(|error| error.to_string())?;
        self.manageable_thread_snapshot(thread_id)
    }

    pub async fn set_thread_section(
        &self,
        thread_id: &str,
        section_id: Option<String>,
    ) -> Result<JsonRpcThread, String> {
        self.manageable_thread_snapshot(thread_id)?;
        self.session_db
            .set_thread_section(thread_id, section_id)
            .await
            .map_err(|error| error.to_string())?;
        self.manageable_thread_snapshot(thread_id)
    }

    pub async fn upsert_thread_section(
        &self,
        section_id: String,
        project_path: String,
        name: String,
        position: Option<i64>,
    ) -> Result<ThreadSection, String> {
        self.session_db
            .upsert_thread_section(UpsertThreadSectionInput {
                section_id,
                project_path,
                name,
                position,
            })
            .await
            .map_err(|error| error.to_string())
    }

    pub async fn delete_thread_section(
        &self,
        project_path: &str,
        section_id: &str,
    ) -> Result<bool, String> {
        self.session_db
            .delete_thread_section(project_path, section_id)
            .await
            .map_err(|error| error.to_string())
    }

    pub async fn set_session_title(&self, thread_id: &str, title: &str) -> Result<Value, String> {
        if self.is_session_deleted(thread_id) {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        let Some(mut live_arc) = self.try_load_thread(thread_id)? else {
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            return Err("cowork/session/title/set requires threadId and title".to_owned());
        };
        let trimmed = title.trim();
        let mut attempts = 0usize;
        let (event, changed) = loop {
            attempts += 1;
            self.refresh_idle_root(&live_arc)
                .await
                .map_err(|e| e.to_string())?;
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            if !self
                .get_live_thread(thread_id)
                .is_some_and(|current| Arc::ptr_eq(&current, &live_arc))
            {
                if attempts >= 4 {
                    return Err(
                        "Thread was evicted while updating session title; please retry.".to_owned(),
                    );
                }
                live_arc = self
                    .try_load_thread(thread_id)?
                    .ok_or_else(|| format!("Unknown thread: {thread_id}"))?;
                continue;
            }
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let result = {
                let mut live = live_arc.lock();
                let prev = (live.title.clone(), live.title_source);
                live.title = if trimmed.is_empty() {
                    "New session".to_owned()
                } else {
                    trimmed.to_owned()
                };
                live.title_source = if trimmed.is_empty() {
                    SessionTitleSource::Default
                } else {
                    SessionTitleSource::Manual
                };
                live.title_model = None;
                live.updated_at = now;
                let changed = prev != (live.title.clone(), live.title_source);
                let event = json!({
                    "type": "session_info",
                    "sessionId": live.id,
                    "title": live.title,
                    "titleSource": live.title_source,
                    "titleModel": live.title_model,
                    "createdAt": live.created_at,
                    "updatedAt": live.updated_at,
                    "provider": live.provider,
                    "model": live.model,
                });
                (event, changed)
            };
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            if self
                .get_live_thread(thread_id)
                .is_some_and(|current| Arc::ptr_eq(&current, &live_arc))
            {
                break result;
            }
            if attempts >= 4 {
                return Err(
                    "Thread was evicted while updating session title; please retry.".to_owned(),
                );
            }
            live_arc = self
                .try_load_thread(thread_id)?
                .ok_or_else(|| format!("Unknown thread: {thread_id}"))?;
        };
        self.persist_live_session(&live_arc, "session_info")
            .await
            .map_err(|e| e.to_string())?;
        if self.is_session_deleted(thread_id) {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        // `SessionMetadataManager.updateSessionInfo` emitted `session_info` (projected as
        // `cowork/session/info`) to every subscriber when the title actually changed.
        if changed {
            self.broadcast_session_event(thread_id, "cowork/session/info", &event);
        }
        Ok(event)
    }

    /// Sends a session-scoped event to every connection subscribed to `thread_id`, mirroring
    /// TS `notificationProjector` (the requester gets it too when subscribed).
    pub(crate) fn broadcast_session_event(&self, thread_id: &str, method: &str, event: &Value) {
        self.broadcast_to_thread(
            thread_id,
            None,
            &JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                method: method.to_owned(),
                params: Some(event.clone()),
            }),
        );
    }

    pub async fn set_session_model(
        &self,
        thread_id: &str,
        provider_raw: Option<&str>,
        model: &str,
    ) -> Result<Value, String> {
        self.ensure_thread_execution_workspace(thread_id)?;
        let trimmed_model = model.trim();
        if trimmed_model.is_empty() {
            return Err("Model ID must not be empty".to_owned());
        }
        // `ProviderAuthManager.setModel` rejected a switch while the agent was running: the
        // turn writes its provider continuation state back to the session when it settles.
        // Hold `SessionBusyClaimGuard` across workspace-default and session persistence so a
        // concurrent `turn/start`, config write, or idle eviction cannot race the switch.
        let Some(busy_guard) = self.try_claim_session_busy(thread_id)? else {
            return Err("cowork/session/model/set requires threadId and model".to_owned());
        };
        let live_arc = Arc::clone(busy_guard.live());
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let (event, root_selection) = {
            let mut live = live_arc.lock();
            let prev_provider = live.provider;
            let prev_model = live.model.clone();
            if let Some(p_str) = provider_raw.map(str::trim).filter(|s| !s.is_empty()) {
                let parsed = ProviderName::parse(p_str)
                    .ok_or_else(|| format!("Unknown provider: {p_str}"))?;
                live.provider = parsed;
            }
            live.model = trimmed_model.to_owned();
            let changed = live.provider != prev_provider || live.model != prev_model;
            if changed {
                live.provider_state = None;
                // Drop reasoning state the newly selected model does not support so the next
                // turn never forwards a stale reasoning payload (`ProviderAuthManager.ts` parity).
                self.reconcile_live_reasoning_state(&mut live);
            }
            live.updated_at = now;
            // Only root sessions write their selection to the workspace defaults
            // (`persistModelSelectionImpl` was root-only); an unchanged selection is a no-op
            // (`setModel` returned before `applyPreparedModelSelection`).
            let root_selection =
                (changed && live.session_kind == SessionKind::Root).then(|| RootModelSelection {
                    cwd: PathBuf::from(&live.cwd),
                    prev_provider,
                    prev_model,
                    provider: live.provider,
                    model: live.model.clone(),
                    overrides: live.config_overrides.clone(),
                });
            let event = json!({
                "type": "config_updated",
                "sessionId": live.id,
                "config": {
                    "provider": live.provider,
                    "model": live.model,
                    "workingDirectory": live.cwd,
                }
            });
            (event, root_selection)
        };
        // TS `applyPreparedModelSelection` persisted the selection before queueing the session
        // snapshot; a failed write keeps the session-local switch and reports an `error` event
        // instead of failing the request.
        let mut persist_error = None;
        if let Some(selection) = &root_selection {
            match self.persist_root_model_selection(selection).await {
                Ok(()) => self.refresh_agent_control_config(thread_id),
                Err(e) => persist_error = Some(e),
            }
        }
        self.persist_live_session(&live_arc, "config_updated")
            .await
            .map_err(|e| e.to_string())?;
        drop(busy_guard);
        // TS `applyPreparedModelSelection` emitted the update through the notification
        // projector, so every client subscribed to the thread (not only the requester) learns
        // the new selection.
        self.broadcast_to_thread(
            thread_id,
            None,
            &JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                method: "cowork/session/configUpdated".to_owned(),
                params: Some(event.clone()),
            }),
        );
        if let Some(err) = persist_error {
            self.broadcast_to_thread(
                thread_id,
                None,
                &JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                    method: "error".to_owned(),
                    params: Some(json!({
                        "type": "error",
                        "sessionId": thread_id,
                        "message": format!(
                            "Model updated for this session, but failed to persist defaults: {err}"
                        ),
                        "code": "internal_error",
                        "source": "session",
                    })),
                }),
            );
        }
        Ok(event)
    }

    /// Writes a root session's model selection to its workspace `.cowork/config.json`
    /// (`SessionRegistry.persistModelSelectionImpl` → `persistProjectConfigPatch`): provider,
    /// model and the child routing re-normalized for the new selection
    /// (`ProviderAuthManager.prepareModelSelection`'s `persistSelection`).
    async fn persist_root_model_selection(
        &self,
        selection: &RootModelSelection,
    ) -> Result<(), String> {
        let mut current = self
            .load_workspace_config(&selection.cwd)
            .map_err(|e| e.to_string())?;
        current.provider = selection.prev_provider;
        current.model = selection.prev_model.clone();
        crate::extension_mcp_agent_routes::apply_session_child_routing_overrides(
            &mut current,
            &selection.overrides,
        );
        apply_model_selection_child_routing(&mut current, selection.provider, &selection.model);
        let mut patch = ProjectConfigPatch {
            provider: Some(selection.provider),
            model: Some(selection.model.clone()),
            ..ProjectConfigPatch::default()
        };
        set_child_routing_patch(&mut patch, current);
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        persist_project_config_patch(
            &selection.cwd.join(".cowork"),
            &patch,
            None,
            Some(&paths.config_dir),
        )
        .await
        .map_err(|e| e.to_string())
    }

    /// Provider-option defaults the selected model declares, used to gate model-specific
    /// reasoning keys. Shares `ModelRegistry::resolved_provider_option_defaults` with config
    /// resolution (`getResolvedModelMetadataSync` in `src/models/registry.ts`): static registry
    /// metadata, then the provider's discovery cache, then the custom-id placeholder heuristics.
    pub(crate) fn model_provider_option_defaults(
        &self,
        provider: ProviderName,
        model_id: &str,
    ) -> Map<String, Value> {
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        self.model_registry()
            .resolved_provider_option_defaults(provider, model_id, &paths)
    }

    /// Reconciles a thread's stored `providerOptions` override and requested reasoning effort
    /// against the thread's current model capabilities.
    pub(crate) fn reconcile_live_reasoning_state(&self, live: &mut LiveSession) {
        let provider = live.provider;
        let defaults = self.model_provider_option_defaults(provider, &live.model);
        if let Some(po) = live
            .config_overrides
            .get("providerOptions")
            .and_then(Value::as_object)
        {
            match reconcile_reasoning_provider_options(po, provider, &defaults) {
                Some(next) => {
                    live.config_overrides
                        .insert("providerOptions".to_owned(), Value::Object(next));
                }
                None => {
                    live.config_overrides.remove("providerOptions");
                }
            }
        }
        if let Some(effort) = live.requested_reasoning_effort.clone()
            && !self.model_accepts_reasoning_effort(provider, &live.model, &effort, &defaults)
        {
            live.requested_reasoning_effort = None;
            live.effective_reasoning_effort = None;
        }
    }

    /// Whether `provider`/`model` takes reasoning effort `effort` (TS
    /// `assertModelReasoningEffort`): the model must declare a reasoning configuration in its
    /// resolved provider-option defaults, and the effort must be one it advertises (discovery
    /// cache first, then the bundled catalog; no list keeps the declared-reasoning check only).
    /// Providers without a reasoning option never take one.
    pub(crate) fn model_accepts_reasoning_effort(
        &self,
        provider: ProviderName,
        model: &str,
        effort: &str,
        defaults: &Map<String, Value>,
    ) -> bool {
        let declares_reasoning = match provider {
            ProviderName::Openai => defaults.contains_key("reasoningEffort"),
            ProviderName::Google => defaults.contains_key("thinkingConfig"),
            ProviderName::Anthropic => {
                defaults.contains_key("effort") || defaults.contains_key("thinking")
            }
            ProviderName::Bedrock => {
                let lower = model.trim().to_ascii_lowercase();
                lower.contains("claude")
                    || defaults.contains_key("reasoningEffort")
                    || defaults.contains_key("effort")
            }
            ProviderName::CodexCli
            | ProviderName::ClaudeSdk
            | ProviderName::AntigravityAcp
            | ProviderName::Lmstudio
            | ProviderName::Fireworks
            | ProviderName::Firepass
            | ProviderName::Together
            | ProviderName::OpencodeGo
            | ProviderName::OpencodeZen => true,
            _ => false,
        };
        if !declares_reasoning {
            return false;
        }
        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        if provider == ProviderName::Google {
            let base_url = self.configured_google_base_url(None);
            let api_hint =
                cowork_config::models::find_discovered_model_sync(&paths, provider, model)
                    .and_then(|cached| {
                        cowork_providers::google_api_hint_from_runtime_options(
                            cached.runtime_options.as_ref(),
                        )
                    });
            let resolved = cowork_providers::resolve_google_model_reasoning(
                Some(&paths),
                base_url.as_deref(),
                model,
                api_hint.as_ref(),
            );
            return resolved
                .reasoning
                .is_some_and(|r| r.available_efforts.iter().any(|e| e == effort));
        }
        let declared = cowork_config::models::find_discovered_model_sync(&paths, provider, model)
            .and_then(|cached| cached.reasoning)
            .and_then(|reasoning| reasoning.available_efforts)
            .or_else(|| {
                self.model_registry()
                    .get(provider, model.trim())
                    .and_then(|m| m.supported_reasoning_efforts.clone())
            });
        declared.is_none_or(|efforts| efforts.iter().any(|e| e == effort))
    }

    pub async fn set_session_usage_budget(
        &self,
        thread_id: &str,
        warn_at_usd: Option<Option<f64>>,
        stop_at_usd: Option<Option<f64>>,
    ) -> Result<Value, String> {
        let Some(live_arc) = self.load_thread(thread_id) else {
            return Err("cowork/session/usageBudget/set requires threadId".to_owned());
        };
        let update = cowork_inference::BudgetThresholdUpdate {
            warn_at_usd,
            stop_at_usd,
        };
        let event = {
            let mut live = live_arc.lock();
            // A running turn owns the session's tracker: update it in place so the change
            // governs the turn's next step boundary and its final usage snapshot. The turn
            // detaches it under this same lock, so the change cannot fall between the two.
            let (budget, event) = if let Some(active) = live.active_cost_tracker.clone() {
                active.update_budget(update).map_err(|e| e.to_string())?;
                active.with_tracker(|tracker| {
                    (
                        tracker.get_budget_status(),
                        crate::jsonrpc_turn::session_usage_event(&live.id, tracker),
                    )
                })
            } else {
                let mut tracker = crate::jsonrpc_turn::rehydrate_session_cost_tracker(
                    &live.id,
                    live.cost_tracker_snapshot.clone(),
                    live.warn_at_usd,
                    live.stop_at_usd,
                );
                tracker.update_budget(update).map_err(|e| e.to_string())?;
                if live.cost_tracker_snapshot.is_some() {
                    live.cost_tracker_snapshot = serde_json::to_value(tracker.get_snapshot()).ok();
                }
                (
                    tracker.get_budget_status(),
                    crate::jsonrpc_turn::session_usage_event(&live.id, &tracker),
                )
            };
            live.warn_at_usd = budget.warn_at_usd;
            live.stop_at_usd = budget.stop_at_usd;
            live.updated_at =
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            event
        };
        self.persist_live_session(&live_arc, "session_usage")
            .await
            .map_err(|e| e.to_string())?;
        // `setSessionUsageBudget` emitted `session_usage` (`cowork/session/usage`) to the
        // thread's subscribers.
        self.broadcast_session_event(thread_id, "cowork/session/usage", &event);
        Ok(event)
    }

    pub fn build_session_config_event(
        &self,
        session_id: &str,
        cfg: &AgentConfig,
        overrides: Option<&Map<String, Value>>,
    ) -> Value {
        let mut config_obj = json!({
            "yolo": self.yolo,
            "observabilityEnabled": cfg.observability_enabled,
            "backupsEnabled": cfg.backups_enabled,
            "defaultBackupsEnabled": cfg.backups_enabled,
            "enableMemory": cfg.enable_memory,
            "memoryRequireApproval": cfg.memory_require_approval,
            "advancedMemory": cfg.advanced_memory,
            "skillImprovementEnabled": cfg.skill_improvement_enabled,
            "skillImprovementScope": cfg.skill_improvement_scope,
            "skillImprovementExcludedSkills": cfg.skill_improvement_excluded_skills,
            "preferredChildModel": cfg.preferred_child_model,
            "childModelRoutingMode": cfg.child_model_routing_mode,
            "preferredChildModelRef": cfg.preferred_child_model_ref,
            "allowedChildModelRefs": cfg.allowed_child_model_refs,
            "maxSteps": 100,
            "workflowMaxConcurrentAgents": cfg.workflow_max_concurrent_agents,
            "toolOutputOverflowChars": cfg.tool_output_overflow_chars,
            "userName": cfg.user_name,
            "userProfile": {
                "instructions": cfg.user_profile.instructions,
                "work": cfg.user_profile.work,
                "details": cfg.user_profile.details,
            }
        });
        // The persisted workspace overflow default (`projectConfigOverrides`), emitted only when
        // the project config sets it: a number, or `null` for an explicit disable. Absent means
        // the workspace inherits the built-in/user default (TS `getSessionConfigEvent` parity).
        if let Some(project) = &cfg.project_config_overrides {
            config_obj["defaultToolOutputOverflowChars"] =
                json!(project.tool_output_overflow_chars);
        }
        if let Some(m) = &cfg.memory_generation_model {
            config_obj["memoryGenerationModel"] = json!(m);
        }
        if let Some(m) = &cfg.skill_improvement_model {
            config_obj["skillImprovementModel"] = json!(m);
        }
        // The effective editable options: the session override layered over the workspace
        // options exactly as the turn runner merges them, so the event reports what the next
        // turn uses (TS `getSessionConfigEvent` read the merged `state.config.providerOptions`).
        // A partial override (e.g. only `google.nativeWebSearch`) must not hide an inherited
        // workspace setting such as `google.thinkingConfig`.
        let session_po = overrides
            .and_then(|o| o.get("providerOptions"))
            .and_then(Value::as_object);
        let mut effective_po = cfg.provider_options.clone().unwrap_or_default();
        if let Some(over) = session_po {
            overlay_session_provider_options(&mut effective_po, over.clone());
        }
        if let Some(po) = pick_editable_provider_options(&effective_po) {
            config_obj["providerOptions"] = Value::Object(po);
        }
        let mut effective_tc = cfg.tool_calling.clone();
        if let Some(overrides) = overrides {
            crate::jsonrpc_turn::apply_session_tool_calling_overrides(&mut effective_tc, overrides);
        }
        config_obj["toolCalling"] = json!(effective_tc);
        // The effective profile: the session's stored `userProfile` fields layered over the
        // workspace profile one field at a time (TS `buildNextConfig` spread the patch over
        // `effectiveUserProfile`, and `getSessionConfigEvent` emitted all three fields). The
        // desktop replaces its workspace profile with this event, so a partial override such as
        // only `work` must not blank the inherited `instructions` and `details`.
        if let Some(over) = overrides
            .and_then(|o| o.get("userProfile"))
            .and_then(Value::as_object)
        {
            for field in USER_PROFILE_FIELDS {
                if let Some(v) = over.get(field).and_then(Value::as_str) {
                    config_obj["userProfile"][field] = json!(v);
                }
            }
        }
        if let (Some(Value::Object(dst)), Some(ovr)) = (Some(&mut config_obj), overrides) {
            // `providerOptions`, `userProfile`, and `toolCalling` were merged over the workspace
            // values above.
            for (k, v) in ovr.iter().filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "providerOptions"
                        | "userProfile"
                        | "toolCalling"
                        | "deferredToolSearch"
                        | "codeMode"
                )
            }) {
                if k == "toolOutputOverflowChars" {
                    // A session overflow patch is also the session's project override
                    // (`prepareConfigUpdate` set both).
                    dst.insert("defaultToolOutputOverflowChars".to_owned(), v.clone());
                }
                dst.insert(k.clone(), v.clone());
            }
        }
        json!({
            "type": "session_config",
            "sessionId": session_id,
            "config": config_obj,
        })
    }

    pub async fn set_session_config(
        &self,
        thread_id: &str,
        patch: Map<String, Value>,
    ) -> Result<Value, String> {
        if self.is_session_deleted(thread_id) {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        self.ensure_thread_execution_workspace(thread_id)?;
        let Some(mut live_arc) = self.load_thread(thread_id) else {
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            return Err("cowork/session/config/set requires threadId and config".to_owned());
        };
        let cwd = PathBuf::from(live_arc.lock().cwd.clone());
        let mut cfg = self
            .load_workspace_config(&cwd)
            .map_err(|e| e.to_string())?;
        // Validate and map the persistable fields before touching live state
        // (`SessionMetadataManager.prepareConfigUpdate` / `buildPersistPatch` parity).
        let mut proj_patch = ProjectConfigPatch::default();
        apply_session_config_to_project_patch(&patch, &mut proj_patch)?;
        // The config the session reported before this update (the workspace write below can
        // change `cfg` itself).
        let cfg_before = cfg.clone();
        if self.should_persist_session_config(&live_arc, &cfg, &patch, &mut proj_patch) {
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            // Root sessions persist accepted settings to the workspace (and, for user-scoped
            // keys, the user) config before applying them, as `applyPreparedConfigUpdate` did
            // through `persistProjectConfigPatchImpl`; a failed write rejects the update.
            let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
            persist_project_config_patch(
                &cwd.join(".cowork"),
                &proj_patch,
                None,
                Some(&paths.config_dir),
            )
            .await
            .map_err(|e| format!("Failed to persist config defaults: {e}"))?;
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            cfg = self
                .load_workspace_config(&cwd)
                .map_err(|e| e.to_string())?;
        }
        let backups_toggled = patch.get("backupsEnabled").and_then(Value::as_bool);
        let refreshes_prompt = SYSTEM_PROMPT_REFRESH_CONFIG_KEYS
            .iter()
            .any(|k| patch.contains_key(*k));
        // `cowork/session/config/set` is allowed while a turn is running, so we do not claim
        // `SessionBusyClaimGuard` here. Instead, verify `live_arc` is still the active entry
        // in `self.sessions` (and not deleted) after `persist_project_config_patch` and after
        // releasing `live_arc.lock()` (preserving `sessions -> live` lock order).
        let mut attempts = 0usize;
        let (event, meta_for_backup, refreshed_child_prompt, config_changed) = loop {
            attempts += 1;
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            match self.get_live_thread(thread_id) {
                Some(current) if Arc::ptr_eq(&current, &live_arc) => {}
                Some(current) => live_arc = current,
                None => {
                    live_arc = self
                        .try_load_thread(thread_id)?
                        .ok_or_else(|| format!("Unknown thread: {thread_id}"))?;
                }
            }
            let result = {
                let mut live = live_arc.lock();
                let before =
                    self.build_session_config_event(&live.id, &cfg, Some(&live.config_overrides));
                let prior_overrides = live.config_overrides.clone();
                merge_session_config_overrides(&mut live.config_overrides, patch.clone());
                live.updated_at =
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let evt =
                    self.build_session_config_event(&live.id, &cfg, Some(&live.config_overrides));
                // Only root sessions rebuild their prompt every turn; a child keeps its saved prompt,
                // so a change to a key TS refreshed `state.system` on re-renders the child's profile
                // section into it (keeping its role/profile prompt and `systemPromptSuffix`) and it
                // is persisted below, surviving later turns and restarts.
                let refreshed_child_prompt = (refreshes_prompt
                    && live.session_kind != SessionKind::Root
                    && before["config"] != evt["config"])
                    .then(|| {
                        let mut effective = cfg.clone();
                        crate::jsonrpc_turn::apply_session_config_overrides(
                            &mut effective,
                            &live.config_overrides,
                        );
                        let base = cowork_harness::agents::persisted_child_system_prompt(
                            &self.built_in_dir,
                            &live.system_prompt,
                            live.role.as_deref(),
                            live.profile.as_ref(),
                        );
                        live.system_prompt =
                            cowork_harness::agents::with_child_user_profile_section(
                                &base,
                                &effective.user_name,
                                &effective.user_profile,
                            );
                        (live.parent_session_id.clone(), live.system_prompt.clone())
                    });
                let meta = backups_toggled.map(|enabled| {
                    (
                        enabled,
                        live.id.clone(),
                        live.title.clone(),
                        live.provider.as_str().to_owned(),
                        live.model.clone(),
                    )
                });
                let config_changed =
                    self.build_session_config_event(&live.id, &cfg_before, Some(&prior_overrides))
                        ["config"]
                        != evt["config"];
                (evt, meta, refreshed_child_prompt, config_changed)
            };
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            if self
                .get_live_thread(thread_id)
                .is_some_and(|current| Arc::ptr_eq(&current, &live_arc))
            {
                break result;
            }
            if attempts >= 4 {
                return Err(
                    "Thread was evicted while updating session config; please retry.".to_owned(),
                );
            }
        };
        if self.is_session_deleted(thread_id) {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        // The parent's hydrated controller runs the child's executor turns and persists the
        // child with its own copy of the prompt; update it before persisting so neither path
        // writes back the stale one.
        if let Some((Some(parent_id), prompt)) = refreshed_child_prompt {
            let ctrl = self.agent_controls.read().get(&parent_id).cloned();
            if let Some(ctrl) = ctrl {
                ctrl.set_child_system_prompt(thread_id, &prompt);
            }
        }
        if self.is_session_deleted(thread_id) {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        self.persist_live_session(&live_arc, "session_config")
            .await
            .map_err(|e| e.to_string())?;
        if self.is_session_deleted(thread_id) {
            return Err(format!("Unknown thread: {thread_id}"));
        }
        self.refresh_agent_control_config(thread_id);
        // `SessionMetadataManager.applyPreparedConfigUpdate` emitted `session_config`
        // (`cowork/session/config`) to the thread's subscribers once an accepted change was
        // persisted; an update that leaves the effective config unchanged emitted nothing.
        if config_changed {
            self.broadcast_session_event(thread_id, "cowork/session/config", &event);
        }
        if let Some((enabled, id, title, provider, model)) = meta_for_backup {
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            // The initial snapshot may copy a large workspace. Keep filesystem work
            // off the RPC executor while preserving event ordering for this update.
            let manager = Arc::clone(&self.backup_manager);
            let state = tokio::task::spawn_blocking(move || {
                if enabled {
                    manager
                        .ensure_initial_backup(&id, &cwd, Some(title), Some(provider), Some(model))
                        .unwrap_or_else(|_| manager.read_session_backup_state(&id, &cwd, true))
                } else {
                    manager.read_session_backup_state(&id, &cwd, false)
                }
            })
            .await
            .map_err(|e| format!("Failed to read session backup state: {e}"))?;
            if self.is_session_deleted(thread_id) {
                return Err(format!("Unknown thread: {thread_id}"));
            }
            self.emit_session_backup_state(thread_id, None, "requested", &state);
        }
        Ok(event)
    }

    /// Decides whether an accepted `cowork/session/config/set` patch is written to the config
    /// files, and finalizes `proj_patch` for that write (`prepareConfigUpdate` /
    /// `buildPersistPatch` parity):
    /// - only root sessions persist (`persistProjectConfigPatchImpl` was root-only);
    /// - nothing is written when the patch leaves the effective session config unchanged;
    /// - `featureFlags`, `yolo` and `maxSteps` stay session-only;
    /// - `backupsEnabled` is dropped when it equals the configured default;
    /// - child routing is persisted normalized, together with the session's provider/model.
    fn should_persist_session_config(
        &self,
        live_arc: &Arc<Mutex<LiveSession>>,
        cfg: &AgentConfig,
        patch: &Map<String, Value>,
        proj_patch: &mut ProjectConfigPatch,
    ) -> bool {
        let live = live_arc.lock();
        if live.session_kind != SessionKind::Root {
            return false;
        }
        let mut next_overrides = live.config_overrides.clone();
        merge_session_config_overrides(&mut next_overrides, patch.clone());
        let before = self.build_session_config_event(&live.id, cfg, Some(&live.config_overrides));
        let after = self.build_session_config_event(&live.id, cfg, Some(&next_overrides));
        let clears = patch
            .iter()
            .any(|(k, v)| cleared_config_key(k).is_some() && v.as_bool() == Some(true));
        if before["config"] == after["config"] && !clears {
            return false;
        }

        proj_patch.feature_flags = None;
        // SECURITY BOUNDARY: only the editable provider-option allowlist reaches the workspace
        // config; endpoint, header and credential overrides are never written there.
        proj_patch.provider_options = patch
            .get("providerOptions")
            .and_then(Value::as_object)
            .and_then(pick_editable_provider_options)
            .map(|mut po| {
                cowork_config::strip_provider_option_endpoints(&mut po);
                po
            })
            .filter(|po| !po.is_empty());
        if proj_patch.backups_enabled == Some(cfg.backups_enabled) {
            proj_patch.backups_enabled = None;
        }
        let routing_changed = CHILD_ROUTING_CONFIG_KEYS
            .iter()
            .any(|k| patch.get(*k).is_some_and(|v| !v.is_null()));
        if routing_changed {
            let mut routed = cfg.clone();
            routed.provider = live.provider;
            routed.model = live.model.clone();
            crate::extension_mcp_agent_routes::apply_session_child_routing_overrides(
                &mut routed,
                &next_overrides,
            );
            proj_patch.provider = Some(routed.provider);
            proj_patch.model = Some(routed.model);
            proj_patch.child_model_routing_mode = Some(routed.child_model_routing_mode);
            proj_patch.preferred_child_model = Some(routed.preferred_child_model);
            proj_patch.preferred_child_model_ref = Some(routed.preferred_child_model_ref);
            proj_patch.allowed_child_model_refs = Some(routed.allowed_child_model_refs);
        }
        true
    }

    pub fn get_harness_context(&self, thread_id: &str) -> Result<Value, String> {
        let Some(live_arc) = self.load_thread(thread_id) else {
            return Err("cowork/session/harnessContext/get requires threadId".to_owned());
        };
        let live = live_arc.lock();
        Ok(json!({
            "type": "harness_context",
            "sessionId": live.id,
            "context": live.harness_context,
        }))
    }

    pub async fn set_harness_context(
        &self,
        thread_id: &str,
        input: HarnessContextInput,
    ) -> Result<Value, String> {
        let Some(live_arc) = self.load_thread(thread_id) else {
            return Err("cowork/session/harnessContext/set requires threadId".to_owned());
        };
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut ctx_val = serde_json::to_value(&input).map_err(|e| e.to_string())?;
        if let Value::Object(map) = &mut ctx_val {
            map.insert("updatedAt".to_owned(), Value::String(now.clone()));
        }
        let event = {
            let mut live = live_arc.lock();
            live.harness_context = Some(ctx_val.clone());
            live.updated_at = now;
            json!({
                "type": "harness_context",
                "sessionId": live.id,
                "context": ctx_val,
            })
        };
        self.persist_live_session(&live_arc, "harness_context")
            .await
            .map_err(|e| e.to_string())?;
        Ok(event)
    }

    /// `cowork/session/defaults/apply` targets only an idle, unlocked thread of `cwd`
    /// (TS `applySessionDefaults` rejected a running agent with `Agent is busy`).
    fn check_session_defaults_target(
        &self,
        cwd: &Path,
        thread_id: &str,
        live_arc: &Arc<Mutex<LiveSession>>,
    ) -> Result<(), String> {
        {
            let live = live_arc.lock();
            if !same_workspace_path(&cwd.to_string_lossy(), &live.cwd) {
                return Err("Target session is outside the active workspace".to_owned());
            }
            if live.busy || self.active_turns.read().contains_key(thread_id) {
                return Err("Agent is busy".to_owned());
            }
        }
        if let Some(active_task) = self
            .session_db
            .get_active_task_for_source_session(thread_id)
            .map_err(|e| e.to_string())?
        {
            return Err(format!("Chat is locked by active task {}", active_task.id));
        }
        Ok(())
    }

    pub async fn apply_session_defaults(
        &self,
        cwd: &Path,
        thread_id: Option<&str>,
        provider: Option<&str>,
        model: Option<&str>,
        enable_mcp: Option<bool>,
        config_patch: Option<Map<String, Value>>,
    ) -> Result<Value, String> {
        if provider.is_some() != model.is_some() {
            return Err("provider and model must be provided together".to_owned());
        }
        let parsed_provider = match provider {
            Some(p) => {
                Some(ProviderName::parse(p).ok_or_else(|| format!("Unknown provider: {p}"))?)
            }
            None => None,
        };
        // Resolve and validate the target thread before any write: an unknown, foreign,
        // running or task-locked thread must not change the workspace defaults either.
        let mut target = match thread_id {
            Some(tid) => {
                let Some(live_arc) = self.load_thread(tid) else {
                    return Err("Unknown thread".to_owned());
                };
                self.check_session_defaults_target(cwd, tid, &live_arc)?;
                Some((tid, live_arc))
            }
            None => None,
        };

        let mut proj_patch = ProjectConfigPatch::default();
        if let Some(p) = parsed_provider {
            proj_patch.provider = Some(p);
        }
        if let Some(m) = model {
            proj_patch.model = Some(m.to_owned());
        }
        if let Some(mcp) = enable_mcp {
            proj_patch.enable_mcp = Some(mcp);
        }
        let config_patch = config_patch
            .map(sanitize_session_defaults_config_patch)
            .transpose()?;
        if let Some(cp) = &config_patch {
            apply_session_config_to_project_patch(cp, &mut proj_patch)?;
        }
        let prev_cfg = self.load_workspace_config(cwd).map_err(|e| e.to_string())?;
        if let (Some(next_provider), Some(next_model)) = (parsed_provider, model) {
            // `prepareModelSelection`'s `persistSelection`: the child routing is re-normalized for
            // the new selection (from the thread's effective routing when one is targeted), and a
            // routing change in the same patch is then normalized against the new model
            // (`prepareConfigUpdate` ran on `preparedModel.nextConfig`).
            let mut routed = prev_cfg.clone();
            if let Some((_, live_arc)) = &target {
                let live = live_arc.lock();
                routed.provider = live.provider;
                routed.model = live.model.clone();
                crate::extension_mcp_agent_routes::apply_session_child_routing_overrides(
                    &mut routed,
                    &live.config_overrides,
                );
            }
            apply_model_selection_child_routing(&mut routed, next_provider, next_model);
            if let Some(cp) = &config_patch {
                crate::extension_mcp_agent_routes::apply_session_child_routing_overrides(
                    &mut routed,
                    cp,
                );
            }
            set_child_routing_patch(&mut proj_patch, routed);
        }

        // Hold an RAII busy reservation on the targeted thread BEFORE mutating
        // `.cowork/config.json` on disk so a concurrent `turn/start` cannot race the write and
        // leave `.cowork/config.json` mutated after returning `Err("Agent is busy")` (`SRV-18`).
        let busy_guard = if let Some((tid, live_arc)) = &mut target {
            loop {
                {
                    let mut live = live_arc.lock();
                    if live.busy || self.active_turns.read().contains_key(*tid) {
                        return Err("Agent is busy".to_owned());
                    }
                    live.busy = true;
                    live.idle_since = None;
                }
                let guard = SessionBusyClaimGuard {
                    live: Arc::clone(live_arc),
                    turn_settled_notify: Arc::clone(&self.turn_settled_notify),
                };
                // Re-check after releasing `live_arc.lock()` (preserving `sessions -> live` lock
                // order) so idle eviction racing config loads cannot leave us claiming a detached
                // `LiveSession` instead of the active map entry.
                if self
                    .get_live_thread(tid)
                    .is_some_and(|current| Arc::ptr_eq(&current, live_arc))
                {
                    break Some(guard);
                }
                drop(guard);
                let Some(reloaded) = self.load_thread(tid) else {
                    return Err("Unknown thread".to_owned());
                };
                self.check_session_defaults_target(cwd, tid, &reloaded)?;
                *live_arc = reloaded;
            }
        } else {
            None
        };

        let paths = get_ai_coworker_paths(Some(&self.homedir), &self.env);
        let project_cowork_dir = cwd.join(".cowork");
        persist_project_config_patch(
            &project_cowork_dir,
            &proj_patch,
            None,
            Some(&paths.config_dir),
        )
        .await
        .map_err(|e| e.to_string())?;

        let refreshed_cfg = self.load_workspace_config(cwd).map_err(|e| e.to_string())?;
        if let Some((tid, live_arc)) = target {
            let (event, notifications) = {
                let mut live = live_arc.lock();
                let config_before = config_patch.as_ref().map(|_| {
                    self.build_session_config_event(
                        &live.id,
                        &prev_cfg,
                        Some(&live.config_overrides),
                    )
                });
                let prev_provider = live.provider;
                let prev_model = live.model.clone();
                let prev_enable_mcp = live.enable_mcp;
                if let Some(p) = parsed_provider {
                    live.provider = p;
                }
                if let Some(m) = model {
                    live.model = m.to_owned();
                }
                let model_changed = live.provider != prev_provider || live.model != prev_model;
                if model_changed {
                    // Same switch as `cowork/session/model/set` (`applyPreparedModelSelection`):
                    // drop continuation and reasoning state the new model cannot use.
                    live.provider_state = None;
                    self.reconcile_live_reasoning_state(&mut live);
                }
                if let Some(mcp) = enable_mcp {
                    live.enable_mcp = mcp;
                }
                if let Some(cp) = config_patch {
                    merge_session_config_overrides(&mut live.config_overrides, cp);
                }
                // TS applied the model and MCP changes through their managers, which emitted
                // `config_updated` / `session_settings` to the thread's subscribers; the
                // response itself carries only the final `session_config`.
                let mut notifications = Vec::new();
                if model_changed {
                    notifications.push((
                        "cowork/session/configUpdated",
                        json!({
                            "type": "config_updated",
                            "sessionId": live.id,
                            "config": {
                                "provider": live.provider,
                                "model": live.model,
                                "workingDirectory": live.cwd,
                            }
                        }),
                    ));
                }
                if live.enable_mcp != prev_enable_mcp {
                    let mut effective = refreshed_cfg.clone();
                    crate::jsonrpc_turn::apply_session_config_overrides(
                        &mut effective,
                        &live.config_overrides,
                    );
                    notifications.push((
                        "cowork/session/settings",
                        json!({
                            "type": "session_settings",
                            "sessionId": live.id,
                            "enableMcp": live.enable_mcp,
                            "enableMemory": effective.enable_memory,
                            "memoryRequireApproval": effective.memory_require_approval,
                        }),
                    ));
                }
                let event = self.build_session_config_event(
                    &live.id,
                    &refreshed_cfg,
                    Some(&live.config_overrides),
                );
                // A config patch that changed the effective session config was applied through
                // `applyPreparedConfigUpdate`, which emitted `session_config`.
                if config_before.is_some_and(|before| before["config"] != event["config"]) {
                    notifications.push(("cowork/session/config", event.clone()));
                }
                (event, notifications)
            };
            drop(busy_guard);
            self.persist_live_session(&live_arc, "session_config")
                .await
                .map_err(|e| e.to_string())?;
            self.refresh_agent_control_config(tid);
            for (method, params) in notifications {
                self.broadcast_to_thread(
                    tid,
                    None,
                    &JsonRpcLiteOutbound::Notification(JsonRpcLiteNotification {
                        method: method.to_owned(),
                        params: Some(params),
                    }),
                );
            }
            return Ok(event);
        }

        let state_id = self.get_or_create_workspace_state_id(cwd);
        Ok(self.build_session_config_event(&state_id, &refreshed_cfg, None))
    }

    pub fn upload_workspace_file(
        &self,
        cwd: &Path,
        filename: &str,
        content_base64: &str,
    ) -> Result<Value, String> {
        if content_base64.len() > MAX_ATTACHMENT_UPLOAD_BASE64_SIZE {
            return Err("File too large (max 100MB)".to_owned());
        }
        let bytes = decode_base64_permissive(content_base64)?;
        let (clean_name, dst) = write_workspace_upload(cwd, filename, &bytes)?;
        let state_id = self.get_or_create_workspace_state_id(cwd);
        Ok(json!({
            "type": "file_uploaded",
            "sessionId": state_id,
            "filename": clean_name,
            "path": dst.to_string_lossy(),
        }))
    }

    pub async fn delete_session(
        &self,
        cwd: &Path,
        target_session_id: &str,
    ) -> Result<Value, String> {
        self.delete_session_with_condition(cwd, target_session_id, None)
            .await
    }

    pub(crate) async fn delete_session_with_condition(
        &self,
        cwd: &Path,
        target_session_id: &str,
        if_archived_at: Option<&str>,
    ) -> Result<Value, String> {
        if self.task_coordinator.is_task_thread(target_session_id) {
            return Err("Task threads must be managed through the task lifecycle".to_owned());
        }
        if let Ok(Some(active_task)) = self
            .session_db
            .get_active_task_for_source_session(target_session_id)
        {
            return Err(format!("Chat is locked by active task {}", active_task.id));
        }
        // Workspace-scoped (SessionRegistry.ts `deleteSessionImpl`): a target whose live or
        // persisted working directory is another workspace is rejected before any side effect.
        let target_cwd = if let Some(live) = self.get_live_thread(target_session_id) {
            Some(live.lock().cwd.clone())
        } else {
            self.session_db
                .get_session_working_directory(target_session_id)
                .map_err(|e| e.to_string())?
        };
        if let Some(target_cwd) = target_cwd
            && !target_cwd.trim().is_empty()
            && !same_workspace_path(&cwd.to_string_lossy(), &target_cwd)
        {
            return Err("Target session is outside the active workspace".to_owned());
        }
        // On a conditional delete, atomically check the archive token and delete the tree
        // before touching any live turns. Keep the IDs: their parent links are now gone.
        let mut tree = vec![target_session_id.to_owned()];
        if let Some(expected) = if_archived_at {
            let removed = self
                .session_db
                .delete_session_tree(target_session_id, Some(expected))
                .await
                .map_err(|e| e.to_string())?;
            tree.extend(removed.into_iter().filter(|id| id != target_session_id));
        }
        self.deleted_sessions.write().extend(tree.iter().cloned());
        // Signal the children now; they are awaited below once the root turn has settled.
        let ctrl = self.agent_controls.read().get(target_session_id).cloned();
        if let Some(ctrl) = ctrl {
            ctrl.interrupt_running_children();
        }
        // Cancel the active root turn and wait (bounded) for it to settle so its tools stop and
        // its journal writer drains before the rows are removed (SessionRegistry.ts ordering).
        self.interrupt_session_for_quiesce(target_session_id, "Chat deleted");
        let root_ids = [target_session_id.to_owned()];
        self.wait_for_turns_to_settle(&root_ids, Instant::now() + DELETE_SESSION_SETTLE_TIMEOUT)
            .await;
        // Only after the root settled (so an in-flight spawn cannot escape the lookup), tombstone,
        // cancel and await every descendant so their final persists land before the tree's rows
        // are removed. `SessionDb` also drops late writes for deleted ids if a wait times out.
        let tree_ids = self
            .quiesce_session_tree_for_delete(target_session_id, tree)
            .await;
        for id in &tree_ids {
            self.journal.wait_for_idle(id).await;
            self.mcp_tool_cache.close_session(id).await;
            let removed_session = self.sessions.write().remove(id);
            drop(removed_session);
            let removed_gate = self.thread_emit_gates.write().remove(id);
            drop(removed_gate);
            let removed_persist = self.session_persist_locks.write().remove(id);
            drop(removed_persist);
            let im = self.interaction_managers.write().remove(id);
            if let Some(im) = im {
                im.cancel_all_pending("Chat deleted");
            }
            let removed_retired = self.retired_interaction_managers.write().remove(id);
            drop(removed_retired);
            if !self.active_turns.read().contains_key(id) {
                let removed_ledger = self.idempotency_ledgers.write().remove(id);
                drop(removed_ledger);
            }
        }
        self.creation_keys
            .write()
            .retain(|_, bound_id| !tree_ids.contains(bound_id));
        // Normally this is the first durable delete. For retention, sweep any final writes
        // against the captured IDs after the turns and journal have drained.
        if if_archived_at.is_some() {
            self.session_db
                .sweep_deleted_session_rows(&tree_ids)
                .await
                .map_err(|e| e.to_string())?;
        } else if let Err(e) = self.session_db.delete_session(target_session_id).await {
            for id in &tree_ids {
                self.deleted_sessions.write().remove(id);
            }
            return Err(e.to_string());
        }
        let cowork_home =
            cowork_config::get_ai_coworker_paths(Some(&self.homedir), &self.env).root_dir;
        cowork_tools::delete_session_html_renders(&cowork_home, &tree_ids);
        let state_id = self.get_or_create_workspace_state_id(cwd);
        Ok(json!({
            "type": "session_deleted",
            "sessionId": state_id,
            "targetSessionId": target_session_id,
        }))
    }

    /// Waits (until `deadline`) for every id in `session_ids` to have no active turn.
    async fn wait_for_turns_to_settle(&self, session_ids: &[String], deadline: Instant) {
        loop {
            let notified = self.turn_settled_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            // In the handoff the runner is installed before its setup flag is removed.
            // Look at setup first so we cannot miss a turn that activates between the reads.
            let Some(busy) = session_ids.iter().find(|id| {
                self.turn_setup_interrupts.read().contains_key(id.as_str())
                    || self.active_turns.read().contains_key(id.as_str())
            }) else {
                return;
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                tracing::warn!(
                    session_id = busy.as_str(),
                    "active turn did not settle in time; continuing without it"
                );
                return;
            }
            let _ = tokio::time::timeout(remaining.min(Duration::from_millis(50)), notified).await;
        }
    }

    /// Stops admitting turns, interrupts every running turn and child agent, and waits (bounded)
    /// until they have stored their transcripts and journal entries. A turn's messages are only
    /// saved when it ends, so closing the database under one would lose its work. Later calls
    /// return at once.
    pub(crate) async fn settle_turns_for_shutdown(&self) {
        const REASON: &str = "Server shutting down";
        let already_settled = {
            // Excludes a turn being published right now: it is either listed below or refused.
            let _admissions = self.deleted_sessions.write();
            self.shutting_down
                .swap(true, std::sync::atomic::Ordering::SeqCst)
        };
        if already_settled {
            return;
        }
        let deadline = Instant::now() + SHUTDOWN_TURN_SETTLE_TIMEOUT;
        let controls: Vec<_> = self.agent_controls.read().values().cloned().collect();
        for ctrl in &controls {
            ctrl.interrupt_running_children();
        }
        let mut turn_ids: HashSet<String> =
            self.turn_setup_interrupts.read().keys().cloned().collect();
        turn_ids.extend(self.active_turns.read().keys().cloned());
        let turn_ids: Vec<String> = turn_ids.into_iter().collect();
        for id in &turn_ids {
            self.interrupt_session_for_quiesce(id, REASON);
        }
        // A child agent's approval waits on its parent's manager, which may have no active turn.
        let managers: Vec<_> = self.interaction_managers.read().values().cloned().collect();
        for im in managers {
            im.cancel_all_pending(REASON);
        }
        self.wait_for_turns_to_settle(&turn_ids, deadline).await;
        for ctrl in controls {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Err(error) = ctrl.quiesce_children(remaining).await {
                tracing::warn!("{error} Shutting down anyway.");
            }
        }
        // A settled turn's `turn/completed` may still be on its way to the journal.
        for id in &turn_ids {
            let gate = self.thread_emit_gates.read().get(id).cloned();
            if let Some(gate) = gate {
                gate.wait_until_persisted(deadline).await;
            }
        }
    }

    /// Tombstones `root` and all its live and persisted descendants, cancels their child agents
    /// and turns, and waits (bounded) until each child's loop has stored its final state.
    /// Returns the whole tree, `root` first.
    async fn quiesce_session_tree_for_delete(
        &self,
        root: &str,
        mut tree: Vec<String>,
    ) -> Vec<String> {
        let deadline = Instant::now() + DELETE_SESSION_SETTLE_TIMEOUT;
        let mut seen: HashSet<String> = tree.iter().cloned().collect();
        let mut next = 0;
        while next < tree.len() {
            let session_id = tree[next].clone();
            next += 1;
            self.deleted_sessions.write().insert(session_id.clone());
            if session_id != root {
                self.interrupt_session_for_quiesce(&session_id, "Chat deleted");
            }
            let mut children = Vec::new();
            let ctrl = self.agent_controls.write().remove(&session_id);
            if let Some(ctrl) = ctrl {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if let Err(e) = ctrl.quiesce_children(remaining).await {
                    tracing::warn!(session_id = session_id.as_str(), "{e}; deleting anyway");
                }
                children.extend(ctrl.list(true).into_iter().map(|a| a.agent_id));
            }
            children.extend(
                self.session_db
                    .list_session_tree_ids(&session_id)
                    .unwrap_or_default(),
            );
            for child in children {
                if seen.insert(child.clone()) {
                    tree.push(child);
                }
            }
        }
        self.wait_for_turns_to_settle(&tree[1..], deadline).await;
        tree
    }

    pub(crate) fn get_or_create_workspace_state_id(&self, cwd: &Path) -> String {
        let key = cwd.to_string_lossy().into_owned();
        if let Some(existing) = self.workspace_state_ids.read().get(&key) {
            return existing.clone();
        }
        // Atomic get-or-insert so concurrent first callers all observe the same id.
        self.workspace_state_ids
            .write()
            .entry(key)
            .or_insert_with(|| format!("jsonrpc-control:{}", Uuid::new_v4()))
            .clone()
    }

    pub fn read_workspace_state(
        &self,
        connection_id: &str,
        cwd: &Path,
    ) -> Result<Vec<Value>, String> {
        let key = cwd.to_string_lossy().into_owned();
        {
            for (sub_key, subscribers) in self.workspace_subscribers.write().iter_mut() {
                if sub_key != &key {
                    subscribers.remove(connection_id);
                }
            }
        }
        self.add_workspace_subscriber(connection_id, &key);

        let cfg = self.load_workspace_config(cwd).map_err(|e| e.to_string())?;
        let session_id = self.get_or_create_workspace_state_id(cwd);

        let mut public_cfg = json!({
            "provider": cfg.provider,
            "model": cfg.model,
            "workingDirectory": cfg.working_directory,
        });
        if let Some(out) = &cfg.output_directory {
            public_cfg["outputDirectory"] = json!(out);
        }
        if let Some(up) = &cfg.uploads_directory {
            public_cfg["uploadsDirectory"] = json!(up);
        }

        Ok(vec![
            json!({
                "type": "config_updated",
                "sessionId": session_id,
                "config": public_cfg,
            }),
            json!({
                "type": "session_settings",
                "sessionId": session_id,
                "enableMcp": cfg.enable_mcp,
                "enableMemory": cfg.enable_memory,
                "memoryRequireApproval": cfg.memory_require_approval,
            }),
            self.build_session_config_event(&session_id, &cfg, None),
        ])
    }

    pub fn list_commands(&self, cwd: &Path) -> Vec<CommandInfo> {
        let hint_re = Regex::new(r"\$([1-9][0-9]*|ARGUMENTS)").unwrap();
        let extract_hints = |template: &str| -> Vec<String> {
            let mut nums = Vec::new();
            let mut has_args = false;
            for cap in hint_re.captures_iter(template) {
                let tok = &cap[1];
                if tok == "ARGUMENTS" {
                    has_args = true;
                } else if let Ok(n) = tok.parse::<u32>()
                    && !nums.contains(&n)
                {
                    nums.push(n);
                }
            }
            nums.sort_unstable();
            let mut out: Vec<String> = nums.into_iter().map(|n| format!("${n}")).collect();
            if has_args {
                out.push("$ARGUMENTS".to_owned());
            }
            out
        };

        let mut by_name: HashMap<String, CommandInfo> = HashMap::new();
        by_name.insert(
            "init".to_owned(),
            CommandInfo {
                name: "init".to_owned(),
                description: Some("create/update AGENTS.md".to_owned()),
                source: "command".to_owned(),
                hints: Vec::new(),
            },
        );
        by_name.insert(
            "review".to_owned(),
            CommandInfo {
                name: "review".to_owned(),
                description: Some(
                    "review changes [commit|branch|pr], defaults to uncommitted".to_owned(),
                ),
                source: "command".to_owned(),
                hints: vec!["$ARGUMENTS".to_owned()],
            },
        );

        if let Ok(cfg) = self.load_workspace_config(cwd) {
            if let Some(cmds) = &cfg.command {
                for (name, tmpl) in cmds {
                    by_name.insert(
                        name.clone(),
                        CommandInfo {
                            name: name.clone(),
                            description: tmpl.description.clone(),
                            source: "command".to_owned(),
                            hints: extract_hints(&tmpl.template),
                        },
                    );
                }
            }
            for (name, skill) in cowork_tools::discover_skills_for_config(&cfg) {
                if !skill.enabled {
                    continue;
                }
                by_name.entry(name.clone()).or_insert(CommandInfo {
                    name,
                    description: Some(skill.description),
                    source: "skill".to_owned(),
                    hints: Vec::new(),
                });
            }
        }

        let mut list: Vec<CommandInfo> = by_name.into_values().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    /// `command/execute`: resolve the slash command (built-in, configured template or enabled
    /// skill), expand its template with the arguments, and run it as a normal `turn/start` whose
    /// projected user message is the literal `/name args` text (SkillManager.ts parity).
    pub async fn execute_command_turn(
        self: &Arc<Self>,
        connection_id: &str,
        thread_id: &str,
        name: &str,
        arguments: Option<&str>,
        client_message_id: Option<&str>,
    ) -> Result<Value, JsonRpcLiteError> {
        let invalid = |m: String| JsonRpcLiteError::new(error_codes::INVALID_PARAMS, m);
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid("Command name is required".to_owned()));
        }
        let Some(live_arc) = self.subscribe(connection_id, thread_id) else {
            return Err(invalid(format!("Unknown thread: {thread_id}")));
        };
        let cwd = PathBuf::from(live_arc.lock().cwd.clone());
        let cfg = self
            .load_workspace_config(&cwd)
            .map_err(|e| invalid(format!("Failed to load workspace config: {e}")))?;
        let (resolved_name, template) = resolve_command_template(&cfg, name).map_err(invalid)?;

        let args_trimmed = arguments.unwrap_or("").trim();
        let expanded = expand_command_template(&template, args_trimmed);
        if expanded.trim().is_empty() {
            return Err(invalid(format!(
                "Command \"{name}\" expanded to empty prompt"
            )));
        }
        let slash_text = if args_trimmed.is_empty() {
            format!("/{resolved_name}")
        } else {
            format!("/{resolved_name} {args_trimmed}")
        };

        self.handle_turn_start_with_display(
            connection_id,
            true,
            &TurnStartParams {
                thread_id: thread_id.to_owned(),
                client_message_id: client_message_id.map(str::to_owned),
                input: TurnInput::Text(expanded),
                references: None,
                retry: None,
                tools: None,
            },
            Some(slash_text),
        )
        .await
    }

    pub async fn build_provider_catalog_payload(&self, cwd: &Path) -> Value {
        self.read_provider_catalog(cwd, false).await
    }

    pub async fn run_creation_preflight(
        &self,
        params: &CreationPreflightParams,
    ) -> Result<CreationPreflightResult, String> {
        if params.kind != "chat" && params.kind != "task" {
            return Err(format!(
                "Unsupported creation preflight kind: {}",
                params.kind
            ));
        }

        let mut checks = Vec::new();
        let workspace = match self
            .resolve_workspace_path(params.cwd.as_deref(), "cowork/creation/preflight")
        {
            Ok(ws) => {
                if params.kind == "task"
                    && cowork_config::is_path_inside_one_off_chats_root(&ws, &self.homedir)
                {
                    checks.push(CreationReadinessCheck {
                        id: "project_access".to_owned(),
                        status: "blocked".to_owned(),
                        message: "Tasks run inside a project workspace. Choose a project instead of a quick chat.".to_owned(),
                        repair_action: None,
                    });
                    return Ok(CreationPreflightResult {
                        ready: false,
                        checks,
                    });
                }
                checks.push(CreationReadinessCheck {
                    id: "project_access".to_owned(),
                    status: "ok".to_owned(),
                    message: format!("Workspace is accessible: {}", ws.to_string_lossy()),
                    repair_action: None,
                });
                ws
            }
            Err(msg) => {
                checks.push(CreationReadinessCheck {
                    id: "project_access".to_owned(),
                    status: "blocked".to_owned(),
                    message: msg,
                    repair_action: None,
                });
                return Ok(CreationPreflightResult {
                    ready: false,
                    checks,
                });
            }
        };

        let cfg = self
            .load_workspace_config(&workspace)
            .map_err(|e| e.to_string())?;
        let provider_str = params
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.provider.as_str());
        let model_str = params
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cfg.model);

        let catalog = self.build_provider_catalog_payload(&workspace).await;
        let provider_entry = catalog["all"]
            .as_array()
            .and_then(|arr| arr.iter().find(|e| e["id"].as_str() == Some(provider_str)));

        let provider_label = provider_entry
            .and_then(|e| e["name"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(provider_str);

        if let Some(entry) = provider_entry
            && entry["state"].as_str() != Some("unreachable")
        {
            checks.push(CreationReadinessCheck {
                id: "provider_connected".to_owned(),
                status: "ok".to_owned(),
                message: format!("{provider_label} is available."),
                repair_action: None,
            });
        } else {
            let detail = provider_entry
                .and_then(|e| e["message"].as_str())
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{provider_label} is unavailable."));
            checks.push(CreationReadinessCheck {
                id: "provider_connected".to_owned(),
                status: "blocked".to_owned(),
                message: detail,
                repair_action: Some(CreationRepairAction::OpenProviderSettings {
                    provider: provider_str.to_owned(),
                }),
            });
        }

        let is_connected = provider_str == "lmstudio"
            || catalog["connected"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(provider_str)));

        if is_connected {
            checks.push(CreationReadinessCheck {
                id: "credentials".to_owned(),
                status: "ok".to_owned(),
                message: format!("Credentials for {provider_label} are ready."),
                repair_action: None,
            });
        } else {
            checks.push(CreationReadinessCheck {
                id: "credentials".to_owned(),
                status: "blocked".to_owned(),
                message: format!(
                    "Connect {provider_label} before starting this {}.",
                    params.kind
                ),
                repair_action: Some(CreationRepairAction::ConnectProvider {
                    provider: provider_str.to_owned(),
                }),
            });
        }

        let model_found = provider_entry
            .and_then(|e| e["models"].as_array())
            .and_then(|models| {
                models.iter().find(|m| {
                    (m["id"].as_str() == Some(model_str) || m["model"].as_str() == Some(model_str))
                        && m.get("enabled").and_then(Value::as_bool) != Some(false)
                })
            });

        if let Some(m) = model_found {
            let disp = m["displayName"].as_str().unwrap_or(model_str);
            checks.push(CreationReadinessCheck {
                id: "model_available".to_owned(),
                status: "ok".to_owned(),
                message: format!("{disp} is available."),
                repair_action: None,
            });
        } else {
            checks.push(CreationReadinessCheck {
                id: "model_available".to_owned(),
                status: "blocked".to_owned(),
                message: format!("Model {model_str} is not available for {provider_label}."),
                repair_action: Some(CreationRepairAction::OpenProviderSettings {
                    provider: provider_str.to_owned(),
                }),
            });
        }

        let startup = self.startup_snapshot();
        let (status, message) = if let Some(error) = startup.error {
            (
                "blocked",
                format!("Cowork runtime failed to start: {error}"),
            )
        } else if startup.ready {
            ("ok", "Runtime is ready.".to_owned())
        } else {
            (
                "pending",
                "Cowork is finishing setup in the background.".to_owned(),
            )
        };
        checks.push(CreationReadinessCheck {
            id: "runtime_ready".to_owned(),
            status: status.to_owned(),
            message,
            repair_action: None,
        });

        let ready = checks.iter().all(|c| c.status != "blocked");
        Ok(CreationPreflightResult { ready, checks })
    }

    /// Returns a concise summary of the active bundled runtime's binaries and Python packages
    /// for inclusion in the system prompt, or `None` when no verified runtime is active.
    pub fn current_runtime_summary(&self) -> Option<String> {
        self.runtime_summary.read().clone()
    }

    /// The environment handed to tools: the host env plus the managed runtime's PATH/env
    /// overlay. The runtime tree is re-verified first (`prepareTurnToolEnv` parity), through
    /// the attestation fast path keyed on its tree-state digest, so an untouched runtime costs
    /// a stat walk rather than a re-hash. A runtime that no longer verifies is refused: its
    /// overlay is dropped for good and its entries are stripped from the returned env.
    pub fn effective_tool_env(&self) -> HashMap<String, String> {
        let mut merged = self.env.clone();
        let overlay = self.runtime_env_overlay.read().clone();
        if let Some(runtime_dir) = overlay.get("COWORK_RUNTIME_DIR").cloned() {
            let trusted_keys = self.runtime_trusted_keys.read().clone();
            if let Err(err) =
                cowork_env::verify_installed_runtime(Path::new(&runtime_dir), &trusted_keys, false)
            {
                tracing::warn!(
                    runtime_dir = runtime_dir.as_str(),
                    error = %cowork_env::redact_secrets(&err.to_string()),
                    "managed runtime failed its integrity re-check; removing it from the tool environment"
                );
                {
                    // Sticky, so later calls neither re-hash a tampered tree nor wire it in; a
                    // concurrent re-bootstrap that installed a different runtime is kept.
                    let mut current = self.runtime_env_overlay.write();
                    if current.get("COWORK_RUNTIME_DIR") == Some(&runtime_dir) {
                        current.clear();
                        *self.runtime_summary.write() = None;
                        *self.runtime_refused_dir.write() = Some(PathBuf::from(&runtime_dir));
                    }
                }
                strip_runtime_tool_env(&mut merged, Path::new(&runtime_dir));
                return merged;
            }
        } else if let Some(refused) = self.runtime_refused_dir.read().as_deref() {
            strip_runtime_tool_env(&mut merged, refused);
            return merged;
        }
        merged.extend(overlay);
        merged
    }

    pub fn startup_snapshot(&self) -> RuntimeDiagnosticsStartup {
        self.startup_state.lock().clone()
    }

    pub async fn wait_for_startup_ready(&self) {
        loop {
            {
                let st = self.startup_state.lock();
                if st.ready || st.error.is_some() {
                    return;
                }
            }
            let notified = self.startup_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let st = self.startup_state.lock();
                if st.ready || st.error.is_some() {
                    return;
                }
            }
            notified.await;
        }
    }

    /// [`Self::wait_for_startup_ready`] capped at `timeout`; returns whether startup settled.
    pub async fn wait_for_startup_ready_bounded(&self, timeout: std::time::Duration) -> bool {
        tokio::time::timeout(timeout, self.wait_for_startup_ready())
            .await
            .is_ok()
    }

    /// Spawns asynchronous runtime pack verification/bootstrap without blocking `start_server`.
    pub fn start_background_runtime_bootstrap(
        self: &Arc<Self>,
        trusted_keys_override: Option<cowork_env::TrustedKeyRing>,
        on_runtime_progress: Option<cowork_env::RuntimeProgressCallback>,
    ) {
        let already_settled = {
            let st = self.startup_state.lock();
            st.ready || st.error.is_some()
        };
        if already_settled {
            self.startup_notify.notify_waiters();
            return;
        }

        let this = Arc::clone(self);
        let progress_target = Arc::clone(self);
        let trusted_keys = match trusted_keys_override {
            Some(ring) => {
                *self.runtime_trusted_keys.write() = ring.clone();
                ring
            }
            None => cowork_env::TrustedKeyRing::with_official_defaults(),
        };

        let handle = tokio::spawn(async move {
            let on_progress: cowork_env::RuntimeProgressCallback = Arc::new(move |evt| {
                progress_target.startup_state.lock().progress = Some(RuntimeDiagnosticsProgress {
                    phase: evt.progress.phase.as_str().to_owned(),
                    version: evt.progress.version.clone(),
                    transferred_bytes: evt.progress.transferred_bytes,
                    total_bytes: evt.progress.total_bytes,
                    percent: evt.progress.percent,
                });
                if let Some(report) = &on_runtime_progress {
                    report(evt);
                }
            });

            let outcome =
                cowork_env::ensure_leased_cowork_runtime_ready(cowork_env::EnsureRuntimeOptions {
                    homedir: this.homedir.clone(),
                    env: this.env.clone(),
                    trusted_keys,
                    on_progress: Some(on_progress),
                })
                .await;

            match outcome {
                Ok((prepared, lease)) => {
                    *this.runtime_lease.lock() = lease;
                    let cowork_home = this.homedir.join(".cowork");
                    let mut canonical_env =
                        cowork_env::build_canonical_shell_env(cowork_env::ShellEnvOptions {
                            base_env: &this.env,
                            runtime: Some(&prepared),
                            uv_env: None,
                            extra_env: None,
                            platform: cowork_sandbox::host_platform(),
                            sandboxed: false,
                            cowork_home: Some(&cowork_home),
                        });
                    if !canonical_env.contains_key("FONTCONFIG_FILE")
                        && !canonical_env.contains_key("FONTCONFIG_PATH")
                        && let Some(fc_file) = ensure_runtime_fontconfig_file(
                            &prepared.root_dir,
                            &cowork_home,
                            &this.homedir,
                        )
                    {
                        canonical_env.insert(
                            "FONTCONFIG_FILE".to_owned(),
                            fc_file.to_string_lossy().into_owned(),
                        );
                    }
                    let summary = summarize_prepared_runtime(&prepared);
                    *this.runtime_env_overlay.write() = canonical_env;
                    *this.runtime_summary.write() = summary;
                    let mut st = this.startup_state.lock();
                    st.ready = true;
                    st.error = None;
                }
                Err(cowork_env::EnvError::RuntimeDisabled)
                | Err(cowork_env::EnvError::NetworkDisabled(_)) => {
                    let mut st = this.startup_state.lock();
                    st.ready = true;
                    st.error = None;
                }
                Err(err) => {
                    let mut st = this.startup_state.lock();
                    st.ready = false;
                    st.error = Some(cowork_env::redact_secrets(&err.to_string()));
                }
            }
            this.startup_notify.notify_waiters();
        });

        *self.bootstrap_task.lock() = Some(handle);
    }

    pub fn handle_runtime_diagnostics_read(&self) -> RuntimeDiagnosticsReadResult {
        let startup = self.startup_snapshot();
        let q = self.send_queue.stats();
        let j = self.journal.get_aggregate_health();
        let db = self.session_db.write_lock_diagnostics();

        RuntimeDiagnosticsReadResult {
            diagnostics: RuntimeDiagnosticsPayload {
                startup,
                send_queue: RuntimeDiagnosticsSendQueue {
                    queued_sends: q.queued_sends,
                    dropped_deltas: q.dropped_deltas,
                    dropped_important: q.dropped_important,
                    serialization_failures: q.serialization_failures,
                    send_failures: q.send_failures,
                    external_sink_failures: q.external_sink_failures,
                    max_queue_depth: q.max_queue_depth,
                    queue_depth_by_connection: q.queue_depth_by_connection,
                },
                journal: RuntimeDiagnosticsJournal {
                    untrusted_thread_count: j.untrusted_thread_count,
                    failed_write_count: j.failed_write_count,
                    dropped_event_count: j.dropped_event_count,
                    pending_thread_count: j.pending_thread_count,
                },
                db_locks: RuntimeDiagnosticsDbLocks {
                    wait_count: db.wait_count,
                    timeout_count: db.timeout_count,
                    sqlite_lock_error_count: db.sqlite_lock_error_count,
                    stale_recovery_count: db.stale_recovery_count,
                    last_wait_ms: db.last_wait_ms,
                    max_wait_ms: db.max_wait_ms,
                },
            },
        }
    }

    pub fn list_child_agents(
        &self,
        parent_session_id: &str,
        include_closed: bool,
    ) -> Vec<cowork_harness::PersistentAgentSummary> {
        let ctrl = self.agent_controls.read().get(parent_session_id).cloned();
        ctrl.map(|c| c.list(include_closed)).unwrap_or_default()
    }

    pub async fn shutdown(&self) {
        self.settle_turns_for_shutdown().await;
        let mobile_h3 = self.mobile_h3.write().take();
        if let Some(h3) = mobile_h3 {
            h3.stop().await;
        }
        if let Some(task) = self.bootstrap_task.lock().take() {
            task.abort();
        }
        {
            let mut st = self.startup_state.lock();
            if !st.ready {
                st.ready = true;
                st.error = Some("Server stopped before startup completed".to_owned());
            }
        }
        self.startup_notify.notify_waiters();
        if let Some(bus) = self.skill_mutation_bus.lock().take() {
            bus.stop();
        }
        if let Some((_, ticker)) = self.skill_improvement.lock().take()
            && let Some(h) = ticker
        {
            h.abort();
        }
        let controls: Vec<_> = self
            .agent_controls
            .write()
            .drain()
            .map(|(_, v)| v)
            .collect();
        for ctrl in controls {
            ctrl.interrupt_running_children();
        }
        self.mcp_tool_cache.close_all().await;
        *self.runtime_lease.lock() = None;
        let cleared_logins = std::mem::take(&mut *self.pending_codex_logins.write());
        drop(cleared_logins);
        self.codex_pool.close_all().await;
        self.task_subscribers.clear();
        self.connection_access.write().clear();
        let cleared_sinks = std::mem::take(&mut *self.ws_sinks.write());
        drop(cleared_sinks);
        let cleared_sessions = std::mem::take(&mut *self.sessions.write());
        drop(cleared_sessions);
        let active_ims: Vec<Arc<cowork_harness::InteractionManager>> = self
            .interaction_managers
            .write()
            .drain()
            .map(|(_, v)| v)
            .collect();
        for im in active_ims {
            im.cancel_all_pending("Server shutting down");
        }
        let cleared_retired = std::mem::take(&mut *self.retired_interaction_managers.write());
        drop(cleared_retired);
        self.journal.close().await;
        self.session_db.close();
        self.observability
            .record_server_event("info", "server.stopped", None, None);
        self.observability.flush().await;
    }
}

/// Removes a refused managed runtime from a tool env (TS `removeRuntimeEnv`): every
/// `COWORK_RUNTIME_*` variable, `PATH`/`NODE_PATH` entries inside `runtime_dir`, and
/// `NODE_OPTIONS` imports that load files from it.
fn xml_escape_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Returns a `fonts.conf` path for bundled tools such as Poppler's `pdftoppm` so they neither
/// complain about a missing default config nor read an incompatible host Fontconfig cache.
fn ensure_runtime_fontconfig_file(
    runtime_dir: &Path,
    cowork_home: &Path,
    homedir: &Path,
) -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    for bundled in [
        runtime_dir.join("dependencies/etc/fonts/fonts.conf"),
        runtime_dir.join("dependencies/native/fontconfig/etc/fonts/fonts.conf"),
    ] {
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    if cfg!(target_os = "linux") {
        let sys = PathBuf::from("/etc/fonts/fonts.conf");
        if sys.is_file() {
            return Some(sys);
        }
    }
    let fc_dir = cowork_home.join("cache").join("fontconfig");
    std::fs::create_dir_all(&fc_dir).ok()?;
    let conf_path = fc_dir.join("fonts.conf");
    let mut font_dirs: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec![
            PathBuf::from("/System/Library/Fonts"),
            PathBuf::from("/Library/Fonts"),
            homedir.join("Library").join("Fonts"),
        ]
    } else {
        vec![
            PathBuf::from("/usr/share/fonts"),
            PathBuf::from("/usr/local/share/fonts"),
            homedir.join(".local/share/fonts"),
        ]
    };
    font_dirs.retain(|d| d.is_dir());
    let mut xml = String::from(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n<fontconfig>\n",
    );
    for dir in font_dirs {
        xml.push_str("  <dir>");
        xml.push_str(&xml_escape_text(&dir.to_string_lossy()));
        xml.push_str("</dir>\n");
    }
    xml.push_str("  <cachedir>");
    xml.push_str(&xml_escape_text(&fc_dir.to_string_lossy()));
    xml.push_str("</cachedir>\n</fontconfig>\n");
    if std::fs::read_to_string(&conf_path).ok().as_deref() != Some(xml.as_str()) {
        std::fs::write(&conf_path, xml.as_bytes()).ok()?;
    }
    Some(conf_path)
}

fn discover_python_dist_packages(python_exe: &Path) -> Vec<String> {
    let Some(py_root) = python_exe.parent().and_then(Path::parent) else {
        return Vec::new();
    };
    let mut site_dirs = Vec::new();
    let win_site = py_root.join("Lib").join("site-packages");
    if win_site.is_dir() {
        site_dirs.push(win_site);
    }
    if let Ok(lib_entries) = std::fs::read_dir(py_root.join("lib")) {
        for entry in lib_entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("python") {
                let candidate = entry.path().join("site-packages");
                if candidate.is_dir() {
                    site_dirs.push(candidate);
                }
            }
        }
    }
    let mut pkgs = std::collections::BTreeSet::new();
    for dir in site_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let raw = entry.file_name().to_string_lossy().into_owned();
            if let Some(stem) = raw.strip_suffix(".dist-info") {
                let pkg = stem.split('-').next().unwrap_or(stem);
                if !pkg.is_empty() && !pkg.starts_with('_') {
                    pkgs.insert(pkg.replace('_', "-"));
                }
            }
        }
    }
    pkgs.into_iter().collect()
}

fn summarize_prepared_runtime(prepared: &cowork_env::PreparedRuntime) -> Option<String> {
    let mut bins = std::collections::BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(&prepared.paths.bin) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.is_empty() && !name.starts_with('.') {
                bins.insert(name);
            }
        }
    }
    let has_node = prepared.paths.node.is_file();
    if has_node {
        bins.insert("node".to_owned());
    }
    let has_npx = prepared
        .paths
        .node
        .parent()
        .is_some_and(|d| d.join("npx").is_file() || d.join("npx.cmd").is_file())
        || prepared.paths.bin.join("npx").is_file();
    let has_pnpm = bins.contains("pnpm") || bins.contains("pnpm.cmd");
    if prepared.paths.python.is_file() {
        bins.insert("python3".to_owned());
    }
    if prepared.paths.git.as_ref().is_some_and(|p| p.is_file()) {
        bins.insert("git".to_owned());
    }
    if prepared.paths.uv.as_ref().is_some_and(|p| p.is_file()) {
        bins.insert("uv".to_owned());
    }
    let py_pkgs = discover_python_dist_packages(&prepared.paths.python);
    if bins.is_empty() && py_pkgs.is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    if !bins.is_empty() {
        let list: Vec<&str> = bins.iter().map(String::as_str).collect();
        lines.push(format!(
            "Preinstalled CLI tools on PATH: {}.",
            list.join(", ")
        ));
    }
    if has_node && !has_npx {
        if has_pnpm {
            lines.push(
                "Bundled `node` ships with `pnpm` rather than `npx`/`npm`; prefer `node` or `pnpm dlx` to avoid picking up a mismatched system `npx`.".to_owned(),
            );
        } else {
            lines.push(
                "Bundled `node` does not include `npx`/`npm`; `npx` on PATH may resolve to a different system Node version.".to_owned(),
            );
        }
    }
    if !py_pkgs.is_empty() {
        const MAX_LISTED: usize = 40;
        let shown: Vec<&str> = py_pkgs
            .iter()
            .take(MAX_LISTED)
            .map(String::as_str)
            .collect();
        let suffix = if py_pkgs.len() > MAX_LISTED {
            format!(" (+{} more)", py_pkgs.len() - MAX_LISTED)
        } else {
            String::new()
        };
        lines.push(format!(
            "Preinstalled Python packages: {}{suffix}.",
            shown.join(", ")
        ));
    }
    Some(lines.join("\n"))
}

fn strip_runtime_tool_env(env: &mut HashMap<String, String>, runtime_dir: &Path) {
    let platform = cowork_sandbox::host_platform();
    let runtime_dir_str = runtime_dir.to_string_lossy().into_owned();
    env.retain(|key, _| !key.to_ascii_uppercase().starts_with("COWORK_RUNTIME_"));
    for (key, value) in env.iter_mut() {
        match key.to_ascii_uppercase().as_str() {
            "PATH" | "NODE_PATH" => {
                let kept: Vec<String> = cowork_env::split_path_value(value, platform)
                    .into_iter()
                    .filter(|entry| !Path::new(entry).starts_with(runtime_dir))
                    .collect();
                *value = cowork_env::join_path_value(&kept, platform);
            }
            "NODE_OPTIONS" => {
                *value = value
                    .split_whitespace()
                    .filter(|opt| {
                        !(opt.starts_with("--import=") && opt.contains(runtime_dir_str.as_str()))
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            _ => {}
        }
    }
    env.retain(|key, value| !(key.eq_ignore_ascii_case("NODE_OPTIONS") && value.is_empty()));
}

/// Reduce a client-supplied upload filename to one safe path component.
///
/// Both `/` and `\` are treated as separators on every platform (clients may send Windows
/// paths), the last component is kept, and `.`/`..`/empty names are rejected. NUL, control
/// characters and `:` (NTFS alternate-data-stream syntax) are replaced with `_`.
pub fn sanitize_workspace_upload_filename(filename: &str) -> Result<String, String> {
    let last = filename
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if last.is_empty() || last == "." || last == ".." {
        return Err("Invalid upload filename".to_owned());
    }
    Ok(last
        .chars()
        .map(|c| if c.is_control() || c == ':' { '_' } else { c })
        .collect())
}

/// Write an uploaded file to `<workspace>/uploads/<uuid>-<filename>` without following symlinks.
///
/// `uploads` must be a real directory directly inside the canonical workspace (it is created
/// with mode 0700 when missing); a symlink or reparse point there is refused rather than
/// followed. The file is created exclusively (`O_CREAT|O_EXCL|O_NOFOLLOW` on Unix, relative to
/// the already-opened `uploads` directory so the checks cannot be raced by swapping path
/// components). Returns the sanitized filename and the written path.
pub fn write_workspace_upload(
    workspace: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<(String, PathBuf), String> {
    use std::io::Write;

    let clean_name = sanitize_workspace_upload_filename(filename)?;
    let canonical_ws = std::fs::canonicalize(workspace)
        .map_err(|e| format!("Invalid upload workspace '{}': {e}", workspace.display()))?;
    let uploads_dir = canonical_ws.join("uploads");
    let file_name = format!("{}-{clean_name}", Uuid::new_v4());
    let dst = uploads_dir.join(&file_name);
    if dst.parent() != Some(uploads_dir.as_path()) || uploads_dir.parent() != Some(&canonical_ws) {
        return Err("Invalid upload filename".to_owned());
    }

    let mut file = create_upload_file_nofollow(&canonical_ws, &file_name)?;
    // Defense in depth: the directory we wrote into must canonicalize to `<workspace>/uploads`.
    let canonical_uploads = std::fs::canonicalize(&uploads_dir)
        .map_err(|e| format!("Failed to resolve uploads directory: {e}"))?;
    let write_result = if canonical_uploads != uploads_dir {
        Err("Refusing to write upload: uploads directory escapes the workspace".to_owned())
    } else {
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("Failed to write upload: {e}"))
    };
    if let Err(e) = write_result {
        drop(file);
        if canonical_uploads == uploads_dir {
            let _ = std::fs::remove_file(&dst);
        }
        return Err(e);
    }
    Ok((clean_name, dst))
}

/// No-follow, exclusive creation of `<workspace>/uploads/<file_name>` (shared with inline turn
/// attachments); a symlinked or non-directory `uploads` is refused rather than followed.
fn create_upload_file_nofollow(workspace: &Path, file_name: &str) -> Result<std::fs::File, String> {
    cowork_harness::attachments::create_new_file_no_follow(workspace, &["uploads"], file_name)
        .map_err(|e| format!("Failed to write upload: {e}"))
}

const BUILTIN_COMMAND_FALLBACK_TEMPLATES: [(&str, &str); 2] = [
    (
        "init",
        "Create or update an AGENTS.md file for this repository.\n\n$ARGUMENTS",
    ),
    (
        "review",
        "Review the current changes.\n\nTarget: $ARGUMENTS",
    ),
];

/// Resolve a slash command to `(canonical name, template)` with `command/list` precedence:
/// configured templates override the built-ins, and enabled skills fill the remaining names
/// (rendered with the same untrusted-project framing the skill tool uses).
pub fn resolve_command_template(cfg: &AgentConfig, name: &str) -> Result<(String, String), String> {
    let wanted = name.trim();
    let matches = |candidate: &str| candidate == wanted || candidate.eq_ignore_ascii_case(wanted);

    if let Some(cmds) = &cfg.command {
        let mut keys: Vec<&String> = cmds.keys().collect();
        keys.sort();
        // Exact key first, then case-insensitive (TS normalized names to lowercase).
        let hit = keys
            .iter()
            .find(|k| k.as_str() == wanted)
            .or_else(|| keys.iter().find(|k| matches(k)));
        if let Some(key) = hit {
            let template = cmds[*key].template.trim();
            if !template.is_empty() {
                return Ok(((*key).clone(), template.to_owned()));
            }
        }
    }

    for (builtin, fallback) in BUILTIN_COMMAND_FALLBACK_TEMPLATES {
        if matches(builtin) {
            let path = cfg
                .built_in_dir
                .join("prompts")
                .join("commands")
                .join(format!("{builtin}.txt"));
            let template = std::fs::read_to_string(&path)
                .ok()
                .map(|raw| raw.trim().to_owned())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| fallback.to_owned());
            return Ok((builtin.to_owned(), template));
        }
    }

    let skills = cowork_tools::discover_skills_for_config(cfg);
    let skill = skills
        .get(wanted)
        .or_else(|| skills.values().find(|s| matches(&s.name)))
        .filter(|s| s.enabled);
    if let Some(skill) = skill {
        let body = cowork_tools::render_skill_body_for_model(skill)
            .map_err(|e| format!("Failed to read skill command '{}': {e}", skill.name))?;
        return Ok((skill.name.clone(), body));
    }
    Err(format!("Unknown command: {wanted}"))
}

/// Expand `$ARGUMENTS` and `$1..$N` in a command template (commands.ts parity): the highest
/// numbered placeholder takes the remaining tokens, missing tokens expand to nothing, and the
/// arguments are appended when the template has no placeholders. Replacement text is literal.
pub fn expand_command_template(template: &str, arguments: &str) -> String {
    static TOKEN_RE: OnceLock<Regex> = OnceLock::new();
    static PLACEHOLDER_RE: OnceLock<Regex> = OnceLock::new();
    let token_re = TOKEN_RE.get_or_init(|| {
        Regex::new(r#"(?i)\[Image\s+\d+\]|"[^"]*"|'[^']*'|[^\s"']+"#).expect("valid token regex")
    });
    let placeholder_re = PLACEHOLDER_RE
        .get_or_init(|| Regex::new(r"\$ARGUMENTS|\$(\d+)").expect("valid placeholder regex"));

    let trimmed = arguments.trim();
    let tokens: Vec<String> = token_re
        .find_iter(trimmed)
        .map(|m| {
            let t = m.as_str();
            let t = t.strip_prefix(['"', '\'']).unwrap_or(t);
            t.strip_suffix(['"', '\'']).unwrap_or(t).to_owned()
        })
        .collect();
    let mut max_placeholder = 0usize;
    let mut has_numbered = false;
    for caps in placeholder_re.captures_iter(template) {
        if let Some(n) = caps.get(1) {
            has_numbered = true;
            if let Ok(v) = n.as_str().parse::<usize>() {
                max_placeholder = max_placeholder.max(v);
            }
        }
    }
    let uses_arguments = template.contains("$ARGUMENTS");

    let mut output = placeholder_re
        .replace_all(template, |caps: &regex::Captures<'_>| {
            let Some(n) = caps.get(1) else {
                return trimmed.to_owned();
            };
            let Ok(index) = n.as_str().parse::<usize>() else {
                return String::new();
            };
            if index < 1 || index > tokens.len() {
                return String::new();
            }
            if index == max_placeholder {
                return tokens[index - 1..].join(" ");
            }
            tokens[index - 1].clone()
        })
        .into_owned();
    if !has_numbered && !uses_arguments && !trimmed.is_empty() {
        output = format!("{output}\n\n{trimmed}");
    }
    output.trim().to_owned()
}

/// Upper bound on how long `cowork/session/delete` waits for a cancelled turn to settle.
const DELETE_SESSION_SETTLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Upper bound on how long shutdown waits for interrupted turns to save themselves. The desktop
/// kills its server 4 s after closing stdin and the server gives up on itself after 9 s, so this
/// leaves time to close the journal and database.
const SHUTDOWN_TURN_SETTLE_TIMEOUT: Duration = Duration::from_millis(2_500);

// `src/shared/openaiCompatibleOptions.ts` value sets for the editable provider options.
const EDITABLE_REASONING_EFFORT_VALUES: [&str; 8] = [
    "none", "minimal", "light", "low", "medium", "high", "xhigh", "max",
];
const EDITABLE_REASONING_SUMMARY_VALUES: [&str; 3] = ["auto", "concise", "detailed"];
const EDITABLE_TEXT_VERBOSITY_VALUES: [&str; 3] = ["low", "medium", "high"];
const EDITABLE_CODEX_WEB_SEARCH_BACKEND_VALUES: [&str; 4] =
    ["native", "exa", "parallel", "perplexity"];
const EDITABLE_LOCAL_WEB_SEARCH_PROVIDER_VALUES: [&str; 3] = ["exa", "parallel", "perplexity"];
const EDITABLE_CODEX_WEB_SEARCH_MODE_VALUES: [&str; 3] = ["disabled", "cached", "live"];
const EDITABLE_CODEX_WEB_SEARCH_CONTEXT_SIZE_VALUES: [&str; 3] = ["low", "medium", "high"];
/// `GOOGLE_THINKING_LEVEL_VALUES` (`src/shared/googleThinking.ts`): every level some Gemini model
/// advertises. The request builder narrows a stored level to what the session's model accepts.
const EDITABLE_GOOGLE_THINKING_LEVEL_VALUES: [&str; 5] =
    ["minimal", "low", "medium", "high", "xhigh"];

/// Copies `obj[key]` into `dst` when it is exactly one of `allowed` (TS `is*` enum guards).
fn pick_enum_into(
    dst: &mut Map<String, Value>,
    obj: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
) {
    if let Some(s) = obj.get(key).and_then(Value::as_str)
        && allowed.contains(&s)
    {
        dst.insert(key.to_owned(), Value::String(s.to_owned()));
    }
}

/// TS `pickTrimmedString`.
fn pick_trimmed_string(value: Option<&Value>) -> Option<String> {
    let trimmed = value?.as_str()?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// TS `pickPositiveInteger`: a finite number or numeric string, floored, kept when positive.
fn pick_positive_integer(value: Option<&Value>) -> Option<u64> {
    let n = match value? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok()?
        }
        _ => return None,
    };
    if !n.is_finite() {
        return None;
    }
    let floored = n.floor();
    (floored >= 1.0).then_some(floored as u64)
}

/// TS `pickOpenAiCompatibleProviderOptionsSection`, without the empty-section check.
fn pick_openai_compatible_fields(obj: &Map<String, Value>) -> Map<String, Value> {
    let mut dst = Map::new();
    pick_enum_into(
        &mut dst,
        obj,
        "reasoningEffort",
        &EDITABLE_REASONING_EFFORT_VALUES,
    );
    pick_enum_into(
        &mut dst,
        obj,
        "reasoningSummary",
        &EDITABLE_REASONING_SUMMARY_VALUES,
    );
    pick_enum_into(
        &mut dst,
        obj,
        "textVerbosity",
        &EDITABLE_TEXT_VERBOSITY_VALUES,
    );
    dst
}

/// TS `pickCodexWebSearchOptions`. An explicit `location` object is kept even when no field
/// survives, because the merge reads `location: {}` as "clear the stored location".
fn pick_codex_web_search(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut dst = Map::new();
    pick_enum_into(
        &mut dst,
        obj,
        "contextSize",
        &EDITABLE_CODEX_WEB_SEARCH_CONTEXT_SIZE_VALUES,
    );
    if let Some(domains) = obj.get("allowedDomains").and_then(Value::as_array) {
        let kept: Vec<Value> = domains
            .iter()
            .filter_map(|d| pick_trimmed_string(Some(d)))
            .map(Value::String)
            .collect();
        dst.insert("allowedDomains".to_owned(), Value::Array(kept));
    }
    if let Some(loc) = obj.get("location").and_then(Value::as_object) {
        let mut loc_dst = Map::new();
        for key in ["country", "region", "city", "timezone"] {
            if let Some(s) = pick_trimmed_string(loc.get(key)) {
                loc_dst.insert(key.to_owned(), Value::String(s));
            }
        }
        dst.insert("location".to_owned(), Value::Object(loc_dst));
    }
    (!dst.is_empty()).then_some(dst)
}

/// TS `pickCodexCliProviderOptionsSection`.
fn pick_codex_cli_section(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut dst = pick_openai_compatible_fields(obj);
    pick_enum_into(
        &mut dst,
        obj,
        "webSearchBackend",
        &EDITABLE_CODEX_WEB_SEARCH_BACKEND_VALUES,
    );
    pick_enum_into(
        &mut dst,
        obj,
        "webSearchFallbackBackend",
        &EDITABLE_LOCAL_WEB_SEARCH_PROVIDER_VALUES,
    );
    pick_enum_into(
        &mut dst,
        obj,
        "webSearchMode",
        &EDITABLE_CODEX_WEB_SEARCH_MODE_VALUES,
    );
    if let Some(ws) = obj
        .get("webSearch")
        .and_then(Value::as_object)
        .and_then(pick_codex_web_search)
    {
        dst.insert("webSearch".to_owned(), Value::Object(ws));
    }
    (!dst.is_empty()).then_some(dst)
}

/// TS `pickGoogleThinkingConfig`: a valid `thinkingLevel`, or `{}` for an explicit empty
/// object or `"dynamic"` (which the merge reads as "clear the stored level").
fn pick_google_thinking_config(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    if obj
        .get("thinkingLevel")
        .and_then(Value::as_str)
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("dynamic"))
    {
        return Some(Map::new());
    }
    let mut dst = Map::new();
    pick_enum_into(
        &mut dst,
        obj,
        "thinkingLevel",
        &EDITABLE_GOOGLE_THINKING_LEVEL_VALUES,
    );
    if !dst.is_empty() || obj.is_empty() {
        Some(dst)
    } else {
        None
    }
}

/// TS `pickStringArray` (trimmed, non-empty entries), kept only when at least one survives.
fn pick_non_empty_string_array(value: Option<&Value>) -> Option<Value> {
    let kept: Vec<Value> = value?
        .as_array()?
        .iter()
        .filter_map(|v| pick_trimmed_string(Some(v)))
        .map(Value::String)
        .collect();
    (!kept.is_empty()).then_some(Value::Array(kept))
}

fn pick_finite_number(value: Option<&Value>) -> Option<Value> {
    let n = value?.as_f64().filter(|n| n.is_finite())?;
    serde_json::Number::from_f64(n).map(Value::Number)
}

/// TS `pickGoogleNativeFileSearch`: a store-name list, or the documented object fields.
fn pick_google_native_file_search(value: &Value) -> Option<Value> {
    if value.is_array() {
        return pick_non_empty_string_array(Some(value));
    }
    let obj = value.as_object()?;
    let mut dst = Map::new();
    if let Some(b) = cowork_config::web_search_options::pick_boolean(obj.get("enabled")) {
        dst.insert("enabled".to_owned(), Value::Bool(b));
    }
    for key in ["storeNames", "fileSearchStoreNames"] {
        if let Some(names) = pick_non_empty_string_array(obj.get(key)) {
            dst.insert(key.to_owned(), names);
        }
    }
    if let Some(n) = pick_positive_integer(obj.get("topK")) {
        dst.insert("topK".to_owned(), Value::from(n));
    }
    if let Some(filter) = pick_trimmed_string(obj.get("metadataFilter")) {
        dst.insert("metadataFilter".to_owned(), Value::String(filter));
    }
    (!dst.is_empty()).then_some(Value::Object(dst))
}

/// TS `pickGoogleNativeMaps`: a boolean, or the documented object fields.
fn pick_google_native_maps(value: &Value) -> Option<Value> {
    if let Some(b) = cowork_config::web_search_options::pick_boolean(Some(value)) {
        return Some(Value::Bool(b));
    }
    let obj = value.as_object()?;
    let mut dst = Map::new();
    for key in ["enabled", "enableWidget"] {
        if let Some(b) = cowork_config::web_search_options::pick_boolean(obj.get(key)) {
            dst.insert(key.to_owned(), Value::Bool(b));
        }
    }
    for key in ["latitude", "longitude"] {
        if let Some(n) = pick_finite_number(obj.get(key)) {
            dst.insert(key.to_owned(), n);
        }
    }
    (!dst.is_empty()).then_some(Value::Object(dst))
}

/// TS `pickGoogleProviderOptionsSection`. A `null` `responseFormat` is dropped (TS kept any
/// defined value) so the Google request never carries `response_format: null`.
///
/// SECURITY BOUNDARY: `nativeMcpServer`/`nativeMcpServers` are not editable here. They carry a
/// remote endpoint, request headers and a credential, which a session override never persists
/// (see [`store_client_provider_options`]); they are honored only from trusted config tiers.
fn pick_google_section(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut dst = Map::new();
    for key in ["nativeWebSearch", "nativeImageSearch", "nativeUrlContext"] {
        if let Some(b) = cowork_config::web_search_options::pick_boolean(obj.get(key)) {
            dst.insert(key.to_owned(), Value::Bool(b));
        }
    }
    if let Some(types) = obj.get("nativeWebSearchTypes").and_then(Value::as_array) {
        let kept: Vec<Value> = types
            .iter()
            .filter(|t| matches!(t.as_str(), Some("web_search" | "image_search")))
            .cloned()
            .collect();
        if !kept.is_empty() {
            dst.insert("nativeWebSearchTypes".to_owned(), Value::Array(kept));
        }
    }
    if let Some(fs) = obj
        .get("nativeFileSearch")
        .and_then(pick_google_native_file_search)
    {
        dst.insert("nativeFileSearch".to_owned(), fs);
    }
    if let Some(maps) = obj
        .get("nativeGoogleMaps")
        .and_then(pick_google_native_maps)
    {
        dst.insert("nativeGoogleMaps".to_owned(), maps);
    }
    if let Some(tc) = obj
        .get("thinkingConfig")
        .and_then(Value::as_object)
        .and_then(pick_google_thinking_config)
    {
        dst.insert("thinkingConfig".to_owned(), Value::Object(tc));
    }
    if let Some(rf) = obj.get("responseFormat")
        && !rf.is_null()
    {
        dst.insert("responseFormat".to_owned(), rf.clone());
    }
    if let Some(mime) = pick_trimmed_string(obj.get("responseMimeType")) {
        dst.insert("responseMimeType".to_owned(), Value::String(mime));
    }
    (!dst.is_empty()).then_some(dst)
}

/// TS `pickLmStudioProviderOptionsSection`. `baseUrl` is editable for LM Studio alone (a local
/// server); every cloud provider endpoint stays non-editable.
fn pick_lmstudio_section(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut dst = Map::new();
    if let Some(url) = pick_trimmed_string(obj.get("baseUrl")) {
        dst.insert("baseUrl".to_owned(), Value::String(url));
    }
    if let Some(n) = pick_positive_integer(obj.get("contextLength")) {
        dst.insert("contextLength".to_owned(), Value::from(n));
    }
    for key in ["autoLoad", "reloadOnContextMismatch"] {
        if let Some(b) = cowork_config::web_search_options::pick_boolean(obj.get(key)) {
            dst.insert(key.to_owned(), Value::Bool(b));
        }
    }
    pick_enum_into(
        &mut dst,
        obj,
        "reasoningEffort",
        &EDITABLE_REASONING_EFFORT_VALUES,
    );
    (!dst.is_empty()).then_some(dst)
}

fn pick_anthropic_section(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut dst = Map::new();
    pick_enum_into(&mut dst, obj, "effort", &EDITABLE_REASONING_EFFORT_VALUES);
    pick_enum_into(
        &mut dst,
        obj,
        "reasoningEffort",
        &EDITABLE_REASONING_EFFORT_VALUES,
    );
    if let Some(thinking) = obj.get("thinking").and_then(Value::as_object) {
        let mut t_dst = Map::new();
        pick_enum_into(
            &mut t_dst,
            thinking,
            "type",
            &["adaptive", "enabled", "disabled"],
        );
        if let Some(budget) = pick_positive_integer(thinking.get("budgetTokens")) {
            t_dst.insert("budgetTokens".to_owned(), Value::from(budget));
        }
        if !t_dst.is_empty() {
            dst.insert("thinking".to_owned(), Value::Object(t_dst));
        }
    }
    (!dst.is_empty()).then_some(dst)
}

fn pick_reasoning_effort_section(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut dst = Map::new();
    pick_enum_into(
        &mut dst,
        obj,
        "reasoningEffort",
        &EDITABLE_REASONING_EFFORT_VALUES,
    );
    pick_enum_into(&mut dst, obj, "effort", &EDITABLE_REASONING_EFFORT_VALUES);
    (!dst.is_empty()).then_some(dst)
}

/// The editable fields of one provider section (`undefined` in TS when nothing is editable).
/// Callers walk [`EDITABLE_PROVIDER_OPTION_SECTIONS`], the list the config writer persists, so a
/// section accepted here also reaches the workspace config.
fn pick_editable_provider_section(provider: &str, section: &Value) -> Option<Map<String, Value>> {
    let obj = section.as_object()?;
    match provider {
        "openai" => {
            let dst = pick_openai_compatible_fields(obj);
            (!dst.is_empty()).then_some(dst)
        }
        "codex-cli" => pick_codex_cli_section(obj),
        "google" => pick_google_section(obj),
        "anthropic" => pick_anthropic_section(obj),
        "lmstudio" => pick_lmstudio_section(obj),
        "bedrock" | "together" | "fireworks" | "firepass" | "opencode-go" | "opencode-zen"
        | "claude-sdk" | "antigravity-acp" => pick_reasoning_effort_section(obj),
        _ => None,
    }
}

/// Layers a session's stored `providerOptions` override onto the workspace provider options one
/// provider section deep: a section's keys replace the workspace section's keys, and a
/// non-object value replaces the entry. This is the merge the root turn runner applies before
/// a turn (`jsonrpc_turn.rs`), so anything reporting the effective session options must use it.
pub(crate) fn overlay_session_provider_options(
    base: &mut Map<String, Value>,
    over: Map<String, Value>,
) {
    for (k, v) in over {
        match (base.get_mut(&k), v) {
            (Some(Value::Object(existing)), Value::Object(over_section)) => {
                existing.extend(over_section);
            }
            (_, other) => {
                base.insert(k, other);
            }
        }
    }
}

/// `pickEditableOpenAiCompatibleProviderOptions` parity.
fn pick_editable_provider_options(po: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    for provider in EDITABLE_PROVIDER_OPTION_SECTIONS {
        if let Some(section) = po
            .get(provider)
            .and_then(|s| pick_editable_provider_section(provider, s))
        {
            out.insert(provider.to_owned(), Value::Object(section));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// `mergeEditableOpenAiCompatibleProviderOptions` parity for one Codex section: the patch's
/// `webSearch` merges into the stored one, and its `location` merges field by field (an
/// explicit empty `location` clears it).
fn merge_codex_cli_section(
    current: &Map<String, Value>,
    patch: Map<String, Value>,
) -> Map<String, Value> {
    let mut next_web_search = current
        .get("webSearch")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut patch_web_search = patch
        .get("webSearch")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let current_location = next_web_search
        .get("location")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let patch_location = patch_web_search.remove("location");
    let resolved_location = match &patch_location {
        Some(loc) => {
            let loc = loc.as_object().cloned().unwrap_or_default();
            (!loc.is_empty()).then(|| {
                let mut merged = current_location;
                merged.extend(loc);
                merged
            })
        }
        None => (!current_location.is_empty()).then_some(current_location),
    };
    next_web_search.extend(patch_web_search);
    match resolved_location {
        Some(loc) => {
            next_web_search.insert("location".to_owned(), Value::Object(loc));
        }
        None if patch_location.is_some() => {
            next_web_search.remove("location");
        }
        None => {}
    }

    let mut next = current.clone();
    next.extend(patch);
    if !next_web_search.is_empty() {
        next.insert("webSearch".to_owned(), Value::Object(next_web_search));
    }
    next
}

/// `mergeEditableOpenAiCompatibleProviderOptions` parity for one Google section. Whenever the
/// raw patch names `thinkingConfig` (even with no editable field), the stored `thinkingConfig`
/// is kept and only its `thinkingLevel` is set or, when the patch has none, removed.
fn merge_google_section(
    current: &Map<String, Value>,
    patch: Map<String, Value>,
    raw_patch: &Value,
) -> Map<String, Value> {
    let patch_has_thinking_config = raw_patch
        .as_object()
        .is_some_and(|raw| raw.contains_key("thinkingConfig"));
    let patch_level = patch
        .get("thinkingConfig")
        .and_then(|tc| tc.get("thinkingLevel"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|level| !level.is_empty())
        .map(str::to_owned);
    let mut next = current.clone();
    next.extend(patch);
    if patch_has_thinking_config {
        let mut thinking_config = current
            .get("thinkingConfig")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        match patch_level {
            Some(level) => {
                thinking_config.insert("thinkingLevel".to_owned(), Value::String(level));
            }
            None => {
                thinking_config.remove("thinkingLevel");
            }
        }
        next.insert("thinkingConfig".to_owned(), Value::Object(thinking_config));
    }
    next
}

/// Merges a raw client `providerOptions` patch into a stored override
/// (`mergeEditableOpenAiCompatibleProviderOptions` parity): each editable provider section is
/// reduced to its editable fields and merged over the stored section, so sibling settings set
/// by an earlier patch (e.g. `/reasoning` then `/verbosity`) survive. A section with nothing
/// editable, a `null` value or an unknown enum value leaves the stored section untouched. The
/// session tool-exposure toggles are merged as top-level booleans.
fn merge_editable_provider_options(
    base: Option<&Map<String, Value>>,
    patch: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    let mut current = base.cloned().unwrap_or_default();
    for provider in EDITABLE_PROVIDER_OPTION_SECTIONS {
        let Some(raw_section) = patch.get(provider) else {
            continue;
        };
        let Some(cleaned) = pick_editable_provider_section(provider, raw_section) else {
            continue;
        };
        let current_section = current
            .get(provider)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let next = match provider {
            "codex-cli" => merge_codex_cli_section(&current_section, cleaned),
            "google" => merge_google_section(&current_section, cleaned, raw_section),
            _ => {
                let mut next = current_section;
                next.extend(cleaned);
                next
            }
        };
        current.insert(provider.to_owned(), Value::Object(next));
    }
    for key in SESSION_TOOL_EXPOSURE_KEYS {
        if let Some(b) = patch.get(key).and_then(Value::as_bool) {
            current.insert(key.to_owned(), Value::Bool(b));
        }
    }
    if let Some(s) = patch
        .get("toolCallingStrategy")
        .and_then(Value::as_str)
        .and_then(ToolCallingStrategy::parse)
    {
        current.insert(
            "toolCallingStrategy".to_owned(),
            Value::String(s.as_str().to_owned()),
        );
    }
    // SECURITY BOUNDARY: a stored override may predate client-side filtering; never carry an
    // endpoint, header or credential override forward through a merge.
    cowork_config::strip_provider_option_endpoints(&mut current);
    (!current.is_empty()).then_some(current)
}

/// Top-level boolean tool-exposure toggles the Rust turn runner reads from session
/// `providerOptions` (`jsonrpc_turn.rs`). They select tools, never endpoints or credentials.
const SESSION_TOOL_EXPOSURE_KEYS: [&str; 2] = ["deferredToolSearch", "codeMode"];

/// Reduces a client-supplied `providerOptions` map to what a session may store: the editable
/// allowlist (`pickEditableOpenAiCompatibleProviderOptions` parity) plus the boolean
/// tool-exposure toggles and `toolCallingStrategy`.
fn editable_session_provider_options(po: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = pick_editable_provider_options(po).unwrap_or_default();
    for key in SESSION_TOOL_EXPOSURE_KEYS {
        if let Some(b) = po.get(key).and_then(Value::as_bool) {
            out.insert(key.to_owned(), Value::Bool(b));
        }
    }
    if let Some(s) = po
        .get("toolCallingStrategy")
        .and_then(Value::as_str)
        .and_then(ToolCallingStrategy::parse)
    {
        out.insert(
            "toolCallingStrategy".to_owned(),
            Value::String(s.as_str().to_owned()),
        );
    }
    (!out.is_empty()).then_some(out)
}

/// Merges a client-supplied partial `providerOptions` patch into the session override
/// (`SessionMetadataManager` → `mergeEditableOpenAiCompatibleProviderOptions` parity): only the
/// editable allowlist is merged, unknown keys are dropped silently, sibling settings and nested
/// values from earlier patches are kept, and a patch with nothing editable (or a non-object
/// patch such as `null`) leaves the current override untouched.
///
/// SECURITY BOUNDARY: `cowork/session/config/set` is reachable by any local client, so cloud
/// provider `baseUrl`/`headers`/credential overrides must never be persisted; the next turn
/// would send the user's saved API key to the client-chosen URL. Only `lmstudio.baseUrl`
/// (a local server) is editable, as in the TypeScript schema.
fn store_client_provider_options(overrides: &mut Map<String, Value>, value: &Value) {
    let Some(patch) = value.as_object() else {
        return;
    };
    let merged = merge_editable_provider_options(
        overrides.get("providerOptions").and_then(Value::as_object),
        patch,
    );
    match merged {
        Some(po) => {
            overrides.insert("providerOptions".to_owned(), Value::Object(po));
        }
        None => {
            overrides.remove("providerOptions");
        }
    }
    let mut tc_mirror = Map::new();
    if let Some(b) = patch.get("codeMode").and_then(Value::as_bool) {
        tc_mirror.insert("codeMode".to_owned(), Value::Bool(b));
    }
    if let Some(b) = patch.get("deferredToolSearch").and_then(Value::as_bool) {
        tc_mirror.insert("deferredToolSearch".to_owned(), Value::Bool(b));
    }
    if let Some(s) = patch
        .get("toolCallingStrategy")
        .and_then(Value::as_str)
        .and_then(ToolCallingStrategy::parse)
    {
        tc_mirror.insert("strategy".to_owned(), Value::String(s.as_str().to_owned()));
    }
    if !tc_mirror.is_empty() {
        store_client_tool_calling(overrides, &Value::Object(tc_mirror));
    }
}

/// Merges a `toolCalling` patch (`codeMode`, `deferredToolSearch`, `strategy`) into the session
/// override field by field and mirrors the resolved fields into `providerOptions` so SQLite
/// session rows preserve per-session tool-calling overrides across server restarts.
fn store_client_tool_calling(overrides: &mut Map<String, Value>, value: &Value) {
    let Some(obj) = value.as_object() else {
        return;
    };
    let mut merged_tc = overrides
        .get("toolCalling")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut merged_po = overrides
        .get("providerOptions")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut changed = false;

    if let Some(b) = obj.get("codeMode").and_then(Value::as_bool) {
        merged_tc.insert("codeMode".to_owned(), Value::Bool(b));
        merged_po.insert("codeMode".to_owned(), Value::Bool(b));
        changed = true;
    }
    if let Some(b) = obj.get("deferredToolSearch").and_then(Value::as_bool) {
        merged_tc.insert("deferredToolSearch".to_owned(), Value::Bool(b));
        merged_po.insert("deferredToolSearch".to_owned(), Value::Bool(b));
        changed = true;
    }
    if let Some(s) = obj
        .get("strategy")
        .and_then(Value::as_str)
        .and_then(ToolCallingStrategy::parse)
    {
        merged_tc.insert("strategy".to_owned(), Value::String(s.as_str().to_owned()));
        merged_po.insert(
            "toolCallingStrategy".to_owned(),
            Value::String(s.as_str().to_owned()),
        );
        changed = true;
    }

    if changed {
        cowork_config::strip_provider_option_endpoints(&mut merged_po);
        overrides.insert("toolCalling".to_owned(), Value::Object(merged_tc));
        if !merged_po.is_empty() {
            overrides.insert("providerOptions".to_owned(), Value::Object(merged_po));
        }
    }
}

/// Validates and filters the `providerOptions` of a `cowork/session/defaults/apply` config
/// patch. The TypeScript request schema was `.strict()` here, so an endpoint, header or
/// credential override, or a remote server for the provider to call (which carries all three),
/// is rejected outright; other keys are reduced to the editable allowlist.
fn sanitize_session_defaults_config_patch(
    mut cp: Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let Some(raw) = cp.remove("providerOptions") else {
        return Ok(cp);
    };
    let Value::Object(po) = raw else {
        return Err("providerOptions must be an object".to_owned());
    };
    let mut stripped = po.clone();
    cowork_config::strip_provider_option_endpoints(&mut stripped);
    if stripped != po {
        return Err(
            "providerOptions cannot override provider endpoints, headers or credentials".to_owned(),
        );
    }
    if let Some(editable) = editable_session_provider_options(&po) {
        cp.insert("providerOptions".to_owned(), Value::Object(editable));
    }
    Ok(cp)
}

/// Maps a `clear*` sentinel in a session config patch to the config key it clears.
fn cleared_config_key(key: &str) -> Option<&'static str> {
    match key {
        "clearMemoryGenerationModel" => Some("memoryGenerationModel"),
        "clearSkillImprovementModel" => Some("skillImprovementModel"),
        "clearToolOutputOverflowChars" => Some("toolOutputOverflowChars"),
        "clearToolCalling" => Some("toolCalling"),
        "clearProviderOptions" => Some("providerOptions"),
        _ => None,
    }
}

/// Session config keys whose change re-normalizes and persists child model routing.
const CHILD_ROUTING_CONFIG_KEYS: [&str; 4] = [
    "preferredChildModel",
    "childModelRoutingMode",
    "preferredChildModelRef",
    "allowedChildModelRefs",
];

/// Session config keys on which TS `prepareConfigUpdate` re-rendered the session's system
/// prompt; for a child agent the saved prompt's user-profile section is re-rendered.
const SYSTEM_PROMPT_REFRESH_CONFIG_KEYS: [&str; 8] = [
    "userName",
    "userProfile",
    "enableMemory",
    "advancedMemory",
    "providerOptions",
    "toolCalling",
    "deferredToolSearch",
    "codeMode",
];

/// Applies a session config patch to a thread's live overrides: `clear*` sentinels remove the
/// key they clear, `providerOptions` merges through the editable allowlist, and a
/// `preferredChildModel` sent without `preferredChildModelRef` supersedes a stored ref (as
/// `prepareConfigUpdate` resolved it).
fn merge_session_config_overrides(overrides: &mut Map<String, Value>, patch: Map<String, Value>) {
    if patch.contains_key("preferredChildModel") && !patch.contains_key("preferredChildModelRef") {
        overrides.remove("preferredChildModelRef");
    }
    for (k, v) in patch {
        if let Some(cleared) = cleared_config_key(&k) {
            if v.as_bool() == Some(true) {
                if cleared == "providerOptions" {
                    if let Some(Value::Object(po)) = overrides.get_mut("providerOptions") {
                        po.retain(|key, _| {
                            matches!(
                                key.as_str(),
                                "deferredToolSearch" | "codeMode" | "toolCallingStrategy"
                            )
                        });
                        if po.is_empty() {
                            overrides.remove("providerOptions");
                        }
                    }
                } else {
                    overrides.remove(cleared);
                    if cleared == "toolCalling" {
                        overrides.remove("deferredToolSearch");
                        overrides.remove("codeMode");
                        if let Some(Value::Object(po)) = overrides.get_mut("providerOptions") {
                            po.remove("deferredToolSearch");
                            po.remove("codeMode");
                            po.remove("toolCallingStrategy");
                            if po.is_empty() {
                                overrides.remove("providerOptions");
                            }
                        }
                    }
                }
            }
            continue;
        }
        if k == "providerOptions" {
            store_client_provider_options(overrides, &v);
            continue;
        }
        if k == "toolCalling" {
            store_client_tool_calling(overrides, &v);
            continue;
        }
        if (k == "deferredToolSearch" || k == "codeMode")
            && let Some(b) = v.as_bool()
        {
            let mut single = Map::new();
            single.insert(k, Value::Bool(b));
            store_client_tool_calling(overrides, &Value::Object(single));
            continue;
        }
        if k == "userProfile" {
            store_client_user_profile(overrides, &v);
            continue;
        }
        overrides.insert(k, v);
    }
}

/// The fields of a `userProfile`, as the TS `userProfileSchema` and `effectiveUserProfile`
/// named them.
const USER_PROFILE_FIELDS: [&str; 3] = ["instructions", "work", "details"];

/// Reduces a client `userProfile` patch to the fields it sets (TS `{ ...effective, ...patch }`
/// spread): a string replaces the field, including `""`, which clears it; `null` also clears
/// it, since the TS session config and event read a `null` field as `""`; an omitted field (or a
/// non-string value) leaves the current value alone. `None` when the patch is not an object.
fn user_profile_patch_fields(value: &Value) -> Option<Map<String, Value>> {
    let obj = value.as_object()?;
    Some(
        USER_PROFILE_FIELDS
            .iter()
            .filter_map(|field| match obj.get(*field)? {
                Value::String(s) => Some(((*field).to_owned(), Value::String(s.clone()))),
                Value::Null => Some(((*field).to_owned(), Value::String(String::new()))),
                _ => None,
            })
            .collect(),
    )
}

/// Merges a client `userProfile` patch into the session override field by field
/// (`SessionMetadataManager.buildNextConfig` parity), so successive partial patches accumulate
/// instead of each replacing the stored profile.
fn store_client_user_profile(overrides: &mut Map<String, Value>, value: &Value) {
    let Some(fields) = user_profile_patch_fields(value) else {
        return;
    };
    let mut merged = overrides
        .get("userProfile")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    merged.extend(fields);
    if !merged.is_empty() {
        overrides.insert("userProfile".to_owned(), Value::Object(merged));
    }
}

fn trimmed_model(cp: &Map<String, Value>, key: &str) -> Option<Option<String>> {
    cp.get(key).and_then(Value::as_str).map(|v| {
        let t = v.trim();
        (!t.is_empty()).then(|| t.to_owned())
    })
}

fn string_list(cp: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    cp.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

/// Forwards every persistable field of a `cowork/session/defaults/apply` config patch
/// (`SessionMetadataManager.buildPersistPatch` parity), including the `clear*` sentinels.
/// Switches `cfg` to `provider`/`model` and re-normalizes its child routing for the new
/// selection (`ProviderAuthManager.prepareModelSelection`): a stale preferred child target must
/// not survive a provider switch, and a child model that followed the main model keeps
/// following it.
fn apply_model_selection_child_routing(cfg: &mut AgentConfig, provider: ProviderName, model: &str) {
    let preferred_ref =
        if cfg.child_model_routing_mode == ChildModelRoutingMode::CrossProviderAllowlist {
            cfg.preferred_child_model_ref.clone()
        } else if cfg.provider != provider || cfg.preferred_child_model == cfg.model {
            format!("{}:{model}", provider.as_str())
        } else if !cfg.preferred_child_model_ref.trim().is_empty() {
            cfg.preferred_child_model_ref.clone()
        } else {
            cfg.preferred_child_model.clone()
        };
    let routing = normalize_child_routing_config(
        provider,
        model,
        cfg.child_model_routing_mode,
        Some(&preferred_ref),
        Some(&cfg.allowed_child_model_refs),
    );
    cfg.provider = provider;
    cfg.model = model.to_owned();
    cfg.child_model_routing_mode = routing.child_model_routing_mode;
    cfg.preferred_child_model = routing.preferred_child_model;
    cfg.preferred_child_model_ref = routing.preferred_child_model_ref;
    cfg.allowed_child_model_refs = routing.allowed_child_model_refs;
}

/// Writes `routed`'s child routing into `patch` (`persistSelection`'s routing fields).
fn set_child_routing_patch(patch: &mut ProjectConfigPatch, routed: AgentConfig) {
    patch.child_model_routing_mode = Some(routed.child_model_routing_mode);
    patch.preferred_child_model = Some(routed.preferred_child_model);
    patch.preferred_child_model_ref = Some(routed.preferred_child_model_ref);
    patch.allowed_child_model_refs = Some(routed.allowed_child_model_refs);
}

fn apply_session_config_to_project_patch(
    cp: &Map<String, Value>,
    patch: &mut ProjectConfigPatch,
) -> Result<(), String> {
    let flag = |key: &str| cp.get(key).and_then(Value::as_bool) == Some(true);
    for (value_key, clear_key) in [
        ("memoryGenerationModel", "clearMemoryGenerationModel"),
        ("skillImprovementModel", "clearSkillImprovementModel"),
        ("toolOutputOverflowChars", "clearToolOutputOverflowChars"),
        ("toolCalling", "clearToolCalling"),
        ("providerOptions", "clearProviderOptions"),
    ] {
        if cp.contains_key(value_key) && flag(clear_key) {
            return Err(format!("{value_key} cannot be combined with {clear_key}"));
        }
    }

    let bool_field = |key: &str| cp.get(key).and_then(Value::as_bool);
    if let Some(v) = bool_field("enableMemory") {
        patch.enable_memory = Some(v);
    }
    if let Some(v) = bool_field("memoryRequireApproval") {
        patch.memory_require_approval = Some(v);
    }
    if let Some(v) = bool_field("backupsEnabled") {
        patch.backups_enabled = Some(v);
    }
    if let Some(v) = bool_field("observabilityEnabled") {
        patch.observability_enabled = Some(v);
    }
    if let Some(v) = bool_field("advancedMemory") {
        patch.advanced_memory = Some(v);
    }
    if let Some(v) = bool_field("skillImprovementEnabled") {
        patch.skill_improvement_enabled = Some(v);
    }
    if let Some(v) = trimmed_model(cp, "memoryGenerationModel") {
        patch.memory_generation_model = v;
    }
    if flag("clearMemoryGenerationModel") {
        patch.clear_memory_generation_model = true;
    }
    if let Some(v) = trimmed_model(cp, "skillImprovementModel") {
        patch.skill_improvement_model = v;
    }
    if flag("clearSkillImprovementModel") {
        patch.clear_skill_improvement_model = true;
    }
    if let Some(v) = cp.get("skillImprovementScope")
        && let Ok(sc) = serde_json::from_value(v.clone())
    {
        patch.skill_improvement_scope = Some(sc);
    }
    if let Some(v) = string_list(cp, "skillImprovementExcludedSkills") {
        patch.skill_improvement_excluded_skills = Some(v);
    }
    if let Some(v) = cp.get("preferredChildModel").and_then(Value::as_str) {
        patch.preferred_child_model = Some(v.to_owned());
    }
    if let Some(v) = cp.get("childModelRoutingMode")
        && let Ok(mode) = serde_json::from_value(v.clone())
    {
        patch.child_model_routing_mode = Some(mode);
    }
    if let Some(v) = cp.get("preferredChildModelRef").and_then(Value::as_str) {
        patch.preferred_child_model_ref = Some(v.to_owned());
    }
    if let Some(v) = string_list(cp, "allowedChildModelRefs") {
        patch.allowed_child_model_refs = Some(v);
    }
    if let Some(n) = cp
        .get("workflowMaxConcurrentAgents")
        .and_then(Value::as_u64)
    {
        patch.workflow_max_concurrent_agents = Some(cowork_tools::resolve_workflow_concurrency(
            usize::try_from(n).ok(),
        ));
    }
    match cp.get("toolOutputOverflowChars") {
        Some(Value::Null) => patch.tool_output_overflow_chars = Some(None),
        Some(v) => {
            if let Some(n) = v.as_u64() {
                patch.tool_output_overflow_chars = Some(Some(n));
            }
        }
        None => {}
    }
    if flag("clearToolOutputOverflowChars") {
        patch.clear_tool_output_overflow_chars = true;
    }
    if flag("clearToolCalling") {
        patch.clear_tool_calling = true;
    }
    if flag("clearProviderOptions") {
        patch.clear_provider_options = true;
    }
    let mut tc_patch = ToolCallingPatch::default();
    if let Some(po) = cp.get("providerOptions").and_then(Value::as_object) {
        if let Some(b) = po.get("codeMode").and_then(Value::as_bool) {
            tc_patch.code_mode = Some(b);
        }
        if let Some(b) = po.get("deferredToolSearch").and_then(Value::as_bool) {
            tc_patch.deferred_tool_search = Some(b);
        }
        if let Some(s) = po
            .get("toolCallingStrategy")
            .and_then(Value::as_str)
            .and_then(ToolCallingStrategy::parse)
        {
            tc_patch.strategy = Some(s);
        }
    }
    if let Some(b) = bool_field("codeMode") {
        tc_patch.code_mode = Some(b);
    }
    if let Some(b) = bool_field("deferredToolSearch") {
        tc_patch.deferred_tool_search = Some(b);
    }
    if let Some(raw_tc) = cp.get("toolCalling") {
        let Some(tc_obj) = raw_tc.as_object() else {
            return Err("toolCalling must be an object".to_owned());
        };
        if let Some(v) = tc_obj.get("codeMode") {
            let Some(b) = v.as_bool() else {
                return Err("toolCalling.codeMode must be a boolean".to_owned());
            };
            tc_patch.code_mode = Some(b);
        }
        if let Some(v) = tc_obj.get("deferredToolSearch") {
            let Some(b) = v.as_bool() else {
                return Err("toolCalling.deferredToolSearch must be a boolean".to_owned());
            };
            tc_patch.deferred_tool_search = Some(b);
        }
        if let Some(v) = tc_obj.get("strategy") {
            let Some(s) = v.as_str().and_then(ToolCallingStrategy::parse) else {
                return Err("toolCalling.strategy must be one of: auto, native, harness".to_owned());
            };
            tc_patch.strategy = Some(s);
        }
    }
    if !tc_patch.is_empty() && !patch.clear_tool_calling {
        patch.tool_calling = Some(tc_patch);
    }
    if let Some(v) = cp.get("userName").and_then(Value::as_str) {
        patch.user_name = Some(v.to_owned());
    }
    // Only the fields the patch sets reach the config file, where `persist_config_patch_file`
    // merges them over the stored profile (`ConfigPatchStore.ts` spread parity).
    if let Some(fields) = cp.get("userProfile").and_then(user_profile_patch_fields)
        && let Ok(profile) = serde_json::from_value(Value::Object(fields))
    {
        patch.user_profile = Some(profile);
    }
    if let Some(ff_val) = cp.get("featureFlags")
        && let Ok(ff) = serde_json::from_value(ff_val.clone())
    {
        patch.feature_flags = Some(ff);
    }
    if !patch.clear_provider_options
        && let Some(v) = cp.get("providerOptions").and_then(Value::as_object)
    {
        let mut persisted_po = v.clone();
        persisted_po.remove("codeMode");
        persisted_po.remove("deferredToolSearch");
        persisted_po.remove("toolCallingStrategy");
        if !persisted_po.is_empty() {
            patch.provider_options = Some(persisted_po);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_messages_preserve_assistant_citations_as_url_citation_annotations() {
        let messages = vec![json!({
            "id": "a1",
            "role": "assistant",
            "content": [{
                "type": "text",
                "text": "Found it.",
                "citations": [{
                    "url": "https://docs.rs/tokio",
                    "title": "Tokio Docs",
                    "citedText": "async runtime"
                }]
            }]
        })];
        let seed =
            unjournaled_seed_messages("th-1", &messages, None, false, "2026-01-01T00:00:00Z");
        assert_eq!(seed.len(), 1);
        assert_eq!(seed[0].annotations.len(), 1);
        assert_eq!(seed[0].annotations[0]["type"], "url_citation");
        assert_eq!(seed[0].annotations[0]["url"], "https://docs.rs/tokio");
        assert_eq!(seed[0].annotations[0]["title"], "Tokio Docs");
    }

    #[test]
    fn seed_messages_skip_thinking_and_reasoning_parts() {
        let messages = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "hello" }] }),
            json!({
                "role": "assistant",
                "content": [
                    { "type": "thinking", "text": "secret chain of thought", "redacted": false },
                    { "type": "reasoning", "text": "legacy reasoning" },
                    { "type": "text", "text": "visible answer" }
                ]
            }),
            json!({
                "role": "assistant",
                "content": [{ "type": "thinking", "text": "only thinking" }]
            }),
        ];
        let seed = unjournaled_seed_messages("t", &messages, None, false, "ts");
        let texts: Vec<(&str, &str)> = seed.iter().map(|m| (m.role, m.text.as_str())).collect();
        assert_eq!(
            texts,
            vec![("user", "hello"), ("assistant", "visible answer")],
            "reasoning parts must not become visible seed text"
        );
    }

    #[test]
    fn clear_provider_options_clears_session_and_project_overrides_preserving_tool_calling() {
        let mut overrides = Map::new();
        overrides.insert(
            "providerOptions".to_owned(),
            json!({
                "openai": { "reasoningEffort": "high" },
                "google": { "nativeWebSearch": true },
                "codeMode": true,
                "deferredToolSearch": true
            }),
        );
        let mut clear_patch = Map::new();
        clear_patch.insert("clearProviderOptions".to_owned(), json!(true));
        merge_session_config_overrides(&mut overrides, clear_patch.clone());
        let remaining = overrides
            .get("providerOptions")
            .and_then(Value::as_object)
            .expect("tool-calling toggles remain preserved");
        assert!(!remaining.contains_key("openai"));
        assert!(!remaining.contains_key("google"));
        assert_eq!(remaining.get("codeMode"), Some(&json!(true)));
        assert_eq!(remaining.get("deferredToolSearch"), Some(&json!(true)));

        // When no tool-calling toggles exist, `providerOptions` is removed completely.
        let mut plain_overrides = Map::new();
        plain_overrides.insert(
            "providerOptions".to_owned(),
            json!({ "openai": { "reasoningEffort": "high" } }),
        );
        merge_session_config_overrides(&mut plain_overrides, clear_patch.clone());
        assert!(!plain_overrides.contains_key("providerOptions"));

        // Project patch conversion accepts `clearProviderOptions: true` and rejects combining it
        // with `providerOptions`.
        let mut proj_patch = ProjectConfigPatch::default();
        apply_session_config_to_project_patch(&clear_patch, &mut proj_patch)
            .expect("clearProviderOptions alone is valid");
        assert!(proj_patch.clear_provider_options);
        assert!(proj_patch.provider_options.is_none());

        let mut combined = clear_patch;
        combined.insert(
            "providerOptions".to_owned(),
            json!({ "openai": { "reasoningEffort": "low" } }),
        );
        let err =
            apply_session_config_to_project_patch(&combined, &mut ProjectConfigPatch::default())
                .expect_err("combining providerOptions with clearProviderOptions must fail");
        assert!(err.contains("clearProviderOptions"));
    }

    /// A models.dev refresh installed after the registry was first used must reach turn
    /// validation, not only the model picker.
    #[tokio::test]
    async fn installed_catalog_refresh_updates_turn_validation_metadata() {
        use cowork_config::models_dev::{
            ModelsDevReasoningOption, bundled_models_dev_catalog, install_models_dev_catalog,
            reset_models_dev_catalog,
        };
        use cowork_storage::{SessionDb, SessionDbOptions};

        struct ResetCatalog;
        impl Drop for ResetCatalog {
            fn drop(&mut self) {
                reset_models_dev_catalog();
            }
        }

        const MODEL: &str = "gpt-6.1-sol-healthcare";
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let session_db = Arc::new(
            SessionDb::open(SessionDbOptions {
                root_dir: root.to_path_buf(),
                db_path: Some(root.join("sessions.db")),
                sessions_dir: root.join("sessions"),
                busy_timeout_ms: None,
            })
            .await
            .expect("open session db"),
        );
        let journal = Arc::new(ThreadJournal::new(Arc::clone(&session_db)));
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let runtime = ServerRuntimeState::new(
            root.join("workspace"),
            root.join("home"),
            repo_root,
            HashMap::new(),
            false,
            session_db,
            journal,
            None,
            None,
            None,
            false,
            16,
        );

        // Initialize the registry against the catalog in effect: the model has no `none` effort.
        let before = runtime.model_registry();
        let declared = |registry: &ModelRegistry| {
            registry
                .get(ProviderName::Openai, MODEL)
                .and_then(|m| m.supported_reasoning_efforts.clone())
                .expect("catalog model declares an effort ladder")
        };
        assert!(!declared(&before).iter().any(|e| e == "none"));
        let defaults = runtime.model_provider_option_defaults(ProviderName::Openai, MODEL);
        assert!(!runtime.model_accepts_reasoning_effort(
            ProviderName::Openai,
            MODEL,
            "none",
            &defaults
        ));

        // A refresh adds `none` to the model's ladder.
        let mut refreshed = (*bundled_models_dev_catalog()).clone();
        refreshed.fetched_at = Some("2999-01-01T00:00:00Z".into());
        let model = refreshed
            .providers
            .get_mut("openai")
            .and_then(|p| p.models.get_mut(MODEL))
            .expect("bundled catalog lists the model");
        model.reasoning_options = vec![ModelsDevReasoningOption::Effort {
            values: ["none", "low", "medium", "high", "xhigh", "max"]
                .map(str::to_owned)
                .to_vec(),
        }];
        let _reset = ResetCatalog;
        install_models_dev_catalog(refreshed).expect("refreshed catalog installs");

        let after = runtime.model_registry();
        assert!(declared(&after).iter().any(|e| e == "none"));
        let defaults = runtime.model_provider_option_defaults(ProviderName::Openai, MODEL);
        assert!(runtime.model_accepts_reasoning_effort(
            ProviderName::Openai,
            MODEL,
            "none",
            &defaults
        ));
        // A caller still holding the earlier registry keeps the metadata it started with.
        assert!(!declared(&before).iter().any(|e| e == "none"));
        // Reads between installs reuse one registry.
        assert!(Arc::ptr_eq(&after, &runtime.model_registry()));
    }

    async fn make_test_runtime() -> (tempfile::TempDir, PathBuf, Arc<ServerRuntimeState>) {
        use cowork_storage::{SessionDb, SessionDbOptions};

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(ws.join(".cowork")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let ws = canonicalize_sync(&ws);
        let home = canonicalize_sync(&home);
        let cowork_root = home.join(".cowork");
        let mut env = HashMap::new();
        env.insert("HOME".into(), home.to_string_lossy().into_owned());
        env.insert(
            "COWORK_HOME_OVERRIDE".into(),
            cowork_root.to_string_lossy().into_owned(),
        );
        let session_db = Arc::new(
            SessionDb::open(SessionDbOptions {
                root_dir: cowork_root.clone(),
                db_path: Some(cowork_root.join("sessions.db")),
                sessions_dir: cowork_root.join("sessions"),
                busy_timeout_ms: None,
            })
            .await
            .unwrap(),
        );
        let journal = Arc::new(ThreadJournal::new(Arc::clone(&session_db)));
        let runtime = Arc::new(ServerRuntimeState::new(
            ws.clone(),
            home,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."),
            env,
            false,
            session_db,
            journal,
            None,
            None,
            None,
            false,
            64,
        ));
        (tmp, ws, runtime)
    }

    #[tokio::test]
    async fn evict_delete_and_shutdown_clean_up_interaction_managers() {
        use cowork_harness::{HarnessEventSink, InteractionManager};
        use cowork_tools::{ApprovalDecisionRequest, ApprovalHandler};

        struct NoopSink;
        impl HarnessEventSink for NoopSink {
            fn send_notification(&self, _method: &str, _params: Value) {}
            fn send_server_request(&self, _request_id: &str, _method: &str, _params: Value) {}
        }

        let (_tmp, ws, runtime) = make_test_runtime().await;
        let sink: Arc<dyn HarnessEventSink> = Arc::new(NoopSink);
        let cmd_req = || ApprovalDecisionRequest {
            title: None,
            command: "rm -rf build".to_owned(),
            reason: String::new(),
            detail: None,
            category: None,
            cwd: ws.clone(),
        };

        // Idle eviction removes an interaction manager with no pending prompts.
        let (thread_a, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-1")
            .await
            .unwrap();
        let im_a = Arc::new(InteractionManager::new(&thread_a.id, Arc::clone(&sink)));
        runtime
            .interaction_managers
            .write()
            .insert(thread_a.id.clone(), im_a);
        runtime.unsubscribe("conn-1", &thread_a.id);
        assert_eq!(runtime.evict_idle_sessions(Duration::ZERO), 1);
        assert!(
            !runtime
                .interaction_managers
                .read()
                .contains_key(&thread_a.id)
        );

        // Idle eviction preserves an interaction manager while a prompt is pending; delete
        // cancels and removes it along with retired managers and the idempotency ledger.
        let (thread_b, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-1")
            .await
            .unwrap();
        let im_b = Arc::new(
            InteractionManager::new(&thread_b.id, Arc::clone(&sink)).with_prompt_timeout(None),
        );
        runtime
            .interaction_managers
            .write()
            .insert(thread_b.id.clone(), Arc::clone(&im_b));
        runtime
            .retired_interaction_managers
            .write()
            .entry(thread_b.id.clone())
            .or_default()
            .push_back((Instant::now(), Arc::clone(&im_b)));
        let _ = runtime.ensure_thread_idempotency_ledger(&thread_b.id);
        let waiter_b = {
            let im = Arc::clone(&im_b);
            let req = cmd_req();
            tokio::spawn(async move { im.approve_command(req).await })
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !im_b.has_pending() {
            assert!(Instant::now() < deadline, "prompt b did not become pending");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        runtime.unsubscribe("conn-1", &thread_b.id);
        assert_eq!(runtime.evict_idle_sessions(Duration::ZERO), 1);
        assert!(
            runtime
                .interaction_managers
                .read()
                .contains_key(&thread_b.id)
        );

        runtime.delete_session(&ws, &thread_b.id).await.unwrap();
        assert!(
            !runtime
                .interaction_managers
                .read()
                .contains_key(&thread_b.id)
        );
        assert!(
            !runtime
                .retired_interaction_managers
                .read()
                .contains_key(&thread_b.id)
        );
        assert!(
            !runtime
                .idempotency_ledgers
                .read()
                .contains_key(&thread_b.id)
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(2), waiter_b)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );

        // Shutdown cancels pending prompts and clears both active and retired manager maps.
        let (thread_c, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-1")
            .await
            .unwrap();
        let im_c = Arc::new(InteractionManager::new(&thread_c.id, sink).with_prompt_timeout(None));
        runtime
            .interaction_managers
            .write()
            .insert(thread_c.id.clone(), Arc::clone(&im_c));
        runtime
            .retired_interaction_managers
            .write()
            .entry(thread_c.id.clone())
            .or_default()
            .push_back((Instant::now(), Arc::clone(&im_c)));
        let waiter_c = {
            let im = Arc::clone(&im_c);
            let req = cmd_req();
            tokio::spawn(async move { im.approve_command(req).await })
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !im_c.has_pending() {
            assert!(Instant::now() < deadline, "prompt c did not become pending");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        runtime.shutdown().await;
        assert!(runtime.interaction_managers.read().is_empty());
        assert!(runtime.retired_interaction_managers.read().is_empty());
        assert!(
            tokio::time::timeout(Duration::from_secs(2), waiter_c)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
    }

    #[tokio::test]
    async fn apply_session_defaults_restores_idle_since_and_notifies_waiters() {
        let (_tmp, ws, runtime) = make_test_runtime().await;
        let (thread, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-1")
            .await
            .unwrap();
        let tid = thread.id;
        runtime.unsubscribe("conn-1", &tid);
        let live_arc = runtime.get_live_thread(&tid).unwrap();
        live_arc.lock().idle_since = None;

        let notified = runtime.turn_settled_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        runtime
            .apply_session_defaults(&ws, Some(&tid), None, None, Some(false), None)
            .await
            .unwrap();
        {
            let live = live_arc.lock();
            assert!(!live.busy);
            assert!(live.idle_since.is_some());
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(200), notified)
                .await
                .is_ok(),
            "BusyClaimGuard::drop must wake turn_settled_notify waiters"
        );

        let subscribed = runtime.subscribe("conn-2", &tid).unwrap();
        runtime
            .apply_session_defaults(&ws, Some(&tid), None, None, Some(true), None)
            .await
            .unwrap();
        {
            let live = subscribed.lock();
            assert!(!live.busy);
            assert!(live.idle_since.is_none());
        }

        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn evict_idle_sessions_prunes_unreferenced_auxiliary_maps() {
        let (_tmp, ws, runtime) = make_test_runtime().await;
        let (thread_a, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-1")
            .await
            .unwrap();
        let _ = runtime.ensure_thread_idempotency_ledger(&thread_a.id);
        let _ = runtime.thread_emit_gate(&thread_a.id);
        runtime
            .session_persist_locks
            .write()
            .entry(thread_a.id.clone())
            .or_default();
        runtime.unsubscribe("conn-1", &thread_a.id);
        assert_eq!(runtime.evict_idle_sessions(Duration::ZERO), 1);
        assert!(
            !runtime
                .idempotency_ledgers
                .read()
                .contains_key(&thread_a.id)
        );
        assert!(!runtime.thread_emit_gates.read().contains_key(&thread_a.id));
        assert!(
            !runtime
                .session_persist_locks
                .read()
                .contains_key(&thread_a.id)
        );

        let (thread_b, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-1")
            .await
            .unwrap();
        let held_ledger = runtime.ensure_thread_idempotency_ledger(&thread_b.id);
        let held_gate = runtime.thread_emit_gate(&thread_b.id);
        let held_persist = Arc::clone(
            runtime
                .session_persist_locks
                .write()
                .entry(thread_b.id.clone())
                .or_default(),
        );
        runtime.unsubscribe("conn-1", &thread_b.id);
        assert_eq!(runtime.evict_idle_sessions(Duration::ZERO), 1);
        assert!(
            runtime
                .idempotency_ledgers
                .read()
                .contains_key(&thread_b.id)
        );
        assert!(runtime.thread_emit_gates.read().contains_key(&thread_b.id));
        assert!(
            runtime
                .session_persist_locks
                .read()
                .contains_key(&thread_b.id)
        );
        drop((held_ledger, held_gate, held_persist));

        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn try_claim_session_busy_and_set_session_model_guard_lifecycle() {
        let (_tmp, ws, runtime) = make_test_runtime().await;
        let (thread, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-1")
            .await
            .unwrap();
        let tid = thread.id;
        runtime.unsubscribe("conn-1", &tid);

        assert!(
            runtime
                .try_claim_session_busy("missing-thread")
                .unwrap()
                .is_none()
        );
        assert!(
            runtime
                .try_claim_session_busy_if_loaded("missing-thread")
                .unwrap()
                .is_none()
        );

        assert_eq!(runtime.evict_idle_sessions(Duration::ZERO), 1);
        assert!(
            runtime
                .try_claim_session_busy_if_loaded(&tid)
                .unwrap()
                .is_none()
        );

        let guard = runtime
            .try_claim_session_busy(&tid)
            .unwrap()
            .expect("loads and claims evicted thread");
        let live_arc = Arc::clone(guard.live());
        assert!(live_arc.lock().busy);
        assert_eq!(
            runtime.try_claim_session_busy(&tid).err().as_deref(),
            Some("Agent is busy")
        );
        assert_eq!(
            runtime
                .set_session_model(&tid, Some("openai"), "gpt-5")
                .await
                .unwrap_err(),
            "Agent is busy"
        );

        let notified = runtime.turn_settled_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        drop(guard);
        {
            let live = live_arc.lock();
            assert!(!live.busy);
            assert!(live.idle_since.is_some());
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(200), notified)
                .await
                .is_ok()
        );

        assert!(
            runtime
                .set_session_model(&tid, Some("no-such-provider"), "gpt-5")
                .await
                .is_err()
        );
        assert!(!live_arc.lock().busy);

        runtime.turn_setup_interrupts.write().insert(
            "setup-only".to_owned(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        assert_eq!(
            runtime
                .try_claim_session_busy("setup-only")
                .err()
                .as_deref(),
            Some("Agent is busy")
        );
        runtime.turn_setup_interrupts.write().remove("setup-only");

        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn build_replay_health_fails_closed_when_journal_errors() {
        let (_tmp, _ws, runtime) = make_test_runtime().await;
        runtime.shutdown().await;

        let health = runtime
            .build_replay_health("thread-after-close", 0)
            .expect("untrusted health on journal error");
        assert!(!health.trusted);
        assert!(health.snapshot_required);
        assert_eq!(health.reason, "journal_read_failed");
        assert_eq!(health.tail_seq, 0);
    }

    #[tokio::test]
    async fn wait_for_startup_ready_and_turns_to_settle_wake_on_notify() {
        let (_tmp, _ws, runtime) = make_test_runtime().await;
        {
            let mut st = runtime.startup_state.lock();
            st.ready = false;
            st.error = None;
        }
        let rt_startup = Arc::clone(&runtime);
        let startup_waiter = tokio::spawn(async move {
            rt_startup.wait_for_startup_ready().await;
        });
        tokio::task::yield_now().await;
        runtime.startup_state.lock().ready = true;
        runtime.startup_notify.notify_waiters();
        tokio::time::timeout(Duration::from_millis(500), startup_waiter)
            .await
            .unwrap()
            .unwrap();

        runtime.turn_setup_interrupts.write().insert(
            "t-settle".to_owned(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let rt_settle = Arc::clone(&runtime);
        let settle_waiter = tokio::spawn(async move {
            rt_settle
                .wait_for_turns_to_settle(
                    &["t-settle".to_owned()],
                    Instant::now() + Duration::from_secs(2),
                )
                .await;
        });
        tokio::task::yield_now().await;
        runtime.turn_setup_interrupts.write().remove("t-settle");
        runtime.turn_settled_notify.notify_waiters();
        tokio::time::timeout(Duration::from_millis(500), settle_waiter)
            .await
            .unwrap()
            .unwrap();

        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn set_session_title_and_config_handle_eviction_and_deletion() {
        async fn wait_for_lock_waiter(lock: &Arc<tokio::sync::Mutex<()>>) {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Arc::strong_count(lock) < 3 {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for task to reach session_persist_locks"
                );
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }

        let (_tmp, ws, runtime) = make_test_runtime().await;

        // 1. `set_session_title` reloads the active `Arc` if evicted during `refresh_idle_root`.
        let (thread_evict, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-evict")
            .await
            .unwrap();
        let tid_evict = thread_evict.id;
        runtime.unsubscribe("conn-evict", &tid_evict);
        let old_arc = runtime.get_live_thread(&tid_evict).unwrap();
        let persist_lock = Arc::clone(
            runtime
                .session_persist_locks
                .write()
                .entry(tid_evict.clone())
                .or_default(),
        );
        let hold = persist_lock.lock().await;
        let rt_title = Arc::clone(&runtime);
        let tid_clone = tid_evict.clone();
        let title_task =
            tokio::spawn(
                async move { rt_title.set_session_title(&tid_clone, "After Evict").await },
            );
        wait_for_lock_waiter(&persist_lock).await;
        assert_eq!(runtime.evict_idle_sessions(Duration::ZERO), 1);
        let fresh_arc = runtime.load_thread(&tid_evict).unwrap();
        assert!(!Arc::ptr_eq(&old_arc, &fresh_arc));
        drop(hold);
        let evt = tokio::time::timeout(Duration::from_secs(2), title_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(evt["title"], "After Evict");
        assert_eq!(fresh_arc.lock().title, "After Evict");
        assert_ne!(old_arc.lock().title, "After Evict");

        // 2. `set_session_title` aborts without broadcasting if deleted during `refresh_idle_root`.
        let (tx_del, mut rx_del) = mpsc::channel(8);
        let _cancel_del = runtime.register_ws_sink("conn-del", tx_del);
        let (thread_del, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-del")
            .await
            .unwrap();
        let tid_del = thread_del.id;
        while rx_del.try_recv().is_ok() {}
        let persist_lock_del = Arc::clone(
            runtime
                .session_persist_locks
                .write()
                .entry(tid_del.clone())
                .or_default(),
        );
        let hold_del = persist_lock_del.lock().await;
        let rt_del = Arc::clone(&runtime);
        let tid_del_clone = tid_del.clone();
        let del_task = tokio::spawn(async move {
            rt_del
                .set_session_title(&tid_del_clone, "Should Fail")
                .await
        });
        wait_for_lock_waiter(&persist_lock_del).await;
        runtime.deleted_sessions.write().insert(tid_del);
        drop(hold_del);
        let err = tokio::time::timeout(Duration::from_secs(2), del_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(err.contains("Unknown thread"), "{err}");
        assert!(rx_del.try_recv().is_err());

        // 3. `set_session_config` rejects already-tombstoned threads before touching backups/DB.
        let (thread_cfg_del, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-cfg-del")
            .await
            .unwrap();
        let tid_cfg_del = thread_cfg_del.id;
        runtime.deleted_sessions.write().insert(tid_cfg_del.clone());
        let mut backup_patch = Map::new();
        backup_patch.insert("backupsEnabled".to_owned(), json!(true));
        let err = runtime
            .set_session_config(&tid_cfg_del, backup_patch)
            .await
            .unwrap_err();
        assert!(err.contains("Unknown thread"), "{err}");

        // 4. `set_session_config` remains allowed while busy and aborts without broadcasting if
        // deleted while persisting.
        let (tx_cfg, mut rx_cfg) = mpsc::channel(8);
        let _cancel_cfg = runtime.register_ws_sink("conn-cfg", tx_cfg);
        let (thread_cfg, _) = runtime
            .start_or_get_thread(&ws, None, None, None, "conn-cfg")
            .await
            .unwrap();
        let tid_cfg = thread_cfg.id;
        let live_cfg = runtime.get_live_thread(&tid_cfg).unwrap();
        live_cfg.lock().busy = true;
        let mut busy_patch = Map::new();
        busy_patch.insert("maxSteps".to_owned(), json!(12));
        let ok_evt = runtime
            .set_session_config(&tid_cfg, busy_patch)
            .await
            .expect("set_session_config must remain allowed mid-turn");
        assert_eq!(ok_evt["config"]["maxSteps"], 12);
        live_cfg.lock().busy = false;
        while rx_cfg.try_recv().is_ok() {}

        let persist_lock_cfg = Arc::clone(
            runtime
                .session_persist_locks
                .write()
                .entry(tid_cfg.clone())
                .or_default(),
        );
        let hold_cfg = persist_lock_cfg.lock().await;
        let rt_cfg = Arc::clone(&runtime);
        let tid_cfg_clone = tid_cfg.clone();
        let cfg_task = tokio::spawn(async move {
            let mut patch = Map::new();
            patch.insert("yolo".to_owned(), json!(true));
            patch.insert("backupsEnabled".to_owned(), json!(true));
            rt_cfg.set_session_config(&tid_cfg_clone, patch).await
        });
        wait_for_lock_waiter(&persist_lock_cfg).await;
        runtime.deleted_sessions.write().insert(tid_cfg);
        drop(hold_cfg);
        let err = tokio::time::timeout(Duration::from_secs(2), cfg_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(err.contains("Unknown thread"), "{err}");
        assert!(rx_cfg.try_recv().is_err());

        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn remove_connection_prevents_send_queue_resurrection_until_reregistered() {
        let (_tmp, _ws, runtime) = make_test_runtime().await;
        let (tx1, _rx1) = mpsc::channel(1);
        let (tx2, _rx2) = mpsc::channel(1);
        tx1.try_send("fill".to_owned()).unwrap();
        tx2.try_send("fill".to_owned()).unwrap();
        let _c1 = runtime.register_ws_sink("c1", tx1);
        let _c2 = runtime.register_ws_sink("c2", tx2);

        runtime.remove_connection("c1");
        assert!(runtime.is_connection_closed("c1"));
        runtime.send_value_to_connection("c1", &json!({ "id": 1, "result": {} }));
        runtime.broadcast_value_to_connections(
            &["c1".to_owned(), "c2".to_owned()],
            &json!({ "id": 2, "result": {} }),
        );
        // Simulate a late send that already cloned `tx` before `remove_connection` ran.
        assert_eq!(
            runtime
                .send_queue
                .send("c1", &json!({ "id": 3, "result": {} }), |_| {
                    SendSinkOutcome::Backpressured
                }),
            SendEnqueueOutcome::Ok
        );
        let stats = runtime.send_queue.stats();
        assert!(!stats.queue_depth_by_connection.contains_key("c1"));
        assert_eq!(stats.queue_depth_by_connection.get("c2"), Some(&1));

        // Re-registering clears closed and send-queue tombstones so frames queue again.
        let (tx1_new, _rx1_new) = mpsc::channel(1);
        tx1_new.try_send("fill".to_owned()).unwrap();
        let _c1_new = runtime.register_ws_sink("c1", tx1_new);
        assert!(!runtime.is_connection_closed("c1"));
        runtime.send_value_to_connection("c1", &json!({ "id": 4, "result": {} }));
        assert_eq!(
            runtime
                .send_queue
                .stats()
                .queue_depth_by_connection
                .get("c1"),
            Some(&1)
        );

        runtime.shutdown().await;
    }

    #[test]
    fn fallback_backup_dir_name_is_uid_scoped_on_unix() {
        let name = fallback_backup_dir_name();
        #[cfg(unix)]
        {
            // SAFETY: `geteuid` has no preconditions and cannot fail.
            let expected = format!("cowork-session-backups-{}", unsafe { libc::geteuid() });
            assert_eq!(name, expected);
        }
        #[cfg(not(unix))]
        {
            assert_eq!(name, "cowork-session-backups");
        }
    }

    #[cfg(unix)]
    #[test]
    fn runtime_fontconfig_and_python_package_discovery_work() {
        let tmp = tempfile::tempdir().unwrap();
        let rt_dir = tmp.path().join("rt");
        let cowork_home = tmp.path().join("home/.cowork");
        let homedir = tmp.path().join("home");
        let site = rt_dir.join("dependencies/python/lib/python3.12/site-packages");
        let bin = rt_dir.join("dependencies/python/bin");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(site.join("reportlab-4.2.5.dist-info")).unwrap();
        std::fs::create_dir_all(site.join("pillow-11.0.0.dist-info")).unwrap();
        std::fs::create_dir_all(site.join("my_pkg-1.0.dist-info")).unwrap();
        let pkgs = discover_python_dist_packages(&bin.join("python3"));
        assert_eq!(pkgs, vec!["my-pkg", "pillow", "reportlab"]);

        let fc = ensure_runtime_fontconfig_file(&rt_dir, &cowork_home, &homedir).unwrap();
        assert!(fc.is_file());
        let xml = std::fs::read_to_string(&fc).unwrap();
        assert!(xml.contains("<fontconfig>"));
        #[cfg(target_os = "macos")]
        {
            assert!(fc.starts_with(&cowork_home));
            assert!(xml.contains("<cachedir>"));
            assert!(xml.contains("/System/Library/Fonts"));
        }
    }
}
