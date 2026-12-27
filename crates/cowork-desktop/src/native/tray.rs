//! System tray icon (via `rune::tray::Tray` on all desktop platforms; created on the main
//! thread on macOS) and global Quick Chat shortcut registration (`AppHandle::register_shortcut`),
//! matching `apps/desktop/electron/services/quickChatController.ts` and `trayIcon.ts`.

use std::str::FromStr;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(not(target_os = "macos"))]
use rune::tray::{Tray, TrayError, TrayEvent};
use rune::tray::{TrayIcon, TrayItem, TraySpec};
use rune::{AppHandle, Shortcut, ShortcutError, ShortcutId};
use serde_json::json;

use crate::actions::StoreEvent;
use crate::state::{AppState, DesktopSettings};

use super::local_logs::LocalLogger;
use super::window_lifecycle::reveal_and_activate_main_window;

pub const DEFAULT_QUICK_CHAT_ACCELERATOR: &str = "CommandOrControl+Shift+Space";
const TRAY_ID: &str = "com.cowork.desktop";

/// Normalizes Electron-style accelerator strings (e.g. `CommandOrControl+Shift+Space`)
/// into Rune's [`Shortcut`] syntax (`mod+shift+space`).
pub fn parse_quick_chat_shortcut(raw: &str) -> Result<Shortcut, String> {
    let mut normalized_parts = Vec::new();
    for segment in raw.trim().split('+') {
        let token = segment.trim();
        if token.is_empty() {
            continue;
        }
        let mapped = match token.to_ascii_lowercase().as_str() {
            "commandorcontrol" | "cmdorctrl" => "mod".to_string(),
            "command" | "cmd" | "super" | "meta" => "super".to_string(),
            "control" | "ctrl" => "ctrl".to_string(),
            "option" | "opt" | "alt" => "alt".to_string(),
            "shift" => "shift".to_string(),
            "spacebar" | "space" => "space".to_string(),
            other => other.to_string(),
        };
        normalized_parts.push(mapped);
    }

    let joined = normalized_parts.join("+");
    Shortcut::from_str(&joined).map_err(|err| err.to_string())
}

/// The accelerator the global Quick Chat shortcut should be registered under, or `None` when
/// nothing should be registered: the shortcut is turned off, or the user cleared the binding.
fn desired_quick_chat_accelerator(enabled: bool, accelerator: &str) -> Option<String> {
    let accelerator = accelerator.trim();
    (enabled && !accelerator.is_empty()).then(|| accelerator.to_string())
}

/// The logo of the app in one color, as straight RGBA: a desk from above with somebody on either side.
/// The straight edges fall on whole pixels, or the gaps blur at these sizes (18x18 on macOS, 16x16 elsewhere).
fn build_tray_bitmap_rgba(size: usize) -> Vec<u8> {
    const STEPS: usize = 4;
    let gap = if size < 27 { 1 } else { (size + 9) / 18 };
    let mut thick = (size + 4) / 9 * 2;
    thick += (size - thick) % 2;
    let (side, edge) = (size as f32, gap as f32);
    let top = ((size - thick) / 2) as f32;
    let low = top + thick as f32;
    let radius = (side - 2.0 * edge) / 4.0;
    let covers = |x: f32, y: f32| {
        let desk = (edge..=side - edge).contains(&x) && (top..=low).contains(&y);
        let half = if y <= top - edge {
            Some((x - edge - radius, y - top + edge))
        } else if y >= low + edge {
            Some((x - side + edge + radius, y - low - edge))
        } else {
            None
        };
        desk || half.is_some_and(|(dx, dy)| dx * dx + dy * dy <= radius * radius)
    };

    let mut rgba = Vec::with_capacity(size * size * 4);
    for py in 0..size {
        for px in 0..size {
            let hits = (0..STEPS * STEPS)
                .filter(|i| {
                    let part = |at: usize| (at as f32 + 0.5) / STEPS as f32;
                    covers(px as f32 + part(i % STEPS), py as f32 + part(i / STEPS))
                })
                .count();
            let alpha = (hits * 255 / (STEPS * STEPS)) as u8;
            rgba.extend_from_slice(&[240, 240, 245, alpha]);
        }
    }
    rgba
}

fn handle_tray_activate(handle: &AppHandle<AppState>) {
    handle.update(|state, _| {
        state.apply_store_event(StoreEvent::MenuInvoked("tray_click".to_string()));
    });
}

fn handle_quick_chat_open(handle: &AppHandle<AppState>) {
    handle.update(|state, _| {
        super::record_quick_chat_opened(
            state.desktop_settings.quick_chat_icon_enabled,
            state.desktop_settings.quick_chat_shortcut_enabled,
        );
        state.apply_store_event(StoreEvent::QuickChatToggled);
    });
}

fn handle_tray_menu_action(handle: &AppHandle<AppState>, id: &str) {
    match id {
        "quick_chat" => handle_quick_chat_open(handle),
        "new_chat" => {
            handle.update(|state, _| {
                state.apply_store_event(StoreEvent::MenuInvoked("new_chat".to_string()));
            });
            reveal_and_activate_main_window(handle);
        }
        "show_main" => {
            reveal_and_activate_main_window(handle);
        }
        "quit" => {
            handle.update(|state, tx| {
                super::request_app_quit(state, tx);
            });
        }
        _ => {}
    }
}

fn default_tray_bitmap() -> TrayIcon {
    #[cfg(target_os = "macos")]
    {
        TrayIcon::rgba(18, 18, build_tray_bitmap_rgba(18))
            .point_size(18.0, 18.0)
            .template(true)
    }
    #[cfg(not(target_os = "macos"))]
    {
        TrayIcon::rgba(16, 16, build_tray_bitmap_rgba(16))
    }
}

fn build_tray_menu() -> Vec<TrayItem> {
    vec![
        TrayItem::action("quick_chat", "Open Quick Chat"),
        TrayItem::action("new_chat", "New Chat"),
        TrayItem::Separator,
        TrayItem::action("show_main", "Show Cowork"),
        TrayItem::Separator,
        TrayItem::action("quit", "Quit Cowork"),
    ]
}

fn build_tray_spec() -> TraySpec {
    // `rune::tray::TraySpec` does not expose `autosave_name` yet (unlike `tray-icon`).
    TraySpec::new(TRAY_ID, "Cowork", default_tray_bitmap())
        .tooltip("Cowork")
        .menu(build_tray_menu())
        .menu_on_primary_click(false)
}

#[cfg(target_os = "macos")]
mod macos_tray {
    use std::cell::RefCell;

    use rune::AppHandle;
    use rune::tray::{Tray, TrayEvent};
    use serde_json::json;

    use crate::state::AppState;

    use super::super::local_logs::LocalLogger;
    use super::{build_tray_spec, handle_tray_activate, handle_tray_menu_action};

    // `rune::tray::Tray::new` requires the main thread on macOS; hold the handle there so
    // `destroy_macos_tray_on_main_thread` tears it down synchronously during shutdown.
    thread_local! {
        static MACOS_TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    }

    pub(super) fn sync_tray_on_main_thread(
        should_show: bool,
        handle: &AppHandle<AppState>,
        logger: Option<&LocalLogger>,
    ) {
        if !should_show {
            destroy_tray();
            return;
        }
        if MACOS_TRAY.with(|cell| cell.borrow().is_some()) {
            return;
        }
        let cb_handle = handle.clone();
        match Tray::new(build_tray_spec(), move |event| match event {
            TrayEvent::Activate { .. } => handle_tray_activate(&cb_handle),
            TrayEvent::Menu(id) => handle_tray_menu_action(&cb_handle, &id),
            _ => {}
        }) {
            Ok(tray) => {
                MACOS_TRAY.with(|cell| {
                    *cell.borrow_mut() = Some(tray);
                });
            }
            Err(err) => {
                if let Some(logger) = logger {
                    let meta = json!({ "error": err.to_string() });
                    logger.warn("tray", "failed to create macOS tray icon", Some(&meta));
                }
            }
        }
    }

    pub(super) fn destroy_tray() {
        MACOS_TRAY.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

#[derive(Default)]
struct TrayControllerInner {
    #[cfg(not(target_os = "macos"))]
    tray: Option<Tray>,
    #[cfg(not(target_os = "macos"))]
    tray_unsupported_logged: bool,
    #[cfg(target_os = "macos")]
    macos_tray_desired: bool,
    shortcut_id: Option<ShortcutId>,
    registered_accelerator: Option<String>,
    last_shortcut_error: Option<Option<String>>,
    quick_chat_icon_enabled: bool,
    quick_chat_shortcut_enabled: bool,
    quick_chat_accelerator: String,
    menu_bar_enabled: bool,
}

#[cfg(target_os = "macos")]
pub(crate) fn destroy_macos_tray_on_main_thread() {
    macos_tray::destroy_tray();
}

fn format_shortcut_registration_error(raw_accel: &str, err: &ShortcutError) -> String {
    match err {
        ShortcutError::Conflict => format!(
            "Quick Chat shortcut ({raw_accel}) is already in use by the system or another app."
        ),
        ShortcutError::PermissionDenied => {
            format!("Permission denied while registering Quick Chat shortcut ({raw_accel}).")
        }
        ShortcutError::Unsupported => {
            "Global Quick Chat shortcuts are unavailable in this desktop session.".to_string()
        }
        ShortcutError::InvalidAccelerator(_) => {
            format!("Quick Chat shortcut ({raw_accel}) is not supported.")
        }
        ShortcutError::NotRunning | ShortcutError::UnknownId | ShortcutError::Backend(_) => {
            format!("Failed to register Quick Chat shortcut ({raw_accel}): {err}")
        }
    }
}

/// Manages system tray presence and the global Quick Chat shortcut registration.
#[derive(Clone, Default)]
pub struct QuickChatTrayController {
    inner: Arc<Mutex<TrayControllerInner>>,
    logger: Option<Arc<LocalLogger>>,
    emit: Option<Arc<dyn Fn(StoreEvent) + Send + Sync>>,
    #[cfg(target_os = "macos")]
    macos_desired: Arc<AtomicBool>,
}

impl QuickChatTrayController {
    pub fn new(logger: Option<Arc<LocalLogger>>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(TrayControllerInner {
                menu_bar_enabled: true,
                quick_chat_icon_enabled: true,
                quick_chat_accelerator: DEFAULT_QUICK_CHAT_ACCELERATOR.to_string(),
                ..Default::default()
            })),
            logger,
            emit: None,
            #[cfg(target_os = "macos")]
            macos_desired: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_emitter(mut self, emit: Arc<dyn Fn(StoreEvent) + Send + Sync>) -> Self {
        self.emit = Some(emit);
        self
    }

    pub fn sync_from_settings(
        &self,
        settings: &DesktopSettings,
        menu_bar_enabled: bool,
        app_handle: Option<&AppHandle<AppState>>,
    ) {
        let shortcut_status = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.menu_bar_enabled = menu_bar_enabled;
            guard.quick_chat_icon_enabled = settings.quick_chat_icon_enabled;
            guard.quick_chat_shortcut_enabled = settings.quick_chat_shortcut_enabled;
            guard.quick_chat_accelerator = settings.quick_chat_shortcut.clone();

            self.sync_tray_locked(&mut guard, app_handle);
            self.sync_shortcut_locked(&mut guard, app_handle)
        };

        if let (Some(error), Some(emit)) = (shortcut_status, self.emit.as_ref()) {
            emit(StoreEvent::QuickChatShortcutStatus { error });
        }
    }

    /// Re-runs tray and shortcut synchronization once `AppHandle` becomes available after startup.
    pub fn sync_with_handle_if_needed(&self, app_handle: Option<&AppHandle<AppState>>) {
        if rune::quitting() {
            return;
        }
        let Some(handle) = app_handle else {
            return;
        };
        let shortcut_status = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.sync_tray_locked(&mut guard, Some(handle));
            self.sync_shortcut_locked(&mut guard, Some(handle))
        };
        if let (Some(error), Some(emit)) = (shortcut_status, self.emit.as_ref()) {
            emit(StoreEvent::QuickChatShortcutStatus { error });
        }
    }

    pub fn teardown(&self, app_handle: Option<&AppHandle<AppState>>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(not(target_os = "macos"))]
        {
            guard.tray = None;
        }
        #[cfg(target_os = "macos")]
        {
            guard.macos_tray_desired = false;
            self.macos_desired.store(false, Ordering::Release);
            if let Some(handle) = app_handle
                && !rune::quitting()
            {
                handle.update(|_state, _tx| {
                    macos_tray::destroy_tray();
                });
            }
        }
        if let (Some(id), Some(handle)) = (guard.shortcut_id.take(), app_handle)
            && !rune::quitting()
        {
            let _ = handle.unregister_shortcut(id);
        }
        guard.registered_accelerator = None;
        guard.last_shortcut_error = None;
    }

    /// Shutdown-safe tray & shortcut teardown called from the background worker during `App::on_quit`.
    ///
    /// On macOS/Windows, calling `AppHandle::unregister_shortcut` blocks on `Guard::drain` via the
    /// main UI thread, which deadlocks `on_quit` -> `ShutdownCoordinator::wait_until_done`. Rune
    /// releases window-host shortcut guards on exit, and `on_shutdown` destroys the macOS status
    /// item directly on the main thread.
    pub fn teardown_for_shutdown(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(not(target_os = "macos"))]
        {
            guard.tray = None;
        }
        #[cfg(target_os = "macos")]
        {
            guard.macos_tray_desired = false;
            self.macos_desired.store(false, Ordering::Release);
        }
        guard.shortcut_id = None;
        guard.registered_accelerator = None;
        guard.last_shortcut_error = None;
    }

    fn sync_tray_locked(
        &self,
        guard: &mut TrayControllerInner,
        app_handle: Option<&AppHandle<AppState>>,
    ) {
        if rune::quitting() {
            return;
        }
        let should_show = guard.menu_bar_enabled && guard.quick_chat_icon_enabled;

        #[cfg(target_os = "macos")]
        {
            let Some(handle) = app_handle.cloned() else {
                if !should_show {
                    guard.macos_tray_desired = false;
                    self.macos_desired.store(false, Ordering::Release);
                }
                return;
            };

            if guard.macos_tray_desired == should_show {
                return;
            }

            guard.macos_tray_desired = should_show;
            self.macos_desired.store(should_show, Ordering::Release);

            let desired_flag = self.macos_desired.clone();
            let logger = self.logger.clone();
            let handle_for_cb = handle.clone();
            handle.update(move |_state, _tx| {
                macos_tray::sync_tray_on_main_thread(
                    desired_flag.load(Ordering::Acquire),
                    &handle_for_cb,
                    logger.as_deref(),
                );
            });
        }

        #[cfg(not(target_os = "macos"))]
        {
            if !should_show {
                guard.tray = None;
                return;
            }
            if guard.tray.is_some() {
                return;
            }
            let Some(handle) = app_handle.cloned() else {
                return;
            };

            match Tray::new(build_tray_spec(), move |event| match event {
                TrayEvent::Activate { .. } => handle_tray_activate(&handle),
                TrayEvent::Menu(id) => handle_tray_menu_action(&handle, &id),
                _ => {}
            }) {
                Ok(tray) => {
                    guard.tray = Some(tray);
                }
                Err(TrayError::Unsupported) => {
                    if !guard.tray_unsupported_logged {
                        guard.tray_unsupported_logged = true;
                        if let Some(logger) = &self.logger {
                            logger.info(
                                "tray",
                                "system tray icon skipped on unsupported host platform",
                                None,
                            );
                        }
                    }
                }
                Err(err) => {
                    if let Some(logger) = &self.logger {
                        let meta = json!({ "error": err.to_string() });
                        logger.warn("tray", "failed to create system tray icon", Some(&meta));
                    }
                }
            }
        }
    }

    fn update_shortcut_status(
        guard: &mut TrayControllerInner,
        next_error: Option<String>,
    ) -> Option<Option<String>> {
        if guard.last_shortcut_error.as_ref() != Some(&next_error) {
            guard.last_shortcut_error = Some(next_error.clone());
            Some(next_error)
        } else {
            None
        }
    }

    fn sync_shortcut_locked(
        &self,
        guard: &mut TrayControllerInner,
        app_handle: Option<&AppHandle<AppState>>,
    ) -> Option<Option<String>> {
        self.sync_shortcut_locked_inner(guard, app_handle, rune::quitting())
    }

    fn sync_shortcut_locked_inner(
        &self,
        guard: &mut TrayControllerInner,
        app_handle: Option<&AppHandle<AppState>>,
        quitting: bool,
    ) -> Option<Option<String>> {
        // Never invoke `AppHandle::register_shortcut` / `unregister_shortcut` while Rune is
        // quitting: on macOS/Windows those calls block on `Guard::drain` via the main UI thread,
        // which is already blocked in `on_shutdown` -> `ShutdownCoordinator::wait_until_done`.
        if quitting {
            return None;
        }
        let handle = app_handle?;

        let desired = desired_quick_chat_accelerator(
            guard.quick_chat_shortcut_enabled,
            &guard.quick_chat_accelerator,
        );

        if desired == guard.registered_accelerator && desired.is_some() {
            return Self::update_shortcut_status(guard, None);
        }

        if let Some(prev_id) = guard.shortcut_id.take() {
            let _ = handle.unregister_shortcut(prev_id);
        }
        guard.registered_accelerator = None;

        let Some(raw_accel) = desired else {
            return Self::update_shortcut_status(guard, None);
        };
        let shortcut = match parse_quick_chat_shortcut(&raw_accel) {
            Ok(sc) => sc,
            Err(err) => {
                let message = format!("Quick Chat shortcut ({raw_accel}) is invalid: {err}");
                if guard
                    .last_shortcut_error
                    .as_ref()
                    .and_then(Option::as_deref)
                    != Some(message.as_str())
                    && let Some(logger) = &self.logger
                {
                    let meta = json!({ "accelerator": raw_accel, "error": err });
                    logger.warn("tray", "invalid quick chat global shortcut", Some(&meta));
                }
                return Self::update_shortcut_status(guard, Some(message));
            }
        };

        match handle.register_shortcut(shortcut, move |state: &mut AppState, _tx| {
            super::record_quick_chat_opened(
                state.desktop_settings.quick_chat_icon_enabled,
                state.desktop_settings.quick_chat_shortcut_enabled,
            );
            state.apply_store_event(StoreEvent::QuickChatToggled);
        }) {
            Ok(id) => {
                guard.shortcut_id = Some(id);
                guard.registered_accelerator = Some(raw_accel);
                Self::update_shortcut_status(guard, None)
            }
            Err(err) => {
                let message = format_shortcut_registration_error(&raw_accel, &err);
                if guard
                    .last_shortcut_error
                    .as_ref()
                    .and_then(Option::as_deref)
                    != Some(message.as_str())
                    && let Some(logger) = &self.logger
                {
                    let meta = json!({ "accelerator": raw_accel, "error": err.to_string() });
                    logger.warn(
                        "tray",
                        "failed to register quick chat global shortcut",
                        Some(&meta),
                    );
                }
                Self::update_shortcut_status(guard, Some(message))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::WindowCommand;

    #[test]
    fn parses_electron_and_rune_accelerators() {
        assert!(parse_quick_chat_shortcut(DEFAULT_QUICK_CHAT_ACCELERATOR).is_ok());
        assert!(parse_quick_chat_shortcut("CmdOrCtrl+Shift+Space").is_ok());
        assert!(parse_quick_chat_shortcut("Alt+Space").is_ok());
        assert!(parse_quick_chat_shortcut("Option+Space").is_ok());
        assert!(parse_quick_chat_shortcut("not-a-valid-key-xyz").is_err());
    }

    #[test]
    fn cleared_quick_chat_shortcut_is_not_registered() {
        let desired = |settings: &DesktopSettings| {
            desired_quick_chat_accelerator(
                settings.quick_chat_shortcut_enabled,
                &settings.quick_chat_shortcut,
            )
        };

        let mut settings = DesktopSettings::default();
        assert_eq!(
            desired(&settings).as_deref(),
            Some(DEFAULT_QUICK_CHAT_ACCELERATOR)
        );

        settings.quick_chat_shortcut = "Alt+Space".to_string();
        assert_eq!(desired(&settings).as_deref(), Some("Alt+Space"));

        // Clear leaves the shortcut enabled with no binding: nothing is registered.
        settings.quick_chat_shortcut.clear();
        assert_eq!(desired(&settings), None);
        settings.quick_chat_shortcut = "  ".to_string();
        assert_eq!(desired(&settings), None);

        settings.quick_chat_shortcut = "Alt+Space".to_string();
        settings.quick_chat_shortcut_enabled = false;
        assert_eq!(desired(&settings), None);
    }

    #[test]
    fn builds_non_empty_tray_bitmap_for_macos_and_standard_sizes() {
        for size in [16usize, 18usize] {
            let rgba = build_tray_bitmap_rgba(size);
            assert_eq!(rgba.len(), size * size * 4);
            let opaque_count = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] == 255)
                .count();
            let transparent_count = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] == 0)
                .count();
            assert!(opaque_count > 0);
            assert!(transparent_count > 0);
        }
    }

    #[test]
    fn tray_click_toggles_utility_and_quick_chat_toggled_toggles_quick_chat() {
        let mut state = AppState::default();
        let (window_tx, mut window_rx) = tokio::sync::mpsc::unbounded_channel();
        state.services.window_tx = Some(window_tx);

        state.apply_store_event(StoreEvent::MenuInvoked("tray_click".to_string()));
        assert_eq!(
            window_rx.try_recv().ok(),
            Some(WindowCommand::ToggleUtility)
        );

        state.apply_store_event(StoreEvent::QuickChatToggled);
        assert_eq!(
            window_rx.try_recv().ok(),
            Some(WindowCommand::ToggleQuickChat)
        );
    }

    #[test]
    fn formats_shortcut_registration_errors_and_clears_state_on_shutdown() {
        let conflict = format_shortcut_registration_error("Option+Space", &ShortcutError::Conflict);
        assert!(conflict.contains("Option+Space"));
        assert!(conflict.contains("already in use"));

        let unsupported =
            format_shortcut_registration_error("Alt+Space", &ShortcutError::Unsupported);
        assert!(unsupported.contains("unavailable"));

        let controller = QuickChatTrayController::new(None);
        {
            let mut guard = controller.inner.lock().unwrap();
            assert_eq!(
                QuickChatTrayController::update_shortcut_status(&mut guard, Some(conflict.clone())),
                Some(Some(conflict.clone()))
            );
            assert_eq!(
                QuickChatTrayController::update_shortcut_status(&mut guard, Some(conflict.clone())),
                None
            );
            assert_eq!(
                QuickChatTrayController::update_shortcut_status(&mut guard, None),
                Some(None)
            );
            guard.registered_accelerator = Some("Alt+Space".to_string());
            guard.last_shortcut_error = Some(Some(conflict));
        }
        controller.teardown_for_shutdown();
        let guard = controller.inner.lock().unwrap();
        assert!(guard.shortcut_id.is_none());
        assert!(guard.registered_accelerator.is_none());
        assert!(guard.last_shortcut_error.is_none());
    }

    #[test]
    fn sync_shortcut_skips_ui_thread_calls_when_quitting() {
        let controller = QuickChatTrayController::new(None);
        let mut guard = controller.inner.lock().unwrap();
        guard.quick_chat_shortcut_enabled = true;
        guard.quick_chat_accelerator = "Alt+Space".to_string();
        guard.registered_accelerator = Some("CmdOrCtrl+Shift+Space".to_string());

        // With quitting=true, sync_shortcut_locked_inner must return early without touching
        // registered state or attempting to call into the main UI thread.
        let status = controller.sync_shortcut_locked_inner(&mut guard, None, true);
        assert_eq!(status, None);
        assert_eq!(
            guard.registered_accelerator.as_deref(),
            Some("CmdOrCtrl+Shift+Space")
        );
    }

    #[test]
    fn tray_id_matches_packaged_identifier() {
        assert_eq!(TRAY_ID, "com.cowork.desktop");
    }
}
