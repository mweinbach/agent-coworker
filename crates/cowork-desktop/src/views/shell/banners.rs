//! Primary content wrapper: startup progress, recovery cards, connection banner,
//! creation readiness notices, and the inline file preview split pane.

use cowork_protocol::{CreationReadinessCheck, CreationRepairAction};
use rune::{El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, Spinner, glyphs};

use crate::actions::{Action, NativeAction, NavAction, SettingsAction, ShellAction};
use crate::router::{SettingsPageId, ViewId};
use crate::state::{AppState, FilePreviewState, ServerLifecycleState, WorkspaceRuntime};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    Banner, Callout, PaneHeader, Tone, ToolbarButton, ghost_button, primary_button,
    secondary_button, soft_badge, vertical_hairline,
};
use crate::ws::WsConnectionState;

use super::{helpers, icons};

/// Wrap the active center subview (`chat::view`, `tasks`, etc.) with workspace
/// readiness banners, runtime startup/recovery gates, and optional inline file preview.
pub fn build_primary_content(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    main_subview: El,
    suppress_file_preview: bool,
) -> El {
    let active_ws = s
        .active_workspace_id
        .as_deref()
        .and_then(|id| s.workspaces.iter().find(|ws| ws.id == id));

    if let Some(ws) = active_ws
        && let Some(rt) = s.workspace_runtime_by_id.get(&ws.id)
    {
        match &rt.server_state {
            ServerLifecycleState::Starting { stage, message } => {
                return workspace_runtime_progress_view(
                    ws.name.as_str(),
                    &ws.id,
                    stage.as_str(),
                    message.as_str(),
                    s.effective_reduce_motion(),
                    k,
                    t,
                );
            }
            ServerLifecycleState::Failed { message } => {
                return startup_recovery_view(
                    ws.name.as_str(),
                    &ws.id,
                    Some(message.as_str()),
                    rt,
                    k,
                    t,
                );
            }
            ServerLifecycleState::Stopped => {
                return startup_recovery_view(ws.name.as_str(), &ws.id, None, rt, k, t);
            }
            ServerLifecycleState::Running { .. } => {}
        }
    }

    let mut top_banners: Vec<El> = Vec::new();
    if let Some(ws) = active_ws
        && let Some(conn_banner) = build_connection_recovery_banner(s, &ws.id, k, t)
    {
        top_banners.push(conn_banner);
    }
    let on_creation_screen = match s.route().view {
        ViewId::Chat => s.route().active_thread_id.is_none(),
        ViewId::Task => s.active_task.is_none(),
        ViewId::Settings => false,
    };
    if on_creation_screen
        && !super::onboarding::is_onboarding_visible(s)
        && let Some(readiness_banner) =
            build_creation_readiness_notice(s, active_ws.map(|w| w.id.clone()), k, t)
    {
        top_banners.push(readiness_banner);
    }
    if let Some(updater_banner) = build_updater_banner(s, k, t) {
        top_banners.push(updater_banner);
    }

    // Keep a single stable outer column (`primary-content-stack`) -> body row
    // (`primary-body-row`) -> subview wrapper (`primary-subview-pane`) so appearing/disappearing
    // banners or toggling inline file preview never change `main_subview`'s tree depth/parent
    // key or unmount/remount `chat-view`.
    let active_preview = (!suppress_file_preview)
        .then_some(s.active_file_preview.as_ref())
        .flatten();
    // A narrow pane shows just the file. Keep the user's maximize preference intact
    // so widening the window restores the split, even when the inspector is open.
    let can_split = active_preview.is_some()
        && helpers::can_split_preview(super::resolve_shell_adaptive_layout(s).primary_width);

    let mut stack = col()
        .key("primary-content-stack")
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0);

    if !top_banners.is_empty() {
        let motion = s.motion_tokens();
        stack = stack.child(
            col()
                .key("primary-top-banners")
                .w_full()
                .px(layout::SPACE_LG)
                .py(layout::ROW_GAP)
                .gap(layout::SPACE_SM)
                .clip_rounded(0.0)
                .transition(motion.banner_transition())
                .motion_intent(rune::MotionIntent::NONE)
                .children(top_banners),
        );
    }

    let body = if let Some(preview) = active_preview
        && (!can_split || s.shell_ui.preview_maximized)
    {
        el().key("primary-preview-maximized")
            .w_full()
            .h_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .child(build_inline_file_preview(s, preview, k, t, can_split))
    } else {
        let mut body_row = row()
            .key("primary-body-row")
            .w_full()
            .h_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .child(
                el().key("primary-subview-pane")
                    .grow(1.0)
                    .shrink()
                    .min_w(if can_split {
                        helpers::CHAT_WITH_PREVIEW_MIN
                    } else {
                        0.0
                    })
                    .min_h(0.0)
                    .h_full()
                    .child(main_subview),
            );
        if let Some(preview) = active_preview {
            body_row = body_row.child(
                row()
                    .key("primary-split-with-preview")
                    .grow(1.65)
                    .shrink()
                    .min_w(helpers::FILE_PANE_MIN)
                    .min_h(0.0)
                    .h_full()
                    .child(vertical_hairline(t))
                    .child(build_inline_file_preview(s, preview, k, t, can_split)),
            );
        }
        body_row
    };

    stack.child(body)
}

fn workspace_runtime_progress_view(
    ws_name: &str,
    ws_id: &str,
    stage: &str,
    message: &str,
    reduce_motion: bool,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let status_label = if stage.trim().is_empty() {
        "Starting workspace server".to_owned()
    } else {
        format!("Workspace setup: {stage}")
    };

    let detail = if message.trim().is_empty() {
        format!("Preparing {ws_name}...")
    } else {
        message.to_owned()
    };

    let progress_indicator = if reduce_motion {
        icon(&icons::CLOCK, layout::ICON_SM).color(t.accent)
    } else {
        Spinner::new()
            .size(layout::ICON_SM)
            .color(t.accent)
            .build(k)
    };
    let progress_row = row()
        .gap(layout::SPACE_SM)
        .center_y()
        .child(progress_indicator)
        .child(text(status_label).font(t.body).color(t.text_base));

    let ws_id_owned = ws_id.to_owned();
    let card = Callout::new(format!("Starting {ws_name}"))
        .icon(&icons::SPARKLES)
        .description(detail)
        .body(el().pt(layout::SPACE_XS).child(progress_row))
        .action(
            secondary_button("Restart server")
                .control_size(ControlSize::Small)
                .icon(&icons::REFRESH)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Native(NativeAction::RestartWorkspaceServer(
                        ws_id_owned.clone(),
                    )));
                })
                .build(k),
        )
        .action(
            ghost_button("Runtime settings")
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    s.dispatch_tx(
                        Action::Navigate(NavAction::OpenSettingsIntent {
                            page: SettingsPageId::Diagnostics,
                            tab: None,
                            section: None,
                            new_provider: false,
                        }),
                        tx,
                    );
                })
                .build(k),
        )
        .build(k, t);

    el().key("workspace-runtime-progress")
        .w_full()
        .h_full()
        .center()
        .padding(layout::SPACE_XL)
        .child(el().w(500.0).shrink().child(card))
}

fn startup_recovery_view(
    ws_name: &str,
    ws_id: &str,
    state_err: Option<&str>,
    rt: &WorkspaceRuntime,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let err_msg = state_err
        .map(str::to_owned)
        .or_else(|| rt.last_error.clone())
        .unwrap_or_else(|| "Workspace server is not responding.".to_owned());

    let ws_id_restart = ws_id.to_owned();
    let card = Callout::new(format!("{ws_name} server unavailable"))
        .icon(&icons::ALERT_TRIANGLE)
        .tone(Tone::Danger)
        .description(err_msg)
        .action(
            primary_button("Retry server start")
                .icon(&icons::REFRESH)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Native(NativeAction::RestartWorkspaceServer(
                        ws_id_restart.clone(),
                    )));
                })
                .build(k),
        )
        .action(
            secondary_button("Export diagnostics")
                .on_press(|s: &mut AppState| {
                    s.dispatch(Action::Settings(SettingsAction::ExportDiagnosticsBundle));
                })
                .build(k),
        )
        .action(
            ghost_button("Open Settings")
                .icon(&icons::SETTINGS)
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    s.dispatch_tx(Action::Navigate(NavAction::OpenSettings(None)), tx);
                })
                .build(k),
        )
        .build(k, t);

    el().key("startup-recovery-view")
        .w_full()
        .h_full()
        .center()
        .padding(layout::SPACE_XL)
        .child(el().w(520.0).shrink().child(card))
}

fn build_connection_recovery_banner(
    s: &AppState,
    ws_id: &str,
    k: &Kit,
    t: &ThemeTokens,
) -> Option<El> {
    let socket = s.workspace_socket_by_id.get(ws_id)?;
    let (label, tone, detail): (String, Tone, String) = match socket {
        WsConnectionState::Connected => return None,
        WsConnectionState::Connecting | WsConnectionState::Handshaking => (
            "Connecting to workspace server...".to_owned(),
            Tone::Info,
            "Establishing WebSocket JSON-RPC session.".to_owned(),
        ),
        WsConnectionState::Reconnecting {
            attempt,
            max_attempts,
            reason,
            ..
        } => (
            format!("Reconnecting to workspace (attempt {attempt}/{max_attempts})..."),
            Tone::Warning,
            if reason.is_empty() {
                "Live turns will resume automatically once connected.".to_owned()
            } else {
                reason.clone()
            },
        ),
        WsConnectionState::Exhausted { reason } | WsConnectionState::Failed { reason } => (
            "Workspace connection lost".to_owned(),
            Tone::Danger,
            if reason.is_empty() {
                "Restart the workspace server to restore live updates.".to_owned()
            } else {
                reason.clone()
            },
        ),
        WsConnectionState::Disconnected => (
            "Disconnected from workspace server".to_owned(),
            Tone::Danger,
            "Socket closed. Restart to restore live updates.".to_owned(),
        ),
    };

    let ws_id_owned = ws_id.to_owned();
    Some(
        Banner::new(tone, label)
            .icon(&icons::ALERT_TRIANGLE)
            .detail(detail)
            .trailing(
                secondary_button("Restart server")
                    .control_size(ControlSize::Small)
                    .icon(&icons::REFRESH)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Native(NativeAction::RestartWorkspaceServer(
                            ws_id_owned.clone(),
                        )));
                    })
                    .build(k),
            )
            .build(k, t)
            .key("connection-recovery-banner"),
    )
}

fn build_creation_readiness_notice(
    s: &AppState,
    ws_id: Option<String>,
    k: &Kit,
    t: &ThemeTokens,
) -> Option<El> {
    let preflight = s.workspace_creation_preflight.as_ref()?;
    let failing: Vec<&CreationReadinessCheck> = preflight
        .checks
        .iter()
        .filter(|c| c.status != "ready" && c.status != "ok")
        .collect();
    if preflight.ready && failing.is_empty() {
        return None;
    }

    let first_issue = failing
        .iter()
        .copied()
        .find(|c| c.status == "blocked")
        .or_else(|| failing.first().copied());
    let title = readiness_issue_title(first_issue);
    let detail = first_issue
        .map(|c| c.message.as_str())
        .unwrap_or("Connect a provider or finish runtime checks before starting new chats.");
    let signature = format!(
        "{}:{}:{}:{detail}",
        ws_id.as_deref().unwrap_or(""),
        first_issue.map(|c| c.id.as_str()).unwrap_or(""),
        first_issue.map(|c| c.status.as_str()).unwrap_or(""),
    );
    if s.shell_ui.dismissed_readiness_signature.as_deref() == Some(signature.as_str()) {
        return None;
    }

    let is_pending = first_issue.is_some_and(|c| c.status == "pending");
    let glyph_tone = if is_pending {
        Tone::Accent
    } else {
        Tone::Warning
    };

    let repair_action = first_issue.and_then(|c| c.repair_action.as_ref());
    let opens_provider_settings = matches!(
        repair_action,
        Some(
            CreationRepairAction::OpenProviderSettings { .. }
                | CreationRepairAction::ConnectProvider { .. }
        )
    );

    let mut actions = Vec::new();
    if let Some(repair) = repair_action {
        let label = repair_action_label(repair);
        let repair_cloned = repair.clone();
        let ws_cloned = ws_id;
        actions.push(
            primary_button(label)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Shell(ShellAction::RepairCreationReadiness {
                        action: repair_cloned.clone(),
                        workspace_id: ws_cloned.clone(),
                    }));
                })
                .build(k)
                .key("creation-readiness-repair-btn"),
        );
    }

    if !opens_provider_settings {
        actions.push(
            secondary_button("Provider settings")
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                    s.dispatch_tx(
                        Action::Navigate(NavAction::OpenSettingsIntent {
                            page: SettingsPageId::Models,
                            tab: None,
                            section: None,
                            new_provider: false,
                        }),
                        tx,
                    );
                })
                .build(k)
                .key("creation-readiness-settings-btn"),
        );
    }

    actions.push(
        IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Dismiss notice")
            .on_press(move |s: &mut AppState| {
                s.shell_ui.dismissed_readiness_signature = Some(signature.clone());
            })
            .build(k)
            .key("dismiss-creation-readiness-notice"),
    );

    let mut banner = Banner::new(glyph_tone, title)
        .detail(detail)
        .trailing(row().gap(layout::SPACE_XS).center_y().children(actions));
    if is_pending {
        banner = banner.leading(
            Spinner::new()
                .size(layout::ICON_SM)
                .color(t.accent)
                .build(k),
        );
    }
    Some(banner.build(k, t).key("creation-readiness-notice"))
}

fn readiness_issue_title(issue: Option<&CreationReadinessCheck>) -> &'static str {
    let Some(check) = issue else {
        return "Workspace setup required";
    };
    if check.status == "pending" {
        return "Finishing setup";
    }
    match check.id.as_str() {
        "project_access" => "Workspace folder unavailable",
        "provider_connected" => "Provider unavailable",
        "credentials" => "Provider credentials required",
        "model_available" => "Model unavailable",
        "runtime_ready" => "Runtime setup incomplete",
        _ => "Not ready to start",
    }
}

fn repair_action_label(action: &CreationRepairAction) -> &'static str {
    match action {
        CreationRepairAction::ConnectProvider { .. } => "Connect provider",
        CreationRepairAction::OpenProviderSettings { .. } => "Open provider settings",
        CreationRepairAction::StartLmStudio { .. } => "Start LM Studio",
        CreationRepairAction::InstallCodexRuntime => "Check Codex CLI",
    }
}

fn build_updater_banner(s: &AppState, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let version = s
        .updater
        .available_version
        .as_deref()
        .or(s.updater.version.as_deref());
    match s.updater.status.as_str() {
        "downloading" => {
            let mut parts: Vec<String> = Vec::new();
            match (s.updater.downloaded_bytes, s.updater.total_bytes) {
                (Some(dl), Some(tot)) if tot > 0 => {
                    let pct = ((dl as f64 / tot as f64) * 100.0).clamp(0.0, 100.0);
                    parts.push(format!(
                        "{} / {} ({pct:.0}%)",
                        helpers::format_bytes(dl),
                        helpers::format_bytes(tot)
                    ));
                }
                (Some(dl), _) => parts.push(helpers::format_bytes(dl)),
                (_, _) => {
                    if let Some(pct) = s.updater.download_progress {
                        let norm = if pct <= 1.0 { pct * 100.0 } else { pct };
                        parts.push(format!("{:.0}%", norm.clamp(0.0, 100.0)));
                    }
                }
            }
            if let Some(bps) = s.updater.bytes_per_second
                && bps > 0
            {
                parts.push(format!("{}/s", helpers::format_bytes(bps)));
            }

            let ratio = match (s.updater.downloaded_bytes, s.updater.total_bytes) {
                (Some(dl), Some(tot)) if tot > 0 => (dl as f32 / tot as f32).clamp(0.0, 1.0),
                _ => s
                    .updater
                    .download_progress
                    .map(|p| if p <= 1.0 { p } else { p / 100.0 })
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0),
            };
            let title = match version {
                Some(v) => format!("Downloading Cowork {v}..."),
                None => "Downloading update...".to_owned(),
            };
            let detail = if parts.is_empty() {
                "Fetching release archive in the background.".to_owned()
            } else {
                parts.join(" · ")
            };

            Some(
                Banner::new(Tone::Neutral, title)
                    .detail(detail)
                    .leading(if s.effective_reduce_motion() {
                        icon(&icons::CLOCK, layout::ICON_SM).color(t.accent)
                    } else {
                        Spinner::new()
                            .size(layout::ICON_SM)
                            .color(t.accent)
                            .build(k)
                    })
                    .trailing(
                        el().w(140.0)
                            .h(5.0)
                            .radius(layout::RADIUS_PILL)
                            .fill(t.border_muted)
                            .child(
                                el().w(140.0 * ratio)
                                    .h(5.0)
                                    .radius(layout::RADIUS_PILL)
                                    .fill(t.accent),
                            ),
                    )
                    .build(k, t)
                    .key("updater-download-banner"),
            )
        }
        "downloaded" | "ready" => {
            let title = match version {
                Some(v) => format!("Update {v} ready to install"),
                None => "Update ready to install".to_owned(),
            };
            Some(
                Banner::new(Tone::Success, title)
                    .detail("Restart Cowork to finish applying the update.")
                    .trailing(
                        primary_button("Restart & install")
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut AppState| {
                                s.dispatch(Action::Settings(SettingsAction::QuitAndInstallUpdate));
                            })
                            .build(k),
                    )
                    .build(k, t)
                    .key("updater-ready-banner"),
            )
        }
        _ => None,
    }
}

pub(crate) fn build_inline_file_preview(
    s: &AppState,
    preview: &FilePreviewState,
    k: &Kit,
    t: &ThemeTokens,
    can_split: bool,
) -> El {
    use crate::views::chat::icons as chat_icons;
    let title = if preview.title.is_empty() {
        preview
            .path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(preview.path.as_str())
    } else {
        preview.title.as_str()
    };
    let path_for_reveal = preview.path.clone();
    let path_for_open = preview.path.clone();
    let maximized = s.shell_ui.preview_maximized;

    // The pane band (ref: the Files pane): file glyph and title, then ghost toolbar actions.
    let (glyph, tone) = if preview.spreadsheet.is_some() {
        (
            &icons::FILE_SPREADSHEET as &'static rune::Icon,
            icons::FileIconTone::Success,
        )
    } else if preview.presentation.is_some() {
        (
            &icons::FILE_PRESENTATION as &'static rune::Icon,
            icons::FileIconTone::Warning,
        )
    } else if matches!(preview.image, Some(crate::state::PreviewImage::Pdf(_))) {
        (
            &icons::FILE_PDF as &'static rune::Icon,
            icons::FileIconTone::Danger,
        )
    } else {
        icons::file_type_icon(&preview.path)
    };
    let mut header =
        PaneHeader::new(title).leading(icon(glyph, layout::ICON_SM).color(tone.color(t)));
    let format = if matches!(preview.image, Some(crate::state::PreviewImage::Pdf(_))) {
        Some("PDF")
    } else {
        preview.is_markdown.then_some("MD")
    };
    if s.preview_ui.office.is_some() {
        header = header.action(
            secondary_button("Done")
                .control_size(ControlSize::Small)
                .on_press(crate::views::preview::office::done)
                .build(k)
                .key("office-done"),
        );
    } else if crate::views::preview::office::editable(preview) {
        header = header.action(
            secondary_button("Edit")
                .icon(&chat_icons::PENCIL)
                .control_size(ControlSize::Small)
                .on_press(crate::views::preview::office::start)
                .build(k)
                .key("file-preview-edit"),
        );
    } else if let Some(format) = format {
        header = header.action(soft_badge(k, t, format).mr(layout::SPACE_XS));
    }
    if can_split {
        let (glyph, label) = if maximized {
            (&chat_icons::MINIMIZE_2, "Restore split view")
        } else {
            (&chat_icons::MAXIMIZE_2, "Maximize preview")
        };
        header = header.action(
            ToolbarButton::new(glyph, label)
                .muted(true)
                .help(label)
                .on_click_tx(|s: &mut AppState, tx| {
                    s.shell_ui.preview_maximized = !s.shell_ui.preview_maximized;
                    tx.settle();
                })
                .build(k, t)
                .key("file-preview-maximize"),
        );
    }
    let header = header
        .action(
            ToolbarButton::new(&icons::EXTERNAL_LINK, "Open in default app")
                .muted(true)
                .help("Open in default app")
                .on_click(move |s: &mut AppState| {
                    s.dispatch(Action::Native(NativeAction::OpenInDefaultApp(
                        path_for_open.clone(),
                    )));
                })
                .build(k, t),
        )
        .action(
            ToolbarButton::new(&icons::FOLDER, "Reveal in file manager")
                .muted(true)
                .help("Reveal in file manager")
                .on_click(move |s: &mut AppState| {
                    s.dispatch(Action::Native(NativeAction::RevealInOs(
                        path_for_reveal.clone(),
                    )));
                })
                .build(k, t),
        )
        .action(
            ToolbarButton::new(&glyphs::CLOSE, "Close preview")
                .muted(true)
                .help("Close preview")
                .on_click_tx(|s: &mut AppState, tx| {
                    s.shell_ui.preview_maximized = false;
                    s.dispatch(Action::Shell(ShellAction::CloseFilePreview));
                    tx.settle();
                })
                .build(k, t)
                .key("file-preview-close"),
        )
        .build(k, t)
        .key("file-preview-header")
        .help(preview.path.clone())
        .fill(t.panel_bg);

    let body = if let Some(editor) = s.preview_ui.office.as_deref() {
        crate::views::preview::office::render(s, editor, k, t)
    } else if let Some(err) = preview.error.as_deref() {
        el().w_full()
            .h_full()
            .padding(16.0)
            .child(text(err).font(t.body).color(t.danger).wrap())
    } else if let Some(spreadsheet) = preview.spreadsheet.as_ref() {
        crate::views::preview::render_spreadsheet_preview(s, preview, spreadsheet, k, t)
    } else if let Some(presentation) = preview.presentation.as_deref() {
        crate::views::preview::render_presentation_preview(s, preview, presentation, k, t)
    } else if let Some(crate::state::PreviewImage::Pdf(pdf)) = &preview.image {
        crate::views::preview::pdf::pdf_view(s, pdf, k, t)
    } else if let Some(crate::state::PreviewImage::Word(word)) = &preview.image {
        crate::views::preview::office::word::preview(s, word, k, t)
    } else if let Some(crate::state::PreviewImage::Raster(image)) = &preview.image {
        el().w_full().h_full().padding(16.0).child(
            el().key("file-preview-image")
                .role("image")
                .label(title.to_owned())
                .w_full()
                .h_full()
                .pixels_fit(image.pixels(), rune::SurfaceFit::Fit),
        )
    } else if preview.is_binary {
        el().w_full().h_full().center().padding(16.0).child(
            text("Binary file preview is not supported inline. Use Open in default app.")
                .font(t.body)
                .color(t.text_muted)
                .wrap(),
        )
    } else if let Some(content) = preview.content.as_deref() {
        let mut scroll_col = col()
            .key("file-preview-content-scroll")
            .w_full()
            .h_full()
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(12.0)
            .padding(12.0)
            .gap(8.0)
            .child(
                text(preview.path.as_str())
                    .font(t.caption)
                    .color(t.text_faint)
                    .truncate(),
            );
        if preview.truncated {
            scroll_col = scroll_col.child(
                text("Preview truncated for large file.")
                    .font(t.caption)
                    .color(t.warning),
            );
        }
        scroll_col.child(crate::views::preview::documents::text_view(
            s, preview, content, k, t,
        ))
    } else {
        el().w_full()
            .h_full()
            .center()
            .child(if s.effective_reduce_motion() {
                text("Loading preview…").font(t.body).color(t.text_muted)
            } else {
                Spinner::new().size(18.0).color(t.accent).build(k)
            })
    };

    col()
        .key("inline-file-preview")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(t.panel_bg)
        // `PaneHeader` draws its own hairline under the band.
        .child(header)
        .child(
            el().grow(1.0)
                .shrink()
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .child(body),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cowork_protocol::CreationPreflightResult;

    #[test]
    fn readiness_issue_title_maps_raw_check_ids_to_human_headings() {
        let blocked_credentials = CreationReadinessCheck {
            id: "credentials".into(),
            status: "blocked".into(),
            message: "Connect OpenAI before starting this chat.".into(),
            repair_action: None,
        };
        assert_eq!(
            readiness_issue_title(Some(&blocked_credentials)),
            "Provider credentials required"
        );

        let pending_runtime = CreationReadinessCheck {
            id: "runtime_ready".into(),
            status: "pending".into(),
            message: "Cowork is finishing setup in the background.".into(),
            repair_action: None,
        };
        assert_eq!(
            readiness_issue_title(Some(&pending_runtime)),
            "Finishing setup"
        );

        let unknown = CreationReadinessCheck {
            id: "custom_check_key".into(),
            status: "blocked".into(),
            message: "Action needed.".into(),
            repair_action: None,
        };
        assert_eq!(readiness_issue_title(Some(&unknown)), "Not ready to start");

        let s = AppState {
            workspace_creation_preflight: Some(CreationPreflightResult {
                ready: false,
                checks: vec![pending_runtime, blocked_credentials],
            }),
            ..Default::default()
        };
        fn notice_view(state: &AppState, cx: &mut rune::Cx<AppState>) -> El {
            let dark = state.effective_dark(cx.system_dark());
            let (kit, tok) = crate::theme::build_kit_with_accent(
                dark,
                state.desktop_settings.reduced_transparency,
                state.desktop_settings.high_contrast,
                state.desktop_settings.accent_palette,
            );
            let notice = build_creation_readiness_notice(state, Some("ws-1".into()), &kit, &tok)
                .expect("notice should render when preflight is not ready");
            el().w_full().h_full().child(notice)
        }
        let mut rt = rune::Runtime::new(s, notice_view, (600.0, 200.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let tree = rt.a11y_json();
        assert!(tree.contains("Provider credentials required"));
        assert!(!tree.contains("\"credentials\""));
    }

    #[test]
    fn creation_readiness_notice_hidden_on_active_thread_and_task() {
        use cowork_protocol::CreationPreflightResult;

        fn blocked_state() -> AppState {
            let check = CreationReadinessCheck {
                id: "credentials".into(),
                status: "blocked".into(),
                message: "Connect Google before starting this chat.".into(),
                repair_action: Some(CreationRepairAction::ConnectProvider {
                    provider: "google".into(),
                }),
            };
            let mut s = AppState {
                workspace_creation_preflight: Some(CreationPreflightResult {
                    ready: false,
                    checks: vec![check],
                }),
                ..Default::default()
            };
            s.onboarding.completed = true;
            s
        }

        fn primary_view(state: &AppState, cx: &mut rune::Cx<AppState>) -> El {
            let dark = state.effective_dark(cx.system_dark());
            let (kit, tok) = crate::theme::build_kit_with_accent(
                dark,
                state.desktop_settings.reduced_transparency,
                state.desktop_settings.high_contrast,
                state.desktop_settings.accent_palette,
            );
            build_primary_content(state, &kit, &tok, el().w_full().h_full(), false)
        }

        // On new chat landing, the notice renders without a redundant Provider settings button.
        let mut landing_rt = rune::Runtime::new(
            blocked_state(),
            primary_view,
            (800.0, 600.0),
            rune::Env::new(true, 1.0),
        );
        landing_rt.frame(0.0);
        let landing_tree = landing_rt.a11y_json();
        assert!(landing_tree.contains("Provider credentials required"));
        assert!(!landing_tree.contains("\"Provider settings\""));

        // Dismissing hides the notice until the issue signature changes or resolves.
        let (dx, dy) = landing_rt
            .find("dismiss-creation-readiness-notice")
            .expect("missing dismiss button on readiness banner");
        landing_rt.pointer_move(dx, dy);
        landing_rt.pointer_down(dx, dy);
        landing_rt.pointer_up(dx, dy);
        landing_rt.frame(0.0);
        assert!(
            !landing_rt
                .a11y_json()
                .contains("Provider credentials required")
        );

        // OpenProviderSettings also omits the redundant secondary Provider settings button.
        let mut open_settings_state = blocked_state();
        open_settings_state
            .workspace_creation_preflight
            .as_mut()
            .unwrap()
            .checks[0]
            .repair_action = Some(CreationRepairAction::OpenProviderSettings {
            provider: "google".into(),
        });
        let mut open_rt = rune::Runtime::new(
            open_settings_state,
            primary_view,
            (800.0, 600.0),
            rune::Env::new(true, 1.0),
        );
        open_rt.frame(0.0);
        let open_tree = open_rt.a11y_json();
        assert!(open_tree.contains("Open provider settings"));
        assert!(!open_tree.contains("\"Provider settings\""));

        // While onboarding is visible, the readiness banner is suppressed behind the modal.
        let mut onboarding_state = blocked_state();
        onboarding_state.onboarding.completed = false;
        let mut onboarding_rt = rune::Runtime::new(
            onboarding_state,
            primary_view,
            (800.0, 600.0),
            rune::Env::new(true, 1.0),
        );
        onboarding_rt.frame(0.0);
        assert!(
            !onboarding_rt
                .a11y_json()
                .contains("Provider credentials required")
        );

        // On an existing thread, the creation notice is suppressed.
        let mut on_thread = blocked_state();
        on_thread.dispatch(Action::Navigate(NavAction::OpenThread("th-1".into())));
        let mut thread_rt = rune::Runtime::new(
            on_thread,
            primary_view,
            (800.0, 600.0),
            rune::Env::new(true, 1.0),
        );
        thread_rt.frame(0.0);
        assert!(
            !thread_rt
                .a11y_json()
                .contains("Provider credentials required")
        );
    }
}
