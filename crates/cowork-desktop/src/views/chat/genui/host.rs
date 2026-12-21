//! Background worker host and per-block session state for reactive GenUI (` ```ui `) JSX blocks.
//!
//! All OXC compilation, sandboxed JavaScript evaluation, and `resvg` SVG rasterization run on a dedicated
//! background worker thread (`cowork-genui`). Each mounted block has at most one job in flight so
//! sequential clicks always observe the preceding state, while continuous `onChange` updates (such
//! as slider drags) and rapid streaming deltas coalesce cleanly onto the latest value/source.
//!
//! User hook state (`UiStateSnapshot`) is preserved across:
//! - streaming updates (even when the model is still writing later lines),
//! - parse, evaluation and event-handler errors (the last rendered tree stays visible), and
//! - theme switches (light/dark/accent palette changes).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock, mpsc};
use std::time::{Duration, Instant};

use cowork_config::{ensure_private_dir_sync, write_text_file_atomic};
use cowork_protocol::genui::validate_state;
use cowork_visualization::{
    CompiledUiProgram, EvaluatedUi, RenderedSvg, UiEvent, UiNode, UiStateSnapshot, UiTheme,
    compile, evaluate_with_svg_cache, has_visible_content,
};
use rune::{Image, Key, KeyEvent, Pixels, Tx, Waker};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_SESSIONS: usize = 24;
const MAX_PERSISTED_STATES: usize = 256;
const MAX_PERSISTED_FILE_BYTES: usize = 512 * 1024;
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(500);
const PERSIST_SHUTDOWN_WAIT: Duration = Duration::from_secs(2);
const PERSIST_SCHEMA_VERSION: u32 = 1;
const PRIVATE_FILE_MODE: u32 = 0o600;
const MAX_RETAINED_IMAGES_PER_SESSION: usize = 16;
const MAX_EXPANDED_ERRORS: usize = 64;
const MAX_PENDING_EVENTS: usize = 16;
const WORKER_QUEUE_CAP: usize = 32;
const MAX_COMPILED_CACHE: usize = 32;

/// One selectable entry displayed inside an open GenUI `<Select>` popover overlay.
#[derive(Clone, Debug)]
pub(crate) struct GenUiSelectOption {
    pub label: String,
    pub value: Value,
    pub description: Option<String>,
    pub disabled: bool,
}

/// Active anchored `<Select>` dropdown overlay state owned by [`GenUiHost`].
#[derive(Clone, Debug)]
pub(crate) struct GenUiSelectPopover {
    pub anchor_key: String,
    pub block_key: String,
    pub handler: Option<String>,
    pub options: Vec<GenUiSelectOption>,
    pub selected_index: Option<usize>,
    pub highlighted_index: usize,
    pub width: f32,
}

/// Active anchored `<DatePicker>` calendar overlay state owned by [`GenUiHost`].
#[derive(Clone, Debug)]
pub(crate) struct GenUiDatePopover {
    pub anchor_key: String,
    pub block_key: String,
    pub value: Option<String>,
    pub view_month: (i32, u32),
    pub min: Option<String>,
    pub max: Option<String>,
    pub clearable: bool,
    pub on_change: Option<String>,
    pub on_navigate: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedEntry {
    source_hash: String,
    state: UiStateSnapshot,
}

#[derive(Serialize, Deserialize)]
struct PersistedRecord {
    key: String,
    source_hash: String,
    state: UiStateSnapshot,
}

#[derive(Serialize, Deserialize)]
struct PersistedFile {
    version: u32,
    entries: Vec<PersistedRecord>,
}

/// Cached straight-alpha bitmap or local sanitization error for one inline SVG.
#[derive(Clone)]
pub(crate) enum SvgSlot {
    Ready {
        pixels: Pixels,
        width: u32,
        height: u32,
    },
    Error(String),
}

/// Snapshot handed from [`GenUiHost`] to the native Rune renderer during a view pass.
pub(crate) enum BlockSnapshot {
    Pending,
    Ready {
        tree: Arc<UiNode>,
        svgs: Rc<HashMap<String, SvgSlot>>,
        streaming: bool,
        /// Why the newest version or the last event handler failed, when `tree` is from before.
        error: Option<String>,
    },
    Error(String),
}

struct Job {
    source: Arc<str>,
    source_hash: String,
    complete: bool,
    state: UiStateSnapshot,
    theme: UiTheme,
    width: f32,
    event: Option<UiEvent>,
    reply: mpsc::Sender<JobReply>,
    wake: Option<Waker>,
}

struct JobReply {
    source_hash: String,
    complete: bool,
    result: Result<EvaluatedUi, String>,
}

type CompiledCache = VecDeque<((String, bool), Result<CompiledUiProgram, String>)>;

static WORKER: LazyLock<Result<mpsc::SyncSender<Job>, String>> = LazyLock::new(|| {
    let (send, receive) = mpsc::sync_channel::<Job>(WORKER_QUEUE_CAP);
    std::thread::Builder::new()
        .name("cowork-genui".into())
        .spawn(move || {
            let mut compiled_cache = CompiledCache::new();
            let mut svg_cache: HashMap<String, RenderedSvg> = HashMap::new();
            for job in receive {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_job(&job, &mut compiled_cache, &mut svg_cache)
                }))
                .unwrap_or_else(|payload| {
                    let msg = payload
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("unexpected panic");
                    tracing::error!(panic = msg, "GenUI worker panicked during evaluation");
                    Err(format!("UI worker panicked: {msg}"))
                });
                let reply = JobReply {
                    source_hash: job.source_hash,
                    complete: job.complete,
                    result,
                };
                if job.reply.send(reply).is_ok()
                    && let Some(wake) = job.wake
                {
                    wake();
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(send)
});

fn run_job(
    job: &Job,
    compiled_cache: &mut CompiledCache,
    svg_cache: &mut HashMap<String, RenderedSvg>,
) -> Result<EvaluatedUi, String> {
    let program = lookup_or_compile(compiled_cache, &job.source_hash, job.complete, &job.source)?;
    evaluate_with_svg_cache(
        &program,
        &job.state,
        &job.theme,
        job.width,
        job.event.as_ref(),
        svg_cache,
    )
}

fn lookup_or_compile(
    cache: &mut CompiledCache,
    source_hash: &str,
    complete: bool,
    source: &str,
) -> Result<CompiledUiProgram, String> {
    if let Some(pos) = cache
        .iter()
        .position(|((h, c), _)| h == source_hash && *c == complete)
    {
        let entry = cache.remove(pos).expect("located cache entry");
        let res = entry.1.clone();
        cache.push_front(entry);
        return res;
    }
    let res = compile(source, complete);
    if cache.len() >= MAX_COMPILED_CACHE {
        cache.pop_back();
    }
    cache.push_front(((source_hash.to_owned(), complete), res.clone()));
    res
}

/// One save of the persisted hook state, handed to the writer thread.
struct PersistJob {
    path: PathBuf,
    records: Vec<PersistedRecord>,
    done: Option<mpsc::Sender<()>>,
}

static PERSIST_WRITER: LazyLock<Option<mpsc::Sender<PersistJob>>> = LazyLock::new(|| {
    let (send, receive) = mpsc::channel::<PersistJob>();
    std::thread::Builder::new()
        .name("cowork-genui-state".into())
        .spawn(move || {
            for job in receive {
                write_persisted_records(&job.path, job.records);
                if let Some(done) = job.done {
                    let _ = done.send(());
                }
            }
        })
        .inspect_err(|err| tracing::warn!(error = %err, "GenUI state writer unavailable"))
        .ok()
        .map(|_| send)
});

/// Serializes `records`, dropping the least recently used ones to stay within the file limit,
/// and replaces the file at `path`.
fn write_persisted_records(path: &Path, mut records: Vec<PersistedRecord>) {
    let payload = loop {
        let file = PersistedFile {
            version: PERSIST_SCHEMA_VERSION,
            entries: std::mem::take(&mut records),
        };
        match serde_json::to_string(&file) {
            Ok(json) if json.len() <= MAX_PERSISTED_FILE_BYTES || file.entries.is_empty() => {
                break json;
            }
            Ok(_) => {
                let mut trimmed = file.entries;
                let drop_count = (trimmed.len() / 8).max(1);
                trimmed.truncate(trimmed.len().saturating_sub(drop_count));
                records = trimmed;
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to serialize GenUI persisted state");
                return;
            }
        }
    };
    if let Some(parent) = path.parent()
        && let Err(err) = ensure_private_dir_sync(parent)
    {
        tracing::warn!(error = %err, "Failed to create directory for GenUI state");
        return;
    }
    if let Err(err) = write_text_file_atomic(path, &payload, Some(PRIVATE_FILE_MODE)) {
        tracing::warn!(error = %err, "Failed to persist GenUI state");
    }
}

struct Session {
    source: Arc<str>,
    source_hash: String,
    complete: bool,
    theme: UiTheme,
    width: f32,
    state: UiStateSnapshot,
    tree: Option<Arc<UiNode>>,
    svgs: Rc<HashMap<String, SvgSlot>>,
    retained_images: VecDeque<(String, Image)>,
    error: Option<String>,
    /// The user has operated this block, now or before a restart. Until then its state is only
    /// the defaults written in the source, which aren't worth one of the saved slots.
    interacted: bool,
    /// An evaluation landed since the state was last offered for saving.
    fresh_state: bool,
    pending_events: VecDeque<UiEvent>,
    needs_eval: bool,
    response: Option<mpsc::Receiver<JobReply>>,
    wake: Option<Waker>,
}

impl Session {
    fn new(
        source: Arc<str>,
        source_hash: String,
        complete: bool,
        theme: UiTheme,
        width: f32,
        wake: Option<Waker>,
    ) -> Self {
        Self {
            source,
            source_hash,
            complete,
            theme,
            width,
            state: UiStateSnapshot::new(),
            tree: None,
            svgs: Rc::new(HashMap::new()),
            retained_images: VecDeque::new(),
            error: None,
            interacted: false,
            fresh_state: false,
            pending_events: VecDeque::new(),
            needs_eval: true,
            response: None,
            wake,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_sync(
        &mut self,
        source: &str,
        source_hash: String,
        complete: bool,
        theme: &UiTheme,
        width: f32,
        wake: Option<&Waker>,
        submit_now: bool,
    ) {
        if let Some(w) = wake
            && self.wake.is_none()
        {
            self.wake = Some(w.clone());
        }
        let changed = self.source_hash != source_hash
            || self.complete != complete
            || self.theme != *theme
            || (self.width - width).abs() >= 1.0;
        if changed {
            if self.source_hash != source_hash {
                self.source = Arc::from(source);
                self.source_hash = source_hash;
            }
            self.complete = complete;
            self.theme = theme.clone();
            self.width = width;
            self.needs_eval = true;
        }
        if submit_now {
            self.submit();
        }
    }

    fn eval_synchronously_for_snapshot(&mut self) {
        if !self.needs_eval || self.response.is_some() {
            return;
        }
        self.needs_eval = false;
        let res = compile(&self.source, self.complete).and_then(|program| {
            cowork_visualization::evaluate(&program, &self.state, &self.theme, self.width, None)
        });
        self.apply_reply(JobReply {
            source_hash: self.source_hash.clone(),
            complete: self.complete,
            result: res,
        });
    }

    fn restore(&mut self, saved: UiStateSnapshot) {
        self.state = saved;
        self.interacted = true;
    }

    fn enqueue_event(&mut self, event: UiEvent) {
        self.interacted = true;
        // Coalesce continuous input changes (slider drags, range drags, rapid typing) for the same handler.
        let is_range_pair = matches!(
            &event.payload,
            Value::Array(arr) if arr.len() == 2 && arr.iter().all(Value::is_number)
        );
        let coalescible = (event.handler.ends_with(":onChange")
            || event.handler.ends_with(":onSearch"))
            && (matches!(event.payload, Value::Number(_) | Value::String(_)) || is_range_pair);
        if coalescible
            && self
                .pending_events
                .back()
                .is_some_and(|back| back.handler == event.handler)
        {
            self.pending_events.pop_back();
        }
        if self.pending_events.len() < MAX_PENDING_EVENTS {
            self.pending_events.push_back(event);
        }
        self.submit();
    }

    fn submit(&mut self) {
        if self.response.is_some() {
            return;
        }
        let event = self.pending_events.pop_front();
        if event.is_none() && !self.needs_eval {
            return;
        }
        let (reply, rx) = mpsc::channel();
        let job = Job {
            source: Arc::clone(&self.source),
            source_hash: self.source_hash.clone(),
            complete: self.complete,
            state: self.state.clone(),
            theme: self.theme.clone(),
            width: self.width,
            event: event.clone(),
            reply,
            wake: self.wake.clone(),
        };
        let Ok(worker) = WORKER.as_ref() else {
            self.needs_eval = false;
            self.pending_events.clear();
            if self.complete {
                self.error = Some("UI worker unavailable".into());
            }
            return;
        };
        match worker.try_send(job) {
            Ok(()) => {
                self.needs_eval = false;
                self.response = Some(rx);
            }
            Err(mpsc::TrySendError::Full(_)) => {
                if let Some(ev) = event {
                    self.pending_events.push_front(ev);
                } else {
                    self.needs_eval = true;
                }
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.needs_eval = false;
                self.pending_events.clear();
                if self.complete {
                    self.error = Some("UI worker stopped".into());
                }
            }
        }
    }

    fn apply_reply(&mut self, reply: JobReply) -> bool {
        match reply.result {
            Ok(eval) => {
                let visible = has_visible_content(&eval.tree);
                if !reply.complete && !visible && self.tree.is_none() {
                    return false;
                }
                self.state = eval.state;
                self.fresh_state = true;
                let mut svgs_changed = false;
                let mut next_svgs = HashMap::with_capacity(eval.svgs.len());
                for (hash, entry) in eval.svgs {
                    match entry {
                        Ok(bmp) => {
                            if let Some(SvgSlot::Ready {
                                pixels,
                                width,
                                height,
                            }) = self.svgs.get(&hash)
                            {
                                next_svgs.insert(
                                    hash,
                                    SvgSlot::Ready {
                                        pixels: pixels.clone(),
                                        width: *width,
                                        height: *height,
                                    },
                                );
                            } else {
                                let pixels = Pixels::new();
                                pixels.set(bmp.width, bmp.height, bmp.rgba);
                                next_svgs.insert(
                                    hash,
                                    SvgSlot::Ready {
                                        pixels,
                                        width: bmp.width,
                                        height: bmp.height,
                                    },
                                );
                                svgs_changed = true;
                            }
                        }
                        Err(err) => {
                            let same = matches!(self.svgs.get(&hash), Some(SvgSlot::Error(prev)) if prev == &err);
                            if !same {
                                svgs_changed = true;
                            }
                            next_svgs.insert(hash, SvgSlot::Error(err));
                        }
                    }
                }
                if next_svgs.len() != self.svgs.len() {
                    svgs_changed = true;
                }
                if svgs_changed {
                    self.svgs = Rc::new(next_svgs);
                }
                let tree_changed = self.tree.as_deref() != Some(&eval.tree);
                if tree_changed {
                    self.tree = Some(Arc::new(eval.tree));
                }
                let cleared_error = self.error.take().is_some();
                tree_changed || svgs_changed || cleared_error
            }
            Err(err) => {
                // Only surface errors once the block has settled on the latest source; during
                // streaming keep showing the previous valid interactive tree or pending placeholder.
                if reply.complete && reply.source_hash == self.source_hash {
                    let changed = self.error.as_deref() != Some(err.as_str());
                    self.error = Some(err);
                    changed
                } else {
                    false
                }
            }
        }
    }

    fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.response {
            let reply = match rx.try_recv() {
                Ok(reply) => Some(reply),
                Err(mpsc::TryRecvError::Disconnected) => Some(JobReply {
                    source_hash: self.source_hash.clone(),
                    complete: self.complete,
                    result: Err("UI worker stopped".into()),
                }),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(reply) = reply {
                self.response = None;
                changed |= self.apply_reply(reply);
            }
        }
        self.submit();
        if (self.response.is_some() && self.wake.is_none())
            || (self.response.is_none() && (!self.pending_events.is_empty() || self.needs_eval))
        {
            tx.wake_after(Duration::from_millis(8));
        }
        changed
    }

    fn snapshot(&self) -> BlockSnapshot {
        let error = self.error.as_ref().filter(|_| self.complete);
        if let Some(tree) = &self.tree {
            return BlockSnapshot::Ready {
                tree: Arc::clone(tree),
                svgs: Rc::clone(&self.svgs),
                streaming: !self.complete,
                error: error.cloned(),
            };
        }
        if let Some(err) = error {
            return BlockSnapshot::Error(err.clone());
        }
        BlockSnapshot::Pending
    }
}

#[derive(Default)]
struct HostInner {
    sessions: VecDeque<(String, Session)>,
    persisted_states: VecDeque<(String, PersistedEntry)>,
    store_path: Option<PathBuf>,
    state_dirty: bool,
    dirty_since: Option<Instant>,
    expanded_errors: HashSet<String>,
    expanded_errors_order: VecDeque<String>,
    active_select: Option<GenUiSelectPopover>,
    active_date_picker: Option<GenUiDatePopover>,
    default_waker: Option<Waker>,
}

impl HostInner {
    fn record_persisted_state(&mut self, key: &str, source_hash: &str, state: &UiStateSnapshot) {
        let mut changed = false;
        if state.is_empty() {
            if let Some(pos) = self.persisted_states.iter().position(|(k, _)| k == key) {
                self.persisted_states.remove(pos);
                changed = true;
            }
        } else {
            if let Some(pos) = self.persisted_states.iter().position(|(k, _)| k == key) {
                let same = self.persisted_states[pos].1.source_hash == source_hash
                    && self.persisted_states[pos].1.state == *state;
                let entry = self
                    .persisted_states
                    .remove(pos)
                    .expect("located persisted entry");
                if same {
                    self.persisted_states.push_front(entry);
                    return;
                }
            }
            self.persisted_states.push_front((
                key.to_owned(),
                PersistedEntry {
                    source_hash: source_hash.to_owned(),
                    state: state.clone(),
                },
            ));
            self.persisted_states.truncate(MAX_PERSISTED_STATES);
            changed = true;
        }
        if changed && self.store_path.is_some() {
            self.state_dirty = true;
            self.dirty_since = Some(Instant::now());
        }
    }

    fn lookup_persisted_state(&mut self, key: &str, source_hash: &str) -> Option<UiStateSnapshot> {
        let pos = self.persisted_states.iter().position(|(k, _)| k == key)?;
        if self.persisted_states[pos].1.source_hash != source_hash {
            return None;
        }
        let entry = self
            .persisted_states
            .remove(pos)
            .expect("located persisted entry");
        let snapshot = entry.1.state.clone();
        self.persisted_states.push_front(entry);
        Some(snapshot)
    }

    /// Hands pending changes to the writer thread. `wait` is for shutdown, when the process may
    /// end before that thread gets to them.
    fn flush_persisted_state(&mut self, wait: bool) {
        if !self.state_dirty {
            return;
        }
        self.state_dirty = false;
        self.dirty_since = None;
        let (Some(path), Some(writer)) = (self.store_path.clone(), PERSIST_WRITER.as_ref()) else {
            return;
        };
        let records = self
            .persisted_states
            .iter()
            .map(|(key, entry)| PersistedRecord {
                key: key.clone(),
                source_hash: entry.source_hash.clone(),
                state: entry.state.clone(),
            })
            .collect();
        let (done, finished) = mpsc::channel();
        let job = PersistJob {
            path,
            records,
            done: wait.then_some(done),
        };
        if writer.send(job).is_ok() && wait {
            let _ = finished.recv_timeout(PERSIST_SHUTDOWN_WAIT);
        }
    }
}

impl Drop for HostInner {
    fn drop(&mut self) {
        self.flush_persisted_state(true);
    }
}

/// Cloneable handle owned by `ChatUiState` and passed down through `MarkdownHooks`.
#[derive(Clone, Default)]
pub(crate) struct GenUiHost {
    inner: Rc<RefCell<HostInner>>,
    pub(crate) revision: u64,
}

impl GenUiHost {
    /// Attaches a profile-scoped JSON file for persisting interactive GenUI hook state across
    /// session eviction and app restarts, loading any valid saved entries immediately.
    pub(crate) fn attach_store(&self, path: PathBuf) {
        let mut inner = self.inner.borrow_mut();
        if inner.store_path.as_ref() == Some(&path) {
            return;
        }
        inner.store_path = Some(path.clone());
        match fs::read_to_string(&path) {
            Ok(raw) if raw.len() <= MAX_PERSISTED_FILE_BYTES * 2 => {
                if let Ok(parsed) = serde_json::from_str::<PersistedFile>(&raw)
                    && parsed.version == PERSIST_SCHEMA_VERSION
                {
                    for rec in parsed.entries {
                        if inner.persisted_states.len() >= MAX_PERSISTED_STATES {
                            break;
                        }
                        if rec.key.is_empty()
                            || rec.source_hash.is_empty()
                            || rec.state.is_empty()
                            || validate_state(&rec.state).is_err()
                            || inner.persisted_states.iter().any(|(k, _)| k == &rec.key)
                        {
                            continue;
                        }
                        inner.persisted_states.push_back((
                            rec.key,
                            PersistedEntry {
                                source_hash: rec.source_hash,
                                state: rec.state,
                            },
                        ));
                    }
                }
            }
            Ok(_) => {
                tracing::warn!(path = %path.display(), "Ignoring oversized GenUI state file");
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(error = %err, path = %path.display(), "Failed to read GenUI state file");
            }
        }
    }

    /// Writes any pending persisted hook-state changes to disk immediately.
    #[cfg(test)]
    pub(crate) fn flush_persisted_state(&self) {
        self.inner.borrow_mut().flush_persisted_state(true);
    }

    /// Registers the host waker and drains completed worker results. Returns `true` only when
    /// visible output changed so an idle window performs zero commits.
    pub(crate) fn poll(&mut self, waker: Option<&Waker>, tx: &mut Tx) -> bool {
        let mut inner = self.inner.borrow_mut();
        if let Some(w) = waker
            && inner.default_waker.is_none()
        {
            inner.default_waker = Some(w.clone());
        }
        let default_waker = inner.default_waker.clone();
        let mut changed = false;
        let mut state_updates: Vec<(String, String, UiStateSnapshot)> = Vec::new();
        for (key, session) in &mut inner.sessions {
            if session.wake.is_none()
                && let Some(w) = &default_waker
            {
                session.wake = Some(w.clone());
            }
            changed |= session.poll(tx);
            if session.complete && session.interacted && std::mem::take(&mut session.fresh_state) {
                state_updates.push((
                    key.clone(),
                    session.source_hash.clone(),
                    session.state.clone(),
                ));
            }
        }
        for (key, hash, state) in state_updates {
            inner.record_persisted_state(&key, &hash, &state);
        }
        if inner.state_dirty && inner.store_path.is_some() {
            let elapsed = inner.dirty_since.map_or(PERSIST_DEBOUNCE, |t| t.elapsed());
            if elapsed >= PERSIST_DEBOUNCE {
                inner.flush_persisted_state(false);
            } else {
                tx.wake_after(PERSIST_DEBOUNCE - elapsed);
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// Synchronizes a rendered block's source/completion/theme with its session and returns the
    /// latest snapshot. Does no compilation or JS execution on the UI thread unless `sync_eval`
    /// is set for single-frame headless snapshots without a live waker.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_block(
        &self,
        key: &str,
        source: &str,
        complete: bool,
        theme: &UiTheme,
        width: f32,
        waker: Option<&Waker>,
        sync_eval: bool,
    ) -> BlockSnapshot {
        let bucket_w = (width / 16.0).round() * 16.0;
        let source_hash = data_encoding::HEXLOWER.encode(&Sha256::digest(source.as_bytes()));
        let mut inner = self.inner.borrow_mut();
        let effective_wake = waker.cloned().or_else(|| inner.default_waker.clone());
        let eval_inline = sync_eval && complete && effective_wake.is_none();
        let mut session = if let Some(pos) = inner.sessions.iter().position(|(k, _)| k == key) {
            let (_, mut s) = inner.sessions.remove(pos).expect("located session");
            if complete
                && s.state.is_empty()
                && !s.complete
                && let Some(saved) = inner.lookup_persisted_state(key, &source_hash)
            {
                s.restore(saved);
            }
            s.apply_sync(
                source,
                source_hash,
                complete,
                theme,
                bucket_w,
                effective_wake.as_ref(),
                !eval_inline,
            );
            s
        } else {
            let restored = if complete {
                inner.lookup_persisted_state(key, &source_hash)
            } else {
                None
            };
            let mut s = Session::new(
                Arc::from(source),
                source_hash,
                complete,
                theme.clone(),
                bucket_w,
                effective_wake.clone(),
            );
            if let Some(saved) = restored {
                s.restore(saved);
            }
            if !eval_inline {
                s.submit();
            }
            s
        };
        if eval_inline {
            session.eval_synchronously_for_snapshot();
        }
        let snap = session.snapshot();
        inner.sessions.push_front((key.to_owned(), session));
        inner.sessions.truncate(MAX_SESSIONS);
        snap
    }

    /// Returns an already-retained strong `Image` handle for `block_key` and `cache_key` so
    /// switching GenUI tabs hits `ImageCache` without re-decoding or losing weak handles.
    pub(crate) fn retained_image(&self, block_key: &str, cache_key: &str) -> Option<Image> {
        let inner = self.inner.borrow();
        let (_, session) = inner.sessions.iter().find(|(k, _)| k == block_key)?;
        session
            .retained_images
            .iter()
            .find(|(k, _)| k == cache_key)
            .map(|(_, img)| img.clone())
    }

    /// Ensures each `(cache_key, src)` in `items` has a retained strong `Image` handle on
    /// `block_key`'s session (preloading hidden tab images and keeping decoded tabs warm).
    pub(crate) fn retain_images(
        &self,
        block_key: &str,
        items: &[(String, String)],
        decode: impl Fn(&str) -> Option<Image>,
    ) {
        if items.is_empty() {
            return;
        }
        let mut inner = self.inner.borrow_mut();
        let Some((_, session)) = inner.sessions.iter_mut().find(|(k, _)| k == block_key) else {
            return;
        };
        for (cache_key, src) in items.iter().take(MAX_RETAINED_IMAGES_PER_SESSION) {
            if let Some(pos) = session
                .retained_images
                .iter()
                .position(|(k, _)| k == cache_key)
            {
                let entry = session
                    .retained_images
                    .remove(pos)
                    .expect("located retained image");
                session.retained_images.push_front(entry);
                continue;
            }
            if let Some(img) = decode(src) {
                session.retained_images.push_front((cache_key.clone(), img));
                session
                    .retained_images
                    .truncate(MAX_RETAINED_IMAGES_PER_SESSION);
            }
        }
    }

    /// Returns whether the error banner identified by `key` currently shows its detail text.
    pub(crate) fn is_error_expanded(&self, key: &str) -> bool {
        self.inner.borrow().expanded_errors.contains(key)
    }

    /// Toggles the expanded detail panel for a GenUI error banner and bumps host revision.
    pub(crate) fn toggle_error_expanded(&mut self, key: &str) {
        {
            let mut inner = self.inner.borrow_mut();
            if !inner.expanded_errors.remove(key) {
                inner.expanded_errors_order.retain(|k| k != key);
                while inner.expanded_errors.len() >= MAX_EXPANDED_ERRORS {
                    let Some(oldest) = inner.expanded_errors_order.pop_front() else {
                        break;
                    };
                    inner.expanded_errors.remove(&oldest);
                }
                inner.expanded_errors.insert(key.to_owned());
                inner.expanded_errors_order.push_back(key.to_owned());
            } else {
                inner.expanded_errors_order.retain(|k| k != key);
            }
        }
        self.bump();
    }

    /// Returns the currently open `<Select>` popover state, if any.
    pub(crate) fn active_select(&self) -> Option<GenUiSelectPopover> {
        self.inner.borrow().active_select.clone()
    }

    /// Returns the anchor key of the currently open `<Select>` popover, if any.
    pub(crate) fn open_select_key(&self) -> Option<String> {
        self.inner
            .borrow()
            .active_select
            .as_ref()
            .map(|p| p.anchor_key.clone())
    }

    /// Opens `popover`, or closes it if the same anchor is already open.
    pub(crate) fn toggle_select(&mut self, popover: GenUiSelectPopover) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.active_date_picker = None;
            if inner
                .active_select
                .as_ref()
                .is_some_and(|p| p.anchor_key == popover.anchor_key)
            {
                inner.active_select = None;
            } else {
                inner.active_select = Some(popover);
            }
        }
        self.bump();
    }

    /// Closes the open `<Select>` popover if present.
    pub(crate) fn close_select(&mut self) -> bool {
        let closed = self.inner.borrow_mut().active_select.take().is_some();
        if closed {
            self.bump();
        }
        closed
    }

    /// Handles keyboard navigation (`Up`, `Down`, `Home`, `End`, `Enter`, `Space`) while a GenUI
    /// `<Select>` popover is open.
    pub(crate) fn handle_select_key(&mut self, ev: &KeyEvent) -> bool {
        if ev.mods.ctrl || ev.mods.alt || ev.mods.cmd || ev.mods.logo {
            return false;
        }
        let dispatch_target = {
            let mut inner = self.inner.borrow_mut();
            let Some(pop) = inner.active_select.as_mut() else {
                return false;
            };
            let len = pop.options.len();
            if len == 0 {
                return false;
            }
            let step_enabled = |start: usize, delta: isize| -> Option<usize> {
                for offset in 1..=len {
                    let idx = (start as isize + delta * offset as isize).rem_euclid(len as isize)
                        as usize;
                    if !pop.options[idx].disabled {
                        return Some(idx);
                    }
                }
                None
            };
            match &ev.key {
                Key::Down => {
                    if let Some(next) = step_enabled(pop.highlighted_index.min(len - 1), 1) {
                        pop.highlighted_index = next;
                    }
                    None
                }
                Key::Up => {
                    if let Some(prev) = step_enabled(pop.highlighted_index.min(len - 1), -1) {
                        pop.highlighted_index = prev;
                    }
                    None
                }
                Key::Home => {
                    if let Some(first) = pop.options.iter().position(|o| !o.disabled) {
                        pop.highlighted_index = first;
                    }
                    None
                }
                Key::End => {
                    if let Some(last) = pop.options.iter().rposition(|o| !o.disabled) {
                        pop.highlighted_index = last;
                    }
                    None
                }
                Key::Enter => {
                    let idx = pop.highlighted_index.min(len - 1);
                    if pop.options[idx].disabled {
                        return true;
                    }
                    let chosen = pop.options[idx].value.clone();
                    let bk = pop.block_key.clone();
                    let handler = pop.handler.clone();
                    inner.active_select = None;
                    Some((bk, handler, chosen))
                }
                Key::Text(s) if s == " " => {
                    let idx = pop.highlighted_index.min(len - 1);
                    if pop.options[idx].disabled {
                        return true;
                    }
                    let chosen = pop.options[idx].value.clone();
                    let bk = pop.block_key.clone();
                    let handler = pop.handler.clone();
                    inner.active_select = None;
                    Some((bk, handler, chosen))
                }
                _ => return false,
            }
        };
        if let Some((bk, Some(h), val)) = dispatch_target {
            self.dispatch(&bk, &h, val);
        }
        self.bump();
        true
    }

    /// Returns the currently open `<DatePicker>` popover state, if any.
    pub(crate) fn active_date_picker(&self) -> Option<GenUiDatePopover> {
        self.inner.borrow().active_date_picker.clone()
    }

    /// Returns the anchor key of the currently open `<DatePicker>` popover, if any.
    pub(crate) fn open_date_picker_key(&self) -> Option<String> {
        self.inner
            .borrow()
            .active_date_picker
            .as_ref()
            .map(|p| p.anchor_key.clone())
    }

    /// Opens `popover`, or closes it if the same anchor is already open.
    pub(crate) fn toggle_date_picker(&mut self, popover: GenUiDatePopover) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.active_select = None;
            if inner
                .active_date_picker
                .as_ref()
                .is_some_and(|p| p.anchor_key == popover.anchor_key)
            {
                inner.active_date_picker = None;
            } else {
                inner.active_date_picker = Some(popover);
            }
        }
        self.bump();
    }

    /// Updates the displayed `(year, month)` inside an open `<DatePicker>` popover.
    pub(crate) fn set_date_picker_month(&mut self, year: i32, month: u32) {
        let mut updated = false;
        if let Some(pop) = self.inner.borrow_mut().active_date_picker.as_mut() {
            pop.view_month = (year, month);
            updated = true;
        }
        if updated {
            self.bump();
        }
    }

    /// Closes any open GenUI `<Select>` or `<DatePicker>` popover.
    pub(crate) fn close_popovers(&mut self) -> bool {
        let closed = {
            let mut inner = self.inner.borrow_mut();
            let a = inner.active_select.take().is_some();
            let b = inner.active_date_picker.take().is_some();
            a || b
        };
        if closed {
            self.bump();
        }
        closed
    }

    /// Queues an interactive event (click, toggle, slider drag, input change, tab pick) for `key`.
    pub(crate) fn dispatch(&self, key: &str, handler: &str, payload: Value) {
        let mut inner = self.inner.borrow_mut();
        if let Some(pos) = inner.sessions.iter().position(|(k, _)| k == key) {
            let (_, mut session) = inner.sessions.remove(pos).expect("located session");
            session.enqueue_event(UiEvent {
                handler: handler.to_owned(),
                payload,
            });
            inner.sessions.push_front((key.to_owned(), session));
        }
    }

    /// Bumps revision externally (e.g. when a controlled `<Input>` `TextEdit` changes in `AppState`).
    pub(crate) fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn invisible_streaming_reply_does_not_overwrite_session_state() {
        let mut session = Session::new(
            Arc::from("const [x] = useState('hi"),
            "h1".into(),
            false,
            UiTheme::light_default(),
            720.0,
            None,
        );
        let mut poisoned = UiStateSnapshot::new();
        poisoned.insert("0#0".into(), Value::Null);
        let changed = session.apply_reply(JobReply {
            source_hash: "h1".into(),
            complete: false,
            result: Ok(EvaluatedUi {
                tree: UiNode::Fragment {
                    children: Vec::new(),
                },
                state: poisoned,
                svgs: BTreeMap::new(),
            }),
        });
        assert!(!changed);
        assert!(session.state.is_empty(), "{:?}", session.state);
        assert!(session.tree.is_none());
    }

    fn apply(session: &mut Session, complete: bool, result: Result<EvaluatedUi, String>) -> bool {
        session.apply_reply(JobReply {
            source_hash: session.source_hash.clone(),
            complete,
            result,
        })
    }

    fn evaluated(text: &str) -> EvaluatedUi {
        EvaluatedUi {
            tree: UiNode::Text { text: text.into() },
            state: UiStateSnapshot::from([("0#0".into(), Value::from(text))]),
            svgs: BTreeMap::new(),
        }
    }

    #[test]
    fn a_settled_error_keeps_the_last_tree_until_the_next_success() {
        let mut session = Session::new(
            Arc::from("src"),
            "h1".into(),
            true,
            UiTheme::light_default(),
            720.0,
            None,
        );
        apply(&mut session, true, Err("no tree yet".into()));
        assert!(matches!(session.snapshot(), BlockSnapshot::Error(e) if e == "no tree yet"));

        apply(&mut session, true, Ok(evaluated("v1")));
        assert!(apply(&mut session, true, Err("handler threw".into())));
        match session.snapshot() {
            BlockSnapshot::Ready { tree, error, .. } => {
                assert_eq!(*tree, UiNode::Text { text: "v1".into() });
                assert_eq!(error.as_deref(), Some("handler threw"));
            }
            _ => panic!("expected the last working tree"),
        }
        assert!(apply(&mut session, true, Ok(evaluated("v1"))));
        assert!(matches!(
            session.snapshot(),
            BlockSnapshot::Ready { error: None, .. }
        ));
    }

    #[test]
    fn only_blocks_the_user_operated_are_saved() {
        let theme = UiTheme::light_default();
        let host = GenUiHost::default();
        let src = "const [n, setN] = useState(1)\n<Button onClick={() => setN(n + 1)}>{n}</Button>";
        let _ = host.sync_block("viewed", src, true, &theme, 720.0, None, false);
        let _ = host.sync_block("used", src, true, &theme, 720.0, None, false);
        host.dispatch("used", "0.c:onClick", Value::Null);

        let mut host = host;
        let mut tx = Tx::default();
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            host.poll(None, &mut tx);
            let inner = host.inner.borrow();
            let busy = inner
                .sessions
                .iter()
                .any(|(_, s)| s.response.is_some() || !s.pending_events.is_empty());
            if !busy && inner.sessions.iter().all(|(_, s)| s.tree.is_some()) {
                break;
            }
            drop(inner);
            std::thread::sleep(Duration::from_millis(5));
        }
        let inner = host.inner.borrow();
        let saved: Vec<&str> = inner
            .persisted_states
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(saved, ["used"]);
        assert_eq!(
            inner.persisted_states[0].1.state["0#0"],
            serde_json::json!(2)
        );
    }

    #[test]
    fn persisted_hook_state_survives_session_eviction_and_disk_reload_with_hash_guard() {
        let dir = tempfile::tempdir().unwrap();
        let store_path = dir.path().join("genui-state.json");
        let src = "const [n, setN] = useState(1)\n<Text>{n}</Text>";
        let hash = data_encoding::HEXLOWER.encode(&Sha256::digest(src.as_bytes()));
        let mut saved = UiStateSnapshot::new();
        saved.insert("0#0".into(), serde_json::json!(42));

        let host = GenUiHost::default();
        host.attach_store(store_path.clone());
        {
            let mut inner = host.inner.borrow_mut();
            inner.record_persisted_state("msg:keep:ui:0", &hash, &saved);
        }
        host.flush_persisted_state();

        // Populate more than MAX_SESSIONS distinct blocks in the same host so the active LRU turns over.
        let theme = UiTheme::light_default();
        let _ = host.sync_block("msg:keep:ui:0", src, true, &theme, 720.0, None, true);
        for i in 0..=MAX_SESSIONS + 4 {
            let k = format!("msg:other-{i}:ui:0");
            let _ = host.sync_block(&k, "<Text>x</Text>", true, &theme, 720.0, None, true);
        }
        // Re-syncing the evicted block restores its persisted hook state (42, not 1).
        match host.sync_block("msg:keep:ui:0", src, true, &theme, 720.0, None, true) {
            BlockSnapshot::Ready { tree, .. } => {
                assert!(format!("{tree:?}").contains("\"42\""), "{tree:?}");
            }
            _ => panic!("expected Ready"),
        }

        // Fresh host reloading from disk restores the exact matching source hash and ignores mismatched source.
        let reloaded = GenUiHost::default();
        reloaded.attach_store(store_path.clone());
        match reloaded.sync_block("msg:keep:ui:0", src, true, &theme, 720.0, None, true) {
            BlockSnapshot::Ready { tree, .. } => {
                assert!(format!("{tree:?}").contains("\"42\""), "{tree:?}");
            }
            _ => panic!("expected Ready after reload"),
        }
        let reloaded_changed = GenUiHost::default();
        reloaded_changed.attach_store(store_path);
        let changed_src = "const [n, setN] = useState(7)\n<Text>{n}</Text>";
        match reloaded_changed.sync_block(
            "msg:keep:ui:0",
            changed_src,
            true,
            &theme,
            720.0,
            None,
            true,
        ) {
            BlockSnapshot::Ready { tree, .. } => {
                assert!(format!("{tree:?}").contains("\"7\""), "{tree:?}");
            }
            _ => panic!("expected Ready for changed source"),
        }
    }
}
