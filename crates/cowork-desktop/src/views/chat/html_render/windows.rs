//! Windows `WebView2` host backing [`super::PlatformWebView`].
//!
//! Each instance owns a thin child `HWND` (`CoworkHtmlWebViewHost`) inside Rune's
//! [`NativeView`](rune::NativeView) container so Rune's `resize_direct_children` drives
//! `ICoreWebView2Controller::SetBounds` cleanly without touching WebView2's internal window tree.
//!
//! Inline renders (`contain_scroll == true`) use windowless DirectComposition hosting
//! (`ICoreWebView2CompositionController`) so WebView2 creates no out-of-process input `HWND` in
//! front of Rune: pointer clicks, hover, selection, and horizontal wheel events are forwarded to
//! `SendMouseInput`, while vertical `WM_MOUSEWHEEL` and Precision Touchpad `DM_POINTERHITTEST`
//! pass straight through to Rune's top-level window. That keeps scrolling disabled inside inline
//! embeds and gives Rune's own scroll / `IDirectManipulation` engine seamless ownership across
//! embed edges. Fullscreen modals (`contain_scroll == false`) use standard windowed
//! `ICoreWebView2Controller` hosting so the modal scrolls natively inside WebView2.
//!
//! All webviews on the UI thread share one `ICoreWebView2Environment` backed by a writable local
//! app-data folder (`%LOCALAPPDATA%\Cowork\WebView2`), and each controller enables InPrivate mode
//! (matching macOS `WKWebsiteDataStore.nonPersistentDataStore`). To satisfy `cowork-server`'s
//! `frame-ancestors 'self'` and `Cross-Origin-Resource-Policy: same-origin` headers without
//! serving the wrapper over the network, the wrapper HTML is delivered via `WebResourceRequested`
//! at a single-use random path under `base_url`'s origin.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};

use cowork_protocol::html_render::{HTML_RENDER_MAX_FIT_HEIGHT, HTML_RENDER_MIN_HEIGHT};
use rune::NativeView;
use rune::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::Value;
use uuid::Uuid;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_COLOR, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_MOUSE_EVENT_KIND,
    COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL, COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
    COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOUBLE_CLICK,
    COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN, COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_UP,
    COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOUBLE_CLICK,
    COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOWN,
    COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_UP, COREWEBVIEW2_MOUSE_EVENT_KIND_MOVE,
    COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOUBLE_CLICK,
    COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOWN, COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_UP,
    COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL, COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOUBLE_CLICK,
    COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOWN, COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_UP,
    COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS, COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_NONE,
    COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT, COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_PERMISSION_STATE_DENY,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT,
    CreateCoreWebView2EnvironmentWithOptions, GetAvailableCoreWebView2BrowserVersionString,
    ICoreWebView2, ICoreWebView2_4, ICoreWebView2_11, ICoreWebView2_13, ICoreWebView2_22,
    ICoreWebView2CompositionController, ICoreWebView2Controller, ICoreWebView2Controller2,
    ICoreWebView2ControllerOptions3, ICoreWebView2Environment, ICoreWebView2Environment3,
    ICoreWebView2Environment5, ICoreWebView2Environment10, ICoreWebView2EnvironmentOptions,
    ICoreWebView2Settings3, ICoreWebView2Settings4, ICoreWebView2Settings5, ICoreWebView2Settings6,
    ICoreWebView2Settings8,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, BrowserProcessExitedEventHandler,
    ContextMenuRequestedEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2CompositionControllerCompletedHandler,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    CursorChangedEventHandler, DownloadStartingEventHandler, MoveFocusRequestedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo};
use windows::Win32::Graphics::Gdi::{
    COMPLEXREGION, CreateRectRgn, DeleteObject, GetWindowRgn, HGDIOBJ, PtInRect, PtInRegion,
    SIMPLEREGION, ScreenToClient,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_0, VK_ADD, VK_CONTROL, VK_MENU, VK_NUMPAD0, VK_OEM_MINUS,
    VK_OEM_PLUS, VK_SHIFT, VK_SUBTRACT,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SHCreateMemStream, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx,
    CreateWindowExW, DefWindowProcW, DestroyWindow, GA_PARENT, GA_ROOT, GW_HWNDPREV, GetAncestor,
    GetClientRect, GetCursorPos, GetDesktopWindow, GetForegroundWindow, GetParent, GetWindow,
    GetWindowRect, HCURSOR, HTCLIENT, IDC_ARROW, IsWindow, IsWindowVisible, KillTimer, LoadCursorW,
    PostMessageW, RegisterClassExW, SWP_DEFERERASE, SWP_FRAMECHANGED, SWP_HIDEWINDOW,
    SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_SHOWWINDOW, SendMessageW, SetCursor,
    SetTimer, WA_INACTIVE, WINDOWPOS, WM_ACTIVATE, WM_APP, WM_DISPLAYCHANGE, WM_ERASEBKGND,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_MOVING, WM_NCDESTROY,
    WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SHOWWINDOW,
    WM_SIZE, WM_TIMER, WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING, WM_XBUTTONDBLCLK, WM_XBUTTONDOWN,
    WM_XBUTTONUP, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
};
use windows_core::{Interface, PCWSTR, PWSTR, w};

use super::{BridgeEvent, EventInbox, parse_bridge_value};

const WM_MOUSELEAVE: u32 = 0x02A3;
const DM_POINTERHITTEST: u32 = 0x0250;
const HOVER_DEFAULT: u32 = 0xFFFF_FFFF;
const MK_SHIFT_MASK: usize = 0x0004;
const ALL_MOUSE_BUTTONS_MASK: usize = 0x0001 | 0x0002 | 0x0010 | 0x0020 | 0x0040;

const HOST_CLASS: PCWSTR = w!("CoworkHtmlWebViewHost");
const CLIP_SUBCLASS_ID: usize = 0x4357_5756; // "CWWV"
const CONTAINER_SUBCLASS_ID: usize = 0x4357_4354; // "CWCT"
const TOP_SUBCLASS_ID: usize = 0x4357_5457; // "CWTW"
const WM_APP_START: u32 = WM_APP + 1;
const TIMER_NOTIFY_POS: usize = 1;
const TIMER_PENDING_GROW: usize = 2;
const TIMER_RECONCILE_BOUNDS: usize = 3;
const NOTIFY_POS_DEBOUNCE_MS: u32 = 150;
const PENDING_GROW_TIMEOUT_MS: u32 = 120;
const RECONCILE_BOUNDS_DELAY_MS: u32 = 250;
const WRAPPER_PATH_PREFIX: &str = "/__cowork-html-wrapper/";
const WRAPPER_RESPONSE_HEADERS: PCWSTR = w!("Content-Type: text/html; charset=utf-8\r\n\
     Cache-Control: no-store\r\n\
     Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-src 'self' about: data: blob:;\r\n");
const BLOCKED_RESPONSE_HEADERS: PCWSTR =
    w!("Content-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\n");

struct DCompHost {
    device: IDCompositionDevice,
    target: IDCompositionTarget,
    visual: IDCompositionVisual,
}

#[derive(Default)]
enum EnvSlot {
    #[default]
    Idle,
    Pending(Vec<Weak<Inner>>),
    Ready(ICoreWebView2Environment),
}

struct PendingGrow {
    generation: u64,
    reported_h: f32,
    target_h_px: i32,
    width_px: i32,
}

struct ClipSubclassCtx {
    inner: Weak<Inner>,
    contain_scroll: bool,
    installed: Cell<bool>,
}

struct TopSubclassCtx {
    views: RefCell<Vec<Weak<Inner>>>,
    installed: Cell<bool>,
    /// True when `top_subclass_proc` swallowed `WM_MOUSELEAVE` because the cursor moved (or was
    /// scrolled) onto an in-process DirectComposition inline WebView2 `host_hwnd`.
    swallowed_leave: Cell<bool>,
    /// Mirrors whether `winit` currently received a `WM_MOUSELEAVE` with no subsequent
    /// `WM_MOUSEMOVE` (so Rune's `rt.pointer()` is `None`).
    top_pointer_left: Cell<bool>,
    /// Mirrors `winit`'s `mouse.last_position` (updated on every `WM_MOUSEMOVE`) so synthetic
    /// pointer restoration picks a distinct coordinate and is never deduplicated away.
    last_top_mouse_pos: Cell<Option<(i32, i32)>>,
}

struct TopHookEntry {
    hwnd: HWND,
    ctx: Rc<TopSubclassCtx>,
    raw: *const TopSubclassCtx,
}

thread_local! {
    static OLE_STA: Cell<Option<bool>> = const { Cell::new(None) };
    static SHARED_ENV: RefCell<EnvSlot> = const { RefCell::new(EnvSlot::Idle) };
    static HOST_VIEWS: RefCell<HashMap<usize, Weak<Inner>>> = RefCell::new(HashMap::new());
    static TOP_HOOKS: RefCell<HashMap<usize, TopHookEntry>> = RefCell::new(HashMap::new());
    static VISIBLE_INLINE_VIEWS: Cell<usize> = const { Cell::new(0) };
    static INLINE_GEOMETRY_MOVED: Cell<bool> = const { Cell::new(false) };
    static LAST_DRAWN_DWM_FRAME: Cell<Option<u64>> = const { Cell::new(None) };
    #[cfg(test)]
    static TEST_USER_DATA_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

struct State {
    destroyed: bool,
    start_posted: bool,
    env_requested: bool,
    slot: Option<NativeView>,
    clip_hwnd: HWND,
    container_hwnd: HWND,
    container_subclassed: bool,
    parking_hwnd: Option<HWND>,
    clip_subclass: Option<(Rc<ClipSubclassCtx>, *const ClipSubclassCtx)>,
    host_hwnd: HWND,
    attached_parent: Option<HWND>,
    top_hwnd: Option<HWND>,
    env: Option<ICoreWebView2Environment>,
    controller: Option<ICoreWebView2Controller>,
    composition: Option<ICoreWebView2CompositionController>,
    dcomp: Option<DCompHost>,
    webview: Option<ICoreWebView2>,
    cursor: HCURSOR,
    host_hovering: bool,
    host_tracking_leave: bool,
    last_bounds: (i32, i32),
    last_controller_bounds: (i32, i32),
    next_grow_generation: u64,
    pending_grow: Option<PendingGrow>,
    counted_visible: bool,
    last_visible: Option<bool>,
    wrapper_url: String,
    wrapper_html: String,
    wrapper_served: bool,
    expected_nav_id: Option<u64>,
    allowed_frame_origin: String,
    allowed_frame_path: String,
    iframe_url: String,
    base_url: String,
    bg_css: String,
    pending_theme_json: String,
    zoom: f64,
    main_loaded: bool,
}

struct Inner {
    entry_key: String,
    title: String,
    contain_scroll: bool,
    corner_radius: f64,
    inbox: Arc<EventInbox>,
    state: RefCell<State>,
}

pub(super) struct PlatformWebView {
    inner: Rc<Inner>,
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
        corner_radius: f64,
        entry_key: String,
        inbox: Arc<EventInbox>,
    ) -> Option<Self> {
        if !is_webview2_runtime_available() {
            return None;
        }
        let wh = slot.window_handle().ok()?;
        let RawWindowHandle::Win32(win32) = wh.as_raw() else {
            return None;
        };
        let container_hwnd = HWND(win32.hwnd.get() as *mut _);
        if !is_live_hwnd(container_hwnd) {
            return None;
        }
        // SAFETY: `container_hwnd` is a live Win32 child window created by Rune's `NativeView`.
        let clip_hwnd = unsafe { GetParent(container_hwnd) }.ok()?;
        if !is_live_hwnd(clip_hwnd) {
            return None;
        }
        // SAFETY: reads `clip_hwnd`'s current parent (Rune's `HWND_MESSAGE` parking window before
        // the first frame presents).
        let initial_clip_parent = unsafe { GetParent(clip_hwnd) }.ok();
        let parking_hwnd = (!slot.in_window())
            .then_some(initial_clip_parent)
            .flatten()
            .filter(|&h| !h.is_invalid());

        let hinstance = current_hinstance();
        if !ensure_host_class(hinstance) {
            return None;
        }
        let (init_w, init_h) = client_size(container_hwnd);
        // SAFETY: `HOST_CLASS` is registered above and `container_hwnd` is a live window owned by
        // the current UI thread.
        let host_hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                HOST_CLASS,
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                init_w,
                init_h,
                Some(container_hwnd),
                None,
                Some(hinstance),
                None,
            )
        }
        .ok()?;

        let zoom = if initial_zoom.is_finite() && (0.2..=4.0).contains(&initial_zoom) {
            initial_zoom
        } else {
            1.0
        };
        let corner_radius = if corner_radius.is_finite() && corner_radius > 0.0 {
            corner_radius.min(64.0)
        } else {
            0.0
        };
        let inner = Rc::new(Inner {
            entry_key,
            title: title.to_owned(),
            contain_scroll,
            corner_radius,
            inbox,
            state: RefCell::new(State {
                destroyed: false,
                start_posted: false,
                env_requested: false,
                slot: Some(slot.clone()),
                clip_hwnd,
                container_hwnd,
                container_subclassed: false,
                parking_hwnd,
                clip_subclass: None,
                host_hwnd,
                attached_parent: None,
                top_hwnd: None,
                env: None,
                controller: None,
                composition: None,
                dcomp: None,
                webview: None,
                cursor: HCURSOR::default(),
                host_hovering: false,
                host_tracking_leave: false,
                last_bounds: (init_w, init_h),
                last_controller_bounds: (init_w, init_h),
                next_grow_generation: 0,
                pending_grow: None,
                counted_visible: false,
                last_visible: None,
                wrapper_url: String::new(),
                wrapper_html: String::new(),
                wrapper_served: false,
                expected_nav_id: None,
                allowed_frame_origin: String::new(),
                allowed_frame_path: String::new(),
                iframe_url: iframe_url.to_owned(),
                base_url: base_url.to_owned(),
                bg_css: sanitize_css_bg(bg_css),
                pending_theme_json: theme_json.to_owned(),
                zoom,
                main_loaded: false,
            }),
        });

        HOST_VIEWS.with(|map| {
            map.borrow_mut()
                .insert(host_hwnd.0 as usize, Rc::downgrade(&inner));
        });

        let clip_ctx = Rc::new(ClipSubclassCtx {
            inner: Rc::downgrade(&inner),
            contain_scroll,
            installed: Cell::new(false),
        });
        let raw_ctx = Rc::into_raw(Rc::clone(&clip_ctx));
        // SAFETY: `clip_hwnd` is live on this UI thread; `raw_ctx` is reclaimed exactly once when
        // removed in `PlatformWebView::drop` or `WM_NCDESTROY`, gated on `clip_ctx.installed`.
        let attached = unsafe {
            SetWindowSubclass(
                clip_hwnd,
                Some(clip_subclass_proc),
                CLIP_SUBCLASS_ID,
                raw_ctx as usize,
            )
        }
        .as_bool();
        if !attached {
            // SAFETY: `SetWindowSubclass` failed so Windows never took ownership of `raw_ctx`.
            unsafe { drop(Rc::from_raw(raw_ctx)) };
            let _ = HOST_VIEWS.try_with(|map| map.borrow_mut().remove(&(host_hwnd.0 as usize)));
            // SAFETY: `host_hwnd` was just created on this thread.
            unsafe {
                let _ = DestroyWindow(host_hwnd);
            }
            return None;
        }
        clip_ctx.installed.set(true);
        // SAFETY: `container_hwnd` is live on this UI thread; subclass holds no raw allocation
        // and is removed on `WM_NCDESTROY` or `PlatformWebView::drop` while `slot` is still alive.
        let container_subclassed = unsafe {
            SetWindowSubclass(
                container_hwnd,
                Some(container_subclass_proc),
                CONTAINER_SUBCLASS_ID,
                usize::from(contain_scroll),
            )
        }
        .as_bool();
        {
            let mut st = inner.state.borrow_mut();
            st.clip_subclass = Some((clip_ctx, raw_ctx));
            st.container_subclassed = container_subclassed;
        }

        slot.set_occupied(true);
        sync_host_window_state(&inner, None);

        Some(Self { inner })
    }

    pub(super) fn set_theme(&self, theme_json: &str, bg_css: &str) {
        let safe_bg = sanitize_css_bg(bg_css);
        let (controller, webview, should_eval) = {
            let mut st = self.inner.state.borrow_mut();
            if st.destroyed {
                return;
            }
            st.pending_theme_json = theme_json.to_owned();
            st.bg_css = safe_bg.clone();
            (st.controller.clone(), st.webview.clone(), st.main_loaded)
        };
        if let Some(ctrl) = controller.as_ref() {
            apply_default_background(ctrl, &safe_bg);
        }
        if let Some(wv) = webview.as_ref() {
            apply_preferred_color_scheme(wv, theme_json);
            if should_eval {
                let js = format!(
                    "try{{window.__coworkSetTheme(JSON.parse({}),{});}}catch(_){{}}",
                    json_string_literal(theme_json),
                    json_string_literal(&safe_bg),
                );
                exec_script_fire_and_forget(wv, &js);
            }
        }
    }

    pub(super) fn set_zoom(&self, zoom: f64) {
        let clamped = if zoom.is_finite() {
            zoom.clamp(0.2, 4.0)
        } else {
            1.0
        };
        let (webview, should_eval) = {
            let mut st = self.inner.state.borrow_mut();
            if st.destroyed {
                return;
            }
            st.zoom = clamped;
            (st.webview.clone(), st.main_loaded)
        };
        if should_eval && let Some(wv) = webview.as_ref() {
            let js = format!("try{{window.__coworkSetZoom({clamped:.4});}}catch(_){{}}");
            exec_script_fire_and_forget(wv, &js);
        }
    }

    pub(super) fn set_url(&self, iframe_url: &str, base_url: &str) {
        let ready = {
            let mut st = self.inner.state.borrow_mut();
            if st.destroyed {
                return;
            }
            st.iframe_url = iframe_url.to_owned();
            st.base_url = base_url.to_owned();
            st.webview.is_some()
        };
        if ready {
            load_wrapper(&self.inner);
        }
    }
}

impl Drop for PlatformWebView {
    fn drop(&mut self) {
        let (
            slot,
            clip_hwnd,
            container_hwnd,
            container_subclassed,
            clip_subclass,
            host_hwnd,
            top_hwnd,
            controller,
            composition,
            dcomp,
            webview,
            env,
        ) = {
            let mut st = self.inner.state.borrow_mut();
            st.destroyed = true;
            st.pending_grow = None;
            st.wrapper_html.clear();
            set_inline_visible_counted(self.inner.contain_scroll, &mut st, false);
            (
                st.slot.take(),
                st.clip_hwnd,
                st.container_hwnd,
                st.container_subclassed,
                st.clip_subclass.take(),
                st.host_hwnd,
                st.top_hwnd.take(),
                st.controller.take(),
                st.composition.take(),
                st.dcomp.take(),
                st.webview.take(),
                st.env.take(),
            )
        };

        if let Some(top) = top_hwnd {
            unregister_top_hook(top, &self.inner);
        }

        if container_subclassed && is_live_hwnd(container_hwnd) {
            // SAFETY: `slot` is still held, so `container_hwnd` has not been destroyed or recycled.
            unsafe {
                let _ = RemoveWindowSubclass(
                    container_hwnd,
                    Some(container_subclass_proc),
                    CONTAINER_SUBCLASS_ID,
                );
            }
        }

        if let Some((ctx, raw_ctx)) = clip_subclass
            && ctx.installed.replace(false)
            && is_live_hwnd(clip_hwnd)
        {
            // SAFETY: `installed` was still `true`, so `WM_NCDESTROY` has not run for this
            // `clip_hwnd`; reclaim the exact `Rc` passed to `SetWindowSubclass`.
            unsafe {
                if RemoveWindowSubclass(clip_hwnd, Some(clip_subclass_proc), CLIP_SUBCLASS_ID)
                    .as_bool()
                {
                    drop(Rc::from_raw(raw_ctx));
                }
            }
        }

        if let Some(comp) = composition {
            // SAFETY: detach WebView2's root visual before closing the controller or target.
            unsafe {
                let _ = comp.SetRootVisualTarget(None);
            }
        }
        if let Some(dc) = dcomp {
            // SAFETY: detach the visual from `host_hwnd`'s DirectComposition target and commit.
            unsafe {
                let _ = dc.target.SetRoot(None);
                let _ = dc.device.Commit();
            }
        }
        if let Some(ctrl) = controller {
            // SAFETY: closing the controller before destroying its host `HWND` tears down WebView2
            // cleanly on the UI thread.
            unsafe {
                let _ = ctrl.Close();
            }
        }
        drop(webview);
        drop(env);

        let _ = HOST_VIEWS.try_with(|map| map.borrow_mut().remove(&(host_hwnd.0 as usize)));
        if is_live_hwnd(host_hwnd) {
            // SAFETY: `host_hwnd` is our thread-owned child window inside Rune's container.
            unsafe {
                if GetCapture() == host_hwnd {
                    let _ = ReleaseCapture();
                }
                let _ = KillTimer(Some(host_hwnd), TIMER_NOTIFY_POS);
                let _ = KillTimer(Some(host_hwnd), TIMER_PENDING_GROW);
                let _ = KillTimer(Some(host_hwnd), TIMER_RECONCILE_BOUNDS);
                let _ = DestroyWindow(host_hwnd);
            }
        }

        // Drop our `NativeView` clone last so Rune's `clip_hwnd`/`container_hwnd` remain alive
        // throughout `controller.Close()`, `RemoveWindowSubclass`, and `DestroyWindow`.
        drop(slot);
    }
}

fn is_webview2_runtime_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let mut version = PWSTR::null();
        // SAFETY: queries the installed Evergreen WebView2 runtime version string; `take_pwstr`
        // frees the `CoTaskMem`-allocated buffer when non-null.
        let ok =
            unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) }
                .is_ok();
        let text = take_pwstr(version);
        ok && !text.trim().is_empty()
    })
}

fn ensure_ole_sta() -> bool {
    OLE_STA.with(|cell| {
        if let Some(ok) = cell.get() {
            return ok;
        }
        // SAFETY: initializes STA OLE on the UI thread for WebView2. Intentionally balanced by
        // thread/process exit rather than a TLS destructor so `OleUninitialize` never runs under
        // the Windows loader lock while WebView2 COM objects are tearing down.
        let ok = unsafe { OleInitialize(None) }.is_ok();
        cell.set(Some(ok));
        ok
    })
}

fn is_live_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    // SAFETY: `IsWindow` accepts any handle value and checks whether it is an existing window.
    unsafe { IsWindow(Some(hwnd)).as_bool() }
}

fn is_real_window_parent(parent: HWND, parking_hwnd: Option<HWND>) -> bool {
    if parent.is_invalid() || parking_hwnd == Some(parent) || !is_live_hwnd(parent) {
        return false;
    }
    // SAFETY: `parent` is live; normal top-level windows sit directly under `GetDesktopWindow()`,
    // whereas `HWND_MESSAGE` parking windows do not.
    unsafe {
        let root = GetAncestor(parent, GA_ROOT);
        !root.is_invalid() && GetAncestor(root, GA_PARENT) == GetDesktopWindow()
    }
}

fn current_hinstance() -> HINSTANCE {
    // SAFETY: `None` retrieves the current executable's module handle.
    let module = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    HINSTANCE(module.0)
}

fn ensure_host_class(hinstance: HINSTANCE) -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(host_wndproc),
            hInstance: hinstance,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            lpszClassName: HOST_CLASS,
            ..Default::default()
        };
        // SAFETY: `wc` carries a static NUL-terminated class name and a valid `WndProc`.
        if unsafe { RegisterClassExW(&wc) } != 0 {
            return true;
        }
        // SAFETY: reads thread-local Win32 error after `RegisterClassExW`.
        unsafe { GetLastError() == ERROR_CLASS_ALREADY_EXISTS }
    })
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut rc = RECT::default();
    // SAFETY: `rc` is a valid out-pointer.
    if unsafe { GetClientRect(hwnd, &mut rc) }.is_err() {
        return (0, 0);
    }
    (
        rc.right.saturating_sub(rc.left).max(0),
        rc.bottom.saturating_sub(rc.top).max(0),
    )
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn webview2_user_data_folder() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_USER_DATA_DIR.with(|slot| slot.borrow().clone()) {
        return dir;
    }
    if let Some(override_dir) = std::env::var_os("COWORK_DESKTOP_USER_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return override_dir.join("WebView2");
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(cowork_config::paths::data_local_dir)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Cowork").join("WebView2")
}

fn schedule_notify_position(host_hwnd: HWND) {
    if is_live_hwnd(host_hwnd) {
        // SAFETY: `host_hwnd` is our live thread-owned child window; calling `SetTimer` with the
        // same ID resets the debounce deadline so scrolling emits zero IPC until motion settles.
        unsafe {
            let _ = SetTimer(
                Some(host_hwnd),
                TIMER_NOTIFY_POS,
                NOTIFY_POS_DEBOUNCE_MS,
                None,
            );
        }
    }
}

fn emit_event(inner: &Inner, ev: BridgeEvent) {
    inner.inbox.push(inner.entry_key.clone(), ev);
}

fn emit_error(inner: &Inner) {
    emit_event(inner, BridgeEvent::Error);
}

fn sync_host_window_state(inner: &Rc<Inner>, explicit_visible: Option<bool>) {
    let (
        destroyed,
        clip_hwnd,
        host_hwnd,
        parking_hwnd,
        prev_parent,
        prev_top,
        controller,
        composition,
        webview,
        main_loaded,
        prev_visible,
        already_started_or_posted,
    ) = {
        let st = inner.state.borrow();
        (
            st.destroyed,
            st.clip_hwnd,
            st.host_hwnd,
            st.parking_hwnd,
            st.attached_parent,
            st.top_hwnd,
            st.controller.clone(),
            st.composition.clone(),
            st.webview.clone(),
            st.main_loaded,
            st.last_visible,
            st.env_requested || st.start_posted,
        )
    };
    if destroyed || !is_live_hwnd(clip_hwnd) || !is_live_hwnd(host_hwnd) {
        return;
    }

    // SAFETY: `clip_hwnd` is live on the current UI thread.
    let parent = unsafe { GetParent(clip_hwnd) }
        .ok()
        .filter(|h| !h.is_invalid());
    let real_parent = parent.filter(|&p| is_real_window_parent(p, parking_hwnd));
    let new_top = real_parent.and_then(|p| {
        // SAFETY: `p` is live on this UI thread.
        let root = unsafe { GetAncestor(p, GA_ROOT) };
        (!root.is_invalid()).then_some(root)
    });
    let clip_visible = explicit_visible.unwrap_or_else(|| {
        // SAFETY: `clip_hwnd` is live on this UI thread.
        unsafe { IsWindowVisible(clip_hwnd).as_bool() }
    });
    let visible = real_parent.is_some() && clip_visible;

    let parent_changed = prev_parent != real_parent;
    let top_changed = prev_top != new_top;
    let vis_changed = prev_visible != Some(visible);
    let should_post_start = real_parent.is_some() && !already_started_or_posted;

    let was_hovering = {
        let mut st = inner.state.borrow_mut();
        if st.destroyed {
            return;
        }
        st.attached_parent = real_parent;
        st.top_hwnd = new_top;
        set_inline_visible_counted(inner.contain_scroll, &mut st, visible);
        if controller.is_some() {
            st.last_visible = Some(visible);
        }
        if should_post_start {
            st.start_posted = true;
        }
        if vis_changed && !visible {
            st.host_tracking_leave = false;
            std::mem::take(&mut st.host_hovering)
        } else {
            false
        }
    };

    if top_changed {
        if let Some(old) = prev_top {
            unregister_top_hook(old, inner);
        }
        if let Some(top) = new_top {
            register_top_hook(top, inner);
        }
    }

    if let Some(ctrl) = controller.as_ref() {
        if parent_changed && real_parent.is_some() {
            // SAFETY: `host_hwnd` is live and now resides under a new top-level ancestor.
            unsafe {
                let _ = ctrl.SetParentWindow(host_hwnd);
            }
            commit_dcomp(inner);
        }
        if vis_changed {
            // SAFETY: `ctrl` is valid on this UI thread.
            unsafe {
                let _ = ctrl.SetIsVisible(visible);
            }
            if !visible {
                flush_pending_grow(inner, None);
                if was_hovering && let Some(comp) = composition.as_ref() {
                    unsafe {
                        let _ = comp.SendMouseInput(
                            COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
                            COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_NONE,
                            0,
                            POINT { x: 0, y: 0 },
                        );
                    }
                }
                if let Some(top) = new_top.or(prev_top) {
                    flush_swallowed_leave_for_top(top);
                }
                if inner.contain_scroll
                    && main_loaded
                    && let Some(wv) = webview.as_ref()
                {
                    exec_script_fire_and_forget(
                        wv,
                        "try{window.__coworkSetHovered(false);}catch(_){}",
                    );
                }
            }
        }
        if real_parent.is_some() && visible {
            if parent_changed {
                // SAFETY: `ctrl` is valid on this UI thread; sync immediately after reparenting.
                unsafe {
                    let _ = ctrl.NotifyParentWindowPositionChanged();
                }
            } else {
                schedule_notify_position(host_hwnd);
            }
        }
    }

    if should_post_start {
        // Defer WebView2 creation out of `SetParent`/`DeferWindowPos` so we never re-enter Rune's
        // frame present synchronously from a `WndProc`.
        // SAFETY: `host_hwnd` is our live thread-owned child window.
        let posted =
            unsafe { PostMessageW(Some(host_hwnd), WM_APP_START, WPARAM(0), LPARAM(0)) }.is_ok();
        if !posted {
            inner.state.borrow_mut().start_posted = false;
        }
    }
}

fn commit_dcomp(inner: &Inner) {
    let device = {
        let st = inner.state.borrow();
        (!st.destroyed)
            .then(|| st.dcomp.as_ref().map(|d| d.device.clone()))
            .flatten()
    };
    if let Some(device) = device {
        unsafe {
            let _ = device.Commit();
        }
    }
}

fn set_inline_visible_counted(contain_scroll: bool, st: &mut State, visible: bool) {
    let want = contain_scroll && !st.destroyed && visible;
    if st.counted_visible == want {
        return;
    }
    st.counted_visible = want;
    let _ = VISIBLE_INLINE_VIEWS.try_with(|c| {
        let n = c.get();
        c.set(if want {
            n.saturating_add(1)
        } else {
            n.saturating_sub(1)
        });
    });
}

fn current_dwm_frame() -> Option<u64> {
    let mut info = DWM_TIMING_INFO {
        cbSize: size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    // SAFETY: null `HWND` requests desktop-wide DWM timing info (supported since Windows 8).
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }
        .ok()
        .map(|()| info.cFrame)
}

fn dwm_flush_count(moved: bool, prev_frame: Option<u64>, cur_frame: Option<u64>) -> usize {
    if !moved {
        return 0;
    }
    // If an earlier non-moving frame was already submitted during the same DWM composition
    // interval, flush twice once to drain the 2-deep DXGI flip queue back to 0 so `SetWindowPos`
    // does not stay a full refresh ahead of the swap chain.
    if cur_frame.is_some() && cur_frame == prev_frame {
        2
    } else {
        1
    }
}

/// Waits for DWM composition after any drawn frame that moved or resized a visible inline WebView2
/// wrapper so Rune's `FRAME_LATENCY = 2` DXGI swap chain cannot queue a second frame ahead of the
/// synchronously applied `SetWindowPos` coordinates.
pub(super) fn on_frame_encoded(drawn: bool) {
    let moved = INLINE_GEOMETRY_MOVED.with(|c| c.replace(false));
    if !drawn {
        return;
    }
    if VISIBLE_INLINE_VIEWS.with(Cell::get) == 0 {
        LAST_DRAWN_DWM_FRAME.with(|c| c.set(None));
        return;
    }
    let cur = current_dwm_frame();
    let prev = LAST_DRAWN_DWM_FRAME.with(Cell::get);
    let flushes = dwm_flush_count(moved, prev, cur);
    if flushes == 0 {
        LAST_DRAWN_DWM_FRAME.with(|c| c.set(cur));
        return;
    }
    for _ in 0..flushes {
        // SAFETY: waits for DWM to finish the next composition pass; returns an error if DWM
        // composition is disabled.
        if unsafe { DwmFlush() }.is_err() {
            break;
        }
    }
    LAST_DRAWN_DWM_FRAME.with(|c| c.set(None));
}

fn pregrow_target_height_px(reported_h: f32, dpr: f64) -> (f64, i32) {
    let safe_dpr = if dpr.is_finite() && (0.25..=8.0).contains(&dpr) {
        dpr
    } else {
        1.0
    };
    let css_h = f64::from(reported_h).ceil().clamp(
        f64::from(HTML_RENDER_MIN_HEIGHT),
        f64::from(HTML_RENDER_MAX_FIT_HEIGHT),
    );
    let px = (css_h * safe_dpr).round().clamp(1.0, i32::MAX as f64) as i32;
    (css_h, px)
}

fn cancel_wrapper_await_height(webview: Option<&ICoreWebView2>) {
    if let Some(wv) = webview {
        exec_script_fire_and_forget(wv, "try{window.__coworkCancelAwaitHeight();}catch(_){}");
    }
}

fn apply_controller_bounds(
    inner: &Inner,
    controller: Option<&ICoreWebView2Controller>,
    bounds: (i32, i32),
) {
    if let Some(ctrl) = controller {
        // SAFETY: `ctrl` is valid on the UI thread; bounds are in `host_hwnd` physical pixels.
        unsafe {
            let _ = ctrl.SetBounds(RECT {
                left: 0,
                top: 0,
                right: bounds.0.max(0),
                bottom: bounds.1.max(0),
            });
        }
        commit_dcomp(inner);
    }
}

fn flush_pending_grow(inner: &Inner, expected_generation: Option<u64>) {
    let (host_hwnd, reported_h, should_reconcile) = {
        let mut st = inner.state.borrow_mut();
        let matches = st
            .pending_grow
            .as_ref()
            .is_some_and(|pg| expected_generation.is_none_or(|g| pg.generation == g));
        if !matches {
            return;
        }
        let pg = st.pending_grow.take().expect("checked above");
        let reconcile = !st.destroyed && st.last_controller_bounds != st.last_bounds;
        (
            st.host_hwnd,
            (!st.destroyed).then_some(pg.reported_h),
            reconcile,
        )
    };
    if is_live_hwnd(host_hwnd) {
        unsafe {
            let _ = KillTimer(Some(host_hwnd), TIMER_PENDING_GROW);
            if should_reconcile {
                let _ = SetTimer(
                    Some(host_hwnd),
                    TIMER_RECONCILE_BOUNDS,
                    RECONCILE_BOUNDS_DELAY_MS,
                    None,
                );
            }
        }
    }
    if let Some(h) = reported_h {
        emit_event(inner, BridgeEvent::Size(h));
    }
}

fn reconcile_controller_bounds(inner: &Inner) {
    let action = {
        let mut st = inner.state.borrow_mut();
        if st.destroyed || st.pending_grow.is_some() || st.last_controller_bounds == st.last_bounds
        {
            None
        } else {
            st.last_controller_bounds = st.last_bounds;
            Some((st.controller.clone(), st.last_bounds))
        }
    };
    if let Some((controller, bounds)) = action {
        apply_controller_bounds(inner, controller.as_ref(), bounds);
    }
}

fn sync_bounds(inner: &Rc<Inner>) {
    let host_hwnd = {
        let st = inner.state.borrow();
        if st.destroyed {
            return;
        }
        st.host_hwnd
    };
    if !is_live_hwnd(host_hwnd) {
        return;
    }
    let (w, h) = client_size(host_hwnd);
    let (controller, webview_to_cancel, kill_grow_timer, kill_reconcile_timer, desired_if_changed) = {
        let mut st = inner.state.borrow_mut();
        if st.destroyed {
            return;
        }
        let host_changed = (w, h) != st.last_bounds;
        if host_changed {
            st.last_bounds = (w, h);
        }
        let mut cancel_wv = None;
        let mut kill_grow = false;
        if let Some(pg) = st.pending_grow.as_ref()
            && (pg.width_px != w || h >= pg.target_h_px.saturating_sub(2))
        {
            st.pending_grow = None;
            cancel_wv = st.webview.clone();
            kill_grow = true;
        }
        let desired = if let Some(pg) = st.pending_grow.as_ref() {
            (w, pg.target_h_px.max(h))
        } else {
            (w, h)
        };
        let kill_reconcile = st.pending_grow.is_none() && desired == (w, h);
        let ctrl_changed = desired != st.last_controller_bounds;
        if !host_changed && !ctrl_changed && !kill_grow {
            return;
        }
        if ctrl_changed {
            st.last_controller_bounds = desired;
        }
        (
            ctrl_changed.then(|| st.controller.clone()).flatten(),
            cancel_wv,
            kill_grow,
            kill_reconcile,
            ctrl_changed.then_some(desired),
        )
    };
    if kill_grow_timer || kill_reconcile_timer {
        unsafe {
            if kill_grow_timer {
                let _ = KillTimer(Some(host_hwnd), TIMER_PENDING_GROW);
            }
            if kill_reconcile_timer {
                let _ = KillTimer(Some(host_hwnd), TIMER_RECONCILE_BOUNDS);
            }
        }
    }
    cancel_wrapper_await_height(webview_to_cancel.as_ref());
    if let (Some(ctrl), Some(desired)) = (controller.as_ref(), desired_if_changed) {
        apply_controller_bounds(inner, Some(ctrl), desired);
        schedule_notify_position(host_hwnd);
    }
}

fn start_deferred(inner: &Rc<Inner>) {
    let should_acquire = {
        let mut st = inner.state.borrow_mut();
        st.start_posted = false;
        if st.destroyed || st.env_requested || !is_live_hwnd(st.host_hwnd) {
            return;
        }
        // SAFETY: checks whether `clip_hwnd` is still attached to a real top-level window.
        let in_window = is_live_hwnd(st.clip_hwnd)
            && unsafe { GetParent(st.clip_hwnd) }
                .ok()
                .is_some_and(|p| is_real_window_parent(p, st.parking_hwnd));
        if !in_window {
            return;
        }
        st.env_requested = true;
        true
    };
    if !should_acquire {
        return;
    }
    if !ensure_ole_sta() {
        emit_error(inner);
        return;
    }
    acquire_shared_environment(inner);
}

fn acquire_shared_environment(inner: &Rc<Inner>) {
    let existing = SHARED_ENV.with(|slot| match &mut *slot.borrow_mut() {
        EnvSlot::Ready(env) => Some(Some(env.clone())),
        EnvSlot::Pending(waiters) => {
            waiters.push(Rc::downgrade(inner));
            Some(None)
        }
        state @ EnvSlot::Idle => {
            *state = EnvSlot::Pending(vec![Rc::downgrade(inner)]);
            None
        }
    });

    if let Some(maybe_env) = existing {
        if let Some(env) = maybe_env {
            start_controller(inner, env);
        }
        return;
    }

    let user_data_dir = webview2_user_data_folder();
    let _ = std::fs::create_dir_all(&user_data_dir);
    let user_data_wide = to_wide(&user_data_dir.to_string_lossy());
    let options: ICoreWebView2EnvironmentOptions = CoreWebView2EnvironmentOptions::default().into();

    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(|result, maybe_env| {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let waiters = SHARED_ENV.with(|slot| {
                    let prev = std::mem::take(&mut *slot.borrow_mut());
                    let waiters = match prev {
                        EnvSlot::Pending(list) => list,
                        other => {
                            *slot.borrow_mut() = other;
                            Vec::new()
                        }
                    };
                    if let (Ok(()), Some(env)) = (&result, &maybe_env) {
                        *slot.borrow_mut() = EnvSlot::Ready(env.clone());
                    }
                    waiters
                });

                match (result, maybe_env) {
                    (Ok(()), Some(env)) => {
                        if let Ok(env5) = env.cast::<ICoreWebView2Environment5>() {
                            let mut token = 0;
                            let exit_handler =
                                BrowserProcessExitedEventHandler::create(Box::new(|_, _| {
                                    let _ = SHARED_ENV.try_with(|slot| {
                                        *slot.borrow_mut() = EnvSlot::Idle;
                                    });
                                    Ok(())
                                }));
                            // SAFETY: `env5` is valid on the UI thread.
                            unsafe {
                                let _ = env5.add_BrowserProcessExited(&exit_handler, &mut token);
                            }
                        }
                        for weak in waiters {
                            if let Some(view) = weak.upgrade() {
                                start_controller(&view, env.clone());
                            }
                        }
                    }
                    _ => {
                        for weak in waiters {
                            if let Some(view) = weak.upgrade() {
                                emit_error(&view);
                            }
                        }
                    }
                }
            }));
            Ok(())
        }));

    // SAFETY: `user_data_wide` is NUL-terminated for the synchronous start of the async call, and
    // `options` / `handler` are valid COM objects on this STA thread.
    let started = unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(user_data_wide.as_ptr()),
            &options,
            &handler,
        )
    };
    if started.is_err() {
        let waiters = SHARED_ENV.with(|slot| match std::mem::take(&mut *slot.borrow_mut()) {
            EnvSlot::Pending(list) => list,
            other => {
                *slot.borrow_mut() = other;
                Vec::new()
            }
        });
        for weak in waiters {
            if let Some(view) = weak.upgrade() {
                emit_error(&view);
            }
        }
    }
}

fn create_dcomp_host(host_hwnd: HWND) -> Option<DCompHost> {
    // SAFETY: `host_hwnd` is a live thread-owned child `HWND`; `DCompositionCreateDevice2(None)`
    // requires no DXGI device on Windows 8.1+ and binds WebView2's composition visual to `host_hwnd`.
    unsafe {
        let device: IDCompositionDevice = DCompositionCreateDevice2(None).ok()?;
        let target = device.CreateTargetForHwnd(host_hwnd, true).ok()?;
        let visual = device.CreateVisual().ok()?;
        target.SetRoot(&visual).ok()?;
        device.Commit().ok()?;
        Some(DCompHost {
            device,
            target,
            visual,
        })
    }
}

fn start_controller(inner: &Rc<Inner>, env: ICoreWebView2Environment) {
    let (host_hwnd, bg_css, destroyed) = {
        let st = inner.state.borrow();
        (st.host_hwnd, st.bg_css.clone(), st.destroyed)
    };
    if destroyed || !is_live_hwnd(host_hwnd) {
        return;
    }

    // Inline embeds use windowless DirectComposition hosting so WebView2 creates no out-of-process
    // input `HWND` and vertical wheel / touchpad `DM_POINTERHITTEST` flow natively to Rune.
    if inner.contain_scroll
        && let Some(dcomp) = create_dcomp_host(host_hwnd)
        && try_start_composition_controller(inner, &env, host_hwnd, &bg_css, dcomp)
    {
        return;
    }

    let weak = Rc::downgrade(inner);
    let env_for_cb = env.clone();
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, maybe_ctrl| {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                match (result, maybe_ctrl, weak.upgrade()) {
                    (Ok(()), Some(ctrl), Some(view)) => {
                        on_controller_created(&view, env_for_cb, ctrl, None, None)
                    }
                    (Ok(()), Some(ctrl), None) => {
                        // SAFETY: view was dropped while controller creation was in flight.
                        unsafe {
                            let _ = ctrl.Close();
                        }
                    }
                    (_, _, Some(view)) => emit_error(&view),
                    _ => {}
                }
            }));
            Ok(())
        },
    ));

    // Prefer InPrivate mode (non-persistent session) when the runtime supports `Environment10`.
    let created = if let Ok(env10) = env.cast::<ICoreWebView2Environment10>()
        && let Ok(opts) = unsafe { env10.CreateCoreWebView2ControllerOptions() }
    {
        // SAFETY: configures isolated InPrivate profile before controller creation.
        unsafe {
            let _ = opts.SetIsInPrivateModeEnabled(true);
            let _ = opts
                .cast::<ICoreWebView2ControllerOptions3>()
                .and_then(|o3| o3.SetDefaultBackgroundColor(parse_webview2_color(&bg_css)));
            env10.CreateCoreWebView2ControllerWithOptions(host_hwnd, &opts, &handler)
        }
    } else {
        // SAFETY: fallback for older runtimes lacking `ICoreWebView2Environment10`.
        unsafe { env.CreateCoreWebView2Controller(host_hwnd, &handler) }
    };

    if created.is_err() {
        emit_error(inner);
    }
}

fn try_start_composition_controller(
    inner: &Rc<Inner>,
    env: &ICoreWebView2Environment,
    host_hwnd: HWND,
    bg_css: &str,
    dcomp: DCompHost,
) -> bool {
    let weak = Rc::downgrade(inner);
    let env_for_cb = env.clone();
    let handler = CreateCoreWebView2CompositionControllerCompletedHandler::create(Box::new(
        move |result, maybe_comp| {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                match (result, maybe_comp, weak.upgrade()) {
                    (Ok(()), Some(comp), Some(view)) => {
                        if let Ok(ctrl) = comp.cast::<ICoreWebView2Controller>()
                            && unsafe {
                                comp.SetRootVisualTarget(&dcomp.visual)
                                    .and_then(|()| dcomp.device.Commit())
                            }
                            .is_ok()
                        {
                            on_controller_created(&view, env_for_cb, ctrl, Some(comp), Some(dcomp));
                        } else {
                            unsafe {
                                let _ = comp.SetRootVisualTarget(None);
                                let _ = dcomp.target.SetRoot(None);
                                let _ = dcomp.device.Commit();
                                if let Ok(ctrl) = comp.cast::<ICoreWebView2Controller>() {
                                    let _ = ctrl.Close();
                                }
                            }
                            emit_error(&view);
                        }
                    }
                    (Ok(()), Some(comp), None) => unsafe {
                        let _ = comp.SetRootVisualTarget(None);
                        let _ = dcomp.target.SetRoot(None);
                        let _ = dcomp.device.Commit();
                        if let Ok(ctrl) = comp.cast::<ICoreWebView2Controller>() {
                            let _ = ctrl.Close();
                        }
                    },
                    (_, _, Some(view)) => {
                        unsafe {
                            let _ = dcomp.target.SetRoot(None);
                            let _ = dcomp.device.Commit();
                        }
                        emit_error(&view);
                    }
                    _ => unsafe {
                        let _ = dcomp.target.SetRoot(None);
                        let _ = dcomp.device.Commit();
                    },
                }
            }));
            Ok(())
        },
    ));

    if let Ok(env10) = env.cast::<ICoreWebView2Environment10>()
        && let Ok(opts) = unsafe { env10.CreateCoreWebView2ControllerOptions() }
    {
        unsafe {
            let _ = opts.SetIsInPrivateModeEnabled(true);
            let _ = opts
                .cast::<ICoreWebView2ControllerOptions3>()
                .and_then(|o3| o3.SetDefaultBackgroundColor(parse_webview2_color(bg_css)));
            return env10
                .CreateCoreWebView2CompositionControllerWithOptions(host_hwnd, &opts, &handler)
                .is_ok();
        }
    }
    if let Ok(env3) = env.cast::<ICoreWebView2Environment3>() {
        return unsafe { env3.CreateCoreWebView2CompositionController(host_hwnd, &handler) }
            .is_ok();
    }
    false
}

fn on_controller_created(
    inner: &Rc<Inner>,
    env: ICoreWebView2Environment,
    controller: ICoreWebView2Controller,
    composition: Option<ICoreWebView2CompositionController>,
    dcomp: Option<DCompHost>,
) {
    let (host_hwnd, clip_hwnd, parking_hwnd, bg_css, theme_json, destroyed) = {
        let st = inner.state.borrow();
        (
            st.host_hwnd,
            st.clip_hwnd,
            st.parking_hwnd,
            st.bg_css.clone(),
            st.pending_theme_json.clone(),
            st.destroyed,
        )
    };
    if destroyed || !is_live_hwnd(host_hwnd) {
        // SAFETY: view was torn down before the controller callback ran.
        unsafe {
            if let Some(comp) = composition {
                let _ = comp.SetRootVisualTarget(None);
            }
            if let Some(dc) = dcomp {
                let _ = dc.target.SetRoot(None);
                let _ = dc.device.Commit();
            }
            let _ = controller.Close();
        }
        return;
    }

    // SAFETY: `controller` was just created on this UI thread.
    let Ok(webview) = (unsafe { controller.CoreWebView2() }) else {
        unsafe {
            if let Some(comp) = composition {
                let _ = comp.SetRootVisualTarget(None);
            }
            if let Some(dc) = dcomp {
                let _ = dc.target.SetRoot(None);
                let _ = dc.device.Commit();
            }
            let _ = controller.Close();
        }
        emit_error(inner);
        return;
    };

    configure_settings(&webview);
    apply_default_background(&controller, &bg_css);
    apply_preferred_color_scheme(&webview, &theme_json);

    let (w, h) = client_size(host_hwnd);
    // SAFETY: `clip_hwnd` is live on this UI thread.
    let visible = unsafe {
        GetParent(clip_hwnd)
            .ok()
            .is_some_and(|p| is_real_window_parent(p, parking_hwnd))
            && IsWindowVisible(clip_hwnd).as_bool()
    };

    // SAFETY: `controller` is live on this UI thread.
    unsafe {
        let _ = controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        });
        let _ = controller.SetIsVisible(visible);
        if visible {
            let _ = controller.NotifyParentWindowPositionChanged();
        }
    }

    if let Some(comp) = composition.as_ref() {
        let mut cur = HCURSOR::default();
        if unsafe { comp.Cursor(&mut cur) }.is_ok() {
            inner.state.borrow_mut().cursor = cur;
        }
        let weak = Rc::downgrade(inner);
        let mut cursor_token = 0;
        let cursor_handler = CursorChangedEventHandler::create(Box::new(move |sender, _| {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let (Some(comp), Some(view)) = (sender, weak.upgrade()) else {
                    return;
                };
                let mut next = HCURSOR::default();
                if unsafe { comp.Cursor(&mut next) }.is_err() {
                    return;
                }
                let hovering = {
                    let mut st = view.state.borrow_mut();
                    st.cursor = next;
                    st.host_hovering && !st.destroyed
                };
                if hovering && !next.is_invalid() {
                    unsafe {
                        let _ = SetCursor(Some(next));
                    }
                }
            }));
            Ok(())
        }));
        unsafe {
            let _ = comp.add_CursorChanged(&cursor_handler, &mut cursor_token);
        }
    }

    {
        let mut st = inner.state.borrow_mut();
        if st.destroyed {
            drop(st);
            unsafe {
                if let Some(comp) = composition {
                    let _ = comp.SetRootVisualTarget(None);
                }
                if let Some(dc) = dcomp {
                    let _ = dc.target.SetRoot(None);
                    let _ = dc.device.Commit();
                }
                let _ = controller.Close();
            }
            return;
        }
        st.env = Some(env);
        st.controller = Some(controller.clone());
        st.composition = composition;
        st.dcomp = dcomp;
        st.webview = Some(webview.clone());
        st.last_bounds = (w, h);
        st.last_controller_bounds = (w, h);
        st.last_visible = Some(visible);
        set_inline_visible_counted(inner.contain_scroll, &mut st, visible);
    }

    install_webview_handlers(inner, &controller, &webview);
    load_wrapper(inner);
}

fn configure_settings(webview: &ICoreWebView2) {
    // SAFETY: `webview` is valid on this UI thread; `.cast()` checks optional settings interfaces.
    unsafe {
        let Ok(settings) = webview.Settings() else {
            return;
        };
        let _ = settings.SetIsScriptEnabled(true);
        let _ = settings.SetAreDefaultScriptDialogsEnabled(false);
        let _ = settings.SetIsWebMessageEnabled(true);
        let _ = settings.SetAreDefaultContextMenusEnabled(true);
        let _ = settings.SetAreDevToolsEnabled(false);
        let _ = settings.SetIsStatusBarEnabled(false);
        let _ = settings.SetAreHostObjectsAllowed(false);
        let _ = settings.SetIsBuiltInErrorPageEnabled(false);
        let _ = settings.SetIsZoomControlEnabled(false);
        if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
            let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
        }
        if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = s4.SetIsGeneralAutofillEnabled(false);
            let _ = s4.SetIsPasswordAutosaveEnabled(false);
        }
        if let Ok(s5) = settings.cast::<ICoreWebView2Settings5>() {
            let _ = s5.SetIsPinchZoomEnabled(false);
        }
        if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
            let _ = s6.SetIsSwipeNavigationEnabled(false);
        }
        if let Ok(s8) = settings.cast::<ICoreWebView2Settings8>() {
            let _ = s8.SetIsReputationCheckingRequired(false);
        }
    }
}

fn install_webview_handlers(
    inner: &Rc<Inner>,
    controller: &ICoreWebView2Controller,
    webview: &ICoreWebView2,
) {
    let mut token = 0;

    // 1. Focus traversal (Tab / Shift+Tab back into Rune's focus order).
    let weak = Rc::downgrade(inner);
    let move_focus = MoveFocusRequestedEventHandler::create(Box::new(move |_, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                return;
            };
            let mut reason = Default::default();
            if unsafe { args.Reason(&mut reason) }.is_err() {
                return;
            }
            if reason == COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT
                || reason == COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS
            {
                let slot = view.state.borrow().slot.clone();
                if let Some(slot) = slot {
                    slot.tabbed_out(reason == COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS);
                    unsafe {
                        let _ = args.SetHandled(true);
                    }
                }
            }
        }));
        Ok(())
    }));
    unsafe {
        let _ = controller.add_MoveFocusRequested(&move_focus, &mut token);
    }

    // 2. Fullscreen zoom shortcuts (Ctrl + / - / 0) even when focus sits inside the iframe.
    if !inner.contain_scroll {
        let weak = Rc::downgrade(inner);
        let accel = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                    return;
                };
                let (mut kind, mut vk) = (Default::default(), 0u32);
                if unsafe {
                    args.KeyEventKind(&mut kind)
                        .and_then(|()| args.VirtualKey(&mut vk))
                }
                .is_err()
                {
                    return;
                }
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                {
                    return;
                }
                let (ctrl, alt, shift) = unsafe {
                    (
                        (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0,
                        (GetKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0,
                        (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0,
                    )
                };
                if let Some(delta) = fullscreen_zoom_delta(vk as u16, ctrl, alt, shift) {
                    emit_event(&view, BridgeEvent::Zoom(delta));
                    unsafe {
                        let _ = args.SetHandled(true);
                    }
                }
            }));
            Ok(())
        }));
        unsafe {
            let _ = controller.add_AcceleratorKeyPressed(&accel, &mut token);
        }
    }

    // 3. Deliver the single-use same-origin wrapper document without hitting the server, and
    // block file://, embedded userinfo, and private/loopback/reserved subresource URLs (excluding
    // the active iframe render document itself).
    enum ResourceAction {
        ServeWrapper(ICoreWebView2Environment, String),
        Block(ICoreWebView2Environment),
        Allow,
    }
    let weak = Rc::downgrade(inner);
    let web_res = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                return;
            };
            let mut ctx = Default::default();
            let is_doc = unsafe { args.ResourceContext(&mut ctx) }.is_ok()
                && ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT;
            let Ok(req) = (unsafe { args.Request() }) else {
                return;
            };
            let mut raw_uri = PWSTR::null();
            if unsafe { req.Uri(&mut raw_uri) }.is_err() {
                return;
            }
            let uri = take_pwstr(raw_uri);
            let action = {
                let mut st = view.state.borrow_mut();
                if st.destroyed {
                    ResourceAction::Allow
                } else if is_doc && !st.wrapper_served && st.wrapper_url == uri {
                    st.wrapper_served = true;
                    match st.env.clone() {
                        Some(env) => ResourceAction::ServeWrapper(env, st.wrapper_html.clone()),
                        None => ResourceAction::Allow,
                    }
                } else if is_doc
                    && is_allowed_subframe_url(
                        &uri,
                        &st.allowed_frame_origin,
                        &st.allowed_frame_path,
                    )
                {
                    ResourceAction::Allow
                } else if is_blocked_subresource_url(&uri) {
                    match st.env.clone() {
                        Some(env) => ResourceAction::Block(env),
                        None => ResourceAction::Allow,
                    }
                } else {
                    ResourceAction::Allow
                }
            };
            match action {
                ResourceAction::ServeWrapper(env, html) => {
                    let bytes = html.as_bytes();
                    // SAFETY: `SHCreateMemStream` copies `bytes` into an owned COM `IStream`.
                    let Some(stream) = (unsafe { SHCreateMemStream(Some(bytes)) }) else {
                        return;
                    };
                    // SAFETY: `env` and `stream` are valid COM objects on this UI thread.
                    if let Ok(resp) = unsafe {
                        env.CreateWebResourceResponse(
                            &stream,
                            200,
                            w!("OK"),
                            WRAPPER_RESPONSE_HEADERS,
                        )
                    } {
                        unsafe {
                            let _ = args.SetResponse(&resp);
                        }
                    }
                }
                ResourceAction::Block(env) => {
                    // SAFETY: `SHCreateMemStream` allocates an empty owned COM `IStream`.
                    let Some(stream) = (unsafe { SHCreateMemStream(Some(b"".as_slice())) }) else {
                        return;
                    };
                    // SAFETY: `env` and `stream` are valid COM objects on this UI thread.
                    if let Ok(resp) = unsafe {
                        env.CreateWebResourceResponse(
                            &stream,
                            403,
                            w!("Forbidden"),
                            BLOCKED_RESPONSE_HEADERS,
                        )
                    } {
                        unsafe {
                            let _ = args.SetResponse(&resp);
                        }
                    }
                }
                ResourceAction::Allow => {}
            }
        }));
        Ok(())
    }));
    unsafe {
        let _ = webview.add_WebResourceRequested(&web_res, &mut token);
        // Use `ICoreWebView2_22` with `DOCUMENT` source kinds so requests from the opaque-origin
        // sandboxed iframe (isolated out-of-process since WebView2 132) and dedicated workers
        // also fire `WebResourceRequested`; fall back on older runtimes.
        if webview
            .cast::<ICoreWebView2_22>()
            .and_then(|wv22| {
                wv22.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT,
                )
            })
            .is_err()
        {
            let _ = webview
                .AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL);
        }
    }

    // 4. Main-frame navigation gate: only allow the pending wrapper URL (or about:blank).
    let weak = Rc::downgrade(inner);
    let nav_start = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                return;
            };
            let mut raw_uri = PWSTR::null();
            if unsafe { args.Uri(&mut raw_uri) }.is_err() {
                return;
            }
            let uri = take_pwstr(raw_uri);
            let mut user_init = windows_core::BOOL(0);
            let _ = unsafe { args.IsUserInitiated(&mut user_init) };
            let mut nav_id = 0u64;
            let _ = unsafe { args.NavigationId(&mut nav_id) };

            let (allowed, open_external) = {
                let mut st = view.state.borrow_mut();
                if st.destroyed {
                    (false, false)
                } else if !st.main_loaded && (uri == st.wrapper_url || uri == "about:blank") {
                    if uri == st.wrapper_url {
                        st.expected_nav_id = Some(nav_id);
                    }
                    (true, false)
                } else {
                    let ext =
                        user_init.as_bool() && uri != st.wrapper_url && is_http_or_https_str(&uri);
                    (false, ext)
                }
            };
            if !allowed {
                unsafe {
                    let _ = args.SetCancel(true);
                }
                if open_external {
                    emit_event(&view, BridgeEvent::OpenLink(uri));
                }
            }
        }));
        Ok(())
    }));
    unsafe {
        let _ = webview.add_NavigationStarting(&nav_start, &mut token);
    }

    // 5. Subframe navigation gate: allow only the render's origin + path, about:, data:, or blob:.
    let weak = Rc::downgrade(inner);
    let frame_nav = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                return;
            };
            let mut raw_uri = PWSTR::null();
            if unsafe { args.Uri(&mut raw_uri) }.is_err() {
                return;
            }
            let uri = take_pwstr(raw_uri);
            let mut user_init = windows_core::BOOL(0);
            let _ = unsafe { args.IsUserInitiated(&mut user_init) };

            let (allowed, open_external) = {
                let st = view.state.borrow();
                if st.destroyed {
                    (false, false)
                } else if is_allowed_subframe_url(
                    &uri,
                    &st.allowed_frame_origin,
                    &st.allowed_frame_path,
                ) {
                    (true, false)
                } else {
                    (false, user_init.as_bool() && is_http_or_https_str(&uri))
                }
            };
            if !allowed {
                unsafe {
                    let _ = args.SetCancel(true);
                }
                if open_external {
                    emit_event(&view, BridgeEvent::OpenLink(uri));
                }
            }
        }));
        Ok(())
    }));
    unsafe {
        let _ = webview.add_FrameNavigationStarting(&frame_nav, &mut token);
    }

    // 6. Main-frame navigation completion: apply pending theme/zoom or report load failure.
    let weak = Rc::downgrade(inner);
    let nav_done = NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                return;
            };
            let (mut ok, mut status, mut nav_id) =
                (windows_core::BOOL(0), Default::default(), 0u64);
            let _ = unsafe { args.IsSuccess(&mut ok) };
            let _ = unsafe { args.WebErrorStatus(&mut status) };
            let _ = unsafe { args.NavigationId(&mut nav_id) };

            let action = {
                let mut st = view.state.borrow_mut();
                if st.destroyed || st.expected_nav_id != Some(nav_id) {
                    None
                } else if ok.as_bool() {
                    st.main_loaded = true;
                    Some(Ok((
                        st.pending_theme_json.clone(),
                        st.bg_css.clone(),
                        st.zoom,
                    )))
                } else if status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
                    || status == COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
                {
                    None
                } else {
                    Some(Err(()))
                }
            };

            match action {
                Some(Ok((theme_json, bg_css, zoom))) => {
                    if let Some(wv) = sender {
                        let js = format!(
                            "try{{window.__coworkSetTheme(JSON.parse({}),{});}}catch(_){{}}",
                            json_string_literal(&theme_json),
                            json_string_literal(&bg_css),
                        );
                        exec_script_fire_and_forget(&wv, &js);
                        if (zoom - 1.0).abs() > 0.001 {
                            let zjs =
                                format!("try{{window.__coworkSetZoom({zoom:.4});}}catch(_){{}}");
                            exec_script_fire_and_forget(&wv, &zjs);
                        }
                    }
                }
                Some(Err(())) => emit_error(&view),
                None => {}
            }
        }));
        Ok(())
    }));
    unsafe {
        let _ = webview.add_NavigationCompleted(&nav_done, &mut token);
    }

    // 7. JS bridge messages (main frame only, verified against `wrapper_url`).
    let weak = Rc::downgrade(inner);
    let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                return;
            };
            let mut raw_source = PWSTR::null();
            if unsafe { args.Source(&mut raw_source) }.is_err() {
                return;
            }
            let source = take_pwstr(raw_source);
            let source_ok = {
                let st = view.state.borrow();
                !st.destroyed
                    && !st.wrapper_url.is_empty()
                    && source.split('#').next() == Some(st.wrapper_url.as_str())
            };
            if !source_ok {
                return;
            }
            let mut raw_msg = PWSTR::null();
            if unsafe { args.TryGetWebMessageAsString(&mut raw_msg) }.is_err() {
                return;
            }
            let raw = take_pwstr(raw_msg);
            handle_bridge_message(&view, &raw);
        }));
        Ok(())
    }));
    unsafe {
        let _ = webview.add_WebMessageReceived(&msg_handler, &mut token);
    }

    // 8. Popup/new-window requests: suppress and route http(s) URLs to the system browser.
    let weak = Rc::downgrade(inner);
    let new_win = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                return;
            };
            unsafe {
                let _ = args.SetHandled(true);
            }
            let mut raw_uri = PWSTR::null();
            if unsafe { args.Uri(&mut raw_uri) }.is_err() {
                return;
            }
            let uri = take_pwstr(raw_uri);
            if !uri.is_empty() && is_http_or_https_str(&uri) && !view.state.borrow().destroyed {
                emit_event(&view, BridgeEvent::OpenLink(uri));
            }
        }));
        Ok(())
    }));
    unsafe {
        let _ = webview.add_NewWindowRequested(&new_win, &mut token);
    }

    // 9. Process termination / crash reporting.
    let weak = Rc::downgrade(inner);
    let proc_failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let (Some(args), Some(view)) = (args, weak.upgrade()) else {
                return;
            };
            let mut kind = Default::default();
            if unsafe { args.ProcessFailedKind(&mut kind) }.is_err() {
                return;
            }
            if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                let _ = SHARED_ENV.try_with(|slot| *slot.borrow_mut() = EnvSlot::Idle);
            }
            if matches!(
                kind,
                COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                    | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                    | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE
                    | COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED
            ) && !view.state.borrow().destroyed
            {
                emit_error(&view);
            }
        }));
        Ok(())
    }));
    unsafe {
        let _ = webview.add_ProcessFailed(&proc_failed, &mut token);
    }

    // 10. Deny all browser permissions (camera, microphone, geolocation, notifications, etc.).
    let perm_handler = PermissionRequestedEventHandler::create(Box::new(|_, args| {
        if let Some(args) = args {
            unsafe {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
            }
        }
        Ok(())
    }));
    unsafe {
        let _ = webview.add_PermissionRequested(&perm_handler, &mut token);
    }

    // 11. Block silent downloads from embedded frames.
    if let Ok(wv4) = webview.cast::<ICoreWebView2_4>() {
        let dl_handler = DownloadStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                unsafe {
                    let _ = args.SetCancel(true);
                    let _ = args.SetHandled(true);
                }
            }
            Ok(())
        }));
        unsafe {
            let _ = wv4.add_DownloadStarting(&dl_handler, &mut token);
        }
    }

    // 12. Keep only basic text-editing entries in the context menu (strip Reload/Back/Print/etc.).
    if let Ok(wv11) = webview.cast::<ICoreWebView2_11>() {
        let ctx_menu = ContextMenuRequestedEventHandler::create(Box::new(|_, args| {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let Some(args) = args else { return };
                let Ok(items) = (unsafe { args.MenuItems() }) else {
                    return;
                };
                let mut count = 0u32;
                if unsafe { items.Count(&mut count) }.is_err() {
                    return;
                }
                for idx in (0..count).rev() {
                    let keep = unsafe { items.GetValueAtIndex(idx) }
                        .ok()
                        .is_some_and(|item| {
                            let mut raw_name = PWSTR::null();
                            if unsafe { item.Name(&mut raw_name) }.is_err() {
                                return false;
                            }
                            matches!(
                                take_pwstr(raw_name).as_str(),
                                "copy" | "cut" | "paste" | "selectAll" | "undo" | "redo"
                            )
                        });
                    if !keep {
                        unsafe {
                            let _ = items.RemoveValueAtIndex(idx);
                        }
                    }
                }
                let mut remaining = 0u32;
                if unsafe { items.Count(&mut remaining) }.is_ok() && remaining == 0 {
                    unsafe {
                        let _ = args.SetHandled(true);
                    }
                }
            }));
            Ok(())
        }));
        unsafe {
            let _ = wv11.add_ContextMenuRequested(&ctx_menu, &mut token);
        }
    }
}

fn load_wrapper(inner: &Rc<Inner>) {
    let prep = {
        let mut st = inner.state.borrow_mut();
        if st.destroyed {
            return;
        }
        let Some(webview) = st.webview.clone() else {
            return;
        };
        let Some(base_origin) = origin_of_url(&st.base_url) else {
            drop(st);
            emit_error(inner);
            return;
        };
        let frame_origin = origin_of_url(&st.iframe_url).unwrap_or_default();
        let frame_path = path_of_url(&st.iframe_url).unwrap_or_default();
        let wrapper_url = format!(
            "{base_origin}{WRAPPER_PATH_PREFIX}{}",
            Uuid::new_v4().simple()
        );
        let wrapper_html = build_wrapper_html(
            &st.iframe_url,
            &inner.title,
            &st.bg_css,
            &st.pending_theme_json,
            inner.contain_scroll,
            inner.corner_radius,
        );
        st.allowed_frame_origin = frame_origin;
        st.allowed_frame_path = frame_path;
        st.wrapper_url = wrapper_url.clone();
        st.wrapper_html = wrapper_html;
        st.wrapper_served = false;
        st.main_loaded = false;
        st.expected_nav_id = None;
        let had_pending_grow = st.pending_grow.take().is_some();
        let reconcile = (st.last_controller_bounds != st.last_bounds).then(|| {
            st.last_controller_bounds = st.last_bounds;
            (st.controller.clone(), st.last_bounds)
        });
        (
            webview,
            wrapper_url,
            st.host_hwnd,
            had_pending_grow,
            reconcile,
        )
    };

    let (webview, wrapper_url, host_hwnd, had_pending_grow, reconcile) = prep;
    if (had_pending_grow || reconcile.is_some()) && is_live_hwnd(host_hwnd) {
        unsafe {
            let _ = KillTimer(Some(host_hwnd), TIMER_PENDING_GROW);
            let _ = KillTimer(Some(host_hwnd), TIMER_RECONCILE_BOUNDS);
        }
    }
    if let Some((controller, bounds)) = reconcile {
        apply_controller_bounds(inner, controller.as_ref(), bounds);
    }

    let url_wide = to_wide(&wrapper_url);
    // SAFETY: `url_wide` is NUL-terminated for the duration of `Navigate`.
    if unsafe { webview.Navigate(PCWSTR(url_wide.as_ptr())) }.is_err() {
        emit_error(inner);
    }
}

fn handle_reported_size(inner: &Rc<Inner>, reported_h: f32, dpr: f64) {
    let (target_css_h, target_h_px) = pregrow_target_height_px(reported_h, dpr);
    enum Plan {
        EmitImmediate {
            host_hwnd: HWND,
            had_pending: bool,
            cancel_wv: Option<ICoreWebView2>,
            reconcile: Option<(Option<ICoreWebView2Controller>, (i32, i32))>,
            schedule_reconcile: bool,
        },
        PreGrow {
            host_hwnd: HWND,
            controller: ICoreWebView2Controller,
            webview: ICoreWebView2,
            generation: u64,
            bounds_changed: bool,
            bounds: (i32, i32),
        },
    }
    let plan = {
        let mut st = inner.state.borrow_mut();
        if st.destroyed {
            return;
        }
        let (host_w, host_h) = st.last_bounds;
        let can_pregrow = inner.contain_scroll
            && st.main_loaded
            && st.last_visible == Some(true)
            && st.composition.is_some()
            && host_w > 0
            && host_h > 0
            && target_h_px > host_h;
        if can_pregrow
            && let (Some(controller), Some(webview)) = (st.controller.clone(), st.webview.clone())
        {
            st.next_grow_generation = st.next_grow_generation.wrapping_add(1);
            let generation = st.next_grow_generation;
            st.pending_grow = Some(PendingGrow {
                generation,
                reported_h,
                target_h_px,
                width_px: host_w,
            });
            let bounds = (host_w, target_h_px);
            let bounds_changed = st.last_controller_bounds != bounds;
            if bounds_changed {
                st.last_controller_bounds = bounds;
            }
            Plan::PreGrow {
                host_hwnd: st.host_hwnd,
                controller,
                webview,
                generation,
                bounds_changed,
                bounds,
            }
        } else {
            let had_pending = st.pending_grow.take().is_some();
            let cancel_wv = had_pending.then(|| st.webview.clone()).flatten();
            // If content returned to the current host height after an aborted pre-grow, `WM_SIZE`
            // will not fire, so restore `controller` bounds immediately; if it shrank below
            // `host_h`, let Rune's upcoming `WM_SIZE` resize it and arm a fallback reconcile timer.
            let mismatch = st.last_controller_bounds != (host_w, host_h);
            let reconcile = (mismatch && target_h_px == host_h).then(|| {
                st.last_controller_bounds = (host_w, host_h);
                (st.controller.clone(), (host_w, host_h))
            });
            let schedule_reconcile = mismatch && reconcile.is_none();
            Plan::EmitImmediate {
                host_hwnd: st.host_hwnd,
                had_pending,
                cancel_wv,
                reconcile,
                schedule_reconcile,
            }
        }
    };
    match plan {
        Plan::EmitImmediate {
            host_hwnd,
            had_pending,
            cancel_wv,
            reconcile,
            schedule_reconcile,
        } => {
            if (had_pending || reconcile.is_some() || schedule_reconcile) && is_live_hwnd(host_hwnd)
            {
                unsafe {
                    if had_pending {
                        let _ = KillTimer(Some(host_hwnd), TIMER_PENDING_GROW);
                    }
                    if reconcile.is_some() {
                        let _ = KillTimer(Some(host_hwnd), TIMER_RECONCILE_BOUNDS);
                    } else if schedule_reconcile {
                        let _ = SetTimer(
                            Some(host_hwnd),
                            TIMER_RECONCILE_BOUNDS,
                            RECONCILE_BOUNDS_DELAY_MS,
                            None,
                        );
                    }
                }
            }
            cancel_wrapper_await_height(cancel_wv.as_ref());
            if let Some((controller, bounds)) = reconcile {
                apply_controller_bounds(inner, controller.as_ref(), bounds);
            }
            emit_event(inner, BridgeEvent::Size(reported_h));
        }
        Plan::PreGrow {
            host_hwnd,
            controller,
            webview,
            generation,
            bounds_changed,
            bounds,
        } => {
            // Pre-size WebView2's composition surface while `host_hwnd`/`clip_hwnd` stay at the
            // old height so Chromium rasterizes the newly revealed rows before Rune pushes
            // following inline text down.
            if bounds_changed {
                apply_controller_bounds(inner, Some(&controller), bounds);
            }
            let js = format!(
                "try{{window.__coworkAwaitHeight({generation},{target_css_h:.0});}}catch(_){{}}"
            );
            exec_script_fire_and_forget(&webview, &js);
            if is_live_hwnd(host_hwnd) {
                unsafe {
                    let _ = KillTimer(Some(host_hwnd), TIMER_RECONCILE_BOUNDS);
                    let _ = SetTimer(
                        Some(host_hwnd),
                        TIMER_PENDING_GROW,
                        PENDING_GROW_TIMEOUT_MS,
                        None,
                    );
                }
            }
        }
    }
}

fn handle_bridge_message(inner: &Rc<Inner>, raw: &str) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    if val.get("type").and_then(Value::as_str) == Some("sizeReady") {
        if let Some(generation) = val.get("generation").and_then(Value::as_u64) {
            flush_pending_grow(inner, Some(generation));
        }
        return;
    }
    if let Some(ev) = parse_bridge_value(&val) {
        if let BridgeEvent::Size(h) = ev {
            let dpr = val.get("dpr").and_then(Value::as_f64).unwrap_or(1.0);
            handle_reported_size(inner, h, dpr);
        } else {
            emit_event(inner, ev);
        }
    }
}

/// Checks without cross-process `WM_NCHITTEST` whether any visible top-level window stacked above
/// `top_hwnd` covers `screen_pt`.
unsafe fn is_top_window_obscured_at(top_hwnd: HWND, screen_pt: POINT) -> bool {
    if unsafe { GetForegroundWindow() } == top_hwnd {
        return false;
    }
    let mut above = unsafe { GetWindow(top_hwnd, GW_HWNDPREV) }.ok();
    let mut steps = 0usize;
    while let Some(other) = above
        && !other.is_invalid()
        && steps < 256
    {
        if unsafe { IsWindowVisible(other) }.as_bool() {
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(other, &mut rc) }.is_ok()
                && unsafe { PtInRect(&rc, screen_pt) }.as_bool()
            {
                return true;
            }
        }
        above = unsafe { GetWindow(other, GW_HWNDPREV) }.ok();
        steps += 1;
    }
    false
}

/// Checks without cross-process `WM_NCHITTEST` whether `screen_pt` lies directly over a visible,
/// non-cutout pixel of `clip_hwnd` inside `top_hwnd` and is not obscured by any visible sibling
/// top-level window above `top_hwnd`.
unsafe fn is_point_over_clip(
    top_hwnd: HWND,
    clip_hwnd: HWND,
    screen_pt: POINT,
    client_pt: POINT,
) -> bool {
    let mut clip_rc = RECT::default();
    if unsafe { GetWindowRect(clip_hwnd, &mut clip_rc) }.is_err()
        || !unsafe { PtInRect(&clip_rc, screen_pt) }.as_bool()
    {
        return false;
    }
    let child = unsafe {
        ChildWindowFromPointEx(
            top_hwnd,
            client_pt,
            CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
        )
    };
    if child != clip_hwnd || unsafe { is_top_window_obscured_at(top_hwnd, screen_pt) } {
        return false;
    }
    let rgn = unsafe { CreateRectRgn(0, 0, 0, 0) };
    if !rgn.is_invalid() {
        let kind = unsafe { GetWindowRgn(clip_hwnd, rgn) };
        let inside = if kind == SIMPLEREGION || kind == COMPLEXREGION {
            unsafe { PtInRegion(rgn, screen_pt.x - clip_rc.left, screen_pt.y - clip_rc.top) }
                .as_bool()
        } else {
            true
        };
        unsafe {
            let _ = DeleteObject(HGDIOBJ(rgn.0));
        }
        return inside;
    }
    true
}

fn lookup_top_ctx(top_hwnd: HWND) -> Option<Rc<TopSubclassCtx>> {
    TOP_HOOKS
        .try_with(|map| {
            map.borrow()
                .get(&(top_hwnd.0 as usize))
                .map(|e| Rc::clone(&e.ctx))
        })
        .ok()
        .flatten()
}

fn inline_composition_host_under_cursor(
    top_hwnd: HWND,
    ctx: &TopSubclassCtx,
) -> Option<(HWND, POINT)> {
    if !is_live_hwnd(top_hwnd) {
        return None;
    }
    let mut screen_pt = POINT::default();
    if unsafe { GetCursorPos(&mut screen_pt) }.is_err() {
        return None;
    }
    let mut client_pt = screen_pt;
    if !unsafe { ScreenToClient(top_hwnd, &mut client_pt) }.as_bool() {
        return None;
    }
    let candidates: Vec<(HWND, HWND)> = ctx
        .views
        .borrow()
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|v| v.contain_scroll)
        .filter_map(|v| {
            let st = v.state.borrow();
            (!st.destroyed
                && (st.composition.is_some() || st.controller.is_none())
                && is_live_hwnd(st.clip_hwnd)
                && is_live_hwnd(st.host_hwnd))
            .then_some((st.clip_hwnd, st.host_hwnd))
        })
        .collect();
    for (clip, host) in candidates {
        if unsafe { is_point_over_clip(top_hwnd, clip, screen_pt, client_pt) } {
            return Some((host, client_pt));
        }
    }
    None
}

fn is_cursor_over_direct_client(top_hwnd: HWND) -> bool {
    let mut screen_pt = POINT::default();
    unsafe { GetCursorPos(&mut screen_pt) }.is_ok() && {
        let mut client_pt = screen_pt;
        let mut client_rc = RECT::default();
        unsafe {
            if !ScreenToClient(top_hwnd, &mut client_pt).as_bool()
                || GetClientRect(top_hwnd, &mut client_rc).is_err()
                || !PtInRect(&client_rc, client_pt).as_bool()
                || is_top_window_obscured_at(top_hwnd, screen_pt)
            {
                return false;
            }
            let child = ChildWindowFromPointEx(
                top_hwnd,
                client_pt,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            );
            if child == top_hwnd {
                return true;
            }
            // A cutout hole in `clip_hwnd`'s window region (e.g. "Scroll to bottom" pill) hits
            // `top_hwnd` directly even though `ChildWindowFromPointEx` returns `clip_hwnd`.
            !child.is_invalid() && !is_point_over_clip(top_hwnd, child, screen_pt, client_pt)
        }
    }
}

fn arm_mouse_leave_tracking(hwnd: HWND) {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: HOVER_DEFAULT,
    };
    // SAFETY: `tme` is initialized with `cbSize` and a live `HWND` owned by this thread.
    unsafe {
        let _ = TrackMouseEvent(&mut tme);
    }
}

fn pick_distinct_pointer_x(
    x: i32,
    y: i32,
    min_x: i32,
    max_x: i32,
    last: Option<(i32, i32)>,
) -> i32 {
    let clamped = x.clamp(min_x, max_x.max(min_x));
    if last == Some((clamped, y)) {
        if clamped > min_x {
            clamped - 1
        } else if clamped < max_x {
            clamped + 1
        } else {
            clamped
        }
    } else {
        clamped
    }
}

fn lparam_point(lparam: LPARAM) -> POINT {
    POINT {
        x: (lparam.0 as u32 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 as u32 >> 16) & 0xFFFF) as i16 as i32,
    }
}

fn make_lparam(x: i32, y: i32) -> LPARAM {
    let low = (x as i16) as u16 as usize;
    let high = (y as i16) as u16 as usize;
    LPARAM(((high << 16) | low) as isize)
}

/// Synchronously forwards `WM_MOUSEMOVE` directly into `top_hwnd`'s next subclass (must only be
/// called from inside `top_subclass_proc`) when `winit` previously saw `WM_MOUSELEAVE`.
unsafe fn restore_top_pointer_sync(top_hwnd: HWND, ctx: &TopSubclassCtx) {
    let mut pt = POINT::default();
    let mut rc = RECT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err()
        || !unsafe { ScreenToClient(top_hwnd, &mut pt) }.as_bool()
        || unsafe { GetClientRect(top_hwnd, &mut rc) }.is_err()
        || !unsafe { PtInRect(&rc, pt) }.as_bool()
    {
        return;
    }
    let min_x = rc.left;
    let max_x = (rc.right - 1).max(min_x);
    let tx = pick_distinct_pointer_x(pt.x, pt.y, min_x, max_x, ctx.last_top_mouse_pos.get());
    ctx.last_top_mouse_pos.set(Some((tx, pt.y)));
    ctx.top_pointer_left.set(false);
    let _ = unsafe { DefSubclassProc(top_hwnd, WM_MOUSEMOVE, WPARAM(0), make_lparam(tx, pt.y)) };
}

/// Ensures Rune's pointer on `top_hwnd` is synced to the current cursor coordinate before
/// forwarding `WM_MOUSEWHEEL` or `DM_POINTERHITTEST` from an inline `host_hwnd`. No-ops while the
/// pointer is already at the exact coordinate.
unsafe fn sync_top_pointer_to_cursor(top_hwnd: HWND) {
    let Some(ctx) = lookup_top_ctx(top_hwnd) else {
        return;
    };
    let mut pt = POINT::default();
    let mut rc = RECT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err()
        || !unsafe { ScreenToClient(top_hwnd, &mut pt) }.as_bool()
        || unsafe { GetClientRect(top_hwnd, &mut rc) }.is_err()
        || !unsafe { PtInRect(&rc, pt) }.as_bool()
    {
        return;
    }
    let left = ctx.top_pointer_left.get();
    if !left && ctx.last_top_mouse_pos.get() == Some((pt.x, pt.y)) {
        return;
    }
    let min_x = rc.left;
    let max_x = (rc.right - 1).max(min_x);
    let tx = if left {
        pick_distinct_pointer_x(pt.x, pt.y, min_x, max_x, ctx.last_top_mouse_pos.get())
    } else {
        pt.x.clamp(min_x, max_x)
    };
    let _ = unsafe {
        SendMessageW(
            top_hwnd,
            WM_MOUSEMOVE,
            Some(WPARAM(0)),
            Some(make_lparam(tx, pt.y)),
        )
    };
}

fn flush_swallowed_leave(top_hwnd: HWND, ctx: &TopSubclassCtx) {
    if !ctx.swallowed_leave.replace(false) || !is_live_hwnd(top_hwnd) {
        return;
    }
    if is_cursor_over_direct_client(top_hwnd) {
        arm_mouse_leave_tracking(top_hwnd);
    } else if inline_composition_host_under_cursor(top_hwnd, ctx).is_some() {
        ctx.swallowed_leave.set(true);
    } else {
        // SAFETY: notify winit/Rune that the pointer is outside `top_hwnd`'s client area.
        unsafe {
            let _ = PostMessageW(Some(top_hwnd), WM_MOUSELEAVE, WPARAM(0), LPARAM(0));
        }
    }
}

fn flush_swallowed_leave_for_top(top_hwnd: HWND) {
    if let Some(ctx) = lookup_top_ctx(top_hwnd) {
        flush_swallowed_leave(top_hwnd, &ctx);
    }
}

fn forward_mouse_input(
    inner: &Inner,
    host_hwnd: HWND,
    kind: COREWEBVIEW2_MOUSE_EVENT_KIND,
    wparam: WPARAM,
    lparam: LPARAM,
    lparam_is_screen: bool,
    mouse_data: u32,
) -> bool {
    let comp = {
        let st = inner.state.borrow();
        if st.destroyed {
            return false;
        }
        st.composition.clone()
    };
    let Some(comp) = comp else {
        return false;
    };
    let mut pt = lparam_point(lparam);
    if lparam_is_screen && !unsafe { ScreenToClient(host_hwnd, &mut pt) }.as_bool() {
        return false;
    }
    let vkeys = COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS((wparam.0 & 0xFFFF) as i32);
    // SAFETY: `comp` is valid on this UI thread; `pt` is in `host_hwnd` physical client pixels.
    unsafe { comp.SendMouseInput(kind, vkeys, mouse_data, pt) }.is_ok()
}

fn focus_composition_host(inner: &Inner, host_hwnd: HWND) {
    let ctrl = {
        let st = inner.state.borrow();
        if st.destroyed || st.composition.is_none() {
            return;
        }
        st.controller.clone()
    };
    unsafe {
        if GetFocus() != host_hwnd {
            // `WM_SETFOCUS` calls `MoveFocus(PROGRAMMATIC)` once `host_hwnd` gains focus.
            let _ = SetFocus(Some(host_hwnd));
        } else if let Some(ctrl) = ctrl {
            let _ = ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
    }
}

fn apply_default_background(controller: &ICoreWebView2Controller, bg_css: &str) {
    if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
        // SAFETY: `c2` is valid on the UI thread; WebView2 accepts alpha `0` or `255`.
        unsafe {
            let _ = c2.SetDefaultBackgroundColor(parse_webview2_color(bg_css));
        }
    }
}

fn apply_preferred_color_scheme(webview: &ICoreWebView2, theme_json: &str) {
    let is_light = serde_json::from_str::<Value>(theme_json)
        .ok()
        .and_then(|v| {
            v.get("appearance")
                .and_then(Value::as_str)
                .map(|s| s == "light")
        })
        .unwrap_or(false);
    let scheme = if is_light {
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT
    } else {
        COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK
    };
    if let Ok(wv13) = webview.cast::<ICoreWebView2_13>()
        && let Ok(profile) = unsafe { wv13.Profile() }
    {
        // SAFETY: `profile` is valid on this UI thread.
        unsafe {
            let _ = profile.SetPreferredColorScheme(scheme);
        }
    }
}

fn exec_script_fire_and_forget(webview: &ICoreWebView2, js: &str) {
    let wide = to_wide(js);
    // SAFETY: `wide` is NUL-terminated for the synchronous call into `ExecuteScript`.
    unsafe {
        let _ = webview.ExecuteScript(PCWSTR(wide.as_ptr()), None);
    }
}

fn register_top_hook(top_hwnd: HWND, inner: &Rc<Inner>) {
    if !is_live_hwnd(top_hwnd) {
        return;
    }
    let key = top_hwnd.0 as usize;
    TOP_HOOKS.with(|map| {
        let mut map = map.borrow_mut();
        if let Some(entry) = map.get(&key) {
            let mut views = entry.ctx.views.borrow_mut();
            views.retain(|w| w.strong_count() > 0 && w.as_ptr() != Rc::as_ptr(inner));
            views.push(Rc::downgrade(inner));
            return;
        }
        let initial_pos = {
            let mut pt = POINT::default();
            let mut rc = RECT::default();
            unsafe {
                (GetCursorPos(&mut pt).is_ok()
                    && ScreenToClient(top_hwnd, &mut pt).as_bool()
                    && GetClientRect(top_hwnd, &mut rc).is_ok()
                    && PtInRect(&rc, pt).as_bool())
                .then_some((pt.x, pt.y))
            }
        };
        let ctx = Rc::new(TopSubclassCtx {
            views: RefCell::new(vec![Rc::downgrade(inner)]),
            installed: Cell::new(false),
            swallowed_leave: Cell::new(false),
            top_pointer_left: Cell::new(false),
            last_top_mouse_pos: Cell::new(initial_pos),
        });
        let raw = Rc::into_raw(Rc::clone(&ctx));
        // SAFETY: `top_hwnd` is live on this UI thread; `raw` is reclaimed in `unregister_top_hook`
        // or `WM_NCDESTROY`, gated on `ctx.installed`.
        if unsafe {
            SetWindowSubclass(
                top_hwnd,
                Some(top_subclass_proc),
                TOP_SUBCLASS_ID,
                raw as usize,
            )
        }
        .as_bool()
        {
            ctx.installed.set(true);
            map.insert(
                key,
                TopHookEntry {
                    hwnd: top_hwnd,
                    ctx,
                    raw,
                },
            );
        } else {
            // SAFETY: `SetWindowSubclass` failed so Windows never took ownership of `raw`.
            unsafe { drop(Rc::from_raw(raw)) };
        }
    });
}

fn unregister_top_hook(top_hwnd: HWND, inner: &Rc<Inner>) {
    flush_swallowed_leave_for_top(top_hwnd);
    let key = top_hwnd.0 as usize;
    let removed = TOP_HOOKS
        .try_with(|map| {
            let mut map = map.borrow_mut();
            let empty = if let Some(entry) = map.get(&key) {
                let mut views = entry.ctx.views.borrow_mut();
                views.retain(|w| w.strong_count() > 0 && w.as_ptr() != Rc::as_ptr(inner));
                views.is_empty()
            } else {
                false
            };
            if empty { map.remove(&key) } else { None }
        })
        .ok()
        .flatten();

    if let Some(entry) = removed
        && entry.ctx.installed.replace(false)
        && is_live_hwnd(entry.hwnd)
    {
        // SAFETY: `installed` was `true`; reclaim the exact `Rc` passed to `SetWindowSubclass`.
        unsafe {
            if RemoveWindowSubclass(entry.hwnd, Some(top_subclass_proc), TOP_SUBCLASS_ID).as_bool()
            {
                drop(Rc::from_raw(entry.raw));
            }
        }
    }
}

/// Suppresses GDI copy-bits and redraw invalidation on non-visibility `SetWindowPos` updates for
/// our DirectComposition-backed clip/container wrappers so scrolling does not trigger GDI blits or
/// redundant parent `WM_PAINT` invalidations.
unsafe fn suppress_scroll_redraw_flags(lparam: LPARAM) {
    let wp = lparam.0 as *mut WINDOWPOS;
    if wp.is_null() {
        return;
    }
    let wp = unsafe { &mut *wp };
    wp.flags |= SWP_NOCOPYBITS | SWP_DEFERERASE;
    if (wp.flags & (SWP_SHOWWINDOW | SWP_HIDEWINDOW | SWP_FRAMECHANGED)).0 == 0 {
        wp.flags |= SWP_NOREDRAW;
    }
}

unsafe fn is_geometry_update(lparam: LPARAM) -> bool {
    let wp = lparam.0 as *const WINDOWPOS;
    if wp.is_null() {
        return false;
    }
    let flags = unsafe { (*wp).flags };
    let state_flags = SWP_SHOWWINDOW | SWP_HIDEWINDOW | SWP_FRAMECHANGED;
    (flags & state_flags).0 == 0 && (flags & (SWP_NOMOVE | SWP_NOSIZE)) != (SWP_NOMOVE | SWP_NOSIZE)
}

unsafe fn mark_inline_geometry_moved_if_visible(hwnd: HWND, contain_scroll: bool, lparam: LPARAM) {
    if contain_scroll
        && unsafe { is_geometry_update(lparam) }
        && unsafe { IsWindowVisible(hwnd).as_bool() }
    {
        INLINE_GEOMETRY_MOVED.with(|c| c.set(true));
    }
}

unsafe extern "system" fn container_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    data: usize,
) -> LRESULT {
    let result = catch_unwind(AssertUnwindSafe(|| {
        match msg {
            WM_WINDOWPOSCHANGING => unsafe {
                suppress_scroll_redraw_flags(lparam);
                mark_inline_geometry_moved_if_visible(hwnd, data != 0, lparam);
            },
            WM_NCDESTROY => unsafe {
                let _ = RemoveWindowSubclass(
                    hwnd,
                    Some(container_subclass_proc),
                    CONTAINER_SUBCLASS_ID,
                );
            },
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }));
    result.unwrap_or_else(|_| unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) })
}

unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = catch_unwind(AssertUnwindSafe(|| match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_WINDOWPOSCHANGING => {
            let wp = lparam.0 as *mut WINDOWPOS;
            if !wp.is_null()
                && let Some(inner) = lookup_host_view(hwnd)
            {
                let (w, h) = inner.state.borrow().last_bounds;
                let wp = unsafe { &mut *wp };
                let plain_move_or_size =
                    (wp.flags & (SWP_SHOWWINDOW | SWP_HIDEWINDOW | SWP_FRAMECHANGED)).0 == 0;
                let same_pos = (wp.flags & SWP_NOMOVE).0 != 0 || (wp.x == 0 && wp.y == 0);
                let same_size = (wp.flags & SWP_NOSIZE).0 != 0 || (wp.cx == w && wp.cy == h);
                if plain_move_or_size && same_pos && same_size {
                    // Skip redundant `SetWindowPos` emitted by Rune's `resize_direct_children` when
                    // `container_hwnd` only shifts vertically under `clip_hwnd` during scrolling.
                    wp.flags |=
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOREDRAW | SWP_NOCOPYBITS | SWP_DEFERERASE;
                    return LRESULT(0);
                }
                unsafe { suppress_scroll_redraw_flags(lparam) };
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SIZE => {
            if let Some(inner) = lookup_host_view(hwnd) {
                sync_bounds(&inner);
            }
            LRESULT(0)
        }
        WM_SETFOCUS => {
            if let Some(inner) = lookup_host_view(hwnd) {
                let ctrl = {
                    let st = inner.state.borrow();
                    (!st.destroyed && st.composition.is_some())
                        .then(|| st.controller.clone())
                        .flatten()
                };
                if let Some(ctrl) = ctrl {
                    unsafe {
                        let _ = ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                    }
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
            if let Some(inner) = lookup_host_view(hwnd) {
                let cur = {
                    let st = inner.state.borrow();
                    (!st.destroyed && st.composition.is_some()).then_some(st.cursor)
                };
                if let Some(cur) = cur
                    && !cur.is_invalid()
                {
                    unsafe {
                        let _ = SetCursor(Some(cur));
                    }
                    return LRESULT(1);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            if let Some(inner) = lookup_host_view(hwnd) {
                let need_track = {
                    let mut st = inner.state.borrow_mut();
                    if !st.destroyed && st.composition.is_some() {
                        st.host_hovering = true;
                        !std::mem::replace(&mut st.host_tracking_leave, true)
                    } else {
                        false
                    }
                };
                if need_track {
                    arm_mouse_leave_tracking(hwnd);
                }
                if forward_mouse_input(
                    &inner,
                    hwnd,
                    COREWEBVIEW2_MOUSE_EVENT_KIND_MOVE,
                    wparam,
                    lparam,
                    false,
                    0,
                ) {
                    return LRESULT(0);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSELEAVE => {
            if let Some(inner) = lookup_host_view(hwnd) {
                let (comp, top) = {
                    let mut st = inner.state.borrow_mut();
                    st.host_hovering = false;
                    st.host_tracking_leave = false;
                    (st.composition.clone(), st.top_hwnd)
                };
                if let Some(comp) = comp {
                    unsafe {
                        let _ = comp.SendMouseInput(
                            COREWEBVIEW2_MOUSE_EVENT_KIND_LEAVE,
                            COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS_NONE,
                            0,
                            POINT { x: 0, y: 0 },
                        );
                    }
                    if let Some(top) = top {
                        flush_swallowed_leave_for_top(top);
                    }
                    return LRESULT(0);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            if let Some(inner) = lookup_host_view(hwnd) {
                let (kind, data) = match msg {
                    WM_LBUTTONDOWN => (COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOWN, 0),
                    WM_RBUTTONDOWN => (COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOWN, 0),
                    WM_MBUTTONDOWN => (COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOWN, 0),
                    _ => (
                        COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOWN,
                        ((wparam.0 >> 16) & 0xFFFF) as u32,
                    ),
                };
                focus_composition_host(&inner, hwnd);
                if inner.state.borrow().composition.is_some() {
                    unsafe {
                        let _ = SetCapture(hwnd);
                    }
                }
                if forward_mouse_input(&inner, hwnd, kind, wparam, lparam, false, data) {
                    return LRESULT(if msg == WM_XBUTTONDOWN { 1 } else { 0 });
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
            if let Some(inner) = lookup_host_view(hwnd) {
                let (kind, data) = match msg {
                    WM_LBUTTONUP => (COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_UP, 0),
                    WM_RBUTTONUP => (COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_UP, 0),
                    WM_MBUTTONUP => (COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_UP, 0),
                    _ => (
                        COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_UP,
                        ((wparam.0 >> 16) & 0xFFFF) as u32,
                    ),
                };
                if (wparam.0 & ALL_MOUSE_BUTTONS_MASK) == 0 && unsafe { GetCapture() } == hwnd {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                if forward_mouse_input(&inner, hwnd, kind, wparam, lparam, false, data) {
                    return LRESULT(if msg == WM_XBUTTONUP { 1 } else { 0 });
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK | WM_XBUTTONDBLCLK => {
            if let Some(inner) = lookup_host_view(hwnd) {
                let (kind, data) = match msg {
                    WM_LBUTTONDBLCLK => (COREWEBVIEW2_MOUSE_EVENT_KIND_LEFT_BUTTON_DOUBLE_CLICK, 0),
                    WM_RBUTTONDBLCLK => {
                        (COREWEBVIEW2_MOUSE_EVENT_KIND_RIGHT_BUTTON_DOUBLE_CLICK, 0)
                    }
                    WM_MBUTTONDBLCLK => {
                        (COREWEBVIEW2_MOUSE_EVENT_KIND_MIDDLE_BUTTON_DOUBLE_CLICK, 0)
                    }
                    _ => (
                        COREWEBVIEW2_MOUSE_EVENT_KIND_X_BUTTON_DOUBLE_CLICK,
                        ((wparam.0 >> 16) & 0xFFFF) as u32,
                    ),
                };
                if forward_mouse_input(&inner, hwnd, kind, wparam, lparam, false, data) {
                    return LRESULT(if msg == WM_XBUTTONDBLCLK { 1 } else { 0 });
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        DM_POINTERHITTEST => {
            if let Some(inner) = lookup_host_view(hwnd)
                && inner.contain_scroll
            {
                let top = inner.state.borrow().top_hwnd;
                if let Some(top) = top
                    && is_live_hwnd(top)
                {
                    // Hand Precision Touchpad contacts directly to Rune's `IDirectManipulation`
                    // viewport so vertical scrolling is owned natively by Rune everywhere in the feed.
                    unsafe {
                        sync_top_pointer_to_cursor(top);
                        return SendMessageW(top, DM_POINTERHITTEST, Some(wparam), Some(lparam));
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEWHEEL => {
            if let Some(inner) = lookup_host_view(hwnd)
                && inner.contain_scroll
            {
                if (wparam.0 & MK_SHIFT_MASK) != 0 {
                    let data = ((wparam.0 >> 16) & 0xFFFF) as u32;
                    if forward_mouse_input(
                        &inner,
                        hwnd,
                        COREWEBVIEW2_MOUSE_EVENT_KIND_WHEEL,
                        wparam,
                        lparam,
                        true,
                        data,
                    ) {
                        return LRESULT(0);
                    }
                }
                let top = inner.state.borrow().top_hwnd;
                if let Some(top) = top
                    && is_live_hwnd(top)
                {
                    unsafe {
                        sync_top_pointer_to_cursor(top);
                        return SendMessageW(top, WM_MOUSEWHEEL, Some(wparam), Some(lparam));
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEHWHEEL => {
            if let Some(inner) = lookup_host_view(hwnd)
                && inner.contain_scroll
            {
                let data = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if forward_mouse_input(
                    &inner,
                    hwnd,
                    COREWEBVIEW2_MOUSE_EVENT_KIND_HORIZONTAL_WHEEL,
                    wparam,
                    lparam,
                    true,
                    data,
                ) {
                    return LRESULT(0);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TIMER if wparam.0 == TIMER_PENDING_GROW => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_PENDING_GROW);
            }
            if let Some(inner) = lookup_host_view(hwnd) {
                flush_pending_grow(&inner, None);
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_RECONCILE_BOUNDS => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_RECONCILE_BOUNDS);
            }
            if let Some(inner) = lookup_host_view(hwnd) {
                reconcile_controller_bounds(&inner);
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_NOTIFY_POS => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_NOTIFY_POS);
            }
            if let Some(inner) = lookup_host_view(hwnd) {
                let ctrl = {
                    let st = inner.state.borrow();
                    (!st.destroyed && st.last_visible == Some(true))
                        .then(|| st.controller.clone())
                        .flatten()
                };
                if let Some(ctrl) = ctrl {
                    unsafe {
                        let _ = ctrl.NotifyParentWindowPositionChanged();
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_START => {
            if let Some(inner) = lookup_host_view(hwnd) {
                start_deferred(&inner);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let _ = HOST_VIEWS.try_with(|map| map.borrow_mut().remove(&(hwnd.0 as usize)));
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }));
    result.unwrap_or_else(|_| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
}

fn lookup_host_view(hwnd: HWND) -> Option<Rc<Inner>> {
    HOST_VIEWS
        .try_with(|map| map.borrow().get(&(hwnd.0 as usize)).and_then(Weak::upgrade))
        .ok()
        .flatten()
}

unsafe extern "system" fn clip_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    data: usize,
) -> LRESULT {
    let ptr = data as *const ClipSubclassCtx;
    if ptr.is_null() {
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_NCDESTROY {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            if (*ptr).installed.replace(false)
                && RemoveWindowSubclass(hwnd, Some(clip_subclass_proc), CLIP_SUBCLASS_ID).as_bool()
            {
                drop(Rc::from_raw(ptr));
            }
        }));
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        // Hold a strong ref across forwarding so re-entrant teardown cannot free `ClipSubclassCtx`.
        let ctx: Rc<ClipSubclassCtx> = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        if msg == WM_WINDOWPOSCHANGING {
            unsafe {
                suppress_scroll_redraw_flags(lparam);
                mark_inline_geometry_moved_if_visible(hwnd, ctx.contain_scroll, lparam);
            }
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }
        let ret = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        match msg {
            WM_WINDOWPOSCHANGED => {
                if let Some(inner) = ctx.inner.upgrade() {
                    let wp = lparam.0 as *const WINDOWPOS;
                    let fast_handled = if !wp.is_null() {
                        let flags = unsafe { (*wp).flags };
                        let state_flags = SWP_SHOWWINDOW | SWP_HIDEWINDOW | SWP_FRAMECHANGED;
                        if (flags & state_flags).0 == 0 {
                            let (attached_parent, host_hwnd, has_controller, visible) = {
                                let st = inner.state.borrow();
                                (
                                    st.attached_parent,
                                    st.host_hwnd,
                                    st.controller.is_some(),
                                    st.last_visible == Some(true),
                                )
                            };
                            let same_parent = attached_parent.is_some()
                                && unsafe { GetParent(hwnd) }.ok() == attached_parent;
                            if same_parent {
                                if has_controller
                                    && visible
                                    && (flags & (SWP_NOMOVE | SWP_NOSIZE))
                                        != (SWP_NOMOVE | SWP_NOSIZE)
                                {
                                    schedule_notify_position(host_hwnd);
                                }
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !fast_handled {
                        sync_host_window_state(&inner, None);
                    }
                }
            }
            WM_SHOWWINDOW => {
                if let Some(inner) = ctx.inner.upgrade() {
                    sync_host_window_state(&inner, Some(wparam.0 != 0));
                }
            }
            _ => {}
        }
        ret
    }));
    result.unwrap_or_else(|_| unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) })
}

unsafe extern "system" fn top_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    data: usize,
) -> LRESULT {
    let ptr = data as *const TopSubclassCtx;
    if ptr.is_null() {
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_NCDESTROY {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            let _ = TOP_HOOKS.try_with(|map| map.borrow_mut().remove(&(hwnd.0 as usize)));
            if (*ptr).installed.replace(false)
                && RemoveWindowSubclass(hwnd, Some(top_subclass_proc), TOP_SUBCLASS_ID).as_bool()
            {
                drop(Rc::from_raw(ptr));
            }
        }));
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let ctx: Rc<TopSubclassCtx> = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match msg {
            WM_MOUSELEAVE => {
                // When the cursor moves (or an inline embed scrolls) onto our in-process
                // DirectComposition `host_hwnd`, keep Rune's pointer alive at the cursor position
                // inside the embed so hover clears on adjacent Rune controls and Rune's active
                // `IDirectManipulation`/wheel scroll never gets interrupted by `pointer_leave()`.
                // `host_wndproc`'s `WM_MOUSELEAVE` flushes `WM_MOUSELEAVE` once the pointer exits.
                if let Some((host, client_pt)) = inline_composition_host_under_cursor(hwnd, &ctx) {
                    ctx.swallowed_leave.set(true);
                    if let Some(view) = lookup_host_view(host) {
                        view.state.borrow_mut().host_tracking_leave = true;
                    }
                    arm_mouse_leave_tracking(host);
                    if ctx.last_top_mouse_pos.get() != Some((client_pt.x, client_pt.y)) {
                        ctx.last_top_mouse_pos.set(Some((client_pt.x, client_pt.y)));
                        ctx.top_pointer_left.set(false);
                        let _ = unsafe {
                            DefSubclassProc(
                                hwnd,
                                WM_MOUSEMOVE,
                                WPARAM(0),
                                make_lparam(client_pt.x, client_pt.y),
                            )
                        };
                    }
                    return LRESULT(0);
                }
                ctx.swallowed_leave.set(false);
                ctx.top_pointer_left.set(true);
            }
            WM_MOUSEMOVE => {
                let pt = lparam_point(lparam);
                ctx.last_top_mouse_pos.set(Some((pt.x, pt.y)));
                ctx.top_pointer_left.set(false);
                if ctx.swallowed_leave.get() && is_cursor_over_direct_client(hwnd) {
                    ctx.swallowed_leave.set(false);
                    arm_mouse_leave_tracking(hwnd);
                }
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL | DM_POINTERHITTEST if ctx.top_pointer_left.get() => {
                unsafe { restore_top_pointer_sync(hwnd, &ctx) };
            }
            WM_ACTIVATE if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                flush_swallowed_leave(hwnd, &ctx);
            }
            _ => {}
        }
        let ret = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        if msg == WM_SHOWWINDOW {
            let views: Vec<Rc<Inner>> = ctx
                .views
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .collect();
            for view in views {
                sync_host_window_state(&view, None);
            }
        } else if matches!(msg, WM_MOVE | WM_MOVING | WM_SIZE | WM_DISPLAYCHANGE) {
            let hosts: Vec<HWND> = ctx
                .views
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .filter_map(|view| {
                    let st = view.state.borrow();
                    (!st.destroyed && st.controller.is_some() && st.last_visible == Some(true))
                        .then_some(st.host_hwnd)
                })
                .collect();
            for host in hosts {
                schedule_notify_position(host);
            }
        }
        ret
    }));
    result.unwrap_or_else(|_| unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) })
}

fn fullscreen_zoom_delta(vk: u16, ctrl: bool, alt: bool, shift: bool) -> Option<i32> {
    if !ctrl || alt {
        return None;
    }
    match vk {
        x if x == VK_OEM_PLUS.0 || x == VK_ADD.0 => Some(25),
        x if x == VK_OEM_MINUS.0 || x == VK_SUBTRACT.0 => Some(-25),
        x if !shift && (x == VK_0.0 || x == VK_NUMPAD0.0) => Some(0),
        _ => None,
    }
}

fn json_string_literal(s: &str) -> String {
    let encoded = serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned());
    encoded
        .replace("</", "<\\/")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn html_escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_css_bg(bg: &str) -> String {
    if bg.is_empty() || bg.contains([';', '{', '}', '<', '>', '"', '\'', '\\', '\n', '\r']) {
        "transparent".to_owned()
    } else {
        bg.to_owned()
    }
}

/// Parses `#rrggbb` or `rgba(r,g,b,a)` emitted by `color_to_css` into a `COREWEBVIEW2_COLOR`.
/// WebView2 only accepts alpha `0` or `255`.
fn parse_webview2_color(bg: &str) -> COREWEBVIEW2_COLOR {
    let trimmed = bg.trim();
    if let Some(hex) = trimmed.strip_prefix('#')
        && hex.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        )
    {
        return COREWEBVIEW2_COLOR {
            A: 255,
            R: r,
            G: g,
            B: b,
        };
    }
    if let Some(inner) = trimmed
        .strip_prefix("rgba(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 4
            && let (Ok(r), Ok(g), Ok(b), Ok(a)) = (
                parts[0].parse::<u8>(),
                parts[1].parse::<u8>(),
                parts[2].parse::<u8>(),
                parts[3].parse::<f32>(),
            )
        {
            return COREWEBVIEW2_COLOR {
                A: if a <= 0.004 { 0 } else { 255 },
                R: r,
                G: g,
                B: b,
            };
        }
    }
    COREWEBVIEW2_COLOR {
        A: 0,
        R: 0,
        G: 0,
        B: 0,
    }
}

fn raw_url_has_userinfo(raw: &str, parsed: &url::Url) -> bool {
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return true;
    }
    if let Some((_, rest)) = raw.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.contains('@') {
            return true;
        }
    }
    false
}

fn is_publicly_routable_ipv4(v4: std::net::Ipv4Addr) -> bool {
    if v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
    {
        return false;
    }
    let [a, b, c, _] = v4.octets();
    !(a == 0
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240)
}

fn is_publicly_routable_ipv6(v6: std::net::Ipv6Addr) -> bool {
    let segs = v6.segments();
    // Mirrors `crates/cowork-server/native/html_preview_macos.m`: block reserved 0000::/16 (::,
    // ::1, IPv4-compatible, IPv4-mapped, IPv4-translated), discard-only 0100::/64, NAT64
    // 64:ff9b::/32, Teredo/benchmarking/documentation 2001:{0,2,db8}::/32, 6to4 2002::/16,
    // ULA fc00::/7, link-local fe80::/10, deprecated site-local fec0::/10, and multicast ff00::/8.
    !(segs[0] == 0
        || (segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0)
        || (segs[0] == 0x0064 && segs[1] == 0xff9b)
        || (segs[0] == 0x2001 && matches!(segs[1], 0x0000 | 0x0002 | 0x0db8))
        || segs[0] == 0x2002
        || (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
        || (segs[0] & 0xff00) == 0xff00)
}

fn is_allowed_public_host(parsed: &url::Url) -> bool {
    match parsed.host() {
        Some(url::Host::Ipv4(v4)) => is_publicly_routable_ipv4(v4),
        Some(url::Host::Ipv6(v6)) => is_publicly_routable_ipv6(v6),
        Some(url::Host::Domain(domain)) => {
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            !normalized.is_empty()
                && normalized != "localhost"
                && !normalized.ends_with(".localhost")
                && normalized != "local"
                && !normalized.ends_with(".local")
                && normalized != "internal"
                && !normalized.ends_with(".internal")
        }
        None => false,
    }
}

fn is_blocked_subresource_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return true;
    };
    match parsed.scheme() {
        "about" | "data" | "blob" => false,
        "http" | "https" | "ws" | "wss" => {
            raw_url_has_userinfo(trimmed, &parsed) || !is_allowed_public_host(&parsed)
        }
        _ => true,
    }
}

fn origin_of_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed).ok()?;
    if raw_url_has_userinfo(trimmed, &parsed) {
        return None;
    }
    let origin = parsed.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

fn path_of_url(raw: &str) -> Option<String> {
    url::Url::parse(raw.trim())
        .ok()
        .map(|u| u.path().to_owned())
}

fn is_http_or_https_str(raw: &str) -> bool {
    let trimmed = raw.trim();
    url::Url::parse(trimmed)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && !raw_url_has_userinfo(trimmed, &u))
}

fn is_allowed_subframe_url(uri: &str, allowed_origin: &str, allowed_path: &str) -> bool {
    let trimmed = uri.trim();
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    if matches!(parsed.scheme(), "about" | "data" | "blob") {
        return true;
    }
    !raw_url_has_userinfo(trimmed, &parsed)
        && !allowed_origin.is_empty()
        && !allowed_path.is_empty()
        && parsed.origin().is_tuple()
        && parsed.origin().ascii_serialization() == allowed_origin
        && parsed.path() == allowed_path
}

fn build_wrapper_html(
    iframe_url: &str,
    title: &str,
    bg_css: &str,
    theme_json: &str,
    contain_scroll: bool,
    corner_radius: f64,
) -> String {
    let safe_bg = sanitize_css_bg(bg_css);
    let safe_title = html_escape_attr(if title.is_empty() {
        "HTML render"
    } else {
        title
    });
    let safe_url = if iframe_url.is_empty() {
        "about:blank"
    } else {
        iframe_url
    };
    let safe_src = html_escape_attr(safe_url);
    let safe_src_js = json_string_literal(safe_url);
    let initial_theme_js = if theme_json.is_empty() {
        "null".to_owned()
    } else {
        json_string_literal(theme_json)
    };
    let show_expand = contain_scroll;
    let controls_html = if show_expand {
        concat!(
            r#"<div id="controls"><button id="expand" type="button" "#,
            r#"aria-label="Open full screen" title="Open full screen">"#,
            r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" "#,
            r#"stroke="currentColor" stroke-width="2" stroke-linecap="round" "#,
            r#"stroke-linejoin="round" aria-hidden="true">"#,
            r#"<polyline points="15 3 21 3 21 9"/>"#,
            r#"<polyline points="9 21 3 21 3 15"/>"#,
            r#"<line x1="21" x2="14" y1="3" y2="10"/>"#,
            r#"<line x1="3" x2="10" y1="21" y2="14"/>"#,
            r#"</svg></button></div>"#,
        )
    } else {
        ""
    };

    let body_html = if show_expand {
        format!(
            r#"<iframe id="f" sandbox="allow-scripts allow-forms" allow="fullscreen" title="{safe_title}" src="{safe_src}"></iframe>{controls_html}"#
        )
    } else {
        format!(
            r#"<div id="scroller"><div id="stage"><iframe id="f" sandbox="allow-scripts allow-forms" allow="fullscreen" title="{safe_title}" src="{safe_src}"></iframe></div></div>"#
        )
    };

    let layout_css = if show_expand {
        let radius_css = if corner_radius.is_finite() && corner_radius > 0.0 {
            format!(
                "border-radius:{:.2}px;overflow:hidden;",
                corner_radius.min(64.0)
            )
        } else {
            String::new()
        };
        format!(
            "html,body{{margin:0;padding:0;width:100%;height:100%;overflow:hidden;\
             overscroll-behavior-y:none;position:relative;background:{safe_bg};}}\
             #f{{display:block;border:0;width:100%;height:100%;background:transparent;{radius_css}}}"
        )
    } else {
        format!(
            "html,body{{margin:0;padding:0;width:100%;height:100%;overflow:hidden;\
             background:transparent;}}\
             #scroller{{width:100%;height:100%;overflow-y:auto;overflow-x:auto;\
             overscroll-behavior:contain;box-sizing:border-box;padding:20px 28px 32px;\
             scrollbar-gutter:stable;background:{safe_bg};\
             border-bottom-left-radius:16px;border-bottom-right-radius:16px;}}\
             #scroller::-webkit-scrollbar{{width:8px;height:8px;}}\
             #scroller::-webkit-scrollbar-track{{background:transparent;margin:10px 0 14px;}}\
             #scroller::-webkit-scrollbar-thumb{{background:color-mix(in srgb,var(--cw-fg) 26%,transparent);\
             border-radius:9999px;border:2px solid transparent;background-clip:padding-box;}}\
             #scroller::-webkit-scrollbar-thumb:hover{{background:color-mix(in srgb,var(--cw-fg) 44%,transparent);\
             border:2px solid transparent;background-clip:padding-box;}}\
             #stage{{width:100%;position:relative;}}\
             #f{{display:block;border:0;width:100%;height:240px;background:transparent;}}"
        )
    };
    let is_fullscreen_js = if show_expand { "false" } else { "true" };

    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>:root{{--cw-bg:rgba(255,255,255,0.78);--cw-bg-hover:rgba(255,255,255,0.94);--cw-border:rgba(0,0,0,0.12);--cw-fg:#52525b;--cw-fg-hover:#18181b;}}{layout_css}#controls{{position:fixed;top:8px;right:8px;display:flex;gap:4px;z-index:10;opacity:0;pointer-events:none;transition:opacity 150ms ease;}}body:hover #controls,body.cw-hover #controls,#controls:focus-within{{opacity:1;pointer-events:auto;}}#expand{{appearance:none;-webkit-appearance:none;display:inline-flex;align-items:center;justify-content:center;width:26px;height:26px;padding:0;margin:0;border-radius:6px;cursor:pointer;background:var(--cw-bg);border:1px solid var(--cw-border);color:var(--cw-fg);-webkit-backdrop-filter:blur(8px);backdrop-filter:blur(8px);box-shadow:0 1px 2px rgba(0,0,0,0.06);transition:background 120ms ease,color 120ms ease;}}#expand:hover{{background:var(--cw-bg-hover);color:var(--cw-fg-hover);}}#expand:focus-visible{{outline:2px solid var(--cw-fg);outline-offset:1px;}}</style></head><body>{body_html}<script>(function(){{var f=document.getElementById('f');var stage=document.getElementById('stage');var isFullscreen={is_fullscreen_js};var expectedSrc={safe_src_js};var lastTheme=null;var loaded=false;function post(obj){{try{{window.chrome.webview.postMessage(JSON.stringify(obj));}}catch(_){{}}}}function isActive(){{return document.activeElement===f&&(!navigator.userActivation||navigator.userActivation.isActive!==false);}}function syncChrome(t){{if(!t||!t.variables)return;var r=document.documentElement.style,v=t.variables;if(v['--popover']){{r.setProperty('--cw-bg','color-mix(in srgb,'+v['--popover']+' 82%,transparent)');r.setProperty('--cw-bg-hover',v['--popover']);}}if(v['--border'])r.setProperty('--cw-border',v['--border']);if(v['--muted-foreground'])r.setProperty('--cw-fg',v['--muted-foreground']);if(v['--foreground'])r.setProperty('--cw-fg-hover',v['--foreground']);}}function sendTheme(t){{if(!t||!f.contentWindow)return;try{{f.contentWindow.postMessage({{jsonrpc:'2.0',method:'ui/notifications/host-context-changed',params:{{theme:t.appearance,styles:{{variables:t.variables}}}}}},'*');}}catch(_){{}}}}window.__coworkSetTheme=function(theme,bg){{lastTheme=theme;syncChrome(theme);if(bg){{var sc=document.getElementById('scroller');if(sc){{sc.style.background=bg;}}else{{document.documentElement.style.background=bg;if(document.body)document.body.style.background=bg;}}}}if(loaded)sendTheme(theme);}};window.__coworkSetZoom=function(z){{var s=(typeof z==='number'&&isFinite(z)&&z>=0.5&&z<=2.0)?z:1;if(stage){{stage.style.zoom=String(s);}}}};window.__coworkSetHovered=function(on){{if(document.body)document.body.classList.toggle('cw-hover',!!on);}};var awaitToken=0;window.__coworkCancelAwaitHeight=function(){{awaitToken++;}};window.__coworkAwaitHeight=function(generation,targetH){{var tok=++awaitToken,done=false,painting=false,t0=performance.now();function finish(){{if(done||tok!==awaitToken)return;done=true;window.removeEventListener('resize',onResize);post({{type:'sizeReady',generation:generation}});}}function onResize(){{if(tok!==awaitToken){{window.removeEventListener('resize',onResize);return;}}if(window.innerHeight>=targetH-1)tick();}}function tick(){{if(done||tok!==awaitToken||painting)return;if(window.innerHeight>=targetH-1||performance.now()-t0>=100){{painting=true;requestAnimationFrame(function(){{if(done||tok!==awaitToken)return;requestAnimationFrame(finish);}});return;}}requestAnimationFrame(tick);}}window.addEventListener('resize',onResize);tick();}};try{{var initRaw={initial_theme_js};if(initRaw){{var initT=JSON.parse(initRaw);lastTheme=initT;syncChrome(initT);}}}}catch(_){{}}var exp=document.getElementById('expand');if(exp){{exp.addEventListener('click',function(ev){{if(!ev.isTrusted)return;ev.preventDefault();if(document.body)document.body.classList.remove('cw-hover');exp.blur();post({{type:'expand'}});}});}}if(isFullscreen){{window.addEventListener('keydown',function(ev){{if(!ev.isTrusted)return;if(ev.key==='Escape'){{ev.preventDefault();post({{type:'escape'}});return;}}if((ev.metaKey||ev.ctrlKey)&&!ev.altKey){{if(ev.key==='='||ev.key==='+'){{ev.preventDefault();post({{type:'zoom',delta:25}});}}else if(ev.key==='-'||ev.key==='_'){{ev.preventDefault();post({{type:'zoom',delta:-25}});}}else if(ev.key==='0'){{ev.preventDefault();post({{type:'zoom',delta:0}});}}}}}});}}f.addEventListener('load',function(){{loaded=true;if(lastTheme)sendTheme(lastTheme);post({{type:'loaded'}});}});f.addEventListener('error',function(){{post({{type:'error'}});}});window.addEventListener('message',function(ev){{if(!f.contentWindow||ev.source!==f.contentWindow)return;var d=ev.data;if(!d||d.jsonrpc!=='2.0'||typeof d.method!=='string')return;var p=(d.params&&typeof d.params==='object')?d.params:{{}};if(d.method==='ui/notifications/size-changed'){{if(typeof p.height==='number'&&isFinite(p.height)&&p.height>0){{if(isFullscreen){{var clamped=Math.max(80,Math.min(20000,Math.ceil(p.height)));f.style.height=clamped+'px';}}post({{type:'size',height:p.height,dpr:window.devicePixelRatio||1}});}}}}else if(d.method==='ui/open-link'){{if(!isActive()||typeof p.url!=='string'||!/^https?:\/\//i.test(p.url))return;post({{type:'openLink',url:p.url}});if(d.id!==undefined){{try{{f.contentWindow.postMessage({{jsonrpc:'2.0',id:d.id,result:{{}}}},'*');}}catch(_){{}}}}}}else if(d.method==='cowork/notifications/open-image'){{if(!isActive()||typeof p.src!=='string')return;if(!/^https?:\/\//i.test(p.src)&&!/^data:image\//i.test(p.src))return;post({{type:'openImage',src:p.src,alt:typeof p.alt==='string'?p.alt:''}});}}else if(d.method==='cowork/notifications/keydown'){{if(p.key==='Escape'){{post({{type:'escape'}});}}}}}});if(f.getAttribute('src')!==expectedSrc){{f.src=expectedSrc;}}}})();</script></body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{HWND_MESSAGE, WS_OVERLAPPEDWINDOW};

    #[test]
    fn sanitizes_css_and_escapes_html_and_script_tags() {
        assert_eq!(sanitize_css_bg("#161618"), "#161618");
        assert_eq!(
            sanitize_css_bg("rgba(10,20,30,0.500)"),
            "rgba(10,20,30,0.500)"
        );
        assert_eq!(sanitize_css_bg("#fff;background:red"), "transparent");
        assert_eq!(sanitize_css_bg(""), "transparent");
        assert_eq!(
            html_escape_attr(r#"a"b'c<d>&e"#),
            "a&quot;b&#39;c&lt;d&gt;&amp;e"
        );
        let lit = json_string_literal("</script>\u{2028}");
        assert!(!lit.contains("</script>"));
        assert!(lit.contains("<\\/script>"));
        assert!(lit.contains("\\u2028"));
    }

    #[test]
    fn parses_webview2_background_colors() {
        let dark = parse_webview2_color("#161618");
        assert_eq!((dark.A, dark.R, dark.G, dark.B), (255, 0x16, 0x16, 0x18));
        let opaque = parse_webview2_color("rgba(12, 34, 56, 0.500)");
        assert_eq!((opaque.A, opaque.R, opaque.G, opaque.B), (255, 12, 34, 56));
        let clear = parse_webview2_color("rgba(12, 34, 56, 0.000)");
        assert_eq!(clear.A, 0);
        let invalid = parse_webview2_color("transparent");
        assert_eq!(invalid.A, 0);
    }

    #[test]
    fn checks_origin_path_and_subframe_allowlist() {
        assert_eq!(
            origin_of_url("http://127.0.0.1:7337/").as_deref(),
            Some("http://127.0.0.1:7337")
        );
        assert_eq!(
            origin_of_url("http://localhost:80/foo").as_deref(),
            Some("http://localhost")
        );
        assert_eq!(
            origin_of_url("http://[::1]:7337/a").as_deref(),
            Some("http://[::1]:7337")
        );
        assert!(is_allowed_subframe_url(
            "http://127.0.0.1:7337/cowork/html-render/abc?renderToken=xyz#cowork-theme=1",
            "http://127.0.0.1:7337",
            "/cowork/html-render/abc",
        ));
        assert!(is_allowed_subframe_url(
            "about:blank",
            "http://127.0.0.1:7337",
            "/cowork/html-render/abc",
        ));
        assert!(is_allowed_subframe_url(
            "blob:null/123",
            "http://127.0.0.1:7337",
            "/cowork/html-render/abc",
        ));
        assert!(!is_allowed_subframe_url(
            "http://127.0.0.1:7337/cowork/html-render/other",
            "http://127.0.0.1:7337",
            "/cowork/html-render/abc",
        ));
        assert!(!is_allowed_subframe_url(
            "https://example.com/",
            "http://127.0.0.1:7337",
            "/cowork/html-render/abc",
        ));
        assert!(!is_allowed_subframe_url(
            "http://x@127.0.0.1:7337/cowork/html-render/abc",
            "http://127.0.0.1:7337",
            "/cowork/html-render/abc",
        ));
        assert!(!is_allowed_subframe_url(
            "http://@127.0.0.1:7337/cowork/html-render/abc",
            "http://127.0.0.1:7337",
            "/cowork/html-render/abc",
        ));
        assert!(origin_of_url("http://x:y@127.0.0.1:7337/").is_none());
        assert!(!is_http_or_https_str("https://user@example.com/"));
        assert!(is_http_or_https_str("https://example.com/@user"));
    }

    #[test]
    fn blocks_private_reserved_and_userinfo_subresources() {
        for blocked in [
            "file:///C:/Windows/win.ini",
            "https://user:pass@example.com/",
            "https://@example.com/",
            "http://localhost:7337/",
            "http://sub.localhost./",
            "http://printer.local/",
            "http://metadata.google.internal/",
            "http://0.0.0.1/",
            "http://10.0.0.1/",
            "http://100.64.0.1/",
            "http://100.127.255.254/",
            "http://127.0.0.1:7337/",
            "http://0x7f000001/",
            "http://169.254.169.254/latest/meta-data/",
            "http://172.16.0.1/",
            "http://192.0.0.1/",
            "http://192.88.99.1/",
            "http://192.168.1.1/",
            "http://198.18.0.1/",
            "http://224.0.0.1/",
            "http://240.0.0.1/",
            "http://[::]/",
            "http://[::1]:7337/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:1.1.1.1]/",
            "http://[100::1]/",
            "http://[64:ff9b::1]/",
            "http://[2001::1]/",
            "http://[2001:2::1]/",
            "http://[2001:db8::1]/",
            "http://[2002::1]/",
            "http://[fc00::1]/",
            "http://[fe80::1]/",
            "http://[fec0::1]/",
            "http://[ff02::1]/",
            "ws://127.0.0.1:7337/ws",
            "ftp://example.com/file",
        ] {
            assert!(
                is_blocked_subresource_url(blocked),
                "should block {blocked}"
            );
        }
        for allowed in [
            "https://example.com/script.js",
            "https://example.com/@user/avatar.png",
            "https://1.1.1.1/",
            "https://[2606:4700:4700::1111]/",
            "about:blank",
            "data:image/png;base64,AA==",
            "blob:null/123",
        ] {
            assert!(
                !is_blocked_subresource_url(allowed),
                "should allow {allowed}"
            );
        }
    }

    #[test]
    fn picks_distinct_pointer_x_within_bounds() {
        assert_eq!(pick_distinct_pointer_x(100, 50, 10, 200, None), 100);
        assert_eq!(
            pick_distinct_pointer_x(100, 50, 10, 200, Some((100, 51))),
            100
        );
        assert_eq!(
            pick_distinct_pointer_x(100, 50, 10, 200, Some((100, 50))),
            99
        );
        assert_eq!(pick_distinct_pointer_x(10, 50, 10, 200, Some((10, 50))), 11);
        assert_eq!(pick_distinct_pointer_x(10, 50, 10, 10, Some((10, 50))), 10);
    }

    #[test]
    fn pregrow_target_height_and_dwm_flush_count() {
        assert_eq!(pregrow_target_height_px(40.0, 2.0), (80.0, 160));
        assert_eq!(pregrow_target_height_px(650.2, 1.5), (651.0, 977));
        assert_eq!(pregrow_target_height_px(500.0, f64::NAN), (500.0, 500));
        assert_eq!(pregrow_target_height_px(500.0, 0.0), (500.0, 500));
        assert_eq!(pregrow_target_height_px(99_999.0, 1.0), (20_000.0, 20_000));

        assert_eq!(dwm_flush_count(false, None, Some(10)), 0);
        assert_eq!(dwm_flush_count(false, Some(10), Some(10)), 0);
        assert_eq!(dwm_flush_count(true, None, Some(10)), 1);
        assert_eq!(dwm_flush_count(true, Some(9), Some(10)), 1);
        assert_eq!(dwm_flush_count(true, Some(10), Some(10)), 2);
        assert_eq!(dwm_flush_count(true, None, None), 1);
    }

    #[test]
    fn builds_inline_and_fullscreen_wrappers() {
        let inline = build_wrapper_html(
            "http://127.0.0.1:7337/cowork/html-render/id?renderToken=t#cowork-theme=1",
            "Title <1>",
            "#ffffff",
            r#"{"appearance":"light"}"#,
            true,
            8.0,
        );
        assert!(inline.contains(r#"sandbox="allow-scripts allow-forms""#));
        assert!(inline.contains("window.chrome.webview.postMessage"));
        assert!(inline.contains(r#"id="expand""#));
        assert!(inline.contains("Title &lt;1&gt;"));
        assert!(inline.contains("border-radius:8.00px"));
        assert!(inline.contains("__coworkAwaitHeight"));
        assert!(inline.contains("devicePixelRatio"));
        assert!(!inline.contains(r#"id="scroller""#));

        let full = build_wrapper_html(
            "http://127.0.0.1:7337/cowork/html-render/id",
            "Title",
            "#161618",
            r#"{"appearance":"dark"}"#,
            false,
            16.0,
        );
        assert!(full.contains(r#"id="scroller""#));
        assert!(!full.contains(r#"id="expand""#));
    }

    #[test]
    fn distinguishes_message_only_from_top_level_windows() {
        let hinst = current_hinstance();
        assert!(ensure_host_class(hinst));
        unsafe {
            let msg_hwnd = CreateWindowExW(
                Default::default(),
                HOST_CLASS,
                PCWSTR::null(),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinst),
                None,
            )
            .expect("create message-only window");
            let top_hwnd = CreateWindowExW(
                Default::default(),
                HOST_CLASS,
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("create top-level window");

            assert!(!is_real_window_parent(msg_hwnd, None));
            assert!(is_real_window_parent(top_hwnd, None));
            assert!(!is_real_window_parent(top_hwnd, Some(top_hwnd)));

            let _ = DestroyWindow(msg_hwnd);
            let _ = DestroyWindow(top_hwnd);
        }
    }

    #[test]
    fn headless_slot_create_and_drop_does_not_start_webview2() {
        let slot = NativeView::new();
        let inbox = Arc::new(EventInbox::new());
        let view = PlatformWebView::create(
            &slot,
            "http://127.0.0.1:7337/cowork/html-render/0123456789abcdef-html",
            "http://127.0.0.1:7337/",
            "Test",
            "#ffffff",
            r#"{"appearance":"light","variables":{}}"#,
            true,
            1.0,
            0.0,
            "k".to_owned(),
            inbox,
        );
        if is_webview2_runtime_available() {
            let view = view.expect("create host wrapper when WebView2 runtime is installed");
            assert!(slot.is_occupied());
            assert!(!view.inner.state.borrow().env_requested);
            drop(view);
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows session with WebView2 Runtime installed"]
    fn live_webview2_loads_sandboxed_csp_frame_and_reports_size() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_HIDE, SW_SHOWNOACTIVATE,
            SWP_NOACTIVATE, SWP_NOZORDER, SetParent, SetWindowPos, ShowWindow, TranslateMessage,
        };

        assert!(
            is_webview2_runtime_available(),
            "WebView2 runtime must be installed"
        );
        // Isolate userDataFolder from any live `cowork-desktop` instance (which runs with
        // per-monitor DPI awareness and rejects sharing its WebView2 browser process with a
        // DPI-unaware test harness binary).
        let temp_dir = tempfile::tempdir().expect("create temp WebView2 dir");
        struct TestDirGuard;
        impl Drop for TestDirGuard {
            fn drop(&mut self) {
                let _ = SHARED_ENV.try_with(|slot| *slot.borrow_mut() = EnvSlot::Idle);
                let _ = TEST_USER_DATA_DIR.try_with(|slot| *slot.borrow_mut() = None);
            }
        }
        TEST_USER_DATA_DIR.with(|slot| *slot.borrow_mut() = Some(temp_dir.path().to_path_buf()));
        let _dir_guard = TestDirGuard;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = Arc::clone(&seen_paths);
        let render_id = "hr-0123456789abcdef0123456789abcdef-html";
        let page_html = concat!(
            "<!doctype html><html><head><meta charset=\"utf-8\">",
            "<style id=\"cowork-theme\"></style></head>",
            "<body style=\"margin:0\"><div id=\"box\" style=\"height:444px\">ok</div>",
            "<script>",
            "window.addEventListener('load',function(){",
            "  var h=document.documentElement.getBoundingClientRect().height;",
            "  window.parent.postMessage({jsonrpc:'2.0',method:'ui/notifications/size-changed',params:{height:h}},'*');",
            "});",
            "</script></body></html>",
        );
        let server_thread = std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            let deadline = Instant::now() + Duration::from_secs(12);
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("")
                            .to_owned();
                        seen_clone.lock().unwrap().push(path.clone());
                        if path.starts_with(&format!("/cowork/html-render/{render_id}")) {
                            let body = page_html.as_bytes();
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\n\
                                 Content-Type: text/html; charset=utf-8\r\n\
                                 Content-Security-Policy: sandbox allow-scripts allow-forms allow-popups allow-downloads; frame-ancestors 'self'\r\n\
                                 Cross-Origin-Resource-Policy: same-origin\r\n\
                                 Content-Length: {}\r\n\
                                 Connection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.write_all(body);
                            break;
                        } else {
                            let _ = stream.write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let hinst = current_hinstance();
        assert!(ensure_host_class(hinst));
        let top_hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                HOST_CLASS,
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                -2000,
                -2000,
                800,
                600,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("create host test window")
        };

        let slot = NativeView::new();
        let RawWindowHandle::Win32(wh) = slot.window_handle().unwrap().as_raw() else {
            panic!("expected Win32 handle");
        };
        let container_hwnd = HWND(wh.hwnd.get() as *mut _);
        let clip_hwnd = unsafe { GetParent(container_hwnd) }.unwrap();

        let inbox = Arc::new(EventInbox::new());
        let base_url = format!("http://127.0.0.1:{port}/");
        let iframe_url = format!(
            "http://127.0.0.1:{port}/cowork/html-render/{render_id}?renderToken=tok#cowork-contain-scroll"
        );
        let view = PlatformWebView::create(
            &slot,
            &iframe_url,
            &base_url,
            "Smoke",
            "#ffffff",
            r##"{"appearance":"light","variables":{"--background":"#ffffff"}}"##,
            true,
            1.0,
            0.0,
            "smoke".to_owned(),
            Arc::clone(&inbox),
        )
        .expect("create PlatformWebView");

        unsafe {
            let _ = ShowWindow(top_hwnd, SW_SHOWNOACTIVATE);
            let _ = SetParent(clip_hwnd, Some(top_hwnd));
            let _ = SetWindowPos(
                container_hwnd,
                None,
                0,
                0,
                728,
                500,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(
                clip_hwnd,
                None,
                0,
                0,
                728,
                500,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(clip_hwnd, SW_SHOWNOACTIVATE);
        }

        let mut loaded = false;
        let mut reported_height: Option<f32> = None;
        let mut saw_error = false;
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut msg = MSG::default();
        while Instant::now() < deadline && !(loaded && reported_height.is_some()) && !saw_error {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for (_, ev) in inbox.drain() {
                match ev {
                    BridgeEvent::Loaded => loaded = true,
                    BridgeEvent::Size(h) => reported_height = Some(h),
                    BridgeEvent::Error => saw_error = true,
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(
            view.inner.state.borrow().composition.is_some(),
            "inline view should use windowless DirectComposition hosting"
        );
        // Verify growing past the current `host_hwnd` height (500px -> 720px) pre-sizes the
        // WebView2 controller before flushing `BridgeEvent::Size(720)` once rendered.
        assert!(view.inner.state.borrow().main_loaded);
        let initial_host_h = view.inner.state.borrow().last_bounds.1;
        assert_eq!(initial_host_h, 500);
        handle_bridge_message(&view.inner, r#"{"type":"size","height":720,"dpr":1}"#);
        assert!(
            view.inner.state.borrow().last_controller_bounds.1 >= 720,
            "controller bounds should be pre-grown before emitting Size"
        );
        assert!(
            inbox.drain().is_empty(),
            "Size should wait for WebView2 paint completion before being emitted"
        );
        let mut grown_height = None;
        let grow_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < grow_deadline && grown_height.is_none() {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for (_, ev) in inbox.drain() {
                if let BridgeEvent::Size(h) = ev {
                    grown_height = Some(h);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(grown_height, Some(720.0));
        assert!(view.inner.state.borrow().pending_grow.is_none());
        // Verify vertical `WM_MOUSEWHEEL` delivered to `host_hwnd` is forwarded straight to
        // `top_hwnd` (so inline scrolling is owned natively by Rune).
        let wheel_seen = std::sync::Arc::new(std::sync::atomic::AtomicI16::new(0));
        unsafe extern "system" fn wheel_spy(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            _uid: usize,
            data: usize,
        ) -> LRESULT {
            if msg == WM_MOUSEWHEEL {
                let atom = unsafe { &*(data as *const std::sync::atomic::AtomicI16) };
                atom.store((wparam.0 >> 16) as i16, std::sync::atomic::Ordering::SeqCst);
                return LRESULT(0);
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        let host_hwnd = view.inner.state.borrow().host_hwnd;
        unsafe {
            assert!(
                SetWindowSubclass(
                    top_hwnd,
                    Some(wheel_spy),
                    0x5350_5957,
                    Arc::as_ptr(&wheel_seen) as usize,
                )
                .as_bool()
            );
            let _ = SendMessageW(
                host_hwnd,
                WM_MOUSEWHEEL,
                Some(WPARAM((-120i16 as u16 as usize) << 16)),
                Some(LPARAM(0)),
            );
            let _ = RemoveWindowSubclass(top_hwnd, Some(wheel_spy), 0x5350_5957);
        }
        assert_eq!(wheel_seen.load(std::sync::atomic::Ordering::SeqCst), -120);
        // Verify no visible child `HWND` covers `host_hwnd` in composition mode.
        unsafe {
            let mut ch =
                GetWindow(host_hwnd, windows::Win32::UI::WindowsAndMessaging::GW_CHILD).ok();
            while let Some(c) = ch
                && !c.is_invalid()
            {
                let mut r = RECT::default();
                let _ = GetWindowRect(c, &mut r);
                assert!(
                    !IsWindowVisible(c).as_bool()
                        || (r.right - r.left == 0 && r.bottom - r.top == 0),
                    "composition host should not have a visible input-covering child HWND: {}x{}",
                    r.right - r.left,
                    r.bottom - r.top
                );
                ch = GetWindow(c, windows::Win32::UI::WindowsAndMessaging::GW_HWNDNEXT).ok();
            }
        }
        view.set_theme(
            r##"{"appearance":"dark","variables":{"--background":"#161618"}}"##,
            "#161618",
        );
        drop(view);
        drop(slot);
        unsafe {
            let _ = ShowWindow(top_hwnd, SW_HIDE);
            let _ = DestroyWindow(top_hwnd);
        }
        let _ = server_thread.join();

        let paths = seen_paths.lock().unwrap().clone();
        assert!(
            !paths.iter().any(|p| p.contains(WRAPPER_PATH_PREFIX)),
            "wrapper request must be intercepted locally, saw: {paths:?}"
        );
        assert!(
            paths
                .iter()
                .any(|p| p.starts_with(&format!("/cowork/html-render/{render_id}"))),
            "iframe request should reach server, saw: {paths:?}"
        );
        assert!(!saw_error, "unexpected BridgeEvent::Error");
        assert!(loaded, "expected BridgeEvent::Loaded");
        let h = reported_height.expect("expected BridgeEvent::Size");
        assert!((h - 444.0).abs() <= 2.0, "expected height ~444, got {h}");
    }
}
