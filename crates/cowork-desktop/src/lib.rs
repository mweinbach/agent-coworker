//! Native Cowork desktop application built on Rune.
//!
//! Shared core modules (`theme`, `router`, `actions`, `state`, `ws`, `lib`) are owned by
//! `architect`. Feature modules (`views/chat`, `views/shell`, `views/settings`, `native`) are
//! owned exclusively by their respective swarm authors.

pub mod actions;
pub mod motion;
pub mod native;
pub mod router;
pub mod shortcuts;
pub mod state;
pub mod theme;
pub mod views;
pub mod ws;

pub use native::menu::{
    ApplicationMenu, ApplicationMenuEntry, ApplicationMenuItem, MenuPlatform, MenuRole,
    build_application_menu, build_application_menu_for_platform, dispatch_menu_command_with_tx,
};
pub use shortcuts::{is_apple_platform, shortcut_label, shortcut_label_for_platform};

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::{App, AppHandle, AppSpec, Cx, El, KeyEvent, Titlebar, Tx, Waker, WindowSpec};
use tokio::sync::mpsc;

use crate::actions::{Action, ChatAction, NavAction, ShellAction};
use crate::router::{SettingsPageId, ViewId};
use crate::state::{
    AppState, WINDOW_QUICK_CHAT, WINDOW_THREAD, WINDOW_UTILITY, WindowCommand, WindowMode,
};
use crate::theme::ThemePreference;

type ThreadWindowServices = (
    mpsc::UnboundedSender<ws::WsCommand>,
    mpsc::UnboundedSender<crate::actions::NativeCommand>,
    mpsc::UnboundedSender<WindowCommand>,
    Waker,
);

#[derive(Default)]
struct SharedWindowHub {
    shared: Option<AppState>,
    main_handle: Option<AppHandle<AppState>>,
    quick_chat_handle: Option<AppHandle<AppState>>,
    utility_handle: Option<AppHandle<AppState>>,
    thread_handle: Option<AppHandle<AppState>>,
    thread_services: Option<ThreadWindowServices>,
    window_rx: Option<mpsc::UnboundedReceiver<WindowCommand>>,
    wakers: Vec<(WindowMode, Waker)>,
    pending_sync_repaint: [bool; 4],
    secondary_active: bool,
    pending_popup_opens: Vec<(WindowMode, AppHandle<AppState>)>,
}

thread_local! {
    static WINDOW_HUB: RefCell<SharedWindowHub> = RefCell::new(SharedWindowHub::default());
}

fn mode_index(mode: WindowMode) -> usize {
    match mode {
        WindowMode::Main => 0,
        WindowMode::QuickChat => 1,
        WindowMode::Utility => 2,
        WindowMode::Thread => 3,
    }
}

fn any_secondary_visible(hub: &SharedWindowHub) -> bool {
    hub.quick_chat_handle
        .as_ref()
        .is_some_and(|handle| handle.is_visible())
        || hub
            .utility_handle
            .as_ref()
            .is_some_and(|handle| handle.is_visible())
        || hub
            .thread_handle
            .as_ref()
            .is_some_and(|handle| handle.is_visible())
}

fn is_mode_visible(hub: &SharedWindowHub, mode: WindowMode) -> bool {
    match mode {
        WindowMode::Main => true,
        WindowMode::QuickChat => hub
            .quick_chat_handle
            .as_ref()
            .is_some_and(|handle| handle.is_visible()),
        WindowMode::Utility => hub
            .utility_handle
            .as_ref()
            .is_some_and(|handle| handle.is_visible()),
        WindowMode::Thread => hub
            .thread_handle
            .as_ref()
            .is_some_and(|handle| handle.is_visible()),
    }
}

fn enter_shared_turn(state: &mut AppState) {
    if state.scene_mode {
        return;
    }
    WINDOW_HUB.with(|cell| {
        let mut hub = cell.borrow_mut();
        if let Some(ref mut shared) = hub.shared {
            state.swap_shared_core(shared);
        }
        if state.window_mode == WindowMode::Thread
            && let Some((ws_tx, native_tx, window_tx, waker)) = hub.thread_services.as_ref()
        {
            state.services.ws_tx = Some(ws_tx.clone());
            state.services.native_tx = Some(native_tx.clone());
            state.services.window_tx = Some(window_tx.clone());
            state.services.poll_waker = Some(waker.clone());
        }
    });
    if state.begin_window_turn() {
        state.shared_dirty = true;
    }
}

fn leave_shared_turn(state: &mut AppState) {
    if state.scene_mode {
        return;
    }
    state.end_window_turn();
    let current_mode = state.window_mode;
    let dirty = std::mem::take(&mut state.shared_dirty);
    let mut wake_list: Vec<Waker> = Vec::new();
    let mut popup_opens: Vec<AppHandle<AppState>> = Vec::new();
    WINDOW_HUB.with(|cell| {
        let mut hub = cell.borrow_mut();
        if current_mode == WindowMode::Main {
            let secondary_needed = hub.secondary_active
                || !hub.pending_popup_opens.is_empty()
                || any_secondary_visible(&hub)
                || hub.pending_sync_repaint[mode_index(WindowMode::QuickChat)]
                || hub.pending_sync_repaint[mode_index(WindowMode::Utility)]
                || hub.pending_sync_repaint[mode_index(WindowMode::Thread)];
            if !secondary_needed {
                // Keep the shared core resident inside Main while no secondary window is open,
                // avoiding two full-state swaps and hidden-window wakes on every turn.
                hub.shared = None;
                return;
            }
            if let Some(ref mut shared) = hub.shared {
                state.swap_shared_core(shared);
            } else {
                let mut shared = AppState::default();
                state.swap_shared_core(&mut shared);
                hub.shared = Some(shared);
            }
            popup_opens.extend(hub.pending_popup_opens.drain(..).map(|(_, handle)| handle));
        } else if let Some(ref mut shared) = hub.shared {
            state.swap_shared_core(shared);
            hub.secondary_active =
                any_secondary_visible(&hub) || !hub.pending_popup_opens.is_empty();
        } else {
            // Do not seed shared state from a secondary window before Main completes a turn.
            return;
        }
        if dirty {
            let mut dirty_modes = Vec::new();
            for (mode, waker) in &hub.wakers {
                if *mode != current_mode && is_mode_visible(&hub, *mode) {
                    dirty_modes.push(*mode);
                    wake_list.push(waker.clone());
                }
            }
            for mode in dirty_modes {
                hub.pending_sync_repaint[mode_index(mode)] = true;
            }
        }
    });
    for handle in popup_opens {
        handle.open();
        handle.wake();
    }
    for waker in wake_list {
        (waker)();
    }
}

type SceneEntry = (&'static str, fn(&mut AppState));

static SCENES: &[SceneEntry] = &[
    ("default", scene_default),
    ("light", scene_light),
    ("dark", scene_dark),
    ("settings", scene_settings),
    ("chat", scene_chat),
    ("chat-demo", scene_chat_demo),
    ("activity", scene_activity),
    ("insights", scene_insights),
    ("genui", scene_genui),
    ("handoff", scene_handoff),
    ("comparison", scene_comparison),
    ("comparison-csv", scene_comparison_csv),
    ("sheet-editor", scene_sheet_editor),
    ("word", scene_word),
    ("word-editor", scene_word_editor),
    ("slides-editor", scene_slides_editor),
    ("file-starters", scene_file_starters),
    ("quick-chat", scene_quick_chat),
    ("thread-window", scene_thread_window),
    ("utility", scene_utility),
    ("tasks", scene_tasks),
];

fn apply_scene_env_overrides(state: &mut AppState) {
    state.scene_mode = true;
    if let Ok(raw) = std::env::var("COWORK_ACCENT_PALETTE")
        && let Some(palette) = theme::AccentPalette::parse(&raw)
    {
        state.desktop_settings.accent_palette = palette;
    }
    if let Ok(raw) = std::env::var("COWORK_MENU_BAR_PLATFORM")
        && let Some(platform) = state::DesktopPlatformOverride::parse(&raw)
    {
        state.menu_platform_override = Some(platform);
    }
    if let Ok(raw) = std::env::var("COWORK_SHOW_MENU_BAR") {
        match raw.trim().to_ascii_lowercase().as_str() {
            "0" | "false" | "off" => state.desktop_settings.show_menu_bar = false,
            "1" | "true" | "on" => state.desktop_settings.show_menu_bar = true,
            _ => {}
        }
    }
}

fn scene_default(state: &mut AppState) {
    apply_scene_env_overrides(state);
}

fn scene_activity(state: &mut AppState) {
    apply_scene_env_overrides(state);
    state.activity_preview = true;
}

fn scene_light(state: &mut AppState) {
    apply_scene_env_overrides(state);
    state.desktop_settings.theme = ThemePreference::Light;
    state.system_dark_override = Some(false);
}

fn scene_dark(state: &mut AppState) {
    apply_scene_env_overrides(state);
    state.desktop_settings.theme = ThemePreference::Dark;
    state.system_dark_override = Some(true);
}

/// The Settings surface. `COWORK_SCENE_SETTINGS_PAGE` names a page other than the default
/// Models page by its route segment (for example `desktop` or `behavior`); an unknown or empty
/// segment falls back to Models. With `COWORK_SCENE_SEED` set (any value), the `chat-demo`
/// workspace, threads and providers are seeded first, so workspace-gated pages (Models,
/// Subagents, Tool Access) render populated lists instead of "open a workspace first".
fn scene_settings(state: &mut AppState) {
    apply_scene_env_overrides(state);
    if std::env::var("COWORK_SCENE_SEED").is_ok() {
        scene_chat_demo(state);
    }
    let requested = std::env::var("COWORK_SCENE_SETTINGS_PAGE").unwrap_or_default();
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::from_route_segment(&requested),
    ))));
}

/// The Tasks view's landing, with the Tasks feature flag switched on so the surface exists.
fn scene_tasks(state: &mut AppState) {
    apply_scene_env_overrides(state);
    state.feature_flags.insert("tasks".into(), true);
    state.dispatch(Action::Navigate(NavAction::OpenView(ViewId::Task)));
}

fn scene_chat(state: &mut AppState) {
    apply_scene_env_overrides(state);
    state.dispatch(Action::Navigate(NavAction::OpenView(ViewId::Chat)));
    apply_scene_composer(state);
}

fn seed_demo_workspace(state: &mut AppState, name: &str, path: &str) {
    apply_scene_env_overrides(state);
    state.provider_catalog = vec![
        state::ProviderSummary {
            id: "anthropic".to_string(),
            name: "Anthropic".to_string(),
            configured: true,
            models: vec![
                state::ProviderModelSummary {
                    id: "claude-sonnet-4-5".to_string(),
                    name: "Claude Sonnet 4.5".to_string(),
                    enabled: true,
                    custom: false,
                    supports_reasoning: true,
                    built_in_reasoning: false,
                    reasoning_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                    ],
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                },
                state::ProviderModelSummary {
                    id: "claude-haiku-4-5".to_string(),
                    name: "Claude Haiku 4.5".to_string(),
                    enabled: true,
                    custom: false,
                    supports_reasoning: false,
                    built_in_reasoning: false,
                    reasoning_efforts: Vec::new(),
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                },
            ],
            ..Default::default()
        },
        state::ProviderSummary {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            configured: true,
            models: vec![state::ProviderModelSummary {
                id: "gpt-4.1".to_string(),
                name: "GPT-4.1".to_string(),
                enabled: true,
                custom: false,
                supports_reasoning: false,
                built_in_reasoning: false,
                reasoning_efforts: Vec::new(),
                default_reasoning_effort: None,
                compaction: Default::default(),
            }],
            ..Default::default()
        },
    ];
    let ws_rt = state
        .workspace_runtime_by_id
        .entry("ws-demo".to_string())
        .or_default();
    ws_rt.server_state = state::ServerLifecycleState::Running {
        ws_url: "ws://127.0.0.1:7337/ws".to_string(),
        port: 7337,
    };
    ws_rt.provider_statuses = vec![
        state::ProviderStatusSummary {
            provider: "anthropic".to_string(),
            healthy: true,
            connected: true,
            auth_method: Some("api_key".to_string()),
            ..Default::default()
        },
        state::ProviderStatusSummary {
            provider: "openai".to_string(),
            healthy: true,
            connected: true,
            auth_method: Some("api_key".to_string()),
            ..Default::default()
        },
    ];
    let mut demo_ws = state::WorkspaceRecord::new("ws-demo", name, path, 1_700_000_000_000);
    demo_ws.default_provider = Some("anthropic".to_string());
    demo_ws.default_model = Some("claude-sonnet-4-5".to_string());
    state.workspaces.push(demo_ws);
    state.workspace_order.push("ws-demo".to_string());
    state.active_workspace_id = Some("ws-demo".to_string());
}

/// Keep examples usable when the native launcher starts outside the repository.
fn seed_example_workspace(state: &mut AppState, name: &str, folder: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(folder);
    let path = if path.is_dir() {
        path
    } else {
        std::path::absolute("crates/cowork-desktop/examples")
            .expect("scene working directory")
            .join(folder)
    };
    seed_demo_workspace(state, name, &path.to_string_lossy());
}

fn seed_vendor_review(state: &mut AppState) {
    seed_example_workspace(state, "Vendor review", "vendor-review");
}

/// A standalone report exercising rich text, numeric metrics, an actual visualization and a callout.
fn scene_insights(state: &mut AppState) {
    seed_example_workspace(state, "Release review", "release-check");
    let id = "release-check";
    state.threads.push(state::ThreadRecord {
        id: id.into(),
        workspace_id: "ws-demo".into(),
        title: "Weekly API health".into(),
        status: state::ThreadStatus::Active,
        session_id: Some(id.into()),
        provider: Some("anthropic".into()),
        model: Some("claude-sonnet-4-5".into()),
        ..Default::default()
    });
    let rt = state.thread_runtime_by_id.entry(id.into()).or_default();
    rt.hydrated = true;
    rt.replace_feed(vec![
        demo_text(
            "request",
            state::FeedMessageRole::User,
            "How did the API perform this week? Are we ready to roll out?",
            1,
        ),
        demo_text(
            "result",
            state::FeedMessageRole::Assistant,
            include_str!("../examples/release-check/Report.md"),
            2,
        ),
    ]);
    state
        .workspace_socket_by_id
        .insert("ws-demo".into(), ws::WsConnectionState::Connected);
    state.dispatch(Action::Navigate(NavAction::OpenThread(id.into())));
}

/// Interactive GenUI demo exercising reactive JSX primitives, SVG, Diff, Tabs, and Chart.
fn scene_genui(state: &mut AppState) {
    seed_example_workspace(state, "GenUI demo", "genui-demo");
    let id = "genui-demo";
    state.threads.push(state::ThreadRecord {
        id: id.into(),
        workspace_id: "ws-demo".into(),
        title: "Canary rollout planner".into(),
        status: state::ThreadStatus::Active,
        session_id: Some(id.into()),
        provider: Some("openai".into()),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    });
    let rt = state.thread_runtime_by_id.entry(id.into()).or_default();
    rt.hydrated = true;
    rt.replace_feed(vec![
        demo_text(
            "request",
            state::FeedMessageRole::User,
            "Give me an interactive rollout planner for v2.4 with checks, diff, and traffic split.",
            1,
        ),
        demo_text(
            "result",
            state::FeedMessageRole::Assistant,
            include_str!("../examples/genui-demo/Reply.md"),
            2,
        ),
    ]);
    state
        .workspace_socket_by_id
        .insert("ws-demo".into(), ws::WsConnectionState::Connected);
    state.dispatch(Action::Navigate(NavAction::OpenThread(id.into())));
}

fn scene_file_starters(state: &mut AppState) {
    seed_vendor_review(state);
    state.dispatch(Action::Navigate(NavAction::OpenNewChat {
        workspace_id: Some("ws-demo".into()),
    }));
    state.chat_ui.landing_starter_files = Some((
        "ws-demo".into(),
        vec!["Alder.txt".into(), "Finch.txt".into()],
    ));
}

fn scene_handoff(state: &mut AppState) {
    seed_vendor_handoff(state, false);
}

fn scene_comparison(state: &mut AppState) {
    seed_vendor_handoff(state, true);
}

/// Scenes have no native worker. Load this example with the same reader as an opened file.
fn scene_comparison_csv(state: &mut AppState) {
    use native::file_preview_read::{DEFAULT_PREVIEW_MAX_BYTES, load_file_preview_state};

    scene_comparison(state);
    let workspace = state.active_workspace().expect("seeded vendor review");
    let root = std::path::PathBuf::from(&workspace.path);
    let path = root.join("Comparison.csv");
    match load_file_preview_state(&[root], &workspace.id, &path, DEFAULT_PREVIEW_MAX_BYTES) {
        Ok(preview) => state.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
            preview,
        )))),
        Err(err) => eprintln!("Could not load the sample spreadsheet: {err}"),
    }
}

/// The spreadsheet editor with a small workbook. `COWORK_SCENE_SHEET` poses it: `select`, `type`,
/// `menu`, `numbers`, `fill`, `chart`, `chart-kinds`, `chart-insert`, `find`, `opening`,
/// or one of the `macro-` poses in `sheet/macros`.
fn scene_sheet_editor(state: &mut AppState) {
    scene_comparison(state);
    let pose = std::env::var("COWORK_SCENE_SHEET").unwrap_or_default();
    let has_macros = pose.starts_with("macro") && pose != "macro-first";
    let is_old = pose.starts_with("old");
    let book = if is_old {
        views::preview::sheet::sample_old(&pose)
    } else if has_macros {
        views::preview::sheet::sample_with_macros(&pose)
    } else {
        views::preview::sheet::sample_book()
    };
    let name = if is_old {
        "Budget.xls"
    } else if has_macros {
        "Budget.xlsm"
    } else {
        "Budget.xlsx"
    };
    let book = match book {
        Ok(book) => book,
        Err(err) => return eprintln!("Could not build the sample workbook: {err}"),
    };
    let preview = state::FilePreviewState {
        workspace_id: "ws-demo".into(),
        path: name.into(),
        title: name.into(),
        is_binary: true,
        spreadsheet: Some(book),
        ..Default::default()
    };
    state.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
        preview,
    ))));
    state.shell_ui.preview_maximized = true;
    views::preview::sheet::pose_sample(state, &pose);
}

fn scene_word(state: &mut AppState) {
    show_sample_document(state, false);
}

/// `COWORK_SCENE_POPUP` opens something: style, color, table, insert, context, or find. With
/// `paste` it pastes part of a web page.
fn scene_word_editor(state: &mut AppState) {
    show_sample_document(state, true);
}

fn show_sample_document(state: &mut AppState, edit: bool) {
    seed_vendor_handoff(state, false);
    if let Err(err) = views::preview::office::word::example::show(state, edit) {
        eprintln!("Could not open the sample document: {err}");
    }
}

/// The slide editor with a small deck, or the one in `COWORK_SCENE_SLIDES_FILE`.
/// `COWORK_SCENE_SLIDES` poses it: `select`, `type`,
/// `insert`, `layout`, `fill`, `arrange`, `shape-menu`, `slides`, `save`, `transitions`, or `show`
/// for the slide show.
/// `COWORK_SCENE_FILE` names a presentation to open instead.
fn scene_slides_editor(state: &mut AppState) {
    scene_comparison(state);
    if let Ok(path) = std::env::var("COWORK_SCENE_FILE") {
        match std::fs::read(&path) {
            Ok(deck) => open_slides_scene(state, &path, &deck),
            Err(err) => eprintln!("Could not read {path}: {err}"),
        }
        return;
    }
    let spec = serde_json::json!({
        "theme": "clean",
        "title": "Third quarter review",
        "slides": [
            {"layout": "title", "title": "Third quarter review", "subtitle": "What changed, and what we do next"},
            {"layout": "content", "title": "Growth came from existing customers", "notes": "Lead with retention.",
                "body": ["Net revenue retention rose to 118%", "New customers were flat against last year", "Pricing changes land in the fourth quarter"]},
            {"layout": "chart", "title": "Subscriptions now carry the quarter", "body": "Services shrank by choice.",
                "chart": {"type": "column", "categories": ["Q4", "Q1", "Q2", "Q3"], "series": [
                    {"name": "Subscriptions", "values": [4.1, 4.6, 5.2, 6.4]},
                    {"name": "Services", "values": [2.2, 2.1, 1.9, 1.8]}]}},
            {"layout": "table", "title": "Results by region", "table": {"rows": [
                ["Region", "Revenue", "Growth"], ["North America", "$4.1M", "+18%"], ["Europe", "$2.7M", "+11%"]]}},
            {"layout": "closing", "title": "Approve the build plan", "body": "We need a decision this month."}
        ]
    });
    let sample = || {
        spec.as_object()
            .ok_or("The sample is not an object.".to_owned())
            .and_then(|spec| cowork_office::slides::create(spec, &Default::default()))
            .and_then(|(deck, _)| deck.save())
    };
    let deck = match std::env::var_os("COWORK_SCENE_SLIDES_FILE") {
        Some(path) => std::fs::read(path).map_err(|err| err.to_string()),
        None => sample(),
    };
    let deck = match deck {
        Ok(deck) => deck,
        Err(err) => return eprintln!("Could not build the sample deck: {err}"),
    };
    open_slides_scene(state, "Quarterly review.pptx", &deck);
}

fn open_slides_scene(state: &mut AppState, path: &str, deck: &[u8]) {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let preview = state::FilePreviewState {
        workspace_id: "ws-demo".into(),
        path: name.into(),
        title: name.into(),
        is_binary: true,
        presentation: Some(Box::default()),
        ..Default::default()
    };
    state.dispatch(Action::Shell(ShellAction::OpenFilePreview(Box::new(
        preview,
    ))));
    state.shell_ui.preview_maximized = true;
    state.preview_ui.active_slide = 1;
    views::preview::office::open_sample(state, deck);
}

fn seed_vendor_handoff(state: &mut AppState, open: bool) {
    seed_vendor_review(state);
    state
        .workspace_socket_by_id
        .insert("ws-demo".into(), ws::WsConnectionState::Connected);
    let thread_id = "vendor-review";
    state.threads.push(state::ThreadRecord {
        id: thread_id.into(),
        workspace_id: "ws-demo".into(),
        title: "Compare production quotes".into(),
        status: state::ThreadStatus::Active,
        session_id: Some(thread_id.into()),
        ..Default::default()
    });
    let rt = state
        .thread_runtime_by_id
        .entry(thread_id.into())
        .or_default();
    rt.hydrated = true;
    let card = include_str!("../examples/vendor-review/Handoff.json");
    rt.feed = vec![
        demo_text(
            "request",
            state::FeedMessageRole::User,
            "Compare the two production quotes. What does the extra money buy us?",
            1,
        ),
        demo_text(
            "result",
            state::FeedMessageRole::Assistant,
            &format!("```ui\n{card}\n```"),
            2,
        ),
    ];
    rt.sync_item_revs();
    state.dispatch(Action::Navigate(NavAction::OpenThread(thread_id.into())));
    if open {
        views::chat::comparison::ComparisonView::open(
            state,
            Arc::new(serde_json::from_str(card).expect("bundled vendor handoff")),
            Some("ws-demo".into()),
        );
    }
}

/// A populated chat: a user prompt, a long activity trace split by interim notes, a final
/// reply, generative UI and a pending approval. `COWORK_SCENE_POPUP` opens a composer popover;
/// `COWORK_SCENE_TRACE` sets the trace's state (see [`apply_scene_trace`]).
fn scene_chat_demo(state: &mut AppState) {
    seed_example_workspace(state, "Demo Project", "release-check");
    state.threads.push(state::ThreadRecord {
        id: "th-demo".to_string(),
        workspace_id: "ws-demo".to_string(),
        title: "Rune UI parity audit".to_string(),
        status: state::ThreadStatus::Active,
        session_id: Some("th-demo".to_string()),
        provider: Some("anthropic".to_string()),
        model: Some("claude-sonnet-4-5".to_string()),
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_060_000,
        ..Default::default()
    });
    let rt = state
        .thread_runtime_by_id
        .entry("th-demo".to_string())
        .or_default();
    rt.hydrated = true;
    rt.feed = vec![
        state::FeedItem::Message {
            id: "msg-user-1".to_string(),
            role: state::FeedMessageRole::User,
            content: "Review `theme.rs` and verify the patch diff.".to_string(),
            client_message_id: Some("cm-1".to_string()),
            attachments: Vec::new(),
            references: Vec::new(),
            citations: Vec::new(),
            streaming: false,
            timestamp_ms: 1_700_000_005_000,
        },
        state::FeedItem::Message {
            id: "msg-asst-1".to_string(),
            role: state::FeedMessageRole::Assistant,
            content: "### Theme Summary\n\nUpdated primary controls to use warm semantic accent tokens:\n\n- `bg_contrast` now uses `tok.cta_bg` across light, dark, and high-contrast\n- `bg_icon_button_contrast` uses `tok.send_bg` for composer send\n\n```rust\nkit.c.bg_contrast = tok.cta_bg;\n```\n\nReview the pending command approval below to run tests."
                .to_string(),
            client_message_id: None,
            attachments: Vec::new(),
            references: Vec::new(),
            citations: vec![state::CitationSource {
                label: Some("Rune Palette".to_string()),
                title: Some("Cowork Design Tokens".to_string()),
                url: "https://example.invalid/tokens".to_string(),
                domain: Some("example.invalid".to_string()),
                snippet: None,
                reference_id: None,
            }],
            streaming: false,
            timestamp_ms: 1_700_000_025_000,
        },
    ];
    rt.feed.push(state::FeedItem::Message {
        id: "msg-asst-genui".to_string(),
        role: state::FeedMessageRole::Assistant,
        content: concat!(
            "```ui\n",
            r#"{"type":"gallery","images":[
                {"src":"Cool.svg","caption":"Lagoon"},
                {"src":"Warm.svg","caption":"Marigold"},
                {"src":"Neutral.svg","caption":"Slate"}
            ]}"#,
            "\n```\n\n",
            include_str!("../examples/release-check/Report.md"),
        )
        .to_owned(),
        client_message_id: None,
        attachments: Vec::new(),
        references: Vec::new(),
        citations: Vec::new(),
        streaming: false,
        timestamp_ms: 1_700_000_028_000,
    });
    // The turn's activity trace sits between the prompt and the final reply.
    rt.feed.splice(1..1, trace_demo_steps());
    rt.sync_item_revs();
    rt.pending_interactions
        .push(state::ChatInteraction::CommandApproval {
            request_id: cowork_protocol::JsonRpcLiteId::Number(42),
            item_id: "cmd-approval-1".to_string(),
            command: Some("cargo test -p cowork-desktop".to_string()),
            cwd: Some("/tmp/cowork-demo".to_string()),
            reason: Some("Verify updated theme and reducer tests".to_string()),
            risk_code: Some("low".to_string()),
            title: None,
            detail: None,
            dangerous: false,
        });
    rt.agents.push(state::ThreadAgentSummary {
        agent_id: "sub-rev-1".to_string(),
        name: "reviewer".to_string(),
        nickname: Some("Reviewer".to_string()),
        title: Some("Inspect contrast tokens".to_string()),
        role: Some("verifier".to_string()),
        depth: 1,
        status: "completed".to_string(),
        model: Some("claude-sonnet-4-5".to_string()),
        usage_label: Some("1.2k tok".to_string()),
        started_at: Some(1_700_000_014_000),
        completed_at: Some(1_700_000_016_000),
        error: None,
    });
    let child = state
        .thread_runtime_by_id
        .entry("sub-rev-1".into())
        .or_default();
    child.hydrated = true;
    child.child_session = true;
    child.replace_feed(vec![demo_text(
        "sub-msg-1",
        state::FeedMessageRole::Assistant,
        "Verified WCAG AA contrast for `tok.cta_on` and `tok.send_on` across light, dark, and high-contrast variants.",
        1_700_000_015_500,
    )]);
    state.dispatch(Action::Navigate(NavAction::OpenThread(
        "th-demo".to_string(),
    )));
    apply_scene_trace(state);
    if let Ok(popup) = std::env::var("COWORK_SCENE_POPUP") {
        state
            .workspace_socket_by_id
            .insert("ws-demo".to_string(), ws::WsConnectionState::Connected);
        state.provider_catalog = vec![
            state::ProviderSummary {
                id: "anthropic".to_string(),
                name: "Anthropic".to_string(),
                configured: true,
                models: vec![
                    state::ProviderModelSummary {
                        id: "claude-opus-4-8".to_string(),
                        name: "Claude Opus 4.8".to_string(),
                        enabled: true,
                        custom: false,
                        supports_reasoning: true,
                        built_in_reasoning: false,
                        reasoning_efforts: vec![
                            "low".to_string(),
                            "medium".to_string(),
                            "high".to_string(),
                            "max".to_string(),
                        ],
                        default_reasoning_effort: None,
                        compaction: Default::default(),
                    },
                    state::ProviderModelSummary {
                        id: "claude-sonnet-4-5".to_string(),
                        name: "Claude Sonnet 4.5".to_string(),
                        enabled: true,
                        custom: false,
                        supports_reasoning: true,
                        built_in_reasoning: false,
                        reasoning_efforts: vec![
                            "low".to_string(),
                            "medium".to_string(),
                            "high".to_string(),
                            "max".to_string(),
                        ],
                        default_reasoning_effort: None,
                        compaction: Default::default(),
                    },
                    state::ProviderModelSummary {
                        id: "claude-haiku-4-5".to_string(),
                        name: "Claude Haiku 4.5".to_string(),
                        enabled: true,
                        custom: false,
                        supports_reasoning: false,
                        built_in_reasoning: false,
                        reasoning_efforts: Vec::new(),
                        default_reasoning_effort: None,
                        compaction: Default::default(),
                    },
                ],
                ..Default::default()
            },
            state::ProviderSummary {
                id: "openai".to_string(),
                name: "OpenAI".to_string(),
                configured: true,
                models: vec![
                    state::ProviderModelSummary {
                        id: "gpt-5.4".to_string(),
                        name: "GPT-5.4".to_string(),
                        enabled: true,
                        custom: false,
                        supports_reasoning: true,
                        built_in_reasoning: false,
                        reasoning_efforts: vec![
                            "low".to_string(),
                            "medium".to_string(),
                            "high".to_string(),
                            "xhigh".to_string(),
                        ],
                        default_reasoning_effort: None,
                        compaction: Default::default(),
                    },
                    state::ProviderModelSummary {
                        id: "gpt-4.1".to_string(),
                        name: "GPT-4.1".to_string(),
                        enabled: true,
                        custom: false,
                        supports_reasoning: false,
                        built_in_reasoning: false,
                        reasoning_efforts: Vec::new(),
                        default_reasoning_effort: None,
                        compaction: Default::default(),
                    },
                ],
                ..Default::default()
            },
            state::ProviderSummary {
                id: "google".to_string(),
                name: "Google".to_string(),
                configured: true,
                models: vec![state::ProviderModelSummary {
                    id: "gemini-2.5-pro".to_string(),
                    name: "Gemini 2.5 Pro".to_string(),
                    enabled: true,
                    custom: false,
                    supports_reasoning: false,
                    built_in_reasoning: false,
                    reasoning_efforts: Vec::new(),
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                }],
                ..Default::default()
            },
            state::ProviderSummary {
                id: "bedrock".to_string(),
                name: "Amazon Bedrock".to_string(),
                configured: true,
                models: vec![state::ProviderModelSummary {
                    id: "claude-sonnet-4-6".to_string(),
                    name: "Claude Sonnet 4.6".to_string(),
                    enabled: true,
                    custom: false,
                    supports_reasoning: true,
                    built_in_reasoning: false,
                    reasoning_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                    ],
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                }],
                ..Default::default()
            },
        ];
        if let Some(tr) = state.threads.iter_mut().find(|t| t.id == "th-demo") {
            tr.model = Some("claude-opus-4-8".to_string());
            tr.reasoning_effort = Some("high".to_string());
        }
        match popup.trim().to_ascii_lowercase().as_str() {
            "model" => {
                let _ = state
                    .chat_ui
                    .model_combobox
                    .step(rune_kit::ComboboxEvent::Toggle {
                        current: Some("anthropic\x1fclaude-opus-4-8"),
                    });
            }
            "effort" => {
                state.chat_ui.reasoning_open = true;
            }
            _ => {}
        }
    }
    apply_scene_composer(state);
}

/// Seeds the composer of a headless scene (`chat`, `chat-demo`, `quick-chat`) for snapshots:
/// `COWORK_SCENE_COMPOSER_TEXT` is typed into it (a literal `\n` makes a new line), and
/// `COWORK_SCENE_COMPOSER_ATTACHMENT` (any value) adds a file attachment to the draft.
fn apply_scene_composer(state: &mut AppState) {
    let key = state.composer_key();
    if let Ok(raw) = std::env::var("COWORK_SCENE_COMPOSER_TEXT") {
        let text = raw.replace("\\n", "\n");
        state.composer_edit = rune::TextEdit::new(&text);
        state.composer_drafts.entry(key.clone()).or_default().text = text;
    }
    if std::env::var("COWORK_SCENE_COMPOSER_ATTACHMENT").is_ok() {
        state
            .composer_drafts
            .entry(key)
            .or_default()
            .attachments
            .push(cowork_protocol::TurnAttachmentInputPart::UploadedFile {
                filename: "release-notes.md".to_string(),
                path: "/tmp/cowork-demo/release-notes.md".to_string(),
                mime_type: "text/markdown".to_string(),
            });
    }
}

/// A small teal PNG the trace fixture uses as a read image and a tool image.
const DEMO_TEAL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAUAAAADICAIAAAAWZq/8AAABvUlEQVR42u3TQQkAAAgEwYtgXj9WN4QvYWASLGyqB3gqEoCBAQMDBgYDAwYGDAwYGAwMGBgwMBgYMDBgYMDAYGDAwICBAQODgQEDAwYGAwMGBgwMGBgMDBgYMDBgYDAwYGDAwGBgwMCAgQEDg4EBAwMGBgOrAAYGDAwYGAwMGBgwMGBgMDBgYMDAYGDAwICBAQODgQEDAwYGDAwGBgwMGBgMDBgYMDBgYDAwYGDAwICBwcCAgQEDg4EBAwMGBgwMBgYMDBgYDAwYGDAwYGAwMGBgwMCAgcHAgIEBA4OBAQMDBgYMDAYGDAwYGDAwGBgwMGBgMDBgYMDAgIHBwICBAQMDBgYDAwYGDAwGBgwMGBgwMBgYMDBgYDAwYGDAwICBwcCAgQEDAwYGAwMGBgwMBgYMDBgYMDAYGDAwYGDAwGBgwMCAgcHAgIEBAwMGBgMDBgYMDAZWAQwMGBgwMBgYMDBgYMDAYGDAwICBwcCAgQEDAwYGAwMGBgwMGBgMDBgYMDAYGDAwYGDAwGBgwMCAgQEDg4EBAwMGBgMDBgYMDBgYDAwYGDAwGBgwMGBgwMBgYMDAgIEBA4OBAQMDFwvs+NkfgrJRWAAAAABJRU5ErkJggg==";

#[doc(hidden)]
pub fn demo_tool(
    id: &str,
    tool_name: &str,
    status: state::ToolRunStatus,
    input: serde_json::Value,
    output: Option<serde_json::Value>,
    timestamp_ms: i64,
) -> state::FeedItem {
    state::FeedItem::Tool {
        id: id.to_string(),
        tool_name: tool_name.to_string(),
        title: None,
        call_id: Some(format!("call-{id}")),
        status,
        input,
        output,
        error: None,
        diff: None,
        streaming: false,
        timestamp_ms,
        completed_at_ms: Some(timestamp_ms + 900),
        output_truncated: false,
    }
}

#[doc(hidden)]
pub fn demo_text(
    id: &str,
    role: state::FeedMessageRole,
    content: &str,
    ts: i64,
) -> state::FeedItem {
    state::FeedItem::Message {
        id: id.to_string(),
        role,
        content: content.to_string(),
        client_message_id: None,
        attachments: Vec::new(),
        references: Vec::new(),
        citations: Vec::new(),
        streaming: false,
        timestamp_ms: ts,
    }
}

#[doc(hidden)]
pub fn demo_reasoning(id: &str, content: &str, ts: i64) -> state::FeedItem {
    state::FeedItem::Reasoning {
        id: id.to_string(),
        content: content.to_string(),
        mode: "summary".to_string(),
        streaming: false,
        timestamp_ms: ts,
    }
}

/// The `chat-demo` turn's activity: reasoning, reads (one of an image), a command with output,
/// a failed plan update, edits and new files with diffs, and a subagent, split into trace groups
/// by short interim assistant notes. Inserted between the user prompt and the final reply.
fn trace_demo_steps() -> Vec<state::FeedItem> {
    use serde_json::json;
    use state::FeedMessageRole::Assistant;
    use state::ToolRunStatus::{Completed, Failed};
    const T: i64 = 1_700_000_005_000;
    let scratch = "/tmp/cowork-demo/scratchpad";
    let read = |id: &str, file: &str, ts: i64| {
        demo_tool(
            id,
            "read_file",
            Completed,
            json!({ "path": format!("{scratch}/{file}") }),
            Some(json!({ "lines": 120 })),
            ts,
        )
    };
    let run = |id: &str, cmd: &str, stdout: &str, ts: i64| {
        demo_tool(
            id,
            "bash",
            Completed,
            json!({ "command": cmd }),
            Some(json!({ "stdout": stdout, "exitCode": 0 })),
            ts,
        )
    };
    let mut plan = demo_tool(
        "tool-plan",
        "todo_write",
        Failed,
        json!({ "todos": [
            { "content": "Read the reference images", "status": "in_progress" },
            { "content": "Write views/base/trace.rs", "status": "pending" },
            { "content": "Snapshot light and dark", "status": "pending" }
        ] }),
        None,
        T + 4_000,
    );
    if let state::FeedItem::Tool { error, .. } = &mut plan {
        *error = Some("The plan checklist is not available in this session.".to_string());
    }
    let mut patch = demo_tool(
        "tool-diff-1",
        "apply_patch",
        Completed,
        json!({ "path": "crates/cowork-desktop/src/theme.rs" }),
        None,
        T + 30_000,
    );
    if let state::FeedItem::Tool { diff, title, .. } = &mut patch {
        *title = Some("Update primary CTA color".to_string());
        *diff = Some(
            concat!(
                "--- a/crates/cowork-desktop/src/theme.rs\n",
                "+++ b/crates/cowork-desktop/src/theme.rs\n",
                "@@ -282,3 +282,4 @@\n",
                "     kit.c.bg_accent = tok.accent;\n",
                "-    kit.c.bg_contrast = tok.accent;\n",
                "+    kit.c.bg_contrast = tok.cta_bg;\n",
                "+    kit.c.bg_icon_button_contrast = tok.send_bg;\n",
                "     kit.c.submit_fg = tok.send_on;\n",
            )
            .to_string(),
        );
    }
    let surfaces: String = (1..=24)
        .map(|n| format!("pub fn surface_{n}() {{}}\n"))
        .collect();
    vec![
        demo_reasoning(
            "reason-spec",
            "I'm going to read the spec first.",
            T + 1_000,
        ),
        read("tool-read-spec", "spec.md", T + 1_500),
        run(
            "tool-ls",
            &format!(
                "ls -R {scratch} | head -50; wc -l crates/cowork-desktop/src/theme.rs crates/cowork-desktop/src/lib.rs"
            ),
            &format!(
                "before\nref\nspec.md\n\n{scratch}/before:\nchat-demo.png\ndefault.png\nsettings.png\n\n{scratch}/ref:\n1-landing-sidebar.webp\n2-environment-popover.png\n3-account-menu.png\n  1342 crates/cowork-desktop/src/theme.rs\n  2243 crates/cowork-desktop/src/lib.rs"
            ),
            T + 2_000,
        ),
        demo_reasoning(
            "reason-plan",
            "This is a large task, so I want a plan first. I need to read the reference images, the docs, `base.rs`, `theme.rs`, the settings primitives, the sidebar, the kit shell module, and the kit button components. I'll start with the reference images.",
            T + 3_000,
        ),
        plan,
        read("tool-read-ref-1", "ref/1-landing-sidebar.webp", T + 5_000),
        read(
            "tool-read-ref-2",
            "ref/2-environment-popover.png",
            T + 5_500,
        ),
        read("tool-read-ref-3", "ref/3-account-menu.png", T + 6_000),
        read("tool-read-ref-4", "ref/4-settings-dialog.webp", T + 6_500),
        demo_text(
            "msg-interim-1",
            Assistant,
            "Now the before snapshots.",
            T + 8_000,
        ),
        demo_tool(
            "tool-read-1",
            "read_file",
            Completed,
            json!({ "path": "crates/cowork-desktop/src/theme.rs" }),
            Some(json!({ "lines": 341 })),
            T + 9_000,
        ),
        run(
            "tool-build",
            "cargo build -p cowork-desktop --bin cowork-desktop",
            "Finished `dev` profile in 41.2s",
            T + 10_000,
        ),
        run(
            "tool-snap-1",
            "./target/debug/cowork-desktop --scene chat-demo --snap before/chat-demo.png",
            "",
            T + 12_000,
        ),
        run(
            "tool-snap-2",
            "./target/debug/cowork-desktop --scene settings --snap before/settings.png",
            "",
            T + 13_000,
        ),
        read("tool-read-doc", "../agent_docs/desktop-ui.md", T + 14_000),
        demo_text(
            "msg-interim-img",
            Assistant,
            "And the default window.",
            T + 15_000,
        ),
        demo_tool(
            "tool-read-img",
            "read_file",
            Completed,
            json!({ "path": format!("{scratch}/before/default.png") }),
            Some(json!({ "images": [{ "data": DEMO_TEAL_PNG, "mimeType": "image/png" }] })),
            T + 16_000,
        ),
        demo_text(
            "msg-interim-2",
            Assistant,
            "Now the token literals.",
            T + 20_000,
        ),
        demo_reasoning(
            "reason-1",
            "**Evaluating the patch** The submit button still uses the older cool accent, while the surrounding composer tokens are warm.\n\n**Inspecting contrast** I'm checking the light and dark token pairs before deciding whether the CTA change is purely semantic, and whether the high-contrast palette needs its own pair or can reuse the dark one. The send button and the CTA share the same ink, so one token pair covers both.",
            T + 25_000,
        ),
        patch,
        run(
            "tool-test-theme",
            "cargo test -p cowork-desktop theme::",
            "test result: ok. 14 passed; 0 failed",
            T + 32_000,
        ),
        demo_text(
            "msg-interim-3",
            Assistant,
            "Now writing the base module. First `mod.rs`.",
            T + 40_000,
        ),
        demo_tool(
            "tool-write-mod",
            "write_file",
            Completed,
            json!({ "path": "crates/cowork-desktop/src/views/base/mod.rs", "content": "//! Base primitives.\n\npub mod surfaces;\npub mod trace;\n" }),
            None,
            T + 41_000,
        ),
        demo_tool(
            "tool-write-surfaces",
            "write_file",
            Completed,
            json!({ "path": "crates/cowork-desktop/src/views/base/surfaces.rs", "content": surfaces }),
            None,
            T + 42_000,
        ),
        run(
            "tool-check",
            "cargo check -p cowork-desktop --all-targets",
            "Finished `dev` profile in 9.8s",
            T + 43_000,
        ),
        demo_tool(
            "tool-edit-lib",
            "edit_file",
            Completed,
            json!({ "path": "crates/cowork-desktop/src/lib.rs", "old_string": "pub mod views;\n", "new_string": "pub mod views;\npub use views::base;\n" }),
            None,
            T + 44_000,
        ),
        demo_tool(
            "tool-agent-1",
            "spawn_agent",
            Completed,
            json!({ "agentId": "sub-rev-1", "name": "reviewer", "prompt": "Verify WCAG AA contrast for the CTA and send tokens in light, dark and high-contrast." }),
            Some(json!({ "agentId": "sub-rev-1", "summary": "Tokens look consistent." })),
            T + 45_000,
        ),
    ]
}

/// Puts the `chat-demo` trace in the state `COWORK_SCENE_TRACE` names, for headless snapshots:
/// `collapsed` (every group shut), `expanded` (the first group open), `step` (its command
/// open), `image` (the image read open), `edit` (the edit group and its diff open), `live`
/// (a running group with subagents) or `agent` (`live` plus the subagent detail view).
fn apply_scene_trace(state: &mut AppState) {
    let Ok(raw) = std::env::var("COWORK_SCENE_TRACE") else {
        return;
    };
    let mode = raw.trim().to_ascii_lowercase();
    // The generative-UI reply is tall; drop it so the whole trace fits one snapshot.
    if let Some(rt) = state.thread_runtime_by_id.get_mut("th-demo") {
        rt.feed.retain(
            |item| !matches!(item, state::FeedItem::Message { id, .. } if id == "msg-asst-genui"),
        );
        rt.sync_item_revs();
    }
    let groups = [
        "activity-reason-spec",
        "activity-tool-read-1",
        "activity-tool-read-img",
        "activity-reason-1",
        "activity-tool-write-mod",
    ];
    let ui = &mut state.chat_ui;
    for group in groups {
        ui.expanded_activity_groups.insert(group.to_string(), false);
    }
    match mode.as_str() {
        "expanded" => {
            ui.expanded_activity_groups
                .insert("activity-reason-spec".into(), true);
            ui.expanded_tool_details.insert("tool-plan".into(), false);
        }
        "step" => {
            ui.expanded_activity_groups
                .insert("activity-reason-spec".into(), true);
            ui.expanded_tool_details.insert("tool-ls".into(), true);
            ui.expanded_tool_details.insert("tool-plan".into(), false);
        }
        "image" => {
            ui.expanded_activity_groups
                .insert("activity-tool-read-img".into(), true);
            ui.expanded_tool_details
                .insert("tool-read-img".into(), true);
        }
        "edit" => {
            ui.expanded_activity_groups
                .insert("activity-reason-1".into(), true);
            ui.expanded_activity_groups
                .insert("activity-tool-write-mod".into(), true);
            ui.expanded_tool_details.insert("tool-diff-1".into(), true);
        }
        "live" | "agent" => start_demo_live_turn(state, mode == "agent"),
        _ => {}
    }
}

/// Ends the `chat-demo` transcript in a running group: two subagents started 33 s ago.
fn start_demo_live_turn(state: &mut AppState, open_agent: bool) {
    use serde_json::json;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    state.now_secs = now_ms as f64 / 1000.0;
    let started = now_ms - 33_000;
    let Some(rt) = state.thread_runtime_by_id.get_mut("th-demo") else {
        return;
    };
    rt.feed
        .retain(|item| !matches!(item, state::FeedItem::Message { id, .. } if id == "msg-asst-1" || id == "msg-asst-genui"));
    rt.feed.push(demo_text(
        "msg-interim-live",
        state::FeedMessageRole::Assistant,
        "Handing the shell and settings views to subagents.",
        started - 1_000,
    ));
    let prompt = "You are migrating one area of a Rust desktop app (Rune + rune_kit) onto a new base primitive library so the UI reads like the Claude desktop app. Repo: `/Users/me/Projects/agent-coworker`, crate `crates/cowork-desktop`.\n\n**Read first, in full:**\n\n1. `scratchpad/spec.md` — goal, reference screenshots of the Claude app (read the images in `ref/`; they are the source of truth), visual language, hard constraints, how to render headless snapshots, and the final-report format.\n2. `scratchpad/base-api.md` — cheat-sheet for `crate::views::base`. Then skim `crates/cowork-desktop/src/views/base/*.rs`.";
    for (idx, (agent_id, title)) in [
        ("sub-shell-1", Some("Migrate shell views to primitives")),
        ("sub-settings-1", None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut tool = demo_tool(
            &format!("tool-agent-live-{idx}"),
            "spawn_agent",
            state::ToolRunStatus::Running,
            json!({ "agentId": agent_id, "prompt": prompt }),
            Some(json!({ "agentId": agent_id })),
            started + idx as i64 * 500,
        );
        if let state::FeedItem::Tool {
            completed_at_ms, ..
        } = &mut tool
        {
            *completed_at_ms = None;
        }
        rt.feed.push(tool);
        rt.agents.push(state::ThreadAgentSummary {
            agent_id: agent_id.to_string(),
            name: "migrator".to_string(),
            title: title.map(str::to_string),
            role: Some("worker".to_string()),
            depth: 1,
            status: "running".to_string(),
            model: Some("claude-sonnet-4-5".to_string()),
            started_at: Some(started),
            ..Default::default()
        });
    }
    rt.streaming = true;
    rt.sync_item_revs();
    // A live group starts shut, so open this one by hand to keep the snapshot showing the
    // running card rather than its summary line.
    state
        .chat_ui
        .expanded_activity_groups
        .insert("activity-tool-agent-live-0".to_string(), true);
    if open_agent {
        state.dispatch(Action::Chat(actions::ChatAction::OpenAgentViewer {
            agent_id: "sub-shell-1".to_string(),
            title: Some("Migrate shell views to primitives".to_string()),
        }));
    }
}

fn scene_quick_chat(state: &mut AppState) {
    apply_scene_env_overrides(state);
    state.dispatch(Action::Shell(ShellAction::SetWindowMode(
        state::WindowMode::QuickChat,
    )));
    apply_scene_composer(state);
}

fn scene_thread_window(state: &mut AppState) {
    scene_chat_demo(state);
    state.window_mode = state::WindowMode::Thread;
    state.thread_window_target = Some("th-demo".to_string());
    state.thread_window_bind_pending = true;
    state.bind_thread_window_if_needed();
}

fn scene_utility(state: &mut AppState) {
    apply_scene_env_overrides(state);
    state.dispatch(Action::Shell(ShellAction::SetWindowMode(
        state::WindowMode::Utility,
    )));
}

fn init_state() -> AppState {
    AppState::default()
}

fn init_quick_chat_state() -> AppState {
    AppState {
        window_mode: state::WindowMode::QuickChat,
        ..AppState::default()
    }
}

fn init_utility_state() -> AppState {
    AppState {
        window_mode: state::WindowMode::Utility,
        ..AppState::default()
    }
}

fn init_thread_state() -> AppState {
    AppState {
        window_mode: state::WindowMode::Thread,
        thread_window_bind_pending: true,
        ..AppState::default()
    }
}

fn setup_app(state: &mut AppState, waker: Waker) {
    if state.scene_mode {
        return;
    }
    state.now_secs = state::wall_clock_epoch_secs();
    let mode = state.window_mode;
    WINDOW_HUB.with(|cell| {
        let mut hub = cell.borrow_mut();
        hub.wakers.retain(|(existing, _)| *existing != mode);
        hub.wakers.push((mode, waker.clone()));
    });
    if mode != WindowMode::Main || state.services.ws_tx.is_some() {
        return;
    }
    let async_render_dirty = Arc::new(AtomicBool::new(false));
    let dirty_for_waker = Arc::clone(&async_render_dirty);
    let raw_for_waker = waker.clone();
    let render_waker: Waker = Arc::new(move || {
        if !dirty_for_waker.swap(true, Ordering::AcqRel) {
            raw_for_waker();
        }
    });
    state.services.waker = Some(render_waker);
    state.services.poll_waker = Some(waker.clone());
    state.services.async_render_dirty = Some(async_render_dirty);
    let wake_pending = Arc::new(AtomicBool::new(false));
    state.services.wake_pending = Some(Arc::clone(&wake_pending));
    let ws_tx = ws::spawn_ws_manager_with_wake_gate(
        state.services.event_tx.clone(),
        Some(waker.clone()),
        Some(Arc::clone(&wake_pending)),
    );
    let thread_waker = waker.clone();
    let native_tx = native::spawn_native_worker_with_wake_gate(
        state.services.event_tx.clone(),
        Some(waker),
        Some(wake_pending),
    );
    let (window_tx, window_rx) = mpsc::unbounded_channel();
    state.services.ws_tx = Some(ws_tx);
    state.services.native_tx = Some(native_tx);
    state.services.window_tx = Some(window_tx);
    if let Some(path) = native::genui_state_path() {
        state.chat_ui.genui.attach_store(path);
    }
    state.shared_dirty = true;
    WINDOW_HUB.with(|cell| {
        let mut hub = cell.borrow_mut();
        hub.window_rx = Some(window_rx);
        hub.thread_services = Some((
            state.services.ws_tx.clone().expect("main ws sender"),
            state
                .services
                .native_tx
                .clone()
                .expect("main native sender"),
            state
                .services
                .window_tx
                .clone()
                .expect("main window sender"),
            thread_waker,
        ));
    });
}

fn apply_popup_window_command(
    target_mode: WindowMode,
    target: Option<&rune::AppHandle<AppState>>,
    sibling_mode: WindowMode,
    sibling: Option<&rune::AppHandle<AppState>>,
    toggle: bool,
) {
    let Some(target) = target else {
        return;
    };
    let already_queued = WINDOW_HUB.with(|cell| {
        cell.borrow()
            .pending_popup_opens
            .iter()
            .any(|(mode, _)| *mode == target_mode)
    });
    if toggle && (target.is_visible() || already_queued) {
        if target.is_visible() {
            target.hide();
        }
        WINDOW_HUB.with(|cell| {
            let mut hub = cell.borrow_mut();
            hub.pending_popup_opens
                .retain(|(mode, _)| *mode != target_mode);
            hub.pending_sync_repaint[mode_index(target_mode)] = false;
            hub.secondary_active =
                any_secondary_visible(&hub) || !hub.pending_popup_opens.is_empty();
        });
        return;
    }
    if let Some(other) = sibling
        && other.is_visible()
    {
        other.hide();
    }
    WINDOW_HUB.with(|cell| {
        let mut hub = cell.borrow_mut();
        hub.pending_sync_repaint[mode_index(sibling_mode)] = false;
        hub.pending_popup_opens
            .retain(|(mode, _)| *mode != sibling_mode && *mode != target_mode);
        hub.secondary_active = true;
        hub.pending_sync_repaint[mode_index(target_mode)] = true;
        hub.pending_popup_opens.push((target_mode, target.clone()));
    });
}

fn poll_app(state: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    state.app_elapsed_secs = now;
    if state.activity_preview {
        if state.effective_reduce_motion() {
            return false;
        }
        tx.wake_at(now + 1.0 / 60.0);
        return true;
    }
    if !state.scene_mode {
        state.now_secs = state::wall_clock_epoch_secs();
    }
    let mut changed =
        state
            .chat_ui
            .image_viewer
            .poll(state.nav.current().active_thread_id.as_deref(), now, tx);
    let genui_waker = state
        .services
        .poll_waker
        .as_ref()
        .or(state.services.waker.as_ref());
    let genui_inputs_changed = state.chat_ui.sync_genui_inputs_snapshot();
    let genui_changed = state.chat_ui.genui.poll(genui_waker, tx);
    if genui_inputs_changed || genui_changed {
        changed = true;
        state.shared_dirty = true;
    }
    changed |= views::preview::pdf::poll(state, tx);
    changed |= views::preview::opening::poll(state, tx);
    changed |= views::preview::sheet::poll(state, tx);
    changed |= views::preview::office::poll(state, tx);
    let (html_changed, html_actions) = state.chat_ui.html_renders.poll(
        state
            .services
            .poll_waker
            .as_ref()
            .or(state.services.waker.as_ref()),
        now,
        tx,
    );
    if html_changed {
        changed = true;
        state.shared_dirty = true;
    }
    for action in html_actions {
        match action {
            crate::views::chat::html_render::HtmlRenderAction::OpenLink(url) => {
                state.send_native(crate::actions::NativeCommand::OpenExternalUrl(url));
            }
            crate::views::chat::html_render::HtmlRenderAction::OpenImage { src, alt } => {
                if let Some(bytes) = crate::views::chat::html_render::decode_data_image_uri(&src)
                    && let Some(thread) = state.route().active_thread_id.clone()
                {
                    let cache = crate::views::chat::attachments::shared_waker_image_cache(
                        state.services.waker.as_ref(),
                    );
                    let cache_ref: &rune::ImageCache = match cache.as_deref() {
                        Some(c) => c,
                        None => crate::views::chat::attachments::shared_image_cache(),
                    };
                    let image = cache_ref.load_scaled_with_limits(
                        bytes,
                        1600.0,
                        2.0,
                        rune::ImageLimits::new(),
                    );
                    let label = if alt.trim().is_empty() {
                        "Rendered image".to_owned()
                    } else {
                        alt
                    };
                    state.chat_ui.image_viewer.open_image(thread, image, label);
                    changed = true;
                } else if src.starts_with("http://") || src.starts_with("https://") {
                    state.send_native(crate::actions::NativeCommand::OpenExternalUrl(src));
                }
            }
            crate::views::chat::html_render::HtmlRenderAction::Expand {
                key,
                attachment_id,
                title,
                workspace_id,
            } => {
                if let Some(thread) = state.route().active_thread_id.clone() {
                    state
                        .chat_ui
                        .html_renders
                        .seed_fullscreen_height(&key, &attachment_id);
                    state.chat_ui.image_viewer.open_html(
                        thread,
                        key,
                        attachment_id,
                        title,
                        workspace_id,
                    );
                    state.chat_ui.html_renders.revision =
                        state.chat_ui.html_renders.revision.wrapping_add(1);
                    changed = true;
                }
            }
            crate::views::chat::html_render::HtmlRenderAction::Zoom(delta) => {
                crate::views::chat::html_render::adjust_zoom(state, delta);
                state.chat_ui.html_renders.revision =
                    state.chat_ui.html_renders.revision.wrapping_add(1);
                changed = true;
            }
            crate::views::chat::html_render::HtmlRenderAction::CloseFullscreen => {
                if state.chat_ui.image_viewer.is_open() {
                    state.chat_ui.image_viewer.close();
                    state.chat_ui.html_renders.revision =
                        state.chat_ui.html_renders.revision.wrapping_add(1);
                    changed = true;
                }
            }
        }
    }
    state.chat_ui.working_orbs.poll(now, tx);
    if state.window_mode == WindowMode::Thread && state.bind_thread_window_if_needed() {
        changed = true;
    }
    // Only the primary Main window owns background ws/native event draining in live multi-window mode
    // so secondary windows never steal WS responses or persist stale Main nav state.
    if state.scene_mode || state.window_mode == WindowMode::Main {
        changed |= state.drain_events();
        changed |= state.reconcile_rekeyed_thread_ids();
        if state
            .services
            .async_render_dirty
            .as_ref()
            .is_some_and(|flag| flag.swap(false, Ordering::AcqRel))
        {
            changed = true;
            state.shared_dirty = true;
        }
    }
    if let Some(cmd_id) = state.pending_menu_command.take() {
        changed |= native::menu::dispatch_menu_command_with_tx(state, tx, &cmd_id);
    }
    if !state.scene_mode {
        let mode = state.window_mode;
        let sync_repaint = WINDOW_HUB.with(|cell| {
            let idx = mode_index(mode);
            let mut hub = cell.borrow_mut();
            std::mem::take(&mut hub.pending_sync_repaint[idx])
        });
        if sync_repaint {
            changed = true;
        }
        if state.sync_pending_confirm_dialog_for_window() {
            changed = true;
        }
        if mode == WindowMode::Main {
            let (commands, main_handle, quick_chat_handle, utility_handle, thread_handle) =
                WINDOW_HUB.with(|cell| {
                    let mut hub = cell.borrow_mut();
                    let mut commands = Vec::new();
                    if let Some(ref mut rx) = hub.window_rx {
                        while let Ok(cmd) = rx.try_recv() {
                            commands.push(cmd);
                        }
                    }
                    (
                        commands,
                        hub.main_handle.clone(),
                        hub.quick_chat_handle.clone(),
                        hub.utility_handle.clone(),
                        hub.thread_handle.clone(),
                    )
                });
            for cmd in commands {
                match cmd {
                    WindowCommand::OpenQuickChat => {
                        apply_popup_window_command(
                            WindowMode::QuickChat,
                            quick_chat_handle.as_ref(),
                            WindowMode::Utility,
                            utility_handle.as_ref(),
                            false,
                        );
                    }
                    WindowCommand::ToggleQuickChat => {
                        apply_popup_window_command(
                            WindowMode::QuickChat,
                            quick_chat_handle.as_ref(),
                            WindowMode::Utility,
                            utility_handle.as_ref(),
                            true,
                        );
                    }
                    WindowCommand::OpenUtility => {
                        apply_popup_window_command(
                            WindowMode::Utility,
                            utility_handle.as_ref(),
                            WindowMode::QuickChat,
                            quick_chat_handle.as_ref(),
                            false,
                        );
                    }
                    WindowCommand::ToggleUtility => {
                        apply_popup_window_command(
                            WindowMode::Utility,
                            utility_handle.as_ref(),
                            WindowMode::QuickChat,
                            quick_chat_handle.as_ref(),
                            true,
                        );
                    }
                    WindowCommand::MinimizeMain => {
                        tx.minimize();
                    }
                    WindowCommand::ToggleMaximizeMain => {
                        tx.toggle_maximized();
                    }
                    WindowCommand::ToggleFullScreenMain => {
                        tx.toggle_full_screen();
                    }
                    WindowCommand::CloseMain => {
                        tx.close_window();
                    }
                    WindowCommand::QuitApp => {
                        native::request_app_quit(state, tx);
                    }
                    WindowCommand::OpenThreadWindow { thread_id } => {
                        state.dispatch(Action::Chat(ChatAction::HydrateThread(thread_id.clone())));
                        state.dispatch(Action::Chat(ChatAction::SetThreadUnread {
                            thread_id: thread_id.clone(),
                            unread: false,
                        }));
                        state.thread_window_target = Some(thread_id);
                        state.shared_dirty = true;
                        WINDOW_HUB.with(|cell| {
                            let mut hub = cell.borrow_mut();
                            hub.pending_sync_repaint[mode_index(WindowMode::Thread)] = true;
                            hub.secondary_active = true;
                        });
                        apply_popup_window_command(
                            WindowMode::Thread,
                            thread_handle.as_ref(),
                            WindowMode::QuickChat,
                            quick_chat_handle.as_ref(),
                            false,
                        );
                        if let Some(handle) = thread_handle.as_ref() {
                            handle.focus();
                        }
                    }
                    WindowCommand::OpenMainSettings(page) => {
                        state
                            .dispatch_tx(Action::Navigate(NavAction::OpenSettings(Some(page))), tx);
                        changed = true;
                        if let Some(ref handle) = main_handle {
                            native::window_lifecycle::reveal_and_activate_main_window(handle);
                            handle.wake();
                        }
                    }
                    WindowCommand::FocusMain {
                        open_new_chat_workspace,
                        open_thread_id,
                    } => {
                        if open_new_chat_workspace.is_some() || open_thread_id.is_some() {
                            state.apply_main_focus_nav(open_new_chat_workspace, open_thread_id);
                            changed = true;
                        }
                        if let Some(ref handle) = main_handle {
                            native::window_lifecycle::reveal_and_activate_main_window(handle);
                            handle.wake();
                        }
                    }
                }
            }
            native::menu::sync_application_menu(state);
            if let Some(delay) = state.next_canvas_wake_delay_secs() {
                tx.wake_at(state.app_elapsed_secs + delay);
            }
            if let Some(delay) = state.next_persist_wake_delay_secs() {
                tx.wake_at(state.app_elapsed_secs + delay);
            }
        }
    }
    // Live elapsed labels read the committed `live_clock_second`, not `now_secs`: commit when the
    // second rolls over and wake at the next boundary so they tick between stream events.
    // Scenes pin `now_secs`, so they keep the `now_secs` fallback and never schedule clock wakes.
    if !state.scene_mode {
        let (clock_changed, clock_wake) = state.tick_live_clock();
        changed |= clock_changed;
        if let Some(delay) = clock_wake {
            tx.wake_at(state.app_elapsed_secs + delay);
        }
        let (toast_expired, toast_wake) = state.tick_toasts();
        changed |= toast_expired;
        if let Some(delay) = toast_wake {
            tx.wake_at(state.app_elapsed_secs + delay);
        }
    }
    if state.shell_ui.os_accessibility.take_system_dark_changed()
        && state.desktop_settings.theme == theme::ThemePreference::System
    {
        state.arm_theme_color_motion();
    }
    // Schedule/consume post-close unmount wakes for docked split panes so hidden sidebars
    // unmount right after their collapse spring settles (0 commits once settled).
    if state.scene_mode || state.window_mode == WindowMode::Main {
        let mirror = &state.shell_ui.render_mirror;
        if let Some(deadline) = mirror.sidebar_anim_until.get() {
            let closed = !state.sidebar.is_open();
            if !deadline.is_active(now) {
                mirror.sidebar_anim_until.set(None);
                if closed {
                    changed = true;
                }
            } else if closed
                && let views::shell::state::PaneAnimDeadline::ElapsedSecs(until) = deadline
            {
                tx.wake_at(until);
            }
        }
        if let Some(deadline) = mirror.inspector_anim_until.get() {
            let canvas_active = views::shell::state::has_active_canvas_target(state);
            let closed = if canvas_active {
                !state.shell_ui.canvas_pane.is_open()
            } else {
                !state.context_sidebar.is_open()
            };
            if !deadline.is_active(now) {
                mirror.inspector_anim_until.set(None);
                if closed {
                    changed = true;
                }
            } else if closed
                && let views::shell::state::PaneAnimDeadline::ElapsedSecs(until) = deadline
            {
                tx.wake_at(until);
            }
        }
    }
    // Fallback for navigations and theme blends triggered inside `poll_app` (menu commands,
    // OS dark-mode flips, deep links) or handlers without `Tx`. Input handlers apply these on
    // their own frame via `AppState::dispatch_tx` / `take_navigation_settle`.
    if state.take_navigation_settle(tx) {
        changed = true;
    }
    state.visual_bootstrapped = true;
    changed
}

fn handle_key(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if state.window_mode == WindowMode::Main && rune_kit::shell::is_sidebar_toggle(ev) {
        state.dispatch(Action::Shell(ShellAction::ToggleSidebar));
        return true;
    }
    let handled =
        views::shell::handle_key(state, ev, tx) || handle_global_menu_shortcut(state, ev, tx);
    state.take_navigation_settle(tx);
    handled
}

/// Handles global menu bar accelerators that sit outside view-local handlers
/// (Skills `Cmd/Ctrl+Shift+K`, fullscreen `F11` / macOS `Ctrl+Cmd+F`, and non-macOS close/quit).
pub fn handle_global_menu_shortcut(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let platform = state.effective_desktop_platform();
    let overlay_open = state.command_palette_open
        || state.chat_ui.image_viewer.is_open()
        || state.shell_ui.search_overlay_open
        || state.pending_confirm_dialog.is_some()
        || state.pending_external_url.is_some()
        || state.lmstudio_start_modal.is_some()
        || state.agent_viewer.is_some();

    if state.window_mode == WindowMode::Main
        && !overlay_open
        && ev.is_command('k')
        && ev.mods.shift
        && !ev.mods.alt
    {
        return native::menu::dispatch_menu_command_with_tx(state, tx, "file.open_skills");
    }

    let is_fullscreen = if platform.is_macos() {
        ev.is_command('f') && ev.mods.ctrl && ev.mods.cmd && !ev.mods.alt && !ev.mods.shift
    } else {
        matches!(ev.key, rune::Key::Function(11))
            && !ev.mods.cmd
            && !ev.mods.ctrl
            && !ev.mods.alt
            && !ev.mods.shift
    };
    if is_fullscreen {
        return native::menu::dispatch_menu_command_with_tx(state, tx, "view.toggle_fullscreen");
    }

    if !platform.is_macos() && !overlay_open && !ev.mods.shift && !ev.mods.alt {
        if ev.is_command('w') {
            return native::menu::dispatch_menu_command_with_tx(state, tx, "file.close_window");
        }
        if platform.is_linux() && ev.is_command('q') {
            return native::menu::dispatch_menu_command_with_tx(state, tx, "app.quit");
        }
    }

    false
}

fn root_view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    cx.zoom(state.ui_scale);
    let os_dark = cx.system_dark();
    state.shell_ui.os_accessibility.sync(
        cx.system_reduced_motion(),
        cx.system_reduced_transparency(),
        cx.system_increased_contrast(),
        os_dark,
    );
    let effective_rm = state.effective_reduce_motion();
    let effective_rt = state.effective_reduced_transparency();
    let effective_hc = state.effective_high_contrast();
    cx.reduced_motion(effective_rm);
    let dark = state.effective_dark(os_dark);
    theme::with_cached_kit_with_options(
        dark,
        effective_rt,
        effective_hc,
        state.desktop_settings.accent_palette,
        state.desktop_settings.motion_style,
        effective_rm,
        |kit, tokens| {
            cx.foreground(tokens.text_base);
            cx.focus_ring(2.0, 2.5, tokens.focus_ring);
            cx.web_focus();
            if state.activity_preview {
                return views::base::activity::gallery(state, tokens);
            }
            views::shell::view(state, cx, kit, tokens)
        },
    )
}

/// Entry points for the headless UI perf harness (`benches/ui_perf.rs`). Not a stable API.
#[doc(hidden)]
pub mod perf_hooks {
    use rune::{Cx, El, Tx};

    use crate::state::AppState;

    /// The Main window's real `view`, as the native loop runs it.
    pub fn root_view(state: &AppState, cx: &mut Cx<AppState>) -> El {
        super::root_view(state, cx)
    }

    /// The Main window's real `poll`, as the native loop runs it before each frame.
    pub fn poll(state: &mut AppState, now: f64, tx: &mut Tx) -> bool {
        super::poll_app(state, now, tx)
    }
}

/// Builds the Rune `AppSpec<AppState>` (also reusable for headless tests).
pub fn app_spec() -> AppSpec<AppState> {
    app_spec_for_mode(state::WindowMode::Main)
}

/// Builds an `AppSpec` tailored to a primary or secondary desktop window mode.
pub fn app_spec_for_mode(mode: state::WindowMode) -> AppSpec<AppState> {
    let (base, min_size) = match mode {
        state::WindowMode::Main => (
            AppSpec::new("Cowork", (1280.0, 820.0), init_state, root_view),
            Some((840.0, 560.0)),
        ),
        state::WindowMode::QuickChat => (
            AppSpec::new(
                "Cowork Quick Chat",
                (440.0, 560.0),
                init_quick_chat_state,
                root_view,
            ),
            Some((360.0, 420.0)),
        ),
        state::WindowMode::Utility => (
            AppSpec::new(
                "Cowork Utility",
                (360.0, 480.0),
                init_utility_state,
                root_view,
            ),
            Some((320.0, 380.0)),
        ),
        state::WindowMode::Thread => (
            AppSpec::new("Cowork Chat", (860.0, 720.0), init_thread_state, root_view),
            Some((640.0, 480.0)),
        ),
    };
    AppSpec {
        scenes: SCENES,
        setup: Some(setup_app),
        poll: Some(poll_app),
        on_key: Some(handle_key),
        min_size,
        ..base
    }
}

/// Builds a Rune `WindowSpec` keyed for main, quick-chat, or utility windows.
pub fn window_spec_for_mode(mode: state::WindowMode) -> rune::WindowSpec<AppState> {
    let key = match mode {
        state::WindowMode::Main => "main",
        state::WindowMode::QuickChat => "quick-chat",
        state::WindowMode::Utility => "utility",
        state::WindowMode::Thread => "thread-window",
    };
    rune::WindowSpec::new(key, app_spec_for_mode(mode))
}

/// Handles the updater's process modes before any app setup: runs the `--apply-update`
/// supervisor (which exits the process) and prints the `--version` banner. Returns `true` when
/// the caller should exit without launching the app.
pub fn handle_update_entrypoints() -> bool {
    native::updater::handle_process_entrypoints()
}

#[cfg(debug_assertions)]
fn save_dev_state(state: &AppState) -> Vec<u8> {
    if state.scene_mode {
        return Vec::new();
    }
    native::flush_window_bounds_for("main");
    // `TypedWindowApp::save_dev_state` reads `Main` outside `turn_scope`, so shared fields live
    // in `WINDOW_HUB` whenever a secondary window is open; per-window fields stay on `state`.
    let (active_workspace_id, composer_key) = WINDOW_HUB.with(|cell| {
        let hub = cell.borrow();
        let ws = hub
            .shared
            .as_ref()
            .and_then(|shared| shared.active_workspace_id.clone())
            .or_else(|| state.active_workspace_id.clone());
        let key = if let Some(tid) = state.nav.current().active_thread_id.as_deref() {
            tid.to_owned()
        } else if let Some(shared) = hub.shared.as_ref() {
            shared.composer_key()
        } else {
            state.composer_key()
        };
        (ws, key)
    });
    serde_json::to_vec(&state.capture_dev_restart_state(active_workspace_id, composer_key))
        .unwrap_or_default()
}

#[cfg(debug_assertions)]
fn restore_dev_state(state: &mut AppState, bytes: Vec<u8>) {
    if state.scene_mode || bytes.is_empty() {
        return;
    }
    if let Ok(saved) = serde_json::from_slice::<state::DevRestartState>(&bytes)
        && saved.version == state::DEV_RESTART_STATE_VERSION
    {
        state.pending_dev_state = Some(saved);
    }
}

/// Launches the native Cowork desktop app.
pub fn run() {
    #[cfg(target_os = "linux")]
    native::bundled_media::use_bundled_media();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init()
        .ok();

    // A second launch on a profile that is already open hands over to the running app.
    if !native::claim_profile_instance() {
        return;
    }

    let main_titlebar_h = crate::theme::layout::SHELL_TOOLBAR_HEIGHT;
    let main_tl_y = ((main_titlebar_h - 14.0) / 2.0).max(0.0).round();
    let mut app = App::new(app_spec())
        .modifier_keys()
        .on_ime(views::preview::office::word::on_ime)
        .titlebar(Titlebar::new(main_titlebar_h).traffic_lights(16.0, main_tl_y))
        .keep_running()
        // ProMotion: cap motion no one is steering (streamed word fades and other ambient
        // animation) at 60 Hz and reveal-only wake-ups at 30 Hz; input-steered motion keeps the
        // display's full rate.
        .ambient_fps(60.0)
        .reveal_fps(30.0)
        .turn_scope(enter_shared_turn, leave_shared_turn);

    #[cfg(debug_assertions)]
    {
        app = app.dev_state(save_dev_state, restore_dev_state);
    }

    #[cfg(target_os = "windows")]
    {
        app = app.on_frame_encoded(|frame| {
            views::chat::html_render::on_frame_encoded(matches!(
                frame.outcome(),
                rune::FrameOutcome::Drawn
            ));
        });
    }

    let main_handle = app.handle();

    let quick_chat_app = App::new(app_spec_for_mode(WindowMode::QuickChat))
        .titlebar(Titlebar::new(theme::layout::TITLEBAR_HEIGHT).traffic_lights(14.0, 11.0))
        .windowless()
        .turn_scope(enter_shared_turn, leave_shared_turn)
        .on_window(|window_handle| {
            native::on_window_opened(WINDOW_QUICK_CHAT, window_handle);
        })
        .on_close(|state, tx| {
            native::on_window_close(WINDOW_QUICK_CHAT, state, tx);
        });
    #[cfg(target_os = "windows")]
    let quick_chat_app = quick_chat_app.on_frame_encoded(|frame| {
        views::chat::html_render::on_frame_encoded(matches!(
            frame.outcome(),
            rune::FrameOutcome::Drawn
        ));
    });
    let (quick_chat_handle, _) =
        app.window(WindowSpec::from_app(WINDOW_QUICK_CHAT, quick_chat_app));

    let utility_app = App::new(app_spec_for_mode(WindowMode::Utility))
        .titlebar(Titlebar::new(theme::layout::TITLEBAR_HEIGHT).traffic_lights(14.0, 11.0))
        .windowless()
        .turn_scope(enter_shared_turn, leave_shared_turn)
        .on_window(|window_handle| {
            native::on_window_opened(WINDOW_UTILITY, window_handle);
        })
        .on_close(|state, tx| {
            native::on_window_close(WINDOW_UTILITY, state, tx);
        });
    let (utility_handle, _) = app.window(WindowSpec::from_app(WINDOW_UTILITY, utility_app));

    let thread_app = App::new(app_spec_for_mode(WindowMode::Thread))
        .titlebar(Titlebar::new(theme::layout::TITLEBAR_HEIGHT).traffic_lights(14.0, 11.0))
        .windowless()
        .keep_running()
        .turn_scope(enter_shared_turn, leave_shared_turn)
        .on_window(|window_handle| {
            native::on_window_opened(WINDOW_THREAD, window_handle);
        })
        .on_close(|state, tx| {
            native::on_window_close(WINDOW_THREAD, state, tx);
        });
    #[cfg(target_os = "windows")]
    let thread_app = thread_app.on_frame_encoded(|frame| {
        views::chat::html_render::on_frame_encoded(matches!(
            frame.outcome(),
            rune::FrameOutcome::Drawn
        ));
    });
    let (thread_handle, _) = app.window(WindowSpec::from_app(WINDOW_THREAD, thread_app));

    WINDOW_HUB.with(|cell| {
        let mut hub = cell.borrow_mut();
        hub.main_handle = Some(main_handle);
        hub.quick_chat_handle = Some(quick_chat_handle);
        hub.utility_handle = Some(utility_handle);
        hub.thread_handle = Some(thread_handle);
    });

    native::configure_app(app).run();
}

#[cfg(all(test, debug_assertions))]
mod dev_state_tests {
    use super::*;
    use crate::actions::StoreEvent;

    #[test]
    fn dev_state_roundtrip_restores_route_panes_and_unsaved_draft_after_native_ready() {
        let mut before = AppState::default();
        before
            .workspaces
            .push(state::WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
        before.workspace_order.push("ws-1".into());
        before.active_workspace_id = Some("ws-1".into());
        before.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Desktop,
        ))));
        before.sidebar.set_open(false);
        before.sidebar.set_width(212.0);
        before.context_sidebar.set_open(true);
        before.command_palette_open = true;
        before.command_palette_query = "theme".into();
        before.composer_edit = rune::TextEdit::new("unsaved draft text");

        let bytes = save_dev_state(&before);
        assert!(!bytes.is_empty());

        let mut after = AppState::default();
        restore_dev_state(&mut after, bytes);
        assert!(after.pending_dev_state.is_some());

        // NativeReady normally resets nav to Chat; pending dev state re-applies on top.
        let mut persisted = state::PersistedDesktopState::default();
        persisted
            .workspaces
            .push(state::WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
        persisted.workspace_order.push("ws-1".into());
        persisted.active_workspace_id = Some("ws-1".into());
        after.apply_store_event(StoreEvent::NativeReady {
            persisted: Box::new(persisted),
            is_packaged: false,
            system_dark: Some(true),
        });

        assert!(after.pending_dev_state.is_none());
        assert_eq!(after.route().view, ViewId::Settings);
        assert_eq!(after.route().settings_page, SettingsPageId::Desktop);
        assert!(!after.sidebar.is_open());
        assert!((after.sidebar.width() - 212.0).abs() < 0.5);
        assert!(after.context_sidebar.is_open());
        assert!(after.command_palette_open);
        assert_eq!(after.command_palette_query, "theme");
        assert_eq!(after.composer_edit.text, "unsaved draft text");
    }

    #[test]
    fn dev_state_ignores_corrupt_or_scene_payloads() {
        let mut scene = AppState {
            scene_mode: true,
            ..Default::default()
        };
        assert!(save_dev_state(&scene).is_empty());
        restore_dev_state(&mut scene, b"not-json".to_vec());
        assert!(scene.pending_dev_state.is_none());

        let mut live = AppState::default();
        restore_dev_state(&mut live, br#"{"version":999}"#.to_vec());
        assert!(live.pending_dev_state.is_none());
    }
}

#[cfg(test)]
mod menu_shortcut_tests {
    use super::*;
    use rune::{Key, Mods};

    #[test]
    fn global_menu_shortcuts_route_skills_and_platform_fullscreen_cleanly() {
        let mut s = AppState::default();
        let mut tx = Tx::default();

        // Cmd+Shift+K opens Tool Access / Skills.
        let cmd_shift_k = KeyEvent {
            key: Key::Command('k'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Default::default()
            },
        };
        assert!(handle_global_menu_shortcut(&mut s, &cmd_shift_k, &mut tx));
        assert_eq!(s.route().view, ViewId::Settings);
        assert_eq!(s.route().settings_page, SettingsPageId::ToolAccess);

        // Plain Ctrl+F on Linux/Windows must not trigger macOS Ctrl+Cmd+F fullscreen.
        s.menu_platform_override = Some(state::DesktopPlatformOverride::Linux);
        let linux_ctrl_f = KeyEvent {
            key: Key::Command('f'),
            mods: Mods {
                cmd: true,
                ctrl: true,
                ..Default::default()
            },
        };
        assert!(!handle_global_menu_shortcut(&mut s, &linux_ctrl_f, &mut tx));

        // F11 toggles fullscreen on Linux/Windows.
        let f11 = KeyEvent::from(Key::Function(11));
        assert!(handle_global_menu_shortcut(&mut s, &f11, &mut tx));

        // Ctrl+Cmd+F toggles fullscreen on macOS.
        s.menu_platform_override = Some(state::DesktopPlatformOverride::MacOs);
        let mac_fullscreen = KeyEvent {
            key: Key::Command('f'),
            mods: Mods {
                cmd: true,
                ctrl: true,
                ..Default::default()
            },
        };
        assert!(handle_global_menu_shortcut(
            &mut s,
            &mac_fullscreen,
            &mut tx
        ));
        assert!(!handle_global_menu_shortcut(&mut s, &f11, &mut tx));
    }
}

#[cfg(test)]
mod motion_and_theme_runtime_tests {
    use super::*;
    use crate::actions::SettingsAction;
    use crate::motion::MotionStyle;
    use crate::theme::{AccentPalette, ThemePreference};
    use rune::motion_gate::Run;
    use rune::{Env, Runtime};

    fn boot_desktop_runtime(theme_pref: ThemePreference) -> Runtime<AppState> {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 1280.0;
        s.desktop_settings.theme = theme_pref;
        s.desktop_settings.reduce_motion = false;
        s.sidebar.set_open(true);
        s.sidebar.set_width(240.0);

        let mut rt = Runtime::new(s, root_view, (1280.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    /// Finds the painted RGB fill of the largest full-height main-column surface rect.
    fn main_column_fill(rt: &Runtime<AppState>) -> [f32; 4] {
        let (main_rect, _) = rt
            .presented("main-column")
            .expect("main-column should be presented");
        rt.instances
            .iter()
            .find(|inst| {
                (inst.rect[0] - main_rect[0]).abs() < 1.0
                    && (inst.rect[1] - main_rect[1]).abs() < 1.0
                    && (inst.rect[2] - main_rect[2]).abs() < 1.0
                    && (inst.rect[3] - main_rect[3]).abs() < 1.0
                    && inst.fill[3] > 0.9
            })
            .expect("main-column fill instance should exist")
            .fill
    }

    #[test]
    fn kit_motion_and_live_os_accessibility_sync_into_runtime() {
        let (exp_kit, _) = theme::build_kit_with_options(
            true,
            false,
            false,
            AccentPalette::default(),
            MotionStyle::Expressive,
            false,
        );
        let (std_kit, _) = theme::build_kit_with_options(
            true,
            false,
            false,
            AccentPalette::default(),
            MotionStyle::Standard,
            false,
        );
        let (red_kit, _) = theme::build_kit_with_options(
            true,
            false,
            false,
            AccentPalette::default(),
            MotionStyle::Expressive,
            true,
        );

        assert!(exp_kit.motion.control.bounce > 0.2);
        assert!(exp_kit.motion.overlay.bounce > 0.1);
        assert!(exp_kit.motion.disclosure.bounce > 0.2);
        assert_eq!(std_kit.motion.overlay.bounce, 0.0);
        assert!(std_kit.motion.control.bounce < exp_kit.motion.control.bounce);
        assert_eq!(red_kit.motion.control, rune::Spring::NONE);
        assert_eq!(red_kit.motion.disclosure, rune::Spring::NONE);

        // Live OS Reduce Motion propagates through `root_view` into `effective_reduce_motion`
        // and collapses sidebar width immediately in a single frame.
        let mut rt = boot_desktop_runtime(ThemePreference::Dark);
        assert!(!rt.state.effective_reduce_motion());

        rt.set_system_reduced_motion(true);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.effective_reduce_motion());

        rt.update(|s, _| s.sidebar.set_open(false));
        rt.frame(1.0 / 60.0);
        let (slot_rect, _) = rt.presented("sidebar-pane").expect("sidebar-pane");
        assert!(
            slot_rect[2] < 0.5,
            "OS Reduce Motion must land sidebar collapse on the first frame: {slot_rect:?}"
        );
    }

    #[test]
    fn live_theme_switch_blends_in_oklab_while_boot_and_reduced_motion_cut_instantly() {
        let dark_r = rune::color::srgb_encode(theme::resolve_tokens(true, false, false).panel_bg.r);
        let light_r =
            rune::color::srgb_encode(theme::resolve_tokens(false, false, false).panel_bg.r);

        let mut rt = boot_desktop_runtime(ThemePreference::Dark);
        // Frame 0 boot lands settled directly on dark panel_bg without crossfading.
        let boot_fill = main_column_fill(&rt);
        assert!(
            (boot_fill[0] - dark_r).abs() < 0.02,
            "boot fill should match dark panel_bg immediately: got {boot_fill:?}, want r={dark_r}"
        );
        assert!(
            rt.state.shell_ui.os_accessibility.has_presented(),
            "frame 0 root_view must record presentation before live theme changes"
        );

        // Live Dark -> Light switch via `dispatch_tx` arms OKLab `tx.color_motion`.
        rt.update(|s, tx| {
            s.dispatch_tx(
                Action::Shell(ShellAction::SetTheme(ThemePreference::Light)),
                tx,
            );
        });
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let mid_fill = main_column_fill(&rt);
        assert!(
            mid_fill[0] > dark_r + 0.02 && mid_fill[0] < light_r - 0.02,
            "at ~50ms after Dark->Light switch, main-column fill should be mid-OKLab blend: dark={dark_r} mid={} light={light_r}",
            mid_fill[0]
        );

        // Settles cleanly to exact Light panel_bg within ~400ms.
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let settled_light = main_column_fill(&rt);
        assert!(
            (settled_light[0] - light_r).abs() < 0.02,
            "after settling, fill should match light panel_bg: got {settled_light:?}, want r={light_r}"
        );

        // Under Reduce Motion, switching back to Dark lands immediately on frame 1.
        rt.update(|s, _| s.desktop_settings.reduce_motion = true);
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| {
            s.dispatch_tx(
                Action::Shell(ShellAction::SetTheme(ThemePreference::Dark)),
                tx,
            );
        });
        rt.frame(1.0 / 60.0);
        let reduced_dark = main_column_fill(&rt);
        assert!(
            (reduced_dark[0] - dark_r).abs() < 0.02,
            "under Reduce Motion, Dark switch should cut instantly on frame 1: got {reduced_dark:?}, want r={dark_r}"
        );
    }

    #[test]
    fn sidebar_grip_drag_rubber_bands_past_bounds_and_flick_collapses() {
        let mut rt = boot_desktop_runtime(ThemePreference::Dark);
        let max_w = rt.state.sidebar.max_width();
        let (grip_rect, _) = rt.presented("sidebar-grip").expect("sidebar-grip mounted");
        let gx = grip_rect[0] + grip_rect[2] * 0.5;
        let gy = grip_rect[1] + grip_rect[3] * 0.5;

        // Drag well past max width: visual slot should rubber-band smoothly beyond max_w without
        // snapping to the raw overshoot.
        rt.pointer_move(gx, gy);
        rt.pointer_down(gx, gy);
        rt.frame(1.0 / 60.0);
        let raw_far_x = gx + (max_w - 240.0) + 160.0;
        rt.pointer_move(raw_far_x, gy);
        rt.frame(1.0 / 60.0);

        let (rb_slot, _) = rt.presented("sidebar-pane").expect("sidebar-pane");
        assert!(
            rb_slot[2] > max_w + 1.0 && rb_slot[2] < max_w + 48.0,
            "over-dragging past max_w ({max_w}) must rubber-band into (max, max+48): got {}",
            rb_slot[2]
        );

        // Releasing springs back to max_w and clears rubber-band state.
        rt.pointer_up(raw_far_x, gy);
        for _ in 0..45 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.shell_ui.sidebar_rubber_band_width.is_none());
        let (rebound_slot, _) = rt.presented("sidebar-pane").expect("sidebar-pane");
        assert!(
            (rebound_slot[2] - max_w).abs() < 1.0,
            "released sidebar must settle back onto max_w ({max_w}): got {}",
            rebound_slot[2]
        );

        // Reset near min_width and flick hard leftward to verify momentum collapse.
        let min_w = rt.state.sidebar.min_width();
        rt.update(|s, _| s.sidebar.set_width(min_w + 12.0));
        rt.frame(1.0 / 60.0);
        let (grip2, _) = rt.presented("sidebar-grip").expect("sidebar-grip");
        let g2x = grip2[0] + grip2[2] * 0.5;
        let g2y = grip2[1] + grip2[3] * 0.5;
        rt.pointer_move(g2x, g2y);
        rt.pointer_down(g2x, g2y);
        rt.frame(1.0 / 60.0);
        for step in 1..=3 {
            rt.pointer_move(g2x - step as f32 * 30.0, g2y);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(g2x - 90.0, g2y);
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.sidebar.is_open(),
            "fast leftward flick near min_width must collapse the sidebar"
        );
    }

    #[test]
    fn motion_gate_sidebar_palette_and_theme_transitions_settle_cleanly() {
        // 1. Sidebar collapse + expand settles completely with zero wakes after end.
        let rt = boot_desktop_runtime(ThemePreference::Dark);
        let mut run = Run::new(rt, 60.0);
        run.idle(0.1);
        run.step();
        run.act("collapse sidebar", |rt| {
            rt.update(|s, _| s.sidebar.set_open(false));
        });
        run.play(0.9);
        run.quiet();
        run.play(0.25);
        let sidebar_findings = run.finish();
        let bad_sidebar: Vec<_> = sidebar_findings
            .iter()
            .filter(|f| matches!(f.kind, "never-settles" | "wakes-after-end"))
            .collect();
        assert!(
            bad_sidebar.is_empty(),
            "sidebar collapse should settle cleanly without lingering wakes: {bad_sidebar:?}"
        );

        // 2. Command palette open/close and live theme + motion-style switches settle cleanly.
        let rt2 = boot_desktop_runtime(ThemePreference::Dark);
        let mut run2 = Run::new(rt2, 60.0);
        run2.idle(0.1);
        run2.step();
        run2.act("open command palette", |rt| {
            rt.update(|s, tx| {
                s.dispatch_tx(Action::Shell(ShellAction::SetCommandPaletteOpen(true)), tx);
            });
        });
        run2.play(0.6);
        run2.act("close palette and switch theme", |rt| {
            rt.update(|s, tx| {
                s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(false)));
                s.dispatch(Action::Settings(SettingsAction::SetMotionStyle(
                    MotionStyle::Standard,
                )));
                s.dispatch_tx(
                    Action::Shell(ShellAction::SetTheme(ThemePreference::Light)),
                    tx,
                );
            });
        });
        run2.play(0.8);
        run2.quiet();
        run2.play(0.25);
        let overlay_findings = run2.finish();
        let bad_overlay: Vec<_> = overlay_findings
            .iter()
            .filter(|f| matches!(f.kind, "never-settles" | "wakes-after-end"))
            .collect();
        assert!(
            bad_overlay.is_empty(),
            "palette and theme switch should settle cleanly without lingering wakes: {bad_overlay:?}"
        );
    }

    fn boot_chat_demo_runtime() -> Runtime<AppState> {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        scene_chat_demo(&mut s);
        s.workspace_socket_by_id
            .insert("ws-demo".to_string(), ws::WsConnectionState::Connected);
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 1280.0;
        s.desktop_settings.theme = ThemePreference::Dark;
        s.desktop_settings.reduce_motion = false;
        s.desktop_settings.motion_style = MotionStyle::Expressive;
        s.sidebar.set_open(true);
        s.sidebar.set_width(240.0);

        let mut rt = Runtime::new(s, root_view, (1280.0, 820.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    }

    #[test]
    fn virtual_chat_reaches_older_messages_and_returns_to_new_arrivals() {
        let mut rt = boot_chat_demo_runtime();
        let message = |i| {
            let text = if i % 3 == 0 {
                "A wrapped reply. ".repeat(120)
            } else {
                "Short".into()
            };
            demo_text(
                &format!("m{i}"),
                state::FeedMessageRole::Assistant,
                &text,
                i,
            )
        };
        rt.update(|s, tx| {
            s.desktop_settings.reduce_motion = true;
            let thread = s.thread_runtime_by_id.get_mut("th-demo").unwrap();
            thread.pending_interactions.clear();
            thread.replace_feed((0..100).map(message).collect());
            tx.settle();
        });
        rt.frame(0.0);
        let visible = |rt: &Runtime<AppState>, key: &str| {
            let (viewport, _) = rt.presented("chat-feed-scroll").unwrap();
            rt.presented(key).is_some_and(|(rect, _)| {
                rect[1] < viewport[1] + viewport[3] && rect[1] + rect[3] > viewport[1]
            })
        };
        assert!(visible(&rt, "row:m99"));
        let (x, y) = rt.find("chat-feed-scroll").unwrap();
        rt.wheel(x, y, 100_000.0);
        rt.frame(1.0 / 60.0);
        click(&mut rt, "older-messages-btn");
        rt.frame(1.0 / 60.0);
        rt.wheel(x, y, 100_000.0);
        rt.frame(1.0 / 60.0);
        assert!(visible(&rt, "row:m0"));

        rt.update(|s, _| {
            s.thread_runtime_by_id
                .get_mut("th-demo")
                .unwrap()
                .push_feed_item(message(100))
        });
        rt.frame(1.0 / 60.0);
        assert!(!visible(&rt, "row:m100"));
        click(&mut rt, "jump-to-latest-wrap");
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            visible(&rt, "row:m100"),
            "m100={:?} vp={:?} pill={:?}",
            rt.presented("row:m100"),
            rt.presented("chat-feed-scroll"),
            rt.find("jump-to-latest-wrap"),
        );
    }

    #[test]
    fn expanding_a_trace_opens_the_child_transcript_and_tracks_replacements() {
        let mut rt = boot_chat_demo_runtime();
        rt.update(|s, tx| {
            s.desktop_settings.reduce_motion = true;
            let parent = s.thread_runtime_by_id.get_mut("th-demo").unwrap();
            parent.pending_interactions.clear();
            parent.replace_feed(vec![demo_tool(
                "review",
                "spawn_agent",
                state::ToolRunStatus::Completed,
                serde_json::json!({"agentId": "sub-rev-1", "prompt": "Review the theme"}),
                None,
                1,
            )]);
            tx.settle();
        });
        rt.frame(0.0);
        assert!(rt.find("step-line").is_none());
        click(&mut rt, "trace-summary");
        rt.frame(1.0 / 60.0);
        click(&mut rt, "step-line");
        rt.frame(1.0 / 60.0);
        assert!(
            rt.accessibility_json()
                .to_string()
                .contains("Verified WCAG")
        );

        rt.update(|s, _| {
            let child = s.thread_runtime_by_id.get_mut("sub-rev-1").unwrap();
            child.replace_feed(vec![demo_text(
                "sub-msg-1",
                state::FeedMessageRole::Assistant,
                "Updated review",
                2,
            )]);
        });
        rt.frame(1.0 / 60.0);
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Updated review"));
        assert!(!tree.contains("Verified WCAG"));
        click(&mut rt, "agent-viewer-close");
        rt.frame(1.0 / 60.0);
        assert!(rt.state.agent_viewer.is_none());
    }

    #[test]
    fn failed_trace_offers_retry_only_in_the_writable_thread() {
        let mut rt = boot_chat_demo_runtime();
        rt.update(|s, tx| {
            s.desktop_settings.reduce_motion = true;
            for id in ["th-demo", "sub-rev-1"] {
                let thread = s.thread_runtime_by_id.get_mut(id).unwrap();
                thread.pending_interactions.clear();
                thread.replace_feed(vec![demo_tool(
                    id,
                    "read",
                    state::ToolRunStatus::Failed,
                    serde_json::json!({"path":"missing.txt"}),
                    None,
                    1,
                )]);
            }
            s.dispatch(Action::Chat(actions::ChatAction::OpenAgentViewer {
                agent_id: "sub-rev-1".into(),
                title: None,
            }));
            tx.settle();
        });
        rt.frame(0.0);
        assert!(rt.find("retry-group:activity-th-demo").is_some());
        assert!(rt.find("group-hdr:activity-sub-rev-1").is_some());
        assert!(rt.find("retry-group:activity-sub-rev-1").is_none());
    }

    #[test]
    fn model_picker_and_reasoning_popovers_animate_from_trigger_and_settle_cleanly() {
        let rt = boot_chat_demo_runtime();
        let mut run = Run::new(rt, 60.0);
        run.idle(0.1);
        run.step();

        // 1. Open Model Picker via real trigger click and verify crisp solid trigger-origin bloom
        //    (opacity >= 0.99, zero horizontal swoop) AND fast smooth fade-and-tuck close.
        let (closed_model_label_rect, _) = run
            .rt
            .presented("composer-model-picker-label")
            .expect("model picker trigger label mounted");
        run.act("open model picker", |rt| {
            let (rect, _) = rt
                .presented("composer-model-picker-button")
                .expect("model picker trigger mounted");
            let x = rect[0] + rect[2] * 0.5;
            let y = rect[1] + rect[3] * 0.5;
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        });
        let mut model_open_samples = Vec::new();
        let mut min_model_enter_op = 1.0_f32;
        for _ in 0..40 {
            run.step();
            if let Some((r, op)) = run.rt.presented("composer-model-picker-content") {
                min_model_enter_op = min_model_enter_op.min(op);
                model_open_samples.push((r, op));
            }
        }
        let settled_model_rect = run
            .rt
            .presented("composer-model-picker-content")
            .expect("model picker popover content should be presented")
            .0;
        let settled_model_cx = settled_model_rect[0] + settled_model_rect[2] * 0.5;
        let saw_model_bloom = model_open_samples
            .iter()
            .any(|(r, _)| r[2] < settled_model_rect[2] - 4.0);
        assert!(
            saw_model_bloom,
            "Model Picker must physically bloom/grow from its anchor edge rather than snapping: settled={settled_model_rect:?} samples={model_open_samples:?}"
        );
        assert!(
            min_model_enter_op >= 0.99,
            "Model Picker must stay solid while blooming open (min opacity {min_model_enter_op})"
        );
        for (r, _) in &model_open_samples {
            let cx = r[0] + r[2] * 0.5;
            assert!(
                (cx - settled_model_cx).abs() < 1.0,
                "Model Picker must not swoop horizontally on open: cx={cx} settled_cx={settled_model_cx}"
            );
        }

        // 2. Dismiss Model Picker via scrim and verify real fast animated close (no snap-out,
        //    no horizontal swoop, clean unmount), plus upright unshifted trigger label.
        run.act("close model picker via scrim", |rt| {
            rt.pointer_move(20.0, 20.0);
            rt.pointer_down(20.0, 20.0);
            rt.pointer_up(20.0, 20.0);
        });
        let mut model_close_samples = Vec::new();
        for _ in 0..30 {
            run.step();
            if let Some((r, op)) = run.rt.presented("composer-model-picker-content") {
                model_close_samples.push((r, op));
            }
        }
        assert!(
            model_close_samples
                .iter()
                .any(|(_, op)| *op > 0.05 && *op < 0.95),
            "Model Picker must animate smoothly on close instead of snapping out: {model_close_samples:?}"
        );
        assert!(
            model_close_samples
                .iter()
                .any(|(r, _)| r[2] < settled_model_rect[2] - 2.0),
            "Model Picker must tuck slightly on close: settled={settled_model_rect:?} samples={model_close_samples:?}"
        );
        for (r, _) in &model_close_samples {
            let cx = r[0] + r[2] * 0.5;
            assert!(
                (cx - settled_model_cx).abs() < 1.0,
                "Model Picker must not swoop horizontally on close: cx={cx} settled_cx={settled_model_cx}"
            );
        }
        assert!(
            run.rt.presented("composer-model-picker-content").is_none(),
            "Model Picker must finish closing quickly and unmount"
        );
        let (reclosed_model_label_rect, _) = run
            .rt
            .presented("composer-model-picker-label")
            .expect("model picker trigger label mounted after close");
        assert!(
            (reclosed_model_label_rect[0] - closed_model_label_rect[0]).abs() < 1.0
                && (reclosed_model_label_rect[3] - closed_model_label_rect[3]).abs() < 1.0,
            "closing Model Picker must never rotate or shift trigger text: before={closed_model_label_rect:?} after={reclosed_model_label_rect:?}"
        );

        run.act("open reasoning selector", |rt| {
            let (rect, _) = rt
                .presented("composer-reasoning-select-trigger")
                .expect("reasoning trigger mounted");
            let x = rect[0] + rect[2] * 0.5;
            let y = rect[1] + rect[3] * 0.5;
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        });
        let mut reasoning_open_samples = Vec::new();
        let mut min_reasoning_enter_op = 1.0_f32;
        for _ in 0..40 {
            run.step();
            if let Some((r, op)) = run.rt.presented("composer-reasoning-popover") {
                min_reasoning_enter_op = min_reasoning_enter_op.min(op);
                reasoning_open_samples.push((r, op));
            }
        }
        let settled_reasoning_rect = run
            .rt
            .presented("composer-reasoning-popover")
            .expect("reasoning popover should be presented")
            .0;
        let settled_reasoning_cx = settled_reasoning_rect[0] + settled_reasoning_rect[2] * 0.5;
        let saw_reasoning_bloom = reasoning_open_samples
            .iter()
            .any(|(r, _)| r[2] < settled_reasoning_rect[2] - 2.0);
        assert!(
            saw_reasoning_bloom,
            "Reasoning Selector must physically bloom/grow from its anchor edge: settled={settled_reasoning_rect:?} samples={reasoning_open_samples:?}"
        );
        assert!(
            min_reasoning_enter_op >= 0.99,
            "Reasoning Selector must stay solid while blooming open (min opacity {min_reasoning_enter_op})"
        );
        for (r, _) in &reasoning_open_samples {
            let cx = r[0] + r[2] * 0.5;
            assert!(
                (cx - settled_reasoning_cx).abs() < 1.0,
                "Reasoning Selector must not swoop horizontally on open: cx={cx} settled_cx={settled_reasoning_cx}"
            );
        }

        // 3. Click the High detent stop inside the reasoning popover to verify spring settle.
        run.act("click high reasoning stop", |rt| {
            let (rect, _) = rt
                .presented("composer-reasoning-stop-2")
                .expect("high reasoning stop mounted");
            let x = rect[0] + rect[2] * 0.5;
            let y = rect[1] + rect[3] * 0.5;
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        });
        run.play(0.65);
        assert_eq!(
            run.rt
                .state
                .threads
                .iter()
                .find(|t| t.id == "th-demo")
                .and_then(|t| t.reasoning_effort.as_deref()),
            Some("high"),
            "clicking stop 2 must select High effort"
        );

        // 4. Dismiss reasoning popover and confirm smooth animated close, clean settle & upright trigger label.
        run.act("close reasoning popover", |rt| {
            rt.pointer_move(20.0, 20.0);
            rt.pointer_down(20.0, 20.0);
            rt.pointer_up(20.0, 20.0);
        });
        let mut reasoning_close_samples = Vec::new();
        for _ in 0..30 {
            run.step();
            if let Some((r, op)) = run.rt.presented("composer-reasoning-popover") {
                reasoning_close_samples.push((r, op));
            }
        }
        assert!(
            reasoning_close_samples
                .iter()
                .any(|(_, op)| *op > 0.05 && *op < 0.95),
            "Reasoning Selector must animate smoothly on close instead of snapping out: {reasoning_close_samples:?}"
        );
        assert!(
            run.rt.presented("composer-reasoning-popover").is_none(),
            "Reasoning Selector must finish closing quickly and unmount"
        );
        assert!(
            run.rt.presented("composer-reasoning-label").is_some(),
            "reasoning trigger label must remain mounted and crisp after dismiss"
        );
        run.quiet();
        run.play(0.25);

        let findings = run.finish();
        let bad: Vec<_> = findings
            .iter()
            .filter(|f| matches!(f.kind, "never-settles" | "wakes-after-end"))
            .collect();
        assert!(
            bad.is_empty(),
            "model picker and reasoning popover interactions must settle cleanly: {bad:?}"
        );
    }

    #[test]
    fn reasoning_effort_slider_rubber_bands_and_projects_velocity_on_release() {
        let mut rt = boot_chat_demo_runtime();
        rt.update(|s, _| {
            if let Some(tr) = s.threads.iter_mut().find(|t| t.id == "th-demo") {
                tr.reasoning_effort = Some("low".to_string());
            }
            let key = s.composer_key();
            s.composer_drafts.entry(key).or_default().reasoning_effort =
                Some(state::ReasoningEffortValue::Low);
            s.chat_ui.reasoning_open = true;
        });
        for _ in 0..35 {
            rt.frame(1.0 / 60.0);
        }

        let (track_rect, _) = rt
            .presented("composer-reasoning-track")
            .expect("effort slider track presented");
        let pad = 7.0_f32;
        let max_cx = track_rect[0] + track_rect[2] - pad;
        let cy = track_rect[1] + track_rect[3] * 0.5;

        // 1. Over-drag past the right end of the track: thumb rubber-bands softly beyond max_cx.
        let start_x = track_rect[0] + pad;
        rt.pointer_move(start_x, cy);
        rt.pointer_down(start_x, cy);
        rt.frame(1.0 / 60.0);
        let far_x = track_rect[0] + track_rect[2] + 90.0;
        rt.pointer_move(far_x, cy);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.chat_ui.effort_drag_state.is_some());

        let (rb_thumb, _) = rt
            .presented("composer-reasoning-thumb")
            .expect("effort thumb presented");
        let rb_cx = rb_thumb[0] + rb_thumb[2] * 0.5;
        assert!(
            rb_cx > max_cx + 1.0 && rb_cx < max_cx + 10.5,
            "over-dragging past track end must rubber-band into (max_cx+1, max_cx+10.5): max_cx={max_cx} rb_cx={rb_cx}"
        );

        // 2. Releasing springs back onto the High stop and clears drag state.
        rt.pointer_up(far_x, cy);
        for _ in 0..45 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.chat_ui.effort_drag_state.is_none());
        let (settled_thumb, _) = rt
            .presented("composer-reasoning-thumb")
            .expect("settled thumb");
        let settled_cx = settled_thumb[0] + settled_thumb[2] * 0.5;
        assert!(
            (settled_cx - max_cx).abs() < 1.5,
            "released thumb must settle back onto max_cx ({max_cx}): got {settled_cx}"
        );

        // 3. Reset to Low and flick quickly rightward across only ~22% of track: momentum projects
        // past Low onto Medium or High.
        rt.update(|s, _| {
            if let Some(tr) = s.threads.iter_mut().find(|t| t.id == "th-demo") {
                tr.reasoning_effort = Some("low".to_string());
            }
            let key = s.composer_key();
            s.composer_drafts.entry(key).or_default().reasoning_effort =
                Some(state::ReasoningEffortValue::Low);
        });
        for _ in 0..35 {
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_move(start_x, cy);
        rt.pointer_down(start_x, cy);
        rt.frame(1.0 / 60.0);
        for step in 1..=3 {
            rt.pointer_move(start_x + step as f32 * 16.0, cy);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(start_x + 48.0, cy);
        rt.frame(1.0 / 60.0);
        let projected = rt
            .state
            .threads
            .iter()
            .find(|t| t.id == "th-demo")
            .and_then(|t| t.reasoning_effort.as_deref());
        assert!(
            matches!(projected, Some("medium" | "high")),
            "fast rightward flick from Low must project onto medium/high, got {projected:?}"
        );
    }

    #[test]
    fn sidebar_and_inspector_animate_smoothly_when_reopening_from_settled_closed() {
        let mut rt = boot_chat_demo_runtime();
        rt.on_key = Some(handle_key);
        let mut clock = 1.0_f64;
        let step = |rt: &mut Runtime<AppState>, clock: &mut f64| {
            *clock += 1.0 / 60.0;
            let now = *clock;
            rt.update_if(|s, tx| poll_app(s, now, tx));
            rt.frame(1.0 / 60.0)
        };
        // Drain startup `poll_app` (including initial `pending_navigation_settle`) before interacting,
        // matching the real native loop (`Harness::new` settles on boot).
        step(&mut rt, &mut clock);

        // 1. Close left sidebar via toggle button and let it settle closed so `pane-content` unmounts.
        click(&mut rt, "sidebar-toggle");
        let mut saw_mid_close = false;
        for _ in 0..80 {
            step(&mut rt, &mut clock);
            if let Some((rect, _)) = rt.presented("sidebar-pane")
                && rect[2] > 20.0
                && rect[2] < 220.0
            {
                saw_mid_close = true;
            }
        }
        assert!(saw_mid_close, "left sidebar must animate closing");
        assert!(
            rt.presented("pane-content").is_none(),
            "settled-closed left sidebar should unmount pane-content after deadline"
        );

        // 2. Reopen left sidebar from settled-closed via toggle button: must NOT snap instantly,
        //    and pane-content must morph/unfold solidly at full opacity (no fade from transparent).
        click(&mut rt, "sidebar-toggle");
        let mut saw_mid_open = false;
        let mut saw_content_entering = false;
        let mut min_content_opacity = 1.0_f32;
        for _ in 0..80 {
            step(&mut rt, &mut clock);
            if let Some((slot, _)) = rt.presented("sidebar-pane")
                && slot[2] > 20.0
                && slot[2] < 220.0
            {
                saw_mid_open = true;
                if let Some((content, op)) = rt.presented("pane-content") {
                    min_content_opacity = min_content_opacity.min(op);
                    if content[0] < -1.0 {
                        saw_content_entering = true;
                    }
                }
            }
        }
        assert!(
            saw_mid_open,
            "left sidebar opening from settled-closed via click must animate width across frames"
        );
        assert!(
            saw_content_entering,
            "reopening left sidebar pane-content must play morph/slide entrance"
        );
        assert!(
            min_content_opacity >= 0.99,
            "reopening left sidebar must morph solidly without fading in (min opacity {min_content_opacity})"
        );
        let (reopened_slot, _) = rt.presented("sidebar-pane").expect("reopened sidebar");
        assert!(
            (reopened_slot[2] - 240.0).abs() < 1.0,
            "reopened sidebar must settle at target width 240: got {reopened_slot:?}"
        );

        // 3. Close again, settle, then reopen via native macOS menu command through `poll_app`.
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('b'),
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        for _ in 0..80 {
            step(&mut rt, &mut clock);
        }
        assert!(!rt.state.sidebar.is_open());
        assert!(rt.presented("pane-content").is_none());

        rt.update(|s, _| {
            s.pending_menu_command = Some("toggle_sidebar".to_string());
        });
        let mut saw_menu_open = false;
        for _ in 0..80 {
            step(&mut rt, &mut clock);
            if let Some((slot, _)) = rt.presented("sidebar-pane")
                && slot[2] > 20.0
                && slot[2] < 220.0
            {
                saw_menu_open = true;
            }
        }
        assert!(
            saw_menu_open,
            "left sidebar reopening via native menu command in poll_app must animate"
        );

        // 4. Right inspector: open -> settle -> close -> settle -> reopen must morph solidly BOTH ways.
        click(&mut rt, "topbar-inspector-toggle");
        let mut saw_insp_open_1 = false;
        let mut min_insp_opacity = 1.0_f32;
        for _ in 0..90 {
            step(&mut rt, &mut clock);
            if let Some((slot, op)) = rt.presented("inspector-pane")
                && slot[2] > 20.0
                && slot[2] < 260.0
            {
                saw_insp_open_1 = true;
                min_insp_opacity = min_insp_opacity.min(op);
            }
        }
        assert!(saw_insp_open_1, "right inspector must animate opening");

        click(&mut rt, "topbar-inspector-toggle");
        let mut saw_insp_close = false;
        for _ in 0..90 {
            step(&mut rt, &mut clock);
            if let Some((slot, op)) = rt.presented("inspector-pane")
                && slot[2] > 20.0
                && slot[2] < 260.0
            {
                saw_insp_close = true;
                min_insp_opacity = min_insp_opacity.min(op);
            }
        }
        assert!(
            saw_insp_close,
            "right inspector must animate closing after having opened"
        );

        click(&mut rt, "topbar-inspector-toggle");
        let mut saw_insp_reopen = false;
        for _ in 0..90 {
            step(&mut rt, &mut clock);
            if let Some((slot, op)) = rt.presented("inspector-pane")
                && slot[2] > 20.0
                && slot[2] < 260.0
            {
                saw_insp_reopen = true;
                min_insp_opacity = min_insp_opacity.min(op);
            }
        }
        assert!(
            saw_insp_reopen,
            "right inspector must animate reopening from settled closed"
        );
        assert!(
            min_insp_opacity >= 0.99,
            "right inspector must morph width solidly without fading in/out (min opacity {min_insp_opacity})"
        );
    }

    #[test]
    fn collapsible_sidebar_sections_and_project_folders_morph_and_settle_cleanly() {
        let rt = boot_chat_demo_runtime();
        let mut run = Run::new(rt, 60.0);
        run.idle(0.1);
        run.step();

        // Collapse and reopen the Projects section, then collapse and reopen the workspace folder,
        // verifying physical height folding (`fold_glide`) at full opacity with zero fade in/out.
        for label in [
            "collapse projects section",
            "reopen projects section",
            "collapse workspace folder",
            "reopen workspace folder",
        ] {
            let (target_key, fold_key) = if label.contains("projects") {
                ("section-projects", "section-projects")
            } else {
                ("ws-toggle-ws-demo", "ws-group-ws-demo")
            };
            let start_h = run
                .rt
                .presented(fold_key)
                .map(|(r, _)| r[3])
                .unwrap_or_else(|| panic!("missing {fold_key} before {label}"));
            run.act(label, |rt| {
                let (rect, _) = rt
                    .presented(target_key)
                    .unwrap_or_else(|| panic!("missing {target_key} for {label}"));
                let x = rect[0] + 24.0_f32.min(rect[2] * 0.5);
                let y = rect[1] + 14.0_f32.min(rect[3] * 0.5);
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
            });
            let mut heights = Vec::new();
            let mut min_op = 1.0_f32;
            for _ in 0..40 {
                run.step();
                if let Some((r, op)) = run.rt.presented(fold_key) {
                    heights.push(r[3]);
                    min_op = min_op.min(op);
                }
            }
            let end_h = *heights.last().unwrap_or(&start_h);
            let lo = start_h.min(end_h);
            let hi = start_h.max(end_h);
            let saw_intermediate = heights.iter().any(|&h| h > lo + 1.5 && h < hi - 1.5);
            assert!(
                saw_intermediate,
                "{label} must physically fold height across intermediate frames instead of snapping/fading: start={start_h} end={end_h} samples={heights:?}"
            );
            assert!(
                min_op >= 0.99,
                "{label} must stay solid while folding (min opacity {min_op})"
            );
        }

        run.quiet();
        run.play(0.25);

        let findings = run.finish();
        let bad: Vec<_> = findings
            .iter()
            .filter(|f| matches!(f.kind, "never-settles" | "wakes-after-end"))
            .collect();
        assert!(
            bad.is_empty(),
            "collapsible sidebar sections and project folders must settle cleanly: {bad:?}"
        );
    }

    #[test]
    fn right_inspector_moves_context_chat_bubble_and_composer_in_lockstep() {
        let mut rt = boot_chat_demo_runtime();
        // Append a visible user bubble at the bottom of the transcript (matching the scrolled
        // active-chat viewport where the latest user prompt sits beside the right inspector).
        rt.update(|s, tx| {
            tx.settle();
            if let Some(tr) = s.thread_runtime_by_id.get_mut("th-demo") {
                tr.push_feed_item(state::FeedItem::Message {
                    id: "msg-user-visible".to_string(),
                    role: state::FeedMessageRole::User,
                    content: "Can you find me nice examples of a good morph animation in software"
                        .to_string(),
                    client_message_id: Some("cm-visible".to_string()),
                    attachments: Vec::new(),
                    references: Vec::new(),
                    citations: Vec::new(),
                    streaming: false,
                    timestamp_ms: 1_700_000_090_000,
                });
            }
        });
        let mut clock = 0.0_f64;
        let step = |rt: &mut Runtime<AppState>, clock: &mut f64| {
            *clock += 1.0 / 60.0;
            let now = *clock;
            rt.update_if(|s, tx| poll_app(s, now, tx));
            rt.frame(1.0 / 60.0)
        };
        // Drain initial frames so the right inspector starts settled closed.
        for _ in 0..4 {
            step(&mut rt, &mut clock);
        }

        let (closed_slot, _) = rt.presented("inspector-pane").expect("inspector-pane");
        assert!(
            closed_slot[2] < 0.5,
            "inspector should start settled closed: {closed_slot:?}"
        );
        assert!(
            rt.presented("side-tabs-bar").is_none(),
            "settled-closed inspector should keep context content unmounted"
        );
        let (closed_bubble, _) = rt
            .presented("mention-anchor:msg-user-visible")
            .expect("visible user message bubble");
        assert!(
            closed_bubble[1] >= 40.0 && closed_bubble[1] < 720.0,
            "test user bubble must be visible inside the chat viewport: {closed_bubble:?}"
        );
        let (closed_composer, _) = rt.presented("chat-composer-card").expect("composer card");
        let (closed_trailing, _) = rt
            .presented("topbar-trailing-actions")
            .expect("topbar trailing actions");
        let closed_bubble_right = closed_bubble[0] + closed_bubble[2];
        let closed_composer_right = closed_composer[0] + closed_composer[2];
        let closed_trailing_x = closed_trailing[0];

        struct Sample {
            slot_x: f32,
            slot_w: f32,
            hdr: Option<(f32, f32)>,
            div: Option<(f32, f32)>,
            bubble_right: f32,
            composer_right: f32,
            trailing_x: f32,
        }
        let sample = |rt: &Runtime<AppState>| -> Sample {
            let (slot, _) = rt.presented("inspector-pane").expect("inspector-pane");
            let hdr = rt.presented("side-tabs-bar").map(|(r, op)| (r[0], op));
            let div = rt.presented("inspector-divider").map(|(r, op)| (r[0], op));
            let (bubble, _) = rt
                .presented("mention-anchor:msg-user-visible")
                .expect("visible user message bubble");
            let (composer, _) = rt.presented("chat-composer-card").expect("composer card");
            let (trailing, _) = rt
                .presented("topbar-trailing-actions")
                .expect("topbar trailing actions");
            Sample {
                slot_x: slot[0],
                slot_w: slot[2],
                hdr,
                div,
                bubble_right: bubble[0] + bubble[2],
                composer_right: composer[0] + composer[2],
                trailing_x: trailing[0],
            }
        };

        let check_phase = |phase: &str,
                           samples: &[Sample],
                           open_slot_w: f32,
                           open_bubble_right: f32,
                           open_composer_right: f32| {
            let mut saw_mid = false;
            for (idx, s) in samples.iter().enumerate() {
                assert!(
                    (s.trailing_x - closed_trailing_x).abs() < 0.5,
                    "{phase} frame {idx}: top-right toolbar must stay pinned (got {}, expected {closed_trailing_x})",
                    s.trailing_x
                );
                let p = s.slot_w / open_slot_w;
                let expected_bubble_right =
                    closed_bubble_right + (open_bubble_right - closed_bubble_right) * p;
                let expected_composer_right =
                    closed_composer_right + (open_composer_right - closed_composer_right) * p;
                assert!(
                    (s.bubble_right - expected_bubble_right).abs() < 2.0,
                    "{phase} frame {idx} (p={p:.3}, slot_w={:.1}): user bubble must move at the exact same spring rate as inspector (got {:.1}, expected {:.1})",
                    s.slot_w,
                    s.bubble_right,
                    expected_bubble_right
                );
                assert!(
                    (s.composer_right - expected_composer_right).abs() < 2.0,
                    "{phase} frame {idx} (p={p:.3}, slot_w={:.1}): composer must move at the exact same spring rate as inspector (got {:.1}, expected {:.1})",
                    s.slot_w,
                    s.composer_right,
                    expected_composer_right
                );
                assert!(
                    s.bubble_right <= s.slot_x - 20.0,
                    "{phase} frame {idx}: user bubble ({:.1}) must never overlap inspector divider ({:.1})",
                    s.bubble_right,
                    s.slot_x
                );
                if s.slot_w > 20.0 && s.slot_w < open_slot_w - 20.0 {
                    saw_mid = true;
                    let (hdr_x, hdr_op) = s.hdr.unwrap_or_else(|| {
                        panic!("{phase} frame {idx}: missing context-sidebar-header mid-animation")
                    });
                    let (div_x, div_op) = s.div.unwrap_or_else(|| {
                        panic!("{phase} frame {idx}: missing inspector-divider mid-animation")
                    });
                    assert!(
                        (hdr_x - s.slot_x).abs() < 1.0 && hdr_op >= 0.99,
                        "{phase} frame {idx}: Context header must stay flush 1:1 with inspector leading edge at full opacity (hdr_x={hdr_x:.1}, slot_x={:.1}, op={hdr_op:.2})",
                        s.slot_x
                    );
                    assert!(
                        (div_x - s.slot_x).abs() < 1.0 && div_op >= 0.99,
                        "{phase} frame {idx}: inspector divider must stay flush 1:1 with inspector leading edge (div_x={div_x:.1}, slot_x={:.1}, op={div_op:.2})",
                        s.slot_x
                    );
                }
            }
            assert!(
                saw_mid,
                "{phase}: must observe animated intermediate right inspector frames"
            );
        };

        // 1. Open right inspector from settled closed.
        click(&mut rt, "topbar-inspector-toggle");
        let mut open_samples = Vec::with_capacity(90);
        for _ in 0..90 {
            step(&mut rt, &mut clock);
            open_samples.push(sample(&rt));
        }
        let open_end = open_samples.last().expect("open samples");
        assert!(
            open_end.slot_w > 250.0,
            "inspector must settle open: slot_w={}",
            open_end.slot_w
        );
        assert!(
            open_end.bubble_right < closed_bubble_right - 100.0,
            "user bubble should shift left when inspector opens: closed={closed_bubble_right} open={}",
            open_end.bubble_right
        );
        assert!(
            open_end.composer_right < closed_composer_right - 100.0,
            "composer should shift left when inspector opens: closed={closed_composer_right} open={}",
            open_end.composer_right
        );
        let open_slot_w = open_end.slot_w;
        let open_bubble_right = open_end.bubble_right;
        let open_composer_right = open_end.composer_right;
        check_phase(
            "inspector open",
            &open_samples,
            open_slot_w,
            open_bubble_right,
            open_composer_right,
        );

        // 2. Close right inspector and settle closed.
        click(&mut rt, "topbar-inspector-toggle");
        let mut close_samples = Vec::with_capacity(90);
        for _ in 0..90 {
            step(&mut rt, &mut clock);
            close_samples.push(sample(&rt));
        }
        let close_end = close_samples.last().expect("close samples");
        assert!(
            close_end.slot_w < 0.5,
            "inspector must settle closed: slot_w={}",
            close_end.slot_w
        );
        assert!(
            rt.presented("side-tabs-bar").is_none(),
            "settled-closed inspector must unmount context content after deadline"
        );
        check_phase(
            "inspector close",
            &close_samples,
            open_slot_w,
            open_bubble_right,
            open_composer_right,
        );

        // 3. Reopen right inspector from settled closed.
        click(&mut rt, "topbar-inspector-toggle");
        let mut reopen_samples = Vec::with_capacity(90);
        for _ in 0..90 {
            step(&mut rt, &mut clock);
            reopen_samples.push(sample(&rt));
        }
        check_phase(
            "inspector reopen",
            &reopen_samples,
            open_slot_w,
            open_bubble_right,
            open_composer_right,
        );

        // 4. Verify motion_gate settles cleanly with no lingering wakes on inspector toggle.
        let mut run = Run::new(boot_chat_demo_runtime(), 60.0);
        run.idle(0.1);
        run.step();
        run.act("open right inspector", |rt| {
            click(rt, "topbar-inspector-toggle");
        });
        run.play(0.9);
        run.act("close right inspector", |rt| {
            click(rt, "topbar-inspector-toggle");
        });
        run.play(0.9);
        run.quiet();
        run.play(0.25);
        let findings = run.finish();
        let bad: Vec<_> = findings
            .iter()
            .filter(|f| matches!(f.kind, "never-settles" | "wakes-after-end"))
            .collect();
        assert!(
            bad.is_empty(),
            "right inspector open/close should settle cleanly without lingering wakes: {bad:?}"
        );
    }

    #[test]
    fn activity_group_note_step_and_raw_json_animate_without_pinch_or_teleport() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 1100.0;
        s.desktop_settings.theme = ThemePreference::Dark;
        s.desktop_settings.reduce_motion = false;
        s.workspaces.push(state::WorkspaceRecord {
            id: "ws-anim".to_string(),
            name: "Anim".to_string(),
            path: "/tmp/anim".to_string(),
            ..Default::default()
        });
        s.active_workspace_id = Some("ws-anim".to_string());
        s.workspace_socket_by_id
            .insert("ws-anim".to_string(), ws::WsConnectionState::Connected);
        s.threads.push(state::ThreadRecord {
            id: "th-anim".to_string(),
            title: "Animation test".to_string(),
            workspace_id: "ws-anim".to_string(),
            ..Default::default()
        });
        s.nav = router::NavigationHistory::new(router::NavigationSnapshot {
            active_thread_id: Some("th-anim".to_string()),
            ..Default::default()
        });
        let mut rt_state = state::ThreadRuntime {
            hydrated: true,
            ..Default::default()
        };
        rt_state.feed.push(demo_reasoning(
            "r-anim",
            &"Checking transition springs carefully.\n\n".repeat(12),
            1_700_000_001_000,
        ));
        rt_state.feed.push(demo_tool(
            "t-anim",
            "bash",
            state::ToolRunStatus::Completed,
            serde_json::json!({ "command": "cargo test --workspace" }),
            Some(serde_json::json!({ "exitCode": 0, "stdout": "ok\n".repeat(20) })),
            1_700_000_002_000,
        ));
        rt_state.sync_item_revs();
        s.thread_runtime_by_id
            .insert("th-anim".to_string(), rt_state);

        let rt = Runtime::new(s, root_view, (1100.0, 820.0), Env::new(true, 2.0));
        let mut run = Run::new(rt, 60.0);
        run.idle(0.1);
        run.step();

        // 1. Open activity group and verify smooth physical height fold with constant full width
        //    (zero horizontal pinch).
        let closed_card_h = run
            .rt
            .presented("group:activity-r-anim")
            .expect("group:activity-r-anim mounted")
            .0[3];
        run.act("open activity group", |rt| {
            rt.update(|s, _| {
                s.chat_ui
                    .expanded_activity_groups
                    .insert("activity-r-anim".to_string(), true);
            });
        });
        let mut group_open_hs = Vec::new();
        let mut group_open_ws = Vec::new();
        for _ in 0..35 {
            run.step();
            if let Some((r, _)) = run.rt.presented("group:activity-r-anim") {
                group_open_ws.push(r[2]);
                group_open_hs.push(r[3]);
            }
        }
        let open_card_h = *group_open_hs.last().expect("group:activity-r-anim open");
        let full_w = *group_open_ws.last().expect("group:activity-r-anim width");
        assert!(
            group_open_hs
                .iter()
                .any(|&h| h > closed_card_h + 2.0 && h < open_card_h - 2.0),
            "activity group must physically fold height open: closed={closed_card_h} open={open_card_h} samples={group_open_hs:?}"
        );
        for &w in &group_open_ws {
            assert!(
                (w - full_w).abs() < 1.5,
                "activity group must not pinch horizontally on open: got {w}, full {full_w}"
            );
        }

        // 2. Open TraceNote (`r-anim`) and verify its fold_glide cell expands & collapses smoothly
        //    while keeping full width and moving the sibling step smoothly without jumping.
        let closed_note_h = run
            .rt
            .presented("activity-r-anim:node:0")
            .expect("note cell mounted")
            .0[3];
        run.act("open reasoning note", |rt| {
            rt.update(|s, _| s.chat_ui.toggle_reasoning("r-anim", false));
        });
        let mut note_open_hs = Vec::new();
        for _ in 0..35 {
            run.step();
            if let Some((r, _)) = run.rt.presented("activity-r-anim:node:0") {
                assert!(
                    (r[2] - full_w).abs() < 1.5,
                    "note cell must stay full width on open: got {} vs {full_w}",
                    r[2]
                );
                note_open_hs.push(r[3]);
            }
        }
        let open_note_h = *note_open_hs.last().expect("note cell open");
        assert!(
            note_open_hs
                .iter()
                .any(|&h| h > closed_note_h + 4.0 && h < open_note_h - 4.0),
            "TraceNote cell must smoothly fold height open: closed={closed_note_h} open={open_note_h} samples={note_open_hs:?}"
        );
        run.act("close reasoning note", |rt| {
            rt.update(|s, _| s.chat_ui.toggle_reasoning("r-anim", true));
        });
        let mut note_close_hs = Vec::new();
        for _ in 0..35 {
            run.step();
            if let Some((r, _)) = run.rt.presented("activity-r-anim:node:0") {
                assert!(
                    (r[2] - full_w).abs() < 1.5,
                    "note cell must stay full width on close: got {} vs {full_w}",
                    r[2]
                );
                note_close_hs.push(r[3]);
            }
        }
        assert!(
            note_close_hs
                .iter()
                .any(|&h| h < open_note_h - 4.0 && h > closed_note_h + 4.0),
            "TraceNote cell must smoothly fold height closed: closed={closed_note_h} open={open_note_h} samples={note_close_hs:?}"
        );
        assert!(run.rt.presented("note-body").is_none());

        // 3. Open TraceStep (`t-anim`) and Raw payload JSON; verify distinct keys, full width,
        //    and smooth physical height fold on both open and close.
        let closed_step_h = run
            .rt
            .presented("activity-r-anim:node:1")
            .expect("step cell mounted")
            .0[3];
        run.act("open tool step", |rt| {
            rt.update(|s, _| s.chat_ui.toggle_tool("t-anim", false));
        });
        let mut step_open_hs = Vec::new();
        for _ in 0..35 {
            run.step();
            if let Some((r, _)) = run.rt.presented("activity-r-anim:node:1") {
                assert!(
                    (r[2] - full_w).abs() < 1.5,
                    "step cell must stay full width on open: got {} vs {full_w}",
                    r[2]
                );
                step_open_hs.push(r[3]);
            }
        }
        let open_step_h = *step_open_hs.last().expect("step cell open");
        assert!(
            step_open_hs
                .iter()
                .any(|&h| h > closed_step_h + 4.0 && h < open_step_h - 4.0),
            "TraceStep cell must smoothly fold height open: closed={closed_step_h} open={open_step_h} samples={step_open_hs:?}"
        );
        assert!(run.rt.presented("raw-toggle:t-anim").is_some());
        run.act("open raw json", |rt| {
            rt.update(|s, _| {
                s.chat_ui.expanded_raw_io.insert("t-anim".to_string());
            });
        });
        let mut raw_open_hs = Vec::new();
        for _ in 0..35 {
            run.step();
            if let Some((r, _)) = run.rt.presented("activity-r-anim:node:1") {
                assert!(
                    (r[2] - full_w).abs() < 1.5,
                    "step cell must not pinch horizontally while opening raw json: got {} vs {full_w}",
                    r[2]
                );
                raw_open_hs.push(r[3]);
            }
        }
        assert!(
            run.rt.presented("raw-hide:t-anim").is_some(),
            "open raw payload header must host distinct raw-hide key"
        );
        assert!(run.rt.presented("raw-toggle:t-anim").is_none());
        let open_raw_step_h = *raw_open_hs.last().expect("step cell with raw json open");
        assert!(
            raw_open_hs
                .iter()
                .any(|&h| h > open_step_h + 4.0 && h < open_raw_step_h - 4.0),
            "Raw payload JSON must smoothly fold step height open: before={open_step_h} open={open_raw_step_h} samples={raw_open_hs:?}"
        );
        run.act("close raw json", |rt| {
            rt.update(|s, _| {
                s.chat_ui.expanded_raw_io.remove("t-anim");
            });
        });
        let mut raw_close_hs = Vec::new();
        for _ in 0..35 {
            run.step();
            if let Some((r, _)) = run.rt.presented("activity-r-anim:node:1") {
                assert!(
                    (r[2] - full_w).abs() < 1.5,
                    "step cell must not pinch horizontally while closing raw json: got {} vs {full_w}",
                    r[2]
                );
                raw_close_hs.push(r[3]);
            }
        }
        assert!(
            raw_close_hs
                .iter()
                .any(|&h| h < open_raw_step_h - 4.0 && h > open_step_h + 4.0),
            "Raw payload JSON must smoothly fold step height closed: before={open_step_h} open={open_raw_step_h} samples={raw_close_hs:?}"
        );
        assert!(run.rt.presented("raw-payload-wrap:t-anim").is_none());
        assert!(run.rt.presented("raw-toggle:t-anim").is_some());

        // 4. Close activity group and verify smooth height collapse with zero pinch.
        let before_close_card_h = run
            .rt
            .presented("group:activity-r-anim")
            .expect("group:activity-r-anim open before close")
            .0[3];
        run.act("close activity group", |rt| {
            rt.update(|s, _| {
                s.chat_ui
                    .expanded_activity_groups
                    .insert("activity-r-anim".to_string(), false);
            });
        });
        let mut group_close_hs = Vec::new();
        for _ in 0..35 {
            run.step();
            if let Some((r, _)) = run.rt.presented("group:activity-r-anim") {
                assert!(
                    (r[2] - full_w).abs() < 1.5,
                    "activity group must not pinch horizontally on close: got {} vs {full_w}",
                    r[2]
                );
                group_close_hs.push(r[3]);
            }
        }
        assert!(
            group_close_hs
                .iter()
                .any(|&h| h < before_close_card_h - 4.0 && h > closed_card_h + 4.0),
            "activity group must smoothly fold height closed: closed={closed_card_h} open={before_close_card_h} samples={group_close_hs:?}"
        );
        assert!(run.rt.presented("group-body:activity-r-anim").is_none());

        run.quiet();
        run.play(0.25);
        let findings = run.finish();
        let bad: Vec<_> = findings
            .iter()
            .filter(|f| matches!(f.kind, "never-settles" | "wakes-after-end"))
            .collect();
        assert!(
            bad.is_empty(),
            "activity/note/step/raw disclosures must settle cleanly: {bad:?}"
        );
    }

    #[test]
    fn command_palette_and_search_overlay_animate_open_and_close_cleanly() {
        let rt = boot_desktop_runtime(ThemePreference::Dark);
        let mut run = Run::new(rt, 60.0);
        run.idle(0.1);
        run.step();

        for (label, card_key, open_label, close_label, open_fn, close_fn) in [
            (
                "command palette",
                "command-palette-card",
                "open command palette",
                "close command palette",
                (|s: &mut AppState| {
                    s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(true)))
                }) as fn(&mut AppState),
                (|s: &mut AppState| {
                    s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(false)))
                }) as fn(&mut AppState),
            ),
            (
                "search overlay",
                "sidebar-search-overlay-card",
                "open search overlay",
                "close search overlay",
                |s: &mut AppState| s.shell_ui.search_overlay_open = true,
                |s: &mut AppState| s.shell_ui.search_overlay_open = false,
            ),
        ] {
            run.act(open_label, |rt| {
                rt.update(|s, _| open_fn(s));
            });
            let mut open_samples = Vec::new();
            for _ in 0..40 {
                run.step();
                if let Some((r, op)) = run.rt.presented(card_key) {
                    open_samples.push((r, op));
                }
            }
            let settled_w = open_samples
                .last()
                .unwrap_or_else(|| panic!("{label}: {card_key} missing"))
                .0[2];
            assert!(
                open_samples
                    .iter()
                    .any(|(r, op)| r[2] < settled_w - 2.0 && *op > 0.05 && *op < 0.95),
                "{label} must animate scale + opacity on open: settled_w={settled_w} samples={open_samples:?}"
            );

            run.act(close_label, |rt| {
                rt.update(|s, _| close_fn(s));
            });
            let mut close_samples = Vec::new();
            for _ in 0..30 {
                run.step();
                if let Some((r, op)) = run.rt.presented(card_key) {
                    close_samples.push((r, op));
                }
            }
            assert!(
                close_samples.iter().any(|(_, op)| *op > 0.05 && *op < 0.95),
                "{label} must animate opacity smoothly on close: {close_samples:?}"
            );
            assert!(
                run.rt.presented(card_key).is_none(),
                "{label} must finish closing and unmount"
            );
        }

        run.quiet();
        run.play(0.25);
        let findings = run.finish();
        let bad: Vec<_> = findings
            .iter()
            .filter(|f| matches!(f.kind, "never-settles" | "wakes-after-end"))
            .collect();
        assert!(
            bad.is_empty(),
            "command palette and search overlay must settle cleanly: {bad:?}"
        );
    }

    #[test]
    fn reduce_motion_disables_spatial_travel_and_scale_on_open_and_close() {
        let mut rt = boot_chat_demo_runtime();
        rt.update(|s, _| s.desktop_settings.reduce_motion = true);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }

        // 1. Model picker popover: constant width & position (no scale/offset), pure opacity fade.
        let (btn, _) = rt
            .presented("composer-model-picker-button")
            .expect("model picker trigger");
        rt.pointer_move(btn[0] + btn[2] * 0.5, btn[1] + btn[3] * 0.5);
        rt.pointer_down(btn[0] + btn[2] * 0.5, btn[1] + btn[3] * 0.5);
        rt.pointer_up(btn[0] + btn[2] * 0.5, btn[1] + btn[3] * 0.5);
        let mut pop_rects = Vec::new();
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
            if let Some((r, _)) = rt.presented("composer-model-picker-content") {
                pop_rects.push(r);
            }
        }
        let ref_rect = *pop_rects.last().expect("popover mounted");
        for r in &pop_rects {
            for axis in 0..4 {
                assert!(
                    (r[axis] - ref_rect[axis]).abs() < 0.5,
                    "Reduce Motion popover must not scale or travel: {r:?} vs {ref_rect:?}"
                );
            }
        }
        rt.update(|s, _| {
            let _ = s
                .chat_ui
                .model_combobox
                .step(rune_kit::ComboboxEvent::Close);
        });
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
            if let Some((r, _)) = rt.presented("composer-model-picker-content") {
                for axis in 0..4 {
                    assert!(
                        (r[axis] - ref_rect[axis]).abs() < 0.5,
                        "Reduce Motion popover close must not scale or travel: {r:?} vs {ref_rect:?}"
                    );
                }
            }
        }
        assert!(rt.presented("composer-model-picker-content").is_none());

        // 2. Command palette: constant width & position on open and close under Reduce Motion.
        rt.update(|s, _| s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(true))));
        let mut pal_rects = Vec::new();
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
            if let Some((r, _)) = rt.presented("command-palette-card") {
                pal_rects.push(r);
            }
        }
        let pal_ref = *pal_rects.last().expect("palette card mounted");
        for r in &pal_rects {
            for axis in 0..4 {
                assert!(
                    (r[axis] - pal_ref[axis]).abs() < 0.5,
                    "Reduce Motion palette must not scale or travel: {r:?} vs {pal_ref:?}"
                );
            }
        }
        rt.update(|s, _| s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(false))));
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
            if let Some((r, _)) = rt.presented("command-palette-card") {
                for axis in 0..4 {
                    assert!(
                        (r[axis] - pal_ref[axis]).abs() < 0.5,
                        "Reduce Motion palette close must not scale or travel: {r:?} vs {pal_ref:?}"
                    );
                }
            }
        }
        assert!(rt.presented("command-palette-card").is_none());
    }

    #[test]
    fn animations_stay_within_bounds_and_avoid_intersections() {
        let click = |rt: &mut Runtime<AppState>, x: f32, y: f32| {
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        };

        // 1. Sidebar reopen stays at full height & width (no vertical center-shrink) and
        //    `main-row` never snaps width in a single frame.
        {
            let rt = boot_chat_demo_runtime();
            let mut run = Run::new(rt, 60.0);
            let mut clock = 0.0_f64;
            let tick = |run: &mut Run<AppState>, clock: &mut f64| {
                *clock += 1.0 / 60.0;
                let now = *clock;
                run.rt.update_if(|s, tx| poll_app(s, now, tx));
                run.step();
            };
            for _ in 0..5 {
                tick(&mut run, &mut clock);
            }
            run.act("close sidebar", |rt| {
                rt.update(|s, _| s.sidebar.set_open(false))
            });
            for _ in 0..90 {
                tick(&mut run, &mut clock);
            }
            assert!(run.rt.presented("pane-content").is_none());
            run.act("reopen sidebar", |rt| {
                rt.update(|s, _| s.sidebar.set_open(true))
            });
            for i in 0..45 {
                tick(&mut run, &mut clock);
                if let Some((slot, _)) = run.rt.presented("sidebar-pane")
                    && let Some((content, _)) = run.rt.presented("pane-content")
                {
                    assert!(
                        content[1].abs() < 0.5 && (content[3] - slot[3]).abs() < 0.5,
                        "sidebar reopen f{i}: pane-content must keep full height: slot={slot:?} content={content:?}"
                    );
                    assert!(
                        ((content[0] + content[2]) - slot[2]).abs() < 0.5,
                        "sidebar reopen f{i}: pane-content trailing edge must track slot: slot={slot:?} content={content:?}"
                    );
                }
            }
            let findings = run.finish();
            let main_row_jumps: Vec<_> = findings
                .iter()
                .filter(|f| f.kind == "jump" && f.element.ends_with("main-row"))
                .collect();
            assert!(
                main_row_jumps.is_empty(),
                "main-row must not snap width during sidebar toggle: {main_row_jumps:?}"
            );
        }

        // 2. Narrow left & right drawers animate smoothly on close at full opacity until the final
        //    sliver, and clicking outside dismisses the modal drawer cleanly.
        {
            let mut s = AppState {
                scene_mode: true,
                ..Default::default()
            };
            s.onboarding.completed = true;
            s.desktop_settings.reduce_motion = false;
            s.shell_ui.viewport_width = 700.0;
            scene_chat_demo(&mut s);
            let mut rt = Runtime::new(s, root_view, (700.0, 820.0), Env::new(true, 1.0));
            for _ in 0..5 {
                rt.frame(1.0 / 60.0);
            }
            rt.update(|s, _| s.shell_ui.left_overlay_open = true);
            for _ in 0..35 {
                rt.frame(1.0 / 60.0);
            }
            assert!(rt.presented("adaptive-left-drawer-panel").is_some());
            click(&mut rt, 600.0, 400.0);
            let mut saw_mid_left_close = false;
            for _ in 0..40 {
                rt.frame(1.0 / 60.0);
                if let Some((r, op)) = rt.presented("adaptive-left-drawer-panel")
                    && r[0] < -10.0
                    && r[0] > -260.0
                {
                    saw_mid_left_close = true;
                    assert!(
                        op >= 0.99,
                        "closing left drawer must stay opaque while sliding: rect={r:?} op={op}"
                    );
                }
            }
            assert!(!rt.state.shell_ui.left_overlay_open);
            assert!(saw_mid_left_close, "left drawer must animate closing");
            assert!(rt.presented("adaptive-left-drawer-panel").is_none());

            rt.update(|s, _| s.shell_ui.right_overlay_open = true);
            for _ in 0..35 {
                rt.frame(1.0 / 60.0);
            }
            assert!(rt.presented("adaptive-right-drawer-panel").is_some());
            click(&mut rt, 100.0, 400.0);
            let mut saw_mid_right_close = false;
            for _ in 0..40 {
                rt.frame(1.0 / 60.0);
                if let Some((r, op)) = rt.presented("adaptive-right-drawer-panel")
                    && r[0] > 410.0
                    && r[0] < 680.0
                {
                    saw_mid_right_close = true;
                    assert!(
                        op >= 0.99,
                        "closing right drawer must stay opaque while sliding: rect={r:?} op={op}"
                    );
                }
            }
            assert!(!rt.state.shell_ui.right_overlay_open);
            assert!(saw_mid_right_close, "right drawer must animate closing");
            assert!(rt.presented("adaptive-right-drawer-panel").is_none());
        }

        // 3. Point-anchored context menu + submenu never scale around (0, 0) or flip/teleport
        //    mid-flight, and clicking outside dismisses cleanly.
        {
            let rt = boot_chat_demo_runtime();
            let mut run = Run::new(rt, 60.0);
            for _ in 0..5 {
                run.step();
            }
            run.act("open point context menu", |rt| {
                rt.update(|s, _| {
                    s.shell_ui.context_menu_thread_id = Some("th-demo".into());
                    s.shell_ui.context_menu_point = Some(rune::PointerPress { x: 800.0, y: 500.0 });
                    s.shell_ui.context_menu_anchor_key = None;
                });
            });
            for i in 0..25 {
                run.step();
                if let Some((r, _)) = run.rt.presented("thread-ctx-th-demo") {
                    assert!(
                        (r[0] - 800.0).abs() < 12.0 && r[1] < 200.0,
                        "context menu f{i} must stay anchored without teleporting: {r:?}"
                    );
                }
            }
            run.act("open projects submenu", |rt| {
                rt.update(|s, _| {
                    s.shell_ui.thread_menu_panel = views::shell::state::ThreadMenuPanel::Projects;
                });
            });
            for _ in 0..20 {
                run.step();
            }
            assert!(run.rt.presented("thread-project-submenu-th-demo").is_some());
            run.act("dismiss context menu via outside click", |rt| {
                click(rt, 100.0, 100.0);
            });
            for i in 0..25 {
                run.step();
                if let Some((r, _)) = run.rt.presented("thread-ctx-th-demo") {
                    assert!(
                        (r[0] - 800.0).abs() < 12.0 && r[1] < 200.0,
                        "closing context menu f{i} must stay anchored without teleporting: {r:?}"
                    );
                }
            }
            assert!(run.rt.state.shell_ui.context_menu_thread_id.is_none());
            assert!(run.rt.presented("thread-ctx-th-demo").is_none());
            assert!(run.rt.presented("thread-project-submenu-th-demo").is_none());
            let findings = run.finish();
            let jerks: Vec<_> = findings
                .iter()
                .filter(|f| f.kind == "jerk" && f.element.contains("thread-ctx"))
                .collect();
            assert!(
                jerks.is_empty(),
                "context menu must not jerk/teleport: {jerks:?}"
            );
        }

        // 4. Reasoning effort slider thumb & fill stay strictly inside track bounds in both
        //    directions (Low -> High -> Low), and segmented control indicator stays inside groove.
        {
            let mut rt = boot_chat_demo_runtime();
            rt.update(|s, _| {
                if let Some(tr) = s.threads.iter_mut().find(|t| t.id == "th-demo") {
                    tr.reasoning_effort = Some("low".into());
                }
                let k = s.composer_key();
                s.composer_drafts.entry(k).or_default().reasoning_effort =
                    Some(state::ReasoningEffortValue::Low);
                s.chat_ui.reasoning_open = true;
            });
            for _ in 0..35 {
                rt.frame(1.0 / 60.0);
            }
            let (track, _) = rt
                .presented("composer-reasoning-track")
                .expect("slider track");
            for (raw, val) in [
                ("high", state::ReasoningEffortValue::High),
                ("low", state::ReasoningEffortValue::Low),
            ] {
                rt.update(|s, _| {
                    if let Some(tr) = s.threads.iter_mut().find(|t| t.id == "th-demo") {
                        tr.reasoning_effort = Some(raw.into());
                    }
                    let k = s.composer_key();
                    s.composer_drafts.entry(k).or_default().reasoning_effort = Some(val);
                });
                for _ in 0..40 {
                    rt.frame(1.0 / 60.0);
                    let (thumb, _) = rt.presented("composer-reasoning-thumb").unwrap();
                    let (fill, _) = rt.presented("composer-reasoning-fill").unwrap();
                    assert!(
                        thumb[0] >= track[0] - 0.5
                            && thumb[0] + thumb[2] <= track[0] + track[2] + 0.5,
                        "slider thumb overshot track ({raw}): thumb={thumb:?} track={track:?}"
                    );
                    assert!(
                        fill[0] >= track[0] - 0.5 && fill[0] + fill[2] <= track[0] + track[2] + 0.5,
                        "slider fill overshot track ({raw}): fill={fill:?} track={track:?}"
                    );
                }
            }
            rt.update(|s, tx| {
                s.chat_ui.reasoning_open = false;
                s.desktop_settings.accent_palette = AccentPalette::BurntOrange;
                s.dispatch_tx(
                    Action::Navigate(NavAction::OpenSettings(Some(
                        router::SettingsPageId::Desktop,
                    ))),
                    tx,
                );
            });
            for _ in 0..25 {
                rt.frame(1.0 / 60.0);
            }
            let accent_groove = rt
                .instances
                .iter()
                .map(|i| i.rect)
                .filter(|r| (r[3] - 30.0).abs() < 0.5 && r[2] > 300.0 && r[2] < 500.0)
                .min_by(|a, b| a[1].total_cmp(&b[1]))
                .expect("accent segmented groove");
            rt.update(|s, _| s.desktop_settings.accent_palette = AccentPalette::KhakiSand);
            for _ in 0..40 {
                rt.frame(1.0 / 60.0);
                for inst in &rt.instances {
                    if (inst.rect[1] - (accent_groove[1] + 3.0)).abs() < 1.0
                        && (inst.rect[3] - 24.0).abs() < 0.5
                    {
                        assert!(
                            inst.rect[0] >= accent_groove[0] + 2.5
                                && inst.rect[0] + inst.rect[2]
                                    <= accent_groove[0] + accent_groove[2] - 2.5,
                            "segmented indicator overshot groove: ind={:?} groove={accent_groove:?}",
                            inst.rect
                        );
                    }
                }
            }
        }

        // 5. Banners stay flush with their top seam, composer send/stop never overlap, and
        //    side-tab switches + narrow agent-run-viewer have zero ink-overlap.
        {
            let rt = boot_chat_demo_runtime();
            let mut run = Run::new(rt, 60.0);
            for _ in 0..5 {
                run.step();
            }
            let stack_y = run.rt.presented("primary-content-stack").unwrap().0[1];
            run.act("show top banner", |rt| {
                rt.update(|s, _| {
                    s.updater.status = "downloading".into();
                    s.updater.available_version = Some("2.0.0".into());
                });
            });
            for _ in 0..20 {
                run.step();
                if let Some((r, _)) = run.rt.presented("primary-top-banners") {
                    assert!(
                        r[1] >= stack_y - 0.1,
                        "top banner must not overlap toolbar above: banner={r:?} stack_y={stack_y}"
                    );
                }
            }
            run.act("start streaming", |rt| {
                rt.update(|s, _| {
                    s.thread_runtime_by_id.get_mut("th-demo").unwrap().streaming = true;
                });
            });
            for _ in 0..15 {
                run.step();
                assert!(
                    run.rt.presented("composer-send-btn").is_none(),
                    "send button must not overlap stop button when streaming starts"
                );
            }
            run.act("open side tabs and switch", |rt| {
                rt.update(|s, _| {
                    views::shell::side_tabs::open_files_tab(s);
                    views::shell::side_tabs::open_context_tab(s);
                });
            });
            for _ in 0..80 {
                run.step();
            }
            run.act("switch side tab to files", |rt| {
                rt.update(|s, _| views::shell::side_tabs::open_files_tab(s));
            });
            for _ in 0..25 {
                run.step();
            }
            let findings = run.finish();
            let overlaps: Vec<_> = findings
                .iter()
                .filter(|f| f.kind == "ink-overlap")
                .collect();
            assert!(
                overlaps.is_empty(),
                "banner / send-stop / side-tab switch must have zero ink-overlap: {overlaps:?}"
            );
        }

        // 6. Narrow agent-run-viewer stays opaque while sliding and dismisses on outside click;
        //    command palette & search overlay also dismiss cleanly on outside click.
        {
            let mut s = AppState {
                scene_mode: true,
                ..Default::default()
            };
            s.onboarding.completed = true;
            s.desktop_settings.reduce_motion = false;
            s.shell_ui.viewport_width = 760.0;
            scene_chat_demo(&mut s);
            let rt = Runtime::new(s, root_view, (760.0, 820.0), Env::new(true, 1.0));
            let mut run = Run::new(rt, 60.0);
            for _ in 0..5 {
                run.step();
            }
            run.act("open narrow agent viewer", |rt| {
                rt.update(|s, _| {
                    s.agent_viewer = Some(state::AgentViewerState {
                        thread_id: "th-demo".into(),
                        agent_id: "ag-1".into(),
                        title: "Subagent".into(),
                    });
                });
            });
            for _ in 0..35 {
                run.step();
                if let Some((r, op)) = run.rt.presented("agent-run-viewer") {
                    assert!(
                        op >= 0.99,
                        "narrow agent viewer must stay opaque while opening: rect={r:?} op={op}"
                    );
                }
            }
            run.act("dismiss narrow agent viewer via outside click", |rt| {
                click(rt, 50.0, 400.0);
            });
            for _ in 0..35 {
                run.step();
            }
            assert!(run.rt.state.agent_viewer.is_none());
            assert!(run.rt.presented("agent-run-viewer").is_none());
            let findings = run.finish();
            let overlaps: Vec<_> = findings
                .iter()
                .filter(|f| f.kind == "ink-overlap")
                .collect();
            assert!(
                overlaps.is_empty(),
                "narrow agent viewer must not smear translucent ink over chat: {overlaps:?}"
            );

            let mut rt_pal = boot_chat_demo_runtime();
            for _ in 0..5 {
                rt_pal.frame(1.0 / 60.0);
            }
            rt_pal
                .update(|s, _| s.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(true))));
            for _ in 0..35 {
                rt_pal.frame(1.0 / 60.0);
            }
            click(&mut rt_pal, 20.0, 20.0);
            for _ in 0..35 {
                rt_pal.frame(1.0 / 60.0);
            }
            assert!(!rt_pal.state.command_palette_open);
            assert!(rt_pal.presented("command-palette-card").is_none());
        }

        // 7. Activity group close with a trailing assistant message keeps the body visible under
        //    its shrinking fold clip without overlapping the reply below.
        {
            let mut s = AppState {
                scene_mode: true,
                ..Default::default()
            };
            s.onboarding.completed = true;
            s.shell_ui.viewport_width = 1100.0;
            s.desktop_settings.reduce_motion = false;
            s.workspaces.push(state::WorkspaceRecord {
                id: "ws-anim".into(),
                name: "Anim".into(),
                path: "/tmp/anim".into(),
                ..Default::default()
            });
            s.active_workspace_id = Some("ws-anim".into());
            s.workspace_socket_by_id
                .insert("ws-anim".into(), ws::WsConnectionState::Connected);
            s.threads.push(state::ThreadRecord {
                id: "th-anim".into(),
                title: "Anim".into(),
                workspace_id: "ws-anim".into(),
                ..Default::default()
            });
            s.nav = router::NavigationHistory::new(router::NavigationSnapshot {
                active_thread_id: Some("th-anim".into()),
                ..Default::default()
            });
            let mut rt_state = state::ThreadRuntime {
                hydrated: true,
                ..Default::default()
            };
            rt_state.feed.push(demo_reasoning(
                "r-anim",
                &"Checking fold clipping carefully.\n\n".repeat(10),
                1_700_000_001_000,
            ));
            rt_state.feed.push(demo_text(
                "a-anim",
                state::FeedMessageRole::Assistant,
                "Done checking the fold.",
                1_700_000_002_000,
            ));
            rt_state.sync_item_revs();
            s.thread_runtime_by_id.insert("th-anim".into(), rt_state);
            s.chat_ui
                .expanded_activity_groups
                .insert("activity-r-anim".into(), true);
            s.chat_ui.toggle_reasoning("r-anim", false);
            let rt = Runtime::new(s, root_view, (1100.0, 820.0), Env::new(true, 1.0));
            let mut run = Run::new(rt, 60.0);
            for _ in 0..5 {
                run.step();
            }
            assert!(
                run.rt.presented("group-body:activity-r-anim").is_some(),
                "activity group body should be mounted before close"
            );
            run.act("close activity group", |rt| {
                rt.update(|s, _| {
                    s.chat_ui
                        .expanded_activity_groups
                        .insert("activity-r-anim".into(), false);
                });
            });
            let mut saw_body_during_close = false;
            for _ in 0..35 {
                run.step();
                if let Some((_, op)) = run.rt.presented("group-body:activity-r-anim")
                    && op >= 0.99
                {
                    saw_body_during_close = true;
                }
            }
            assert!(
                saw_body_during_close,
                "closing activity group body must stay rendered under its fold clip instead of going blank"
            );
            assert!(run.rt.presented("group-body:activity-r-anim").is_none());
            run.quiet();
            run.play(0.2);
            let findings = run.finish();
            let bad: Vec<_> = findings
                .iter()
                .filter(|f| matches!(f.kind, "ink-overlap" | "never-settles" | "wakes-after-end"))
                .collect();
            assert!(
                bad.is_empty(),
                "closing activity group must not overlap trailing reply or linger: {bad:?}"
            );
        }

        // 8. Inspector macOS toolbar-inspector-reserve glides in lockstep with inspector-pane.
        {
            let mut rt = boot_chat_demo_runtime();
            let mut insets = rune::ChromeInsets::default();
            insets.leading = 76.0;
            insets.trailing = 0.0;
            insets.height = 40.0;
            rt.set_titlebar_inset(76.0);
            rt.set_chrome_insets(insets);
            for _ in 0..5 {
                rt.frame(1.0 / 60.0);
            }
            rt.update(|s, _| s.context_sidebar.set_open(true));
            let mut saw_mid_reserve = false;
            for _ in 0..40 {
                rt.frame(1.0 / 60.0);
                let (insp, _) = rt.presented("inspector-pane").unwrap();
                let (res, _) = rt.presented("toolbar-inspector-reserve").unwrap();
                let (bounds, _) = rt.presented("toolbar-title-bounds").unwrap();
                if res[2] > 20.0 && res[2] < 280.0 {
                    saw_mid_reserve = true;
                }
                let p = (insp[2] / 340.0).clamp(0.0, 1.0);
                let expected_bounds_r = 1280.0 - 40.0 - p * 300.0;
                assert!(
                    bounds[0] + bounds[2] <= insp[0] + 0.5
                        && ((bounds[0] + bounds[2]) - expected_bounds_r).abs() < 1.5,
                    "toolbar-title-bounds must stay clear of and locked to inspector-pane: bounds={bounds:?} insp={insp:?} expected_r={expected_bounds_r}"
                );
            }
            assert!(
                saw_mid_reserve,
                "toolbar-inspector-reserve must animate width instead of snapping"
            );
        }

        // 9. Settings disclosures (providers & legacy memory) and usage/tool-access tab switches
        //    produce zero ink-overlap.
        {
            let mut rt = boot_chat_demo_runtime();
            rt.update(|s, tx| {
                s.dispatch_tx(
                    Action::Navigate(NavAction::OpenSettings(Some(router::SettingsPageId::Usage))),
                    tx,
                );
            });
            for _ in 0..15 {
                rt.frame(1.0 / 60.0);
            }
            let mut run = Run::new(rt, 60.0);
            run.act("switch usage tab", |rt| {
                rt.update(|s, _| {
                    s.settings_ui.usage_tab = views::settings::state::UsageViewTab::Models;
                });
            });
            for _ in 0..25 {
                run.step();
            }
            run.act("switch usage tab back", |rt| {
                rt.update(|s, _| {
                    s.settings_ui.usage_tab = views::settings::state::UsageViewTab::Overview;
                });
            });
            for _ in 0..25 {
                run.step();
            }
            let findings = run.finish();
            let overlaps: Vec<_> = findings
                .iter()
                .filter(|f| f.kind == "ink-overlap")
                .collect();
            assert!(
                overlaps.is_empty(),
                "settings usage tab switches must have zero ink-overlap: {overlaps:?}"
            );
        }
    }
}

#[cfg(test)]
mod paint_keep_scroll_tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    /// `chat-demo` plus turns whose failed commands open with an error row (alert icon and
    /// wrapped text), the shape that put resting icons off the scroll's pixel phase.
    fn failed_turns_state() -> AppState {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 1100.0;
        s.desktop_settings.reduce_motion = false;
        scene_chat_demo(&mut s);
        let rt = s.thread_runtime_by_id.get_mut("th-demo").unwrap();
        for turn in 0..3 {
            let base = 1_700_000_100_000 + turn as i64 * 100_000;
            rt.feed.push(demo_text(
                &format!("u-{turn}"),
                state::FeedMessageRole::User,
                "Run the checks and fix what fails.",
                base,
            ));
            rt.feed.push(demo_reasoning(
                &format!("r-{turn}"),
                "Running the suite first, then reading the failure output to find the broken module.",
                base + 1_000,
            ));
            for c in 0..3 {
                let mut tool = demo_tool(
                    &format!("tool-{turn}-{c}"),
                    "bash",
                    state::ToolRunStatus::Failed,
                    json!({ "command": format!("cargo test -p crate{c} --lib") }),
                    Some(json!({ "exitCode": 101, "stdout": "test a ... FAILED" })),
                    base + 2_000 + c as i64 * 1_000,
                );
                if let state::FeedItem::Tool { error, .. } = &mut tool {
                    *error = Some(format!(
                        "Command failed with exit code 101: thread 'main' panicked at src/lib.rs:{c}2:5: assertion failed, left and right differ in turn {turn}"
                    ));
                }
                rt.feed.push(tool);
            }
            rt.feed.push(demo_text(
                &format!("a-{turn}"),
                state::FeedMessageRole::Assistant,
                "Fixed the parser; the suite passes now. This reply runs long enough to wrap across lines in the feed.",
                base + 20_000,
            ));
        }
        rt.sync_item_revs();
        s
    }

    /// Wheel-scrolling the feed by amounts off the device-pixel grid must not let Rune's
    /// scroll-shifted paint reuse copy anything a fresh paint would draw differently (debug
    /// builds log each case as `rune: paint keep (scroll): … would have copied what differs`).
    #[test]
    fn fractional_feed_scroll_copies_match_fresh_paint() {
        for (scale, step) in [(1.0f32, 0.7f32), (2.0, 13.3)] {
            let mut rt = Runtime::new(
                failed_turns_state(),
                root_view,
                (1100.0, 700.0),
                Env::new(true, scale),
            );
            for _ in 0..60 {
                rt.frame(1.0 / 60.0);
            }
            for i in 0..200 {
                let dy = if i < 100 { step } else { -step };
                rt.wheel(700.0, 350.0, dy);
                rt.frame(1.0 / 60.0);
            }
            assert_eq!(
                rt.paint_keep_mismatches(),
                0,
                "scale {scale}, wheel step {step}"
            );
        }
    }
}
