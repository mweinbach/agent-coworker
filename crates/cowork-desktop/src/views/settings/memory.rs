//! Profile & Memory settings page (`SettingsPageId::ProfileMemory`).
//!
//! Ported from `apps/desktop/src/ui/settings/pages/WorkspacesPage.tsx` (`surface="profile"`),
//! `MemoryPage.tsx`, and `AdvancedMemoryPanel.tsx`.

use std::collections::HashMap;

use rune::{El, ScrollSpec, TextEdit, col, el, row, text};
use rune_kit::{ControlSize, Dialog, Kit, SegmentedControl, Select, TextArea};
use serde_json::{Value, json};

use crate::actions::{Action, NavAction, SettingsAction};
use crate::state::{AppState, ProviderStatusSummary, ScopedMemoryEntry, WorkspaceRecord};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    EmptyState, FilledField, SettingRow, Tone, disclosure_button, filled_select, filled_text_area,
    ghost_button, primary_button, search_field, secondary_button, segmented_control,
    settings_switch, status_badge,
};
use crate::views::settings::icons;
use crate::views::settings::primitives::{
    ConfirmDialogSpec, Section, cmp_ascii_ci, confirm_dialog, contains_ascii_ci,
    find_management_target, format_timestamp_friendly, management_targets, settings_page,
};
use crate::views::settings::providers::is_provider_connected;
use crate::views::settings::providers_utils::{model_display_name, sort_and_filter_provider_refs};
use crate::views::settings::shell::PageContent;

/// Reserved id for always-included hot workspace memory.
pub const HOT_MEMORY_ID: &str = "hot";

const ADVANCED_MEMORY_TYPES: &[&str] = &["note", "user", "feedback", "project", "reference"];

/// Resolves the draft memory key/id, defaulting blank input to `"hot"`.
pub fn resolve_draft_memory_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        HOT_MEMORY_ID.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Resolves the `cowork/memory/upsert` write mode for the remembered-fact dialog:
/// editing an existing entry uses `"upsert"`, while adding a new fact preserves
/// create-only semantics (`"create"`) so duplicate titles (including blank -> `"hot"`)
/// are rejected instead of silently overwriting existing content.
pub fn resolve_scoped_memory_save_mode(editing_key: Option<&str>) -> &'static str {
    if editing_key.is_some() {
        "upsert"
    } else {
        "create"
    }
}

/// Extracts `(userName, work, instructions, details)` from a workspace record.
pub fn resolve_user_profile(ws: &WorkspaceRecord) -> (String, String, String, String) {
    let name = ws.user_name.clone().unwrap_or_default();
    let up = ws.user_profile.as_ref().and_then(Value::as_object);
    let field = |k: &str| {
        up.and_then(|obj| obj.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    (name, field("work"), field("instructions"), field("details"))
}

/// Resolves whether Advanced Memory is enabled on the workspace.
pub fn is_advanced_memory_enabled(ws: &WorkspaceRecord) -> bool {
    ws.defaults
        .get("advancedMemory")
        .or_else(|| ws.defaults.get("defaultAdvancedMemory"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn default_str_field<'a>(ws: &'a WorkspaceRecord, key_a: &str, key_b: &str) -> &'a str {
    ws.defaults
        .get(key_a)
        .or_else(|| ws.defaults.get(key_b))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// One connected model offered by the memory / skill-improvement model selects.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModelChoice {
    /// `provider:model` ref stored in workspace defaults.
    pub value: String,
    /// Provider display name, shown as the option's group header.
    pub provider: String,
    /// Option label, unique across all choices (the select matches choices by label).
    pub label: String,
}

/// Group header above the "Default (…)" option in grouped model selects.
const DEFAULT_MODEL_GROUP: &str = "Automatic";
/// Listbox width for grouped model selects: wide enough for model names next to the check mark.
const MODEL_MENU_WIDTH: f32 = 320.0;

/// `(group, option)` pairs for `Select::grouped`: the default option first, then each connected
/// provider's models under its own header so long lists read as models, not repeated providers.
pub(crate) fn grouped_model_options<'a>(
    default_label: &'a str,
    choices: &'a [ModelChoice],
) -> Vec<(&'a str, &'a str)> {
    std::iter::once((DEFAULT_MODEL_GROUP, default_label))
        .chain(
            choices
                .iter()
                .map(|c| (c.provider.as_str(), c.label.as_str())),
        )
        .collect()
}

fn build_model_choices(s: &AppState, ws: Option<&WorkspaceRecord>) -> Vec<ModelChoice> {
    let statuses = ws
        .and_then(|w| s.workspace_runtime_by_id.get(&w.id))
        .map(|rt| rt.provider_statuses.as_slice())
        .unwrap_or(&[]);
    let status_map: HashMap<&str, &ProviderStatusSummary> = statuses
        .iter()
        .map(|st| (st.provider.as_str(), st))
        .collect();
    let mut out = Vec::new();
    for p in sort_and_filter_provider_refs(s.provider_catalog.iter(), &status_map, "") {
        let status = status_map.get(p.id.as_str()).copied();
        if !is_provider_connected(p, status, ws) {
            continue;
        }
        for m in &p.models {
            if !m.enabled {
                continue;
            }
            out.push((
                format!("{}:{}", p.id, m.id),
                p.name.clone(),
                model_display_name(m).to_string(),
                m.id.clone(),
            ));
        }
    }
    unique_model_choices(out)
}

/// Labels each model by its display name, adding the provider (then the model id) only where
/// that name would otherwise repeat, since grouped selects report the chosen option by label.
fn unique_model_choices(raw: Vec<(String, String, String, String)>) -> Vec<ModelChoice> {
    let count = |labels: &[String], label: &str| labels.iter().filter(|l| *l == label).count();
    let names: Vec<String> = raw.iter().map(|(_, _, name, _)| name.clone()).collect();
    let with_provider: Vec<String> = raw
        .iter()
        .map(|(_, provider, name, _)| format!("{name} ({provider})"))
        .collect();
    raw.into_iter()
        .enumerate()
        .map(|(i, (value, provider, name, id))| {
            let label = if count(&names, &name) == 1 {
                name
            } else if count(&with_provider, &with_provider[i]) == 1 {
                with_provider[i].clone()
            } else {
                format!("{name} ({provider} · {id})")
            };
            ModelChoice {
                value,
                provider,
                label,
            }
        })
        .collect()
}

/// Builds strict `MemoryAdvancedUpsertParams` JSON (`slug?`, `name`, `description`, `type?`, `body`).
pub fn build_advanced_memory_payload(
    editing_slug: Option<&str>,
    name: &str,
    description: &str,
    kind: &str,
    body: &str,
) -> Value {
    let mut obj = serde_json::Map::new();
    if let Some(slug) = editing_slug.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("slug".to_string(), Value::String(slug.to_string()));
    }
    obj.insert("name".to_string(), Value::String(name.trim().to_string()));
    obj.insert(
        "description".to_string(),
        Value::String(description.trim().to_string()),
    );
    if !kind.trim().is_empty() {
        obj.insert("type".to_string(), Value::String(kind.trim().to_string()));
    }
    obj.insert("body".to_string(), Value::String(body.trim().to_string()));
    Value::Object(obj)
}

fn sync_profile_fields_for_workspace_if_needed(s: &mut AppState, ws_id: &str) {
    if s.settings_ui.profile_synced_workspace_id.as_deref() == Some(ws_id) {
        return;
    }
    let (name, work, instructions, details) = s
        .workspaces
        .iter()
        .find(|w| w.id == ws_id)
        .map(resolve_user_profile)
        .unwrap_or_default();
    s.settings_ui.profile_name_edit = TextEdit::new(name);
    s.settings_ui.profile_work_edit = TextEdit::new(work);
    s.settings_ui.profile_instructions_edit = TextEdit::new(instructions);
    s.settings_ui.profile_details_edit = TextEdit::new(details);
    s.settings_ui.profile_synced_workspace_id = Some(ws_id.to_string());
}

fn active_workspace(s: &AppState) -> Option<&WorkspaceRecord> {
    if let Some(id) = s.resolve_management_workspace_id()
        && let Some(ws) = s.workspaces.iter().find(|w| w.id == id && !w.archived)
    {
        return Some(ws);
    }
    s.workspaces.iter().find(|w| !w.archived)
}

/// Builds the Profile & Memory (`SettingsPageId::ProfileMemory`) settings view.
pub fn view(s: &AppState, k: &Kit, t: &ThemeTokens) -> PageContent {
    let Some(ws) = active_workspace(s) else {
        return PageContent::simple(settings_page(vec![
            Section::new()
                .child(
                    EmptyState::new("No workspace selected")
                        .icon(&icons::USER_ROUND_COG)
                        .subtitle(
                            "Select or add a workspace to manage your profile, memory, and skill improvement.",
                        )
                        .build(k, t),
                )
                .build(k, t),
        ]));
    };

    let ws_id = ws.id.clone();
    let targets = management_targets(s);
    let active_target = find_management_target(s, &targets, Some(ws_id.as_str()));
    let mut overlays: Vec<El> = Vec::new();
    let mut sections: Vec<El> = Vec::new();

    // Target selector if per-workspace mode with multiple targets
    if s.desktop_settings.per_workspace_settings && targets.len() > 1 {
        let labels: Vec<String> = targets.iter().map(|t| t.label.clone()).collect();
        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let pairs: Vec<(String, String)> = targets
            .iter()
            .map(|t| (t.label.clone(), t.id.clone()))
            .collect();
        let current_label = active_target.map(|t| t.label.as_str());
        let open = s.settings_ui.open_select_key.as_deref() == Some("memory-target-select");
        let picker = filled_select(
            s,
            Select::new("memory-target-select", &label_refs)
                .label("Memory target")
                .width(220.0)
                .current(current_label)
                .open(open)
                .on_toggle(|s: &mut AppState| {
                    let open =
                        s.settings_ui.open_select_key.as_deref() == Some("memory-target-select");
                    s.settings_ui.open_select_key = if open {
                        None
                    } else {
                        Some("memory-target-select".to_string())
                    };
                })
                .on_close(|s: &mut AppState| {
                    if s.settings_ui.open_select_key.as_deref() == Some("memory-target-select") {
                        s.settings_ui.open_select_key = None;
                    }
                })
                .on_choose(move |s: &mut AppState, chosen, _tx| {
                    s.settings_ui.open_select_key = None;
                    if let Some((_, id)) = pairs.iter().find(|(lbl, _)| lbl == chosen) {
                        s.dispatch(Action::Navigate(NavAction::SelectWorkspace(id.clone())));
                    }
                }),
            k,
            t,
            &mut overlays,
        );

        sections.push(
            Section::new()
                .title("Memory target")
                .child(
                    SettingRow::new(
                        active_target
                            .map(|tgt| tgt.label.as_str())
                            .unwrap_or("Workspace"),
                    )
                    .description(active_target.map(|tgt| tgt.path.as_str()).unwrap_or(""))
                    .control(picker)
                    .build(k, t),
                )
                .build(k, t),
        );
    }

    // 1. User Profile Card
    let (saved_name, saved_work, saved_instructions, saved_details) = resolve_user_profile(ws);
    let synced_this_ws =
        s.settings_ui.profile_synced_workspace_id.as_deref() == Some(ws_id.as_str());
    let name_fallback = (!synced_this_ws).then(|| TextEdit::new(saved_name.as_str()));
    let work_fallback = (!synced_this_ws).then(|| TextEdit::new(saved_work.as_str()));
    let inst_fallback = (!synced_this_ws).then(|| TextEdit::new(saved_instructions.as_str()));
    let det_fallback = (!synced_this_ws).then(|| TextEdit::new(saved_details.as_str()));

    let name_edit = name_fallback
        .as_ref()
        .unwrap_or(&s.settings_ui.profile_name_edit);
    let work_edit = work_fallback
        .as_ref()
        .unwrap_or(&s.settings_ui.profile_work_edit);
    let inst_edit = inst_fallback
        .as_ref()
        .unwrap_or(&s.settings_ui.profile_instructions_edit);
    let det_edit = det_fallback
        .as_ref()
        .unwrap_or(&s.settings_ui.profile_details_edit);

    let profile_dirty = name_edit.text != saved_name
        || work_edit.text != saved_work
        || inst_edit.text != saved_instructions
        || det_edit.text != saved_details;

    let ws_1 = ws_id.clone();
    let ws_2 = ws_id.clone();
    let ws_3 = ws_id.clone();
    let ws_4 = ws_id.clone();
    let ws_save_profile = ws_id.clone();

    let mut save_row = row().items_center().gap(10.0).child(
        primary_button("Save changes")
            .icon(&icons::SAVE)
            .disabled(!profile_dirty)
            .on_press(move |s: &mut AppState| {
                let (name, work, inst, det) =
                    if s.settings_ui.profile_synced_workspace_id.as_deref()
                        == Some(ws_save_profile.as_str())
                    {
                        (
                            s.settings_ui.profile_name_edit.text.clone(),
                            s.settings_ui.profile_work_edit.text.clone(),
                            s.settings_ui.profile_instructions_edit.text.clone(),
                            s.settings_ui.profile_details_edit.text.clone(),
                        )
                    } else {
                        s.workspaces
                            .iter()
                            .find(|w| w.id == ws_save_profile)
                            .map(resolve_user_profile)
                            .unwrap_or_default()
                    };
                s.settings_ui.profile_saved_banner = true;
                s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                    workspace_id: ws_save_profile.clone(),
                    defaults: json!({
                        "userName": name,
                        "userProfile": {
                            "work": work,
                            "instructions": inst,
                            "details": det,
                        }
                    }),
                }));
            })
            .build(k),
    );
    if s.settings_ui.profile_saved_banner && !profile_dirty {
        save_row = save_row.child(status_badge(k, t, "Saved", Tone::Success));
    }

    let profile_body = col()
        .w_full()
        .py(16.0)
        .gap(14.0)
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("Your name").font(t.body).color(t.text_base))
                .child(
                    FilledField::new(name_edit)
                        .label("Your name")
                        .placeholder("Name used in prompt context")
                        .on_edit(move |s: &mut AppState| {
                            s.settings_ui.profile_saved_banner = false;
                            sync_profile_fields_for_workspace_if_needed(s, &ws_1);
                            &mut s.settings_ui.profile_name_edit
                        })
                        .build(k, t),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("Role or work context").font(t.body).color(t.text_base))
                .child(filled_text_area(
                    TextArea::new(work_edit)
                        .label("Work context")
                        .placeholder("Role, team, domain, or responsibilities")
                        .rows(3)
                        .on_edit(move |s: &mut AppState| {
                            s.settings_ui.profile_saved_banner = false;
                            sync_profile_fields_for_workspace_if_needed(s, &ws_2);
                            &mut s.settings_ui.profile_work_edit
                        }),
                    work_edit,
                    k,
                    t,
                )),
        )
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("Instructions").font(t.body).color(t.text_base))
                .child(filled_text_area(
                    TextArea::new(inst_edit)
                        .label("Profile instructions")
                        .placeholder("Behavior instructions the agent should follow")
                        .rows(3)
                        .on_edit(move |s: &mut AppState| {
                            s.settings_ui.profile_saved_banner = false;
                            sync_profile_fields_for_workspace_if_needed(s, &ws_3);
                            &mut s.settings_ui.profile_instructions_edit
                        }),
                    inst_edit,
                    k,
                    t,
                )),
        )
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("Background details").font(t.body).color(t.text_base))
                .child(filled_text_area(
                    TextArea::new(det_edit)
                        .label("Profile details")
                        .placeholder("Personal or project details the agent should remember")
                        .rows(3)
                        .on_edit(move |s: &mut AppState| {
                            s.settings_ui.profile_saved_banner = false;
                            sync_profile_fields_for_workspace_if_needed(s, &ws_4);
                            &mut s.settings_ui.profile_details_edit
                        }),
                    det_edit,
                    k,
                    t,
                )),
        )
        .child(save_row);

    sections.push(
        Section::new()
            .title("Your profile")
            .description("Optional context Cowork includes in your prompts.")
            .child(profile_body)
            .build(k, t),
    );

    // 2. Advanced memory section
    let adv_mem_enabled = is_advanced_memory_enabled(ws);
    let model_choices = if adv_mem_enabled {
        build_model_choices(s, Some(ws))
    } else {
        Vec::new()
    };
    let ws_id_adv = ws_id.clone();

    let mut adv_mem_section = Section::new()
        .title("Advanced memory")
        .description(
            "Agent-driven memory that summarizes each turn into indexed files Cowork can recall.",
        )
        .child(
            SettingRow::new("Enable advanced memory")
                .description(
                    "Replaces the manual remembered-facts list with agent-maintained memory files.",
                )
                .control(
                    settings_switch(adv_mem_enabled, "Advanced memory")
                        .on_toggle(move |s: &mut AppState| {
                            s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                                workspace_id: ws_id_adv.clone(),
                                defaults: json!({ "advancedMemory": !adv_mem_enabled }),
                            }));
                        })
                        .build(k),
                )
                .build(k, t),
        );

    if adv_mem_enabled {
        let current_gen_model =
            default_str_field(ws, "memoryGenerationModel", "defaultMemoryGenerationModel");
        let gen_options = grouped_model_options("Default (economical)", &model_choices);
        let current_gen_label = model_choices
            .iter()
            .find(|c| c.value == current_gen_model)
            .map(|c| c.label.as_str())
            .unwrap_or("Default (economical)");
        let gen_open = s.settings_ui.open_select_key.as_deref() == Some("memory-generation-model");
        let gen_pairs = model_choices.clone();
        let ws_id_gen = ws_id.clone();

        let gen_select = filled_select(
            s,
            Select::grouped("memory-generation-model", &gen_options)
                .label("Memory generation model")
                .width(240.0)
                .menu_width(MODEL_MENU_WIDTH)
                .current(Some(current_gen_label))
                .open(gen_open)
                .on_toggle(|s: &mut AppState| {
                    let open =
                        s.settings_ui.open_select_key.as_deref() == Some("memory-generation-model");
                    s.settings_ui.open_select_key = if open {
                        None
                    } else {
                        Some("memory-generation-model".to_string())
                    };
                })
                .on_close(|s: &mut AppState| {
                    if s.settings_ui.open_select_key.as_deref() == Some("memory-generation-model") {
                        s.settings_ui.open_select_key = None;
                    }
                })
                .on_choose(move |s: &mut AppState, chosen, _tx| {
                    s.settings_ui.open_select_key = None;
                    let defaults =
                        if let Some(choice) = gen_pairs.iter().find(|c| c.label == chosen) {
                            json!({ "memoryGenerationModel": choice.value })
                        } else {
                            json!({ "clearMemoryGenerationModel": true })
                        };
                    s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                        workspace_id: ws_id_gen.clone(),
                        defaults,
                    }));
                }),
            k,
            t,
            &mut overlays,
        );

        adv_mem_section = adv_mem_section.child(
            SettingRow::new("Memory generation model")
                .description("Model used to summarize turns into memory files.")
                .control(gen_select)
                .build(k, t),
        );
    }

    sections.push(adv_mem_section.build(k, t));

    // 4. Memory CRUD panel (Advanced file-based OR Legacy remembered facts)
    if adv_mem_enabled {
        sections.push(build_advanced_memory_section(
            s,
            &ws_id,
            k,
            t,
            &mut overlays,
        ));
    } else {
        sections.push(build_legacy_memory_section(s, &ws_id, k, t, &mut overlays));
    }

    PageContent::simple(settings_page(sections)).with_overlays(overlays)
}

fn build_advanced_memory_section(
    s: &AppState,
    ws_id: &str,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
) -> El {
    let mut section = Section::new()
        .title("Memory files")
        .description(
            "Indexed memory files maintained automatically as you work, or added manually.",
        )
        .action(
            secondary_button("Add memory")
                .control_size(ControlSize::Small)
                .icon(&icons::PLUS)
                .on_press(|s: &mut AppState| {
                    s.settings_ui.advanced_memory_editing_slug = None;
                    s.settings_ui.advanced_memory_type = "note".to_string();
                    s.settings_ui.advanced_memory_key_edit = TextEdit::new("");
                    s.settings_ui.advanced_memory_desc_edit = TextEdit::new("");
                    s.settings_ui.advanced_memory_content_edit = TextEdit::new("");
                    s.settings_ui.advanced_memory_dialog_open = true;
                    s.settings_ui.advanced_memory_editor_generation += 1;
                })
                .build(k),
        );

    let advanced_memories = s.advanced_memories_for_workspace(ws_id);
    if advanced_memories.is_empty() {
        section = section.child(
            EmptyState::new("No memories yet")
                .icon(&icons::BOT)
                .subtitle("They are written automatically as you work, or add one yourself.")
                .build(k, t),
        );
    } else {
        for entry in advanced_memories {
            let slug = entry.get("slug").and_then(Value::as_str).unwrap_or("");
            let name = entry.get("name").and_then(Value::as_str).unwrap_or(slug);
            let desc = entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let kind = entry.get("type").and_then(Value::as_str).unwrap_or("note");

            let expanded = s.settings_ui.expanded_advanced_memory_slugs.contains(slug);
            let slug_toggle = slug.to_string();

            let mut item = col().w_full().py(layout::SPACE_MD).gap(8.0).child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .items_center()
                            .gap(8.0)
                            .child(
                                disclosure_button(name, expanded, true, k)
                                    .on_press(move |s: &mut AppState| {
                                        if s.settings_ui
                                            .expanded_advanced_memory_slugs
                                            .contains(&slug_toggle)
                                        {
                                            s.settings_ui
                                                .expanded_advanced_memory_slugs
                                                .remove(&slug_toggle);
                                        } else {
                                            s.settings_ui
                                                .expanded_advanced_memory_slugs
                                                .insert(slug_toggle.clone());
                                        }
                                    })
                                    .build(k),
                            )
                            .child(status_badge(k, t, kind.to_uppercase(), Tone::Neutral)),
                    )
                    .child(text(desc).font(t.body).color(t.text_muted).wrap()),
            );

            if expanded {
                let body = entry.get("body").and_then(Value::as_str).unwrap_or("");
                let ws_edit = ws_id.to_string();
                let slug_edit = slug.to_string();
                let slug_del = slug.to_string();
                item = item
                    .child(
                        col()
                            .w_full()
                            .px(12.0)
                            .py(12.0)
                            .radius(layout::RADIUS_MD)
                            .fill(t.fill_soft)
                            .child(text(body).font(t.body).color(t.text_base).wrap()),
                    )
                    .child(
                        row()
                            .items_center()
                            .gap(8.0)
                            .child(
                                secondary_button("Edit")
                                    .control_size(ControlSize::Small)
                                    .on_press(move |s: &mut AppState| {
                                        let found = s
                                            .advanced_memories_for_workspace(&ws_edit)
                                            .iter()
                                            .find(|e| {
                                                e.get("slug").and_then(Value::as_str).unwrap_or("")
                                                    == slug_edit
                                            });
                                        let (name_v, desc_v, kind_v, body_v) = found
                                            .map(|e| {
                                                (
                                                    e.get("name")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or(slug_edit.as_str())
                                                        .to_string(),
                                                    e.get("description")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("")
                                                        .to_string(),
                                                    e.get("type")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("note")
                                                        .to_string(),
                                                    e.get("body")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("")
                                                        .to_string(),
                                                )
                                            })
                                            .unwrap_or_else(|| {
                                                (
                                                    slug_edit.clone(),
                                                    String::new(),
                                                    "note".to_string(),
                                                    String::new(),
                                                )
                                            });
                                        s.settings_ui.advanced_memory_editing_slug =
                                            Some(slug_edit.clone());
                                        s.settings_ui.advanced_memory_type = kind_v;
                                        s.settings_ui.advanced_memory_key_edit =
                                            TextEdit::new(name_v);
                                        s.settings_ui.advanced_memory_desc_edit =
                                            TextEdit::new(desc_v);
                                        s.settings_ui.advanced_memory_content_edit =
                                            TextEdit::new(body_v);
                                        s.settings_ui.advanced_memory_dialog_open = true;
                                        s.settings_ui.advanced_memory_editor_generation += 1;
                                    })
                                    .build(k),
                            )
                            .child(
                                ghost_button("Delete")
                                    .control_size(ControlSize::Small)
                                    .icon(&icons::TRASH)
                                    .on_press(move |s: &mut AppState| {
                                        s.settings_ui.advanced_memory_delete_confirm_slug =
                                            Some(slug_del.clone());
                                    })
                                    .build(k),
                            ),
                    );
            }

            section = section.child(item);
        }
    }

    // Advanced memory editor dialog
    if s.settings_ui.advanced_memory_dialog_open {
        let editing = s.settings_ui.advanced_memory_editing_slug.is_some();
        let can_save = !s
            .settings_ui
            .advanced_memory_key_edit
            .text
            .trim()
            .is_empty()
            && !s
                .settings_ui
                .advanced_memory_content_edit
                .text
                .trim()
                .is_empty();
        let type_open = s.settings_ui.open_select_key.as_deref() == Some("advanced-memory-type");
        let type_select = filled_select(
            s,
            Select::new("advanced-memory-type", ADVANCED_MEMORY_TYPES)
                .label("Memory record type")
                .width(180.0)
                .current(Some(s.settings_ui.advanced_memory_type.as_str()))
                .open(type_open)
                .on_toggle(|s: &mut AppState| {
                    let open =
                        s.settings_ui.open_select_key.as_deref() == Some("advanced-memory-type");
                    s.settings_ui.open_select_key = if open {
                        None
                    } else {
                        Some("advanced-memory-type".to_string())
                    };
                })
                .on_close(|s: &mut AppState| {
                    if s.settings_ui.open_select_key.as_deref() == Some("advanced-memory-type") {
                        s.settings_ui.open_select_key = None;
                    }
                })
                .on_choose(|s: &mut AppState, chosen, _tx| {
                    s.settings_ui.open_select_key = None;
                    s.settings_ui.advanced_memory_type = chosen.to_string();
                }),
            k,
            t,
            overlays,
        );

        let ws_save = ws_id.to_string();
        let footer = row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .pt(8.0)
            .child(
                ghost_button("Cancel")
                    .on_press(|s: &mut AppState| {
                        s.settings_ui.advanced_memory_dialog_open = false;
                        s.settings_ui.advanced_memory_editing_slug = None;
                    })
                    .build(k),
            )
            .child(
                primary_button(if editing {
                    "Save changes"
                } else {
                    "Add memory"
                })
                .disabled(!can_save)
                .on_press(move |s: &mut AppState| {
                    let entry = build_advanced_memory_payload(
                        s.settings_ui.advanced_memory_editing_slug.as_deref(),
                        &s.settings_ui.advanced_memory_key_edit.text,
                        &s.settings_ui.advanced_memory_desc_edit.text,
                        &s.settings_ui.advanced_memory_type,
                        &s.settings_ui.advanced_memory_content_edit.text,
                    );
                    s.dispatch(Action::Settings(SettingsAction::UpsertAdvancedMemory {
                        workspace_id: ws_save.clone(),
                        entry,
                    }));
                })
                .build(k),
            );

        Dialog::new(
            "advanced-memory-dialog",
            if editing { "Edit memory" } else { "Add memory" },
        )
        .open(true)
        .width(520.0)
        .fit()
        .on_close(|s: &mut AppState| {
            s.settings_ui.advanced_memory_dialog_open = false;
            s.settings_ui.advanced_memory_editing_slug = None;
        })
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .pb(16.0)
                .gap(12.0)
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(text("Name").font(t.ui_small).color(t.text_muted))
                        .child(
                            FilledField::new(&s.settings_ui.advanced_memory_key_edit)
                                .label("Name")
                                .placeholder("Project release convention")
                                .on_edit(|s: &mut AppState| {
                                    &mut s.settings_ui.advanced_memory_key_edit
                                })
                                .build(k, t),
                        ),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(text("Type").font(t.ui_small).color(t.text_muted))
                        .child(type_select),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(text("Description").font(t.ui_small).color(t.text_muted))
                        .child(
                            FilledField::new(&s.settings_ui.advanced_memory_desc_edit)
                                .label("Description")
                                .placeholder("Short index summary for recall")
                                .on_edit(|s: &mut AppState| {
                                    &mut s.settings_ui.advanced_memory_desc_edit
                                })
                                .build(k, t),
                        ),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(text("Content").font(t.ui_small).color(t.text_muted))
                        .child(filled_text_area(
                            TextArea::new(&s.settings_ui.advanced_memory_content_edit)
                                .label("Content")
                                .placeholder("Details Cowork should recall")
                                .rows(5)
                                .on_edit(|s: &mut AppState| {
                                    &mut s.settings_ui.advanced_memory_content_edit
                                }),
                            &s.settings_ui.advanced_memory_content_edit,
                            k,
                            t,
                        )),
                )
                .child(footer),
        )
        .build(k, overlays);
    }

    if let Some(slug) = s.settings_ui.advanced_memory_delete_confirm_slug.clone() {
        let ws_del = ws_id.to_string();
        confirm_dialog(
            ConfirmDialogSpec {
                key: "advanced-memory-delete-confirm",
                open: true,
                title: "Delete memory",
                description: format!(
                    "Delete \"{slug}\"? This memory file will be permanently removed."
                ),
                confirm_label: "Delete",
                danger: true,
            },
            |s| s.settings_ui.advanced_memory_delete_confirm_slug = None,
            move |s| {
                s.settings_ui.advanced_memory_delete_confirm_slug = None;
                s.dispatch(Action::Settings(SettingsAction::DeleteAdvancedMemory {
                    workspace_id: ws_del.clone(),
                    id: slug.clone(),
                }));
            },
            k,
            overlays,
        );
    }

    section.build(k, t)
}

fn scoped_memory_entries(s: &AppState, ws_id: &str) -> Vec<ScopedMemoryEntry> {
    s.scoped_memories_for_workspace(ws_id)
}

fn memory_scope_label(scope: &str) -> &'static str {
    if scope == "user" {
        "Everywhere"
    } else {
        "Workspace"
    }
}

fn build_legacy_memory_section(
    s: &AppState,
    ws_id: &str,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
) -> El {
    let query = s
        .settings_ui
        .memory_filter_edit
        .text
        .trim()
        .to_ascii_lowercase();
    let scope_filter = s.settings_ui.memory_scope_filter.as_str();
    let entries = scoped_memory_entries(s, ws_id);
    let mut filtered: Vec<ScopedMemoryEntry> = entries
        .into_iter()
        .filter(|entry| {
            let normalized_scope = if entry.scope == "user" {
                "user"
            } else {
                "workspace"
            };
            scope_filter == "all" || normalized_scope == scope_filter
        })
        .filter(|entry| {
            query.is_empty()
                || contains_ascii_ci(&entry.id, &query)
                || contains_ascii_ci(&entry.content, &query)
        })
        .collect();
    filtered.sort_by(|a, b| {
        (a.id != HOT_MEMORY_ID)
            .cmp(&(b.id != HOT_MEMORY_ID))
            .then_with(|| (a.scope != "user").cmp(&(b.scope != "user")))
            .then_with(|| cmp_ascii_ci(&a.id, &b.id))
    });

    let scope_idx = match scope_filter {
        "workspace" => 1,
        "user" => 2,
        _ => 0,
    };
    let ws_refresh = ws_id.to_string();
    let header_actions = row()
        .items_center()
        .flex_wrap()
        .gap(8.0)
        .child(segmented_control(
            SegmentedControl::new(&["All", "Workspace", "Everywhere"], Some(scope_idx))
                .label("Memory scope filter")
                .fit()
                .on_pick(|s: &mut AppState, idx, _tx| {
                    s.settings_ui.memory_scope_filter = match idx {
                        1 => "workspace",
                        2 => "user",
                        _ => "all",
                    }
                    .to_string();
                }),
            k,
        ))
        .child(
            el().grow(1.0).min_w(160.0).max_w(180.0).child(
                search_field(&s.settings_ui.memory_filter_edit, "Filter facts…")
                    .label("Filter facts")
                    .on_edit(|s: &mut AppState| &mut s.settings_ui.memory_filter_edit)
                    .on_clear(|s: &mut AppState, _tx| {
                        s.settings_ui.memory_filter_edit = TextEdit::new("");
                    })
                    .build(k, t),
            ),
        )
        .child(
            secondary_button("Refresh")
                .control_size(ControlSize::Small)
                .icon(&icons::REFRESH_CCW)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Settings(SettingsAction::ReadMemories {
                        workspace_id: ws_refresh.clone(),
                        scope: None,
                    }));
                })
                .build(k),
        )
        .child(
            secondary_button("Add memory")
                .control_size(ControlSize::Small)
                .icon(&icons::PLUS)
                .on_press(|s: &mut AppState| {
                    s.settings_ui.memory_editing_key = None;
                    let default_scope = if s.settings_ui.memory_scope_filter == "user" {
                        "user"
                    } else {
                        "workspace"
                    };
                    s.settings_ui.memory_draft_scope = default_scope.to_string();
                    s.settings_ui.memory_editing_scope = default_scope.to_string();
                    s.settings_ui.memory_key_edit = TextEdit::new("");
                    s.settings_ui.memory_content_edit = TextEdit::new("");
                    s.settings_ui.memory_dialog_open = true;
                    s.settings_ui.memory_editor_generation += 1;
                })
                .build(k),
        );

    let mut section = Section::new()
        .title("Remembered facts")
        .description("Facts Cowork keeps in mind for this workspace or across every workspace.")
        .action(header_actions);

    if filtered.is_empty() {
        section = section.child(
            EmptyState::new(if query.is_empty() {
                "No remembered facts yet"
            } else {
                "No matching remembered facts"
            })
            .icon(&icons::BOT)
            .action(
                secondary_button("Add your first memory")
                    .icon(&icons::PLUS)
                    .on_press(|s: &mut AppState| {
                        s.settings_ui.memory_editing_key = None;
                        let default_scope = if s.settings_ui.memory_scope_filter == "user" {
                            "user"
                        } else {
                            "workspace"
                        };
                        s.settings_ui.memory_draft_scope = default_scope.to_string();
                        s.settings_ui.memory_editing_scope = default_scope.to_string();
                        s.settings_ui.memory_key_edit = TextEdit::new("");
                        s.settings_ui.memory_content_edit = TextEdit::new("");
                        s.settings_ui.memory_dialog_open = true;
                        s.settings_ui.memory_editor_generation += 1;
                    })
                    .build(k),
            )
            .build(k, t),
        );
    } else {
        for entry in filtered {
            let entry_scope = if entry.scope == "user" {
                "user"
            } else {
                "workspace"
            };
            let title = if entry.id == HOT_MEMORY_ID {
                "Always include"
            } else {
                entry.id.as_str()
            };
            let compound_key = format!("{entry_scope}:{}", entry.id);
            let expanded = s.settings_ui.expanded_memory_keys.contains(&compound_key);
            let key_toggle = compound_key;

            let updated_label = entry
                .updated_at_ms
                .map(|ts| format!("Updated {}", format_timestamp_friendly(ts)))
                .or_else(|| {
                    entry
                        .updated_at
                        .as_deref()
                        .filter(|u| !u.trim().is_empty())
                        .map(|u| format!("Updated {u}"))
                })
                .unwrap_or_default();

            let mut item = col().w_full().py(layout::SPACE_MD).gap(8.0).child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .child(
                        row()
                            .items_center()
                            .gap(8.0)
                            .child(
                                disclosure_button(title, expanded, true, k)
                                    .on_press(move |s: &mut AppState| {
                                        if s.settings_ui.expanded_memory_keys.contains(&key_toggle)
                                        {
                                            s.settings_ui.expanded_memory_keys.remove(&key_toggle);
                                        } else {
                                            s.settings_ui
                                                .expanded_memory_keys
                                                .insert(key_toggle.clone());
                                        }
                                    })
                                    .build(k),
                            )
                            .child(status_badge(
                                k,
                                t,
                                memory_scope_label(entry_scope),
                                Tone::Neutral,
                            )),
                    )
                    .child(text(updated_label).font(t.body).color(t.text_muted)),
            );

            if expanded {
                let ws_edit = ws_id.to_string();
                let id_edit = entry.id.clone();
                let scope_edit = entry_scope.to_string();
                let id_del = entry.id.clone();
                let scope_del = entry_scope.to_string();
                item = item.child(
                    col()
                        .key(format!("legacy-mem-body:{entry_scope}:{}", entry.id))
                        .w_full()
                        .gap(8.0)
                        .transition(s.motion_tokens().disclosure_body_transition())
                        .child(
                            col()
                                .w_full()
                                .px(12.0)
                                .py(12.0)
                                .radius(layout::RADIUS_MD)
                                .fill(t.fill_soft)
                                .child(
                                    text(entry.content.as_str())
                                        .font(t.body)
                                        .color(t.text_base)
                                        .wrap(),
                                ),
                        )
                        .child(
                            row()
                                .items_center()
                                .gap(8.0)
                                .child(
                                    secondary_button("Edit")
                                        .control_size(ControlSize::Small)
                                        .on_press(move |s: &mut AppState| {
                                            let content = scoped_memory_entries(s, &ws_edit)
                                                .into_iter()
                                                .find(|e| {
                                                    let sc = if e.scope == "user" {
                                                        "user"
                                                    } else {
                                                        "workspace"
                                                    };
                                                    e.id == id_edit && sc == scope_edit
                                                })
                                                .map(|e| e.content)
                                                .unwrap_or_default();
                                            s.settings_ui.memory_editing_key =
                                                Some(id_edit.clone());
                                            s.settings_ui.memory_editing_scope = scope_edit.clone();
                                            s.settings_ui.memory_draft_scope = scope_edit.clone();
                                            s.settings_ui.memory_key_edit =
                                                TextEdit::new(id_edit.as_str());
                                            s.settings_ui.memory_content_edit =
                                                TextEdit::new(content);
                                            s.settings_ui.memory_dialog_open = true;
                                            s.settings_ui.memory_editor_generation += 1;
                                        })
                                        .build(k),
                                )
                                .child(
                                    ghost_button("Delete")
                                        .control_size(ControlSize::Small)
                                        .icon(&icons::TRASH)
                                        .on_press(move |s: &mut AppState| {
                                            s.settings_ui.memory_delete_confirm =
                                                Some((scope_del.clone(), id_del.clone()));
                                        })
                                        .build(k),
                                ),
                        ),
                );
            }
            section = section.child(item);
        }
    }

    if s.settings_ui.memory_dialog_open {
        let editing = s.settings_ui.memory_editing_key.is_some();
        let active_scope = if editing {
            s.settings_ui.memory_editing_scope.clone()
        } else {
            s.settings_ui.memory_draft_scope.clone()
        };
        let can_save = !s.settings_ui.memory_content_edit.text.trim().is_empty();
        let ws_save = ws_id.to_string();

        let scope_options = ["Workspace", "Everywhere"];
        let scope_open = s.settings_ui.open_select_key.as_deref() == Some("legacy-memory-scope");
        let scope_select = filled_select(
            s,
            Select::new("legacy-memory-scope", &scope_options)
                .label("Memory scope")
                .width(180.0)
                .disabled(editing)
                .current(Some(memory_scope_label(&active_scope)))
                .open(scope_open)
                .on_toggle(|s: &mut AppState| {
                    let open =
                        s.settings_ui.open_select_key.as_deref() == Some("legacy-memory-scope");
                    s.settings_ui.open_select_key = if open {
                        None
                    } else {
                        Some("legacy-memory-scope".to_string())
                    };
                })
                .on_close(|s: &mut AppState| {
                    if s.settings_ui.open_select_key.as_deref() == Some("legacy-memory-scope") {
                        s.settings_ui.open_select_key = None;
                    }
                })
                .on_choose(|s: &mut AppState, chosen, _tx| {
                    s.settings_ui.open_select_key = None;
                    s.settings_ui.memory_draft_scope = if chosen == "Everywhere" {
                        "user".to_string()
                    } else {
                        "workspace".to_string()
                    };
                }),
            k,
            t,
            overlays,
        );

        let footer = row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .pt(8.0)
            .child(
                ghost_button("Cancel")
                    .on_press(|s: &mut AppState| {
                        s.settings_ui.memory_dialog_open = false;
                        s.settings_ui.memory_editing_key = None;
                    })
                    .build(k),
            )
            .child(
                primary_button(if editing {
                    "Save changes"
                } else {
                    "Add remembered fact"
                })
                .disabled(!can_save)
                .on_press(move |s: &mut AppState| {
                    let editing_id = s.settings_ui.memory_editing_key.clone();
                    let save_scope = if editing_id.is_some() {
                        s.settings_ui.memory_editing_scope.clone()
                    } else {
                        s.settings_ui.memory_draft_scope.clone()
                    };
                    let mode = resolve_scoped_memory_save_mode(editing_id.as_deref());
                    let key = editing_id.unwrap_or_else(|| {
                        resolve_draft_memory_id(&s.settings_ui.memory_key_edit.text)
                    });
                    let content = s.settings_ui.memory_content_edit.text.trim().to_string();
                    if content.is_empty() {
                        return;
                    }
                    s.dispatch(Action::Settings(SettingsAction::UpsertScopedMemory {
                        workspace_id: ws_save.clone(),
                        scope: save_scope,
                        id: Some(key),
                        content,
                        mode: Some(mode.to_string()),
                    }));
                })
                .build(k),
            );

        Dialog::new(
            "legacy-memory-dialog",
            if editing {
                "Edit remembered fact"
            } else {
                "Add remembered fact"
            },
        )
        .open(true)
        .width(500.0)
        .fit()
        .on_close(|s: &mut AppState| {
            s.settings_ui.memory_dialog_open = false;
            s.settings_ui.memory_editing_key = None;
        })
        .child(
            k.scroll_bar(
                col()
                    .w_full()
                    .min_w(0.0)
                    .max_h(440.0)
                    .px(16.0)
                    .pb(16.0)
                    .gap(12.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_edge_fade(12.0)
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .child(text("Scope").font(t.ui_small).color(t.text_muted))
                            .child(scope_select),
                    )
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .child(text("Title").font(t.ui_small).color(t.text_muted))
                            .child(
                                FilledField::new(&s.settings_ui.memory_key_edit)
                                    .label("Title")
                                    .placeholder("Optional. Leave blank to always include it.")
                                    .disabled(editing)
                                    .on_edit(|s: &mut AppState| &mut s.settings_ui.memory_key_edit)
                                    .build(k, t),
                            ),
                    )
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .child(text("Content").font(t.ui_small).color(t.text_muted))
                            .child(filled_text_area(
                                TextArea::new(&s.settings_ui.memory_content_edit)
                                    .label("Content")
                                    .placeholder("What should Cowork remember?")
                                    .rows(6)
                                    .on_edit(|s: &mut AppState| {
                                        &mut s.settings_ui.memory_content_edit
                                    }),
                                &s.settings_ui.memory_content_edit,
                                k,
                                t,
                            )),
                    )
                    .child(footer),
            ),
        )
        .build(k, overlays);
    }

    if let Some((del_scope, del_id)) = s.settings_ui.memory_delete_confirm.clone() {
        let ws_del = ws_id.to_string();
        confirm_dialog(
            ConfirmDialogSpec {
                key: "legacy-memory-delete-confirm",
                open: true,
                title: "Delete memory",
                description: format!(
                    "Delete \"{del_id}\" ({})? This memory will be permanently removed.",
                    memory_scope_label(&del_scope)
                ),
                confirm_label: "Delete",
                danger: true,
            },
            |s| s.settings_ui.memory_delete_confirm = None,
            move |s| {
                s.settings_ui.memory_delete_confirm = None;
                s.dispatch(Action::Settings(SettingsAction::DeleteScopedMemory {
                    workspace_id: ws_del.clone(),
                    scope: del_scope.clone(),
                    id: del_id.clone(),
                }));
            },
            k,
            overlays,
        );
    }

    section.build(k, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_choices_label_by_model_name_and_disambiguate_repeats() {
        let raw = |value: &str, provider: &str, name: &str, id: &str| {
            (
                value.to_string(),
                provider.to_string(),
                name.to_string(),
                id.to_string(),
            )
        };
        let choices = unique_model_choices(vec![
            raw("og:kimi", "OpenCode Go", "Kimi K2.5", "kimi"),
            raw("og:glm", "OpenCode Go", "GLM 5", "glm"),
            raw("or:glm", "OpenRouter", "GLM 5", "glm"),
            raw("or:glm-free", "OpenRouter", "GLM 5", "glm-free"),
        ]);
        let labels: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Kimi K2.5",
                "GLM 5 (OpenCode Go)",
                "GLM 5 (OpenRouter · glm)",
                "GLM 5 (OpenRouter · glm-free)",
            ]
        );

        let options = grouped_model_options("Default (economical)", &choices);
        assert_eq!(options[0], (DEFAULT_MODEL_GROUP, "Default (economical)"));
        assert_eq!(options[1], ("OpenCode Go", "Kimi K2.5"));
        assert_eq!(options[3], ("OpenRouter", "GLM 5 (OpenRouter · glm)"));
    }
}
