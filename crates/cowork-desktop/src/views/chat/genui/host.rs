//! Background worker host and per-block session state for reactive GenUI (` ```ui `) JSX blocks.
//!
//! All OXC compilation, QuickJS evaluation, and `resvg` SVG rasterization run on a dedicated
//! background worker thread (`cowork-genui`). Each mounted block has at most one job in flight so
//! sequential clicks always observe the preceding state, while continuous `onChange` updates (such
//! as slider drags) and rapid streaming deltas coalesce cleanly onto the latest value/source.
//!
//! User hook state (`UiStateSnapshot`) is preserved across:
//! - streaming updates (even when the model is still writing later lines),
//! - transient mid-stream parse/eval errors (the last rendered tree stays visible), and
//! - theme switches (light/dark/accent palette changes).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, LazyLock, mpsc};
use std::time::Duration;

use cowork_visualization::{
    CompiledUiProgram, EvaluatedUi, RenderedSvg, UiEvent, UiNode, UiStateSnapshot, UiTheme,
    compile, evaluate_with_svg_cache, has_visible_content,
};
use rune::{Pixels, Tx, Waker};
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_SESSIONS: usize = 24;
const MAX_PENDING_EVENTS: usize = 16;
const WORKER_QUEUE_CAP: usize = 32;
const MAX_COMPILED_CACHE: usize = 32;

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

struct Session {
    source: Arc<str>,
    source_hash: String,
    complete: bool,
    theme: UiTheme,
    width: f32,
    state: UiStateSnapshot,
    tree: Option<Arc<UiNode>>,
    svgs: Rc<HashMap<String, SvgSlot>>,
    error: Option<String>,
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
            error: None,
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

    fn enqueue_event(&mut self, event: UiEvent) {
        // Coalesce continuous input changes (slider drags, rapid typing) for the same handler.
        let coalescible = event.handler.ends_with(":onChange")
            && matches!(event.payload, Value::Number(_) | Value::String(_));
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
        if self.complete
            && let Some(err) = &self.error
        {
            return BlockSnapshot::Error(err.clone());
        }
        if let Some(tree) = &self.tree {
            return BlockSnapshot::Ready {
                tree: Arc::clone(tree),
                svgs: Rc::clone(&self.svgs),
                streaming: !self.complete,
            };
        }
        BlockSnapshot::Pending
    }
}

#[derive(Default)]
struct HostInner {
    sessions: VecDeque<(String, Session)>,
    default_waker: Option<Waker>,
}

/// Cloneable handle owned by `ChatUiState` and passed down through `MarkdownHooks`.
#[derive(Clone, Default)]
pub(crate) struct GenUiHost {
    inner: Rc<RefCell<HostInner>>,
    pub(crate) revision: u64,
}

impl GenUiHost {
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
        for (_, session) in &mut inner.sessions {
            if session.wake.is_none()
                && let Some(w) = &default_waker
            {
                session.wake = Some(w.clone());
            }
            changed |= session.poll(tx);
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
        let source_hash = hex::encode(Sha256::digest(source.as_bytes()));
        let mut inner = self.inner.borrow_mut();
        let effective_wake = waker.cloned().or_else(|| inner.default_waker.clone());
        let eval_inline = sync_eval && complete && effective_wake.is_none();
        let mut session = if let Some(pos) = inner.sessions.iter().position(|(k, _)| k == key) {
            let (_, mut s) = inner.sessions.remove(pos).expect("located session");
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
            let mut s = Session::new(
                Arc::from(source),
                source_hash,
                complete,
                theme.clone(),
                bucket_w,
                effective_wake.clone(),
            );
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
}
