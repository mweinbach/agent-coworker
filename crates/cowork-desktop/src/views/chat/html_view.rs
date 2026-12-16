//! Sandboxed, real HTML visualization surfaces hosted inside Rune's [`NativeView`].
//!
//! Each verified `visualizations/<sha256>.html` document is rendered in an ephemeral,
//! offline OS WebView (WKWebView on macOS, WebView2 on Windows, WebKitGTK on Linux X11)
//! served through a per-instance custom protocol (`coworkviz://localhost/<token>/index.html`)
//! with a strict `Content-Security-Policy` HTTP header (`sandbox allow-scripts allow-forms`,
//! zero external network/file/frame/popup/modal/download/permission access).
//!
//! On platforms without inline WebView child-handle support (such as Linux Wayland, where
//! WebKitGTK cannot attach to a `wl_subsurface`), when the WebView runtime is missing, or
//! in headless tests, the frame renders a clean fallback card with an "Open in browser" action.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use cowork_visualization::{
    CUSTOM_PROTOCOL_SCHEME, HtmlDocument, MAX_HEIGHT, MIN_HEIGHT, SANDBOX_CSP, instance_path,
    instance_url, is_allowed_navigation, parse_height_ipc,
};
use rune::{Color, El, NativeView, Tx, Waker, col, el, row, text};
use uuid::Uuid;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::http::{Response, StatusCode, header};
use wry::{BackgroundThrottlingPolicy, NewWindowResponse, PermissionResponse, Rect, WebView};

use super::interactive_chart::{Charts, Graphic, button, expand_button};
use crate::actions::{Action, NativeAction};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// Maximum number of live sandboxed WebView sessions kept across recent chat messages.
const MAX_LIVE_SESSIONS: usize = 8;
/// Maximum poll ticks spent waiting for a newly mounted `NativeView` to attach to an OS window
/// before assuming a headless/unbacked runtime (reset whenever layout or visibility changes).
const MAX_ATTACH_RETRIES: u8 = 24;

/// Verified HTML visualization document paired with its canonical workspace file path.
#[derive(Clone, Debug)]
pub(super) struct HtmlArtifact {
    pub doc: HtmlDocument,
    pub path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlatformStatus {
    Ready,
    Headless,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Bounds {
    w: f32,
    h: f32,
}

impl Bounds {
    fn valid(self) -> bool {
        self.w.is_finite() && self.h.is_finite() && self.w >= 2.0 && self.h >= 2.0
    }

    fn differs(self, other: Self) -> bool {
        (self.w - other.w).abs() >= 1.0 || (self.h - other.h).abs() >= 1.0
    }
}

struct Session {
    // Drop the child WebView BEFORE Rune tears down its parent NativeView container.
    webview: Option<WebView>,
    slot: NativeView,
    artifact: Arc<HtmlArtifact>,
    dark: bool,
    bg_rgba: (u8, u8, u8, u8),
    applied_dark: bool,
    applied_bg_rgba: (u8, u8, u8, u8),
    wake: Option<Waker>,
    height: u32,
    pending_height: Arc<AtomicU32>,
    layout_bounds: Option<Bounds>,
    applied_bounds: Option<Bounds>,
    visible: bool,
    applied_visible: bool,
    zoom: i32,
    applied_zoom: i32,
    attach_retries: u8,
    status: PlatformStatus,
    error: Option<String>,
    needs_attach: bool,
    needs_reload: bool,
}

impl Session {
    fn new(artifact: Arc<HtmlArtifact>, dark: bool, bg: Color, wake: Option<Waker>) -> Self {
        let initial_height = artifact.doc.initial_height.clamp(MIN_HEIGHT, MAX_HEIGHT);
        let bg_rgba = color_to_srgb_rgba(bg);
        Self {
            webview: None,
            slot: NativeView::new(),
            artifact,
            dark,
            bg_rgba,
            applied_dark: dark,
            applied_bg_rgba: bg_rgba,
            wake,
            height: initial_height,
            pending_height: Arc::new(AtomicU32::new(0)),
            layout_bounds: None,
            applied_bounds: None,
            visible: true,
            applied_visible: true,
            zoom: 100,
            applied_zoom: 100,
            attach_retries: 0,
            status: PlatformStatus::Ready,
            error: None,
            needs_attach: true,
            needs_reload: false,
        }
    }

    fn request_reload(&mut self) {
        self.error = None;
        self.attach_retries = 0;
        self.pending_height.store(0, Ordering::Relaxed);
        self.height = self
            .artifact
            .doc
            .initial_height
            .clamp(MIN_HEIGHT, MAX_HEIGHT);
        if self.webview.is_some() {
            self.needs_reload = true;
        } else {
            self.needs_attach = true;
        }
    }

    fn set_desired_theme(&mut self, dark: bool, bg: Color) {
        self.dark = dark;
        self.bg_rgba = color_to_srgb_rgba(bg);
    }

    fn poll(&mut self, is_expanded: bool, tx: &mut Tx) -> (bool, bool) {
        let mut changed = false;

        // Apply any height reported by the embedded document (only when inline; expanded fills
        // the modal viewport).
        let reported = self.pending_height.swap(0, Ordering::AcqRel);
        if !is_expanded && reported != 0 {
            let clamped = reported.clamp(MIN_HEIGHT, MAX_HEIGHT);
            if clamped.abs_diff(self.height) > 2 {
                self.height = clamped;
                changed = true;
            }
        }

        // Wait until Rune has attached `slot` to a real OS window before constructing a WebView.
        if self.webview.is_none() && self.needs_attach && self.error.is_none() {
            if self.slot.in_window() {
                let bounds = self.layout_bounds.filter(|b| b.valid()).unwrap_or(Bounds {
                    w: 640.0,
                    h: self.height as f32,
                });
                match build_sandboxed_webview(
                    &self.slot,
                    &self.artifact.doc,
                    self.dark,
                    self.bg_rgba,
                    bounds,
                    self.visible,
                    self.pending_height.clone(),
                    self.wake.clone(),
                ) {
                    Ok(webview) => {
                        self.slot.set_occupied(true);
                        self.applied_bounds = Some(bounds);
                        self.applied_visible = self.visible;
                        self.applied_zoom = 100;
                        self.webview = Some(webview);
                        self.needs_attach = false;
                        self.status = PlatformStatus::Ready;
                        changed = true;
                    }
                    Err(err) => {
                        self.needs_attach = false;
                        self.status = PlatformStatus::Unavailable;
                        self.error = Some(err);
                        changed = true;
                    }
                }
            } else if self.visible && self.attach_retries < MAX_ATTACH_RETRIES {
                self.attach_retries += 1;
                tx.wake_after(Duration::from_millis(16));
            } else if self.attach_retries >= MAX_ATTACH_RETRIES
                && self.status == PlatformStatus::Ready
            {
                self.status = PlatformStatus::Headless;
                self.needs_attach = false;
                changed = true;
            }
        }

        if let Some(webview) = &self.webview {
            if self.applied_bg_rgba != self.bg_rgba {
                self.applied_bg_rgba = self.bg_rgba;
                let _ = webview.set_background_color(self.bg_rgba);
            }
            if self.applied_dark != self.dark {
                self.applied_dark = self.dark;
                let script = if self.dark {
                    "window.__coworkSetTheme && window.__coworkSetTheme(true);"
                } else {
                    "window.__coworkSetTheme && window.__coworkSetTheme(false);"
                };
                let _ = webview.evaluate_script(script);
            }
            if self.needs_reload {
                self.needs_reload = false;
                let _ = webview.reload();
            }
            if self.applied_visible != self.visible {
                self.applied_visible = self.visible;
                let _ = webview.set_visible(self.visible);
            }
            let target_zoom = if is_expanded { self.zoom } else { 100 };
            if self.applied_zoom != target_zoom {
                self.applied_zoom = target_zoom;
                let _ = webview.zoom(f64::from(target_zoom) / 100.0);
            }
            // Only call `set_bounds` while the slot is attached to a live window: on macOS,
            // `wry` queries `self.webview.window()` inside `set_bounds`.
            if self.slot.in_window()
                && let Some(bounds) = self.layout_bounds.filter(|b| b.valid())
                && self.applied_bounds.is_none_or(|prev| prev.differs(bounds))
            {
                let rect = Rect {
                    position: LogicalPosition::new(0.0, 0.0).into(),
                    size: LogicalSize::new(f64::from(bounds.w), f64::from(bounds.h)).into(),
                };
                if webview.set_bounds(rect).is_ok() {
                    self.applied_bounds = Some(bounds);
                }
            }
        }

        let needs_linux_pump = self.webview.is_some() && self.visible;
        (changed, needs_linux_pump)
    }
}

#[derive(Default)]
struct Store {
    sessions: VecDeque<(String, Session)>,
    expanded_key: Option<String>,
}

#[derive(Clone, Default)]
pub(super) struct HtmlViews(Rc<RefCell<Store>>);

impl HtmlViews {
    fn ensure(
        &self,
        key: &str,
        artifact: Arc<HtmlArtifact>,
        dark: bool,
        bg: Color,
        wake: Option<Waker>,
    ) {
        let mut store = self.0.borrow_mut();
        if let Some(pos) = store.sessions.iter().position(|(k, _)| k == key) {
            let mut entry = store.sessions.remove(pos).expect("located session");
            if entry.1.artifact.doc.id == artifact.doc.id {
                entry.1.wake = wake;
                entry.1.set_desired_theme(dark, bg);
                if entry.1.webview.is_none() && entry.1.error.is_none() {
                    entry.1.attach_retries = 0;
                    entry.1.needs_attach = true;
                }
                store.sessions.push_front(entry);
                return;
            }
        }
        let session = Session::new(artifact, dark, bg, wake);
        store.sessions.push_front((key.to_owned(), session));
        store.sessions.truncate(MAX_LIVE_SESSIONS);
    }

    fn update(&self, key: &str, edit: impl FnOnce(&mut Session)) {
        if let Some((_, session)) = self
            .0
            .borrow_mut()
            .sessions
            .iter_mut()
            .find(|(k, _)| k == key)
        {
            edit(session);
        }
    }

    pub(super) fn set_expanded(&self, key: Option<String>) -> bool {
        let mut store = self.0.borrow_mut();
        if store.expanded_key == key {
            return false;
        }
        store.expanded_key = key;
        true
    }

    pub(super) fn set_zoom(&self, key: &str, zoom: i32) {
        self.update(key, |s| s.zoom = zoom);
    }

    pub(super) fn poll(&self, now: f64, expanded_key: Option<&str>, tx: &mut Tx) -> bool {
        let _ = now;
        let mut store = self.0.borrow_mut();
        let mut changed = false;
        let next_expanded = expanded_key.map(str::to_owned);
        if store.expanded_key != next_expanded {
            store.expanded_key = next_expanded;
            changed = true;
        }
        let active_expanded = store.expanded_key.clone();
        let mut pump_linux = false;
        for (key, session) in &mut store.sessions {
            let is_expanded = active_expanded.as_deref() == Some(key.as_str());
            let (c, p) = session.poll(is_expanded, tx);
            changed |= c;
            pump_linux |= p;
        }
        drop(store);
        #[cfg(target_os = "linux")]
        if pump_linux {
            pump_gtk_events(tx);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = pump_linux;
        changed
    }
}

pub(super) fn view(
    t: &ThemeTokens,
    artifact: Arc<HtmlArtifact>,
    key: &str,
    ui: &Charts,
    expanded_size: Option<[f32; 2]>,
) -> El {
    let expanded = expanded_size.is_some();
    let surface_bg = t.card_bg;
    let mut store = ui.html.0.borrow_mut();
    let is_expanded_elsewhere = !expanded && store.expanded_key.as_deref() == Some(key);
    if let Some((_, session)) = store.sessions.iter_mut().find(|(k, _)| k == key) {
        session.set_desired_theme(t.dark, surface_bg);
    }
    let session = store
        .sessions
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, s)| s);
    let height = session
        .map(|s| s.height)
        .unwrap_or(artifact.doc.initial_height);
    let slot = session.map(|s| s.slot.clone());
    let has_webview = session.is_some_and(|s| s.webview.is_some());
    let error = session.and_then(|s| s.error.clone());
    let status = session.map(|s| s.status).unwrap_or(PlatformStatus::Ready);
    drop(store);

    let mut header = row().w_full().gap(4.0).items_center().child(
        text(artifact.doc.title.clone())
            .font(t.title_sm)
            .color(t.text_base)
            .grow(1.0)
            .min_w(0.0)
            .truncate()
            .role("heading"),
    );

    let reload_key = key.to_owned();
    let reload_label = format!("Reload {}", artifact.doc.title);
    header = header.child(
        button(t, &reload_label, false)
            .help("Reload visualization")
            .child(text("Reload").font(t.ui_small).color(t.text_muted))
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.chat_ui
                    .charts
                    .html
                    .update(&reload_key, Session::request_reload);
                s.chat_ui.charts.revision = s.chat_ui.charts.revision.wrapping_add(1);
                tx.wake_after(Duration::ZERO);
            }),
    );

    let open_path = artifact.path.to_string_lossy().into_owned();
    let open_label = format!("Open {} in browser", artifact.doc.title);
    header = header.child(
        button(t, &open_label, false)
            .help("Open HTML file in default browser")
            .child(text("Open").font(t.ui_small).color(t.text_muted))
            .on_press(move |s: &mut AppState| {
                s.dispatch(Action::Native(NativeAction::OpenInDefaultApp(
                    open_path.clone(),
                )));
            }),
    );

    if !expanded {
        header = header.child(expand_button(t, key, Graphic::Html(artifact.clone())));
    }

    let body = if is_expanded_elsewhere {
        col()
            .w_full()
            .h(height as f32)
            .center()
            .radius(layout::RADIUS_LG)
            .fill(t.fill_soft)
            .border(1.0, t.border_muted)
            .child(
                text("Viewing expanded")
                    .font(t.ui_small)
                    .color(t.text_muted),
            )
    } else if let Some(reason) = error {
        fallback_card(t, &artifact, &reason, expanded_size)
    } else {
        let mount_key = key.to_owned();
        let mount_artifact = artifact.clone();
        let vis_key = key.to_owned();
        let layout_key = key.to_owned();
        let dark = t.dark;

        let mut host = el()
            .key(format!("{key}:html-host:{expanded}"))
            .w_full()
            .min_w(0.0)
            .radius(layout::RADIUS_LG)
            .clip_rounded(layout::RADIUS_LG)
            .fill(surface_bg)
            .border(1.0, t.border_muted)
            .role("region")
            .label(format!("{} · HTML visualization", artifact.doc.title))
            .on_mount(move |s: &mut AppState, tx: &mut Tx| {
                s.chat_ui.charts.html.ensure(
                    &mount_key,
                    mount_artifact.clone(),
                    dark,
                    surface_bg,
                    s.services.poll_waker.clone(),
                );
                s.chat_ui.charts.revision = s.chat_ui.charts.revision.wrapping_add(1);
                tx.wake_after(Duration::ZERO);
            })
            .on_visible(move |s: &mut AppState, visible, tx: &mut Tx| {
                s.chat_ui.charts.html.update(&vis_key, |session| {
                    session.visible = visible;
                    if visible && session.webview.is_none() && session.error.is_none() {
                        session.attach_retries = 0;
                        session.needs_attach = true;
                        tx.wake_after(Duration::ZERO);
                    }
                });
                tx.live_only();
            })
            .on_layout_tx(move |s: &mut AppState, rect: [f32; 4], tx: &mut Tx| {
                let scale = s.ui_scale.max(0.25);
                let bounds = Bounds {
                    w: rect[2] * scale,
                    h: rect[3] * scale,
                };
                if bounds.valid() {
                    s.chat_ui.charts.html.update(&layout_key, |session| {
                        let resized = session.layout_bounds.is_none_or(|p| p.differs(bounds));
                        session.layout_bounds = Some(bounds);
                        if session.webview.is_none() && session.error.is_none() {
                            session.attach_retries = 0;
                            session.needs_attach = true;
                        }
                        if resized {
                            tx.wake_after(Duration::ZERO);
                        }
                    });
                }
                tx.live_only();
            });

        if let Some([w, h]) = expanded_size {
            host = host.size(w, h);
        } else {
            host = host.h(height as f32);
        }

        if let Some(slot) = slot {
            host = host.native_view(&slot);
        }

        if !has_webview {
            let note = if status == PlatformStatus::Headless {
                "Interactive HTML preview requires a desktop window. Use Open to view in your browser."
            } else {
                "Loading visualization…"
            };
            host = host.center().child(
                text(note)
                    .font(t.ui_small)
                    .color(t.text_muted)
                    .wrap()
                    .px(layout::SPACE_LG),
            );
        }

        host
    };

    col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .py(8.0)
        .child(header)
        .child(body)
        .transition(rune::Transition::none())
        .instant_changes()
}

fn fallback_card(
    t: &ThemeTokens,
    artifact: &HtmlArtifact,
    reason: &str,
    expanded_size: Option<[f32; 2]>,
) -> El {
    let open_path = artifact.path.to_string_lossy().into_owned();
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .center()
        .gap(layout::SPACE_SM)
        .padding(layout::SPACE_LG)
        .radius(layout::RADIUS_LG)
        .fill(t.fill_soft)
        .border(1.0, t.border_muted)
        .child(
            text(reason.to_owned())
                .font(t.ui_small)
                .color(t.text_muted)
                .wrap(),
        )
        .child(
            button(t, "Open in browser", true)
                .child(text("Open in browser").font(t.ui_small).color(t.accent))
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Native(NativeAction::OpenInDefaultApp(
                        open_path.clone(),
                    )));
                }),
        );
    if let Some([w, h]) = expanded_size {
        card = card.size(w, h);
    } else {
        card = card.min_h(160.0);
    }
    card
}

#[allow(clippy::too_many_arguments)]
fn build_sandboxed_webview(
    slot: &NativeView,
    doc: &HtmlDocument,
    dark: bool,
    bg_rgba: (u8, u8, u8, u8),
    bounds: Bounds,
    visible: bool,
    pending_height: Arc<AtomicU32>,
    wake: Option<Waker>,
) -> Result<WebView, String> {
    #[cfg(target_os = "linux")]
    ensure_linux_x11_gtk(slot)?;

    let token = Uuid::new_v4().simple().to_string();
    let url = instance_url(&token);
    let expected_path = instance_path(&token);
    let nav_token = token;
    let html_bytes: Arc<Vec<u8>> = Arc::new(doc.html.as_bytes().to_vec());
    let init_script = build_init_script(dark, doc.initial_height, doc.explicit_height);

    #[cfg(target_os = "windows")]
    let mut web_context = windows_web_context();

    #[cfg(target_os = "windows")]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        wry::WebViewBuilder::new_with_web_context(&mut web_context).with_https_scheme(true)
    };

    #[cfg(not(target_os = "windows"))]
    let builder = wry::WebViewBuilder::new();

    builder
        .with_incognito(true)
        .with_focused(false)
        .with_visible(visible)
        .with_autoplay(false)
        .with_clipboard(false)
        .with_back_forward_navigation_gestures(false)
        .with_hotkeys_zoom(false)
        .with_general_autofill_enabled(false)
        .with_devtools(cfg!(debug_assertions))
        .with_background_color(bg_rgba)
        .with_background_throttling(BackgroundThrottlingPolicy::Throttle)
        .with_bounds(Rect {
            position: LogicalPosition::new(0.0, 0.0).into(),
            size: LogicalSize::new(f64::from(bounds.w), f64::from(bounds.h)).into(),
        })
        .with_custom_protocol(CUSTOM_PROTOCOL_SCHEME.to_owned(), move |_id, request| {
            if request.method() == "GET" && request.uri().path() == expected_path {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                    .header(header::CONTENT_SECURITY_POLICY, SANDBOX_CSP)
                    .header(header::CACHE_CONTROL, "no-store")
                    .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                    .header(header::REFERRER_POLICY, "no-referrer")
                    .body(Cow::Owned((*html_bytes).clone()))
                    .expect("valid visualization response")
            } else {
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .body(Cow::Borrowed(&b"Not found"[..]))
                    .expect("valid 404 response")
            }
        })
        .with_navigation_handler(move |target| {
            is_allowed_navigation(&target, &nav_token, cfg!(target_os = "windows"))
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_drag_drop_handler(|_| true)
        .with_initialization_script_for_main_only(init_script, true)
        .with_ipc_handler(move |request| {
            if let Some(height) = parse_height_ipc(request.body()) {
                pending_height.store(height, Ordering::Release);
                if let Some(wake) = &wake {
                    wake();
                }
            }
        })
        .with_url(url)
        .build_as_child(slot)
        .map_err(|err| {
            format!("Inline HTML preview unavailable ({err}). Open in your browser to view.")
        })
}

fn build_init_script(dark: bool, initial_height: u32, explicit_height: bool) -> String {
    format!(
        r#"(function () {{
  var dark = {dark};
  var explicit = {explicit_height};
  var initial = {initial_height};
  var minH = {MIN_HEIGHT};
  var maxH = {MAX_HEIGHT};
  var managedScheme = false;
  function applyTheme(isDark) {{
    var root = document.documentElement;
    if (!root) return;
    root.dataset.theme = isDark ? "dark" : "light";
    if (!root.style.colorScheme || managedScheme) {{
      root.style.colorScheme = isDark ? "dark" : "light";
      managedScheme = true;
    }}
  }}
  applyTheme(dark);
  window.__coworkSetTheme = function (isDark) {{
    applyTheme(!!isDark);
    try {{
      window.dispatchEvent(new CustomEvent("cowork:theme", {{ detail: {{ dark: !!isDark }} }}));
    }} catch (_) {{}}
  }};
  function post(msg) {{
    try {{
      if (window.ipc && typeof window.ipc.postMessage === "function") {{
        window.ipc.postMessage(msg);
      }}
    }} catch (_) {{}}
  }}
  var lastSent = 0;
  var prevExcess = -1;
  var excessStreak = 0;
  var locked = false;
  var raf = 0;
  function measure() {{
    raf = 0;
    if (locked || !document.body) return;
    var root = document.documentElement;
    var vh = window.innerHeight || 0;
    var bodyStyle = getComputedStyle(document.body);
    var rootStyle = getComputedStyle(root);
    var padBottom = (parseFloat(bodyStyle.paddingBottom) || 0) + (parseFloat(rootStyle.paddingBottom) || 0);
    var maxBottom = 0;
    var children = document.body.children;
    for (var i = 0; i < children.length; i++) {{
      var el = children[i];
      if (el.tagName === "SCRIPT" || el.tagName === "STYLE" || el.tagName === "LINK") continue;
      var st = getComputedStyle(el);
      if (st.display === "none") continue;
      var r = el.getBoundingClientRect();
      var mb = parseFloat(st.marginBottom) || 0;
      if (r.height > 0 || el.scrollHeight > 0) {{
        var bottom = r.top + window.scrollY + Math.max(r.height, el.scrollHeight) + mb;
        if (bottom > maxBottom) maxBottom = bottom;
      }}
    }}
    var h = Math.ceil(maxBottom + padBottom);
    if (h <= 0) {{
      h = Math.ceil(Math.max(document.body.scrollHeight || 0, root.scrollHeight || 0));
    }}
    if (explicit && lastSent === 0 && h <= initial) {{
      lastSent = initial;
      return;
    }}
    if (vh > 0 && h > vh) {{
      var excess = h - vh;
      if (prevExcess >= 0 && Math.abs(excess - prevExcess) <= 4) {{
        excessStreak++;
        if (excessStreak >= 2) {{
          locked = true;
          return;
        }}
      }} else {{
        excessStreak = 0;
      }}
      prevExcess = excess;
    }} else {{
      prevExcess = -1;
      excessStreak = 0;
    }}
    h = Math.max(minH, Math.min(maxH, h));
    if (Math.abs(h - lastSent) > 2) {{
      lastSent = h;
      post(JSON.stringify({{ height: h }}));
    }}
  }}
  function schedule() {{
    if (!raf && !locked) raf = requestAnimationFrame(measure);
  }}
  function start() {{
    if (!document.body) return;
    if (typeof ResizeObserver === "function") {{
      new ResizeObserver(schedule).observe(document.body);
    }}
    if (typeof MutationObserver === "function") {{
      new MutationObserver(schedule).observe(document.body, {{
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ["style", "class", "hidden"]
      }});
    }}
    schedule();
    setTimeout(schedule, 80);
    setTimeout(schedule, 300);
  }}
  if (document.readyState === "loading") {{
    document.addEventListener("DOMContentLoaded", start, {{ once: true }});
  }} else {{
    start();
  }}
  window.addEventListener("load", schedule, {{ once: true }});
}})();"#
    )
}

fn color_to_srgb_rgba(c: Color) -> (u8, u8, u8, u8) {
    let channel = |v: f32| -> u8 {
        let v = v.clamp(0.0, 1.0);
        let s = if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (s.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    (channel(c.r), channel(c.g), channel(c.b), 255)
}

#[cfg(target_os = "windows")]
fn windows_web_context() -> wry::WebContext {
    let dir = dirs::cache_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("cowork")
        .join("webview2-visualizations");
    wry::WebContext::new(Some(dir))
}

#[cfg(target_os = "linux")]
fn ensure_linux_x11_gtk(slot: &NativeView) -> Result<(), String> {
    use gtk::gdk;
    use gtk::glib::object::Cast;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = slot
        .window_handle()
        .map_err(|_| "Inline HTML preview unavailable: window handle is not ready.".to_owned())?;
    match handle.as_raw() {
        RawWindowHandle::Xlib(_) => {}
        RawWindowHandle::Wayland(_) => {
            return Err(
                "Inline WebView embedding is not yet supported on Linux Wayland. Open in your browser to view this visualization."
                    .to_owned(),
            );
        }
        _ => {
            return Err(
                "Inline HTML preview is unavailable for this display backend. Open in your browser to view."
                    .to_owned(),
            );
        }
    }

    if !gtk::is_initialized() {
        // Guard against GTK picking a Wayland display when Rune is running under XWayland/X11,
        // which would cause `wry`'s X11 downcast to fail.
        gdk::set_allowed_backends("x11");
        gtk::init().map_err(|err| {
            format!("Inline HTML preview unavailable (GTK init failed: {err}). Open in your browser to view.")
        })?;
    }

    let display = gdk::Display::default().ok_or_else(|| {
        "Inline HTML preview unavailable (no X11 display for WebKitGTK). Open in your browser to view."
            .to_owned()
    })?;
    if display.downcast_ref::<gdkx11::X11Display>().is_none() {
        return Err(
            "Inline HTML preview requires an X11 GTK display. Open in your browser to view."
                .to_owned(),
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn pump_gtk_events(tx: &mut Tx) {
    if !gtk::is_initialized() {
        return;
    }
    let mut processed = 0usize;
    while processed < 64 && gtk::events_pending() {
        gtk::main_iteration_do(false);
        processed += 1;
    }
    tx.wake_after(Duration::from_millis(16));
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Runtime};
    use sha2::{Digest, Sha256};
    use std::fs;

    fn settle(rt: &mut Runtime<AppState>, frames: usize) {
        for _ in 0..frames {
            rt.frame(1.0 / 60.0);
        }
    }

    fn find_rect(rt: &Runtime<AppState>, label: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.label.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("missing element labeled {label:?}"))
            .rect
    }

    fn click(rt: &mut Runtime<AppState>, [x, y, w, h]: [f32; 4]) {
        let (cx, cy) = (x + w * 0.5, y + h * 0.5);
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        settle(rt, 6);
    }

    #[test]
    fn html_visualization_mounts_native_view_expands_and_opens_in_browser() {
        let dir = tempfile::tempdir().unwrap();
        let doc = cowork_visualization::prepare_document(
            r#"<div class="box">Interactive HTML</div><script>window.ok = true;</script>"#,
            Some("Interactive Demo"),
            Some(360),
        )
        .unwrap();
        let id = hex::encode(Sha256::digest(doc.as_bytes()));
        let path = dir.path().join(HtmlDocument::path(&id).unwrap());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, doc.as_bytes()).unwrap();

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
                "html-viz",
                crate::state::FeedMessageRole::Assistant,
                &format!("[## visualization {id}]"),
                1,
            )]);

        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 970.0), Env::new(false, 1.0));
        rt.on_key = Some(crate::handle_key);
        rt.poll = Some(crate::poll_app);
        settle(&mut rt, 6);

        let host_rect = find_rect(&rt, "Interactive Demo · HTML visualization");
        assert!(
            host_rect[2] > 200.0 && (host_rect[3] - 360.0).abs() < 2.0,
            "{host_rect:?}"
        );
        assert_eq!(rt.native_views().len(), 1);
        let inline_view_id = rt.native_views()[0].view_id;

        // Open button dispatches OpenInDefaultApp for the verified workspace HTML path.
        let open_btn = find_rect(&rt, "Open Interactive Demo in browser");
        click(&mut rt, open_btn);
        assert!(rt.state.services.emitted_native_commands.iter().any(|cmd| {
            matches!(
                cmd,
                crate::actions::NativeCommand::OpenInDefaultApp { path: p, confirmed: false }
                    if p.ends_with(&format!("{id}.html"))
            )
        }));

        // Expand reuses the exact same NativeView slot at full modal size.
        let expand_btn = find_rect(&rt, "Expand visualization");
        click(&mut rt, expand_btn);
        assert!(rt.state.chat_ui.image_viewer.is_open());
        assert_eq!(rt.native_views().len(), 1);
        assert_eq!(rt.native_views()[0].view_id, inline_view_id);
        let expanded_rect = find_rect(&rt, "Interactive Demo · HTML visualization");
        assert!(
            expanded_rect[2] > host_rect[2],
            "{host_rect:?} -> {expanded_rect:?}"
        );
        assert!(
            expanded_rect[3] > host_rect[3],
            "{host_rect:?} -> {expanded_rect:?}"
        );

        // Close returns the slot back to the inline feed.
        rt.key(KeyEvent::from(Key::Escape));
        settle(&mut rt, 6);
        assert!(!rt.state.chat_ui.image_viewer.is_open());
        assert_eq!(rt.native_views().len(), 1);
        assert_eq!(rt.native_views()[0].view_id, inline_view_id);
    }

    #[test]
    fn linear_color_converts_to_srgb_bytes() {
        assert_eq!(color_to_srgb_rgba(Color::BLACK), (0, 0, 0, 255));
        assert_eq!(color_to_srgb_rgba(Color::WHITE), (255, 255, 255, 255));
    }
}
