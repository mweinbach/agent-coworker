//! Manage Models dialog (`apps/desktop/src/ui/settings/pages/ManageModelsDialog.tsx`).

use cowork_config::ModelCompactionMode;
use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{
    Checkbox, ControlSize, Dialog, IconButton, IconButtonVariant, Kit, ScrollBar, ScrollBarStyle,
};

use crate::actions::{Action, SettingsAction};
use crate::state::{AppState, ProviderModelSummary, ProviderSummary};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    FilledField, MenuRow, Tone, menu_section_label, primary_button, push_context_menu_at,
    search_field, secondary_button, status_badge,
};
use crate::views::settings::icons;
use crate::views::settings::primitives::{ConfirmDialogSpec, confirm_dialog, contains_ascii_ci};
use crate::views::settings::providers_utils::{compare_models_for_display, model_display_name};
use crate::views::settings::state::{ManageModelContextMenu, ManageModelsConfirm};

/// Filters a provider's model list by case-insensitive ID or display name query and sorts
/// deterministically (independent of `enabled` state).
pub fn filter_provider_models<'a>(
    models: &'a [ProviderModelSummary],
    query: &str,
) -> Vec<&'a ProviderModelSummary> {
    let needle = query.trim().to_ascii_lowercase();
    let mut filtered: Vec<&'a ProviderModelSummary> = if needle.is_empty() {
        models.iter().collect()
    } else {
        models
            .iter()
            .filter(|m| contains_ascii_ci(&m.id, &needle) || contains_ascii_ci(&m.name, &needle))
            .collect()
    };
    filtered.sort_by(|a, b| compare_models_for_display(a, b));
    filtered
}

/// Builds a provider-appropriate placeholder example for the custom model ID input.
pub fn custom_model_placeholder(provider_id: &str, models: &[ProviderModelSummary]) -> String {
    let mut sorted: Vec<&ProviderModelSummary> = models.iter().collect();
    sorted.sort_by(|a, b| compare_models_for_display(a, b));
    let example = sorted
        .first()
        .map(|m| m.id.as_str())
        .filter(|id| !id.trim().is_empty())
        .or_else(|| {
            cowork_config::ProviderName::parse(provider_id)
                .map(|p| p.spec().default_model.as_str())
                .filter(|id| !id.trim().is_empty())
        });
    match example {
        Some(id) => format!("Add custom model ID (e.g. {id})"),
        None => "Add custom model ID".to_string(),
    }
}

/// Returns whether a provider supports manually adding custom model identifiers.
pub fn can_add_custom_model(provider_id: &str) -> bool {
    cowork_config::ProviderName::parse(provider_id)
        .map(|provider| provider.supports_custom_model_ids())
        .unwrap_or(false)
}

/// Returns whether a provider exposes per-model server-side context compaction settings.
pub fn can_configure_compaction(provider_id: &str) -> bool {
    cowork_config::ProviderName::parse(provider_id)
        .map(|provider| provider.supports_model_compaction())
        .unwrap_or(false)
}

fn close_dialog(s: &mut AppState) {
    s.settings_ui.manage_models_provider_id = None;
    s.settings_ui.manage_models_workspace_id = None;
    s.settings_ui.manage_models_for = None;
    s.settings_ui.manage_models_context_menu = None;
    s.settings_ui.manage_models_confirm = None;
    s.settings_ui.models_search_edit = rune::TextEdit::new("");
    s.settings_ui.custom_model_id_edit = rune::TextEdit::new("");
    s.settings_ui.custom_model_name_edit = rune::TextEdit::new("");
}

fn workspace_matches_pinned(pinned: Option<&str>, active: Option<&str>) -> bool {
    pinned == active
}

fn ensure_pinned_target(s: &mut AppState, ws_id: &str, provider_id: &str) -> bool {
    let pinned_ok = s.settings_ui.manage_models_workspace_id.as_deref() == Some(ws_id)
        && s.settings_ui.manage_models_provider_id.as_deref() == Some(provider_id);
    let active_ok = s
        .resolve_management_workspace_id()
        .filter(|id| s.is_workspace_ws_connected(id))
        == Some(ws_id);
    if pinned_ok && active_ok {
        true
    } else {
        close_dialog(s);
        false
    }
}

/// Builds and pushes the Manage Models modal into `overlays` when open.
pub fn push_overlay(
    s: &AppState,
    active_ws_id: Option<&str>,
    catalog: &[ProviderSummary],
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
) {
    let Some(provider_id) = s.settings_ui.manage_models_provider_id.as_deref() else {
        return;
    };
    if !workspace_matches_pinned(
        s.settings_ui.manage_models_workspace_id.as_deref(),
        active_ws_id,
    ) {
        return;
    }

    let summary = catalog.iter().find(|entry| entry.id == provider_id);
    let provider_label = summary
        .map(|entry| {
            if entry.name.trim().is_empty() {
                entry.id.as_str()
            } else {
                entry.name.trim()
            }
        })
        .unwrap_or(provider_id);

    let all_models: &[ProviderModelSummary] = summary.map(|p| p.models.as_slice()).unwrap_or(&[]);
    let enabled_count = all_models.iter().filter(|m| m.enabled).count();
    let visible_models = filter_provider_models(all_models, &s.settings_ui.models_search_edit.text);
    let can_mutate = active_ws_id.is_some();
    let supports_compaction = can_configure_compaction(provider_id);

    let mut search_bar = row().w_full().items_center().flex_wrap().gap(8.0).child(
        el().grow(1.0).min_w(140.0).child(
            search_field(&s.settings_ui.models_search_edit, "Search models…")
                .label(format!("Search {provider_label} models"))
                .on_edit(|s: &mut AppState| &mut s.settings_ui.models_search_edit)
                .on_clear(|s: &mut AppState, _tx| {
                    s.settings_ui.models_search_edit = rune::TextEdit::new("");
                })
                .build(k, t),
        ),
    );

    if let Some(ws_id) = active_ws_id {
        let enable_ids: Vec<String> = visible_models
            .iter()
            .filter(|m| !m.enabled)
            .map(|m| m.id.clone())
            .collect();
        let disable_ids: Vec<String> = visible_models
            .iter()
            .filter(|m| m.enabled)
            .map(|m| m.id.clone())
            .collect();

        let ws_en = ws_id.to_string();
        let prov_en = provider_id.to_string();
        search_bar = search_bar.child(
            secondary_button("Enable all")
                .control_size(ControlSize::Small)
                .disabled(enable_ids.is_empty())
                .on_press(move |s: &mut AppState| {
                    if !ensure_pinned_target(s, &ws_en, &prov_en) {
                        return;
                    }
                    if !enable_ids.is_empty() {
                        let models = enable_ids.iter().map(|id| (id.clone(), true)).collect();
                        s.dispatch(Action::Settings(SettingsAction::SetModelsEnabled {
                            workspace_id: ws_en.clone(),
                            provider: prov_en.clone(),
                            models,
                        }));
                    }
                })
                .build(k)
                .key("manage-models-enable-all-btn"),
        );

        let ws_dis = ws_id.to_string();
        let prov_dis = provider_id.to_string();
        search_bar = search_bar.child(
            secondary_button("Disable all")
                .control_size(ControlSize::Small)
                .disabled(disable_ids.is_empty())
                .on_press(move |s: &mut AppState| {
                    if !ensure_pinned_target(s, &ws_dis, &prov_dis) {
                        return;
                    }
                    if !disable_ids.is_empty() {
                        let models = disable_ids.iter().map(|id| (id.clone(), false)).collect();
                        s.dispatch(Action::Settings(SettingsAction::SetModelsEnabled {
                            workspace_id: ws_dis.clone(),
                            provider: prov_dis.clone(),
                            models,
                        }));
                    }
                })
                .build(k)
                .key("manage-models-disable-all-btn"),
        );

        let ws_reset = ws_id.to_string();
        let prov_reset = provider_id.to_string();
        search_bar = search_bar.child(
            secondary_button("Reset defaults")
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    if !ensure_pinned_target(s, &ws_reset, &prov_reset) {
                        return;
                    }
                    s.settings_ui.manage_models_context_menu = None;
                    s.settings_ui.manage_models_confirm = Some(ManageModelsConfirm::ResetDefaults);
                })
                .build(k)
                .key("manage-models-reset-defaults-btn"),
        );

        let refreshing = s.is_provider_catalog_refreshing_for(ws_id, provider_id);
        let ws_refresh = ws_id.to_string();
        let prov_refresh = provider_id.to_string();
        let refresh_btn = secondary_button(if refreshing {
            "Refreshing…"
        } else {
            "Refresh"
        })
        .control_size(ControlSize::Small)
        .aria_disabled(refreshing)
        .on_press(move |s: &mut AppState| {
            if s.is_provider_catalog_refreshing_for(&ws_refresh, &prov_refresh)
                || !ensure_pinned_target(s, &ws_refresh, &prov_refresh)
            {
                return;
            }
            s.settings_ui.manage_models_context_menu = None;
            s.dispatch(Action::Settings(SettingsAction::RefreshProviderModels {
                workspace_id: ws_refresh.clone(),
                provider: prov_refresh.clone(),
            }));
        });
        let refresh_btn = if refreshing {
            refresh_btn.leading_with(|color| {
                rune::icon(&icons::REFRESH_CCW, 12.0)
                    .color(color)
                    .looping(rune::LoopSpec::rotation(0.9))
            })
        } else {
            refresh_btn.icon(&icons::REFRESH_CCW)
        };
        search_bar = search_bar.child(
            refresh_btn
                .build(k)
                .min_w(108.0)
                .key("manage-models-refresh-btn"),
        );
    }

    let mut list_col = col().w_full().gap(4.0).pr(8.0).instant_changes();
    if visible_models.is_empty() {
        let empty_msg = if all_models.is_empty() {
            if can_add_custom_model(provider_id) {
                "No models discovered yet. Add a custom model ID below to use one right away."
            } else {
                "No models discovered yet for this provider."
            }
        } else {
            "No models match your search."
        };
        list_col = list_col.child(
            el().w_full()
                .py(24.0)
                .center()
                .child(text(empty_msg).font(t.body).color(t.text_muted).wrap()),
        );
    } else {
        for model in visible_models {
            let ws_toggle = active_ws_id.map(str::to_owned);
            let prov_toggle = provider_id.to_string();
            let mid_toggle = model.id.clone();
            let next_enabled = !model.enabled;

            let label_text = model_display_name(model);
            let mut label_col = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(label_text).font(t.body).color(t.text_base).truncate());
            if label_text != model.id {
                label_col = label_col.child(
                    text(model.id.as_str())
                        .font(t.code)
                        .color(t.text_muted)
                        .truncate(),
                );
            }

            let checkbox = Checkbox::new(model.enabled)
                .disabled(!can_mutate)
                .build(k)
                .key(format!("manage-model-checkbox-{}", model.id))
                .focusable(false)
                .a11y_hidden();

            let has_delete = model.custom && active_ws_id.is_some();
            let mut toggle_area = row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(10.0)
                .px(10.0)
                .py(7.0)
                .role("checkbox")
                .checked(model.enabled)
                .label(format!(
                    "{} {}",
                    if model.enabled { "Disable" } else { "Enable" },
                    model.id
                ))
                .disabled(!can_mutate)
                .focusable(can_mutate)
                .child(checkbox)
                .child(label_col);

            if supports_compaction && model.compaction == ModelCompactionMode::Auto {
                toggle_area = toggle_area.child(status_badge(k, t, "Compaction: Auto", Tone::Info));
            }
            if model.supports_reasoning || model.built_in_reasoning {
                toggle_area = toggle_area.child(status_badge(k, t, "Reasoning", Tone::Neutral));
            }
            if model.custom {
                toggle_area = toggle_area.child(status_badge(k, t, "Custom", Tone::Success));
            }
            if let Some(ws_id) = ws_toggle {
                toggle_area = toggle_area.on_press(move |s: &mut AppState| {
                    if !ensure_pinned_target(s, &ws_id, &prov_toggle) {
                        return;
                    }
                    s.dispatch(Action::Settings(SettingsAction::SetModelEnabled {
                        workspace_id: ws_id.clone(),
                        provider: prov_toggle.clone(),
                        model: mid_toggle.clone(),
                        enabled: next_enabled,
                    }));
                });
            }

            let mut model_row = row()
                .key(format!("manage-model-row-{}", model.id))
                .w_full()
                .items_center()
                .radius(layout::RADIUS_MD)
                .child(toggle_area);
            if has_delete && let Some(ws_del) = active_ws_id.map(str::to_owned) {
                let prov_del = provider_id.to_string();
                let mid_del = model.id.clone();
                model_row = model_row.pr(6.0).child(
                    IconButton::new(&icons::TRASH)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .label(format!("Remove custom model {}", model.id))
                        .on_press(move |s: &mut AppState| {
                            if !ensure_pinned_target(s, &ws_del, &prov_del) {
                                return;
                            }
                            s.settings_ui.manage_models_confirm =
                                Some(ManageModelsConfirm::RemoveCustomModel(mid_del.clone()));
                        })
                        .build(k)
                        .key(format!("manage-model-delete-{}", model.id)),
                );
            }
            if can_mutate {
                model_row = k.interactive_with(model_row, t.hover, t.pressed);
            }

            if supports_compaction {
                let prov_ctx = provider_id.to_string();
                let mid_ctx = model.id.clone();
                model_row = model_row.on_secondary_press(move |s: &mut AppState, pt, _| {
                    s.settings_ui.manage_models_context_menu = Some(ManageModelContextMenu {
                        provider: prov_ctx.clone(),
                        model_id: mid_ctx.clone(),
                        point: pt,
                    });
                });
            }

            list_col = list_col.child(model_row);
        }
    }

    let scroll_list = col()
        .key(format!("manage-models-scroll-{provider_id}"))
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(20.0)
        .child(list_col)
        .scroll_bar_styled(ScrollBarStyle::scroll_view(k).always_visible().inside());

    let compaction_hint = if supports_compaction {
        " Right-click a model to set context compaction."
    } else {
        ""
    };
    let header_summary = text(format!(
        "{enabled_count} of {} enabled. Enabled models appear in model pickers; disabling never blocks a model that is already selected.{compaction_hint}",
        all_models.len()
    ))
    .font(t.body)
    .color(t.text_muted)
    .wrap();

    let mut body = col()
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .pb(16.0)
        .gap(12.0)
        .child(header_summary)
        .child(search_bar)
        .child(
            el().key("manage-models-list-frame")
                .w_full()
                .h(296.0)
                .radius(layout::RADIUS_LG)
                .fill(t.panel_bg)
                .border(1.0, t.border_muted)
                .px(6.0)
                .py(6.0)
                .child(scroll_list),
        );

    if can_add_custom_model(provider_id) {
        let draft_stale = s
            .settings_ui
            .manage_models_for
            .as_deref()
            .is_some_and(|for_id| for_id != provider_id);
        let empty_custom_edit = rune::TextEdit::new("");
        let custom_edit = if draft_stale {
            &empty_custom_edit
        } else {
            &s.settings_ui.custom_model_id_edit
        };
        let custom_id = custom_edit.text.trim().to_string();
        let add_disabled = !can_mutate || custom_id.is_empty();
        let ws_add = active_ws_id.map(str::to_owned);
        let prov_edit = provider_id.to_string();
        let prov_add = provider_id.to_string();

        body = body.child(
            row()
                .w_full()
                .items_center()
                .flex_wrap()
                .gap(8.0)
                .child(
                    el().grow(1.0).min_w(200.0).shrink().child(
                        FilledField::new(custom_edit)
                            .label("Custom model ID")
                            .placeholder(custom_model_placeholder(provider_id, all_models))
                            .on_edit(move |s: &mut AppState| {
                                if s.settings_ui.manage_models_for.as_deref()
                                    != Some(prov_edit.as_str())
                                {
                                    if s.settings_ui.manage_models_for.is_some() {
                                        s.settings_ui.custom_model_id_edit =
                                            rune::TextEdit::new("");
                                        s.settings_ui.custom_model_name_edit =
                                            rune::TextEdit::new("");
                                    }
                                    s.settings_ui.manage_models_for = Some(prov_edit.clone());
                                }
                                &mut s.settings_ui.custom_model_id_edit
                            })
                            .build(k, t),
                    ),
                )
                .child(
                    secondary_button("Add model")
                        .icon(&icons::PLUS)
                        .disabled(add_disabled)
                        .on_press(move |s: &mut AppState| {
                            if let Some(ws_id) = &ws_add {
                                if !ensure_pinned_target(s, ws_id, &prov_add) {
                                    return;
                                }
                                if s.settings_ui
                                    .manage_models_for
                                    .as_deref()
                                    .is_some_and(|for_id| for_id != prov_add.as_str())
                                {
                                    s.settings_ui.custom_model_id_edit = rune::TextEdit::new("");
                                    s.settings_ui.custom_model_name_edit = rune::TextEdit::new("");
                                    s.settings_ui.manage_models_for = Some(prov_add.clone());
                                    return;
                                }
                                let mid =
                                    s.settings_ui.custom_model_id_edit.text.trim().to_string();
                                if !mid.is_empty() {
                                    s.dispatch(Action::Settings(SettingsAction::AddCustomModel {
                                        workspace_id: ws_id.clone(),
                                        provider: prov_add.clone(),
                                        model_id: mid,
                                        display_name: None,
                                    }));
                                    s.settings_ui.custom_model_id_edit = rune::TextEdit::new("");
                                    s.settings_ui.custom_model_name_edit = rune::TextEdit::new("");
                                }
                            }
                        })
                        .build(k),
                ),
        );
    }

    body = body.child(
        row()
            .w_full()
            .justify_end()
            .child(primary_button("Done").on_press(close_dialog).build(k)),
    );

    Dialog::new(
        "manage-models-dialog",
        format!("Manage {provider_label} models"),
    )
    .open(true)
    .width(640.0)
    .fit()
    .on_close(close_dialog)
    .child(body)
    .build(k, overlays);

    if supports_compaction
        && let Some(menu) = s
            .settings_ui
            .manage_models_context_menu
            .as_ref()
            .filter(|m| m.provider == provider_id)
        && let Some(model) = all_models.iter().find(|m| m.id == menu.model_id)
    {
        let current = model.compaction;
        let close = |s: &mut AppState| {
            s.settings_ui.manage_models_context_menu = None;
        };
        let make_row = |label: &str, mode: ModelCompactionMode| {
            let ws_opt = active_ws_id.map(str::to_owned);
            let prov_opt = provider_id.to_string();
            let mid_opt = model.id.clone();
            MenuRow::new(label)
                .selected(current == mode)
                .disabled(!can_mutate)
                .on_click(move |s: &mut AppState| {
                    close(s);
                    if let Some(ws_id) = &ws_opt {
                        if !ensure_pinned_target(s, ws_id, &prov_opt) {
                            return;
                        }
                        if current != mode {
                            s.dispatch(Action::Settings(SettingsAction::SetModelCompaction {
                                workspace_id: ws_id.clone(),
                                provider: prov_opt.clone(),
                                model: mid_opt.clone(),
                                compaction: mode,
                            }));
                        }
                    }
                })
                .build(k, t)
                .key(format!("manage-model-compaction-{}", mode.as_str()))
        };
        let rows = vec![
            menu_section_label(k, t, "Context compaction"),
            make_row("Disabled", ModelCompactionMode::Disabled),
            make_row("Auto", ModelCompactionMode::Auto),
        ];
        push_context_menu_at(
            format!("manage-model-ctx-{}", model.id),
            menu.point.x,
            menu.point.y,
            rows,
            close,
            s.motion_tokens(),
            k,
            t,
            overlays,
        );
    }

    if let (Some(confirm), Some(ws_id)) =
        (s.settings_ui.manage_models_confirm.as_ref(), active_ws_id)
    {
        let (title, description, confirm_label) = match confirm {
            ManageModelsConfirm::RemoveCustomModel(model_id) => (
                "Remove custom model?",
                format!(
                    "Removes “{model_id}” from {provider_label}. You can add it again with its model ID."
                ),
                "Remove model",
            ),
            ManageModelsConfirm::ResetDefaults => (
                "Reset models to defaults?",
                format!(
                    "Replaces your choices of which {provider_label} models are enabled with the defaults. This cannot be undone."
                ),
                "Reset defaults",
            ),
        };
        let (workspace_id, provider) = (ws_id.to_owned(), provider_id.to_owned());
        confirm_dialog(
            ConfirmDialogSpec {
                key: "manage-models-confirm-dialog",
                open: true,
                title,
                description,
                confirm_label,
                danger: true,
            },
            |s| s.settings_ui.manage_models_confirm = None,
            move |s| {
                let Some(confirm) = s.settings_ui.manage_models_confirm.take() else {
                    return;
                };
                if !ensure_pinned_target(s, &workspace_id, &provider) {
                    return;
                }
                let (workspace_id, provider) = (workspace_id.clone(), provider.clone());
                s.dispatch(Action::Settings(match confirm {
                    ManageModelsConfirm::RemoveCustomModel(model_id) => {
                        SettingsAction::DeleteCustomModel {
                            workspace_id,
                            provider,
                            model_id,
                        }
                    }
                    ManageModelsConfirm::ResetDefaults => {
                        SettingsAction::ResetProviderModelPreferences {
                            workspace_id,
                            provider,
                        }
                    }
                }));
            },
            k,
            overlays,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::WorkspaceRecord;
    use crate::ws::WsConnectionState;

    #[test]
    fn workspace_matches_pinned_checks_exact_equality() {
        assert!(workspace_matches_pinned(Some("ws-1"), Some("ws-1")));
        assert!(workspace_matches_pinned(None, None));
        assert!(!workspace_matches_pinned(Some("ws-1"), Some("ws-2")));
        assert!(!workspace_matches_pinned(Some("ws-1"), None));
        assert!(!workspace_matches_pinned(None, Some("ws-1")));
    }

    #[test]
    fn close_dialog_and_ensure_pinned_target_clear_stale_state() {
        let mut s = AppState {
            active_workspace_id: Some("ws-1".into()),
            ..Default::default()
        };
        s.workspaces.push(WorkspaceRecord {
            id: "ws-1".into(),
            name: "One".into(),
            path: "/tmp/one".into(),
            ..Default::default()
        });
        s.workspaces.push(WorkspaceRecord {
            id: "ws-2".into(),
            name: "Two".into(),
            path: "/tmp/two".into(),
            ..Default::default()
        });
        s.workspace_socket_by_id
            .insert("ws-1".into(), WsConnectionState::Connected);
        s.settings_ui.manage_models_provider_id = Some("openai".into());
        s.settings_ui.manage_models_workspace_id = Some("ws-1".into());
        s.settings_ui.manage_models_for = Some("openai".into());
        s.settings_ui.models_search_edit = rune::TextEdit::new("gpt");
        s.settings_ui.custom_model_id_edit = rune::TextEdit::new("gpt-custom");
        s.settings_ui.custom_model_name_edit = rune::TextEdit::new("Custom");

        assert!(ensure_pinned_target(&mut s, "ws-1", "openai"));
        assert_eq!(s.settings_ui.models_search_edit.text, "gpt");
        assert_eq!(s.settings_ui.custom_model_id_edit.text, "gpt-custom");

        // Switching active workspace rejects the pinned target and clears dialog state.
        s.active_workspace_id = Some("ws-2".into());
        assert!(!ensure_pinned_target(&mut s, "ws-1", "openai"));
        assert_eq!(s.settings_ui.manage_models_provider_id, None);
        assert_eq!(s.settings_ui.manage_models_workspace_id, None);
        assert_eq!(s.settings_ui.manage_models_for, None);
        assert!(s.settings_ui.manage_models_context_menu.is_none());
        assert!(s.settings_ui.models_search_edit.text.is_empty());
        assert!(s.settings_ui.custom_model_id_edit.text.is_empty());
        assert!(s.settings_ui.custom_model_name_edit.text.is_empty());
    }
}
