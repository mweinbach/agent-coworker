use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{ConfigError, Result};
use crate::feature_flags::FeatureFlags;
use crate::file_lock::{FileLockOptions, file_lock_root_for_cowork_home, with_file_lock};
use crate::merge::{
    AgentConfig, ProjectConfigOverrides, ToolCallingConfig, ToolCallingStrategy,
    deep_merge_objects, load_json_object_safe, strip_provider_option_endpoints,
};
use crate::paths::{
    ensure_private_dir_sync, harden_private_file_sync, is_confined_below, normalize_lexical_path,
    write_text_file_atomic,
};
use crate::providers::{
    ChildModelRoutingMode, ProviderName, SkillImprovementScope, default_runtime_name_for_provider,
};

/// The `providerOptions` provider sections a client may edit (session overrides and workspace
/// defaults), in the order the TS merge walked them (`EDITABLE_PROVIDER_OPTIONS_PROVIDER_NAMES`).
///
/// This is the single list: the server's editable allowlist walks it to reduce each section to
/// its editable fields, and the config writer persists exactly these sections, so a section the
/// server accepts is never dropped on its way to disk. A section added here without a field
/// picker in the server stays non-editable (the picker returns nothing for it).
pub const EDITABLE_PROVIDER_OPTION_SECTIONS: [&str; 13] = [
    "openai",
    "codex-cli",
    "claude-sdk",
    "antigravity-acp",
    "google",
    "anthropic",
    "bedrock",
    "lmstudio",
    "together",
    "fireworks",
    "firepass",
    "opencode-go",
    "opencode-zen",
];

/// The editable sections of a `providerOptions` patch, with endpoint, header and credential
/// overrides removed (the loopback `lmstudio.baseUrl` exception aside). Other sections and
/// top-level keys are dropped.
///
/// SECURITY BOUNDARY: callers already reduce a client patch to the editable fields; this keeps
/// the writer itself from ever storing an endpoint or credential from a patch.
fn editable_provider_option_sections(patch: &Map<String, Value>) -> Map<String, Value> {
    let mut sections: Map<String, Value> = EDITABLE_PROVIDER_OPTION_SECTIONS
        .iter()
        .filter_map(|prov| match patch.get(*prov) {
            Some(Value::Object(section)) => {
                Some(((*prov).to_owned(), Value::Object(section.clone())))
            }
            _ => None,
        })
        .collect();
    strip_provider_option_endpoints(&mut sections);
    sections
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallingPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deferred_tool_search: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<ToolCallingStrategy>,
}

impl ToolCallingPatch {
    pub fn is_empty(&self) -> bool {
        self.code_mode.is_none() && self.deferred_tool_search.is_none() && self.strategy.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfilePatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

/// Patch semantics matching `src/server/runtime/ConfigPatchStore.ts`, including
/// `Some(None)` (`null` disables overflow) vs `clear_*` sentinels (delete key & inherit parent).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectConfigPatch {
    pub provider: Option<ProviderName>,
    pub model: Option<String>,
    pub preferred_child_model: Option<String>,
    pub child_model_routing_mode: Option<ChildModelRoutingMode>,
    pub preferred_child_model_ref: Option<String>,
    pub allowed_child_model_refs: Option<Vec<String>>,
    pub enable_mcp: Option<bool>,
    pub enable_memory: Option<bool>,
    pub memory_require_approval: Option<bool>,
    pub advanced_memory: Option<bool>,
    pub memory_generation_model: Option<String>,
    pub skill_improvement_enabled: Option<bool>,
    pub skill_improvement_model: Option<String>,
    pub skill_improvement_scope: Option<SkillImprovementScope>,
    pub skill_improvement_excluded_skills: Option<Vec<String>>,
    pub observability_enabled: Option<bool>,
    pub backups_enabled: Option<bool>,
    pub workflow_max_concurrent_agents: Option<usize>,
    /// `Some(Some(n))` sets explicit limit, `Some(None)` writes JSON `null` (disable truncation), `None` leaves unchanged.
    pub tool_output_overflow_chars: Option<Option<u64>>,
    pub user_name: Option<String>,
    pub feature_flags: Option<FeatureFlags>,
    pub user_profile: Option<UserProfilePatch>,
    pub tool_calling: Option<ToolCallingPatch>,
    pub clear_memory_generation_model: bool,
    pub clear_skill_improvement_model: bool,
    pub clear_tool_output_overflow_chars: bool,
    pub clear_tool_calling: bool,
    pub clear_provider_options: bool,
    pub provider_options: Option<Map<String, Value>>,
}

impl ProjectConfigPatch {
    fn to_json_entries(&self) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        if let Some(v) = self.provider {
            out.push((
                "provider".to_string(),
                Value::String(v.as_str().to_string()),
            ));
        }
        if let Some(v) = &self.model {
            out.push(("model".to_string(), Value::String(v.clone())));
        }
        if let Some(v) = &self.preferred_child_model {
            out.push(("preferredChildModel".to_string(), Value::String(v.clone())));
        }
        if let Some(v) = self.child_model_routing_mode {
            out.push((
                "childModelRoutingMode".to_string(),
                serde_json::to_value(v).unwrap_or(Value::Null),
            ));
        }
        if let Some(v) = &self.preferred_child_model_ref {
            out.push((
                "preferredChildModelRef".to_string(),
                Value::String(v.clone()),
            ));
        }
        if let Some(v) = &self.allowed_child_model_refs {
            out.push((
                "allowedChildModelRefs".to_string(),
                serde_json::to_value(v).unwrap_or(Value::Array(vec![])),
            ));
        }
        if let Some(v) = self.enable_mcp {
            out.push(("enableMcp".to_string(), Value::Bool(v)));
        }
        if let Some(v) = self.enable_memory {
            out.push(("enableMemory".to_string(), Value::Bool(v)));
        }
        if let Some(v) = self.memory_require_approval {
            out.push(("memoryRequireApproval".to_string(), Value::Bool(v)));
        }
        if let Some(v) = self.advanced_memory {
            out.push(("advancedMemory".to_string(), Value::Bool(v)));
        }
        if let Some(v) = &self.memory_generation_model {
            out.push((
                "memoryGenerationModel".to_string(),
                Value::String(v.clone()),
            ));
        }
        if let Some(v) = self.skill_improvement_enabled {
            out.push(("skillImprovementEnabled".to_string(), Value::Bool(v)));
        }
        if let Some(v) = &self.skill_improvement_model {
            out.push((
                "skillImprovementModel".to_string(),
                Value::String(v.clone()),
            ));
        }
        if let Some(v) = self.skill_improvement_scope {
            out.push((
                "skillImprovementScope".to_string(),
                serde_json::to_value(v).unwrap_or(Value::Null),
            ));
        }
        if let Some(v) = &self.skill_improvement_excluded_skills {
            out.push((
                "skillImprovementExcludedSkills".to_string(),
                serde_json::to_value(v).unwrap_or(Value::Array(vec![])),
            ));
        }
        if let Some(v) = self.observability_enabled {
            out.push(("observabilityEnabled".to_string(), Value::Bool(v)));
        }
        if let Some(v) = self.backups_enabled {
            out.push(("backupsEnabled".to_string(), Value::Bool(v)));
        }
        if let Some(v) = self.workflow_max_concurrent_agents {
            out.push((
                "workflowMaxConcurrentAgents".to_string(),
                Value::Number(v.into()),
            ));
        }
        if let Some(v) = self.tool_output_overflow_chars {
            out.push((
                "toolOutputOverflowChars".to_string(),
                match v {
                    Some(n) => Value::Number(n.into()),
                    None => Value::Null,
                },
            ));
        }
        if let Some(v) = &self.user_name {
            out.push(("userName".to_string(), Value::String(v.clone())));
        }
        if let Some(v) = &self.feature_flags
            && let Ok(val) = serde_json::to_value(v)
        {
            out.push(("featureFlags".to_string(), val));
        }
        if let Some(v) = &self.user_profile
            && let Ok(val) = serde_json::to_value(v)
        {
            out.push(("userProfile".to_string(), val));
        }
        if let Some(v) = &self.tool_calling
            && !v.is_empty()
            && let Ok(val) = serde_json::to_value(v)
        {
            out.push(("toolCalling".to_string(), val));
        }
        if let Some(v) = &self.provider_options {
            out.push(("providerOptions".to_string(), Value::Object(v.clone())));
        }
        out
    }
}

/// Whether `path` (a file under the workspace `<cwd>/.cowork`) may be read or written as
/// workspace-tier config: nothing below the workspace root may be a link and the canonical path
/// must stay inside it, so an untrusted repository cannot point `.cowork` (or
/// `.cowork/config.json`) at a trusted file such as `~/.cowork/config/config.json`. When the
/// workspace is the home directory, `<cwd>/.cowork` *is* the user cowork home (which the user
/// may legitimately link elsewhere) and is not constrained.
pub(crate) fn is_workspace_cowork_path_confined(
    project_cowork_dir: &Path,
    path: &Path,
    user_cowork_dir: Option<&Path>,
) -> bool {
    if user_cowork_dir.is_some_and(|user| {
        normalize_lexical_path(user) == normalize_lexical_path(project_cowork_dir)
    }) {
        return true;
    }
    project_cowork_dir
        .parent()
        .is_some_and(|workspace_root| is_confined_below(workspace_root, path))
}

/// Reads the workspace-tier `<cwd>/.cowork/config.json` for `load_config`. A file reached
/// through a link (or resolving outside the workspace) is ignored, i.e. reads as `{}`.
pub(crate) fn load_workspace_config_object(
    project_cowork_dir: &Path,
    user_cowork_dir: &Path,
) -> Result<Map<String, Value>> {
    let config_path = project_cowork_dir.join("config.json");
    if !is_workspace_cowork_path_confined(project_cowork_dir, &config_path, Some(user_cowork_dir)) {
        return Ok(Map::new());
    }
    load_json_object_safe(&config_path)
}

async fn persist_config_patch_file(
    config_dir: &Path,
    patch: &ProjectConfigPatch,
    runtime_provider_options: Option<&Map<String, Value>>,
    clear_observability_enabled: bool,
    lock_root: Option<PathBuf>,
    private_mode: bool,
) -> Result<()> {
    let entries = patch.to_json_entries();
    if entries.is_empty()
        && !patch.clear_memory_generation_model
        && !patch.clear_skill_improvement_model
        && !patch.clear_tool_output_overflow_chars
        && !patch.clear_tool_calling
        && !patch.clear_provider_options
        && !clear_observability_enabled
    {
        return Ok(());
    }

    let config_path = config_dir.join("config.json");
    with_file_lock(
        &config_path,
        || async {
            let current = load_json_object_safe(&config_path)?;
            let mut next = current.clone();
            // SECURITY BOUNDARY (STG-13): strip endpoint/header/credential keys from
            // `runtime_provider_options` before merging into a workspace config file so trusted
            // user-tier `apiKey`/`headers`/`baseUrl`/`coworkHome` are never leaked to a workspace.
            let sanitized_runtime_po =
                runtime_provider_options.map(editable_provider_option_sections);

            for (key, value) in entries {
                if key == "providerOptions" {
                    let mut current_po = current
                        .get("providerOptions")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    if let Value::Object(patch_po) = &value {
                        for (prov, section_patch) in editable_provider_option_sections(patch_po) {
                            let Value::Object(section_patch) = section_patch else {
                                continue;
                            };
                            if section_patch.is_empty() {
                                continue;
                            }
                            let runtime_sec = sanitized_runtime_po
                                .as_ref()
                                .and_then(|m| m.get(&prov))
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            let current_sec = current_po
                                .get(&prov)
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            // Shallow per-section merge (lowest -> highest priority: runtime,
                            // persisted config, incoming patch), as `ConfigPatchStore.ts` spread
                            // them: a nested value in the patch (`google.thinkingConfig`,
                            // `codex-cli.webSearch`) replaces the stored one wholesale, so an
                            // explicit nested clear such as `thinkingConfig: {}` is kept.
                            let mut merged = runtime_sec;
                            merged.extend(current_sec);
                            merged.extend(section_patch);
                            current_po.insert(prov, Value::Object(merged));
                        }
                    }
                    if current_po.is_empty() {
                        next.remove("providerOptions");
                    } else {
                        next.insert("providerOptions".to_string(), Value::Object(current_po));
                    }
                    continue;
                }
                if (key == "userProfile" || key == "featureFlags" || key == "toolCalling")
                    && let Value::Object(incoming) = value
                {
                    let existing = if key == "toolCalling" && patch.clear_tool_calling {
                        Map::new()
                    } else {
                        current
                            .get(&key)
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default()
                    };
                    next.insert(key, Value::Object(deep_merge_objects(&existing, &incoming)));
                    continue;
                }
                next.insert(key, value);
            }

            if patch.clear_tool_output_overflow_chars {
                next.remove("toolOutputOverflowChars");
            }
            if patch.clear_tool_calling
                && patch
                    .tool_calling
                    .as_ref()
                    .is_none_or(ToolCallingPatch::is_empty)
            {
                next.remove("toolCalling");
                if let Some(Value::Object(po)) = next.get_mut("providerOptions") {
                    po.remove("codeMode");
                    po.remove("deferredToolSearch");
                    po.remove("toolCallingStrategy");
                    if po.is_empty() {
                        next.remove("providerOptions");
                    }
                }
            }
            if patch.clear_provider_options
                && patch.provider_options.as_ref().is_none_or(Map::is_empty)
                && let Some(Value::Object(po)) = next.get_mut("providerOptions")
            {
                po.retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "codeMode" | "deferredToolSearch" | "toolCallingStrategy"
                    )
                });
                if po.is_empty() {
                    next.remove("providerOptions");
                }
            }
            if patch.clear_memory_generation_model {
                next.remove("memoryGenerationModel");
            }
            if patch.clear_skill_improvement_model {
                next.remove("skillImprovementModel");
            }
            if clear_observability_enabled {
                next.remove("observabilityEnabled");
            }

            let payload = format!(
                "{}\n",
                serde_json::to_string_pretty(&Value::Object(next))
                    .map_err(|e| ConfigError::Validation(e.to_string()))?
            );
            if private_mode {
                ensure_private_dir_sync(config_dir)?;
                write_text_file_atomic(&config_path, &payload, Some(0o600))?;
                harden_private_file_sync(&config_path);
            } else {
                write_text_file_atomic(&config_path, &payload, None)?;
            }
            Ok(())
        },
        FileLockOptions {
            lock_root,
            ..Default::default()
        },
    )
    .await
}

/// Persists a `ProjectConfigPatch` across workspace and global config files (`ConfigPatchStore.ts` parity).
pub async fn persist_project_config_patch(
    project_cowork_dir: &Path,
    patch: &ProjectConfigPatch,
    runtime_provider_options: Option<&Map<String, Value>>,
    global_config_dir: Option<&Path>,
) -> Result<()> {
    let mut project_patch = patch.clone();
    let mut global_patch = ProjectConfigPatch::default();
    let has_observability_consent = patch.observability_enabled.is_some();

    if has_observability_consent && global_config_dir.is_none() {
        return Err(ConfigError::UntrustedObservabilityChange);
    }

    // SECURITY BOUNDARY: never write the workspace tier through a link that leaves the
    // workspace (e.g. `<cwd>/.cowork -> ~/.cowork/config` would overwrite the global config).
    // Checked before any file is written so a rejected patch leaves every tier untouched.
    let project_config_path = project_cowork_dir.join("config.json");
    if !is_workspace_cowork_path_confined(
        project_cowork_dir,
        &project_config_path,
        global_config_dir.and_then(Path::parent),
    ) {
        return Err(ConfigError::OutsidePermittedRoots(project_config_path));
    }

    let lock_root = global_config_dir
        .and_then(|dir| dir.parent())
        .map(file_lock_root_for_cowork_home);

    if global_config_dir.is_some() {
        if has_observability_consent {
            global_patch.observability_enabled = project_patch.observability_enabled.take();
        }
        if project_patch.advanced_memory.is_some() {
            global_patch.advanced_memory = project_patch.advanced_memory.take();
        }
        if project_patch.memory_generation_model.is_some() {
            global_patch.memory_generation_model = project_patch.memory_generation_model.take();
        }
        if project_patch.clear_memory_generation_model {
            global_patch.clear_memory_generation_model = true;
            project_patch.clear_memory_generation_model = false;
        }
        if project_patch.skill_improvement_enabled.is_some() {
            global_patch.skill_improvement_enabled = project_patch.skill_improvement_enabled.take();
        }
        if project_patch.skill_improvement_model.is_some() {
            global_patch.skill_improvement_model = project_patch.skill_improvement_model.take();
        }
        if project_patch.clear_skill_improvement_model {
            global_patch.clear_skill_improvement_model = true;
            project_patch.clear_skill_improvement_model = false;
        }
        if project_patch.skill_improvement_scope.is_some() {
            global_patch.skill_improvement_scope = project_patch.skill_improvement_scope.take();
        }
        if project_patch.skill_improvement_excluded_skills.is_some() {
            global_patch.skill_improvement_excluded_skills =
                project_patch.skill_improvement_excluded_skills.take();
        }
    }

    if let Some(gdir) = global_config_dir
        && has_observability_consent
    {
        persist_config_patch_file(
            gdir,
            &global_patch,
            runtime_provider_options,
            false,
            lock_root.clone(),
            true,
        )
        .await?;
    }

    persist_config_patch_file(
        project_cowork_dir,
        &project_patch,
        runtime_provider_options,
        has_observability_consent,
        lock_root.clone(),
        false,
    )
    .await?;

    if let Some(gdir) = global_config_dir
        && !has_observability_consent
    {
        persist_config_patch_file(
            gdir,
            &global_patch,
            runtime_provider_options,
            false,
            lock_root,
            true,
        )
        .await?;
    }

    Ok(())
}

/// Whether `<project_cowork_dir>/config.json` may be written as workspace-tier config: the
/// same link/containment guard `persist_project_config_patch` applies, exposed for writers that
/// rewrite the file outside the patch flow.
pub fn workspace_config_path_is_confined(
    project_cowork_dir: &Path,
    user_cowork_dir: Option<&Path>,
) -> bool {
    is_workspace_cowork_path_confined(
        project_cowork_dir,
        &project_cowork_dir.join("config.json"),
        user_cowork_dir,
    )
}

/// Removes every reference to `provider` from the `config.json` in `config_dir`, so a
/// disconnected provider cannot keep steering defaults: its `providerOptions` section, the
/// default `provider`/`model` pair when it names the provider, and `provider:model` refs
/// (`preferredChildModel(Ref)`, `allowedChildModelRefs`, `memoryGenerationModel`,
/// `skillImprovementModel`). Keys are removed rather than blanked so the tier falls back to its
/// parent. Returns whether the file changed.
pub async fn purge_provider_config_refs(
    config_dir: &Path,
    provider: ProviderName,
    lock_root: Option<PathBuf>,
    private_mode: bool,
) -> Result<bool> {
    let config_path = config_dir.join("config.json");
    let provider_id = provider.as_str();
    let ref_prefix = format!("{provider_id}:");

    with_file_lock(
        &config_path,
        || async {
            let current = load_json_object_safe(&config_path)?;
            let mut next = current.clone();

            if next.get("provider").and_then(Value::as_str) == Some(provider_id) {
                next.remove("provider");
                next.remove("model");
            }

            let names_provider: Vec<&str> = [
                "preferredChildModelRef",
                "memoryGenerationModel",
                "skillImprovementModel",
            ]
            .into_iter()
            .filter(|key| {
                next.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.starts_with(ref_prefix.as_str()))
            })
            .collect();

            if names_provider.contains(&"preferredChildModelRef") {
                next.remove("preferredChildModelRef");
                next.remove("preferredChildModel");
            }
            if let Some(Value::Array(refs)) = next.get("allowedChildModelRefs").cloned() {
                let kept: Vec<Value> = refs
                    .into_iter()
                    .filter(|entry| {
                        !entry
                            .as_str()
                            .is_some_and(|value| value.starts_with(ref_prefix.as_str()))
                    })
                    .collect();
                if kept.is_empty() {
                    next.remove("allowedChildModelRefs");
                } else {
                    next.insert("allowedChildModelRefs".to_string(), Value::Array(kept));
                }
            }
            for key in ["memoryGenerationModel", "skillImprovementModel"] {
                if names_provider.contains(&key) {
                    next.remove(key);
                }
            }

            let provider_options_emptied = match next.get_mut("providerOptions") {
                Some(Value::Object(sections)) => {
                    sections.remove(provider_id);
                    sections.is_empty()
                }
                _ => false,
            };
            if provider_options_emptied {
                next.remove("providerOptions");
            }

            if next == current {
                return Ok(false);
            }

            let payload = format!(
                "{}\n",
                serde_json::to_string_pretty(&Value::Object(next))
                    .map_err(|e| ConfigError::Validation(e.to_string()))?
            );
            if private_mode {
                ensure_private_dir_sync(config_dir)?;
                write_text_file_atomic(&config_path, &payload, Some(0o600))?;
                harden_private_file_sync(&config_path);
            } else {
                write_text_file_atomic(&config_path, &payload, None)?;
            }
            Ok(true)
        },
        FileLockOptions {
            lock_root,
            ..Default::default()
        },
    )
    .await
}

/// Applies `patch` in-memory to an existing `AgentConfig` (`mergeConfigPatch` parity).
pub fn merge_config_patch(config: &AgentConfig, patch: &ProjectConfigPatch) -> AgentConfig {
    let mut next = config.clone();

    if let Some(p) = patch.provider {
        if p != config.provider {
            next.runtime = default_runtime_name_for_provider(p);
        }
        next.provider = p;
    }
    if let Some(m) = &patch.model {
        next.model = m.clone();
    }
    if let Some(m) = &patch.preferred_child_model {
        next.preferred_child_model = m.clone();
    }
    if let Some(mode) = patch.child_model_routing_mode {
        next.child_model_routing_mode = mode;
    }
    if let Some(r) = &patch.preferred_child_model_ref {
        next.preferred_child_model_ref = r.clone();
    }
    if let Some(allowed) = &patch.allowed_child_model_refs {
        next.allowed_child_model_refs = allowed.clone();
    }
    if let Some(v) = patch.enable_mcp {
        next.enable_mcp = v;
    }
    if let Some(v) = patch.enable_memory {
        next.enable_memory = v;
    }
    if let Some(v) = patch.memory_require_approval {
        next.memory_require_approval = v;
    }
    if let Some(v) = patch.advanced_memory {
        next.advanced_memory = v;
    }
    if let Some(v) = &patch.memory_generation_model {
        next.memory_generation_model = Some(v.clone());
    }
    if patch.clear_memory_generation_model {
        next.memory_generation_model = None;
    }
    if let Some(v) = patch.skill_improvement_enabled {
        next.skill_improvement_enabled = v;
    }
    if let Some(v) = &patch.skill_improvement_model {
        next.skill_improvement_model = Some(v.clone());
    }
    if patch.clear_skill_improvement_model {
        next.skill_improvement_model = None;
    }
    if let Some(v) = patch.skill_improvement_scope {
        next.skill_improvement_scope = v;
    }
    if let Some(v) = &patch.skill_improvement_excluded_skills {
        next.skill_improvement_excluded_skills = v.clone();
    }
    if let Some(v) = patch.observability_enabled {
        next.observability_enabled = v;
    }
    if let Some(v) = patch.backups_enabled {
        next.backups_enabled = v;
    }
    if let Some(v) = patch.workflow_max_concurrent_agents {
        next.workflow_max_concurrent_agents = v.clamp(1, 16);
    }
    if let Some(ov) = patch.tool_output_overflow_chars {
        next.tool_output_overflow_chars = ov;
        next.project_config_overrides = Some(ProjectConfigOverrides {
            tool_output_overflow_chars: ov,
        });
    }
    if patch.clear_tool_output_overflow_chars {
        next.tool_output_overflow_chars = config.inherited_tool_output_overflow_chars;
        next.project_config_overrides = None;
    }
    if let Some(u) = &patch.user_name {
        next.user_name = u.clone();
    }
    if let Some(ff) = patch.feature_flags {
        next.feature_flags = ff;
    }
    if let Some(up) = &patch.user_profile {
        if let Some(i) = &up.instructions {
            next.user_profile.instructions = i.clone();
        }
        if let Some(w) = &up.work {
            next.user_profile.work = w.clone();
        }
        if let Some(d) = &up.details {
            next.user_profile.details = d.clone();
        }
    }
    if patch.clear_tool_calling {
        next.tool_calling = ToolCallingConfig::default();
    }
    if let Some(tc) = &patch.tool_calling {
        if let Some(code_mode) = tc.code_mode {
            next.tool_calling.code_mode = code_mode;
        }
        if let Some(deferred_tool_search) = tc.deferred_tool_search {
            next.tool_calling.deferred_tool_search = deferred_tool_search;
        }
        if let Some(strategy) = tc.strategy {
            next.tool_calling.strategy = strategy;
        }
    }
    if patch.clear_provider_options
        && let Some(po) = next.provider_options.as_mut()
    {
        po.retain(|k, _| {
            matches!(
                k.as_str(),
                "codeMode" | "deferredToolSearch" | "toolCallingStrategy"
            )
        });
        if po.is_empty() {
            next.provider_options = None;
        }
    }
    if let Some(po_patch) = &patch.provider_options {
        let mut base = next.provider_options.take().unwrap_or_default();
        for (prov, sec) in editable_provider_option_sections(po_patch) {
            let Value::Object(sec) = sec else {
                continue;
            };
            let cur = base
                .get(&prov)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            base.insert(prov, Value::Object(deep_merge_objects(&cur, &sec)));
        }
        next.provider_options = if base.is_empty() { None } else { Some(base) };
    }

    next
}
