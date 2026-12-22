//! Guided 5-step Desktop Onboarding modal (`apps/desktop/src/ui/onboarding/DesktopOnboarding.tsx`).
//!
//! Steps:
//! 1. `welcome`     — Overview of workspace, provider, and defaults setup
//! 2. `workspace`   — Choose or add a project folder with live runtime status
//! 3. `provider`    — Inline API key, OAuth, and LM Studio setup
//! 4. `defaults`    — Default provider, default model, MCP servers, and backups toggles
//! 5. `firstThread` — Starter prompts or blank thread launch

use std::collections::HashMap;

use rune::{
    Align, El, Icon, ScrollSpec, Side, TextEdit, TextStyle, Transition, col, el, icon, row, spacer,
    text,
};
use rune_kit::{ControlSize, Dialog, IconButton, IconButtonVariant, Kit, Select, TextInput};
use serde_json::{Value, json};

use crate::actions::{Action, ChatAction, NativeAction, NavAction, SettingsAction, ShellAction};
use crate::router::ViewId;
use crate::state::{
    AppState, ProviderStatusSummary, ProviderSummary, ServerLifecycleState, ThreadBusyPolicy,
    WindowMode, WorkspaceRecord,
};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    FilledField, FilledInput, MenuRow, SelectTrigger, SettingRow, TileCard, Tone, content_card,
    filled_select, ghost_button, hairline, menu_card, primary_button, quiet_button,
    secondary_button, setting_group, settings_switch, status_badge,
};
use crate::views::settings::icons as settings_icons;
use crate::views::settings::manage_models_dialog;
use crate::views::settings::primitives::{EntityIconSize, entity_icon};
use crate::views::settings::providers::{
    client_sign_in_row, fallback_providers, is_provider_connected, open_manage_models,
    provider_notice, resolved_auth_methods,
};
use crate::views::settings::providers_utils::{
    compare_models_for_display, model_display_name, sort_and_filter_providers, uses_client_login,
};

use super::icons;

const ONBOARDING_STEP_COUNT: usize = 5;
const ONBOARDING_CARD_HEIGHT: f32 = 648.0;
const ONBOARDING_SELECT_WIDTH: f32 = 196.0;

fn set_onboarding_step(s: &mut AppState, step: usize) {
    s.shell_ui.onboarding_step = step;
    s.shell_ui.onboarding_open_select = None;
    s.shell_ui.onboarding_confirm_discard = false;
    s.shell_ui.onboarding_expanded_provider = None;
    s.shell_ui.onboarding_provider_order.clear();
}

/// True when the guided onboarding modal should be displayed over the main workspace shell.
pub(crate) fn is_onboarding_visible(s: &AppState) -> bool {
    !s.scene_mode
        && s.window_mode == WindowMode::Main
        && s.route().view != ViewId::Settings
        && !s.onboarding.completed
        && !s.onboarding.dismissed
}

/// Resolves non-archived project workspaces (falling back to any non-archived workspace if only
/// a quick-chat workspace exists).
fn onboarding_workspaces(s: &AppState) -> Vec<&WorkspaceRecord> {
    let projects: Vec<&WorkspaceRecord> = s
        .workspaces
        .iter()
        .filter(|w| !w.archived && !w.one_off_chat)
        .collect();
    if !projects.is_empty() {
        projects
    } else {
        s.workspaces.iter().filter(|w| !w.archived).collect()
    }
}

fn active_onboarding_workspace<'a>(
    s: &'a AppState,
    candidates: &[&'a WorkspaceRecord],
) -> Option<&'a WorkspaceRecord> {
    if let Some(active_id) = s.active_workspace_id.as_deref()
        && let Some(found) = candidates.iter().copied().find(|w| w.id == active_id)
    {
        return Some(found);
    }
    if let Some(mgmt_id) = s.resolve_management_workspace_id()
        && let Some(found) = candidates.iter().copied().find(|w| w.id == mgmt_id)
    {
        return Some(found);
    }
    candidates.first().copied()
}

fn workspace_display_name(ws: &WorkspaceRecord) -> String {
    if ws.one_off_chat {
        "Chats".to_owned()
    } else if ws.name.trim().is_empty() {
        ws.path.clone()
    } else {
        ws.name.clone()
    }
}

fn catalog_or_fallback(s: &AppState) -> Vec<ProviderSummary> {
    let source = if s.provider_catalog.is_empty() {
        fallback_providers()
    } else {
        s.provider_catalog.clone()
    };
    source
        .into_iter()
        .filter(|p| {
            p.id != "bedrock"
                && cowork_config::ProviderName::parse(&p.id)
                    .is_none_or(|prov| prov.is_user_facing())
        })
        .collect()
}

fn provider_statuses<'a>(
    s: &'a AppState,
    active_ws: Option<&'a WorkspaceRecord>,
) -> &'a [ProviderStatusSummary] {
    let ws_id = active_ws
        .map(|w| w.id.as_str())
        .or_else(|| s.resolve_management_workspace_id());
    ws_id
        .and_then(|id| s.workspace_runtime_by_id.get(id))
        .map(|rt| rt.provider_statuses.as_slice())
        .unwrap_or(&[])
}

fn connected_provider_count(
    s: &AppState,
    providers: &[ProviderSummary],
    active_ws: Option<&WorkspaceRecord>,
) -> usize {
    let statuses = provider_statuses(s, active_ws);
    providers
        .iter()
        .filter(|p| {
            let status = statuses.iter().find(|st| st.provider == p.id);
            is_provider_connected(p, status, active_ws)
        })
        .count()
}

/// Requests dismissal of onboarding, prompting for confirmation first when workspace or provider
/// setup is still incomplete (matching Electron's `requestDismiss`).
pub(crate) fn request_dismiss_onboarding(s: &mut AppState) {
    let candidates = onboarding_workspaces(s);
    let active_ws = active_onboarding_workspace(s, &candidates);
    let providers = catalog_or_fallback(s);
    let has_ws = active_ws.is_some();
    let has_provider = connected_provider_count(s, &providers, active_ws) > 0;
    s.shell_ui.onboarding_open_select = None;
    s.shell_ui.onboarding_provider_order.clear();
    if !has_ws || !has_provider {
        s.shell_ui.onboarding_confirm_discard = true;
    } else {
        s.dispatch(Action::Shell(ShellAction::SkipOnboarding));
    }
}

/// Syncs workspace default provider/model to the first connected provider when the current
/// workspace default is unset or disconnected.
fn sync_connected_workspace_defaults(s: &mut AppState) {
    let candidates = onboarding_workspaces(s);
    let Some(ws) = active_onboarding_workspace(s, &candidates) else {
        return;
    };
    let ws_id = ws.id.clone();
    let current_prov = ws.default_provider.clone().unwrap_or_default();
    let providers = catalog_or_fallback(s);
    let statuses = provider_statuses(s, Some(ws));
    let sorted = sort_and_filter_providers(&providers, statuses, "");
    let connected: Vec<&ProviderSummary> = sorted
        .into_iter()
        .filter(|p| {
            let st = statuses.iter().find(|st| st.provider == p.id);
            is_provider_connected(p, st, Some(ws))
        })
        .collect();
    if connected.is_empty() {
        return;
    }
    let already_connected = connected.iter().any(|p| p.id == current_prov);
    if already_connected {
        return;
    }
    let chosen = connected[0];
    let pid = chosen.id.clone();
    let next_model = s
        .default_model_by_provider
        .get(&pid)
        .cloned()
        .filter(|m| !m.trim().is_empty())
        .or_else(|| {
            chosen
                .models
                .iter()
                .find(|m| m.enabled)
                .or_else(|| chosen.models.first())
                .map(|m| m.id.clone())
        })
        .unwrap_or_default();

    let mut patch = serde_json::Map::new();
    patch.insert("defaultProvider".to_owned(), Value::String(pid.clone()));
    if !next_model.is_empty() {
        patch.insert("defaultModel".to_owned(), Value::String(next_model.clone()));
        patch.insert(
            "defaultPreferredChildModel".to_owned(),
            Value::String(next_model.clone()),
        );
        patch.insert(
            "defaultPreferredChildModelRef".to_owned(),
            Value::String(format!("{pid}:{next_model}")),
        );
    }
    s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: ws_id,
        defaults: Value::Object(patch),
    }));
}

/// Mounts the onboarding modal, any open onboarding `Select` popups, and the skip-confirmation
/// dialog onto `layer` in proper paint/hit order.
pub(crate) fn push_onboarding_overlays(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
) {
    if !is_onboarding_visible(s) {
        return;
    }

    if s.shell_ui.onboarding_confirm_discard {
        push_skip_confirm_dialog(k, t, layer);
        return;
    }

    let step_idx = s.shell_ui.onboarding_step.min(ONBOARDING_STEP_COUNT - 1);
    let mut select_overlays: Vec<El> = Vec::new();

    let top_bar = build_top_bar(s, step_idx, k, t);
    let (step_body, footer) = match step_idx {
        0 => build_welcome_step(k, t),
        1 => build_workspace_step(s, k, t, &mut select_overlays),
        2 => build_provider_step(s, k, t),
        3 => build_defaults_step(s, k, t, &mut select_overlays),
        _ => build_first_thread_step(s, k, t),
    };

    let motion = s.motion_tokens();
    let has_open_select = s.shell_ui.onboarding_open_select.is_some();
    let mut card = col()
        .key("desktop-onboarding-card")
        .role("dialog")
        .label("Welcome to Cowork")
        .w_full()
        .max_w(520.0)
        .h(ONBOARDING_CARD_HEIGHT)
        .shrink()
        .padding(layout::SPACE_XL)
        .gap(20.0)
        .radius(layout::RADIUS_XL)
        .continuous_corners()
        .fill(t.popover_bg)
        .child(top_bar)
        .child(
            // Keep the card height and footer buttons steady across steps and visible on short
            // windows; only the body scrolls if the window shrinks below `ONBOARDING_CARD_HEIGHT`.
            k.scroll_bar(
                col()
                    .key("onboarding-step-host")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_edge_fade(12.0)
                    .instant_changes()
                    .child(
                        step_body
                            .key(format!("onboarding-step-body-{step_idx}"))
                            .transition(Transition::none()),
                    ),
            ),
        )
        .child(
            footer
                .key(format!("onboarding-step-footer-{step_idx}"))
                .instant_changes()
                .transition(Transition::none()),
        );
    if has_open_select {
        card = card.on_press(|s: &mut AppState| {
            s.shell_ui.onboarding_open_select = None;
        });
    }

    let elevated_card = k.elevate(card, &k.elevation.overlay);

    // Mount the dimming scrim and centered card layer as sibling overlays (matching
    // `rune_kit::Dialog`) so the scrim fade never multiplies onto the card, and avoid
    // full-viewport `backdrop_blur` so typing never triggers a full-window GPU blur pass.
    layer.push(
        el().key("desktop-onboarding-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(t.scrim)
            .transition(motion.scrim_transition())
            .a11y_hidden(),
    );
    layer.push(
        col()
            .key("desktop-onboarding-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .padding(24.0)
            .transition(motion.dialog_layer_transition())
            .motion_intent(motion.overshoot_intent())
            .child(elevated_card.modal(false, |s: &mut AppState| {
                s.shell_ui.onboarding_open_select = None;
            })),
    );

    layer.extend(select_overlays);

    if s.settings_ui.manage_models_provider_id.is_some() {
        let candidates = onboarding_workspaces(s);
        let active_ws_id = active_onboarding_workspace(s, &candidates).map(|w| w.id.as_str());
        let catalog = catalog_or_fallback(s);
        manage_models_dialog::push_overlay(s, active_ws_id, &catalog, k, t, layer);
    }
}

fn build_top_bar(s: &AppState, step_idx: usize, k: &Kit, t: &ThemeTokens) -> El {
    let step_labels = ["Welcome", "Workspace", "Provider", "Defaults", "First chat"];

    let dots = row()
        .key("onboarding-step-indicators")
        .gap(6.0)
        .center_y()
        .children((0..ONBOARDING_STEP_COUNT).map(|i| {
            let active = i == step_idx;
            let step_key = format!("step-{}", i + 1);
            let reachable = i <= step_idx || s.onboarding.completed_steps.contains(&step_key);
            let pill_w = if active { 24.0 } else { 6.0 };
            let pill_fill = if active {
                t.accent
            } else if i < step_idx || s.onboarding.completed_steps.contains(&step_key) {
                t.accent.alpha(0.45)
            } else {
                t.text_muted.alpha(0.24)
            };

            let dot = el()
                .key(format!("ob-step-{i}"))
                .size(pill_w, 6.0)
                .radius(layout::RADIUS_PILL)
                .fill(pill_fill)
                .motion(k.motion.control)
                .motion_intent(s.motion_tokens().overshoot_intent())
                .label(format!("Step {}: {}", i + 1, step_labels[i]));

            if reachable && !active {
                dot.on_press(move |s: &mut AppState| {
                    set_onboarding_step(s, i);
                })
            } else {
                dot
            }
        }));

    let close_btn = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label("Close onboarding")
        .on_press(|s: &mut AppState| {
            request_dismiss_onboarding(s);
        })
        .build(k)
        .key("onboarding-close-btn");

    row()
        .key("onboarding-top-bar")
        .w_full()
        .center_y()
        .child(dots)
        .child(spacer())
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text(format!("{} / {ONBOARDING_STEP_COUNT}", step_idx + 1))
                        .font(t.caption)
                        .color(t.text_muted),
                )
                .child(close_btn),
        )
}

fn step_header(
    title: impl rune::IntoTextStr,
    subtitle: impl rune::IntoTextStr,
    trailing: Option<El>,
    t: &ThemeTokens,
) -> El {
    let heading_font = TextStyle::new(21.0, 600.0).lh(27.0).tracking(-0.28);
    let mut title_row = row().w_full().gap(12.0).center_y().child(
        text(title)
            .font(heading_font)
            .color(t.text_base)
            .grow(1.0)
            .shrink()
            .wrap(),
    );
    if let Some(badge) = trailing {
        title_row = title_row.child(el().shrink().child(badge));
    }

    col()
        .w_full()
        .gap(6.0)
        .child(title_row)
        .child(text(subtitle).font(t.body).color(t.text_muted).wrap())
}

/// The step footer: a quiet "Back" / "Not now" on the left, the step's one primary action on
/// the right.
fn step_footer(leading: El, primary: El) -> El {
    row()
        .w_full()
        .pt(2.0)
        .gap(layout::SPACE_SM)
        .center_y()
        .child(leading)
        .child(spacer())
        .child(primary)
}

/// The quiet "Back" button that returns to step `to`.
fn back_button(to: usize, k: &Kit) -> El {
    quiet_button("Back")
        .on_press(move |s: &mut AppState| {
            set_onboarding_step(s, to);
        })
        .build(k)
        .key("onboarding-back")
        .transition(Transition::none())
}

fn tinted_icon_badge(glyph: &'static Icon, size: f32, icon_px: f32, t: &ThemeTokens) -> El {
    el().size(size, size)
        .shrink()
        .radius(layout::RADIUS_MD)
        .continuous_corners()
        .fill(t.accent_soft)
        .center()
        .child(icon(glyph, icon_px).color(t.accent))
        .a11y_hidden()
}

fn build_welcome_step(k: &Kit, t: &ThemeTokens) -> (El, El) {
    let items: [(&'static Icon, &str, &str); 3] = [
        (
            &icons::FOLDER_PLUS,
            "Choose a workspace",
            "Pick a folder on disk for Cowork to read and write files in.",
        ),
        (
            &icons::SPARKLES,
            "Connect a provider",
            "Add an API key, sign in with OAuth, or connect LM Studio.",
        ),
        (
            &icons::SETTINGS,
            "Review defaults",
            "Confirm your default model and workspace safety options.",
        ),
    ];

    let feature_rows = items.into_iter().map(|(glyph, title, desc)| {
        row()
            .w_full()
            .px(layout::SPACE_LG)
            .py(layout::SPACE_MD)
            .gap(layout::SPACE_MD)
            .center_y()
            .child(tinted_icon_badge(glyph, 32.0, layout::ICON_SM, t))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(title).font(t.body).color(t.text_base))
                    .child(text(desc).font(t.body).color(t.text_muted).wrap()),
            )
    });
    let feature_card = content_card(t, setting_group(t, feature_rows));

    let safety_note = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(&icons::CHECK_CIRCLE, layout::ICON_SM).color(t.accent))
        .child(
            text("Command approvals stay enabled by default — Cowork always asks before running commands.")
                .font(t.caption)
                .color(t.text_muted)
                .grow(1.0)
                .shrink()
                .wrap(),
        );

    let body = col()
        .w_full()
        .gap(16.0)
        .child(step_header(
            "Welcome to Cowork",
            "A local-first AI assistant that runs on your machine.",
            None,
            t,
        ))
        .child(feature_card)
        .child(safety_note);

    let footer = step_footer(
        quiet_button("Not now")
            .on_press(|s: &mut AppState| {
                request_dismiss_onboarding(s);
            })
            .build(k)
            .key("onboarding-not-now")
            .transition(Transition::none()),
        primary_button("Get started")
            .on_press(|s: &mut AppState| {
                set_onboarding_step(s, 1);
                s.dispatch(Action::Shell(ShellAction::CompleteOnboardingStep(
                    "step-1".to_owned(),
                )));
            })
            .build(k)
            .key("onboarding-get-started")
            .transition(Transition::none()),
    );

    (body, footer)
}

fn build_workspace_step(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    select_overlays: &mut Vec<El>,
) -> (El, El) {
    let candidates = onboarding_workspaces(s);
    let active_ws = active_onboarding_workspace(s, &candidates);
    let has_multiple = candidates.len() > 1;
    let picker_enabled = s
        .feature_flags
        .get("workspacePicker")
        .copied()
        .unwrap_or(true);
    let lifecycle_enabled = s
        .feature_flags
        .get("workspaceLifecycle")
        .copied()
        .unwrap_or(true);

    let heading = if has_multiple {
        "Choose a workspace"
    } else {
        "Add a workspace"
    };
    let subtitle = if !picker_enabled {
        "Connected to the workspace folder Cowork was launched with."
    } else if has_multiple {
        "Select an existing project folder or add another folder from this computer."
    } else {
        "Choose a folder on your machine. This is where Cowork will read and write files."
    };

    let mut body = col()
        .w_full()
        .gap(16.0)
        .child(step_header(heading, subtitle, None, t));

    if picker_enabled && has_multiple {
        let labels: Vec<String> = candidates
            .iter()
            .map(|w| workspace_display_name(w))
            .collect();
        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let pairs: Vec<(String, String)> = candidates
            .iter()
            .map(|w| (workspace_display_name(w), w.id.clone()))
            .collect();
        let current_label = active_ws.map(workspace_display_name);
        let is_open =
            s.shell_ui.onboarding_open_select.as_deref() == Some("onboarding-workspace-select");

        let select_el = filled_select(
            s,
            Select::new("onboarding-workspace-select", &label_refs)
                .label("Active workspace")
                .width(260.0)
                .current(current_label.as_deref())
                .open(is_open)
                .on_toggle(|s: &mut AppState| {
                    let open = s.shell_ui.onboarding_open_select.as_deref()
                        == Some("onboarding-workspace-select");
                    s.shell_ui.onboarding_open_select = if open {
                        None
                    } else {
                        Some("onboarding-workspace-select".to_owned())
                    };
                })
                .on_close(|s: &mut AppState| {
                    if s.shell_ui.onboarding_open_select.as_deref()
                        == Some("onboarding-workspace-select")
                    {
                        s.shell_ui.onboarding_open_select = None;
                    }
                })
                .on_choose(move |s: &mut AppState, chosen, _tx| {
                    s.shell_ui.onboarding_open_select = None;
                    if let Some((_, ws_id)) = pairs.iter().find(|(lbl, _)| lbl == chosen) {
                        s.dispatch(Action::Navigate(NavAction::SelectWorkspace(ws_id.clone())));
                    }
                }),
            k,
            t,
            select_overlays,
        );

        body = body.child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(layout::SPACE_MD)
                .child(text("Active workspace").font(t.body).color(t.text_base))
                .child(select_el),
        );
    }

    if let Some(ws) = active_ws {
        let rt = s.workspace_runtime_by_id.get(&ws.id);
        let (pill_label, pill_tone, detail_msg, is_error) = match rt.map(|r| &r.server_state) {
            Some(ServerLifecycleState::Running { .. }) => ("Ready", Tone::Success, None, false),
            Some(ServerLifecycleState::Starting { message, .. }) => (
                "Starting…",
                Tone::Neutral,
                (!message.trim().is_empty()).then(|| message.clone()),
                false,
            ),
            Some(ServerLifecycleState::Failed { message }) => (
                "Error",
                Tone::Danger,
                (!message.trim().is_empty()).then(|| message.clone()),
                true,
            ),
            _ => (
                "Not running",
                Tone::Neutral,
                Some("The workspace server is stopped.".to_owned()),
                false,
            ),
        };
        let can_retry = !matches!(
            rt.map(|r| &r.server_state),
            Some(ServerLifecycleState::Running { .. } | ServerLifecycleState::Starting { .. })
        );

        let mut ws_card = col()
            .w_full()
            .px(layout::SPACE_LG)
            .py(layout::SPACE_MD)
            .gap(layout::SPACE_SM)
            .child(
                row()
                    .w_full()
                    .gap(layout::SPACE_MD)
                    .center_y()
                    .child(tinted_icon_badge(&icons::FOLDER, 32.0, layout::ICON_SM, t))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(workspace_display_name(ws))
                                    .font(t.body)
                                    .color(t.text_base)
                                    .truncate(),
                            )
                            .child(
                                text(ws.path.clone())
                                    .font(t.code)
                                    .color(t.text_muted)
                                    .truncate(),
                            ),
                    )
                    .child(status_badge(k, t, pill_label, pill_tone)),
            );

        if let Some(msg) = detail_msg {
            ws_card = ws_card.child(
                text(msg)
                    .font(t.caption)
                    .color(if is_error { t.danger } else { t.text_muted })
                    .wrap(),
            );
        }
        if can_retry {
            let workspace_id = ws.id.clone();
            ws_card = ws_card.child(
                row().w_full().child(
                    secondary_button(if is_error { "Retry" } else { "Start server" })
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            s.dispatch(Action::Native(NativeAction::RestartWorkspaceServer(
                                workspace_id.clone(),
                            )));
                        })
                        .build(k)
                        .key("onboarding-workspace-retry"),
                ),
            );
        }

        body = body.child(content_card(t, ws_card).key("onboarding-selected-workspace-card"));

        if lifecycle_enabled {
            body = body.child(
                row().w_full().child(
                    secondary_button("Choose different folder")
                        .icon(&icons::FOLDER_PLUS)
                        .on_press(|s: &mut AppState| {
                            s.dispatch(Action::Native(NativeAction::PickWorkspaceFolder));
                        })
                        .build(k)
                        .key("onboarding-add-folder"),
                ),
            );
        }
    } else {
        let mut empty_card = row()
            .w_full()
            .px(layout::SPACE_LG)
            .py(layout::SPACE_LG)
            .gap(layout::SPACE_MD)
            .center_y()
            .child(tinted_icon_badge(
                &icons::FOLDER_PLUS,
                32.0,
                layout::ICON_SM,
                t,
            ))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("No folder selected yet")
                            .font(t.body)
                            .color(t.text_base),
                    )
                    .child(
                        text("Cowork launches an isolated workspace runtime for each folder.")
                            .font(t.body)
                            .color(t.text_muted)
                            .wrap(),
                    ),
            );

        if lifecycle_enabled {
            empty_card = empty_card.child(
                secondary_button("Choose folder")
                    .icon(&icons::FOLDER_PLUS)
                    .on_press(|s: &mut AppState| {
                        s.dispatch(Action::Native(NativeAction::PickWorkspaceFolder));
                    })
                    .build(k)
                    .key("onboarding-add-folder"),
            );
        }

        body = body.child(content_card(t, empty_card).key("onboarding-empty-workspace-card"));
    }

    let ws_id_for_next = active_ws.map(|w| w.id.clone());
    let can_continue = ws_id_for_next.is_some();

    let footer = step_footer(
        back_button(0, k),
        primary_button("Continue")
            .disabled(!can_continue)
            .on_press(move |s: &mut AppState| {
                set_onboarding_step(s, 2);
                s.dispatch(Action::Shell(ShellAction::CompleteOnboardingStep(
                    "step-2".to_owned(),
                )));
                if let Some(ws_id) = &ws_id_for_next {
                    s.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
                        workspace_id: ws_id.clone(),
                    }));
                }
            })
            .build(k)
            .key("onboarding-continue")
            .transition(Transition::none()),
    );

    (body, footer)
}

fn extract_challenge<'a>(s: &'a AppState, provider_id: &str) -> Option<&'a Value> {
    let val = s.last_auth_challenge.as_ref()?;
    let target = val.get("event").unwrap_or(val);
    let prov = target.get("provider").and_then(Value::as_str)?;
    (prov == provider_id).then_some(target)
}

fn auth_result_ok_for(s: &AppState, provider_id: &str) -> bool {
    let Some(val) = s.last_auth_result.as_ref() else {
        return false;
    };
    let target = val.get("event").unwrap_or(val);
    target.get("ok").and_then(Value::as_bool) == Some(true)
        && target.get("provider").and_then(Value::as_str) == Some(provider_id)
}

fn safe_auth_link(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if matches!(parsed.scheme(), "https" | "http") && parsed.host_str().is_some() {
        Some(parsed.to_string())
    } else {
        None
    }
}

fn build_provider_step(s: &AppState, k: &Kit, t: &ThemeTokens) -> (El, El) {
    let candidates = onboarding_workspaces(s);
    let active_ws = active_onboarding_workspace(s, &candidates);
    let active_ws_id = active_ws.map(|w| w.id.as_str());
    let providers = catalog_or_fallback(s);
    let statuses = provider_statuses(s, active_ws);
    // Keep the previously rendered row order frozen while a card is expanded so saving or
    // background refreshes never jump the active card out from under the user.
    let default_sorted = sort_and_filter_providers(&providers, statuses, "");
    let sorted: Vec<&ProviderSummary> = if s.shell_ui.onboarding_expanded_provider.is_some()
        && !s.shell_ui.onboarding_provider_order.is_empty()
    {
        let mut by_id: HashMap<&str, &ProviderSummary> = default_sorted
            .iter()
            .copied()
            .map(|p| (p.id.as_str(), p))
            .collect();
        let mut ordered = Vec::with_capacity(default_sorted.len());
        for id in &s.shell_ui.onboarding_provider_order {
            if let Some(p) = by_id.remove(id.as_str()) {
                ordered.push(p);
            }
        }
        if !by_id.is_empty() {
            for p in default_sorted {
                if by_id.contains_key(p.id.as_str()) {
                    ordered.push(p);
                }
            }
        }
        ordered
    } else {
        default_sorted
    };
    let current_order: Vec<String> = sorted.iter().map(|p| p.id.clone()).collect();
    let motion = s.motion_tokens();
    let connected_count = connected_provider_count(s, &providers, active_ws);
    let refreshing = active_ws_id.is_some_and(|id| s.is_provider_catalog_refreshing(id));
    let any_saving = active_ws_id.is_some_and(|id| {
        sorted
            .iter()
            .any(|p| s.is_provider_api_key_saving(id, &p.id))
    });

    let (count_label, count_tone) = if connected_count > 0 {
        (format!("{connected_count} connected"), Tone::Success)
    } else if any_saving {
        ("Saving…".to_owned(), Tone::Neutral)
    } else if refreshing {
        ("Checking…".to_owned(), Tone::Neutral)
    } else {
        ("None connected".to_owned(), Tone::Neutral)
    };
    let count_badge = el()
        .key("onboarding-provider-badge")
        .transition(Transition::none())
        .child(status_badge(k, t, count_label, count_tone));

    let mut list_col = col()
        .key("onboarding-provider-list")
        .w_full()
        .gap(layout::SPACE_SM)
        .pr(2.0)
        .pb(2.0)
        .growth(motion.fold_growth_spec());
    if let Some(notice) = active_ws_id.and_then(|id| provider_notice(s, id, k, t)) {
        list_col = list_col.child(notice);
    }
    for prov in sorted {
        let status = statuses.iter().find(|st| st.provider == prov.id);
        let connected = is_provider_connected(prov, status, active_ws);
        let saving = active_ws_id.is_some_and(|id| s.is_provider_api_key_saving(id, &prov.id));
        let connecting = refreshing && !connected && auth_result_ok_for(s, &prov.id);
        let expanded = s.shell_ui.onboarding_expanded_provider.as_deref() == Some(prov.id.as_str());
        let display_name = if prov.name.trim().is_empty() {
            prov.id.as_str()
        } else {
            prov.name.trim()
        };

        let (badge_label, badge_tone) = if prov.id == "lmstudio" {
            let lm_enabled = active_ws
                .and_then(|w| w.defaults.get("lmStudioEnabled"))
                .and_then(Value::as_bool)
                .unwrap_or(prov.configured);
            if !lm_enabled {
                ("Disabled", Tone::Neutral)
            } else if connected {
                ("Connected", Tone::Success)
            } else {
                ("Offline", Tone::Warning)
            }
        } else if prov.catalog_state() == Some("unreachable") {
            ("Unreachable", Tone::Warning)
        } else if uses_client_login(status) {
            ("Signed in", Tone::Success)
        } else if connected {
            ("Connected", Tone::Success)
        } else if saving {
            ("Saving…", Tone::Neutral)
        } else if connecting {
            ("Connecting…", Tone::Neutral)
        } else {
            ("Not connected", Tone::Neutral)
        };

        let pid_toggle = prov.id.clone();
        let trigger = k
            .interactive(
                row()
                    .key(format!("ob-prov-trigger-{}", prov.id))
                    .role("button")
                    .label(display_name)
                    .expanded(expanded)
                    .w_full()
                    .px(layout::SPACE_LG)
                    .py(layout::SPACE_MD - 1.0)
                    .gap(layout::ROW_GAP)
                    .center_y()
                    .child(entity_icon(s, None, display_name, EntityIconSize::Sm, k, t))
                    .child(
                        text(display_name)
                            .font(t.body)
                            .color(t.text_base)
                            .grow(1.0)
                            .shrink()
                            .truncate()
                            .a11y_hidden(),
                    )
                    .child(status_badge(k, t, badge_label, badge_tone))
                    .child(
                        crate::views::disclosure_chevron(
                            &settings_icons::CHEVRON_RIGHT,
                            expanded,
                            layout::ICON_SM,
                            k.motion.disclosure,
                        )
                        .color(t.text_muted)
                        .a11y_hidden(),
                    ),
            )
            .on_press({
                let order_snapshot = current_order.clone();
                move |s: &mut AppState| {
                    let already = s.shell_ui.onboarding_expanded_provider.as_deref()
                        == Some(pid_toggle.as_str());
                    if already {
                        s.shell_ui.onboarding_expanded_provider = None;
                        s.shell_ui.onboarding_provider_order.clear();
                    } else {
                        if s.shell_ui.onboarding_provider_order.is_empty() {
                            s.shell_ui.onboarding_provider_order = order_snapshot.clone();
                        }
                        s.shell_ui.onboarding_expanded_provider = Some(pid_toggle.clone());
                    }
                    s.shell_ui.onboarding_api_key_edit = TextEdit::new("");
                    s.shell_ui.onboarding_api_key_revealed = false;
                    s.shell_ui.onboarding_oauth_code_edit = TextEdit::new("");
                }
            });

        // Open/closed reads from the chevron and the revealed controls; no accent outline.
        let mut prov_card = col().w_full().child(trigger);

        if expanded {
            prov_card = prov_card.child(
                build_expanded_provider_controls(
                    s,
                    prov,
                    display_name,
                    status,
                    active_ws,
                    active_ws_id,
                    k,
                    t,
                )
                .key(format!("ob-prov-body-{}", prov.id))
                .transition(motion.fold_body_transition()),
            );
        }

        list_col = list_col.child(
            content_card(t, prov_card)
                .key(format!("ob-prov-card-{}", prov.id))
                .fold_glide(motion.fold_spring())
                .fold_feather(14.0),
        );
    }

    let scroll_list = k.scroll_bar(
        col()
            .key("onboarding-provider-scroll")
            .w_full()
            .max_h(416.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(12.0)
            .child(list_col),
    );

    let body = col()
        .w_full()
        .gap(16.0)
        .child(step_header(
            "Connect a provider",
            if connected_count > 0 {
                "Continue to choose a default model, or connect another provider."
            } else {
                "Sign in with an installed client or add an API key."
            },
            Some(count_badge),
            t,
        ))
        .child(scroll_list);

    let can_continue =
        connected_count > 0 && active_ws_id.is_some_and(|id| s.is_workspace_ws_connected(id));
    let footer = step_footer(
        back_button(1, k),
        primary_button("Continue")
            .disabled(!can_continue)
            .on_press(|s: &mut AppState| {
                sync_connected_workspace_defaults(s);
                set_onboarding_step(s, 3);
                s.dispatch(Action::Shell(ShellAction::CompleteOnboardingStep(
                    "step-3".to_owned(),
                )));
            })
            .build(k)
            .key("onboarding-continue")
            .transition(Transition::none()),
    );

    (body, footer)
}

#[allow(clippy::too_many_arguments)]
fn build_expanded_provider_controls(
    s: &AppState,
    prov: &ProviderSummary,
    display_name: &str,
    status: Option<&ProviderStatusSummary>,
    active_ws: Option<&WorkspaceRecord>,
    active_ws_id: Option<&str>,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let mut detail = col()
        .w_full()
        .px(layout::SPACE_LG)
        .pb(layout::SPACE_LG)
        .pt(layout::SPACE_MD)
        .gap(layout::SPACE_MD)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted);

    let Some(ws_id) = active_ws_id else {
        return detail.child(
            text("Select a project folder on the previous step first so Cowork can save credentials.")
                .font(t.caption)
                .color(t.text_muted)
                .wrap(),
        );
    };

    let connected = s.is_workspace_ws_connected(ws_id);
    if prov.id == "lmstudio" {
        let lm_enabled = active_ws
            .and_then(|w| w.defaults.get("lmStudioEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(prov.configured);
        let ws_toggle = ws_id.to_owned();
        let ws_check = ws_id.to_owned();
        let ws_start = ws_id.to_owned();

        let mut lm_detail = detail
            .child(
                text("LM Studio runs models locally on your computer. Connect it to expose your local models in Cowork.")
                    .font(t.caption)
                    .color(t.text_muted)
                    .wrap(),
            )
            .child(
                row()
                    .w_full()
                    .gap(layout::SPACE_SM)
                    .flex_wrap()
                    .center_y()
                    .child(
                        secondary_button(if lm_enabled { "Disable" } else { "Connect" })
                        .disabled(!connected)
                            .on_press(move |s: &mut AppState| {
                                s.dispatch(Action::Settings(SettingsAction::SetLmStudioEnabled {
                                    workspace_id: ws_toggle.clone(),
                                    enabled: !lm_enabled,
                                }));
                            })
                            .build(k),
                    )
                    .child(
                        secondary_button("Check server")
                        .disabled(!connected)
                            .on_press(move |s: &mut AppState| {
                                s.dispatch(Action::Settings(SettingsAction::CheckLmStudioStatus {
                                    workspace_id: ws_check.clone(),
                                    base_url: None,
                                }));
                            })
                            .build(k),
                    )
                    .child(
                        ghost_button("Start server")
                        .disabled(!connected)
                            .on_press(move |s: &mut AppState| {
                                s.dispatch(Action::Settings(SettingsAction::StartLmStudio {
                                    workspace_id: ws_start.clone(),
                                    base_url: None,
                                }));
                            })
                            .build(k),
                    ),
            );
        if let Some(local_status) = s.lmstudio_local_status.as_ref() {
            let running = local_status
                .get("running")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let status_msg = local_status
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if running {
                        "LM Studio server is reachable.".to_string()
                    } else {
                        "LM Studio server is not reachable.".to_string()
                    }
                });
            lm_detail = lm_detail.child(
                text(status_msg)
                    .font(t.caption)
                    .color(if running { t.text_base } else { t.danger })
                    .wrap(),
            );
        }
        return lm_detail;
    }

    let methods = resolved_auth_methods(s, &prov.id);
    // The onboarding field sets the model provider's primary key, never an optional tool key.
    let api_method = methods.iter().find(|m| {
        m.method_type == "api"
            && m.id == "api_key"
            && m.fields.as_deref().is_none_or(<[_]>::is_empty)
    });
    let oauth_method = methods.iter().find(|m| m.method_type == "oauth");
    if let Some(sign_in) = client_sign_in_row(prov, status, ws_id, k, t) {
        detail = detail.child(sign_in);
    }
    if let Some(method) = api_method
        && !uses_client_login(status)
    {
        let method_id = method.id.clone();
        let saving = s.is_provider_api_key_saving(ws_id, &prov.id);
        let key_empty = s.shell_ui.onboarding_api_key_edit.text.trim().is_empty();
        let ws_save = ws_id.to_owned();
        let prov_save = prov.id.clone();
        let ws_submit = ws_save.clone();
        let prov_submit = prov_save.clone();
        let method_submit = method_id.clone();

        let saved_mask = status.and_then(|st| st.saved_api_key_mask.as_deref());
        let mask_non_empty = saved_mask.filter(|m| !m.trim().is_empty());
        let mut label_row = row()
            .w_full()
            .justify_between()
            .center_y()
            .child(text("API key").font(k.ty.small_medium).color(t.text_muted));
        if let Some(mask) = mask_non_empty {
            label_row =
                label_row.child(status_badge(k, t, format!("Saved ({mask})"), Tone::Success));
        }

        let input = el()
            .key("onboarding-provider-api-key")
            .grow(1.0)
            .min_w(180.0)
            .shrink()
            .child(
                FilledInput::new(
                    TextInput::new(&s.shell_ui.onboarding_api_key_edit)
                        .label(format!("{display_name} API key"))
                        .placeholder(if mask_non_empty.is_some() {
                            "Enter replacement API key…"
                        } else {
                            "Paste your API key…"
                        })
                        .secure()
                        .revealed(s.shell_ui.onboarding_api_key_revealed)
                        .on_edit(|s: &mut AppState| &mut s.shell_ui.onboarding_api_key_edit)
                        .on_submit(move |s: &mut AppState, _| {
                            if s.is_provider_api_key_saving(&ws_submit, &prov_submit)
                                || !s.is_workspace_ws_connected(&ws_submit)
                            {
                                return;
                            }
                            let val = s.shell_ui.onboarding_api_key_edit.text.trim().to_owned();
                            if !val.is_empty() {
                                s.dispatch(Action::Settings(
                                    SettingsAction::SetProviderApiKeyForMethod {
                                        workspace_id: ws_submit.clone(),
                                        provider: prov_submit.clone(),
                                        method_id: method_submit.clone(),
                                        api_key: val,
                                    },
                                ));
                                s.shell_ui.onboarding_api_key_edit = TextEdit::new("");
                                s.shell_ui.onboarding_api_key_revealed = false;
                            }
                        }),
                    &s.shell_ui.onboarding_api_key_edit,
                )
                .build(k, t),
            );

        let reveal_btn = IconButton::new(if s.shell_ui.onboarding_api_key_revealed {
            &settings_icons::EYE_OFF
        } else {
            &settings_icons::EYE
        })
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(if s.shell_ui.onboarding_api_key_revealed {
            "Hide API key"
        } else {
            "Reveal API key"
        })
        .on_press(|s: &mut AppState| {
            s.shell_ui.onboarding_api_key_revealed = !s.shell_ui.onboarding_api_key_revealed;
        })
        .build(k);

        detail = detail.child(
            col().w_full().gap(6.0).child(label_row).child(
                row()
                    .w_full()
                    .gap(layout::SPACE_SM)
                    .flex_wrap()
                    .center_y()
                    .child(input)
                    .child(reveal_btn)
                    .child(
                        primary_button(if saving { "Saving…" } else { "Save key" })
                            .icon(&settings_icons::KEY)
                            .disabled(!connected || key_empty || saving)
                            .on_press(move |s: &mut AppState| {
                                if s.is_provider_api_key_saving(&ws_save, &prov_save)
                                    || !s.is_workspace_ws_connected(&ws_save)
                                {
                                    return;
                                }
                                let val = s.shell_ui.onboarding_api_key_edit.text.trim().to_owned();
                                if !val.is_empty() {
                                    s.dispatch(Action::Settings(
                                        SettingsAction::SetProviderApiKeyForMethod {
                                            workspace_id: ws_save.clone(),
                                            provider: prov_save.clone(),
                                            method_id: method_id.clone(),
                                            api_key: val,
                                        },
                                    ));
                                    s.shell_ui.onboarding_api_key_edit = TextEdit::new("");
                                    s.shell_ui.onboarding_api_key_revealed = false;
                                }
                            })
                            .build(k),
                    ),
            ),
        );
    }

    if let Some(method) = oauth_method
        && !uses_client_login(status)
    {
        let ws_oauth = ws_id.to_owned();
        let prov_oauth = prov.id.clone();
        let ws_cb = ws_id.to_owned();
        let prov_cb = prov.id.clone();
        let method_id = method.id.clone();
        let requires_code = method.oauth_mode.as_deref() == Some("code");
        let code_empty = s.shell_ui.onboarding_oauth_code_edit.text.trim().is_empty();

        let mut oauth_col = col().key("onboarding-provider-oauth").w_full().gap(6.0);
        if api_method.is_some() {
            oauth_col = oauth_col.child(hairline(t)).child(el().h(layout::SPACE_XS));
        }
        let mut oauth_actions = row()
            .w_full()
            .gap(layout::SPACE_SM)
            .flex_wrap()
            .center_y()
            .child(
                secondary_button("Sign in")
                    .disabled(!connected)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Settings(SettingsAction::StartProviderAuth {
                            workspace_id: ws_oauth.clone(),
                            provider: prov_oauth.clone(),
                        }));
                    })
                    .build(k),
            );
        if requires_code {
            oauth_actions = oauth_actions
                .child(
                    FilledField::new(&s.shell_ui.onboarding_oauth_code_edit)
                        .label("OAuth authorization code")
                        .placeholder("Paste code if prompted…")
                        .width(272.0)
                        .on_edit(|s: &mut AppState| &mut s.shell_ui.onboarding_oauth_code_edit)
                        .build(k, t)
                        .key("onboarding-provider-oauth-code"),
                )
                .child(
                    secondary_button("Submit")
                        .disabled(!connected || code_empty)
                        .on_press(move |s: &mut AppState| {
                            let code = s.shell_ui.onboarding_oauth_code_edit.text.trim().to_owned();
                            if !code.is_empty() {
                                s.dispatch(Action::Settings(
                                    SettingsAction::CompleteProviderAuthCallback {
                                        workspace_id: ws_cb.clone(),
                                        provider: prov_cb.clone(),
                                        method_id: method_id.clone(),
                                        callback_input: code,
                                    },
                                ));
                                s.shell_ui.onboarding_oauth_code_edit = TextEdit::new("");
                            }
                        })
                        .build(k),
                );
        }
        oauth_col = oauth_col
            .child(
                text("Browser sign-in")
                    .font(k.ty.small_medium)
                    .color(t.text_muted),
            )
            .child(oauth_actions);

        if let Some(ch) = extract_challenge(s, &prov.id) {
            let inner = ch.get("challenge").unwrap_or(ch);
            if let Some(instr) = inner
                .get("instructions")
                .and_then(Value::as_str)
                .filter(|txt| !txt.trim().is_empty())
            {
                oauth_col = oauth_col.child(text(instr).font(t.caption).color(t.text_muted).wrap());
            }
            if let Some(safe_url) = inner
                .get("url")
                .and_then(Value::as_str)
                .and_then(safe_auth_link)
            {
                oauth_col = oauth_col.child(
                    row().child(
                        ghost_button("Open verification link")
                            .control_size(ControlSize::Small)
                            .icon(&icons::EXTERNAL_LINK)
                            .on_press(move |s: &mut AppState| {
                                s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(
                                    safe_url.clone(),
                                )));
                            })
                            .build(k),
                    ),
                );
            }
        }

        detail = detail.child(oauth_col);
    }

    detail
}

fn build_defaults_step(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    select_overlays: &mut Vec<El>,
) -> (El, El) {
    let candidates = onboarding_workspaces(s);
    let active_ws = active_onboarding_workspace(s, &candidates);
    let ws_label = active_ws
        .map(workspace_display_name)
        .unwrap_or_else(|| "your workspace".to_owned());

    let providers = catalog_or_fallback(s);
    let statuses = provider_statuses(s, active_ws);
    let sorted = sort_and_filter_providers(&providers, statuses, "");
    let connected: Vec<&ProviderSummary> = sorted
        .iter()
        .copied()
        .filter(|p| {
            let st = statuses.iter().find(|st| st.provider == p.id);
            is_provider_connected(p, st, active_ws)
        })
        .collect();
    let selectable_providers: Vec<&ProviderSummary> = if connected.is_empty() {
        sorted
    } else {
        connected
    };

    let raw_prov_id = active_ws
        .and_then(|w| w.default_provider.as_deref())
        .unwrap_or("");
    let effective_provider = selectable_providers
        .iter()
        .copied()
        .find(|p| p.id == raw_prov_id)
        .or_else(|| selectable_providers.first().copied());

    let effective_prov_id = effective_provider
        .map(|p| p.id.clone())
        .unwrap_or_else(|| "anthropic".to_owned());
    let effective_prov_name = effective_provider
        .map(|p| {
            if p.name.trim().is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            }
        })
        .unwrap_or_else(|| "Anthropic".to_owned());

    let motion = s.motion_tokens();
    let prov_pairs: Vec<(String, String, Option<String>)> = selectable_providers
        .iter()
        .map(|p| {
            let lbl = if p.name.trim().is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            };
            let mut models_sorted: Vec<_> = p.models.iter().collect();
            models_sorted.sort_by(|a, b| compare_models_for_display(a, b));
            let first_m = models_sorted
                .iter()
                .find(|m| m.enabled)
                .or_else(|| models_sorted.first())
                .map(|m| m.id.clone());
            (lbl, p.id.clone(), first_m)
        })
        .collect();

    let prov_open =
        s.shell_ui.onboarding_open_select.as_deref() == Some("onboarding-default-provider");
    let ws_for_prov = active_ws.map(|w| w.id.clone());
    let mut prov_select = SelectTrigger::new(Some(effective_prov_name.as_str()))
        .label("Default provider")
        .width(ONBOARDING_SELECT_WIDTH)
        .disabled(ws_for_prov.is_none() || prov_pairs.is_empty())
        .open(prov_open)
        .on_click(|s: &mut AppState| {
            let open =
                s.shell_ui.onboarding_open_select.as_deref() == Some("onboarding-default-provider");
            s.shell_ui.onboarding_open_select = if open {
                None
            } else {
                Some("onboarding-default-provider".to_owned())
            };
        })
        .build(k, t)
        .key("onboarding-default-provider");
    if prov_open {
        prov_select = prov_select.outline(
            layout::FOCUS_RING_WIDTH,
            -layout::FOCUS_RING_WIDTH,
            t.focus_ring,
        );
        let rows: Vec<El> = prov_pairs
            .iter()
            .map(|(lbl, pid, first_m)| {
                let ws_pick = ws_for_prov.clone();
                let pid_pick = pid.clone();
                let first_pick = first_m.clone();
                let is_selected = pid == &effective_prov_id;
                MenuRow::new(lbl.clone())
                    .selected(is_selected)
                    .on_click(move |s: &mut AppState| {
                        s.shell_ui.onboarding_open_select = None;
                        let Some(ws_id) = &ws_pick else {
                            return;
                        };
                        let next_model = s
                            .default_model_by_provider
                            .get(&pid_pick)
                            .cloned()
                            .filter(|m| !m.trim().is_empty())
                            .or_else(|| first_pick.clone())
                            .unwrap_or_default();
                        let mut patch = serde_json::Map::new();
                        patch.insert(
                            "defaultProvider".to_owned(),
                            Value::String(pid_pick.clone()),
                        );
                        if !next_model.is_empty() {
                            patch.insert(
                                "defaultModel".to_owned(),
                                Value::String(next_model.clone()),
                            );
                            patch.insert(
                                "defaultPreferredChildModel".to_owned(),
                                Value::String(next_model.clone()),
                            );
                            patch.insert(
                                "defaultPreferredChildModelRef".to_owned(),
                                Value::String(format!("{pid_pick}:{next_model}")),
                            );
                        }
                        s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                            workspace_id: ws_id.clone(),
                            defaults: Value::Object(patch),
                        }));
                    })
                    .build(k, t)
                    .key(format!("onboarding-provider-opt-{pid}"))
            })
            .collect();
        let menu_content = if rows.len() > 8 {
            vec![
                k.scroll_bar(
                    col()
                        .w_full()
                        .max_h(260.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .children(rows),
                ),
            ]
        } else {
            rows
        };
        select_overlays.push(
            menu_card(k, t, menu_content)
                .key("onboarding-default-provider-menu")
                .min_w(ONBOARDING_SELECT_WIDTH)
                .max_w(280.0)
                .focus_group()
                .anchored_fit(
                    "onboarding-default-provider",
                    Side::Bottom,
                    Align::Start,
                    4.0,
                )
                .transition(Transition::none()),
        );
        motion.polish_pushed_popover(select_overlays, false);
    }

    let total_model_count = effective_provider.map_or(0, |p| p.models.len());
    let enabled_model_count =
        effective_provider.map_or(0, |p| p.models.iter().filter(|m| m.enabled).count());
    let mut model_opts: Vec<(String, String)> = effective_provider
        .map(|p| {
            let mut sorted_models: Vec<_> = p.models.iter().collect();
            sorted_models.sort_by(|a, b| compare_models_for_display(a, b));
            let enabled: Vec<(String, String)> = sorted_models
                .iter()
                .filter(|m| m.enabled)
                .map(|m| (m.id.clone(), model_display_name(m).to_owned()))
                .collect();
            if enabled.is_empty() {
                sorted_models
                    .iter()
                    .map(|m| (m.id.clone(), model_display_name(m).to_owned()))
                    .collect()
            } else {
                enabled
            }
        })
        .unwrap_or_default();

    let saved_model = active_ws
        .and_then(|w| w.default_model.clone())
        .filter(|m| !m.trim().is_empty())
        .or_else(|| s.default_model_by_provider.get(&effective_prov_id).cloned())
        .or_else(|| model_opts.first().map(|(id, _)| id.clone()))
        .unwrap_or_default();

    if !saved_model.is_empty() && !model_opts.iter().any(|(id, _)| id == &saved_model) {
        let label = effective_provider
            .and_then(|p| p.models.iter().find(|m| m.id == saved_model))
            .map(|m| model_display_name(m).to_owned())
            .unwrap_or_else(|| saved_model.clone());
        model_opts.insert(0, (saved_model.clone(), label));
    }
    let saved_model_label = if saved_model.is_empty() {
        None
    } else {
        Some(
            model_opts
                .iter()
                .find(|(id, _)| id == &saved_model)
                .map(|(_, lbl)| lbl.as_str())
                .unwrap_or(saved_model.as_str()),
        )
    };
    let mod_open = s.shell_ui.onboarding_open_select.as_deref() == Some("onboarding-default-model");
    let ws_for_mod = active_ws.map(|w| w.id.clone());
    let pid_for_mod = effective_prov_id.clone();

    let mut model_select = SelectTrigger::new(saved_model_label)
        .label("Default model")
        .width(ONBOARDING_SELECT_WIDTH)
        .disabled(ws_for_mod.is_none() || model_opts.is_empty())
        .open(mod_open)
        .on_click(|s: &mut AppState| {
            let open =
                s.shell_ui.onboarding_open_select.as_deref() == Some("onboarding-default-model");
            s.shell_ui.onboarding_open_select = if open {
                None
            } else {
                Some("onboarding-default-model".to_owned())
            };
        })
        .build(k, t)
        .key("onboarding-default-model");
    if mod_open {
        model_select = model_select.outline(
            layout::FOCUS_RING_WIDTH,
            -layout::FOCUS_RING_WIDTH,
            t.focus_ring,
        );
        let rows: Vec<El> = model_opts
            .iter()
            .map(|(mid, lbl)| {
                let ws_pick = ws_for_mod.clone();
                let pid_pick = pid_for_mod.clone();
                let mid_pick = mid.clone();
                let is_selected = mid == &saved_model;
                MenuRow::new(lbl.clone())
                    .selected(is_selected)
                    .on_click(move |s: &mut AppState| {
                        s.shell_ui.onboarding_open_select = None;
                        let Some(ws_id) = &ws_pick else {
                            return;
                        };
                        s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                            workspace_id: ws_id.clone(),
                            defaults: json!({
                                "defaultModel": mid_pick,
                                "defaultPreferredChildModel": mid_pick,
                                "defaultPreferredChildModelRef": format!("{pid_pick}:{mid_pick}"),
                            }),
                        }));
                    })
                    .build(k, t)
                    .key(format!("onboarding-model-opt-{mid}"))
            })
            .collect();
        let menu_content = if rows.len() > 8 {
            vec![
                k.scroll_bar(
                    col()
                        .w_full()
                        .max_h(260.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .children(rows),
                ),
            ]
        } else {
            rows
        };
        select_overlays.push(
            menu_card(k, t, menu_content)
                .key("onboarding-default-model-menu")
                .min_w(ONBOARDING_SELECT_WIDTH)
                .max_w(280.0)
                .focus_group()
                .anchored_fit("onboarding-default-model", Side::Bottom, Align::Start, 4.0)
                .transition(Transition::none()),
        );
        motion.polish_pushed_popover(select_overlays, false);
    }

    let model_description = if total_model_count > enabled_model_count {
        format!(
            "Can be switched per chat in the chat bar. Showing {enabled_model_count} of {total_model_count} enabled models."
        )
    } else {
        "Can be switched per chat in the chat bar.".to_owned()
    };
    let model_control = if total_model_count > enabled_model_count && ws_for_mod.is_some() {
        let pid_manage = effective_prov_id.clone();
        col().items_end().gap(4.0).child(model_select).child(
            ghost_button("Manage models")
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    s.shell_ui.onboarding_open_select = None;
                    open_manage_models(s, &pid_manage);
                })
                .build(k)
                .key("onboarding-manage-models"),
        )
    } else {
        model_select
    };

    let enable_mcp = active_ws.map(|w| w.default_enable_mcp).unwrap_or(true);
    let enable_backups = active_ws
        .map(|w| w.default_backups_enabled)
        .unwrap_or(false);
    let ws_mcp = active_ws.map(|w| w.id.clone());
    let ws_bkp = active_ws.map(|w| w.id.clone());

    let mcp_switch = settings_switch(enable_mcp, "MCP servers")
        .disabled(ws_mcp.is_none())
        .on_toggle(move |s: &mut AppState| {
            if let Some(ws_id) = &ws_mcp {
                s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                    workspace_id: ws_id.clone(),
                    defaults: json!({ "defaultEnableMcp": !enable_mcp }),
                }));
            }
        })
        .build(k);
    let backups_switch = settings_switch(enable_backups, "Backups")
        .disabled(ws_bkp.is_none())
        .on_toggle(move |s: &mut AppState| {
            if let Some(ws_id) = &ws_bkp {
                s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                    workspace_id: ws_id.clone(),
                    defaults: json!({ "defaultBackupsEnabled": !enable_backups }),
                }));
            }
        })
        .build(k);

    let defaults_card = content_card(
        t,
        col().w_full().px(layout::SPACE_LG).child(setting_group(
            t,
            [
                SettingRow::new("Default provider")
                    .description("Provider used when starting new chats.")
                    .control(prov_select)
                    .build(k, t),
                SettingRow::new("Default model")
                    .description(model_description)
                    .control(model_control)
                    .build(k, t),
                SettingRow::new("MCP servers")
                    .description("Allow external tool servers configured for this workspace.")
                    .control(mcp_switch)
                    .build(k, t),
                SettingRow::new("Backups")
                    .description("Opt-in recovery snapshots before workspace edits.")
                    .control(backups_switch)
                    .build(k, t),
            ],
        )),
    )
    .key("onboarding-defaults-card")
    .transition(Transition::none());

    let body = col()
        .w_full()
        .gap(16.0)
        .child(step_header(
            "Review defaults",
            format!("Defaults for {ws_label}. You can always change these later in Settings."),
            None,
            t,
        ))
        .child(defaults_card);

    let footer = step_footer(
        back_button(2, k),
        primary_button("Continue")
            .on_press(|s: &mut AppState| {
                sync_connected_workspace_defaults(s);
                set_onboarding_step(s, 4);
                s.dispatch(Action::Shell(ShellAction::CompleteOnboardingStep(
                    "step-4".to_owned(),
                )));
            })
            .build(k)
            .key("onboarding-continue")
            .transition(Transition::none()),
    );

    (body, footer)
}

fn build_first_thread_step(s: &AppState, k: &Kit, t: &ThemeTokens) -> (El, El) {
    let candidates = onboarding_workspaces(s);
    let active_ws = active_onboarding_workspace(s, &candidates);
    let active_ws_id = active_ws.map(|w| w.id.clone());

    let root_entries = active_ws
        .and_then(|ws| s.explorer_entries(&ws.id, "."))
        .unwrap_or_default();
    let mut prompts_col = col().w_full().gap(layout::SPACE_SM);
    for (idx, starter) in crate::views::chat::model::landing_starter_prompts(&[], root_entries)
        .take(3)
        .enumerate()
    {
        let prompt_msg = starter.prompt.to_owned();
        let ws_target = active_ws_id.clone();

        let prompt_card = TileCard::new(starter.label)
            .icon(&icons::MESSAGE)
            .subtitle(starter.detail)
            .trailing(
                icon(&icons::ARROW_RIGHT, layout::ICON_SM)
                    .color(t.text_faint)
                    .a11y_hidden(),
            )
            .on_click(move |s: &mut AppState| {
                if let Some(ws_id) = &ws_target {
                    s.dispatch(Action::Navigate(NavAction::SelectWorkspace(ws_id.clone())));
                    s.dispatch(Action::Shell(ShellAction::SetLandingWorkspace(Some(
                        ws_id.clone(),
                    ))));
                }
                s.dispatch(Action::Shell(ShellAction::CompleteOnboardingStep(
                    "step-5".to_owned(),
                )));
                s.dispatch(Action::Shell(ShellAction::CompleteOnboarding));
                s.dispatch(Action::Chat(ChatAction::SendMessage {
                    thread_id: None,
                    text: prompt_msg.clone(),
                    busy_policy: ThreadBusyPolicy::Queue,
                    attachments: Vec::new(),
                    references: Vec::new(),
                }));
            })
            .build(k, t)
            .key(format!("onboarding-starter-{idx}"))
            .transition(Transition::none());

        prompts_col = prompts_col.child(prompt_card);
    }

    let mut body = col().w_full().gap(16.0).child(step_header(
        "Start your first chat",
        "Pick a starter prompt or open a blank chat.",
        None,
        t,
    ));

    if let Some(err) = s.shell_ui.onboarding_completion_error.as_deref() {
        body = body.child(
            el().w_full()
                .px(layout::SPACE_MD)
                .py(layout::FIELD_PX)
                .radius(layout::RADIUS_MD)
                .fill(Tone::Danger.fill(k, t))
                .child(text(err).font(t.caption).color(Tone::Danger.ink(t)).wrap()),
        );
    }

    body = body.child(prompts_col);

    let ws_blank = active_ws_id.clone();
    let finish_label = if ws_blank.is_some() {
        "Start blank chat"
    } else {
        "Finish setup"
    };

    let footer = step_footer(
        back_button(3, k),
        primary_button(finish_label)
            .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                s.dispatch(Action::Shell(ShellAction::CompleteOnboardingStep(
                    "step-5".to_owned(),
                )));
                s.dispatch(Action::Shell(ShellAction::CompleteOnboarding));
                if let Some(ws_id) = &ws_blank {
                    s.dispatch_tx(
                        Action::Navigate(NavAction::OpenNewChat {
                            workspace_id: Some(ws_id.clone()),
                        }),
                        tx,
                    );
                }
            })
            .build(k)
            .key("onboarding-finish-setup")
            .transition(Transition::none()),
    );

    (body, footer)
}

fn push_skip_confirm_dialog(k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let desc = "You haven't finished adding a workspace or connecting a model provider yet. You can reopen guided setup anytime from Settings → Diagnostics.";

    let footer = row()
        .w_full()
        .pt(layout::SPACE_XS)
        .gap(layout::SPACE_SM)
        .child(spacer())
        .child(
            secondary_button("Skip for now")
                .on_press(|s: &mut AppState| {
                    s.shell_ui.onboarding_confirm_discard = false;
                    s.dispatch(Action::Shell(ShellAction::SkipOnboarding));
                })
                .build(k)
                .key("onboarding-skip-anyway"),
        )
        .child(
            primary_button("Continue setup")
                .on_press(|s: &mut AppState| {
                    s.shell_ui.onboarding_confirm_discard = false;
                })
                .build(k)
                .key("onboarding-keep-setup"),
        );

    Dialog::new("onboarding-skip-confirm", "Skip setup?")
        .open(true)
        .width(420.0)
        .fit()
        .click_outside(true)
        .on_close(|s: &mut AppState| {
            s.shell_ui.onboarding_confirm_discard = false;
        })
        .child(
            col()
                .w_full()
                .px(layout::SPACE_LG)
                .pb(layout::SPACE_LG)
                .gap(layout::SPACE_MD)
                .child(text(desc).font(t.body).color(t.text_muted).wrap())
                .child(footer),
        )
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rune::render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer, write_png};
    use rune::{Cx, El, Env, Key, KeyEvent, Mods, Runtime, TextEdit, Tx};
    use serde_json::json;

    use super::*;
    use crate::actions::StoreEvent;
    use crate::router::{SettingsPageId, ViewId};
    use crate::state::{PersistedDesktopState, ProviderModelSummary, WorkspaceRuntime};
    use crate::theme::{self, ThemePreference};

    const SNAP_VIEWPORT: (f32, f32) = (1280.0, 820.0);

    fn test_shell_root(state: &AppState, cx: &mut Cx<AppState>) -> El {
        let dark = state.effective_dark(cx.system_dark());
        let (k, t) = theme::build_kit_with_accent(
            dark,
            state.desktop_settings.reduced_transparency,
            state.desktop_settings.high_contrast,
            state.desktop_settings.accent_palette,
        );
        cx.foreground(t.text_base);
        cx.focus_ring(2.0, 2.5, t.focus_ring);
        cx.web_focus();
        crate::views::shell::view(state, cx, &k, &t)
    }

    fn render_offscreen_rgba(
        gpu: &Gpu,
        renderer: &mut Renderer,
        rt: &mut Runtime<AppState>,
        dark: bool,
    ) -> Vec<u8> {
        let scale = rt.env().scale;
        let dw = (SNAP_VIEWPORT.0 * scale) as u32;
        let dh = (SNAP_VIEWPORT.1 * scale) as u32;
        let target = Offscreen::new(&gpu.device, dw, dh);

        renderer.upload_images(&gpu.device, &gpu.queue, &mut rt.images);
        renderer.prepare(
            &gpu.device,
            &gpu.queue,
            &mut rt.text.atlas,
            &rt.instances,
            (dw, dh),
        );
        let tokens = theme::resolve_tokens_with_accent(
            dark,
            rt.state.desktop_settings.reduced_transparency,
            rt.state.desktop_settings.high_contrast,
            rt.state.desktop_settings.accent_palette,
        );
        let clear = [
            tokens.panel_bg.r,
            tokens.panel_bg.g,
            tokens.panel_bg.b,
            tokens.panel_bg.a,
        ];
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &target.view, clear);
        target.copy(&mut enc);
        renderer.submit(&gpu.queue, enc);
        target.read(&gpu.device)
    }

    fn maybe_save_snap(name: &str, rgba: &[u8], scale: f32) {
        let Ok(dir) = std::env::var("COWORK_ONBOARDING_SNAP_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create onboarding snap dir");
        let dw = (SNAP_VIEWPORT.0 * scale) as u32;
        let dh = (SNAP_VIEWPORT.1 * scale) as u32;
        write_png(&dir.join(format!("{name}.png")), dw, dh, rgba).expect("write onboarding png");
    }

    fn click_key(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("expected interactive element `{key}` in onboarding"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn sample_workspace() -> WorkspaceRecord {
        WorkspaceRecord {
            id: "ws-demo".into(),
            name: "agent-coworker".into(),
            path: "/Users/mweinbach/Projects/agent-coworker".into(),
            default_provider: Some("anthropic".into()),
            default_model: Some("claude-sonnet-4-5".into()),
            default_enable_mcp: true,
            defaults: json!({
                "mcpEnabled": true,
                "backupEnabled": false,
            }),
            ..Default::default()
        }
    }

    fn base_state(dark: bool) -> AppState {
        let mut s = AppState::default();
        s.desktop_settings.theme = if dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        s
    }

    fn populated_state(dark: bool) -> AppState {
        let mut s = base_state(dark);
        s.workspaces.push(sample_workspace());
        s.active_workspace_id = Some("ws-demo".into());
        s.workspace_socket_by_id
            .insert("ws-demo".into(), crate::ws::WsConnectionState::Connected);
        s.workspace_runtime_by_id.insert(
            "ws-demo".into(),
            WorkspaceRuntime {
                server_state: ServerLifecycleState::Running {
                    port: 4100,
                    ws_url: "ws://127.0.0.1:4100".into(),
                },
                provider_statuses: vec![ProviderStatusSummary {
                    provider: "anthropic".into(),
                    connected: true,
                    saved_api_key_mask: Some("sk-ant-•••9f2a".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        s
    }

    #[test]
    fn onboarding_offers_only_the_providers_declared_auth_controls() {
        for id in [
            "google",
            "openai",
            "anthropic",
            "claude-sdk",
            "antigravity-acp",
            "codex-cli",
        ] {
            let mut s = populated_state(false);
            s.shell_ui.onboarding_step = 2;
            s.shell_ui.onboarding_expanded_provider = Some(id.into());
            s.provider_catalog = fallback_providers()
                .into_iter()
                .filter(|p| p.id == id)
                .collect();
            let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.presented("onboarding-provider-api-key").is_some(),
                id != "codex-cli",
                "{id}"
            );
            assert_eq!(
                rt.presented("onboarding-provider-oauth").is_some(),
                id == "codex-cli",
                "{id}"
            );
            assert!(
                rt.presented("onboarding-provider-oauth-code").is_none(),
                "{id}"
            );
        }
    }

    #[test]
    fn models_retries_the_active_chat_and_clears_the_notice_after_reconnecting() {
        use crate::actions::NativeCommand;
        use crate::ws::WsConnectionState;

        let mut s = populated_state(false);
        s.workspaces[0].one_off_chat = true;
        let mut older = sample_workspace();
        older.id = "older".into();
        older.one_off_chat = true;
        s.workspaces.insert(0, older);
        s.workspace_runtime_by_id
            .entry("older".into())
            .or_default()
            .provider_errors
            .insert(
                "cowork/provider/catalog/read".into(),
                "Unrelated failure".into(),
            );
        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Models,
        ))));
        let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(false, 1.0));
        let frame = |rt: &mut Runtime<AppState>| {
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
        };
        frame(&mut rt);
        assert!(rt.presented("provider-notice").is_none());
        let socket = |rt: &mut Runtime<AppState>, state| {
            rt.update(|s, _| {
                s.apply_store_event(StoreEvent::WsStateChanged {
                    workspace_id: "ws-demo".into(),
                    epoch: 2,
                    state,
                })
            });
            frame(rt);
        };
        socket(
            &mut rt,
            WsConnectionState::Exhausted {
                reason: "Connection timed out".into(),
            },
        );
        assert!(rt.presented("provider-notice").is_some());
        click_key(&mut rt, "provider-retry");
        assert!(rt.state.services.emitted_native_commands.iter().any(|command| matches!(
            command, NativeCommand::StartWorkspaceServer {workspace_id, ..} if workspace_id == "ws-demo"
        )));
        assert!(rt.presented("provider-retry").is_none());
        assert!(rt.presented("provider-notice").is_some());
        socket(&mut rt, WsConnectionState::Connected);
        assert!(rt.presented("provider-notice").is_none());
    }

    #[test]
    fn guided_onboarding_five_step_flow_skip_dialog_and_restart() {
        let s = base_state(false);

        let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        // Step 0: Welcome — dismissing while incomplete opens confirmation dialog first.
        click_key(&mut rt, "onboarding-not-now");
        assert!(rt.state.shell_ui.onboarding_confirm_discard);
        assert!(!rt.state.onboarding.dismissed);

        click_key(&mut rt, "onboarding-keep-setup");
        assert!(!rt.state.shell_ui.onboarding_confirm_discard);

        // Advance Step 0 -> Step 1 (Workspace).
        click_key(&mut rt, "onboarding-get-started");
        assert_eq!(rt.state.shell_ui.onboarding_step, 1);
        assert!(rt.state.onboarding.completed_steps.contains("step-1"));

        // Without a workspace, Continue is disabled and does not advance.
        click_key(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.shell_ui.onboarding_step, 1);

        // Add workspace -> Continue advances Step 1 -> Step 2 (Provider).
        rt.update(|st, _| {
            st.workspaces.push(sample_workspace());
            st.active_workspace_id = Some("ws-demo".into());
            st.workspace_socket_by_id
                .insert("ws-demo".into(), crate::ws::WsConnectionState::Connected);
            st.workspace_runtime_by_id.insert(
                "ws-demo".into(),
                WorkspaceRuntime {
                    server_state: ServerLifecycleState::Running {
                        port: 4100,
                        ws_url: "ws://127.0.0.1:4100".into(),
                    },
                    ..Default::default()
                },
            );
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        click_key(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.shell_ui.onboarding_step, 2);
        assert!(rt.state.onboarding.completed_steps.contains("step-2"));

        // Expand Anthropic inline setup -> Continue still disabled until connected.
        click_key(&mut rt, "ob-prov-trigger-anthropic");
        assert_eq!(
            rt.state.shell_ui.onboarding_expanded_provider.as_deref(),
            Some("anthropic")
        );
        click_key(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.shell_ui.onboarding_step, 2);

        // Mark Anthropic connected -> Continue advances Step 2 -> Step 3 (Defaults).
        rt.update(|st, _| {
            st.provider_catalog.push(ProviderSummary {
                id: "anthropic".into(),
                name: "Anthropic".into(),
                configured: true,
                models: vec![ProviderModelSummary {
                    id: "claude-sonnet-4-5".into(),
                    name: "Claude Sonnet 4.5".into(),
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            });
            if let Some(ws_rt) = st.workspace_runtime_by_id.get_mut("ws-demo") {
                ws_rt.provider_statuses.push(ProviderStatusSummary {
                    provider: "anthropic".into(),
                    connected: true,
                    saved_api_key_mask: Some("sk-ant-•••9f2a".into()),
                    ..Default::default()
                });
            }
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        click_key(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.shell_ui.onboarding_step, 3);
        assert!(rt.state.onboarding.completed_steps.contains("step-3"));

        // Advance Step 3 -> Step 4 (First thread).
        click_key(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.shell_ui.onboarding_step, 4);
        assert!(rt.state.onboarding.completed_steps.contains("step-4"));

        // Clicking a starter prompt completes onboarding and leaves modal hidden.
        click_key(&mut rt, "onboarding-starter-0");
        assert!(rt.state.onboarding.completed);
        assert!(rt.state.onboarding.completed_steps.contains("step-5"));
        assert!(!is_onboarding_visible(&rt.state));

        // Restarting onboarding from Developer Settings navigates back to Chat & Step 0.
        rt.state
            .dispatch(Action::Navigate(NavAction::OpenSettings(Some(
                SettingsPageId::Developer,
            ))));
        assert_eq!(rt.state.route().view, ViewId::Settings);
        rt.state
            .dispatch(Action::Settings(SettingsAction::RestartOnboarding));
        assert_eq!(rt.state.route().view, ViewId::Chat);
        assert_eq!(rt.state.shell_ui.onboarding_step, 0);
        assert!(is_onboarding_visible(&rt.state));

        // Escape while incomplete (remove provider status) prompts skip confirmation, second Escape closes dialog.
        if let Some(ws_rt) = rt.state.workspace_runtime_by_id.get_mut("ws-demo") {
            ws_rt.provider_statuses.clear();
        }
        rt.state.provider_catalog.clear();
        let esc = KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        };
        let mut tx = Tx::default();
        assert!(crate::views::shell::state::handle_key(
            &mut rt.state,
            &esc,
            &mut tx
        ));
        assert!(rt.state.shell_ui.onboarding_confirm_discard);
        assert!(crate::views::shell::state::handle_key(
            &mut rt.state,
            &esc,
            &mut tx
        ));
        assert!(!rt.state.shell_ui.onboarding_confirm_discard);
    }

    #[test]
    fn backfills_completed_on_native_ready_when_persisted_workspaces_exist() {
        let mut s = AppState::default();
        let mut persisted = PersistedDesktopState::default();
        persisted.workspaces.push(sample_workspace());
        assert!(!s.onboarding.completed);
        s.apply_store_event(StoreEvent::NativeReady {
            persisted: Box::new(persisted),
            is_packaged: false,
            system_dark: Some(false),
        });
        assert!(s.onboarding.completed);
    }

    #[test]
    fn renders_all_five_steps_headlessly_in_light_and_dark_within_bounds() {
        let gpu = Gpu::headless();
        let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);

        for dark in [false, true] {
            let suffix = if dark { "dark" } else { "light" };

            // 1. Welcome
            {
                let mut rt = Runtime::new(
                    base_state(dark),
                    test_shell_root,
                    SNAP_VIEWPORT,
                    Env::new(dark, 2.0),
                );
                rt.frame(0.0);
                rt.frame(1.0);
                let (card_rect, _) = rt
                    .presented("desktop-onboarding-card")
                    .expect("onboarding card on step 0");
                assert!(card_rect[2] <= 521.0 && card_rect[3] < SNAP_VIEWPORT.1);
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                assert!(
                    rgba.as_chunks::<4>()
                        .0
                        .iter()
                        .any(|px| px[..3] != rgba[..3])
                );
                maybe_save_snap(&format!("01_welcome_{suffix}"), &rgba, 2.0);
            }

            // 2a. Workspace (empty)
            {
                let mut s = base_state(dark);
                s.shell_ui.onboarding_step = 1;
                let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(dark, 2.0));
                rt.frame(0.0);
                rt.frame(1.0);
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                maybe_save_snap(&format!("02a_workspace_empty_{suffix}"), &rgba, 2.0);
            }

            // 2b. Workspace (selected)
            {
                let mut s = populated_state(dark);
                s.shell_ui.onboarding_step = 1;
                let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(dark, 2.0));
                rt.frame(0.0);
                rt.frame(1.0);
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                maybe_save_snap(&format!("02b_workspace_selected_{suffix}"), &rgba, 2.0);
            }

            // 3. Provider (expanded OpenAI card + connected Anthropic)
            {
                let mut s = populated_state(dark);
                s.shell_ui.onboarding_step = 2;
                s.shell_ui.onboarding_expanded_provider = Some("openai".into());
                s.shell_ui.onboarding_api_key_edit = TextEdit::new("sk-proj-demo123456");
                let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(dark, 2.0));
                rt.frame(0.0);
                rt.frame(1.0);
                let (card_rect, _) = rt
                    .presented("desktop-onboarding-card")
                    .expect("onboarding card on step 2");
                assert!(card_rect[3] < SNAP_VIEWPORT.1 - 32.0);
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                maybe_save_snap(&format!("03_provider_expanded_{suffix}"), &rgba, 2.0);
            }

            // A connected Google account can replace its API key without a browser flow.
            {
                let mut s = populated_state(dark);
                s.shell_ui.onboarding_step = 2;
                s.shell_ui.onboarding_expanded_provider = Some("google".into());
                let ws = s.workspace_runtime_by_id.get_mut("ws-demo").unwrap();
                ws.provider_statuses = vec![ProviderStatusSummary {
                    provider: "google".into(),
                    connected: true,
                    auth_method: Some("api_key".into()),
                    saved_api_key_mask: Some("demo…1234".into()),
                    ..Default::default()
                }];
                let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(dark, 2.0));
                rt.frame(0.0);
                rt.frame(1.0);
                assert!(rt.presented("onboarding-provider-api-key").is_some());
                assert!(rt.presented("onboarding-provider-oauth").is_none());
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                maybe_save_snap(&format!("03_google_api_key_{suffix}"), &rgba, 2.0);
            }

            // Client-owned logins can complete onboarding without a second browser login.
            {
                let mut s = populated_state(dark);
                s.shell_ui.onboarding_step = 2;
                s.shell_ui.onboarding_expanded_provider = Some("codex-cli".into());
                let ws = s.workspace_runtime_by_id.get_mut("ws-demo").unwrap();
                ws.provider_statuses = ["codex-cli", "claude-sdk", "antigravity-acp"]
                    .into_iter()
                    .map(|provider| ProviderStatusSummary {
                        provider: provider.into(),
                        connected: true,
                        healthy: true,
                        auth_method: Some("oauth_client".into()),
                        ..Default::default()
                    })
                    .collect();
                let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(dark, 2.0));
                rt.frame(0.0);
                rt.frame(1.0);
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                maybe_save_snap(&format!("03_client_sign_in_{suffix}"), &rgba, 2.0);
                click_key(&mut rt, "onboarding-continue");
                assert_eq!(rt.state.shell_ui.onboarding_step, 3);
            }

            // 4. Defaults
            {
                let mut s = populated_state(dark);
                s.shell_ui.onboarding_step = 3;
                let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(dark, 2.0));
                rt.frame(0.0);
                rt.frame(1.0);
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                maybe_save_snap(&format!("04_defaults_{suffix}"), &rgba, 2.0);
            }

            // 5. First thread
            {
                let mut s = populated_state(dark);
                s.shell_ui.onboarding_step = 4;
                let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(dark, 2.0));
                rt.frame(0.0);
                rt.frame(1.0);
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                maybe_save_snap(&format!("05_first_thread_{suffix}"), &rgba, 2.0);
            }

            // 6. Skip confirmation dialog over Welcome
            {
                let mut s = base_state(dark);
                s.shell_ui.onboarding_confirm_discard = true;
                let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(dark, 2.0));
                rt.frame(0.0);
                rt.frame(1.0);
                let rgba = render_offscreen_rgba(&gpu, &mut renderer, &mut rt, dark);
                maybe_save_snap(&format!("06_skip_confirm_{suffix}"), &rgba, 2.0);
            }
        }
    }

    #[test]
    fn workspace_step_tells_a_stopped_server_from_a_ready_one_and_can_start_it() {
        for (server_state, label, button) in [
            (
                ServerLifecycleState::Stopped,
                "Not running",
                Some("Start server"),
            ),
            (
                ServerLifecycleState::Failed {
                    message: "port in use".into(),
                },
                "port in use",
                Some("Retry"),
            ),
            (
                ServerLifecycleState::Running {
                    port: 4100,
                    ws_url: "ws://127.0.0.1:4100".into(),
                },
                "Ready",
                None,
            ),
        ] {
            let mut s = AppState::default();
            s.workspaces
                .push(WorkspaceRecord::new("ws-1", "Reports", "/tmp/reports", 1));
            s.active_workspace_id = Some("ws-1".into());
            s.workspace_runtime_by_id.insert(
                "ws-1".into(),
                WorkspaceRuntime {
                    server_state,
                    ..Default::default()
                },
            );
            s.shell_ui.onboarding_step = 1;
            let mut rt = Runtime::new(s, test_shell_root, (1280.0, 900.0), Env::new(true, 1.0));
            rt.frame(0.0);
            rt.frame(1.0);
            let tree = rt.a11y_json();
            assert!(tree.contains(label), "{label}");
            let Some(button) = button else {
                assert!(rt.find("onboarding-workspace-retry").is_none());
                continue;
            };
            assert!(tree.contains(button), "{button}");
            click_key(&mut rt, "onboarding-workspace-retry");
            assert!(
                rt.state
                    .services
                    .emitted_native_commands
                    .iter()
                    .any(|cmd| matches!(
                        cmd,
                        crate::actions::NativeCommand::StartWorkspaceServer { .. }
                    ))
            );
        }
    }

    #[test]
    fn onboarding_preserves_order_steady_height_and_one_click_defaults_menus() {
        let mut s = AppState::default();
        let mut ws = WorkspaceRecord::new("ws-rep", "Reports", "/tmp/reports", 1);
        ws.default_provider = Some("google".into());
        ws.default_model = Some("gemini-4-neon".into());
        s.workspaces.push(ws);
        s.active_workspace_id = Some("ws-rep".into());
        s.workspace_socket_by_id
            .insert("ws-rep".into(), crate::ws::WsConnectionState::Connected);
        s.workspace_runtime_by_id.insert(
            "ws-rep".into(),
            WorkspaceRuntime {
                server_state: ServerLifecycleState::Running {
                    port: 4100,
                    ws_url: "ws://127.0.0.1:4100".into(),
                },
                provider_statuses: vec![
                    ProviderStatusSummary {
                        provider: "google".into(),
                        connected: true,
                        healthy: true,
                        ..Default::default()
                    },
                    ProviderStatusSummary {
                        provider: "opencode-go".into(),
                        connected: true,
                        healthy: true,
                        ..Default::default()
                    },
                    ProviderStatusSummary {
                        provider: "codex-cli".into(),
                        connected: true,
                        healthy: true,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        s.provider_catalog = vec![
            ProviderSummary {
                id: "anthropic".into(),
                name: "Anthropic".into(),
                configured: false,
                ..Default::default()
            },
            ProviderSummary {
                id: "together".into(),
                name: "Together AI".into(),
                configured: false,
                ..Default::default()
            },
            ProviderSummary {
                id: "google".into(),
                name: "Google".into(),
                configured: true,
                models: vec![
                    ProviderModelSummary {
                        id: "gemini-4-neon".into(),
                        name: "Gemini 4 Neon".into(),
                        enabled: true,
                        ..Default::default()
                    },
                    ProviderModelSummary {
                        id: "gemini-2.5-pro".into(),
                        name: "Gemini 2.5 Pro".into(),
                        enabled: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            ProviderSummary {
                id: "opencode-go".into(),
                name: "OpenCode Go".into(),
                configured: true,
                ..Default::default()
            },
            ProviderSummary {
                id: "codex-cli".into(),
                name: "Codex".into(),
                configured: true,
                ..Default::default()
            },
        ];
        s.shell_ui.onboarding_step = 2;

        let mut rt = Runtime::new(s, test_shell_root, SNAP_VIEWPORT, Env::new(false, 1.0));
        rt.settle_all();
        rt.frame(0.0);

        let y_of = |rt: &Runtime<AppState>, id: &str| {
            rt.presented(&format!("ob-prov-trigger-{id}"))
                .unwrap_or_else(|| panic!("missing trigger {id}"))
                .0[1]
        };
        assert!(y_of(&rt, "google") < y_of(&rt, "together"));
        assert!(y_of(&rt, "opencode-go") < y_of(&rt, "together"));
        assert!(y_of(&rt, "codex-cli") < y_of(&rt, "together"));
        let h_step2 = rt.presented("desktop-onboarding-card").unwrap().0[3];

        // Expanding Together AI must freeze the existing order instead of re-sorting by priority.
        click_key(&mut rt, "ob-prov-trigger-together");
        rt.settle_all();
        rt.frame(0.0);
        assert!(y_of(&rt, "google") < y_of(&rt, "together"));
        assert!(y_of(&rt, "opencode-go") < y_of(&rt, "together"));
        assert!(y_of(&rt, "codex-cli") < y_of(&rt, "together"));

        // Advance to Step 3 (Defaults): steady height, display name, enabled count, Manage models.
        click_key(&mut rt, "onboarding-continue");
        rt.settle_all();
        rt.frame(0.0);
        let h_step3 = rt.presented("desktop-onboarding-card").unwrap().0[3];
        assert!(
            (h_step2 - h_step3).abs() < 1.0,
            "card height jumped between step 2 ({h_step2}) and step 3 ({h_step3})"
        );
        let step3_tree = rt.a11y_json();
        assert!(step3_tree.contains("Gemini 4 Neon"));
        assert!(!step3_tree.contains("\"gemini-4-neon\""));
        assert!(step3_tree.contains("Showing 1 of 2 enabled models."));
        assert!(rt.find("onboarding-manage-models").is_some());

        // Open Default model menu: left-aligned, >= trigger width, separated by gap.
        click_key(&mut rt, "onboarding-default-model");
        let trig_rect = rt.presented("onboarding-default-model").unwrap().0;
        let menu_rect = rt.presented("onboarding-default-model-menu").unwrap().0;
        assert!(
            (menu_rect[0] - trig_rect[0]).abs() < 1.0,
            "menu not left-aligned: trig={trig_rect:?} menu={menu_rect:?}"
        );
        assert!(
            menu_rect[2] + 0.5 >= trig_rect[2],
            "menu narrower than trigger: trig={trig_rect:?} menu={menu_rect:?}"
        );
        assert!(
            menu_rect[1] >= trig_rect[1] + trig_rect[3] + 3.0,
            "menu touches trigger: trig={trig_rect:?} menu={menu_rect:?}"
        );

        // Switching to Default provider takes 1 click.
        click_key(&mut rt, "onboarding-default-provider");
        assert_eq!(
            rt.state.shell_ui.onboarding_open_select.as_deref(),
            Some("onboarding-default-provider")
        );
        assert!(rt.presented("onboarding-default-provider-menu").is_some());

        // Clicking blank area of the onboarding card dismisses the open menu.
        let card_rect = rt.presented("desktop-onboarding-card").unwrap().0;
        rt.pointer_move(card_rect[0] + 6.0, card_rect[1] + 6.0);
        rt.pointer_down(card_rect[0] + 6.0, card_rect[1] + 6.0);
        rt.pointer_up(card_rect[0] + 6.0, card_rect[1] + 6.0);
        rt.frame(0.0);
        assert!(rt.state.shell_ui.onboarding_open_select.is_none());

        // Advance to Step 4 (First chat): steady height, generic prompts, consistent "chat" copy.
        click_key(&mut rt, "onboarding-continue");
        rt.settle_all();
        rt.frame(0.0);
        let h_step4 = rt.presented("desktop-onboarding-card").unwrap().0[3];
        assert!(
            (h_step3 - h_step4).abs() < 1.0,
            "card height jumped between step 3 ({h_step3}) and step 4 ({h_step4})"
        );
        let step4_tree = rt.a11y_json();
        assert!(step4_tree.contains("Start your first chat"));
        assert!(step4_tree.contains("Start blank chat"));
        assert!(!step4_tree.contains("Summarize this repo"));
    }
}
