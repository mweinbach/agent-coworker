//! Models & Providers settings page (`apps/desktop/src/ui/settings/pages/ProvidersPage.tsx`).

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use rune::{El, ScrollSpec, col, el, memo, row, spacer, text};
use rune_kit::{
    ControlSize, Dialog, IconButton, IconButtonVariant, Kit, SegmentedControl, TextInput,
};
use serde_json::Value;

use crate::actions::{Action, NavAction, SettingsAction, ShellAction};
use crate::router::SettingsPageId;
use crate::state::{
    AppState, ProviderModelSummary, ProviderStatusSummary, ProviderSummary, ServerLifecycleState,
    WorkspaceRecord,
};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    Banner, EmptyState, FilledField, FilledInput, ListRow, Tone, Trailing, danger_button,
    ghost_button, primary_button, search_field, secondary_button, segmented_control, setting_group,
    settings_switch, status_badge,
};
use crate::views::settings::icons;
use crate::views::settings::manage_models_dialog;
use crate::views::settings::primitives::{
    ConfirmDialogSpec, EntityIconSize, Section, confirm_dialog, entity_icon, settings_page,
    theme_memo_sig,
};
use crate::views::settings::providers_utils::{
    compare_models_for_display, extract_rate_limit_hint, format_auth_method_label,
    is_optional_search_tool_key, model_display_name, provider_status_badge,
    sort_and_filter_provider_refs, uses_client_login,
};
use crate::views::settings::shell::PageContent;
use crate::ws::WsConnectionState;

fn disclosure_chevron(open: bool, size: f32, motion: rune::Spring) -> El {
    crate::views::disclosure_chevron(&icons::CHEVRON_RIGHT, open, size, motion)
}

fn fallback_providers_slice() -> &'static [ProviderSummary] {
    static FALLBACK: OnceLock<Vec<ProviderSummary>> = OnceLock::new();
    FALLBACK.get_or_init(|| {
        cowork_config::provider_specs()
            .iter()
            .filter(|spec| spec.user_facing)
            .map(|spec| ProviderSummary {
                id: spec.id.clone(),
                name: spec.display_name.clone(),
                configured: false,
                models: Vec::new(),
                config: Value::Null,
                capabilities: Value::Null,
            })
            .collect()
    })
}

/// Returns static user-facing provider placeholders from `config/providers.json` when the
/// server catalog has not hydrated yet.
pub fn fallback_providers() -> Vec<ProviderSummary> {
    fallback_providers_slice().to_vec()
}

fn is_user_facing_provider(id: &str) -> bool {
    cowork_config::ProviderName::parse(id)
        .map(|provider| provider.is_user_facing())
        .unwrap_or(true)
}

/// Returns whether a provider is currently connected or configured with a healthy status.
pub fn is_provider_connected(
    summary: &ProviderSummary,
    status: Option<&ProviderStatusSummary>,
    ws: Option<&WorkspaceRecord>,
) -> bool {
    if summary.id == "lmstudio" {
        let lm_enabled = ws
            .and_then(|w| w.defaults.get("lmStudioEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(summary.configured);
        return lm_enabled && status.is_some_and(|st| st.healthy || st.connected);
    }
    if client_name(&summary.id).is_some()
        && let Some(st) = status
    {
        // A sign-out can arrive after a catalog that still lists the client.
        return st.healthy || st.connected;
    }
    summary.configured || status.is_some_and(|st| st.healthy || st.connected)
}

fn client_name(provider: &str) -> Option<&'static str> {
    match provider {
        "codex-cli" => Some("Codex"),
        "claude-sdk" => Some("Claude Code"),
        "antigravity-acp" => Some("Antigravity CLI"),
        _ => None,
    }
}

pub(crate) fn client_sign_in_row(
    summary: &ProviderSummary,
    status: Option<&ProviderStatusSummary>,
    workspace_id: &str,
    k: &Kit,
    t: &ThemeTokens,
) -> Option<El> {
    let client = client_name(&summary.id)?;
    let message = if uses_client_login(status) {
        format!("Manage your account in {client}.")
    } else if is_provider_connected(summary, status, None) {
        return None;
    } else {
        format!("Sign in to {client}, then check again.")
    };
    let workspace_id = workspace_id.to_owned();
    Some(
        row()
            .w_full()
            .center_y()
            .gap(layout::SPACE_SM)
            .child(
                text(message)
                    .font(t.caption)
                    .color(t.text_muted)
                    .grow(1.0)
                    .shrink()
                    .wrap(),
            )
            .child(
                secondary_button("Check again")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
                            workspace_id: workspace_id.clone(),
                        }));
                    })
                    .build(k),
            ),
    )
}

/// Computes preview labels and overflow count for a provider's enabled model badges.
pub fn provider_model_preview(models: &[ProviderModelSummary]) -> (Vec<&str>, usize) {
    let mut enabled: Vec<&ProviderModelSummary> = models.iter().filter(|m| m.enabled).collect();
    enabled.sort_by(|a, b| compare_models_for_display(a, b));
    let total = enabled.len();
    let preview: Vec<&str> = enabled
        .into_iter()
        .take(8)
        .map(model_display_name)
        .collect();
    let hidden = total.saturating_sub(preview.len());
    (preview, hidden)
}

fn provider_display_title(summary: &ProviderSummary) -> &str {
    if summary.name.trim().is_empty() {
        summary.id.as_str()
    } else {
        summary.name.trim()
    }
}

pub(crate) fn resolved_auth_methods(
    s: &AppState,
    provider_id: &str,
) -> Vec<cowork_config::ProviderAuthMethod> {
    if let Some(provider) = cowork_config::ProviderName::parse(provider_id) {
        return provider.spec().auth_methods.clone();
    }
    if let Some(specs) = s.provider_auth_method_specs.get(provider_id) {
        return specs
            .iter()
            .map(|spec| cowork_config::ProviderAuthMethod {
                id: spec.id.clone(),
                method_type: spec.method_type.clone(),
                label: spec
                    .label
                    .clone()
                    .unwrap_or_else(|| format_auth_method_label(&spec.id)),
                oauth_mode: spec.oauth_mode.clone(),
                fields: (!spec.fields.is_empty()).then(|| {
                    spec.fields
                        .iter()
                        .map(|fid| cowork_config::ProviderAuthMethodField {
                            id: fid.clone(),
                            label: format_auth_method_label(fid),
                            kind: if fid.to_ascii_lowercase().contains("secret")
                                || fid.to_ascii_lowercase().contains("key")
                                || fid.to_ascii_lowercase().contains("token")
                            {
                                "password".to_string()
                            } else {
                                "text".to_string()
                            },
                            required: None,
                            secret: None,
                            placeholder: None,
                        })
                        .collect()
                }),
            })
            .collect();
    }
    Vec::new()
}

fn safe_auth_link(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if matches!(parsed.scheme(), "https" | "http") && parsed.host_str().is_some() {
        Some(parsed.to_string())
    } else {
        None
    }
}

fn extract_challenge<'a>(s: &'a AppState, provider_id: &str) -> Option<&'a Value> {
    let val = s.last_auth_challenge.as_ref()?;
    let target = val.get("event").unwrap_or(val);
    let prov = target.get("provider").and_then(Value::as_str)?;
    (prov == provider_id).then_some(target)
}

fn existing_base_url(summary: &ProviderSummary) -> String {
    summary
        .config
        .get("baseUrl")
        .or_else(|| summary.config.get("baseURL"))
        .or_else(|| summary.config.get("apiBase"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn provider_subtitle(
    summary: &ProviderSummary,
    status: Option<&ProviderStatusSummary>,
    connected: bool,
) -> String {
    if summary.catalog_state() == Some("unreachable") {
        return summary
            .catalog_message()
            .unwrap_or("Provider is currently unreachable.")
            .to_string();
    }
    if let Some(st) = status {
        if let Some(detail) = st.detail.as_deref().filter(|d| !d.trim().is_empty()) {
            return detail.trim().to_string();
        }
        if let Some(mask) = st
            .saved_api_key_mask
            .as_deref()
            .filter(|m| !m.trim().is_empty())
        {
            return format!("Saved key: {mask}");
        }
        if let Some(method) = st.auth_method.as_deref().filter(|m| !m.trim().is_empty()) {
            return format!("Auth: {}", format_auth_method_label(method));
        }
    }
    if connected {
        let count = summary.models.len();
        format!(
            "{count} model{} available",
            if count == 1 { "" } else { "s" }
        )
    } else {
        "Click to configure credentials or sign in".to_string()
    }
}

fn shorten_home_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let home = std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok());
    if let Some(home) = home.filter(|h| !h.is_empty()) {
        let home = home.trim_end_matches(['/', '\\']);
        if trimmed == home {
            return "~".to_owned();
        }
        if let Some(rest) = trimmed
            .strip_prefix(home)
            .filter(|r| r.starts_with('/') || r.starts_with('\\'))
        {
            return format!("~{rest}");
        }
    }
    trimmed.to_owned()
}

fn has_managed_runtime(provider_id: &str) -> bool {
    matches!(provider_id, "codex-cli" | "claude-sdk" | "antigravity-acp")
}

#[allow(clippy::too_many_arguments)]
fn managed_runtime_section(
    s: &AppState,
    provider_id: &str,
    active_ws_id: Option<&str>,
    client_managed: bool,
    show_top_border: bool,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let raw = s
        .provider_runtime_status_by_id
        .get(provider_id)
        .or_else(|| {
            (provider_id == "codex-cli")
                .then_some(s.codex_app_server_status.as_ref())
                .flatten()
        })
        .map(|v| v.get("status").or_else(|| v.get("event")).unwrap_or(v));
    let checking = active_ws_id.is_some_and(|ws| s.is_provider_runtime_checking(ws, provider_id));
    let source = raw
        .and_then(|v| v.get("source"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let source_label = match source {
        "system" => "System",
        "managed" => "Downloaded",
        "override" => "Override",
        _ if raw.is_none() && checking => "Checking…",
        _ if raw.is_none() && provider_id == "antigravity-acp" => "Not checked",
        _ if provider_id == "codex-cli" => "Not installed",
        _ => "Not downloaded",
    };
    let version = raw
        .and_then(|v| v.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let pinned = raw
        .and_then(|v| v.get("pinnedVersion"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "latest");
    let update_available = pinned.filter(|req| version.is_none_or(|cur| cur != *req));
    let command = raw
        .and_then(|v| v.get("command"))
        .and_then(Value::as_str)
        .map(shorten_home_path)
        .filter(|p| !p.is_empty());
    let default_msg = match provider_id {
        "codex-cli" => {
            "Connects to your installed Codex CLI (codex app-server). Check runtime to inspect it."
        }
        "claude-sdk" => {
            "Downloads and SHA-256 verifies the pinned Claude Code SDK runtime on demand."
        }
        "antigravity-acp" if checking && raw.is_none() => {
            "Checking for an installed Antigravity CLI (agy >= 1.5.0)…"
        }
        "antigravity-acp" => {
            "Uses a compatible installed agy (>= 1.5.0) when present. Check to inspect it."
        }
        _ => "Check to inspect the managed runtime installation.",
    };
    let raw_msg = raw
        .and_then(|v| v.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty());

    let account_note = client_managed
        .then(|| client_name(provider_id))
        .flatten()
        .map(|client| format!("Account managed in {client}"));

    let detail = match source {
        "system" | "override" => {
            let mut parts = Vec::new();
            if let Some(cmd) = command {
                parts.push(cmd);
            }
            if let Some(req) = update_available {
                parts.push(format!("Latest {req}"));
            }
            if let Some(note) = account_note {
                parts.push(note);
            }
            if parts.is_empty() {
                raw_msg.unwrap_or(default_msg).to_owned()
            } else {
                parts.join(" · ")
            }
        }
        "managed" => {
            let mut parts = Vec::new();
            if let Some(req) = update_available {
                parts.push(format!("Update {req} available"));
            }
            if let Some(note) = account_note {
                parts.push(note);
            }
            if parts.is_empty() {
                if version.is_some() {
                    "Up to date".to_owned()
                } else {
                    raw_msg.unwrap_or(default_msg).to_owned()
                }
            } else {
                parts.join(" · ")
            }
        }
        _ => {
            let base = raw_msg.unwrap_or(default_msg);
            match account_note {
                Some(note) if raw.is_none() && checking => format!("Checking runtime… · {note}"),
                Some(note) if raw.is_none() => note,
                _ => base.to_owned(),
            }
        }
    };

    let mut heading = row()
        .items_center()
        .flex_wrap()
        .gap(8.0)
        .child(text("Runtime").font(t.ui_small).color(t.text_muted))
        .child(status_badge(k, t, source_label, Tone::Neutral));
    if let Some(ver) = version {
        heading = heading.child(text(ver).font(t.code).color(t.text_muted));
    }

    let info_col = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(heading)
        .child(text(detail).font(t.caption).color(t.text_muted).wrap());

    let mut line = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(info_col);

    if let Some(ws_id) = active_ws_id {
        let connected = s.is_workspace_ws_connected(ws_id);
        let ws_check = ws_id.to_string();
        let pid_check = provider_id.to_string();
        let check_label = if checking {
            "Checking…"
        } else if client_managed {
            "Check again"
        } else {
            "Check"
        };
        let mut actions = row().items_center().gap(8.0).shrink().child(
            secondary_button(check_label)
                .disabled(!connected || checking)
                .icon(&icons::REFRESH_CCW)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    if client_managed {
                        s.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
                            workspace_id: ws_check.clone(),
                        }));
                    }
                    s.dispatch(Action::Settings(SettingsAction::CheckProviderRuntime {
                        workspace_id: ws_check.clone(),
                        provider: pid_check.clone(),
                        check_latest: true,
                    }));
                })
                .build(k)
                .key(format!("provider-runtime-check-{provider_id}")),
        );
        // Hide the managed download action when a system or override CLI provides ACP, or while
        // Antigravity's local runtime status has not been inspected yet.
        let show_download = match provider_id {
            "codex-cli" => false,
            "antigravity-acp" => raw.is_some() && !matches!(source, "system" | "override"),
            _ => !matches!(source, "system" | "override"),
        };
        if show_download {
            let ws_update = ws_id.to_string();
            let pid_update = provider_id.to_string();
            let dl_label = if source == "managed" {
                "Update"
            } else {
                "Download"
            };
            actions = actions.child(
                secondary_button(dl_label)
                    .disabled(!connected)
                    .icon(&icons::DOWNLOAD)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Settings(SettingsAction::UpdateProviderRuntime {
                            workspace_id: ws_update.clone(),
                            provider: pid_update.clone(),
                            force: true,
                        }));
                    })
                    .build(k)
                    .key(format!("provider-runtime-download-{provider_id}")),
            );
        }
        line = line.child(actions);
    }

    if show_top_border {
        line.pt(12.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
    } else {
        line
    }
}

fn lmstudio_section(
    s: &AppState,
    summary: &ProviderSummary,
    active_ws: Option<&WorkspaceRecord>,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let lm_enabled = active_ws
        .and_then(|w| w.defaults.get("lmStudioEnabled"))
        .and_then(Value::as_bool)
        .unwrap_or(summary.configured);
    let can_mutate = active_ws.is_some_and(|ws| s.is_workspace_ws_connected(&ws.id));

    let mut col_el = col()
        .w_full()
        .gap(10.0)
        .pt(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Enable LM Studio integration")
                                .font(t.body)
                                .color(t.text_base),
                        )
                        .child(
                            text("Connect local LM Studio models into the chat model picker.")
                                .font(t.body)
                                .color(t.text_muted)
                                .wrap(),
                        ),
                )
                .child({
                    let ws_toggle = active_ws.map(|w| w.id.clone());
                    settings_switch(lm_enabled, "Enable LM Studio")
                        .disabled(!can_mutate)
                        .on_toggle(move |s: &mut AppState| {
                            if let Some(ws_id) = &ws_toggle {
                                s.dispatch(Action::Settings(SettingsAction::SetLmStudioEnabled {
                                    workspace_id: ws_id.clone(),
                                    enabled: !lm_enabled,
                                }));
                            }
                        })
                        .build(k)
                }),
        );

    let ws_check = active_ws.map(|w| w.id.clone());
    let ws_start = active_ws.map(|w| w.id.clone());
    col_el = col_el.child(
        row()
            .w_full()
            .items_end()
            .flex_wrap()
            .gap(8.0)
            .child(
                FilledField::new(&s.settings_ui.provider_lmstudio_url_edit)
                    .label("LM Studio base URL")
                    .placeholder("http://127.0.0.1:1234")
                    .width(260.0)
                    .on_edit(|s: &mut AppState| &mut s.settings_ui.provider_lmstudio_url_edit)
                    .build(k, t),
            )
            .child(
                secondary_button("Check server")
                    .disabled(!can_mutate)
                    .on_press(move |s: &mut AppState| {
                        if let Some(ws_id) = &ws_check {
                            let url_txt = s
                                .settings_ui
                                .provider_lmstudio_url_edit
                                .text
                                .trim()
                                .to_string();
                            s.dispatch(Action::Settings(SettingsAction::CheckLmStudioStatus {
                                workspace_id: ws_id.clone(),
                                base_url: (!url_txt.is_empty()).then_some(url_txt),
                            }));
                        }
                    })
                    .build(k),
            )
            .child(
                primary_button("Start server")
                    .disabled(!can_mutate)
                    .on_press(move |s: &mut AppState| {
                        if let Some(ws_id) = &ws_start {
                            let url_txt = s
                                .settings_ui
                                .provider_lmstudio_url_edit
                                .text
                                .trim()
                                .to_string();
                            s.dispatch(Action::Settings(SettingsAction::StartLmStudio {
                                workspace_id: ws_id.clone(),
                                base_url: (!url_txt.is_empty()).then_some(url_txt),
                            }));
                        }
                    })
                    .build(k),
            ),
    );

    if let Some(local_status) = s.lmstudio_local_status.as_ref() {
        let running = local_status
            .get("running")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let installed = local_status
            .get("installed")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let base_url = local_status
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let message = local_status
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let (pill_label, pill_tone, fallback_msg) = if running {
            (
                "Reachable",
                Tone::Success,
                match base_url {
                    Some(url) => format!("LM Studio server is reachable at {url}."),
                    None => "LM Studio server is reachable.".to_string(),
                },
            )
        } else if !installed {
            (
                "Not installed",
                Tone::Warning,
                "LM Studio CLI was not found on this machine.".to_string(),
            )
        } else {
            (
                "Offline",
                Tone::Danger,
                match base_url {
                    Some(url) => format!("LM Studio server is not reachable at {url}."),
                    None => "LM Studio server is not reachable.".to_string(),
                },
            )
        };
        let detail_text = message.map(str::to_string).unwrap_or(fallback_msg);
        col_el = col_el.child(
            row()
                .key("lmstudio-local-status-row")
                .w_full()
                .items_center()
                .flex_wrap()
                .gap(8.0)
                .px(10.0)
                .py(8.0)
                .radius(layout::RADIUS_MD)
                .fill(t.fill_soft)
                .child(status_badge(k, t, pill_label, pill_tone))
                .child(
                    text(detail_text)
                        .font(t.body)
                        .color(if running { t.text_base } else { t.text_muted })
                        .wrap(),
                ),
        );
    }

    let ws_token = active_ws.map(|w| w.id.clone());
    let token_empty = s.settings_ui.api_key_edit.text.trim().is_empty();
    col_el = col_el.child(
        row()
            .w_full()
            .items_end()
            .flex_wrap()
            .gap(8.0)
            .child(
                FilledInput::new(
                    TextInput::new(&s.settings_ui.api_key_edit)
                        .label("API token (optional)")
                        .placeholder("Optional Bearer token...")
                        .secure()
                        .revealed(s.settings_ui.api_key_revealed)
                        .on_edit(|s: &mut AppState| &mut s.settings_ui.api_key_edit),
                    &s.settings_ui.api_key_edit,
                )
                .width(260.0)
                .build(k, t),
            )
            .child(
                secondary_button("Save token")
                    .icon(&icons::KEY)
                    .disabled(!can_mutate || token_empty)
                    .on_press(move |s: &mut AppState| {
                        if let Some(ws_id) = &ws_token {
                            let val = s.settings_ui.api_key_edit.text.trim().to_string();
                            if !val.is_empty() {
                                s.dispatch(Action::Settings(
                                    SettingsAction::SetProviderApiKeyForMethod {
                                        workspace_id: ws_id.clone(),
                                        provider: "lmstudio".to_string(),
                                        method_id: "api_key".to_string(),
                                        api_key: val,
                                    },
                                ));
                                s.settings_ui.api_key_edit = rune::TextEdit::new("");
                            }
                        }
                    })
                    .build(k),
            ),
    );

    let picker_models =
        lmstudio_picker_model_rows(summary, &s.desktop_settings.lmstudio_hidden_models);
    if !picker_models.is_empty() {
        let mut models_list = col().w_full().gap(6.0);
        models_list = models_list.child(
            text("Discovered local models")
                .font(t.ui_small)
                .color(t.text_muted),
        );
        for model in picker_models {
            let detail = if model.reported {
                text(model.id.clone()).font(t.code)
            } else {
                text("Not currently reported by LM Studio").font(t.body)
            };
            let switch_label = format!("Show {} in model picker", model.label);
            let toggle_id = model.id.clone();
            let visible = model.visible;
            models_list = models_list.child(
                row()
                    .key(format!("lmstudio-model-{}", model.id))
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(10.0)
                    .px(10.0)
                    .py(6.0)
                    .radius(layout::RADIUS_MD)
                    .fill(t.fill_soft)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(model.label).font(t.body).color(t.text_base).truncate())
                            .child(detail.color(t.text_muted).truncate()),
                    )
                    .child(
                        settings_switch(visible, switch_label)
                            .on_toggle(move |s: &mut AppState| {
                                s.dispatch(Action::Settings(
                                    SettingsAction::SetLmStudioModelVisible {
                                        model_id: toggle_id.clone(),
                                        visible: !visible,
                                    },
                                ));
                            })
                            .build(k),
                    ),
            );
        }
        col_el = col_el.child(models_list);
    }

    col_el
}

/// One row of the LM Studio "Show in model picker" list.
#[derive(Debug, PartialEq)]
pub(super) struct LmStudioPickerModelRow {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) visible: bool,
    /// Whether LM Studio currently reports this model (a hidden id it no longer reports is
    /// still listed so it can be shown again).
    pub(super) reported: bool,
}

/// The LM Studio chat models the user can show or hide in the model picker: those LM Studio
/// reports (minus the embedding/rerank/speech ids the picker always leaves out), then hidden
/// ids it does not currently report.
pub(super) fn lmstudio_picker_model_rows(
    summary: &ProviderSummary,
    hidden: &[String],
) -> Vec<LmStudioPickerModelRow> {
    let chat_model = |id: &str| !crate::state::is_hidden_lmstudio_model_id(&summary.id, id);
    let mut rows: Vec<LmStudioPickerModelRow> = summary
        .models
        .iter()
        .filter(|model| chat_model(&model.id))
        .map(|model| LmStudioPickerModelRow {
            id: model.id.clone(),
            label: model_display_name(model).to_string(),
            visible: !hidden.contains(&model.id),
            reported: true,
        })
        .collect();
    let unreported: Vec<LmStudioPickerModelRow> = hidden
        .iter()
        .filter(|id| chat_model(id) && !summary.models.iter().any(|m| &m.id == *id))
        .map(|id| LmStudioPickerModelRow {
            id: id.clone(),
            label: id.clone(),
            visible: false,
            reported: false,
        })
        .collect();
    rows.extend(unreported);
    rows
}

fn expanded_provider_body(
    s: &AppState,
    summary: &ProviderSummary,
    status: Option<&ProviderStatusSummary>,
    active_ws: Option<&WorkspaceRecord>,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let active_ws_id = active_ws.map(|w| w.id.as_str());
    let can_mutate = active_ws_id.is_some_and(|id| s.is_workspace_ws_connected(id));
    let auth_methods = resolved_auth_methods(s, &summary.id);
    let client_managed = uses_client_login(status);
    let optional_search_methods: Vec<&cowork_config::ProviderAuthMethod> = auth_methods
        .iter()
        .filter(|m| !client_managed && m.method_type == "api" && is_optional_search_tool_key(&m.id))
        .collect();
    let plain_api_methods: Vec<&cowork_config::ProviderAuthMethod> = auth_methods
        .iter()
        .filter(|m| {
            !client_managed
                && m.method_type == "api"
                && !is_optional_search_tool_key(&m.id)
                && m.fields.as_deref().is_none_or(<[_]>::is_empty)
        })
        .collect();
    let structured_methods: Vec<&cowork_config::ProviderAuthMethod> = auth_methods
        .iter()
        .filter(|m| {
            !client_managed
                && m.method_type == "api"
                && m.fields.as_deref().is_some_and(|f| !f.is_empty())
        })
        .collect();
    let oauth_methods: Vec<&cowork_config::ProviderAuthMethod> = auth_methods
        .iter()
        .filter(|m| !client_managed && m.method_type == "oauth")
        .collect();

    let mut body = col()
        .w_full()
        .px(16.0)
        .pb(16.0)
        .pt(12.0)
        .gap(14.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted);

    let merge_client_row = client_managed && has_managed_runtime(&summary.id);
    let mut has_body_section = !plain_api_methods.is_empty()
        || !optional_search_methods.is_empty()
        || !structured_methods.is_empty()
        || !oauth_methods.is_empty();
    if !merge_client_row
        && let Some(ws_id) = active_ws_id
        && let Some(sign_in) = client_sign_in_row(summary, status, ws_id, k, t)
    {
        body = body.child(sign_in);
        has_body_section = true;
    }
    if let Some(hint) = status.and_then(|st| extract_rate_limit_hint(st.rate_limits.as_ref())) {
        body = body.child(Banner::new(Tone::Neutral, hint).build(k, t));
        has_body_section = true;
    }

    if summary.id == "lmstudio" {
        body = body.child(lmstudio_section(s, summary, active_ws, k, t));
    } else {
        // 1. Plain API key methods (single or multi-method e.g. Google API key + Exa + Parallel)
        if !plain_api_methods.is_empty() {
            let active_method = if plain_api_methods.len() == 1 {
                plain_api_methods[0]
            } else {
                s.settings_ui
                    .selected_auth_method_id
                    .as_deref()
                    .and_then(|sel| plain_api_methods.iter().copied().find(|m| m.id == sel))
                    .unwrap_or(plain_api_methods[0])
            };
            let saved_mask = status
                .and_then(|st| {
                    st.saved_api_key_masks
                        .get(&active_method.id)
                        .map(String::as_str)
                        .or_else(|| {
                            (active_method.id == "api_key")
                                .then_some(st.saved_api_key_mask.as_deref())
                                .flatten()
                        })
                })
                .filter(|m| !m.trim().is_empty());

            let mut key_col = col().w_full().gap(6.0);
            if plain_api_methods.len() > 1 {
                let labels: Vec<&str> =
                    plain_api_methods.iter().map(|m| m.label.as_str()).collect();
                let ids: Vec<String> = plain_api_methods.iter().map(|m| m.id.clone()).collect();
                let active_idx = plain_api_methods
                    .iter()
                    .position(|m| m.id == active_method.id);
                let method_row = el().w_full().min_w(0.0).child(segmented_control(
                    SegmentedControl::new(&labels, active_idx)
                        .label("Authentication method")
                        .fit()
                        .scrolls(true)
                        .on_pick(move |s: &mut AppState, idx, _tx| {
                            if let Some(mid) = ids.get(idx) {
                                s.settings_ui.selected_auth_method_id = Some(mid.clone());
                                s.settings_ui.api_key_edit = rune::TextEdit::new("");
                            }
                        }),
                    k,
                ));
                key_col = key_col.child(method_row);
            }

            if plain_api_methods.len() == 1 {
                let mut label_row = row().w_full().justify_between().items_center().child(
                    text(active_method.label.as_str())
                        .font(t.ui_small)
                        .color(t.text_muted),
                );
                if let Some(mask) = saved_mask {
                    label_row = label_row.child(status_badge(
                        k,
                        t,
                        format!("Saved ({mask})"),
                        Tone::Success,
                    ));
                }
                key_col = key_col.child(label_row);
            } else if let Some(mask) = saved_mask {
                key_col = key_col.child(
                    row()
                        .w_full()
                        .items_center()
                        .child(spacer())
                        .child(status_badge(k, t, format!("Saved ({mask})"), Tone::Success)),
                );
            }

            let key_input = el().grow(1.0).min_w(200.0).max_w(360.0).shrink().child(
                FilledInput::new(
                    TextInput::new(&s.settings_ui.api_key_edit)
                        .label(format!(
                            "{} {}",
                            provider_display_title(summary),
                            active_method.label
                        ))
                        .placeholder(if saved_mask.is_some() {
                            "Enter replacement API key…"
                        } else {
                            "Paste your API key…"
                        })
                        .secure()
                        .revealed(s.settings_ui.api_key_revealed)
                        .on_edit(|s: &mut AppState| &mut s.settings_ui.api_key_edit),
                    &s.settings_ui.api_key_edit,
                )
                .build(k, t)
                .key(format!("provider-api-key-{}", summary.id)),
            );

            let reveal_btn = IconButton::new(if s.settings_ui.api_key_revealed {
                &icons::EYE_OFF
            } else {
                &icons::EYE
            })
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Regular)
            .label(if s.settings_ui.api_key_revealed {
                "Hide API key"
            } else {
                "Reveal API key"
            })
            .on_press(|s: &mut AppState| {
                s.settings_ui.api_key_revealed = !s.settings_ui.api_key_revealed;
            })
            .build(k);

            let ws_key = active_ws_id.map(str::to_owned);
            let prov_key = summary.id.clone();
            let method_key = active_method.id.clone();
            let key_empty = s.settings_ui.api_key_edit.text.trim().is_empty();
            key_col = key_col.child(
                row()
                    .w_full()
                    .items_center()
                    .flex_wrap()
                    .gap(8.0)
                    .child(key_input)
                    .child(reveal_btn)
                    .child(
                        primary_button("Save key")
                            .icon(&icons::KEY)
                            .disabled(!can_mutate || key_empty)
                            .on_press(move |s: &mut AppState| {
                                if let Some(ws_id) = &ws_key {
                                    let val = s.settings_ui.api_key_edit.text.trim().to_string();
                                    if !val.is_empty() {
                                        s.dispatch(Action::Settings(
                                            SettingsAction::SetProviderApiKeyForMethod {
                                                workspace_id: ws_id.clone(),
                                                provider: prov_key.clone(),
                                                method_id: method_key.clone(),
                                                api_key: val,
                                            },
                                        ));
                                        s.settings_ui.api_key_edit = rune::TextEdit::new("");
                                    }
                                }
                            })
                            .build(k),
                    ),
            );
            if active_method.id == "api_key"
                && saved_mask.is_none()
                && key_empty
                && can_mutate
                && let Some(ws) = active_ws
                && let Some(control) = super::provider_checks::reuse(s, ws, &summary.id, k, t)
            {
                key_col = key_col.child(control);
            }
            body = body.child(key_col);
        }

        if !optional_search_methods.is_empty() {
            let saved_count = status.map_or(0, |st| {
                optional_search_methods
                    .iter()
                    .filter(|m| {
                        st.saved_api_key_masks
                            .get(&m.id)
                            .is_some_and(|mask| !mask.trim().is_empty())
                    })
                    .count()
            });
            let mut trailing = row().shrink().items_center().gap(8.0);
            if saved_count > 0 {
                trailing = trailing.child(status_badge(
                    k,
                    t,
                    format!("{saved_count} saved"),
                    Tone::Success,
                ));
            }
            trailing = trailing.child(
                secondary_button("Manage search keys")
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                        s.dispatch_tx(
                            Action::Navigate(NavAction::OpenSettingsIntent {
                                page: SettingsPageId::ToolAccess,
                                tab: Some("search".to_owned()),
                                section: None,
                                new_provider: false,
                            }),
                            tx,
                        );
                    })
                    .build(k)
                    .key(format!("provider-manage-search-keys-{}", summary.id)),
            );
            let mut search_keys_row = row()
                .w_full()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Web search tool keys")
                                .font(t.body)
                                .color(t.text_base),
                        )
                        .child(
                            text("Configure optional Exa, Parallel, and Perplexity keys in Tool Access → Search.")
                                .font(t.caption)
                                .color(t.text_muted)
                                .wrap(),
                        ),
                )
                .child(trailing);
            if !plain_api_methods.is_empty() {
                search_keys_row = search_keys_row
                    .pt(10.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted);
            }
            body = body.child(search_keys_row);
        }

        // 2. Structured credential methods (e.g. Amazon Bedrock `aws_default`, `aws_profile`, `aws_keys`, `api_key`)
        if !structured_methods.is_empty() {
            let active_method = s
                .settings_ui
                .selected_auth_method_id
                .as_deref()
                .and_then(|sel| structured_methods.iter().copied().find(|m| m.id == sel))
                .or_else(|| {
                    status
                        .and_then(|st| st.auth_method.as_deref())
                        .and_then(|cur| structured_methods.iter().copied().find(|m| m.id == cur))
                })
                .unwrap_or(structured_methods[0]);

            let mut cfg_col = col().w_full().gap(8.0);
            let labels: Vec<&str> = structured_methods
                .iter()
                .map(|m| m.label.as_str())
                .collect();
            let ids: Vec<String> = structured_methods.iter().map(|m| m.id.clone()).collect();
            let active_idx = structured_methods
                .iter()
                .position(|m| m.id == active_method.id);
            let method_row = el().w_full().min_w(0.0).child(segmented_control(
                SegmentedControl::new(&labels, active_idx)
                    .label("Credential method")
                    .fit()
                    .scrolls(true)
                    .on_pick(move |s: &mut AppState, idx, _tx| {
                        if let Some(mid) = ids.get(idx) {
                            s.settings_ui.selected_auth_method_id = Some(mid.clone());
                        }
                    }),
                k,
            ));
            cfg_col = cfg_col.child(method_row);

            let empty_edit = rune::TextEdit::new("");
            let fields = active_method.fields.as_deref().unwrap_or(&[]);
            let mut missing_required = false;
            for field in fields {
                let state_key = format!("{}:{}:{}", summary.id, active_method.id, field.id);
                let current_edit = s
                    .settings_ui
                    .provider_config_field_edits
                    .get(&state_key)
                    .unwrap_or(&empty_edit);
                if field.required == Some(true) && current_edit.text.trim().is_empty() {
                    missing_required = true;
                }
                let saved_mask = status
                    .and_then(|st| st.saved_field_masks.get(&field.id))
                    .filter(|m| !m.trim().is_empty());
                let placeholder = saved_mask
                    .map(|m| format!("Saved ({m})"))
                    .or_else(|| field.placeholder.clone())
                    .unwrap_or_else(|| field.label.clone());
                let is_secret = field.secret == Some(true) || field.kind == "password";
                let key_for_edit = state_key.clone();
                let mut input = TextInput::new(current_edit)
                    .label(field.label.as_str())
                    .placeholder(placeholder);
                if is_secret {
                    input = input.secure().revealed(false);
                }
                cfg_col = cfg_col.child(
                    FilledInput::new(
                        input.on_edit(move |s: &mut AppState| {
                            s.settings_ui
                                .provider_config_field_edits
                                .entry(key_for_edit.clone())
                                .or_insert_with(|| rune::TextEdit::new(""))
                        }),
                        current_edit,
                    )
                    .width(320.0)
                    .build(k, t),
                );
            }

            let ws_cfg = active_ws_id.map(str::to_owned);
            let prov_cfg = summary.id.clone();
            let method_cfg = active_method.id.clone();
            let field_ids: Vec<String> = fields.iter().map(|f| f.id.clone()).collect();
            cfg_col = cfg_col.child(
                row().items_center().gap(8.0).child(
                    primary_button("Save credentials")
                        .icon(&icons::KEY)
                        .disabled(!can_mutate || missing_required)
                        .on_press(move |s: &mut AppState| {
                            if let Some(ws_id) = &ws_cfg {
                                let mut values = std::collections::HashMap::new();
                                for fid in &field_ids {
                                    let sk = format!("{prov_cfg}:{method_cfg}:{fid}");
                                    if let Some(edit) =
                                        s.settings_ui.provider_config_field_edits.get(&sk)
                                    {
                                        let trimmed = edit.text.trim();
                                        if !trimmed.is_empty() {
                                            values.insert(fid.clone(), trimmed.to_string());
                                        }
                                    }
                                }
                                s.dispatch(Action::Settings(
                                    SettingsAction::SetProviderConfigForMethod {
                                        workspace_id: ws_id.clone(),
                                        provider: prov_cfg.clone(),
                                        method_id: method_cfg.clone(),
                                        values,
                                    },
                                ));
                                s.settings_ui.provider_config_field_edits.clear();
                            }
                        })
                        .build(k),
                ),
            );
            body = body.child(cfg_col);
        }

        // 3. Only code-based OAuth methods need a manual callback field.
        for oauth_method in oauth_methods {
            let ws_oauth = active_ws_id.map(str::to_owned);
            let prov_oauth = summary.id.clone();
            let requires_code = oauth_method.oauth_mode.as_deref() == Some("code");

            let ws_cb = active_ws_id.map(str::to_owned);
            let prov_cb = summary.id.clone();
            let method_cb = oauth_method.id.clone();
            let code_empty = s.settings_ui.oauth_code_edit.text.trim().is_empty();

            let mut oauth_actions = row().w_full().items_center().flex_wrap().gap(8.0).child(
                secondary_button(oauth_method.label.as_str())
                    .disabled(!can_mutate)
                    .on_press(move |s: &mut AppState| {
                        if let Some(ws_id) = &ws_oauth {
                            s.dispatch(Action::Settings(SettingsAction::StartProviderAuth {
                                workspace_id: ws_id.clone(),
                                provider: prov_oauth.clone(),
                            }));
                        }
                    })
                    .build(k),
            );

            if requires_code {
                oauth_actions = oauth_actions
                    .child(
                        FilledField::new(&s.settings_ui.oauth_code_edit)
                            .label("OAuth authorization code")
                            .placeholder("Code or callback URL...")
                            .width(240.0)
                            .on_edit(|s: &mut AppState| &mut s.settings_ui.oauth_code_edit)
                            .build(k, t),
                    )
                    .child(
                        secondary_button("Submit code")
                            .disabled(!can_mutate || code_empty)
                            .on_press(move |s: &mut AppState| {
                                if let Some(ws_id) = &ws_cb {
                                    let code =
                                        s.settings_ui.oauth_code_edit.text.trim().to_string();
                                    if !code.is_empty() {
                                        s.dispatch(Action::Settings(
                                            SettingsAction::CompleteProviderAuthCallback {
                                                workspace_id: ws_id.clone(),
                                                provider: prov_cb.clone(),
                                                method_id: method_cb.clone(),
                                                callback_input: code,
                                            },
                                        ));
                                        s.settings_ui.oauth_code_edit = rune::TextEdit::new("");
                                    }
                                }
                            })
                            .build(k),
                    );
            }

            let mut oauth_col = col()
                .w_full()
                .gap(8.0)
                .pt(10.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
                .child(text("OAuth sign-in").font(t.ui_small).color(t.text_muted))
                .child(oauth_actions);

            if let Some(ch) = extract_challenge(s, &summary.id) {
                let instr = ch
                    .get("challenge")
                    .unwrap_or(ch)
                    .get("instructions")
                    .and_then(Value::as_str)
                    .unwrap_or(if requires_code {
                        "Complete authorization in your browser, then paste the code above."
                    } else {
                        "Complete authorization in your browser to finish signing in."
                    });
                oauth_col = oauth_col.child(text(instr).font(t.body).color(t.text_muted).wrap());
                if let Some(safe_url) = ch
                    .get("challenge")
                    .unwrap_or(ch)
                    .get("url")
                    .and_then(Value::as_str)
                    .and_then(safe_auth_link)
                {
                    oauth_col = oauth_col.child(
                        row().child(
                            ghost_button("Open verification link")
                                .icon(&icons::EXTERNAL_LINK)
                                .control_size(ControlSize::Small)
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
            body = body.child(oauth_col);
        }
    }

    if has_managed_runtime(&summary.id) {
        body = body.child(managed_runtime_section(
            s,
            &summary.id,
            active_ws_id,
            merge_client_row,
            has_body_section,
            k,
            t,
        ));
    }

    if !summary.models.is_empty() || manage_models_dialog::can_add_custom_model(&summary.id) {
        let (preview, hidden_count) = provider_model_preview(&summary.models);
        let enabled_count = summary.models.iter().filter(|m| m.enabled).count();
        let pid_manage = summary.id.clone();

        let mut models_block = col()
            .w_full()
            .gap(8.0)
            .pt(10.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(8.0)
                    .child(
                        text("Available models")
                            .font(t.ui_small)
                            .color(t.text_muted),
                    )
                    .child(
                        row()
                            .items_center()
                            .gap(8.0)
                            .child(
                                text(if summary.models.is_empty() {
                                    "No discovered models".to_string()
                                } else {
                                    format!("{enabled_count} of {} enabled", summary.models.len())
                                })
                                .font(t.body)
                                .color(t.text_muted),
                            )
                            .child(
                                secondary_button("Manage models")
                                    .icon(&icons::SLIDERS_HORIZONTAL)
                                    .control_size(ControlSize::Small)
                                    .on_press(move |s: &mut AppState| {
                                        open_manage_models(s, &pid_manage);
                                    })
                                    .build(k),
                            ),
                    ),
            );

        if !preview.is_empty() {
            let mut pills = row().w_full().flex_wrap().gap(6.0);
            for label in preview {
                pills = pills.child(status_badge(k, t, label, Tone::Neutral));
            }
            if hidden_count > 0 {
                pills = pills.child(status_badge(
                    k,
                    t,
                    format!("+{hidden_count} more"),
                    Tone::Neutral,
                ));
            }
            models_block = models_block.child(pills);
        } else if !summary.models.is_empty() {
            models_block = models_block.child(
                text("No models enabled. Choose Manage models to enable models for chat.")
                    .font(t.caption)
                    .color(t.text_muted)
                    .wrap(),
            );
        }
        body = body.child(models_block);
    }

    if !uses_client_login(status) && is_provider_connected(summary, status, active_ws) {
        let pid_logout = summary.id.clone();
        body = body.child(
            row()
                .w_full()
                .justify_end()
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
                .child(
                    danger_button("Disconnect provider")
                        .control_size(ControlSize::Small)
                        .disabled(!can_mutate)
                        .on_press(move |s: &mut AppState| {
                            s.settings_ui.provider_logout_confirm_id = Some(pid_logout.clone());
                        })
                        .build(k),
                ),
        );
    }

    body
}

fn expand_provider(s: &mut AppState, provider_id: &str, initial_base: Option<&str>) {
    s.settings_ui.expanded_provider_id = Some(provider_id.to_owned());
    if s.settings_ui.provider_draft_for.as_deref() != Some(provider_id) {
        let base = initial_base.map(str::to_owned).unwrap_or_else(|| {
            s.provider_catalog
                .iter()
                .find(|entry| entry.id == provider_id)
                .map(existing_base_url)
                .unwrap_or_default()
        });
        s.settings_ui.provider_draft_for = Some(provider_id.to_owned());
        s.settings_ui.api_key_edit = rune::TextEdit::new("");
        s.settings_ui.api_key_revealed = false;
        s.settings_ui.provider_config_field_edits.clear();
        s.settings_ui.base_url_edit = rune::TextEdit::new(base.as_str());
        s.settings_ui.oauth_code_edit = rune::TextEdit::new("");
    }
    if has_managed_runtime(provider_id)
        && !s.provider_runtime_status_by_id.contains_key(provider_id)
        && (provider_id != "codex-cli" || s.codex_app_server_status.is_none())
        && let Some(ws_id) = s
            .resolve_management_workspace_id()
            .filter(|id| s.is_workspace_ws_connected(id))
            .map(str::to_owned)
        && !s.is_provider_runtime_checking(&ws_id, provider_id)
    {
        s.dispatch(Action::Settings(SettingsAction::CheckProviderRuntime {
            workspace_id: ws_id,
            provider: provider_id.to_owned(),
            check_latest: false,
        }));
    }
}

fn collapse_provider(s: &mut AppState) {
    s.settings_ui.expanded_provider_id = None;
    s.settings_ui.api_key_revealed = false;
    s.settings_ui.provider_config_field_edits.clear();
}

pub(crate) fn open_manage_models(s: &mut AppState, provider_id: &str) {
    let prev_ws = s.settings_ui.manage_models_workspace_id.clone();
    let next_ws = s
        .resolve_management_workspace_id()
        .filter(|id| s.is_workspace_ws_connected(id))
        .map(str::to_owned);
    let reset_edits =
        prev_ws != next_ws || s.settings_ui.manage_models_for.as_deref() != Some(provider_id);
    s.settings_ui.manage_models_workspace_id = next_ws;
    s.settings_ui.manage_models_provider_id = Some(provider_id.to_owned());
    s.settings_ui.manage_models_context_menu = None;
    if reset_edits {
        s.settings_ui.manage_models_for = Some(provider_id.to_owned());
        s.settings_ui.models_search_edit = rune::TextEdit::new("");
        s.settings_ui.custom_model_id_edit = rune::TextEdit::new("");
        s.settings_ui.custom_model_name_edit = rune::TextEdit::new("");
    }
}

#[allow(clippy::too_many_arguments)]
fn provider_card(
    s: &AppState,
    summary: &ProviderSummary,
    status: Option<&ProviderStatusSummary>,
    active_ws: Option<&WorkspaceRecord>,
    theme_sig: u64,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let expanded = s.settings_ui.expanded_provider_id.as_deref() == Some(summary.id.as_str());
    let connected = is_provider_connected(summary, status, active_ws);
    let (badge_label, badge_tone) = provider_status_badge(summary, status);
    let title = provider_display_title(summary);
    let subtitle = provider_subtitle(summary, status, connected);

    let build_header_row = || {
        let pid_toggle = summary.id.clone();
        let header = row()
            .key(format!("provider-toggle-{}", summary.id))
            .w_full()
            .justify_between()
            .items_center()
            .gap(layout::SPACE_MD)
            .px(layout::SPACE_SM)
            .py(layout::LIST_ROW_PY)
            .radius(layout::RADIUS_MD)
            .focusable(true)
            .role("button")
            .expanded(expanded)
            .label(format!("Toggle {title} settings"))
            .on_press(move |s: &mut AppState| {
                if s.settings_ui.expanded_provider_id.as_deref() == Some(pid_toggle.as_str()) {
                    collapse_provider(s);
                } else {
                    expand_provider(s, &pid_toggle, None);
                }
            })
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .items_center()
                    .gap(12.0)
                    .child(entity_icon(s, None, title, EntityIconSize::Md, k, t))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(text(title).font(t.body).color(t.text_base).truncate())
                            .child(
                                text(subtitle.as_str())
                                    .font(t.body)
                                    .color(t.text_muted)
                                    .truncate(),
                            ),
                    ),
            )
            .child(
                row()
                    .shrink()
                    .items_center()
                    .gap(8.0)
                    .child(status_badge(k, t, badge_label, badge_tone))
                    .child(
                        disclosure_chevron(expanded, 16.0, k.motion.disclosure).color(t.text_muted),
                    ),
            );
        k.interactive_with(header, t.hover, t.pressed)
    };

    let motion = s.motion_tokens();
    if !expanded {
        let mut h = DefaultHasher::new();
        (
            theme_sig,
            summary.id.as_str(),
            title,
            subtitle.as_str(),
            badge_label,
            badge_tone as u8,
        )
            .hash(&mut h);
        let key = format!("provider-card-{}", summary.id);
        return memo(key.as_str(), h.finish(), || {
            col().w_full().child(build_header_row())
        })
        .fold_glide(motion.fold_spring())
        .fold_feather(14.0);
    }

    col()
        .key(format!("provider-card-{}", summary.id))
        .w_full()
        .child(build_header_row())
        .child(
            expanded_provider_body(s, summary, status, active_ws, k, t)
                .key(format!("provider-body-{}", summary.id))
                .transition(motion.fold_body_transition()),
        )
        .fold_glide(motion.fold_spring())
        .fold_feather(14.0)
}

/// Shared by onboarding and Models. The socket, not a previous RPC error, owns availability.
pub(crate) fn provider_notice(s: &AppState, id: &str, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let runtime = s.workspace_runtime_by_id.get(id);
    let socket = s.workspace_socket_by_id.get(id);
    let server = runtime.map(|rt| &rt.server_state);
    let workspace_id = id.to_owned();
    let banner = if s.is_workspace_ws_connected(id) {
        let (method, error) = runtime?.provider_errors.first_key_value()?;
        let method = method.clone();
        Banner::new(Tone::Danger, error.as_str()).trailing(
            ghost_button("Dismiss")
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    if let Some(rt) = s.workspace_runtime_by_id.get_mut(&workspace_id) {
                        rt.provider_errors.remove(&method);
                    }
                })
                .build(k),
        )
    } else if s.pending_workspace_server_starts.contains(id)
        || matches!(server, Some(ServerLifecycleState::Starting { .. }))
        || socket.is_some_and(WsConnectionState::is_connecting_or_reconnecting)
    {
        let message = if matches!(socket, Some(WsConnectionState::Reconnecting { .. })) {
            "Reconnecting to the workspace…"
        } else {
            "Connecting to the workspace…"
        };
        Banner::new(Tone::Neutral, message)
    } else {
        let reason = match (server, socket) {
            (Some(ServerLifecycleState::Failed { message }), _) => Some(message),
            (
                _,
                Some(
                    WsConnectionState::Failed { reason } | WsConnectionState::Exhausted { reason },
                ),
            ) => Some(reason),
            _ => None,
        };
        let mut banner = Banner::new(Tone::Warning, "Couldn’t connect to the workspace.");
        if let Some(reason) = reason.filter(|r| !r.trim().is_empty()) {
            banner = banner.detail(reason);
        }
        banner.trailing(
            secondary_button("Retry")
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
                        workspace_id: workspace_id.clone(),
                    }));
                })
                .build(k)
                .key("provider-retry"),
        )
    };
    Some(banner.build(k, t).key("provider-notice"))
}

/// Renders the Models & Providers settings page.
pub fn view(s: &AppState, k: &Kit, t: &ThemeTokens) -> PageContent {
    // The grouped Chats label can represent several servers. Use the active one for RPCs.
    let active_ws_id = s.resolve_management_workspace_id();
    let connected_ws_id = active_ws_id.filter(|id| s.is_workspace_ws_connected(id));
    let active_ws: Option<&WorkspaceRecord> =
        active_ws_id.and_then(|id| s.workspaces.iter().find(|w| w.id == id));
    let statuses: &[ProviderStatusSummary] = active_ws_id
        .and_then(|id| s.workspace_runtime_by_id.get(id))
        .map(|rt| rt.provider_statuses.as_slice())
        .unwrap_or(&[]);

    let status_map: HashMap<&str, &ProviderStatusSummary> = statuses
        .iter()
        .map(|st| (st.provider.as_str(), st))
        .collect();

    let raw_catalog: &[ProviderSummary] = if s.provider_catalog.is_empty() {
        fallback_providers_slice()
    } else {
        &s.provider_catalog
    };
    let visible_catalog: Vec<&ProviderSummary> = if s.provider_catalog.is_empty() {
        raw_catalog.iter().collect()
    } else {
        raw_catalog
            .iter()
            .filter(|entry| is_user_facing_provider(&entry.id))
            .collect()
    };

    let filtered = sort_and_filter_provider_refs(
        visible_catalog.iter().copied(),
        &status_map,
        &s.settings_ui.provider_search_edit.text,
    );
    let mut connected_list = Vec::new();
    let mut available_list = Vec::new();
    for entry in filtered {
        let status = status_map.get(entry.id.as_str()).copied();
        if is_provider_connected(entry, status, active_ws) {
            connected_list.push((entry, status));
        } else {
            available_list.push((entry, status));
        }
    }

    let mut disconnected_all: Vec<&ProviderSummary> = Vec::new();
    let mut connected_total_count: usize = 0;
    for &p in &visible_catalog {
        let st = status_map.get(p.id.as_str()).copied();
        if is_provider_connected(p, st, active_ws) {
            connected_total_count += 1;
        } else {
            disconnected_all.push(p);
        }
    }

    let mut header_actions = Vec::new();
    if let Some(ws_id) = connected_ws_id {
        let ws_refresh = ws_id.to_string();
        header_actions.push(
            secondary_button("Refresh status")
                .icon(&icons::REFRESH_CCW)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Settings(SettingsAction::RefreshProviderCatalog {
                        workspace_id: ws_refresh.clone(),
                    }));
                    s.dispatch(Action::Settings(SettingsAction::CheckCodexAppServer {
                        workspace_id: ws_refresh.clone(),
                    }));
                    s.dispatch(Action::Settings(SettingsAction::CheckProviderRuntime {
                        workspace_id: ws_refresh.clone(),
                        provider: "antigravity-acp".to_string(),
                        check_latest: true,
                    }));
                })
                .build(k),
        );
    }

    if !disconnected_all.is_empty() {
        header_actions.push(
            primary_button("New provider")
                .icon(&icons::PLUS)
                .on_press(|s: &mut AppState| {
                    s.settings_ui.provider_new_dialog_open = true;
                })
                .build(k),
        );
    }

    let mut blocks: Vec<El> = Vec::new();
    if active_ws.is_none() {
        blocks.push(
            Banner::new(
                Tone::Warning,
                "Open or add a workspace first to connect AI providers and manage API keys.",
            )
            .build(k, t),
        );
    }
    if let Some(notice) = active_ws_id.and_then(|id| provider_notice(s, id, k, t)) {
        blocks.push(notice);
    }

    let search_bar = row()
        .key("providers-search-bar")
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(10.0)
        .py(0.0)
        .child(
            el().grow(1.0).min_w(184.0).max_w(320.0).child(
                search_field(&s.settings_ui.provider_search_edit, "Provider or model ID")
                    .label("Filter providers and models")
                    .on_edit(|s: &mut AppState| &mut s.settings_ui.provider_search_edit)
                    .on_clear(|s: &mut AppState, _tx| {
                        s.settings_ui.provider_search_edit = rune::TextEdit::new("");
                    })
                    .build(k, t),
            ),
        )
        .child(status_badge(
            k,
            t,
            format!(
                "{connected_total_count} of {} connected",
                visible_catalog.len()
            ),
            if connected_total_count == 0 {
                Tone::Neutral
            } else {
                Tone::Success
            },
        ));
    blocks.push(search_bar);

    let fold_growth = s.motion_tokens().fold_growth_spec();
    let query_empty = s.settings_ui.provider_search_edit.text.trim().is_empty();
    let theme_sig = theme_memo_sig(s, t);
    if !query_empty && connected_list.is_empty() && available_list.is_empty() {
        blocks.push(
            EmptyState::new("No matching providers")
                .icon(&icons::BOT)
                .subtitle("Try another provider or model search query.")
                .build(k, t),
        );
    } else {
        if query_empty || !connected_list.is_empty() {
            let mut connected_section = Section::new()
                .title("Connected providers")
                .description("Accounts and API keys active for chat and agent turns.")
                .growth(fold_growth);
            if connected_list.is_empty() {
                let mut empty = EmptyState::new("No providers connected yet")
                    .icon(&icons::BOT)
                    .subtitle(
                        "Connect a provider below or choose New provider to configure credentials.",
                    );
                if !disconnected_all.is_empty() {
                    empty = empty.action(
                        secondary_button("New provider")
                            .icon(&icons::PLUS)
                            .on_press(|s: &mut AppState| {
                                s.settings_ui.provider_new_dialog_open = true;
                            })
                            .build(k),
                    );
                }
                connected_section = connected_section.child(empty.build(k, t));
            } else {
                for (entry, status) in connected_list {
                    connected_section = connected_section
                        .child(provider_card(s, entry, status, active_ws, theme_sig, k, t));
                }
            }
            blocks.push(connected_section.build(k, t));
        }

        if !available_list.is_empty() {
            let mut available_section = Section::new()
                .title("Available providers")
                .description(
                    "Expand any provider to enter an API key, OAuth flow, or local runtime.",
                )
                .growth(fold_growth);
            for (entry, status) in available_list {
                available_section = available_section
                    .child(provider_card(s, entry, status, active_ws, theme_sig, k, t));
            }
            blocks.push(available_section.build(k, t));
        }
    }

    let mut overlays = Vec::new();

    if s.settings_ui.provider_new_dialog_open {
        let picker_list = if disconnected_all.is_empty() {
            text("All providers in the catalog are already connected.")
                .font(t.body)
                .color(t.text_muted)
        } else {
            let mut rows = Vec::with_capacity(disconnected_all.len());
            for entry in &disconnected_all {
                let title = provider_display_title(entry).to_string();
                let pid = entry.id.clone();
                let init_base = existing_base_url(entry);
                let configure = secondary_button("Configure")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState| {
                        s.settings_ui.provider_new_dialog_open = false;
                        expand_provider(s, &pid, Some(init_base.as_str()));
                    })
                    .build(k);
                rows.push(
                    ListRow::new(title.clone())
                        .leading(entity_icon(s, None, &title, EntityIconSize::Sm, k, t))
                        .trailing(Trailing::El(configure))
                        .build(k, t),
                );
            }
            setting_group(t, rows)
        };

        let scroll_picker = k.scroll_bar(
            col()
                .w_full()
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(12.0)
                .child(picker_list),
        );

        Dialog::new("new-provider-dialog", "New provider")
            .open(true)
            .width(500.0)
            .fit()
            .on_close(|s: &mut AppState| {
                s.settings_ui.provider_new_dialog_open = false;
            })
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(16.0)
                    .pb(16.0)
                    .gap(12.0)
                    .child(
                        text("Choose a provider to expand and configure credentials or OAuth sign-in.")
                            .font(t.body)
                            .color(t.text_muted)
                            .wrap(),
                    )
                    .child(el().w_full().h(260.0).child(scroll_picker)),
            )
            .build(k, &mut overlays);
    }

    manage_models_dialog::push_overlay(s, connected_ws_id, raw_catalog, k, t, &mut overlays);

    if let Some(logout_id) = s.settings_ui.provider_logout_confirm_id.as_deref() {
        let ws_logout = connected_ws_id.map(str::to_owned);
        confirm_dialog(
            ConfirmDialogSpec {
                key: "provider-logout-confirm",
                open: true,
                title: "Disconnect provider?",
                description: format!(
                    "Removes the stored credentials for {logout_id}, along with its saved models and any workspace defaults that use it. Existing chats keep their history."
                ),
                confirm_label: "Disconnect",
                danger: true,
            },
            |s| {
                s.settings_ui.provider_logout_confirm_id = None;
            },
            move |s| {
                if let (Some(ws_id), Some(pid)) =
                    (&ws_logout, s.settings_ui.provider_logout_confirm_id.take())
                {
                    s.dispatch(Action::Settings(SettingsAction::LogoutProvider {
                        workspace_id: ws_id.clone(),
                        provider: pid,
                    }));
                }
            },
            k,
            &mut overlays,
        );
    }

    blocks.extend(
        crate::views::settings::workspaces::models_defaults_sections_with_status_map(
            s,
            active_ws_id,
            &status_map,
            k,
            t,
            &mut overlays,
        ),
    );

    PageContent::simple(settings_page(blocks))
        .with_header_actions(header_actions)
        .with_overlays(overlays)
}

#[cfg(test)]
mod tests {
    use super::{collapse_provider, expand_provider, open_manage_models};
    use crate::state::{AppState, WorkspaceRecord};
    use crate::ws::WsConnectionState;

    #[test]
    fn collapse_and_switch_reset_reveal_and_clear_structured_field_edits() {
        let mut s = AppState::default();
        expand_provider(&mut s, "bedrock", None);
        s.settings_ui.api_key_revealed = true;
        s.settings_ui.provider_config_field_edits.insert(
            "bedrock:aws_keys:secret".into(),
            rune::TextEdit::new("super-secret"),
        );

        collapse_provider(&mut s);
        assert!(s.settings_ui.expanded_provider_id.is_none());
        assert!(!s.settings_ui.api_key_revealed);
        assert!(s.settings_ui.provider_config_field_edits.is_empty());

        expand_provider(&mut s, "bedrock", None);
        s.settings_ui.api_key_revealed = true;
        s.settings_ui.provider_config_field_edits.insert(
            "bedrock:aws_keys:secret".into(),
            rune::TextEdit::new("another-secret"),
        );

        expand_provider(&mut s, "openai", None);
        assert_eq!(
            s.settings_ui.expanded_provider_id.as_deref(),
            Some("openai")
        );
        assert!(!s.settings_ui.api_key_revealed);
        assert!(s.settings_ui.provider_config_field_edits.is_empty());
    }

    #[test]
    fn open_manage_models_resets_edits_when_workspace_or_provider_changes() {
        let mut s = AppState::default();
        s.workspaces
            .push(WorkspaceRecord::new("ws-1", "One", "/tmp/one", 1));
        s.workspaces
            .push(WorkspaceRecord::new("ws-2", "Two", "/tmp/two", 2));
        s.workspace_socket_by_id
            .insert("ws-1".into(), WsConnectionState::Connected);
        s.workspace_socket_by_id
            .insert("ws-2".into(), WsConnectionState::Connected);
        s.active_workspace_id = Some("ws-1".into());

        open_manage_models(&mut s, "openai");
        s.settings_ui.models_search_edit = rune::TextEdit::new("gpt");
        s.settings_ui.custom_model_id_edit = rune::TextEdit::new("custom-1");
        s.settings_ui.custom_model_name_edit = rune::TextEdit::new("Custom");

        // Re-opening same provider in same workspace preserves edits.
        open_manage_models(&mut s, "openai");
        assert_eq!(s.settings_ui.models_search_edit.text, "gpt");
        assert_eq!(s.settings_ui.custom_model_id_edit.text, "custom-1");
        assert_eq!(s.settings_ui.custom_model_name_edit.text, "Custom");

        // Switching workspace for the same provider resets edits.
        s.active_workspace_id = Some("ws-2".into());
        open_manage_models(&mut s, "openai");
        assert_eq!(
            s.settings_ui.manage_models_workspace_id.as_deref(),
            Some("ws-2")
        );
        assert!(s.settings_ui.models_search_edit.text.is_empty());
        assert!(s.settings_ui.custom_model_id_edit.text.is_empty());
        assert!(s.settings_ui.custom_model_name_edit.text.is_empty());

        // Switching provider in the same workspace also resets edits.
        s.settings_ui.models_search_edit = rune::TextEdit::new("claude");
        open_manage_models(&mut s, "anthropic");
        assert_eq!(
            s.settings_ui.manage_models_provider_id.as_deref(),
            Some("anthropic")
        );
        assert!(s.settings_ui.models_search_edit.text.is_empty());
    }
}
