//! Subagents settings page & profile editor dialog (`SettingsPageId::Subagents`).
//!
//! Ported from `apps/desktop/src/ui/settings/pages/SubagentsPage.tsx`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use rune::{El, ScrollSpec, TextEdit, col, el, row, text};
use rune_kit::{Checkbox, ControlSize, Dialog, Kit, SegmentedControl, Select, TextArea};
use serde_json::{Value, json};

use crate::actions::{Action, SettingsAction};
use crate::state::{
    AgentProfileCatalogEntry, AgentProfileDefinitionWire, AgentProfileUpsertInputWire, AppState,
    ProviderStatusSummary, SubagentProfile, WorkspaceRecord,
};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    Banner, EmptyState, FilledField, SettingRow, Tone, filled_select, filled_text_area,
    ghost_button, primary_button, search_field, secondary_button, segmented_control,
    settings_switch, status_badge,
};
use crate::views::settings::icons;
use crate::views::settings::primitives::{
    ConfirmDialogSpec, EntityIconSize, ManagementTarget, Section, cmp_ascii_ci, confirm_dialog,
    contains_ascii_ci, disambiguate_target_labels, entity_icon, settings_page,
};
use crate::views::settings::providers::is_provider_connected;
use crate::views::settings::providers_utils::{model_display_name, sort_and_filter_provider_refs};
use crate::views::settings::shell::PageContent;

type ModelOptionList = Arc<Vec<(String, String)>>;
type ModelOptionsCacheEntry = (u64, ModelOptionList);

thread_local! {
    static SUBAGENT_MODEL_OPTIONS_CACHE: RefCell<Option<ModelOptionsCacheEntry>> =
        const { RefCell::new(None) };
}

/// Minimum, maximum, and default workflow concurrency fan-out.
pub const WORKFLOW_CONCURRENCY_MIN: u64 = 1;
pub const WORKFLOW_CONCURRENCY_MAX: u64 = 16;
pub const WORKFLOW_CONCURRENCY_DEFAULT: u64 = 12;

/// Built-in tools configurable for a subagent profile.
pub const BUILT_IN_TOOLS: &[&str] = &[
    "bash",
    "read",
    "write",
    "edit",
    "glob",
    "grep",
    "webSearch",
    "webFetch",
    "skill",
    "memory",
    "todoWrite",
];

/// Supported template base roles and display labels.
pub const ROLE_OPTIONS: &[(&str, &str)] = &[
    ("default", "Default"),
    ("explorer", "Explorer"),
    ("research", "Research"),
    ("worker", "Worker"),
    ("reviewer", "Reviewer"),
];

const REASONING_EFFORTS: &[&str] = &[
    "none", "minimal", "light", "low", "medium", "high", "xhigh", "max",
];

/// Returns default built-in tools for a base role template.
pub fn role_default_tools(role: &str) -> Vec<&'static str> {
    match role {
        "explorer" => vec!["bash", "read", "glob", "grep"],
        "research" => vec!["read", "webSearch", "webFetch"],
        "reviewer" => vec!["bash", "read", "glob", "grep"],
        _ => BUILT_IN_TOOLS.to_vec(),
    }
}

/// Converts a display name into a sanitized lowercase kebab-case profile id.
pub fn profile_id_from_name(value: &str) -> String {
    let mut out = String::with_capacity(value.len().min(80));
    let mut prev_dash = true;
    for ch in value.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 80 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

/// Clamps user concurrency text into `1..=16`, falling back to `fallback`.
pub fn clamp_workflow_concurrency(raw: &str, fallback: u64) -> u64 {
    raw.trim()
        .parse::<u64>()
        .ok()
        .map(|val| val.clamp(WORKFLOW_CONCURRENCY_MIN, WORKFLOW_CONCURRENCY_MAX))
        .unwrap_or_else(|| fallback.clamp(WORKFLOW_CONCURRENCY_MIN, WORKFLOW_CONCURRENCY_MAX))
}

/// Resolves the non-archived workspaces eligible for workspace-scoped subagents.
pub fn subagent_workspace_choices(s: &AppState) -> Vec<&WorkspaceRecord> {
    let projects: Vec<&WorkspaceRecord> = s
        .workspaces
        .iter()
        .filter(|w| !w.archived && !w.one_off_chat)
        .collect();
    if !projects.is_empty() {
        return projects;
    }
    // Collapse multiple non-archived `one_off_chat` workspaces into a single `"Chats"` target.
    s.workspaces
        .iter()
        .find(|w| !w.archived && w.one_off_chat)
        .into_iter()
        .collect()
}

/// Resolves the active workspace for subagent profile operations.
pub fn resolve_subagent_workspace(s: &AppState) -> Option<&WorkspaceRecord> {
    let choices = subagent_workspace_choices(s);
    if let Some(pref) = s.settings_ui.subagent_workspace_id.as_deref()
        && let Some(ws) = choices.iter().copied().find(|w| w.id == pref)
    {
        return Some(ws);
    }
    if let Some(selected) = s.active_workspace_id.as_deref()
        && let Some(ws) = choices.iter().copied().find(|w| w.id == selected)
    {
        return Some(ws);
    }
    choices.into_iter().next()
}

/// Resolves saved workflow fan-out concurrency for a workspace.
pub fn resolve_workflow_concurrency(ws: &WorkspaceRecord) -> u64 {
    ws.defaults
        .get("workflowMaxConcurrentAgents")
        .or_else(|| ws.defaults.get("defaultWorkflowMaxConcurrentAgents"))
        .and_then(Value::as_u64)
        .map(|val| val.clamp(WORKFLOW_CONCURRENCY_MIN, WORKFLOW_CONCURRENCY_MAX))
        .unwrap_or(WORKFLOW_CONCURRENCY_DEFAULT)
}

fn workflow_concurrency_for_apply(s: &AppState, ws_id: &str, fallback: u64) -> u64 {
    if s.settings_ui.workflow_concurrency_synced_ws.as_deref() == Some(ws_id) {
        clamp_workflow_concurrency(&s.settings_ui.workflow_concurrency_edit.text, fallback)
    } else {
        fallback
    }
}

/// Returns true when the selected `<provider>:<model>` target supports reasoning effort.
pub fn model_supports_reasoning(selection: &str) -> bool {
    let provider = selection.split(':').next().unwrap_or("");
    matches!(
        provider,
        "openai"
            | "codex-cli"
            | "anthropic"
            | "google"
            | "bedrock"
            | "lmstudio"
            | "together"
            | "fireworks"
            | "firepass"
            | "opencode-go"
            | "opencode-zen"
            | "claude-sdk"
            | "antigravity-acp"
    )
}

fn role_label(role: &str) -> &'static str {
    ROLE_OPTIONS
        .iter()
        .find(|(id, _)| *id == role)
        .map(|(_, label)| *label)
        .unwrap_or("Worker")
}

fn role_from_label(label: &str) -> &'static str {
    ROLE_OPTIONS
        .iter()
        .find(|(_, l)| *l == label)
        .map(|(id, _)| *id)
        .unwrap_or("worker")
}

fn workspace_display_name(ws: &WorkspaceRecord) -> String {
    if ws.one_off_chat {
        "Chats".to_string()
    } else if ws.name.trim().is_empty() {
        ws.path.clone()
    } else {
        ws.name.clone()
    }
}

fn model_options_fingerprint(s: &AppState, ws: Option<&WorkspaceRecord>) -> u64 {
    let mut h = DefaultHasher::new();
    ws.map(|w| {
        (
            w.id.as_str(),
            w.defaults.get("lmStudioEnabled").and_then(Value::as_bool),
        )
    })
    .hash(&mut h);
    (s.provider_catalog_rev, s.provider_catalog.len()).hash(&mut h);
    if s.provider_catalog_rev == 0 {
        for p in &s.provider_catalog {
            (p.id.as_str(), p.name.as_str(), p.configured, p.models.len()).hash(&mut h);
            for m in &p.models {
                (m.id.as_str(), m.name.as_str(), m.enabled).hash(&mut h);
            }
        }
    }
    if let Some(statuses) = ws
        .and_then(|w| s.workspace_runtime_by_id.get(&w.id))
        .map(|rt| rt.provider_statuses.as_slice())
    {
        statuses.len().hash(&mut h);
        for st in statuses {
            (st.provider.as_str(), st.healthy, st.connected).hash(&mut h);
        }
    }
    h.finish()
}

fn collect_model_options(s: &AppState, ws: Option<&WorkspaceRecord>) -> Arc<Vec<(String, String)>> {
    let fp = model_options_fingerprint(s, ws);
    SUBAGENT_MODEL_OPTIONS_CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        if let Some((cached_fp, opts)) = cache.as_ref()
            && *cached_fp == fp
        {
            return Arc::clone(opts);
        }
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
                let value = format!("{}:{}", p.id, m.id);
                let label = format!("{} · {}", p.name, model_display_name(m));
                out.push((value, label));
            }
        }
        let arc = Arc::new(out);
        *cache = Some((fp, Arc::clone(&arc)));
        arc
    })
}

fn catalog_entries<'a>(s: &'a AppState, workspace_id: &str) -> Cow<'a, [AgentProfileCatalogEntry]> {
    let catalog = s.agent_profiles_catalog_for_workspace(workspace_id);
    if !catalog.profiles.is_empty() {
        return Cow::Borrowed(catalog.profiles.as_slice());
    }
    Cow::Owned(
        s.subagents_for_workspace(workspace_id)
            .iter()
            .map(legacy_subagent_to_catalog_entry)
            .collect(),
    )
}

fn legacy_subagent_to_catalog_entry(profile: &SubagentProfile) -> AgentProfileCatalogEntry {
    let model = profile
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(|m| {
            if let Some(p) = profile
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                && !m.contains(':')
            {
                format!("{p}:{m}")
            } else {
                m.to_string()
            }
        });
    AgentProfileCatalogEntry {
        scope: profile
            .scope
            .clone()
            .unwrap_or_else(|| "global".to_string()),
        path: None,
        built_in: Some(profile.builtin),
        locked: Some(profile.id == "default"),
        effective: true,
        shadowed: false,
        workspace_disabled: Some(false),
        profile: AgentProfileDefinitionWire {
            version: 1,
            id: profile.id.clone(),
            display_name: profile.name.clone(),
            description: profile.description.clone(),
            enabled: true,
            base_role: profile
                .tool_preset
                .clone()
                .unwrap_or_else(|| "worker".to_string()),
            prompt: profile.system_prompt.clone(),
            allowed_built_in_tools: profile.allowed_tools.clone(),
            allowed_mcp_servers: Vec::new(),
            skill_names: Vec::new(),
            model,
            reasoning_effort: profile.reasoning_effort.clone(),
            default_task_type: None,
            default_context_mode: None,
        },
    }
}

fn split_model_ref(model_ref: Option<&str>) -> (String, String) {
    let Some(raw) = model_ref.map(str::trim).filter(|m| !m.is_empty()) else {
        return (String::new(), String::new());
    };
    if let Some((prov, model)) = raw.split_once(':') {
        (prov.trim().to_string(), model.trim().to_string())
    } else if let Some((prov, model)) = raw.split_once('/') {
        (prov.trim().to_string(), model.trim().to_string())
    } else {
        (String::new(), raw.to_string())
    }
}

fn open_create_dialog(s: &mut AppState) {
    let scope = if s.settings_ui.subagent_scope == "workspace" {
        "workspace"
    } else {
        "global"
    };
    s.settings_ui.subagent_editing_id = None;
    s.settings_ui.subagent_editing_scope = scope.to_string();
    s.settings_ui.subagent_scope = scope.to_string();
    s.settings_ui.subagent_base_role = "worker".to_string();
    s.settings_ui.subagent_enabled = true;
    s.settings_ui.subagent_name_edit = TextEdit::new("");
    s.settings_ui.subagent_desc_edit = TextEdit::new("");
    s.settings_ui.subagent_prompt_edit = TextEdit::new("");
    s.settings_ui.subagent_draft_provider.clear();
    s.settings_ui.subagent_draft_model.clear();
    s.settings_ui.subagent_reasoning_effort = None;
    s.settings_ui.subagent_draft_allowed_tools = role_default_tools("worker")
        .into_iter()
        .map(str::to_string)
        .collect();
    s.settings_ui.subagent_draft_mcp_servers = HashSet::new();
    s.settings_ui.subagent_draft_skill_names = HashSet::new();
    s.settings_ui.subagent_saving = false;
    s.settings_ui.subagent_save_error = None;
    s.settings_ui.subagent_dialog_open = true;
}

fn open_edit_dialog(s: &mut AppState, entry: &AgentProfileCatalogEntry) {
    let profile = &entry.profile;
    if entry.locked == Some(true) || profile.id == "default" {
        return;
    }
    let scope = if entry.scope == "workspace" {
        "workspace".to_string()
    } else {
        "global".to_string()
    };
    s.settings_ui.subagent_editing_id = Some(profile.id.clone());
    s.settings_ui.subagent_editing_scope = scope.clone();
    s.settings_ui.subagent_scope = scope;
    let base_role = if ROLE_OPTIONS.iter().any(|(id, _)| *id == profile.base_role) {
        profile.base_role.clone()
    } else {
        "worker".to_string()
    };
    s.settings_ui.subagent_base_role = base_role;
    s.settings_ui.subagent_enabled = profile.enabled;
    s.settings_ui.subagent_name_edit = TextEdit::new(profile.display_name.as_str());
    s.settings_ui.subagent_desc_edit = TextEdit::new(profile.description.as_str());
    s.settings_ui.subagent_prompt_edit = TextEdit::new(profile.prompt.as_str());
    let (provider, model) = split_model_ref(profile.model.as_deref());
    s.settings_ui.subagent_draft_provider = provider;
    s.settings_ui.subagent_draft_model = model;
    s.settings_ui.subagent_reasoning_effort = profile.reasoning_effort.clone();
    s.settings_ui.subagent_draft_allowed_tools =
        profile.allowed_built_in_tools.iter().cloned().collect();
    s.settings_ui.subagent_draft_mcp_servers =
        profile.allowed_mcp_servers.iter().cloned().collect();
    s.settings_ui.subagent_draft_skill_names = profile.skill_names.iter().cloned().collect();
    s.settings_ui.subagent_saving = false;
    s.settings_ui.subagent_save_error = None;
    s.settings_ui.subagent_dialog_open = true;
}

/// Builds the Subagents (`SettingsPageId::Subagents`) settings view.
pub fn view(s: &AppState, k: &Kit, t: &ThemeTokens) -> PageContent {
    let Some(ws) = resolve_subagent_workspace(s) else {
        return PageContent::simple(settings_page(vec![
            Section::new()
                .child(
                    EmptyState::new("No workspace selected")
                        .icon(&icons::USERS_ROUND)
                        .subtitle("Select or add a workspace to manage subagent profiles.")
                        .build(k, t),
                )
                .build(k, t),
        ]));
    };

    let ws_id = ws.id.clone();
    let ws_name = workspace_display_name(ws);
    let mut overlays: Vec<El> = Vec::new();
    let mut sections: Vec<El> = Vec::new();

    // 1. Multi-agent workflow limits
    let effective_concurrency = resolve_workflow_concurrency(ws);
    let eff_str = effective_concurrency.to_string();
    let synced_match =
        s.settings_ui.workflow_concurrency_synced_ws.as_deref() == Some(ws_id.as_str());
    let fallback_concurrency_edit = if !synced_match {
        Some(TextEdit::new(eff_str.as_str()))
    } else {
        None
    };
    let display_concurrency_edit = fallback_concurrency_edit
        .as_ref()
        .unwrap_or(&s.settings_ui.workflow_concurrency_edit);

    let ws_dec = ws_id.clone();
    let ws_inc = ws_id.clone();
    let ws_apply = ws_id.clone();
    let ws_sync_on_edit = ws_id.clone();
    let eff_for_edit = eff_str.clone();
    let eff_for_apply = effective_concurrency;

    let concurrency_controls = row()
        .items_center()
        .gap(6.0)
        .child(
            secondary_button("-")
                .control_size(ControlSize::Small)
                .disabled(effective_concurrency <= WORKFLOW_CONCURRENCY_MIN)
                .on_press(move |s: &mut AppState| {
                    let next = effective_concurrency
                        .saturating_sub(1)
                        .clamp(WORKFLOW_CONCURRENCY_MIN, WORKFLOW_CONCURRENCY_MAX);
                    s.settings_ui.workflow_concurrency_edit = TextEdit::new(next.to_string());
                    s.settings_ui.workflow_concurrency_synced_ws = Some(ws_dec.clone());
                    s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                        workspace_id: ws_dec.clone(),
                        defaults: json!({ "workflowMaxConcurrentAgents": next }),
                    }));
                })
                .build(k),
        )
        .child(
            FilledField::new(display_concurrency_edit)
                .label("Concurrent workflow agents")
                .width(68.0)
                .on_edit(move |s: &mut AppState| {
                    if s.settings_ui.workflow_concurrency_synced_ws.as_deref()
                        != Some(ws_sync_on_edit.as_str())
                    {
                        s.settings_ui.workflow_concurrency_edit =
                            TextEdit::new(eff_for_edit.as_str());
                        s.settings_ui.workflow_concurrency_synced_ws =
                            Some(ws_sync_on_edit.clone());
                    }
                    &mut s.settings_ui.workflow_concurrency_edit
                })
                .build(k, t),
        )
        .child(
            secondary_button("+")
                .control_size(ControlSize::Small)
                .disabled(effective_concurrency >= WORKFLOW_CONCURRENCY_MAX)
                .on_press(move |s: &mut AppState| {
                    let next = (effective_concurrency + 1)
                        .clamp(WORKFLOW_CONCURRENCY_MIN, WORKFLOW_CONCURRENCY_MAX);
                    s.settings_ui.workflow_concurrency_edit = TextEdit::new(next.to_string());
                    s.settings_ui.workflow_concurrency_synced_ws = Some(ws_inc.clone());
                    s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                        workspace_id: ws_inc.clone(),
                        defaults: json!({ "workflowMaxConcurrentAgents": next }),
                    }));
                })
                .build(k),
        )
        .child(
            secondary_button("Apply")
                .control_size(ControlSize::Small)
                .disabled(!synced_match)
                .on_press(move |s: &mut AppState| {
                    let clamped = workflow_concurrency_for_apply(s, &ws_apply, eff_for_apply);
                    s.settings_ui.workflow_concurrency_edit = TextEdit::new(clamped.to_string());
                    s.settings_ui.workflow_concurrency_synced_ws = Some(ws_apply.clone());
                    s.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                        workspace_id: ws_apply.clone(),
                        defaults: json!({ "workflowMaxConcurrentAgents": clamped }),
                    }));
                })
                .build(k),
        );

    sections.push(
        Section::new()
            .title("Multi-agent limits")
            .description("Applies to every workflow run in this workspace.")
            .child(
                SettingRow::new("Concurrent workflow agents")
                    .description(
                        "How many child agents one workflow run may have in flight (1–16). Lower this for local models to avoid exhausting request pools.",
                    )
                    .control(concurrency_controls)
                    .build(k, t),
            )
            .build(k, t),
    );

    // 2. Scope switch + target workspace picker + search
    let current_scope = if s.settings_ui.subagent_scope == "workspace" {
        "workspace"
    } else {
        "global"
    };
    let scope_bar = row()
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(12.0)
        .child(segmented_control(
            SegmentedControl::new(
                &["Global", "Workspace"],
                Some(usize::from(current_scope != "global")),
            )
            .label("Subagent scope")
            .fit()
            .on_pick(|s: &mut AppState, idx, _tx| {
                s.settings_ui.subagent_scope = if idx == 0 {
                    "global".to_string()
                } else {
                    "workspace".to_string()
                };
            }),
            k,
        ))
        .child(
            el().grow(1.0).min_w(160.0).max_w(240.0).child(
                search_field(&s.settings_ui.subagent_search_edit, "Search subagents…")
                    .label("Search subagents")
                    .on_edit(|s: &mut AppState| &mut s.settings_ui.subagent_search_edit)
                    .on_clear(|s: &mut AppState, _tx| {
                        s.settings_ui.subagent_search_edit = TextEdit::new("");
                    })
                    .build(k, t),
            ),
        );

    let scope_note = if current_scope == "global" {
        "Global subagents are available in every workspace and chat."
    } else {
        "Workspace subagents only apply to the selected workspace. One-off chats always use global subagents."
    };

    let mut controls_col = col()
        .w_full()
        .gap(8.0)
        .child(scope_bar)
        .child(text(scope_note).font(t.body).color(t.text_muted).wrap());

    let choices = subagent_workspace_choices(s);
    if current_scope == "workspace" {
        let picker_control = if choices.len() > 1 {
            let mut choice_targets: Vec<ManagementTarget> = choices
                .iter()
                .map(|w| ManagementTarget {
                    id: w.id.clone(),
                    label: workspace_display_name(w),
                    path: w.path.clone(),
                    is_chats: w.one_off_chat,
                })
                .collect();
            disambiguate_target_labels(&mut choice_targets);
            let labels: Vec<String> = choice_targets.iter().map(|t| t.label.clone()).collect();
            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            let pairs: Vec<(String, String)> = choice_targets
                .iter()
                .map(|t| (t.label.clone(), t.id.clone()))
                .collect();
            let current_choice_label = pairs
                .iter()
                .find(|(_, id)| id == &ws_id)
                .map(|(lbl, _)| lbl.as_str())
                .unwrap_or(ws_name.as_str());
            let open =
                s.settings_ui.open_select_key.as_deref() == Some("subagent-workspace-select");
            Some(filled_select(
                s,
                Select::new("subagent-workspace-select", &label_refs)
                    .label("Profile workspace")
                    .width(220.0)
                    .current(Some(current_choice_label))
                    .open(open)
                    .on_toggle(|s: &mut AppState| {
                        let open = s.settings_ui.open_select_key.as_deref()
                            == Some("subagent-workspace-select");
                        s.settings_ui.open_select_key = if open {
                            None
                        } else {
                            Some("subagent-workspace-select".to_string())
                        };
                    })
                    .on_close(|s: &mut AppState| {
                        if s.settings_ui.open_select_key.as_deref()
                            == Some("subagent-workspace-select")
                        {
                            s.settings_ui.open_select_key = None;
                        }
                    })
                    .on_choose(move |s: &mut AppState, chosen, _tx| {
                        s.settings_ui.open_select_key = None;
                        if let Some((_, id)) = pairs.iter().find(|(lbl, _)| lbl == chosen) {
                            let changed = resolve_subagent_workspace(s).map(|w| w.id.as_str())
                                != Some(id.as_str());
                            s.settings_ui.subagent_workspace_id = Some(id.clone());
                            if changed {
                                s.settings_ui.subagent_delete_confirm = None;
                                s.settings_ui.subagent_dialog_open = false;
                                s.settings_ui.subagent_editing_id = None;
                                s.settings_ui.subagent_saving = false;
                                s.settings_ui.subagent_save_error = None;
                                s.pending_agent_profile_upsert_rpc = None;
                            }
                            s.sync_active_workspace_agent_profiles();
                            s.dispatch(Action::Settings(
                                SettingsAction::ReadAgentProfilesCatalog {
                                    workspace_id: id.clone(),
                                },
                            ));
                        }
                    }),
                k,
                t,
                &mut overlays,
            ))
        } else {
            None
        };

        let mut ws_row =
            SettingRow::new(format!("Profile workspace: {ws_name}")).description(ws.path.clone());
        if let Some(ctrl) = picker_control {
            ws_row = ws_row.control(ctrl);
        }
        controls_col = controls_col.child(Section::new().child(ws_row.build(k, t)).build(k, t));
    }

    sections.push(controls_col);

    // 3. Diagnostics & Profiles list
    let workspace_catalog = s.agent_profiles_catalog_for_workspace(&ws.id);
    if !workspace_catalog.diagnostics.is_empty() {
        let diag_lines: Vec<String> = workspace_catalog
            .diagnostics
            .iter()
            .take(5)
            .map(|d| format!("[{}] {}: {}", d.scope, d.path, d.message))
            .collect();
        sections.push(
            Banner::new(
                Tone::Warning,
                format!("Agent profile warnings:\n{}", diag_lines.join("\n")),
            )
            .build(k, t),
        );
    }

    let query = s
        .settings_ui
        .subagent_search_edit
        .text
        .trim()
        .to_ascii_lowercase();
    let entries = catalog_entries(s, &ws.id);
    let mut filtered: Vec<&AgentProfileCatalogEntry> = entries
        .iter()
        .filter(|entry| {
            let entry_scope = if entry.scope == "workspace" {
                "workspace"
            } else {
                "global"
            };
            entry_scope == current_scope
        })
        .filter(|entry| {
            let p = &entry.profile;
            query.is_empty()
                || contains_ascii_ci(&p.display_name, &query)
                || contains_ascii_ci(&p.id, &query)
                || contains_ascii_ci(&p.description, &query)
        })
        .collect();
    filtered.sort_by(|a, b| {
        (a.profile.id != "default")
            .cmp(&(b.profile.id != "default"))
            .then_with(|| cmp_ascii_ci(&a.profile.display_name, &b.profile.display_name))
    });

    if filtered.is_empty() {
        let empty_title = if !query.is_empty() {
            "No matching subagents".to_string()
        } else if current_scope == "workspace" {
            format!("No subagents in {ws_name}")
        } else {
            "No global subagents".to_string()
        };
        let empty_desc = if !query.is_empty() {
            "Clear the search filter or create a new subagent profile."
        } else {
            "Create a subagent to delegate focused work to it from any chat."
        };
        sections.push(
            Section::new()
                .child(
                    EmptyState::new(empty_title)
                        .icon(&icons::USERS_ROUND)
                        .subtitle(empty_desc)
                        .action(
                            secondary_button("Create")
                                .icon(&icons::PLUS)
                                .on_press(open_create_dialog)
                                .build(k),
                        )
                        .build(k, t),
                )
                .build(k, t),
        );
    } else {
        let mut list_section = Section::new();
        for entry in filtered {
            let profile = &entry.profile;
            let is_locked_default = entry.locked == Some(true) || profile.id == "default";
            let is_builtin = entry.built_in == Some(true);
            let ws_disabled = entry.workspace_disabled == Some(true);
            let p_scope = if entry.scope == "workspace" {
                "workspace"
            } else {
                "global"
            };
            let p_id_avail = profile.id.clone();
            let p_id_del = profile.id.clone();
            let p_scope_del = p_scope.to_string();
            let copy_target_scope = if p_scope == "workspace" {
                "global"
            } else {
                "workspace"
            };
            let ws_avail = ws_id.clone();
            let ws_copy = ws_id.clone();
            let copy_ref = format!("{p_scope}:{}", profile.id);

            let mut badge_pills: Vec<El> = Vec::new();
            if is_builtin {
                badge_pills.push(status_badge(k, t, "Built-in", Tone::Neutral));
            }
            if is_locked_default {
                badge_pills.push(status_badge(k, t, "Locked", Tone::Neutral));
            }
            if !profile.enabled {
                badge_pills.push(status_badge(k, t, "Off", Tone::Neutral));
            }
            if ws_disabled {
                badge_pills.push(status_badge(k, t, "Disabled in workspace", Tone::Warning));
            }
            if entry.shadowed {
                badge_pills.push(status_badge(k, t, "Shadowed", Tone::Neutral));
            }
            badge_pills.push(status_badge(
                k,
                t,
                role_label(&profile.base_role),
                Tone::Neutral,
            ));
            if let Some(model) = profile.model.as_deref()
                && !model.trim().is_empty()
            {
                badge_pills.push(status_badge(k, t, model, Tone::Success));
            }

            let title_row = row()
                .items_center()
                .flex_wrap()
                .gap(8.0)
                .child(
                    text(profile.display_name.clone())
                        .font(t.body)
                        .color(t.text_base),
                )
                .children(badge_pills);

            let desc = if profile.description.trim().is_empty() {
                format!(
                    "{} template · {} tools allowed",
                    role_label(&profile.base_role),
                    profile.allowed_built_in_tools.len()
                )
            } else {
                profile.description.clone()
            };

            let mut actions = row().items_center().gap(6.0);
            if p_scope == "global" && !is_locked_default {
                actions = actions.child(
                    settings_switch(
                        !ws_disabled,
                        format!("Enable {} in workspace", profile.display_name),
                    )
                    .on_toggle(move |s: &mut AppState| {
                        s.dispatch(Action::Settings(
                            SettingsAction::SetAgentProfileWorkspaceAvailability {
                                workspace_id: ws_avail.clone(),
                                id: p_id_avail.clone(),
                                disabled: !ws_disabled,
                            },
                        ));
                    })
                    .build(k),
                );
            }
            if !is_locked_default {
                let ws_edit = ws_id.clone();
                let id_edit = profile.id.clone();
                let scope_edit = p_scope.to_string();
                actions = actions.child(
                    secondary_button("Edit")
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            let found = catalog_entries(s, &ws_edit)
                                .iter()
                                .find(|e| {
                                    let sc = if e.scope == "workspace" {
                                        "workspace"
                                    } else {
                                        "global"
                                    };
                                    e.profile.id == id_edit && sc == scope_edit
                                })
                                .cloned();
                            if let Some(entry) = found {
                                open_edit_dialog(s, &entry);
                            }
                        })
                        .build(k),
                );
            }
            actions = actions
                .child(
                    ghost_button(if copy_target_scope == "global" {
                        "Copy global"
                    } else {
                        "Copy local"
                    })
                    .control_size(ControlSize::Small)
                    .icon(&icons::COPY)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Settings(SettingsAction::CopyAgentProfileNamed {
                            workspace_id: ws_copy.clone(),
                            source_ref: copy_ref.clone(),
                            target_scope: copy_target_scope.to_string(),
                            target_id: None,
                            target_display_name: None,
                        }));
                        s.settings_ui.subagent_scope = copy_target_scope.to_string();
                    })
                    .build(k),
                )
                .child(
                    ghost_button("Delete")
                        .control_size(ControlSize::Small)
                        .icon(&icons::TRASH)
                        .disabled(is_locked_default || is_builtin)
                        .on_press(move |s: &mut AppState| {
                            s.settings_ui.subagent_delete_confirm =
                                Some((p_scope_del.clone(), p_id_del.clone()));
                        })
                        .build(k),
                );

            let row_card = row()
                .w_full()
                .py(14.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .items_center()
                        .gap(12.0)
                        .child(entity_icon(
                            s,
                            None,
                            &profile.display_name,
                            EntityIconSize::Sm,
                            k,
                            t,
                        ))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(4.0)
                                .child(title_row)
                                .child(text(desc).font(t.body).color(t.text_muted).wrap()),
                        ),
                )
                .child(el().shrink().child(actions));

            list_section = list_section.child(row_card);
        }
        sections.push(list_section.build(k, t));
    }

    // 4. Create / Edit Dialog
    if s.settings_ui.subagent_dialog_open {
        let editing_existing = s.settings_ui.subagent_editing_id.is_some();
        let dialog_title = if editing_existing {
            "Edit subagent"
        } else {
            "New subagent"
        };
        let draft_name = s.settings_ui.subagent_name_edit.text.trim();
        let draft_id = s
            .settings_ui
            .subagent_editing_id
            .clone()
            .unwrap_or_else(|| profile_id_from_name(draft_name));
        let can_save = !draft_name.is_empty() && !draft_id.is_empty() && draft_id != "default";

        let scope_label = if s.settings_ui.subagent_scope == "workspace" {
            "Workspace"
        } else {
            "Global"
        };
        let scope_options = ["Global", "Workspace"];
        let scope_open = s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-scope");
        let scope_select = filled_select(
            s,
            Select::new("subagent-dialog-scope", &scope_options)
                .label("Subagent profile scope")
                .width(150.0)
                .disabled(editing_existing)
                .current(Some(scope_label))
                .open(scope_open)
                .on_toggle(|s: &mut AppState| {
                    let open =
                        s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-scope");
                    s.settings_ui.open_select_key = if open {
                        None
                    } else {
                        Some("subagent-dialog-scope".to_string())
                    };
                })
                .on_close(|s: &mut AppState| {
                    if s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-scope") {
                        s.settings_ui.open_select_key = None;
                    }
                })
                .on_choose(|s: &mut AppState, chosen, _tx| {
                    s.settings_ui.open_select_key = None;
                    s.settings_ui.subagent_scope = if chosen == "Workspace" {
                        "workspace".to_string()
                    } else {
                        "global".to_string()
                    };
                }),
            k,
            t,
            &mut overlays,
        );

        let role_labels: Vec<&str> = ROLE_OPTIONS.iter().map(|(_, l)| *l).collect();
        let role_open = s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-role");
        let current_role_label = role_label(&s.settings_ui.subagent_base_role);
        let role_select = filled_select(
            s,
            Select::new("subagent-dialog-role", &role_labels)
                .label("Subagent base role")
                .width(160.0)
                .current(Some(current_role_label))
                .open(role_open)
                .on_toggle(|s: &mut AppState| {
                    let open =
                        s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-role");
                    s.settings_ui.open_select_key = if open {
                        None
                    } else {
                        Some("subagent-dialog-role".to_string())
                    };
                })
                .on_close(|s: &mut AppState| {
                    if s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-role") {
                        s.settings_ui.open_select_key = None;
                    }
                })
                .on_choose(|s: &mut AppState, chosen, _tx| {
                    s.settings_ui.open_select_key = None;
                    let role = role_from_label(chosen);
                    s.settings_ui.subagent_base_role = role.to_string();
                    s.settings_ui.subagent_draft_allowed_tools = role_default_tools(role)
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                }),
            k,
            t,
            &mut overlays,
        );

        let model_options = collect_model_options(s, Some(ws));
        let mut model_label_refs: Vec<&str> = Vec::with_capacity(model_options.len() + 1);
        model_label_refs.push("Inherit parent model");
        for (_, label) in model_options.iter() {
            model_label_refs.push(label.as_str());
        }
        let selected_model_value = if s.settings_ui.subagent_draft_model.is_empty() {
            String::new()
        } else if s.settings_ui.subagent_draft_provider.is_empty() {
            s.settings_ui.subagent_draft_model.clone()
        } else {
            format!(
                "{}:{}",
                s.settings_ui.subagent_draft_provider, s.settings_ui.subagent_draft_model
            )
        };
        let current_model_label = model_options
            .iter()
            .find(|(v, _)| *v == selected_model_value)
            .map(|(_, l)| l.as_str())
            .unwrap_or("Inherit parent model");
        let model_open = s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-model");
        let model_pairs = Arc::clone(&model_options);
        let model_select = filled_select(
            s,
            Select::new("subagent-dialog-model", &model_label_refs)
                .label("Subagent model")
                .width(260.0)
                .current(Some(current_model_label))
                .open(model_open)
                .on_toggle(|s: &mut AppState| {
                    let open =
                        s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-model");
                    s.settings_ui.open_select_key = if open {
                        None
                    } else {
                        Some("subagent-dialog-model".to_string())
                    };
                })
                .on_close(|s: &mut AppState| {
                    if s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-model") {
                        s.settings_ui.open_select_key = None;
                    }
                })
                .on_choose(move |s: &mut AppState, chosen, _tx| {
                    s.settings_ui.open_select_key = None;
                    if let Some((val, _)) = model_pairs.iter().find(|(_, l)| l == chosen) {
                        if let Some((prov, model)) = val.split_once(':') {
                            s.settings_ui.subagent_draft_provider = prov.to_string();
                            s.settings_ui.subagent_draft_model = model.to_string();
                        } else {
                            s.settings_ui.subagent_draft_provider.clear();
                            s.settings_ui.subagent_draft_model = val.clone();
                        }
                        if !model_supports_reasoning(val) {
                            s.settings_ui.subagent_reasoning_effort = None;
                        }
                    } else {
                        s.settings_ui.subagent_draft_provider.clear();
                        s.settings_ui.subagent_draft_model.clear();
                        s.settings_ui.subagent_reasoning_effort = None;
                    }
                }),
            k,
            t,
            &mut overlays,
        );

        let top_controls = row()
            .w_full()
            .flex_wrap()
            .items_end()
            .gap(12.0)
            .child(
                col()
                    .gap(4.0)
                    .child(text("Scope").font(t.ui_small).color(t.text_muted))
                    .child(scope_select),
            )
            .child(
                col()
                    .gap(4.0)
                    .child(text("Template").font(t.ui_small).color(t.text_muted))
                    .child(role_select),
            )
            .child(
                row()
                    .items_center()
                    .gap(8.0)
                    .pb(4.0)
                    .child(text("Enabled").font(t.ui_small).color(t.text_muted))
                    .child(
                        settings_switch(s.settings_ui.subagent_enabled, "Enabled")
                            .on_toggle(|s: &mut AppState| {
                                s.settings_ui.subagent_enabled = !s.settings_ui.subagent_enabled;
                            })
                            .build(k),
                    ),
            );

        let id_preview = if draft_id.is_empty() {
            "generated from name".to_string()
        } else {
            format!("{}:{draft_id}", s.settings_ui.subagent_scope)
        };

        let name_row = row()
            .w_full()
            .items_end()
            .gap(12.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(text("Name").font(t.ui_small).color(t.text_muted))
                    .child(
                        FilledField::new(&s.settings_ui.subagent_name_edit)
                            .label("Name")
                            .placeholder("Code Reviewer")
                            .on_edit(|s: &mut AppState| &mut s.settings_ui.subagent_name_edit)
                            .build(k, t),
                    ),
            )
            .child(
                col()
                    .w(210.0)
                    .gap(4.0)
                    .child(text("Subagent id").font(t.ui_small).color(t.text_muted))
                    .child(
                        row()
                            .h(32.0)
                            .px(10.0)
                            .radius(layout::RADIUS_MD)
                            .fill(t.fill_soft)
                            .items_center()
                            .child(text(id_preview).font(t.body).color(t.text_muted)),
                    ),
            );

        let mut model_row = row().w_full().flex_wrap().items_end().gap(12.0).child(
            col()
                .gap(4.0)
                .child(text("Model target").font(t.ui_small).color(t.text_muted))
                .child(model_select),
        );

        if model_supports_reasoning(&selected_model_value) {
            let eff_options = [
                "Inherit", "none", "minimal", "light", "low", "medium", "high", "xhigh", "max",
            ];
            let eff_cur = s
                .settings_ui
                .subagent_reasoning_effort
                .as_deref()
                .filter(|v| REASONING_EFFORTS.contains(v))
                .unwrap_or("Inherit");
            let eff_open =
                s.settings_ui.open_select_key.as_deref() == Some("subagent-dialog-reasoning");
            let eff_select = filled_select(
                s,
                Select::new("subagent-dialog-reasoning", &eff_options)
                    .label("Subagent reasoning effort")
                    .width(150.0)
                    .current(Some(eff_cur))
                    .open(eff_open)
                    .on_toggle(|s: &mut AppState| {
                        let open = s.settings_ui.open_select_key.as_deref()
                            == Some("subagent-dialog-reasoning");
                        s.settings_ui.open_select_key = if open {
                            None
                        } else {
                            Some("subagent-dialog-reasoning".to_string())
                        };
                    })
                    .on_close(|s: &mut AppState| {
                        if s.settings_ui.open_select_key.as_deref()
                            == Some("subagent-dialog-reasoning")
                        {
                            s.settings_ui.open_select_key = None;
                        }
                    })
                    .on_choose(|s: &mut AppState, chosen, _tx| {
                        s.settings_ui.open_select_key = None;
                        s.settings_ui.subagent_reasoning_effort = if chosen == "Inherit" {
                            None
                        } else {
                            Some(chosen.to_string())
                        };
                    }),
                k,
                t,
                &mut overlays,
            );
            model_row = model_row.child(
                col()
                    .gap(4.0)
                    .child(text("Reasoning").font(t.ui_small).color(t.text_muted))
                    .child(eff_select),
            );
        }

        // Built-in tools checklist
        let tool_checks: Vec<El> = BUILT_IN_TOOLS
            .iter()
            .map(|tool| {
                let checked = s.settings_ui.subagent_draft_allowed_tools.contains(*tool);
                let tool_owned = (*tool).to_string();
                Checkbox::new(checked)
                    .label(*tool)
                    .on_toggle(move |s: &mut AppState| {
                        if s.settings_ui
                            .subagent_draft_allowed_tools
                            .contains(&tool_owned)
                        {
                            s.settings_ui
                                .subagent_draft_allowed_tools
                                .remove(&tool_owned);
                        } else {
                            s.settings_ui
                                .subagent_draft_allowed_tools
                                .insert(tool_owned.clone());
                        }
                    })
                    .build(k)
            })
            .collect();

        let tools_box = col()
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .items_center()
                    .gap(8.0)
                    .child(text("Built-in tools").font(t.ui_small).color(t.text_muted))
                    .child(status_badge(
                        k,
                        t,
                        s.settings_ui.subagent_draft_allowed_tools.len().to_string(),
                        Tone::Neutral,
                    )),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(10.0)
                    .px(10.0)
                    .py(10.0)
                    .radius(layout::RADIUS_MD)
                    .fill(t.fill_soft)
                    .children(tool_checks),
            );

        // MCP servers checklist
        let mcp_checks: Vec<El> = s
            .mcp_servers_for_workspace(&ws.id)
            .iter()
            .map(|srv| {
                let checked = s.settings_ui.subagent_draft_mcp_servers.contains(&srv.name);
                let name = srv.name.clone();
                Checkbox::new(checked)
                    .label(srv.name.clone())
                    .on_toggle(move |s: &mut AppState| {
                        if s.settings_ui.subagent_draft_mcp_servers.contains(&name) {
                            s.settings_ui.subagent_draft_mcp_servers.remove(&name);
                        } else {
                            s.settings_ui
                                .subagent_draft_mcp_servers
                                .insert(name.clone());
                        }
                    })
                    .build(k)
            })
            .collect();

        // Skills checklist
        let skill_checks: Vec<El> = s
            .skills
            .iter()
            .filter(|sk| sk.enabled)
            .map(|sk| {
                let checked = s.settings_ui.subagent_draft_skill_names.contains(&sk.name);
                let name = sk.name.clone();
                Checkbox::new(checked)
                    .label(sk.name.clone())
                    .on_toggle(move |s: &mut AppState| {
                        if s.settings_ui.subagent_draft_skill_names.contains(&name) {
                            s.settings_ui.subagent_draft_skill_names.remove(&name);
                        } else {
                            s.settings_ui
                                .subagent_draft_skill_names
                                .insert(name.clone());
                        }
                    })
                    .build(k)
            })
            .collect();

        let mut scroll_inner = col()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(
                text(
                    "One-off chats can only use global profiles. Choose Global if this subagent should be available there.",
                )
                .font(t.body)
                .color(t.text_muted)
                .wrap(),
            )
            .child(top_controls)
            .child(name_row)
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(text("Description").font(t.ui_small).color(t.text_muted))
                    .child(
                        FilledField::new(&s.settings_ui.subagent_desc_edit)
                            .label("Description")
                            .placeholder("Short summary of when Cowork should delegate to this subagent")
                            .on_edit(|s: &mut AppState| &mut s.settings_ui.subagent_desc_edit)
                            .build(k, t),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(text("Prompt").font(t.ui_small).color(t.text_muted))
                    .child(
                        filled_text_area(
                            TextArea::new(&s.settings_ui.subagent_prompt_edit)
                            .label("Prompt")
                            .placeholder("Add or edit this subagent prompt.")
                            .rows(4)
                            .on_edit(|s: &mut AppState| &mut s.settings_ui.subagent_prompt_edit),
                            &s.settings_ui.subagent_prompt_edit,
                            k,
                            t,
                        ),
                    ),
            )
            .child(model_row)
            .child(tools_box);

        if !mcp_checks.is_empty() {
            scroll_inner = scroll_inner.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(text("MCP servers").font(t.ui_small).color(t.text_muted))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(10.0)
                            .px(10.0)
                            .py(10.0)
                            .radius(layout::RADIUS_MD)
                            .fill(t.fill_soft)
                            .children(mcp_checks),
                    ),
            );
        }

        if !skill_checks.is_empty() {
            scroll_inner = scroll_inner.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(text("Skills").font(t.ui_small).color(t.text_muted))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(10.0)
                            .px(10.0)
                            .py(10.0)
                            .radius(layout::RADIUS_MD)
                            .fill(t.fill_soft)
                            .children(skill_checks),
                    ),
            );
        }

        let ws_save = ws_id.clone();
        let subagent_saving = s.settings_ui.subagent_saving;
        if let Some(save_err) = s
            .settings_ui
            .subagent_save_error
            .as_deref()
            .filter(|msg| !msg.trim().is_empty())
        {
            scroll_inner = scroll_inner.child(Banner::new(Tone::Danger, save_err).build(k, t));
        }
        let footer = row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .pt(8.0)
            .child(
                ghost_button("Cancel")
                    .on_press(|s: &mut AppState| {
                        s.settings_ui.subagent_dialog_open = false;
                        s.settings_ui.subagent_editing_id = None;
                        s.settings_ui.subagent_saving = false;
                        s.settings_ui.subagent_save_error = None;
                        s.pending_agent_profile_upsert_rpc = None;
                    })
                    .build(k),
            )
            .child(
                primary_button(if subagent_saving { "Saving..." } else { "Save" })
                    .disabled(!can_save || subagent_saving)
                    .on_press(move |s: &mut AppState| {
                        let name = s.settings_ui.subagent_name_edit.text.trim().to_string();
                        let id = s
                            .settings_ui
                            .subagent_editing_id
                            .clone()
                            .unwrap_or_else(|| profile_id_from_name(&name));
                        if name.is_empty() || id.is_empty() || id == "default" {
                            return;
                        }
                        let save_scope = if s.settings_ui.subagent_editing_id.is_some() {
                            s.settings_ui.subagent_editing_scope.clone()
                        } else {
                            s.settings_ui.subagent_scope.clone()
                        };
                        let existing_meta = s
                            .agent_profiles_catalog_for_workspace(&ws_save)
                            .profiles
                            .iter()
                            .find(|e| e.profile.id == id && e.scope == save_scope);
                        let allowed_tools: Vec<String> = BUILT_IN_TOOLS
                            .iter()
                            .filter(|tool| {
                                s.settings_ui.subagent_draft_allowed_tools.contains(**tool)
                            })
                            .map(|t| (*t).to_string())
                            .collect();
                        let mut allowed_mcp_servers: Vec<String> = s
                            .settings_ui
                            .subagent_draft_mcp_servers
                            .iter()
                            .cloned()
                            .collect();
                        allowed_mcp_servers.sort();
                        let mut skill_names: Vec<String> = s
                            .settings_ui
                            .subagent_draft_skill_names
                            .iter()
                            .cloned()
                            .collect();
                        skill_names.sort();
                        let model_ref = if s.settings_ui.subagent_draft_model.is_empty() {
                            None
                        } else if s.settings_ui.subagent_draft_provider.is_empty() {
                            Some(s.settings_ui.subagent_draft_model.clone())
                        } else {
                            Some(format!(
                                "{}:{}",
                                s.settings_ui.subagent_draft_provider,
                                s.settings_ui.subagent_draft_model
                            ))
                        };
                        let input = AgentProfileUpsertInputWire {
                            scope: save_scope,
                            id,
                            display_name: name,
                            description: s.settings_ui.subagent_desc_edit.text.trim().to_string(),
                            enabled: s.settings_ui.subagent_enabled,
                            base_role: s.settings_ui.subagent_base_role.clone(),
                            prompt: s.settings_ui.subagent_prompt_edit.text.trim().to_string(),
                            allowed_built_in_tools: allowed_tools,
                            allowed_mcp_servers,
                            skill_names,
                            model: model_ref,
                            reasoning_effort: s.settings_ui.subagent_reasoning_effort.clone(),
                            default_task_type: existing_meta
                                .and_then(|e| e.profile.default_task_type.clone()),
                            default_context_mode: existing_meta
                                .and_then(|e| e.profile.default_context_mode.clone()),
                        };
                        // Keep the editor open and draft intact until the server acknowledges
                        // `cowork/agentProfiles/upsert`, so transient disconnects or validation
                        // failures remain recoverable and retryable.
                        s.dispatch(Action::Settings(SettingsAction::UpsertAgentProfile {
                            workspace_id: ws_save.clone(),
                            input,
                        }));
                    })
                    .build(k),
            );

        Dialog::new("subagent-editor-dialog", dialog_title)
            .open(true)
            .width(620.0)
            .fit()
            .on_close(|s: &mut AppState| {
                s.settings_ui.subagent_dialog_open = false;
                s.settings_ui.subagent_editing_id = None;
                s.settings_ui.subagent_saving = false;
                s.settings_ui.subagent_save_error = None;
                s.pending_agent_profile_upsert_rpc = None;
            })
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(16.0)
                    .pb(16.0)
                    .gap(12.0)
                    .child(
                        k.scroll_bar(
                            col()
                                .w_full()
                                .max_h(430.0)
                                .scroll(ScrollSpec {
                                    stick_bottom: false,
                                })
                                .scroll_edge_fade(12.0)
                                .child(scroll_inner),
                        ),
                    )
                    .child(footer),
            )
            .build(k, &mut overlays);
    }

    // 5. Delete confirmation
    if let Some((delete_scope, delete_id)) = s.settings_ui.subagent_delete_confirm.clone() {
        let display_name = entries
            .iter()
            .find(|p| p.profile.id == delete_id && p.scope == delete_scope)
            .map(|p| p.profile.display_name.clone())
            .unwrap_or_else(|| delete_id.clone());
        let ws_del = ws_id.clone();
        confirm_dialog(
            ConfirmDialogSpec {
                key: "subagent-delete-confirm",
                open: true,
                title: "Delete subagent",
                description: format!(
                    "Delete the \"{display_name}\" subagent? This subagent will be permanently removed."
                ),
                confirm_label: "Delete",
                danger: true,
            },
            |s| s.settings_ui.subagent_delete_confirm = None,
            move |s| {
                s.settings_ui.subagent_delete_confirm = None;
                s.dispatch(Action::Settings(SettingsAction::DeleteAgentProfile {
                    workspace_id: ws_del.clone(),
                    scope: delete_scope.clone(),
                    id: delete_id.clone(),
                }));
            },
            k,
            &mut overlays,
        );
    }

    let ws_refresh = ws_id;
    PageContent::simple(settings_page(sections))
        .with_header_actions(vec![
            secondary_button("Refresh")
                .icon(&icons::REFRESH_CCW)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Settings(SettingsAction::ReadAgentProfilesCatalog {
                        workspace_id: ws_refresh.clone(),
                    }));
                })
                .build(k),
            primary_button("New subagent")
                .icon(&icons::PLUS)
                .on_press(open_create_dialog)
                .build(k),
        ])
        .with_overlays(overlays)
}

#[cfg(test)]
mod tests {
    use super::workflow_concurrency_for_apply;
    use crate::state::AppState;
    use rune::TextEdit;

    #[test]
    fn workflow_concurrency_apply_ignores_unsynced_workspace_edit() {
        let mut s = AppState::default();
        s.settings_ui.workflow_concurrency_edit = TextEdit::new("3");

        assert_eq!(workflow_concurrency_for_apply(&s, "ws-a", 10), 10);

        s.settings_ui.workflow_concurrency_synced_ws = Some("ws-b".into());
        assert_eq!(workflow_concurrency_for_apply(&s, "ws-a", 10), 10);

        s.settings_ui.workflow_concurrency_synced_ws = Some("ws-a".into());
        assert_eq!(workflow_concurrency_for_apply(&s, "ws-a", 10), 3);

        s.settings_ui.workflow_concurrency_edit = TextEdit::new("999");
        assert_eq!(workflow_concurrency_for_apply(&s, "ws-a", 10), 16);
    }
}
