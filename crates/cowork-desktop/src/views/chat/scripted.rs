//! All JavaScript and SVG work runs on a bounded worker. A surface has at most
//! one frame in flight, so ordered clicks always see the preceding event's state.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, LazyLock, mpsc};
use std::time::Duration;

use cowork_visualization::{Event, HEIGHT, Script, WIDTH};
use rune::{Cursor, El, Key, Pixels, Tx, Waker, col, el, row, text};
use serde_json::{Value, json};

use super::interactive_chart::{Charts, Graphic, button, expand_button};
use crate::{state::AppState, theme::ThemeTokens};

struct Rendered {
    state: Value,
    caption: String,
    animate: bool,
    rgba: (u32, u32, Vec<u8>),
}

type Reply = Result<Rendered, String>;
struct Job {
    script: Arc<Script>,
    state: Value,
    event: Event,
    dark: bool,
    reply: mpsc::Sender<Reply>,
    wake: Option<Waker>,
}

static WORKER: LazyLock<Result<mpsc::SyncSender<Job>, String>> = LazyLock::new(|| {
    let (send, receive) = mpsc::sync_channel::<Job>(16);
    std::thread::Builder::new()
        .name("cowork-visualization".into())
        .spawn(move || {
            for job in receive {
                let result = job
                    .script
                    .frame(&job.state, job.event, job.dark)
                    .map(|mut frame| Rendered {
                        state: frame.state.take(),
                        caption: std::mem::take(&mut frame.caption),
                        animate: frame.animate,
                        rgba: frame.into_rgba(),
                    });
                if job.reply.send(result).is_ok()
                    && let Some(wake) = job.wake
                {
                    wake();
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(send)
});

struct Session {
    script: Arc<Script>,
    dark: bool,
    wake: Option<Waker>,
    state: Value,
    pixels: Pixels,
    caption: String,
    failed: bool,
    animate: bool,
    playing: bool,
    last_tick: f64,
    pending: VecDeque<Event>,
    response: Option<mpsc::Receiver<Reply>>,
}

impl Session {
    fn new(script: Arc<Script>, dark: bool, wake: Option<Waker>) -> Self {
        let mut session = Self {
            script,
            dark,
            wake,
            state: json!({}),
            pixels: Pixels::new(),
            caption: "Drawing…".into(),
            failed: false,
            animate: false,
            playing: false,
            last_tick: 0.,
            pending: VecDeque::new(),
            response: None,
        };
        session.send(Event::Init);
        session
    }

    fn send(&mut self, event: Event) {
        if self.failed {
            return;
        }
        if matches!(event, Event::Move { .. } | Event::Leave)
            && matches!(self.pending.back(), Some(Event::Move { .. }))
        {
            self.pending.pop_back();
        }
        if self.pending.len() < 16 {
            self.pending.push_back(event);
        }
        self.submit();
    }

    fn submit(&mut self) {
        if self.response.is_some() {
            return;
        }
        let Some(event) = self.pending.pop_front() else {
            return;
        };
        let (reply, rx) = mpsc::channel();
        let job = Job {
            script: self.script.clone(),
            state: self.state.clone(),
            event,
            dark: self.dark,
            reply,
            wake: self.wake.clone(),
        };
        let Ok(worker) = WORKER.as_ref() else {
            return self.fail("Visualization worker unavailable".into());
        };
        match worker.try_send(job) {
            Ok(()) => self.response = Some(rx),
            Err(mpsc::TrySendError::Full(_)) => self.pending.push_front(event),
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.fail("Visualization worker stopped".into())
            }
        }
    }

    fn fail(&mut self, reason: String) {
        self.caption = reason;
        self.failed = true;
        self.playing = false;
        self.pending.clear();
    }

    fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.response {
            let reply = match rx.try_recv() {
                Ok(reply) => Some(reply),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Visualization worker stopped".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(reply) = reply {
                self.response = None;
                match reply {
                    Ok(rendered) => {
                        let (w, h, rgba) = rendered.rgba;
                        let first = self.pixels.size() == (0, 0);
                        self.pixels.set(w, h, rgba);
                        self.state = rendered.state;
                        changed = first
                            || self.caption != rendered.caption
                            || self.animate != rendered.animate;
                        self.caption = rendered.caption;
                        self.animate = rendered.animate;
                        self.playing &= self.animate;
                    }
                    Err(error) => {
                        self.fail(error);
                        changed = true;
                    }
                }
            }
        }
        self.submit();
        if self.playing && self.response.is_none() && self.pending.is_empty() {
            let dt = now - self.last_tick;
            if dt >= 1. / 30. {
                self.last_tick = now;
                self.send(Event::Tick { dt: dt.min(0.1) });
            } else {
                tx.wake_at(self.last_tick + 1. / 30.);
            }
        }
        if (self.response.is_some() && self.wake.is_none())
            || (self.response.is_none() && !self.pending.is_empty())
        {
            tx.wake_after(Duration::from_millis(16));
        }
        changed
    }
}

#[derive(Default, Clone)]
pub(super) struct Scripts(Rc<RefCell<VecDeque<(String, Session)>>>);

impl Scripts {
    fn ensure(&self, key: &str, script: Arc<Script>, dark: bool, wake: Option<Waker>) {
        let mut sessions = self.0.borrow_mut();
        let session = sessions
            .iter()
            .position(|e| e.0 == key)
            .and_then(|i| sessions.remove(i))
            .map(|(_, s)| s)
            .filter(|s| s.dark == dark)
            .unwrap_or_else(|| Session::new(script, dark, wake));
        sessions.push_front((key.into(), session));
        sessions.truncate(12);
    }

    fn update(&self, key: &str, edit: impl FnOnce(&mut Session)) {
        if let Some((_, session)) = self.0.borrow_mut().iter_mut().find(|e| e.0 == key) {
            edit(session);
        }
    }

    pub(super) fn poll(&self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        for (_, session) in self.0.borrow_mut().iter_mut() {
            changed |= session.poll(now, tx);
        }
        changed
    }
}

fn send(s: &mut AppState, key: &str, event: Event, tx: &mut Tx) {
    s.chat_ui
        .charts
        .scripts
        .update(key, |session| session.send(event));
    tx.live_only();
}

pub(super) fn view(
    t: &ThemeTokens,
    script: Arc<Script>,
    key: &str,
    ui: &Charts,
    viewport: Option<[f32; 2]>,
) -> El {
    let expanded = viewport.is_some();
    let sessions = ui.scripts.0.borrow();
    let session = sessions.iter().find(|e| e.0 == key).map(|e| &e.1);
    let caption = session.map_or("Drawing…", |s| s.caption.as_str());
    let failed = session.is_some_and(|s| s.failed);
    let mut header = row().w_full().gap(4.).items_center().child(
        text(script.title.clone())
            .font(t.title_sm)
            .color(t.text_base)
            .grow(1.)
            .min_w(0.)
            .truncate()
            .role("heading"),
    );
    if let Some(session) = session.filter(|s| s.animate && !s.failed) {
        let title = if session.playing { "Pause" } else { "Play" };
        let key = key.to_owned();
        header = header.child(
            button(t, title, true)
                .child(text(title).font(t.ui_small).color(t.text_base))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.chat_ui.charts.scripts.update(&key, |v| {
                        v.playing = !v.playing;
                        v.last_tick = s.app_elapsed_secs;
                    });
                    s.chat_ui.charts.revision = s.chat_ui.charts.revision.wrapping_add(1);
                    tx.wake_after(Duration::ZERO);
                }),
        );
    }
    let reset = key.to_owned();
    header = header.child(
        button(t, "Reset", false)
            .child(text("Reset").font(t.ui_small).color(t.text_muted))
            .on_press(move |s: &mut AppState| {
                s.chat_ui.charts.scripts.update(&reset, |v| {
                    *v = Session::new(v.script.clone(), v.dark, v.wake.clone())
                });
                s.chat_ui.charts.revision = s.chat_ui.charts.revision.wrapping_add(1);
            }),
    );
    if !expanded {
        header = header.child(expand_button(t, key, Graphic::Script(script.clone())));
    }
    let dark = t.dark;
    let key = key.to_owned();
    let (mounted, visibility, hover, leave, press, keys) = (
        key.clone(),
        key.clone(),
        key.clone(),
        key.clone(),
        key.clone(),
        key.clone(),
    );
    let point = |p: rune::PointerEvent| {
        (
            (p.x / p.w).clamp(0., 1.) * WIDTH as f32,
            (p.y / p.h).clamp(0., 1.) * HEIGHT as f32,
        )
    };
    let mut surface = el()
        .key(format!("{key}:js:{expanded}:{dark}"))
        .w_full()
        .aspect_ratio(WIDTH as f32 / HEIGHT as f32)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("{} · {caption}", script.title))
        .on_mount(move |s: &mut AppState, tx| {
            s.chat_ui.charts.scripts.ensure(
                &mounted,
                script.clone(),
                dark,
                s.services.poll_waker.clone(),
            );
            tx.wake_after(Duration::ZERO);
        })
        .on_visible(move |s: &mut AppState, visible, _| {
            if !visible {
                let mut paused = false;
                s.chat_ui
                    .charts
                    .scripts
                    .update(&visibility, |v| paused = std::mem::take(&mut v.playing));
                if paused {
                    s.chat_ui.charts.revision = s.chat_ui.charts.revision.wrapping_add(1);
                }
            }
        })
        .on_pointer_move_local(move |s: &mut AppState, p, tx| {
            let (x, y) = point(p);
            send(s, &hover, Event::Move { x, y }, tx);
        })
        .on_hover_change(move |s: &mut AppState, inside, tx| {
            if !inside {
                send(s, &leave, Event::Leave, tx);
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            let event = if let Some(p) = tx.press_point() {
                let (x, y) = point(p);
                Event::Click { x, y }
            } else {
                Event::Key { key: "Enter" }
            };
            send(s, &press, event, tx);
        })
        .on_key(move |s: &mut AppState, e, tx| {
            let key = match e.key {
                Key::Left => "ArrowLeft",
                Key::Right => "ArrowRight",
                Key::Up => "ArrowUp",
                Key::Down => "ArrowDown",
                _ => return false,
            };
            send(s, &keys, Event::Key { key }, tx);
            true
        });
    if let Some(session) = session {
        surface = surface.pixels(&session.pixels);
    }
    if let Some([width, zoom]) = viewport {
        let height = width / 2.;
        let size = width * zoom;
        let inner = width.max(size);
        let offset = (inner - width) / 2.;
        let viewport_key = format!("script-viewport:{zoom}");
        // Center once per zoom or resize. Watching the scrolling child here
        // would also recenter on every wheel event and undo the user's pan.
        surface = el()
            .size(width, height)
            .scroll_xy()
            .key(viewport_key.clone())
            .on_layout_any(move |_, tx| {
                tx.scroll_to_instant(&viewport_key, offset, offset / 2.);
                tx.live_only();
            })
            .child(
                col()
                    .size(inner, inner / 2.)
                    .center()
                    .child(surface.size(size, size / 2.)),
            );
    }
    col()
        .w_full()
        .min_w(0.)
        .gap(10.)
        .py(10.)
        .child(header)
        .child(surface)
        .child(
            text(caption.to_owned())
                .font(t.ui_small)
                .color(if failed { t.danger } else { t.text_muted })
                .wrap_anywhere(),
        )
        .transition(rune::Transition::none())
        .instant_changes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, KeyEvent, Runtime};
    use sha2::{Digest, Sha256};
    use std::{fs, time::Instant};

    fn settle(rt: &mut Runtime<AppState>, label: &str) -> [f32; 4] {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            rt.frame(1. / 60.);
            if let Some(el) = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.label.as_deref() == Some(label))
            {
                return el.rect;
            }
            assert!(
                Instant::now() < deadline,
                "missing {label}, got {:?}",
                rt.elements()
                    .into_iter()
                    .filter_map(|e| e.label)
                    .filter(|s| s.starts_with("Demo"))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn click(rt: &mut Runtime<AppState>, [x, y, w, h]: [f32; 4]) {
        let (x, y) = (x + w * 0.5, y + h * 0.5);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    }

    #[test]
    fn scripted_figure_loads_responds_animates_and_resets_in_the_feed() {
        let dir = tempfile::tempdir().unwrap();
        let script=Script{title:"Demo".into(),javascript:r#"
            if (event.type==='init') state.n=0;
            if (event.type==='click') state.n = Math.round(event.x);
            if (event.type==='key' && event.key==='ArrowRight') state.n++;
            if (event.type==='tick') state.n=400;
            return {svg:'<circle cx="'+state.n+'" cy="80" r="20" fill="teal"/>',caption:String(state.n),animate:true};
        "#.into()};
        let bytes = serde_json::to_vec(&script).unwrap();
        let id = hex::encode(Sha256::digest(&bytes));
        let path = dir.path().join(Script::path(&id).unwrap());
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        let mut s = AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.workspaces
            .iter_mut()
            .find(|w| w.id == "ws-demo")
            .unwrap()
            .path = dir.path().to_string_lossy().into();
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::demo_text(
                "script",
                crate::state::FeedMessageRole::Assistant,
                &format!("[## visualization {id}]"),
                1,
            )]);
        let mut rt = Runtime::new(s, crate::root_view, (1160., 970.), Env::new(false, 1.));
        rt.on_key = Some(crate::handle_key);
        rt.poll = Some(crate::poll_app);
        let rect = settle(&mut rt, "Demo · 0");
        assert!(
            rect[2] > 200. && (rect[2] - rect[3] * 2.).abs() < 2.,
            "{rect:?}"
        );
        click(&mut rt, rect);
        settle(&mut rt, "Demo · 360");
        rt.key(KeyEvent::from(Key::Right));
        settle(&mut rt, "Demo · 361");
        let play = settle(&mut rt, "Play");
        click(&mut rt, play);
        settle(&mut rt, "Demo · 400");
        let pause = settle(&mut rt, "Pause");
        click(&mut rt, pause);
        let reset = settle(&mut rt, "Reset");
        click(&mut rt, reset);
        settle(&mut rt, "Demo · 0");

        let expand = settle(&mut rt, "Expand chart");
        click(&mut rt, expand);
        let drawing_width = |rt: &mut Runtime<AppState>| {
            for _ in 0..5 {
                rt.frame(1. / 60.);
            }
            rt.elements()
                .into_iter()
                .filter(|e| !e.exiting && e.label.as_deref() == Some("Demo · 0"))
                .map(|e| e.rect[2])
                .fold(0., f32::max)
        };
        let fit = drawing_width(&mut rt);
        let (x, y) = rt.find("image-preview-zoom-in").unwrap();
        click(&mut rt, [x, y, 0., 0.]);
        let magnified = drawing_width(&mut rt);
        assert!(
            fit > rect[2] && (magnified - fit * 1.25).abs() < 2.,
            "{fit} → {magnified}"
        );
        let (x, y) = rt.find("script-viewport:1.25").unwrap();
        let top = |rt: &Runtime<AppState>| {
            rt.elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && (e.rect[2] - magnified).abs() < 2.
                        && e.label.as_deref() == Some("Demo · 0")
                })
                .unwrap()
                .rect[1]
        };
        let centered = top(&rt);
        // Dispatch through the modal's wheel handler, as a native trackpad does.
        rt.wheel_event(rune::WheelEvent::new(0., 50.).at(x, y).precise(true));
        for _ in 0..5 {
            rt.frame(1. / 60.);
        }
        assert!((top(&rt) - centered).abs() > 10., "pan snapped back");
        click(&mut rt, [x, y, 0., 0.]);
        settle(&mut rt, "Demo · 360");
        rt.key(KeyEvent::from(Key::Escape));
        settle(&mut rt, "Demo · 360");
        assert!(!rt.state.chat_ui.image_viewer.is_open());
    }
}
