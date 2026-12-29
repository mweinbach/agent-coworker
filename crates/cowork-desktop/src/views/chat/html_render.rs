//! Inline and fullscreen HTML render frames backed by Rune's [`NativeView`] (`WKWebView` on
//! macOS, `WebView2` on Windows, with an Open-in-browser fallback on other platforms).
//!
//! Each render is loaded from `cowork-server`'s `GET /cowork/html-render/<attachmentId>` endpoint
//! inside a tiny wrapper page's `<iframe sandbox="allow-scripts allow-forms">` (never
//! `allow-same-origin`) with a per-render scoped `renderToken` derived from `browser_access_token`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use cowork_config::html_render_scoped_token;
use cowork_protocol::html_render::{
    CONTAIN_SCROLL_FRAGMENT_KEY, HTML_RENDER_DEFAULT_MONO, HTML_RENDER_DEFAULT_SANS,
    HTML_RENDER_FULLSCREEN_PARAM, HTML_RENDER_ROUTE_PREFIX, HTML_RENDER_TOKEN_PARAM,
    HeightFollower, HtmlRenderRef, THEME_FRAGMENT_KEY, frame_height,
};
use rune::{Color, El, Key, KeyEvent, NativeView, Tx, Waker, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, image_zoom,
};
#[cfg(cowork_has_webview)]
use serde_json::Value;
use serde_json::json;
use std::sync::Mutex;

use crate::actions::NativeCommand;
use crate::state::{AppState, ServerLifecycleState};
use crate::theme::{ThemeTokens, contrast_ratio, layout, linear_to_srgb_channel};
use crate::views::base;

use super::markdown::is_allowed_external_url;

#[cfg(cowork_has_webview)]
const MAX_MOUNTED_VIEWS: usize = 20;
#[cfg(cowork_has_webview)]
const MAX_EVENT_INBOX_LEN: usize = 256;
const MAX_CACHED_HEIGHTS: usize = 200;
const CHAT_COLUMN_WIDTH: f32 = 768.0;
const FULLSCREEN_KEY: &str = "__fullscreen__";

/// Action emitted by an embedded HTML render frame and handled during `poll_app`.
#[derive(Debug, Clone)]
pub(crate) enum HtmlRenderAction {
    OpenLink(String),
    OpenImage {
        src: String,
        alt: String,
    },
    Expand {
        key: String,
        attachment_id: String,
        title: String,
        workspace_id: Option<String>,
    },
    Zoom(i32),
    CloseFullscreen,
}

#[cfg_attr(not(cowork_has_webview), allow(dead_code))]
#[derive(Debug, Clone)]
enum BridgeEvent {
    Loaded,
    Error,
    Size(f32),
    OpenLink(String),
    OpenImage { src: String, alt: String },
    Expand,
    Zoom(i32),
    Escape,
}

struct EventInbox {
    queue: Mutex<Vec<(String, BridgeEvent)>>,
    waker: Mutex<Option<Waker>>,
}

impl EventInbox {
    fn new() -> Self {
        Self {
            queue: Mutex::new(Vec::new()),
            waker: Mutex::new(None),
        }
    }

    fn set_notify(&self, waker: Option<&Waker>) {
        if let Some(w) = waker
            && let Ok(mut g) = self.waker.lock()
        {
            *g = Some(w.clone());
        }
    }

    #[cfg(cowork_has_webview)]
    fn push(&self, entry_key: String, ev: BridgeEvent) {
        let should_wake = {
            let Ok(mut q) = self.queue.lock() else {
                return;
            };
            if let BridgeEvent::Size(next_height) = ev
                && let Some((_, BridgeEvent::Size(height))) = q
                    .iter_mut()
                    .rev()
                    .find(|(k, e)| k == &entry_key && matches!(e, BridgeEvent::Size(_)))
            {
                *height = next_height;
                false
            } else if q.len() >= MAX_EVENT_INBOX_LEN {
                let is_critical = |e: &BridgeEvent| {
                    matches!(
                        e,
                        BridgeEvent::Loaded | BridgeEvent::Error | BridgeEvent::Escape
                    )
                };
                if is_critical(&ev)
                    && let Some(drop_idx) = q.iter().position(|(_, e)| !is_critical(e))
                {
                    q.remove(drop_idx);
                    q.push((entry_key, ev));
                    true
                } else {
                    false
                }
            } else {
                q.push((entry_key, ev));
                true
            }
        };
        if !should_wake {
            return;
        }
        let wake = self.waker.lock().ok().and_then(|w| w.clone());
        if let Some(wake) = wake {
            wake();
        }
    }

    fn drain(&self) -> Vec<(String, BridgeEvent)> {
        self.queue
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}

#[cfg(cowork_has_webview)]
fn parse_bridge_value(val: &Value) -> Option<BridgeEvent> {
    let kind = val.get("type").and_then(Value::as_str)?;
    match kind {
        "loaded" => Some(BridgeEvent::Loaded),
        "error" => Some(BridgeEvent::Error),
        "size" => {
            let h = val.get("height").and_then(Value::as_f64)?;
            (h.is_finite() && h > 0.0).then_some(BridgeEvent::Size(h as f32))
        }
        "openLink" => {
            let url = val.get("url").and_then(Value::as_str)?;
            Some(BridgeEvent::OpenLink(url.to_owned()))
        }
        "openImage" => {
            let src = val.get("src").and_then(Value::as_str)?;
            let alt = val
                .get("alt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            Some(BridgeEvent::OpenImage {
                src: src.to_owned(),
                alt,
            })
        }
        "expand" => Some(BridgeEvent::Expand),
        "zoom" => {
            let delta = val.get("delta").and_then(Value::as_i64).unwrap_or(0) as i32;
            Some(BridgeEvent::Zoom(delta))
        }
        "escape" => Some(BridgeEvent::Escape),
        _ => None,
    }
}

#[cfg(cowork_has_wkwebview)]
struct CallbackCtx {
    entry_key: String,
    inbox: Arc<EventInbox>,
}

#[cfg(cowork_has_wkwebview)]
mod macos {
    use super::*;
    use rune::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::{CStr, CString, c_void};
    use std::os::raw::c_char;

    type EventFn = extern "C" fn(userdata: *mut c_void, json_utf8: *const c_char);
    type FreeFn = extern "C" fn(userdata: *mut c_void);

    unsafe extern "C" {
        fn cowork_html_view_create(
            parent_ns_view: *mut c_void,
            iframe_url_utf8: *const c_char,
            base_url_utf8: *const c_char,
            title_utf8: *const c_char,
            bg_css_utf8: *const c_char,
            theme_json_utf8: *const c_char,
            contain_scroll: bool,
            initial_zoom: f64,
            bottom_corner_radius: f64,
            userdata: *mut c_void,
            on_event: EventFn,
        ) -> *mut c_void;
        fn cowork_html_view_set_theme(
            handle: *mut c_void,
            theme_json_utf8: *const c_char,
            bg_css_utf8: *const c_char,
        );
        fn cowork_html_view_set_zoom(handle: *mut c_void, zoom: f64);
        fn cowork_html_view_set_url(
            handle: *mut c_void,
            iframe_url_utf8: *const c_char,
            base_url_utf8: *const c_char,
        );
        fn cowork_html_view_destroy(
            handle: *mut c_void,
            userdata: *mut c_void,
            free_userdata: FreeFn,
        );
    }

    extern "C" fn on_bridge_event(userdata: *mut c_void, json_utf8: *const c_char) {
        if userdata.is_null() || json_utf8.is_null() {
            return;
        }
        // SAFETY: `userdata` is an `Arc<CallbackCtx>` kept alive until `free_callback_ctx` runs
        // inside `cowork_html_view_destroy` on the main thread after teardown clears `onEvent`.
        let ctx = unsafe { &*(userdata as *const CallbackCtx) };
        let Ok(raw) = unsafe { CStr::from_ptr(json_utf8) }.to_str() else {
            return;
        };
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        let Some(ev) = parse_bridge_value(&val) else {
            return;
        };
        ctx.inbox.push(ctx.entry_key.clone(), ev);
    }

    extern "C" fn free_callback_ctx(userdata: *mut c_void) {
        if !userdata.is_null() {
            // SAFETY: Matches `Arc::into_raw` in `PlatformWebView::create`.
            unsafe {
                drop(Arc::from_raw(userdata as *const CallbackCtx));
            }
        }
    }

    pub(super) struct PlatformWebView {
        handle: *mut c_void,
        ctx_ptr: *mut c_void,
    }

    impl PlatformWebView {
        #[allow(clippy::too_many_arguments)]
        pub(super) fn create(
            slot: &NativeView,
            iframe_url: &str,
            base_url: &str,
            title: &str,
            bg_css: &str,
            theme_json: &str,
            contain_scroll: bool,
            initial_zoom: f64,
            bottom_corner_radius: f64,
            entry_key: String,
            inbox: Arc<EventInbox>,
        ) -> Option<Self> {
            let wh = slot.window_handle().ok()?;
            let RawWindowHandle::AppKit(ak) = wh.as_raw() else {
                return None;
            };
            let parent = ak.ns_view.as_ptr();
            let c_iframe = CString::new(iframe_url).ok()?;
            let c_base = CString::new(base_url).ok()?;
            let c_title = CString::new(title).ok()?;
            let c_bg = CString::new(bg_css).ok()?;
            let c_theme = CString::new(theme_json).ok()?;
            let ctx = Arc::new(CallbackCtx { entry_key, inbox });
            let ctx_ptr = Arc::into_raw(ctx) as *mut c_void;
            // SAFETY: `parent` is a valid `NSView*` obtained from `slot.window_handle()`.
            // If creation returns null (e.g. off main thread), reclaim `ctx_ptr` immediately.
            let handle = unsafe {
                cowork_html_view_create(
                    parent,
                    c_iframe.as_ptr(),
                    c_base.as_ptr(),
                    c_title.as_ptr(),
                    c_bg.as_ptr(),
                    c_theme.as_ptr(),
                    contain_scroll,
                    initial_zoom,
                    bottom_corner_radius,
                    ctx_ptr,
                    on_bridge_event,
                )
            };
            if handle.is_null() {
                free_callback_ctx(ctx_ptr);
                return None;
            }
            slot.set_occupied(true);
            Some(Self { handle, ctx_ptr })
        }

        pub(super) fn set_theme(&self, theme_json: &str, bg_css: &str) {
            let (Ok(c_t), Ok(c_b)) = (CString::new(theme_json), CString::new(bg_css)) else {
                return;
            };
            unsafe { cowork_html_view_set_theme(self.handle, c_t.as_ptr(), c_b.as_ptr()) };
        }

        pub(super) fn set_zoom(&self, zoom: f64) {
            unsafe { cowork_html_view_set_zoom(self.handle, zoom) };
        }

        pub(super) fn set_url(&self, iframe_url: &str, base_url: &str) {
            let (Ok(c_u), Ok(c_b)) = (CString::new(iframe_url), CString::new(base_url)) else {
                return;
            };
            unsafe { cowork_html_view_set_url(self.handle, c_u.as_ptr(), c_b.as_ptr()) };
        }
    }

    impl Drop for PlatformWebView {
        fn drop(&mut self) {
            unsafe { cowork_html_view_destroy(self.handle, self.ctx_ptr, free_callback_ctx) };
            self.handle = std::ptr::null_mut();
            self.ctx_ptr = std::ptr::null_mut();
        }
    }
}

#[cfg(target_os = "windows")]
mod windows;

#[cfg(not(cowork_has_webview))]
struct PlatformWebView;

#[cfg(cowork_has_wkwebview)]
use macos::PlatformWebView;

#[cfg(target_os = "windows")]
use windows::PlatformWebView;

/// Notifies the Windows WebView2 host after each frame so active inline embed moves/resizes wait
/// for DWM composition before Rune queues a second swap-chain frame ahead of it.
#[cfg(target_os = "windows")]
pub(crate) fn on_frame_encoded(drawn: bool) {
    windows::on_frame_encoded(drawn);
}

#[cfg_attr(not(cowork_has_webview), allow(dead_code))]
struct FrameEntry {
    slot: NativeView,
    native: Option<PlatformWebView>,
    attachment_id: String,
    title: String,
    workspace_id: Option<String>,
    route_key: String,
    theme_sig: u64,
    follower: HeightFollower,
    content_height: Option<f32>,
    loaded: bool,
    failed: bool,
    unavailable: bool,
    last_used: u64,
}

#[derive(Default)]
struct Store {
    entries: HashMap<String, FrameEntry>,
    measured_heights: VecDeque<(String, f32)>,
    fullscreen_height: Option<f32>,
    fullscreen_failed: bool,
    fullscreen_follower: HeightFollower,
    #[cfg(cowork_has_webview)]
    clock: u64,
}

impl Store {
    fn cached_height(&self, attachment_id: &str) -> Option<f32> {
        self.measured_heights
            .iter()
            .find(|(id, _)| id == attachment_id)
            .map(|(_, h)| *h)
    }

    fn record_height(&mut self, attachment_id: &str, height: f32) {
        if let Some(pos) = self
            .measured_heights
            .iter()
            .position(|(id, _)| id == attachment_id)
        {
            self.measured_heights.remove(pos);
        } else if self.measured_heights.len() >= MAX_CACHED_HEIGHTS {
            self.measured_heights.pop_back();
        }
        self.measured_heights
            .push_front((attachment_id.to_owned(), height));
    }

    #[cfg(cowork_has_webview)]
    fn evict_if_needed(&mut self, keep_key: &str) {
        while self.entries.len() > MAX_MOUNTED_VIEWS {
            let victim = self
                .entries
                .iter()
                .filter(|(k, _)| k.as_str() != keep_key)
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            let Some(victim) = victim else { break };
            self.entries.remove(&victim);
        }
    }
}

/// Ephemeral manager of mounted inline HTML render webviews and cached heights.
#[derive(Clone)]
pub(crate) struct HtmlRenders {
    pub(crate) revision: u64,
    store: Rc<RefCell<Store>>,
    inbox: Arc<EventInbox>,
}

impl Default for HtmlRenders {
    fn default() -> Self {
        Self {
            revision: 0,
            store: Rc::new(RefCell::new(Store::default())),
            inbox: Arc::new(EventInbox::new()),
        }
    }
}

impl HtmlRenders {
    /// Drains queued JS bridge events from mounted inline/fullscreen webviews.
    pub(crate) fn poll(
        &mut self,
        waker: Option<&Waker>,
        now_secs: f64,
        tx: &mut Tx,
    ) -> (bool, Vec<HtmlRenderAction>) {
        self.inbox.set_notify(waker);
        let events = self.inbox.drain();
        if events.is_empty() {
            return (false, Vec::new());
        }
        let mut changed = false;
        let mut actions = Vec::new();
        let mut store = self.store.borrow_mut();
        for (key, ev) in events {
            match ev {
                BridgeEvent::Loaded => {
                    if key == FULLSCREEN_KEY {
                        if store.fullscreen_failed {
                            store.fullscreen_failed = false;
                            changed = true;
                        }
                        continue;
                    }
                    if let Some(entry) = store.entries.get_mut(&key)
                        && (!entry.loaded || entry.failed)
                    {
                        entry.loaded = true;
                        entry.failed = false;
                        changed = true;
                    }
                }
                BridgeEvent::Error => {
                    if key == FULLSCREEN_KEY {
                        if !store.fullscreen_failed {
                            store.fullscreen_failed = true;
                            changed = true;
                        }
                        continue;
                    }
                    if let Some(entry) = store.entries.get_mut(&key)
                        && !entry.failed
                    {
                        entry.failed = true;
                        entry.native = None;
                        changed = true;
                    }
                }
                BridgeEvent::Size(reported) => {
                    if key == FULLSCREEN_KEY {
                        let next = store.fullscreen_follower.record(reported, now_secs);
                        if store
                            .fullscreen_height
                            .is_none_or(|prev| (prev - next).abs() >= 1.0)
                        {
                            store.fullscreen_height = Some(next);
                            changed = true;
                        }
                        continue;
                    }
                    let attachment_id = key
                        .rsplit_once(':')
                        .map(|(_, id)| id.to_owned())
                        .unwrap_or_default();
                    if let Some(entry) = store.entries.get_mut(&key) {
                        let next = entry.follower.record(reported, now_secs);
                        if entry
                            .content_height
                            .is_none_or(|prev| (prev - next).abs() >= 1.0)
                        {
                            entry.content_height = Some(next);
                            if !attachment_id.is_empty() {
                                store.record_height(&attachment_id, next);
                            }
                            changed = true;
                        }
                    }
                }
                BridgeEvent::OpenLink(url) => {
                    if is_http_or_https(&url) && is_allowed_external_url(&url) {
                        actions.push(HtmlRenderAction::OpenLink(url));
                    }
                }
                BridgeEvent::OpenImage { src, alt } => {
                    if is_http_or_https(&src) || src.to_ascii_lowercase().starts_with("data:image/")
                    {
                        actions.push(HtmlRenderAction::OpenImage { src, alt });
                    }
                }
                BridgeEvent::Expand => {
                    if let Some(entry) = store.entries.get(&key) {
                        actions.push(HtmlRenderAction::Expand {
                            key,
                            attachment_id: entry.attachment_id.clone(),
                            title: entry.title.clone(),
                            workspace_id: entry.workspace_id.clone(),
                        });
                    }
                }
                BridgeEvent::Zoom(delta) => {
                    if key == FULLSCREEN_KEY {
                        actions.push(HtmlRenderAction::Zoom(delta));
                    }
                }
                BridgeEvent::Escape => {
                    if key == FULLSCREEN_KEY {
                        actions.push(HtmlRenderAction::CloseFullscreen);
                    }
                }
            }
        }
        drop(store);
        if changed {
            self.revision = self.revision.wrapping_add(1);
            tx.wake_after(std::time::Duration::ZERO);
        }
        (changed, actions)
    }
}

impl HtmlRenders {
    /// Seeds the fullscreen sheet's initial content height from the inline entry so opening does
    /// not flash a mismatched height before the fullscreen iframe reports `size-changed`.
    pub(crate) fn seed_fullscreen_height(&self, entry_key: &str, attachment_id: &str) {
        let mut store = self.store.borrow_mut();
        let initial = store
            .entries
            .get(entry_key)
            .and_then(|e| e.content_height)
            .or_else(|| store.cached_height(attachment_id));
        store.fullscreen_height = initial;
        store.fullscreen_failed = false;
        store.fullscreen_follower = HeightFollower::default();
        if let Some(h) = initial {
            store.fullscreen_follower.record(h, 0.0);
        }
    }
}

/// Active fullscreen HTML render modal hosted inside [`super::image_preview::ImageViewer`].
pub(super) struct Expanded {
    pub(super) thread: String,
    pub(super) key: String,
    attachment_id: String,
    title: String,
    workspace_id: Option<String>,
    zoom: i32,
    #[cfg_attr(not(cowork_has_webview), allow(dead_code))]
    slot: NativeView,
    #[cfg_attr(not(cowork_has_webview), allow(dead_code))]
    native: RefCell<Option<PlatformWebView>>,
    #[cfg_attr(not(cowork_has_webview), allow(dead_code))]
    loaded_route: RefCell<String>,
    #[cfg_attr(not(cowork_has_webview), allow(dead_code))]
    theme_sig: Cell<u64>,
    #[cfg_attr(not(cowork_has_webview), allow(dead_code))]
    applied_zoom: Cell<i32>,
    #[cfg_attr(not(cowork_has_webview), allow(dead_code))]
    unavailable: Cell<bool>,
}

impl Expanded {
    pub(super) fn new(
        thread: String,
        key: String,
        attachment_id: String,
        title: String,
        workspace_id: Option<String>,
    ) -> Self {
        Self {
            thread,
            key,
            attachment_id,
            title,
            workspace_id,
            zoom: 100,
            slot: NativeView::new(),
            native: RefCell::new(None),
            loaded_route: RefCell::new(String::new()),
            theme_sig: Cell::new(0),
            applied_zoom: Cell::new(100),
            unavailable: Cell::new(false),
        }
    }

    pub(super) fn overlay(
        &self,
        s: &AppState,
        k: &Kit,
        t: &ThemeTokens,
        (w, h): (f32, f32),
        chrome: rune::ChromeInsets,
    ) -> El {
        let side_inset = 20.0_f32;
        let chrome_top = if chrome.leading > 0.0 || chrome.trailing > 0.0 {
            chrome.height.max(layout::SHELL_TOOLBAR_HEIGHT)
        } else {
            0.0
        }
        .max(chrome.top);
        let top_inset = 20.0_f32.max(chrome_top);
        let bottom_inset = 20.0_f32;
        let header_h = 44.0_f32;
        let dialog_w = (w - side_inset * 2.0).clamp(320.0, 1320.0);
        let max_body_h = (h - top_inset - bottom_inset - header_h - 1.0).max(200.0);
        let zoom_factor = self.zoom as f32 / 100.0;
        let body_h = s
            .chat_ui
            .html_renders
            .store
            .borrow()
            .fullscreen_height
            .map(|ch| (ch * zoom_factor + 52.0).ceil())
            .unwrap_or(max_body_h)
            .clamp(220.0_f32.min(max_body_h), max_body_h);

        let endpoint = workspace_http_endpoint(s, self.workspace_id.as_deref());
        let (theme_json, bg_css, theme_sig) = theme_payload(t);
        let mut open_url_for_header: Option<String> = None;
        let body = match endpoint {
            Some((base_url, token)) => {
                let (iframe_url, open_url, route_key) = build_render_urls(
                    &base_url,
                    token.as_deref(),
                    &self.attachment_id,
                    &theme_json,
                    true,
                );
                open_url_for_header = Some(open_url.clone());
                #[cfg(cowork_has_webview)]
                {
                    let failed = self.sync_native(
                        s,
                        &iframe_url,
                        &format!("{base_url}/"),
                        &route_key,
                        &bg_css,
                        &theme_json,
                        theme_sig,
                    );
                    if self.unavailable.get() {
                        col()
                            .w_full()
                            .padding(layout::SPACE_LG)
                            .child(fallback_card(k, t, &self.title, Some(&open_url)))
                    } else if failed {
                        col()
                            .w_full()
                            .padding(layout::SPACE_LG)
                            .child(fallback_card_with_note(
                                k,
                                t,
                                &self.title,
                                &format!("Unable to load \"{}\".", self.title),
                                Some(&open_url),
                            ))
                    } else {
                        el().key(format!("html-fullscreen:{}", self.key))
                            .w_full()
                            .h(body_h)
                            .radius(layout::RADIUS_XL)
                            .clip_rounded(layout::RADIUS_XL)
                            .fill(t.panel_bg)
                            .native_view(&self.slot)
                            .role("region")
                            .label(self.title.clone())
                    }
                }
                #[cfg(not(cowork_has_webview))]
                {
                    let _ = (body_h, iframe_url, route_key, bg_css, theme_sig);
                    col()
                        .w_full()
                        .padding(layout::SPACE_LG)
                        .child(fallback_card(k, t, &self.title, Some(&open_url)))
                }
            }
            None => col()
                .w_full()
                .padding(layout::SPACE_LG)
                .child(unavailable_card(
                    t,
                    &format!("Start this workspace to view \"{}\".", self.title),
                )),
        };

        let zoom_out = IconButton::new(k.glyph.dash)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label("Zoom out")
            .disabled(self.zoom <= 50)
            .on_press(|s: &mut AppState| adjust_zoom(s, -25))
            .build(k)
            .help("Zoom out");
        let zoom_reset = Button::new(format!("{}%", self.zoom))
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut AppState| adjust_zoom(s, 0))
            .build(k)
            .label("Reset zoom")
            .help("Reset zoom");
        let zoom_in = IconButton::new(&rune_kit::glyphs::PLUS)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label("Zoom in")
            .disabled(self.zoom >= 200)
            .on_press(|s: &mut AppState| adjust_zoom(s, 25))
            .build(k)
            .help("Zoom in");
        let close_btn = IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label("Close")
            .on_press(|s: &mut AppState| close_fullscreen(s))
            .build(k)
            .key(image_zoom::CLOSE_KEY)
            .help("Close");

        let mut actions = row()
            .items_center()
            .gap(2.0)
            .child(zoom_out)
            .child(zoom_reset)
            .child(zoom_in)
            .child(
                el().w(1.0)
                    .h(16.0)
                    .mx(4.0)
                    .fill(t.border_muted)
                    .a11y_hidden(),
            );
        if let Some(url) = open_url_for_header {
            let open_btn = IconButton::new(&super::icons::EXTERNAL_LINK)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .label("Open in browser")
                .on_press(move |s: &mut AppState| {
                    s.send_native(NativeCommand::OpenExternalUrl(url.clone()));
                })
                .build(k)
                .help("Open in browser");
            actions = actions.child(open_btn);
        }
        actions = actions.child(close_btn);

        let header = row()
            .w_full()
            .h(header_h)
            .px(16.0)
            .gap(12.0)
            .items_center()
            .child(
                text(self.title.clone())
                    .font(t.label)
                    .color(t.text_base)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(actions);

        let sheet = base::dialog_sheet(
            k,
            t,
            col()
                .w(dialog_w)
                .child(header)
                .child(base::hairline(t))
                .child(body),
        )
        .key("html-fullscreen-sheet")
        .no_window_drag();

        let backdrop = el()
            .key("html-fullscreen-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(t.scrim)
            .on_wheel(|_: &mut AppState, _, _: &mut Tx| true)
            .on_background_press(|s: &mut AppState| close_fullscreen(s));

        let stage = col()
            .pin(
                Some(side_inset),
                Some(top_inset),
                Some(side_inset),
                Some(bottom_inset),
            )
            .center()
            .child(sheet);

        el().key(image_zoom::KEY)
            .role("dialog")
            .label(self.title.clone())
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .focusable(true)
            .no_focus_ring()
            .modal_tx(true, |s: &mut AppState, _| close_fullscreen(s))
            .on_key(|s: &mut AppState, ev: &KeyEvent, _| handle_fullscreen_key(s, ev))
            .child(backdrop)
            .child(stage)
            .transition(rune::Transition::none())
            .instant_changes()
    }

    #[cfg(cowork_has_webview)]
    #[allow(clippy::too_many_arguments)]
    fn sync_native(
        &self,
        s: &AppState,
        iframe_url: &str,
        base_url: &str,
        route_key: &str,
        bg_css: &str,
        theme_json: &str,
        theme_sig: u64,
    ) -> bool {
        s.chat_ui
            .html_renders
            .inbox
            .set_notify(s.services.poll_waker.as_ref().or(s.services.waker.as_ref()));
        let route_changed = *self.loaded_route.borrow() != route_key;
        let failed = {
            let mut store = s.chat_ui.html_renders.store.borrow_mut();
            if route_changed {
                store.fullscreen_failed = false;
            }
            store.fullscreen_failed
        };
        let mut guard = self.native.borrow_mut();
        if failed {
            *guard = None;
            return true;
        }
        if let Some(view) = guard.as_ref() {
            if route_changed {
                view.set_url(iframe_url, base_url);
                *self.loaded_route.borrow_mut() = route_key.to_owned();
                self.theme_sig.set(theme_sig);
                self.applied_zoom.set(self.zoom);
            } else {
                if self.theme_sig.get() != theme_sig {
                    view.set_theme(theme_json, bg_css);
                    self.theme_sig.set(theme_sig);
                }
                if self.applied_zoom.get() != self.zoom {
                    view.set_zoom(self.zoom as f64 / 100.0);
                    self.applied_zoom.set(self.zoom);
                }
            }
            return false;
        }
        if self.unavailable.get() {
            return false;
        }
        if let Some(created) = PlatformWebView::create(
            &self.slot,
            iframe_url,
            base_url,
            &self.title,
            bg_css,
            theme_json,
            false,
            self.zoom as f64 / 100.0,
            layout::RADIUS_XL as f64,
            FULLSCREEN_KEY.to_owned(),
            Arc::clone(&s.chat_ui.html_renders.inbox),
        ) {
            *guard = Some(created);
            *self.loaded_route.borrow_mut() = route_key.to_owned();
            self.theme_sig.set(theme_sig);
            self.applied_zoom.set(self.zoom);
        } else {
            self.unavailable.set(true);
        }
        false
    }
}

fn close_fullscreen(s: &mut AppState) {
    if s.chat_ui.image_viewer.is_open() {
        s.chat_ui.image_viewer.close();
        s.chat_ui.html_renders.revision = s.chat_ui.html_renders.revision.wrapping_add(1);
    }
}

fn handle_fullscreen_key(s: &mut AppState, ev: &KeyEvent) -> bool {
    match &ev.key {
        Key::Escape => {
            close_fullscreen(s);
            true
        }
        Key::Command(c) if !ev.mods.alt => match c {
            '=' | '+' => {
                adjust_zoom(s, 25);
                true
            }
            '-' | '_' => {
                adjust_zoom(s, -25);
                true
            }
            '0' => {
                adjust_zoom(s, 0);
                true
            }
            _ => false,
        },
        _ => false,
    }
}

pub(crate) fn adjust_zoom(s: &mut AppState, delta: i32) {
    if let Some(preview) = &mut s.chat_ui.image_viewer.html {
        preview.zoom = if delta == 0 {
            100
        } else {
            (preview.zoom + delta).clamp(50, 200)
        };
    }
}

/// Returns a hashable endpoint fingerprint for row/surface memo invalidation.
pub(super) fn workspace_endpoint_sig(s: &AppState, workspace_id: Option<&str>) -> u64 {
    let mut h = DefaultHasher::new();
    if let Some((base, tok)) = workspace_http_endpoint(s, workspace_id) {
        1u8.hash(&mut h);
        base.hash(&mut h);
        tok.as_deref().map(str::len).hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    h.finish()
}

pub(super) fn workspace_http_endpoint(
    s: &AppState,
    workspace_id: Option<&str>,
) -> Option<(String, Option<String>)> {
    let ws_id = workspace_id?;
    let rt = s.workspace_runtime_by_id.get(ws_id)?;
    let ServerLifecycleState::Running { ws_url, .. } = &rt.server_state else {
        return None;
    };
    let parsed = url::Url::parse(ws_url).ok()?;
    let scheme = match parsed.scheme() {
        "ws" => "http",
        "wss" => "https",
        "http" => "http",
        "https" => "https",
        _ => return None,
    };
    let host = parsed.host_str()?;
    let base = match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    Some((base, rt.browser_access_token.clone()))
}

fn build_render_urls(
    base_url: &str,
    token: Option<&str>,
    attachment_id: &str,
    theme_json: &str,
    fullscreen: bool,
) -> (String, String, String) {
    let mut query_parts = Vec::new();
    if let Some(tok) = token.filter(|t| !t.is_empty()) {
        let scoped = html_render_scoped_token(tok, attachment_id);
        query_parts.push(format!("{HTML_RENDER_TOKEN_PARAM}={scoped}"));
    }
    let open_url = if query_parts.is_empty() {
        format!("{base_url}{HTML_RENDER_ROUTE_PREFIX}{attachment_id}")
    } else {
        format!(
            "{base_url}{HTML_RENDER_ROUTE_PREFIX}{attachment_id}?{}",
            query_parts.join("&")
        )
    };
    if fullscreen {
        query_parts.push(format!("{HTML_RENDER_FULLSCREEN_PARAM}=1"));
    }
    let route_key = if query_parts.is_empty() {
        format!("{base_url}{HTML_RENDER_ROUTE_PREFIX}{attachment_id}")
    } else {
        format!(
            "{base_url}{HTML_RENDER_ROUTE_PREFIX}{attachment_id}?{}",
            query_parts.join("&")
        )
    };
    let mut iframe_url = format!(
        "{route_key}#{THEME_FRAGMENT_KEY}={}",
        encode_uri_component(theme_json)
    );
    if !fullscreen {
        iframe_url.push('&');
        iframe_url.push_str(CONTAIN_SCROLL_FRAGMENT_KEY);
    }
    (iframe_url, open_url, route_key)
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn is_http_or_https(raw: &str) -> bool {
    url::Url::parse(raw.trim()).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

/// Renders one inline HTML render row directly from a completed `html_render` tool result.
pub(super) fn inline_view(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    reference: &HtmlRenderRef,
    workspace_id: Option<&str>,
    item_id: &str,
) -> El {
    let entry_key = format!("html:{item_id}:{}", reference.attachment_id);
    let col_width = CHAT_COLUMN_WIDTH;
    let cached_h = s
        .chat_ui
        .html_renders
        .store
        .borrow()
        .entries
        .get(&entry_key)
        .and_then(|e| e.content_height)
        .or_else(|| {
            s.chat_ui
                .html_renders
                .store
                .borrow()
                .cached_height(&reference.attachment_id)
        });
    let height = frame_height(reference, col_width, cached_h);

    let wrapper = col()
        .key(format!("row:{item_id}"))
        .w_full()
        .max_w(768.0)
        .arrives_whole()
        .transition(rune::Transition::none())
        .instant_changes();

    if s.chat_ui.image_viewer.is_html_expanded(&entry_key) {
        // Hold the exact inline height while the modal is open so closing fullscreen never
        // triggers a growth animation or shifts the chat feed's scroll position.
        return wrapper.child(
            el().key(format!("html-frame:{entry_key}"))
                .w_full()
                .max_w(col_width)
                .h(height)
                .fill(t.panel_bg)
                .transition(rune::Transition::none())
                .instant_changes(),
        );
    }

    let Some((base_url, token)) = workspace_http_endpoint(s, workspace_id) else {
        return wrapper.child(
            unavailable_card(
                t,
                &format!("Start this workspace to view \"{}\".", reference.title),
            )
            .w_full()
            .max_w(col_width),
        );
    };

    let (theme_json, bg_css, theme_sig) = theme_payload(t);
    let (iframe_url, open_url, route_key) = build_render_urls(
        &base_url,
        token.as_deref(),
        &reference.attachment_id,
        &theme_json,
        false,
    );

    #[cfg(not(cowork_has_webview))]
    {
        let _ = (iframe_url, route_key, bg_css, theme_sig, k);
        wrapper.child(
            fallback_card(k, t, &reference.title, Some(&open_url))
                .w_full()
                .max_w(col_width),
        )
    }

    #[cfg(cowork_has_webview)]
    {
        s.chat_ui
            .html_renders
            .inbox
            .set_notify(s.services.poll_waker.as_ref().or(s.services.waker.as_ref()));
        let (slot, failed, unavailable) = {
            let mut store = s.chat_ui.html_renders.store.borrow_mut();
            store.clock = store.clock.wrapping_add(1);
            let tick = store.clock;
            let cached_before = store.cached_height(&reference.attachment_id);
            let entry = store.entries.entry(entry_key.clone()).or_insert_with(|| {
                let mut f = HeightFollower::default();
                if let Some(ch) = cached_before {
                    f.record(ch, s.app_elapsed_secs);
                }
                FrameEntry {
                    slot: NativeView::new(),
                    native: None,
                    attachment_id: reference.attachment_id.clone(),
                    title: reference.title.clone(),
                    workspace_id: workspace_id.map(str::to_owned),
                    route_key: route_key.clone(),
                    theme_sig,
                    follower: f,
                    content_height: cached_before,
                    loaded: false,
                    failed: false,
                    unavailable: false,
                    last_used: tick,
                }
            });
            entry.last_used = tick;
            if entry.route_key != route_key {
                entry.failed = false;
                entry.loaded = false;
            }
            if let Some(view) = entry.native.as_ref() {
                if entry.route_key != route_key {
                    view.set_url(&iframe_url, &format!("{base_url}/"));
                    entry.route_key = route_key.clone();
                    entry.theme_sig = theme_sig;
                } else if entry.theme_sig != theme_sig {
                    view.set_theme(&theme_json, &bg_css);
                    entry.theme_sig = theme_sig;
                }
            } else if !entry.failed && !entry.unavailable {
                #[cfg(target_os = "windows")]
                let inline_radius = layout::RADIUS_MD as f64;
                #[cfg(not(target_os = "windows"))]
                let inline_radius = 0.0;
                entry.native = PlatformWebView::create(
                    &entry.slot,
                    &iframe_url,
                    &format!("{base_url}/"),
                    &reference.title,
                    &bg_css,
                    &theme_json,
                    true,
                    1.0,
                    inline_radius,
                    entry_key.clone(),
                    Arc::clone(&s.chat_ui.html_renders.inbox),
                );
                if entry.native.is_none() {
                    entry.unavailable = true;
                }
                entry.route_key = route_key.clone();
                entry.theme_sig = theme_sig;
            }
            let out = (entry.slot.clone(), entry.failed, entry.unavailable);
            store.evict_if_needed(&entry_key);
            out
        };

        if unavailable {
            return wrapper.child(
                fallback_card(k, t, &reference.title, Some(&open_url))
                    .w_full()
                    .max_w(col_width),
            );
        }

        if failed {
            return wrapper.child(
                fallback_card_with_note(
                    k,
                    t,
                    &reference.title,
                    &format!("Unable to load \"{}\".", reference.title),
                    Some(&open_url),
                )
                .w_full()
                .max_w(col_width),
            );
        }

        // On Windows, apply inline rounded corners inside the wrapper CSS so Rune does not attach
        // a complex GDI `CreateRoundRectRgn` to the scrolling WebView2 container `HWND`.
        let frame = el()
            .key(format!("html-frame:{entry_key}"))
            .w_full()
            .max_w(col_width)
            .h(height)
            .fill(t.panel_bg)
            .native_view(&slot)
            .role("region")
            .label(reference.title.clone())
            .transition(rune::Transition::none())
            .instant_changes();
        #[cfg(not(target_os = "windows"))]
        let frame = frame
            .radius(layout::RADIUS_MD)
            .clip_rounded(layout::RADIUS_MD);
        wrapper.child(frame)
    }
}

fn unavailable_card(t: &ThemeTokens, message: &str) -> El {
    base::soft_well(
        t,
        text(message.to_owned())
            .font(t.caption)
            .color(t.text_muted)
            .wrap()
            .padding(layout::SPACE_MD),
    )
}

fn fallback_card(k: &Kit, t: &ThemeTokens, title: &str, open_url: Option<&str>) -> El {
    #[cfg(target_os = "windows")]
    let note = "Install Microsoft Edge WebView2 Runtime to view interactive HTML renders here, or open in your browser.";
    #[cfg(not(target_os = "windows"))]
    let note = "Interactive HTML renders open in your browser on this platform.";
    fallback_card_with_note(k, t, title, note, open_url)
}

fn fallback_card_with_note(
    k: &Kit,
    t: &ThemeTokens,
    title: &str,
    note: &str,
    open_url: Option<&str>,
) -> El {
    let mut header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.to_owned()).font(t.label).color(t.text_base))
                .child(
                    text(note.to_owned())
                        .font(t.caption)
                        .color(t.text_muted)
                        .wrap(),
                ),
        );
    if let Some(url) = open_url.map(str::to_owned) {
        header = header.child(
            base::secondary_button("Open in browser")
                .on_press(move |s: &mut AppState| {
                    s.send_native(NativeCommand::OpenExternalUrl(url.clone()));
                })
                .build(k),
        );
    }
    base::soft_well(t, header.padding(layout::SPACE_MD))
}

fn color_to_css(c: Color) -> String {
    let r = (linear_to_srgb_channel(c.r) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
    let g = (linear_to_srgb_channel(c.g) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
    let b = (linear_to_srgb_channel(c.b) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
    if c.a >= 0.995 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r},{g},{b},{:.3})", c.a.clamp(0.0, 1.0))
    }
}

/// Mixes `fg` toward white or black in sRGB until it reaches WCAG 3:1 contrast against `bg`.
fn graphic_color_on(fg: Color, bg: Color) -> Color {
    if contrast_ratio(fg, bg) >= 3.0 {
        return fg;
    }
    let bg_l = 0.2126 * bg.r + 0.7152 * bg.g + 0.0722 * bg.b;
    let target = if bg_l < 0.5 { 1.0_f32 } else { 0.0_f32 };
    let fr = linear_to_srgb_channel(fg.r);
    let fg_g = linear_to_srgb_channel(fg.g);
    let fb = linear_to_srgb_channel(fg.b);
    let to_lin = |s: f32| {
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let mut best = fg;
    for step in 1..=20 {
        let t = step as f32 / 20.0;
        let cand = Color {
            r: to_lin(fr + (target - fr) * t),
            g: to_lin(fg_g + (target - fg_g) * t),
            b: to_lin(fb + (target - fb) * t),
            a: 1.0,
        };
        best = cand;
        if contrast_ratio(cand, bg) >= 3.0 {
            break;
        }
    }
    best
}

fn theme_payload(t: &ThemeTokens) -> (String, String, u64) {
    let bg = t.panel_bg;
    let bg_css = color_to_css(bg);
    let accent = graphic_color_on(t.accent, bg);
    let accent_css = color_to_css(accent);
    let appearance = if t.dark { "dark" } else { "light" };
    let chart_rest: [&str; 5] = if t.dark {
        ["#2dd4bf", "#fbbf24", "#c084fc", "#fb7185", "#a3e635"]
    } else {
        ["#0d9488", "#d97706", "#9333ea", "#e11d48", "#65a30d"]
    };
    let on_solid = color_to_css(if t.dark { t.app_bg } else { Color::WHITE });
    let tint_alpha = if t.dark { 0.16 } else { 0.10 };
    let mut vars = serde_json::Map::new();
    for (k, v) in [
        ("--background", bg_css.clone()),
        ("--foreground", color_to_css(t.text_base)),
        ("--muted", color_to_css(t.fill_soft)),
        ("--muted-foreground", color_to_css(t.text_muted)),
        ("--card", color_to_css(t.card_bg)),
        ("--card-foreground", color_to_css(t.text_base)),
        ("--popover", color_to_css(t.popover_bg)),
        ("--popover-foreground", color_to_css(t.text_base)),
        ("--secondary", color_to_css(t.elevated_bg)),
        ("--secondary-foreground", color_to_css(t.text_base)),
        ("--border", color_to_css(t.border)),
        ("--ring", color_to_css(t.focus_ring)),
        ("--primary", color_to_css(t.cta_bg)),
        ("--primary-foreground", color_to_css(t.cta_on)),
        ("--accent", accent_css.clone()),
        ("--accent-foreground", color_to_css(t.accent_on)),
        ("--accent-surface", color_to_css(t.accent_soft)),
        (
            "--accent-surface-foreground",
            surface_foreground_css(t.accent, t.dark),
        ),
        ("--destructive", color_to_css(t.danger)),
        ("--destructive-foreground", color_to_css(t.danger_fg)),
        (
            "--destructive-surface",
            color_to_css(t.danger.alpha(tint_alpha)),
        ),
        (
            "--destructive-surface-foreground",
            surface_foreground_css(t.danger, t.dark),
        ),
        ("--warning", color_to_css(t.warning)),
        ("--warning-foreground", on_solid.clone()),
        (
            "--warning-surface",
            color_to_css(t.warning.alpha(tint_alpha)),
        ),
        (
            "--warning-surface-foreground",
            surface_foreground_css(t.warning, t.dark),
        ),
        ("--success", color_to_css(t.success)),
        ("--success-foreground", on_solid.clone()),
        (
            "--success-surface",
            color_to_css(t.success.alpha(tint_alpha)),
        ),
        (
            "--success-surface-foreground",
            surface_foreground_css(t.success, t.dark),
        ),
        ("--info", color_to_css(t.info)),
        ("--info-foreground", on_solid),
        ("--info-surface", color_to_css(t.info.alpha(tint_alpha))),
        (
            "--info-surface-foreground",
            surface_foreground_css(t.info, t.dark),
        ),
        ("--code-background", color_to_css(t.code_bg)),
        ("--code-foreground", color_to_css(t.text_base)),
        ("--chart-1", accent_css),
        ("--chart-2", chart_rest[0].to_owned()),
        ("--chart-3", chart_rest[1].to_owned()),
        ("--chart-4", chart_rest[2].to_owned()),
        ("--chart-5", chart_rest[3].to_owned()),
        ("--chart-6", chart_rest[4].to_owned()),
        ("--radius", "10px".to_owned()),
        ("--font-sans", HTML_RENDER_DEFAULT_SANS.to_owned()),
        ("--font-mono", HTML_RENDER_DEFAULT_MONO.to_owned()),
    ] {
        vars.insert(k.to_owned(), serde_json::Value::String(v));
    }
    let payload = json!({
        "appearance": appearance,
        "variables": vars,
    });
    let json_str = payload.to_string();
    let mut h = DefaultHasher::new();
    json_str.hash(&mut h);
    (json_str, bg_css, h.finish())
}

fn surface_foreground_css(c: Color, dark: bool) -> String {
    let mix = |ch: f32| -> u8 {
        let s = linear_to_srgb_channel(ch).clamp(0.0, 1.0);
        let target = if dark { s * 0.60 + 0.40 } else { s * 0.55 };
        (target * 255.0).round().clamp(0.0, 255.0) as u8
    };
    format!("#{:02x}{:02x}{:02x}", mix(c.r), mix(c.g), mix(c.b))
}

/// Decodes a `data:image/...;base64,...` URI into raw image bytes (capped at 10 MiB).
pub(crate) fn decode_data_image_uri(src: &str) -> Option<Vec<u8>> {
    let rest = src.strip_prefix("data:").or_else(|| {
        src.get(..5)
            .filter(|p| p.eq_ignore_ascii_case("data:"))
            .map(|_| &src[5..])
    })?;
    let (meta, body) = rest.split_once(',')?;
    let lower = meta.to_ascii_lowercase();
    if !lower.starts_with("image/") || !lower.ends_with(";base64") {
        return None;
    }
    if body.len() > 14 * 1024 * 1024 {
        return None;
    }
    let decoded = data_encoding::BASE64.decode(body.trim().as_bytes()).ok()?;
    (decoded.len() <= 10 * 1024 * 1024).then_some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{FeedItem, FeedMessageRole, ToolRunStatus};
    use crate::views::chat::model::{
        ChatRenderItem, build_chat_render_items, html_render_ref, select_feed_window,
    };

    const ID: &str = "hr-0123456789abcdef0123456789abcdef-html";

    fn completed_render_item(id: &str) -> FeedItem {
        FeedItem::Tool {
            id: id.into(),
            tool_name: "html_render".into(),
            title: Some("Revenue".into()),
            call_id: Some("call-1".into()),
            status: ToolRunStatus::Completed,
            input: json!({ "title": "Revenue", "height": 320, "html": "<!doctype html><p>hi</p>" }),
            output: Some(json!({
                "htmlRender": {
                    "attachmentId": ID,
                    "title": "Revenue",
                    "height": 320
                },
                "message": "Shown"
            })),
            error: None,
            diff: None,
            streaming: false,
            timestamp_ms: 200,
            completed_at_ms: Some(250),
            output_truncated: false,
        }
    }

    #[test]
    fn scoped_render_url_never_exposes_master_browser_token() {
        let master = "super-secret-master-token";
        let (iframe_url, open_url, route_key) = build_render_urls(
            "http://127.0.0.1:7337",
            Some(master),
            ID,
            r#"{"appearance":"dark","variables":{}}"#,
            false,
        );
        assert!(!iframe_url.contains(master));
        assert!(!open_url.contains(master));
        assert!(open_url.contains("renderToken="));
        assert!(iframe_url.starts_with(&route_key));
        assert!(iframe_url.contains("#cowork-theme="));
        assert!(iframe_url.contains("&cowork-contain-scroll"));
        assert!(!iframe_url.contains("cowork-fullscreen"));
        assert!(!iframe_url.contains('+'));

        let (fs_url, _, _) = build_render_urls(
            "http://127.0.0.1:7337",
            Some(master),
            ID,
            r#"{"appearance":"light","variables":{}}"#,
            true,
        );
        assert!(fs_url.contains("cowork-fullscreen=1"));
        assert!(!fs_url.contains("cowork-contain-scroll"));
    }

    #[test]
    fn completed_html_render_stays_outside_folded_turn_work() {
        let feed = vec![
            FeedItem::Message {
                id: "u1".into(),
                role: FeedMessageRole::User,
                content: "Chart this".into(),
                client_message_id: None,
                attachments: vec![],
                references: vec![],
                citations: vec![],
                streaming: false,
                timestamp_ms: 100,
            },
            FeedItem::Tool {
                id: "t-prev".into(),
                tool_name: "html_preview".into(),
                title: None,
                call_id: None,
                status: ToolRunStatus::Completed,
                input: json!({}),
                output: Some(json!({ "contentHeight": 320 })),
                error: None,
                diff: None,
                streaming: false,
                timestamp_ms: 150,
                completed_at_ms: Some(180),
                output_truncated: false,
            },
            completed_render_item("t-render"),
            FeedItem::Message {
                id: "a1".into(),
                role: FeedMessageRole::Assistant,
                content: "Takeaway here.".into(),
                client_message_id: None,
                attachments: vec![],
                references: vec![],
                citations: vec![],
                streaming: false,
                timestamp_ms: 300,
            },
        ];
        assert!(html_render_ref(&feed[2]).is_some());
        assert!(html_render_ref(&feed[1]).is_none());
        let (visible, _) = select_feed_window(&feed, false, 20);
        let raw = build_chat_render_items(&feed, &visible, false);
        let row_indices: Vec<usize> = raw
            .iter()
            .filter_map(|item| match item {
                ChatRenderItem::Row(i) => Some(*i),
                _ => None,
            })
            .collect();
        // User (0), completed html_render (2), and final assistant reply (3) stay visible, with
        // html_render placed directly above the reply while html_preview stays in its activity group.
        assert_eq!(row_indices, vec![0, 2, 3]);
    }

    #[test]
    fn decodes_data_image_uri_only_for_base64_images() {
        assert_eq!(
            decode_data_image_uri("data:image/png;base64,iVBORw==").unwrap(),
            b"\x89PNG"
        );
        assert!(decode_data_image_uri("data:text/html;base64,PGgxPg==").is_none());
        assert!(decode_data_image_uri("https://example.com/a.png").is_none());
    }

    #[cfg(cowork_has_webview)]
    #[test]
    fn parses_bridge_events_and_rejects_invalid_heights() {
        assert!(matches!(
            parse_bridge_value(&json!({"type": "loaded"})),
            Some(BridgeEvent::Loaded)
        ));
        assert!(matches!(
            parse_bridge_value(&json!({"type": "size", "height": 420.5})),
            Some(BridgeEvent::Size(h)) if (h - 420.5).abs() < 0.01
        ));
        assert!(parse_bridge_value(&json!({"type": "size", "height": 0})).is_none());
        assert!(parse_bridge_value(&json!({"type": "size", "height": -10})).is_none());
        assert!(matches!(
            parse_bridge_value(&json!({"type": "openLink", "url": "https://example.com"})),
            Some(BridgeEvent::OpenLink(u)) if u == "https://example.com"
        ));
        assert!(matches!(
            parse_bridge_value(&json!({"type": "openImage", "src": "data:image/png;base64,AA==", "alt": "Chart"})),
            Some(BridgeEvent::OpenImage { src, alt }) if src == "data:image/png;base64,AA==" && alt == "Chart"
        ));
        assert!(matches!(
            parse_bridge_value(&json!({"type": "zoom", "delta": -25})),
            Some(BridgeEvent::Zoom(-25))
        ));
        assert!(matches!(
            parse_bridge_value(&json!({"type": "expand"})),
            Some(BridgeEvent::Expand)
        ));
        assert!(matches!(
            parse_bridge_value(&json!({"type": "escape"})),
            Some(BridgeEvent::Escape)
        ));
        assert!(parse_bridge_value(&json!({"type": "unknown"})).is_none());
    }

    #[cfg(cowork_has_webview)]
    #[test]
    fn event_inbox_push_wakes_dirty_gated_waker() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let inbox = EventInbox::new();
        let dirty = Arc::new(AtomicBool::new(false));
        let wakes = Arc::new(AtomicUsize::new(0));
        let dirty_for_waker = Arc::clone(&dirty);
        let wakes_for_waker = Arc::clone(&wakes);
        let waker: Waker = Arc::new(move || {
            if !dirty_for_waker.swap(true, Ordering::AcqRel) {
                wakes_for_waker.fetch_add(1, Ordering::Relaxed);
            }
        });
        inbox.set_notify(Some(&waker));
        inbox.push("k".to_owned(), BridgeEvent::Size(640.0));
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(dirty.load(Ordering::Acquire));
        assert_eq!(inbox.drain().len(), 1);
    }

    #[cfg(cowork_has_webview)]
    #[test]
    fn event_inbox_coalesces_size_and_caps_queue() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let inbox = EventInbox::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_for_waker = Arc::clone(&wakes);
        let waker: Waker = Arc::new(move || {
            wakes_for_waker.fetch_add(1, Ordering::Relaxed);
        });
        inbox.set_notify(Some(&waker));

        // Coalesce consecutive and interleaved Size events for the same key without re-waking.
        inbox.push("a".to_owned(), BridgeEvent::Size(100.0));
        inbox.push("a".to_owned(), BridgeEvent::Size(240.0));
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        inbox.push("b".to_owned(), BridgeEvent::Size(320.0));
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
        inbox.push("a".to_owned(), BridgeEvent::Zoom(1));
        inbox.push("a".to_owned(), BridgeEvent::Size(480.0));
        assert_eq!(wakes.load(Ordering::Relaxed), 3);

        let drained = inbox.drain();
        assert_eq!(drained.len(), 3);
        assert!(
            matches!(&drained[0], (k, BridgeEvent::Size(h)) if k == "a" && (*h - 480.0).abs() < 0.01)
        );
        assert!(
            matches!(&drained[1], (k, BridgeEvent::Size(h)) if k == "b" && (*h - 320.0).abs() < 0.01)
        );
        assert!(matches!(&drained[2], (k, BridgeEvent::Zoom(1)) if k == "a"));

        // Cap drops excess non-critical events while still coalescing pending Size and keeping
        // critical lifecycle events by evicting the oldest non-critical entry.
        wakes.store(0, Ordering::Relaxed);
        for i in 0..(MAX_EVENT_INBOX_LEN - 1) {
            inbox.push("k".to_owned(), BridgeEvent::Zoom(i as i32));
        }
        inbox.push("k".to_owned(), BridgeEvent::Size(10.0));
        assert_eq!(wakes.load(Ordering::Relaxed), MAX_EVENT_INBOX_LEN);

        inbox.push("k".to_owned(), BridgeEvent::Zoom(999));
        assert_eq!(wakes.load(Ordering::Relaxed), MAX_EVENT_INBOX_LEN);

        inbox.push("k".to_owned(), BridgeEvent::Size(99.0));
        assert_eq!(wakes.load(Ordering::Relaxed), MAX_EVENT_INBOX_LEN);

        inbox.push("k".to_owned(), BridgeEvent::Error);
        assert_eq!(wakes.load(Ordering::Relaxed), MAX_EVENT_INBOX_LEN + 1);

        let drained = inbox.drain();
        assert_eq!(drained.len(), MAX_EVENT_INBOX_LEN);
        assert!(matches!(&drained[0], (_, BridgeEvent::Zoom(1))));
        assert!(drained.iter().any(
            |(k, e)| k == "k" && matches!(e, BridgeEvent::Size(h) if (*h - 99.0).abs() < 0.01)
        ));
        assert!(matches!(drained.last(), Some((k, BridgeEvent::Error)) if k == "k"));

        // When completely full of critical events, additional critical events are also dropped.
        for _ in 0..(MAX_EVENT_INBOX_LEN + 10) {
            inbox.push("k".to_owned(), BridgeEvent::Error);
        }
        assert_eq!(inbox.drain().len(), MAX_EVENT_INBOX_LEN);
    }
}
