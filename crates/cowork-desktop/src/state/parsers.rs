use super::*;

struct ClearableDefaultKey {
    desktop_key: &'static str,
    server_key: &'static str,
    clear_desktop_key: &'static str,
    clear_server_key: &'static str,
}

const CLEARABLE_DEFAULT_KEYS: [ClearableDefaultKey; 5] = [
    ClearableDefaultKey {
        desktop_key: "defaultToolOutputOverflowChars",
        server_key: "toolOutputOverflowChars",
        clear_desktop_key: "clearDefaultToolOutputOverflowChars",
        clear_server_key: "clearToolOutputOverflowChars",
    },
    ClearableDefaultKey {
        desktop_key: "defaultMemoryGenerationModel",
        server_key: "memoryGenerationModel",
        clear_desktop_key: "clearDefaultMemoryGenerationModel",
        clear_server_key: "clearMemoryGenerationModel",
    },
    ClearableDefaultKey {
        desktop_key: "defaultSkillImprovementModel",
        server_key: "skillImprovementModel",
        clear_desktop_key: "clearDefaultSkillImprovementModel",
        clear_server_key: "clearSkillImprovementModel",
    },
    ClearableDefaultKey {
        desktop_key: "defaultToolCalling",
        server_key: "toolCalling",
        clear_desktop_key: "clearDefaultToolCalling",
        clear_server_key: "clearToolCalling",
    },
    ClearableDefaultKey {
        desktop_key: "providerOptions",
        server_key: "providerOptions",
        clear_desktop_key: "clearProviderOptions",
        clear_server_key: "clearProviderOptions",
    },
];

fn should_clear_default(obj: &Map<String, Value>, spec: &ClearableDefaultKey) -> bool {
    obj.get(spec.clear_desktop_key).and_then(Value::as_bool) == Some(true)
        || obj.get(spec.clear_server_key).and_then(Value::as_bool) == Some(true)
}

pub(super) fn apply_defaults_obj_to_workspace(
    ws: &mut WorkspaceRecord,
    obj: &Map<String, Value>,
    from_session_config: bool,
) {
    if !ws.defaults.is_object() {
        ws.defaults = json!({});
    }
    let is_authoritative_snapshot = from_session_config
        && (obj.contains_key("toolOutputOverflowChars")
            || obj.contains_key("advancedMemory")
            || obj.contains_key("skillImprovementEnabled"));
    if let Some(dst) = ws.defaults.as_object_mut() {
        for (k, v) in obj {
            if from_session_config && k == "toolOutputOverflowChars" {
                continue;
            }
            dst.insert(k.clone(), v.clone());
        }
        for (desktop_key, server_key) in [
            ("defaultAdvancedMemory", "advancedMemory"),
            ("defaultSkillImprovementEnabled", "skillImprovementEnabled"),
            ("defaultSkillImprovementScope", "skillImprovementScope"),
            (
                "defaultSkillImprovementExcludedSkills",
                "skillImprovementExcludedSkills",
            ),
            (
                "defaultWorkflowMaxConcurrentAgents",
                "workflowMaxConcurrentAgents",
            ),
        ] {
            let val = obj
                .get(desktop_key)
                .or_else(|| obj.get(server_key))
                .or_else(|| {
                    (desktop_key == "defaultAdvancedMemory")
                        .then(|| obj.get("advancedMemoryEnabled"))
                        .flatten()
                });
            if let Some(val) = val {
                if val.is_null() {
                    dst.remove(desktop_key);
                    dst.remove(server_key);
                    if desktop_key == "defaultAdvancedMemory" {
                        dst.remove("advancedMemoryEnabled");
                    }
                } else {
                    dst.insert(desktop_key.to_string(), val.clone());
                    dst.insert(server_key.to_string(), val.clone());
                    if desktop_key == "defaultAdvancedMemory" {
                        dst.insert("advancedMemoryEnabled".to_string(), val.clone());
                    }
                }
            }
        }
        for spec in &CLEARABLE_DEFAULT_KEYS {
            if should_clear_default(obj, spec) {
                dst.remove(spec.desktop_key);
                dst.remove(spec.server_key);
                dst.remove(spec.clear_desktop_key);
                dst.remove(spec.clear_server_key);
            } else if from_session_config && spec.desktop_key == "defaultToolOutputOverflowChars" {
                // `build_session_config_event` always emits effective `toolOutputOverflowChars`,
                // while emitting `defaultToolOutputOverflowChars` only when a project override
                // exists (number or explicit `null`). Never persist the inherited effective value
                // back as a desktop override, and drop stale local overrides when omitted.
                if let Some(val) = obj.get(spec.desktop_key) {
                    dst.insert(spec.desktop_key.to_string(), val.clone());
                    dst.insert(spec.server_key.to_string(), val.clone());
                    dst.remove(spec.clear_desktop_key);
                    dst.remove(spec.clear_server_key);
                } else if obj.contains_key(spec.server_key) {
                    dst.remove(spec.desktop_key);
                    dst.remove(spec.server_key);
                    dst.remove(spec.clear_desktop_key);
                    dst.remove(spec.clear_server_key);
                }
            } else if let Some(val) = obj
                .get(spec.desktop_key)
                .or_else(|| obj.get(spec.server_key))
            {
                let empty_override = (matches!(
                    spec.server_key,
                    "memoryGenerationModel" | "skillImprovementModel"
                ) && (val.is_null()
                    || val.as_str().is_some_and(|s| s.trim().is_empty())))
                    || (spec.server_key == "providerOptions" && val.is_null());
                if empty_override {
                    dst.remove(spec.desktop_key);
                    dst.remove(spec.server_key);
                } else {
                    dst.insert(spec.desktop_key.to_string(), val.clone());
                    dst.insert(spec.server_key.to_string(), val.clone());
                }
                dst.remove(spec.clear_desktop_key);
                dst.remove(spec.clear_server_key);
            } else if is_authoritative_snapshot
                && matches!(
                    spec.server_key,
                    "memoryGenerationModel" | "skillImprovementModel" | "providerOptions"
                )
            {
                // `build_session_config_event` omits optional overrides when unset; clear
                // obsolete local overrides on full authoritative snapshots while preserving no-op
                // semantics for partial patches.
                dst.remove(spec.desktop_key);
                dst.remove(spec.server_key);
                dst.remove(spec.clear_desktop_key);
                dst.remove(spec.clear_server_key);
            }
        }
    }
    if let Some(yolo) = obj.get("yolo").and_then(Value::as_bool) {
        ws.yolo = yolo;
    }
    if let Some(p) = obj
        .get("defaultProvider")
        .or_else(|| obj.get("provider"))
        .and_then(Value::as_str)
    {
        ws.default_provider = (!p.trim().is_empty()).then(|| p.to_string());
    }
    if let Some(m) = obj
        .get("defaultModel")
        .or_else(|| obj.get("model"))
        .and_then(Value::as_str)
    {
        ws.default_model = (!m.trim().is_empty()).then(|| m.to_string());
    }
    if let Some(val) = obj
        .get("defaultPreferredChildModel")
        .or_else(|| obj.get("preferredChildModel"))
        .or_else(|| obj.get("defaultSubAgentModel"))
        .or_else(|| obj.get("subAgentModel"))
    {
        ws.default_preferred_child_model = val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    if let Some(val) = obj
        .get("defaultChildModelRoutingMode")
        .or_else(|| obj.get("childModelRoutingMode"))
    {
        ws.default_child_model_routing_mode = val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    if let Some(val) = obj
        .get("defaultPreferredChildModelRef")
        .or_else(|| obj.get("preferredChildModelRef"))
    {
        ws.default_preferred_child_model_ref = val
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    if let Some(arr) = obj
        .get("defaultAllowedChildModelRefs")
        .or_else(|| obj.get("allowedChildModelRefs"))
        .and_then(Value::as_array)
    {
        ws.default_allowed_child_model_refs = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
    }
    if let Some(mcp) = obj
        .get("defaultEnableMcp")
        .or_else(|| obj.get("enableMcp"))
        .and_then(Value::as_bool)
    {
        ws.default_enable_mcp = mcp;
    }
    if let Some(b) = obj
        .get("defaultBackupsEnabled")
        .or_else(|| obj.get("backupsEnabled"))
        .and_then(Value::as_bool)
    {
        ws.default_backups_enabled = b;
    }
    if let Some(un) = obj.get("userName").and_then(Value::as_str) {
        ws.user_name = (!un.trim().is_empty()).then(|| un.to_string());
    }
    if let Some(up) = obj.get("userProfile") {
        ws.user_profile = (!up.is_null()).then(|| up.clone());
    }
    if obj.get("clearProviderOptions").and_then(Value::as_bool) == Some(true)
        || obj.get("providerOptions") == Some(&Value::Null)
    {
        ws.provider_options = None;
    } else if let Some(po) = obj.get("providerOptions") {
        ws.provider_options = Some(po.clone());
    } else if is_authoritative_snapshot {
        ws.provider_options = None;
    }
    if let Some(dst) = ws.defaults.as_object_mut() {
        for nullable_desktop_key in [
            "reasoningEffort",
            "lmStudioEnabled",
            "defaultWorkflowMaxConcurrentAgents",
            "workflowMaxConcurrentAgents",
            "providerOptions",
        ] {
            if obj.get(nullable_desktop_key) == Some(&Value::Null) {
                dst.remove(nullable_desktop_key);
            }
        }
    }
}

/// Returns whether `catalog` explicitly lists `(provider, model)` and rejects `effort`
/// (either because the model disables reasoning or because it declares discrete efforts
/// that omit `effort`). Returns `false` when the provider or model is absent from the
/// catalog or when the model supports reasoning without listing discrete efforts.
pub(super) fn catalog_rejects_reasoning_effort(
    catalog: &[ProviderSummary],
    provider: &str,
    model: &str,
    effort: &str,
) -> bool {
    let Some(provider_entry) = catalog
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(provider.trim()))
    else {
        return false;
    };
    let Some(model_entry) = provider_entry.models.iter().find(|m| m.id == model.trim()) else {
        return false;
    };
    if !model_entry.supports_reasoning && model_entry.reasoning_efforts.is_empty() {
        return true;
    }
    if !model_entry.reasoning_efforts.is_empty() {
        return !model_entry
            .reasoning_efforts
            .iter()
            .any(|supported| supported.eq_ignore_ascii_case(effort.trim()));
    }
    false
}

/// Returns whether the catalog model `(provider, model)` advertises `effort`.
pub(super) fn model_supports_reasoning_effort(
    catalog: &[ProviderSummary],
    provider: &str,
    model: &str,
    effort: &str,
) -> bool {
    let Some(provider_entry) = catalog
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(provider.trim()))
    else {
        return false;
    };
    let Some(model_entry) = provider_entry.models.iter().find(|m| m.id == model.trim()) else {
        return false;
    };
    if !model_entry.supports_reasoning && model_entry.reasoning_efforts.is_empty() {
        return false;
    }
    if !model_entry.reasoning_efforts.is_empty() {
        return model_entry
            .reasoning_efforts
            .iter()
            .any(|supported| supported.eq_ignore_ascii_case(effort.trim()));
    }
    matches!(
        effort.trim().to_ascii_lowercase().as_str(),
        "low" | "medium" | "high"
    )
}

pub(super) fn extract_reasoning_effort_from_config(
    cfg: &Value,
    provider: Option<&str>,
) -> Option<String> {
    let provider_key = provider
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            cfg.get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    if let Some(po) = cfg.get("providerOptions").and_then(Value::as_object)
        && let Some(pid) = provider_key
        && let Some(sec) = po.get(pid).and_then(Value::as_object)
    {
        let from_provider = if pid == "google" {
            sec.get("thinkingConfig")
                .and_then(|tc| tc.get("thinkingLevel"))
                .and_then(Value::as_str)
                .or_else(|| sec.get("reasoningEffort").and_then(Value::as_str))
        } else if pid == "anthropic" {
            sec.get("effort")
                .and_then(Value::as_str)
                .or_else(|| sec.get("reasoningEffort").and_then(Value::as_str))
        } else {
            sec.get("reasoningEffort")
                .and_then(Value::as_str)
                .or_else(|| sec.get("effort").and_then(Value::as_str))
        };
        if let Some(val) = from_provider.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(val.to_string());
        }
    }
    cfg.get("reasoningEffort")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(super) fn build_reasoning_effort_config_patch(
    provider: &str,
    effort: &str,
) -> Map<String, Value> {
    let mut config = Map::new();
    let provider_section = if provider == "google" {
        if effort.trim().eq_ignore_ascii_case("dynamic")
            || effort.trim().eq_ignore_ascii_case("none")
        {
            json!({
                "thinkingConfig": {}
            })
        } else {
            json!({
                "thinkingConfig": {
                    "thinkingLevel": effort,
                }
            })
        }
    } else if provider == "anthropic" {
        json!({
            "effort": effort,
        })
    } else {
        json!({
            "reasoningEffort": effort,
        })
    };
    config.insert(
        "providerOptions".to_string(),
        json!({
            provider: provider_section,
        }),
    );
    config
}

pub(super) fn build_inherited_defaults_apply_params(
    ws: &WorkspaceRecord,
) -> Option<SessionDefaultsApplyParams> {
    let mut raw = ws.defaults.as_object().cloned().unwrap_or_default();
    for top in [
        "defaultProvider",
        "provider",
        "defaultModel",
        "model",
        "defaultEnableMcp",
        "enableMcp",
        "yolo",
    ] {
        raw.remove(top);
    }
    // Preserve explicit `null` on tool output overflow keys: `cowork-server` distinguishes
    // `toolOutputOverflowChars: null` (spillover disabled) from omission (leave unchanged).
    if raw.contains_key("defaultToolOutputOverflowChars") {
        raw.remove("toolOutputOverflowChars");
    }
    raw.retain(|k, v| {
        !v.is_null()
            || matches!(
                k.as_str(),
                "defaultToolOutputOverflowChars" | "toolOutputOverflowChars"
            )
    });
    if let Some(ref v) = ws.default_preferred_child_model {
        raw.entry("defaultPreferredChildModel".to_string())
            .or_insert_with(|| json!(v));
    }
    if let Some(ref v) = ws.default_child_model_routing_mode {
        raw.entry("defaultChildModelRoutingMode".to_string())
            .or_insert_with(|| json!(v));
    }
    if let Some(ref v) = ws.default_preferred_child_model_ref {
        raw.entry("defaultPreferredChildModelRef".to_string())
            .or_insert_with(|| json!(v));
    }
    if !ws.default_allowed_child_model_refs.is_empty() {
        raw.entry("defaultAllowedChildModelRefs".to_string())
            .or_insert_with(|| json!(ws.default_allowed_child_model_refs));
    }
    raw.entry("defaultBackupsEnabled".to_string())
        .or_insert_with(|| json!(ws.default_backups_enabled));
    if let Some(ref v) = ws.user_name {
        raw.entry("userName".to_string())
            .or_insert_with(|| json!(v));
    }
    if let Some(ref v) = ws.user_profile
        && !v.is_null()
    {
        raw.entry("userProfile".to_string())
            .or_insert_with(|| v.clone());
    }
    if let Some(ref v) = ws.provider_options
        && !v.is_null()
    {
        raw.entry("providerOptions".to_string())
            .or_insert_with(|| v.clone());
    }
    let mut config_map = build_session_defaults_config_map(&raw);
    if let Some(po_val) = config_map.get_mut("providerOptions") {
        if let Some(po_obj) = po_val.as_object_mut() {
            cowork_config::strip_provider_option_endpoints(po_obj);
            if po_obj.is_empty() {
                config_map.remove("providerOptions");
            }
        } else {
            config_map.remove("providerOptions");
        }
    }
    if let Some(tc_val) = config_map.get_mut("toolCalling") {
        if let Some(tc_obj) = tc_val.as_object_mut() {
            tc_obj.retain(|_, v| !v.is_null());
            if tc_obj.is_empty() {
                config_map.remove("toolCalling");
            }
        } else {
            config_map.remove("toolCalling");
        }
    }
    let (provider, model) = match (
        ws.default_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        ws.default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(p), Some(m)) => (Some(p.to_string()), Some(m.to_string())),
        _ => (None, None),
    };
    let config = (!config_map.is_empty()).then_some(config_map);
    Some(SessionDefaultsApplyParams {
        cwd: Some(ws.path.clone()),
        thread_id: None,
        provider,
        model,
        enable_mcp: Some(ws.default_enable_mcp),
        config,
    })
}

pub(super) fn build_session_defaults_config_map(raw: &Map<String, Value>) -> Map<String, Value> {
    let mut map = raw.clone();
    for spec in &CLEARABLE_DEFAULT_KEYS {
        for (desktop_key, server_key) in [
            (spec.desktop_key, spec.server_key),
            (spec.clear_desktop_key, spec.clear_server_key),
        ] {
            if let Some(val) = map.remove(desktop_key)
                && !map.contains_key(server_key)
            {
                map.insert(server_key.to_string(), val);
            }
        }
    }
    for (desktop_key, server_key) in [
        ("defaultPreferredChildModel", "preferredChildModel"),
        ("defaultChildModelRoutingMode", "childModelRoutingMode"),
        ("defaultPreferredChildModelRef", "preferredChildModelRef"),
        ("defaultAllowedChildModelRefs", "allowedChildModelRefs"),
        ("defaultBackupsEnabled", "backupsEnabled"),
        (
            "defaultWorkflowMaxConcurrentAgents",
            "workflowMaxConcurrentAgents",
        ),
        ("defaultAdvancedMemory", "advancedMemory"),
        ("advancedMemoryEnabled", "advancedMemory"),
        ("defaultSkillImprovementEnabled", "skillImprovementEnabled"),
        ("defaultSkillImprovementScope", "skillImprovementScope"),
        (
            "defaultSkillImprovementExcludedSkills",
            "skillImprovementExcludedSkills",
        ),
    ] {
        if let Some(val) = map.remove(desktop_key)
            && !map.contains_key(server_key)
        {
            map.insert(server_key.to_string(), val);
        }
    }
    for spec in &CLEARABLE_DEFAULT_KEYS {
        let null_provider_clear = spec.server_key == "providerOptions"
            && raw.get("providerOptions") == Some(&Value::Null);
        if should_clear_default(raw, spec) || null_provider_clear {
            map.remove(spec.server_key);
            map.insert(spec.clear_server_key.to_string(), json!(true));
        } else if map.contains_key(spec.server_key) {
            map.remove(spec.clear_server_key);
        }
    }
    for strip_if_null in [
        "reasoningEffort",
        "lmStudioEnabled",
        "workflowMaxConcurrentAgents",
    ] {
        if map.get(strip_if_null) == Some(&Value::Null) {
            map.remove(strip_if_null);
        }
    }
    map
}

fn parse_profile_model_provider(model_ref: &str) -> Option<String> {
    cowork_config::parse_child_model_ref(model_ref, None)
        .and_then(|(prov, _, _, explicit)| explicit.then(|| prov.as_str().to_string()))
}

pub(super) fn catalog_entry_to_subagent_profile(
    entry: &AgentProfileCatalogEntry,
) -> SubagentProfile {
    SubagentProfile {
        id: entry.profile.id.clone(),
        name: entry.profile.display_name.clone(),
        description: entry.profile.description.clone(),
        provider: entry
            .profile
            .model
            .as_deref()
            .and_then(parse_profile_model_provider),
        model: entry.profile.model.clone(),
        system_prompt: entry.profile.prompt.clone(),
        tool_preset: Some(entry.profile.base_role.clone()),
        allowed_tools: entry.profile.allowed_built_in_tools.clone(),
        denied_tools: Vec::new(),
        builtin: entry.built_in.unwrap_or(false),
        reasoning_effort: entry.profile.reasoning_effort.clone(),
        scope: Some(entry.scope.clone()),
    }
}

/// Joins failed submissions (oldest first) into the one the composer offers to retry. The
/// originals are kept in `merged_from` (an earlier join is flattened into its originals, and a
/// repeated client message id is kept once) so each can still be matched by its own id.
pub(super) fn merge_failed_submissions(
    failed: Vec<ComposerSubmissionState>,
) -> Option<ComposerSubmissionState> {
    let mut seen = HashSet::new();
    let mut parts: Vec<ComposerSubmissionState> = failed
        .into_iter()
        .flat_map(|sub| {
            if sub.merged_from.is_empty() {
                vec![sub]
            } else {
                sub.merged_from
            }
        })
        .filter(|sub| {
            sub.message
                .client_message_id
                .as_ref()
                .is_none_or(|cid| seen.insert(cid.clone()))
        })
        .collect();
    if parts.len() <= 1 {
        return parts.pop();
    }
    let status = parts.last()?.status.clone();
    let mut texts = Vec::with_capacity(parts.len());
    let mut message = PendingThreadMessage {
        client_message_id: Some(uuid::Uuid::new_v4().to_string()),
        ..PendingThreadMessage::default()
    };
    for sub in &parts {
        let text = sub.message.text.trim();
        if !text.is_empty() {
            texts.push(text.to_string());
        }
        message
            .attachments
            .extend(sub.message.attachments.iter().cloned());
        for reference in &sub.message.references {
            if !message.references.contains(reference) {
                message.references.push(reference.clone());
            }
        }
    }
    message.text = texts.join("\n\n");
    Some(ComposerSubmissionState {
        message,
        status,
        merged_from: parts,
    })
}

/// Fails the tracked steer a correlated `error` item names, wherever it is retained.
pub(super) fn reconcile_steer_error(
    rt: &mut ThreadRuntime,
    message: &str,
    steer_request_id: Option<&str>,
    client_message_id: Option<&str>,
) -> bool {
    let Some(sub) = rt.tracked_submissions_mut().find(|sub| {
        if !sub.status.is_unsettled() {
            return false;
        }
        let cid_match = client_message_id
            .is_some_and(|cid| sub.message.client_message_id.as_deref() == Some(cid));
        let sid_match = steer_request_id.is_some_and(|sid| {
            matches!(
                &sub.status,
                ComposerSubmissionStatus::AcceptedSteer {
                    steer_request_id: Some(existing)
                } if existing == sid
            )
        });
        cid_match || sid_match
    }) else {
        return false;
    };
    sub.status = ComposerSubmissionStatus::Failed(message.to_string());
    let failed_cid = sub.message.client_message_id.clone();
    if failed_cid.is_none()
        || rt
            .pending_steer
            .as_ref()
            .is_some_and(|s| Some(&s.client_message_id) == failed_cid.as_ref())
    {
        rt.pending_steer = None;
    }
    rt.settle_composer_submissions();
    true
}

pub(super) fn parse_plugin_summary(v: &Value) -> Option<PluginSummary> {
    let id = v.get("id").and_then(Value::as_str)?.to_string();
    let display_name = v
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(display_name.as_deref())
        .unwrap_or(&id)
        .to_string();
    let description = v
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let version = v.get("version").and_then(Value::as_str).map(str::to_string);
    let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let scope = v.get("scope").and_then(Value::as_str).map(str::to_string);
    let source = v
        .get("source")
        .or_else(|| v.get("discoveryKind"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let icon = v
        .get("icon")
        .or_else(|| v.get("interface").and_then(|i| i.get("icon")))
        .and_then(Value::as_str)
        .map(str::to_string);
    let update_available = v
        .get("updateAvailable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let error = v
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            v.get("warnings")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let skill_count = v
        .get("skillCount")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .or_else(|| v.get("skills").and_then(Value::as_array).map(Vec::len))
        .unwrap_or(0);
    let built_in_skill_count = v
        .get("skills")
        .and_then(Value::as_array)
        .map_or(0, |skills| {
            skills
                .iter()
                .filter(|skill| skill["replacedBy"].is_string())
                .count()
        });
    let mcp_count = v
        .get("mcpCount")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .or_else(|| v.get("mcpServers").and_then(Value::as_array).map(Vec::len))
        .unwrap_or(0);
    let subagent_count = v
        .get("subagentCount")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);
    Some(PluginSummary {
        id,
        name,
        display_name,
        description,
        version,
        enabled,
        scope,
        source,
        icon,
        update_available,
        error,
        skill_count,
        built_in_skill_count,
        mcp_count,
        subagent_count,
    })
}

pub(super) fn parse_provider_model_summary(v: &Value) -> Option<ProviderModelSummary> {
    let id = v.get("id").and_then(Value::as_str)?.to_string();
    let name = v
        .get("name")
        .or_else(|| v.get("displayName"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&id)
        .to_string();
    let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let custom = v.get("custom").and_then(Value::as_bool).unwrap_or_else(|| {
        v.get("origin").and_then(Value::as_str) == Some("custom")
            || v.pointer("/runtimeOptions/source").and_then(Value::as_str) == Some("custom")
    });
    let reasoning_efforts: Vec<String> = v
        .get("reasoningEfforts")
        .or_else(|| v.pointer("/reasoning/availableEfforts"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let default_reasoning_effort = v
        .get("defaultReasoningEffort")
        .or_else(|| v.pointer("/reasoning/defaultEffort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|d| {
            reasoning_efforts.is_empty()
                || reasoning_efforts.iter().any(|e| e.eq_ignore_ascii_case(d))
        })
        .map(str::to_string);
    let supports_reasoning = v
        .get("supportsReasoning")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            v.get("reasoning").is_some_and(|r| !r.is_null()) || !reasoning_efforts.is_empty()
        });
    let built_in_reasoning = v
        .get("builtInReasoning")
        .or_else(|| v.pointer("/runtimeOptions/reasoningSupported"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let compaction = v
        .pointer("/runtimeOptions/compaction")
        .or_else(|| v.get("compaction"))
        .and_then(Value::as_str)
        .and_then(cowork_config::ModelCompactionMode::parse)
        .unwrap_or_default();
    Some(ProviderModelSummary {
        id,
        name,
        enabled,
        custom,
        supports_reasoning,
        built_in_reasoning,
        reasoning_efforts,
        default_reasoning_effort,
        compaction,
    })
}

pub(super) fn parse_provider_summary(
    v: &Value,
    connected: &HashSet<&str>,
) -> Option<ProviderSummary> {
    let id = v.get("id").and_then(Value::as_str)?.to_string();
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_string();
    // `state: "ready"` only means the model list loaded; public catalogs (OpenCode Go/Zen)
    // report it without credentials, so connection comes from the server's `connected` list.
    let configured = v
        .get("configured")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| connected.contains(id.as_str()));
    let models = v
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(parse_provider_model_summary)
                .collect()
        })
        .unwrap_or_default();
    let config = v.get("config").cloned().unwrap_or_else(|| v.clone());
    let capabilities = v.get("capabilities").cloned().unwrap_or(Value::Null);
    Some(ProviderSummary {
        id,
        name,
        configured,
        models,
        config,
        capabilities,
    })
}

pub(super) fn parse_provider_status_summary(v: &Value) -> Option<ProviderStatusSummary> {
    let provider = v.get("provider").and_then(Value::as_str)?.to_string();
    let authorized = v.get("authorized").and_then(Value::as_bool);
    let verified = v.get("verified").and_then(Value::as_bool);
    let healthy = v
        .get("healthy")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| verified.unwrap_or(false) || authorized.unwrap_or(false));
    let connected = v
        .get("connected")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| authorized.unwrap_or(healthy));
    let auth_method = v
        .get("authMethod")
        .or_else(|| v.get("methodId"))
        .or_else(|| v.get("mode"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let detail = v
        .get("detail")
        .or_else(|| v.get("message"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let saved_api_key_masks: std::collections::BTreeMap<String, String> = v
        .get("savedApiKeyMasks")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, val)| val.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let saved_field_masks: std::collections::BTreeMap<String, String> = v
        .get("savedFieldMasks")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, val)| val.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let saved_api_key_mask = v
        .get("savedApiKeyMask")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            saved_api_key_masks
                .get("api_key")
                .or_else(|| saved_api_key_masks.get("apiKey"))
                .cloned()
        });
    let source = v.get("source").and_then(Value::as_str).map(str::to_string);
    let usage = v.get("usage").cloned();
    let rate_limits = v.get("rateLimits").cloned();
    Some(ProviderStatusSummary {
        provider,
        healthy,
        connected,
        auth_method,
        detail,
        saved_api_key_mask,
        saved_api_key_masks,
        saved_field_masks,
        source,
        usage,
        rate_limits,
    })
}

fn extract_mcp_transport_kind(v: &Value, config: &Value) -> String {
    fn from_val(val: &Value) -> Option<&str> {
        match val {
            Value::String(s) if !s.trim().is_empty() => Some(s.as_str()),
            Value::Object(obj) => obj
                .get("type")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty()),
            _ => None,
        }
    }
    v.get("transport")
        .and_then(from_val)
        .or_else(|| config.get("transport").and_then(from_val))
        .unwrap_or("stdio")
        .to_string()
}

pub(super) fn parse_mcp_server_summary(
    v: &Value,
    default_source: &str,
) -> Option<McpServerSummary> {
    let explicit_config = v.get("config").filter(|c| c.is_object()).cloned();
    let config = explicit_config.unwrap_or_else(|| v.clone());
    let name = v
        .get("name")
        .or_else(|| config.get("name"))
        .and_then(Value::as_str)?
        .to_string();
    let enabled = v
        .get("enabled")
        .or_else(|| config.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let transport = extract_mcp_transport_kind(v, &config);
    let source = v
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| Some(default_source.to_string()));
    let plugin_id = v
        .get("pluginId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let plugin_name = v
        .get("pluginName")
        .and_then(Value::as_str)
        .map(str::to_string);
    let plugin_display_name = v
        .get("pluginDisplayName")
        .and_then(Value::as_str)
        .map(str::to_string);
    let plugin_scope = v
        .get("pluginScope")
        .and_then(Value::as_str)
        .map(str::to_string);
    let auth_mode = v
        .get("authMode")
        .or_else(|| config.get("authMode"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let auth_state = v.get("authState").cloned();
    let auth_message = v
        .get("authMessage")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            auth_state
                .as_ref()
                .and_then(|s| s.get("message"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
        });
    let auth_status = v
        .get("authStatus")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| auth_mode.clone())
        .or_else(|| {
            auth_state
                .as_ref()
                .and_then(|s| s.get("status"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let status = v.get("status").and_then(Value::as_str).map(str::to_string);
    let error = v
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            if auth_mode.as_deref() == Some("error") {
                auth_message.clone()
            } else {
                None
            }
        });
    let inherited = v.get("inherited").and_then(Value::as_bool).unwrap_or(false);
    Some(McpServerSummary {
        name,
        enabled,
        transport,
        status,
        error,
        auth_status,
        source,
        plugin_id,
        plugin_name,
        plugin_display_name,
        plugin_scope,
        auth_mode,
        auth_message,
        auth_state,
        inherited,
        config,
    })
}

pub(super) fn parse_skill_summary(v: &Value) -> Option<SkillSummary> {
    let name = v.get("name").and_then(Value::as_str)?.to_string();
    let id = v.get("id").and_then(Value::as_str).map(str::to_string);
    let installation_id = v
        .get("installationId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let description = v
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let scope = v
        .get("scope")
        .or_else(|| v.get("origin").and_then(|o| o.get("scope")))
        .and_then(Value::as_str)
        .unwrap_or("workspace")
        .to_string();
    let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let source = v
        .get("source")
        .or_else(|| v.get("origin").and_then(|o| o.get("kind")))
        .and_then(Value::as_str)
        .map(str::to_string);
    let icon = v
        .get("icon")
        .or_else(|| v.get("interface").and_then(|i| i.get("icon")))
        .and_then(Value::as_str)
        .map(str::to_string);
    let version = v.get("version").and_then(Value::as_str).map(str::to_string);
    let update_available = v
        .get("updateAvailable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let error = v
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            v.get("diagnostics")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|d| d.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    Some(SkillSummary {
        id,
        name,
        description,
        scope,
        enabled,
        source,
        icon,
        version,
        update_available,
        error,
        installation_id,
    })
}

pub(super) fn parse_backup_summary(v: &Value) -> Option<BackupSummary> {
    let target_session_id = v
        .get("targetSessionId")
        .or_else(|| v.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| target_session_id.clone());
    let title = v.get("title").and_then(Value::as_str).map(str::to_string);
    let label = v
        .get("label")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            title
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| target_session_id.clone());
    let created_at = parse_timestamp_ms(v.get("createdAt"));
    let created_at_iso = v
        .get("createdAtIso")
        .or_else(|| v.get("createdAt"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let updated_at_iso = v
        .get("updatedAtIso")
        .or_else(|| v.get("updatedAt"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let closed_at_iso = v
        .get("closedAtIso")
        .or_else(|| v.get("closedAt"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let original_snapshot_bytes = v.get("originalSnapshotBytes").and_then(Value::as_u64);
    let checkpoint_bytes_total = v.get("checkpointBytesTotal").and_then(Value::as_u64);
    let total_bytes = v.get("totalBytes").and_then(Value::as_u64);
    let size_bytes = v
        .get("sizeBytes")
        .and_then(Value::as_u64)
        .or(total_bytes)
        .or(original_snapshot_bytes)
        .unwrap_or(0);
    let checkpoints = v
        .get("checkpoints")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|c| serde_json::from_value::<BackupCheckpointSummary>(c.clone()).ok())
                .collect()
        })
        .unwrap_or_default();

    Some(BackupSummary {
        id,
        label,
        created_at,
        size_bytes,
        target_session_id,
        title,
        provider: v
            .get("provider")
            .and_then(Value::as_str)
            .map(str::to_string),
        model: v.get("model").and_then(Value::as_str).map(str::to_string),
        lifecycle: v
            .get("lifecycle")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        status: v
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        working_directory: v
            .get("workingDirectory")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        backup_directory: v
            .get("backupDirectory")
            .and_then(Value::as_str)
            .map(str::to_string),
        original_snapshot_kind: v
            .get("originalSnapshotKind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        original_snapshot_bytes,
        checkpoint_bytes_total,
        total_bytes,
        checkpoints,
        created_at_iso,
        updated_at_iso,
        closed_at_iso,
        failure_reason: v
            .get("failureReason")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

pub(super) fn parse_backup_delta(v: &Value) -> Option<BackupDeltaView> {
    let target_session_id = v
        .get("targetSessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let checkpoint_id = v
        .get("checkpointId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let counts = v.get("counts");
    let count_field = |k: &str| {
        counts
            .and_then(|c| c.get(k))
            .and_then(Value::as_u64)
            .or_else(|| v.get(k).and_then(Value::as_u64))
            .unwrap_or(0) as usize
    };
    let files = v
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|f| serde_json::from_value::<BackupDeltaFileView>(f.clone()).ok())
                .collect()
        })
        .unwrap_or_default();

    Some(BackupDeltaView {
        target_session_id,
        checkpoint_id,
        baseline_label: v
            .get("baselineLabel")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        current_label: v
            .get("currentLabel")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        added: count_field("added"),
        modified: count_field("modified"),
        deleted: count_field("deleted"),
        files,
        truncated: v.get("truncated").and_then(Value::as_bool).unwrap_or(false),
    })
}

pub(super) fn parse_provider_auth_method_spec(v: &Value) -> Option<ProviderAuthMethodSpec> {
    if let Some(s) = v.as_str() {
        return (!s.is_empty()).then(|| ProviderAuthMethodSpec {
            id: s.to_string(),
            method_type: String::new(),
            label: None,
            fields: Vec::new(),
            oauth_mode: None,
        });
    }
    let id = v.get("id").and_then(Value::as_str)?.to_string();
    let method_type = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let label = v.get("label").and_then(Value::as_str).map(str::to_string);
    let fields = v
        .get("fields")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|f| {
                    f.get("id")
                        .or_else(|| f.get("key"))
                        .or_else(|| f.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| f.as_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let oauth_mode = v
        .get("oauthMode")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(ProviderAuthMethodSpec {
        id,
        method_type,
        label,
        fields,
        oauth_mode,
    })
}

pub(super) fn interaction_request_id(item: &ChatInteraction) -> &JsonRpcLiteId {
    match item {
        ChatInteraction::CommandApproval { request_id, .. }
        | ChatInteraction::FileChangeApproval { request_id, .. }
        | ChatInteraction::UserInput { request_id, .. } => request_id,
    }
}

pub(super) fn interaction_item_id(item: &ChatInteraction) -> &str {
    match item {
        ChatInteraction::CommandApproval { item_id, .. }
        | ChatInteraction::FileChangeApproval { item_id, .. }
        | ChatInteraction::UserInput { item_id, .. } => item_id.as_str(),
    }
}

pub(super) fn request_id_key(id: &JsonRpcLiteId) -> String {
    match id {
        JsonRpcLiteId::String(s) => s.clone(),
        JsonRpcLiteId::Number(n) => n.to_string(),
    }
}

pub(super) fn upsert_pending_interaction(
    interactions: &mut Vec<ChatInteraction>,
    incoming: ChatInteraction,
) {
    let incoming_id = interaction_request_id(&incoming);
    if let Some(existing) = interactions
        .iter_mut()
        .find(|item| interaction_request_id(item) == incoming_id)
    {
        *existing = incoming;
    } else {
        interactions.push(incoming);
    }
}

pub(super) fn parse_todo_items(items: &[Value]) -> Vec<TodoItemView> {
    items
        .iter()
        .enumerate()
        .filter_map(|(idx, v)| {
            let mut item: TodoItemView = serde_json::from_value(v.clone()).ok()?;
            if item.id.trim().is_empty() {
                item.id = format!("todo-{idx}");
            }
            Some(item)
        })
        .collect()
}

pub(super) fn reconcile_usage_budget_status(rt: &mut ThreadRuntime, usage_val: &Value) {
    let Some(budget) = usage_val
        .get("budgetStatus")
        .or_else(|| usage_val.get("budget"))
        .and_then(Value::as_object)
    else {
        return;
    };
    if let Some(warn_val) = budget.get("warnAtUsd") {
        rt.usage_warning_threshold = warn_val.as_f64();
    }
    if let Some(warn_triggered) = budget.get("warningTriggered").and_then(Value::as_bool) {
        rt.usage_warning_reached = warn_triggered;
    }
    if let Some(stop_val) = budget.get("stopAtUsd") {
        rt.usage_hard_cap = stop_val.as_f64();
    }
    if let Some(stop_triggered) = budget.get("stopTriggered").and_then(Value::as_bool) {
        rt.usage_hard_cap_reached = stop_triggered;
    }
}

pub(super) fn parse_timestamp_ms(val: Option<&Value>) -> i64 {
    match val {
        Some(v) if v.is_i64() => v.as_i64().unwrap_or(0),
        Some(v) if v.is_string() => v
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(0),
        _ => 0,
    }
}

fn normalize_agent_status(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "errored" | "error" | "failed" => "failed".to_string(),
        "cancelled" | "canceled" | "interrupted" => "cancelled".to_string(),
        "completed" | "done" => "completed".to_string(),
        "closed" => "closed".to_string(),
        "running" => "running".to_string(),
        "pending_init" => "pending_init".to_string(),
        other => other.to_string(),
    }
}

fn format_agent_usage_label(val: &Value) -> Option<String> {
    if val.is_null() {
        return None;
    }
    let summary = parse_usage_summary(val);
    let total_tokens = summary.input_tokens.saturating_add(summary.output_tokens);
    // An unpriced estimate is left out of the label rather than shown as `$0`.
    let cost = summary.estimated_cost_usd.unwrap_or(0.0);
    if total_tokens == 0 && cost <= 0.0 {
        return None;
    }
    let mut parts = Vec::new();
    if total_tokens > 0 {
        let tok = if total_tokens >= 1_000_000 {
            format!("{:.1}M tok", total_tokens as f64 / 1_000_000.0)
        } else if total_tokens >= 1_000 {
            format!("{:.1}k tok", total_tokens as f64 / 1_000.0)
        } else {
            format!("{total_tokens} tok")
        };
        parts.push(tok);
    }
    if cost > 0.0 {
        let cost_str = if cost < 0.01 {
            format!("${cost:.4}")
        } else {
            format!("${cost:.2}")
        };
        parts.push(cost_str);
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(super) fn parse_thread_agent_summary(
    val: &Value,
    default_status: &str,
    fallback_now_ms: Option<i64>,
) -> Option<ThreadAgentSummary> {
    let agent_id = val
        .get("agentId")
        .or_else(|| val.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let non_empty_str = |key: &str| {
        val.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    let nickname = non_empty_str("nickname");
    let title = non_empty_str("title");
    let role = non_empty_str("role");
    let name = non_empty_str("name")
        .or_else(|| nickname.clone())
        .or_else(|| title.clone())
        .or_else(|| role.clone())
        .unwrap_or_else(|| agent_id.clone());

    let lifecycle_closed = val
        .get("lifecycleState")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("closed"));
    let busy = val.get("busy").and_then(Value::as_bool);
    let status = if lifecycle_closed {
        "closed".to_string()
    } else if let Some(exec) = val
        .get("executionState")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        normalize_agent_status(exec)
    } else if let Some(raw_status) = val
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        normalize_agent_status(raw_status)
    } else if busy == Some(true) {
        "running".to_string()
    } else if busy == Some(false) {
        "completed".to_string()
    } else {
        normalize_agent_status(default_status)
    };

    let is_terminal = matches!(
        status.as_str(),
        "closed" | "completed" | "failed" | "cancelled"
    );

    let parse_opt_ts = |key: &str| {
        let ms = parse_timestamp_ms(val.get(key));
        (ms > 0).then_some(ms)
    };
    let started_at = parse_opt_ts("startedAt")
        .or_else(|| parse_opt_ts("createdAt"))
        .or(fallback_now_ms);
    let completed_at = if is_terminal {
        parse_opt_ts("completedAt")
            .or_else(|| parse_opt_ts("updatedAt"))
            .or(fallback_now_ms)
    } else {
        None
    };

    let model = non_empty_str("effectiveModel")
        .or_else(|| non_empty_str("model"))
        .or_else(|| non_empty_str("requestedModel"));
    let usage_label = non_empty_str("usageLabel").or_else(|| {
        val.get("sessionUsage")
            .or_else(|| val.get("lastTurnUsage"))
            .and_then(format_agent_usage_label)
    });
    let error = val
        .get("error")
        .and_then(|e| {
            e.as_str()
                .or_else(|| e.get("message").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Some(ThreadAgentSummary {
        agent_id,
        name,
        nickname,
        title,
        role,
        depth: val.get("depth").and_then(Value::as_u64).unwrap_or(0) as u32,
        status,
        model,
        usage_label,
        started_at,
        completed_at,
        error,
    })
}

pub(super) fn upsert_thread_agent(
    agents: &mut Vec<ThreadAgentSummary>,
    incoming: ThreadAgentSummary,
) {
    if let Some(existing) = agents.iter_mut().find(|a| a.agent_id == incoming.agent_id) {
        if incoming.name != incoming.agent_id || existing.name == existing.agent_id {
            existing.name = incoming.name;
        }
        if incoming.nickname.is_some() {
            existing.nickname = incoming.nickname;
        }
        if incoming.title.is_some() {
            existing.title = incoming.title;
        }
        if incoming.role.is_some() {
            existing.role = incoming.role;
        }
        if incoming.depth > 0 {
            existing.depth = incoming.depth;
        }
        existing.status = incoming.status;
        if incoming.model.is_some() {
            existing.model = incoming.model;
        }
        if incoming.usage_label.is_some() {
            existing.usage_label = incoming.usage_label;
        }
        if existing.started_at.is_none() {
            existing.started_at = incoming.started_at;
        }
        existing.completed_at = incoming.completed_at;
        if incoming.error.is_some() || existing.status != "failed" {
            existing.error = incoming.error;
        }
    } else {
        agents.push(incoming);
    }
}

pub(super) fn extract_thread_running_status(payload: &Value) -> Option<bool> {
    let status_type = payload
        .get("thread")
        .and_then(|t| t.get("status"))
        .and_then(|s| s.get("type").or(Some(s)))
        .and_then(Value::as_str)
        .or_else(|| {
            payload
                .get("coworkSnapshot")
                .and_then(|snap| snap.get("status"))
                .and_then(|s| s.get("type").or(Some(s)))
                .and_then(Value::as_str)
        })?;
    match status_type {
        "running" => Some(true),
        "loaded" | "notLoaded" | "idle" | "systemError" => Some(false),
        _ => None,
    }
}

pub(super) fn reconcile_thread_running_status(rt: &mut ThreadRuntime, payload: &Value) {
    let Some(is_running) = extract_thread_running_status(payload) else {
        return;
    };
    rt.streaming = is_running;
    if is_running {
        if rt.active_turn_id.is_none() {
            rt.active_turn_id = payload
                .get("thread")
                .and_then(|t| t.get("activeTurnId"))
                .or_else(|| {
                    payload
                        .get("coworkSnapshot")
                        .and_then(|s| s.get("activeTurnId"))
                })
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
    } else {
        rt.active_turn_id = None;
    }
}

pub(super) fn parse_snapshot_feed_item(v: &Value) -> Option<FeedItem> {
    if let Ok(item) = serde_json::from_value::<FeedItem>(v.clone()) {
        return Some(item);
    }
    let id = v.get("id").and_then(Value::as_str)?.to_string();
    let ts = parse_timestamp_ms(v.get("ts").or_else(|| v.get("timestampMs")));
    match v.get("kind").and_then(Value::as_str)? {
        "user" | "assistant" | "system" | "message" => {
            let role_str = v
                .get("role")
                .or_else(|| v.get("kind"))
                .and_then(Value::as_str)
                .unwrap_or("assistant");
            let role = match role_str {
                "user" => FeedMessageRole::User,
                "system" => FeedMessageRole::System,
                _ => FeedMessageRole::Assistant,
            };
            Some(FeedItem::Message {
                id,
                role,
                content: v
                    .get("content")
                    .or_else(|| v.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                client_message_id: v
                    .get("clientMessageId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                attachments: Vec::new(),
                references: Vec::new(),
                citations: parse_citations_from_item(v),
                streaming: false,
                timestamp_ms: ts,
            })
        }
        "thinking" | "reasoning" => Some(FeedItem::Reasoning {
            id,
            content: v
                .get("text")
                .or_else(|| v.get("content"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            mode: v
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("reasoning")
                .to_string(),
            streaming: false,
            timestamp_ms: ts,
        }),
        "tool" => {
            let status = parse_tool_status_from_item(v).unwrap_or(ToolRunStatus::Completed);
            let output = v.get("output").or_else(|| v.get("result")).cloned();
            let error = v
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    (status == ToolRunStatus::Failed)
                        .then(|| {
                            output.as_ref().and_then(|out| {
                                out.as_str().map(str::to_string).or_else(|| {
                                    out.get("error").and_then(Value::as_str).map(str::to_string)
                                })
                            })
                        })
                        .flatten()
                });
            let diff = v
                .get("diff")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    output
                        .as_ref()
                        .and_then(|out| out.get("diff"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                });
            let output_truncated = v
                .get("outputTruncated")
                .and_then(Value::as_bool)
                .or_else(|| {
                    output
                        .as_ref()
                        .and_then(|out| out.get("outputTruncated"))
                        .and_then(Value::as_bool)
                })
                .unwrap_or(false);
            Some(FeedItem::Tool {
                id,
                tool_name: v
                    .get("tool")
                    .or_else(|| v.get("toolName"))
                    .or_else(|| v.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string(),
                title: v
                    .get("title")
                    .or_else(|| output.as_ref().and_then(|out| out.get("title")))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                call_id: v.get("callId").and_then(Value::as_str).map(str::to_string),
                status,
                input: extract_tool_input(v).unwrap_or(Value::Null),
                output,
                error,
                diff,
                streaming: matches!(status, ToolRunStatus::Running),
                timestamp_ms: ts,
                completed_at_ms: v.get("completedAt").map(|c| parse_timestamp_ms(Some(c))),
                output_truncated,
            })
        }
        "error" => Some(FeedItem::Error {
            id,
            message: v
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Error")
                .to_string(),
            code: v.get("code").and_then(Value::as_str).map(str::to_string),
            timestamp_ms: ts,
        }),
        _ => None,
    }
}

/// Applies `Action::Shell(ShellAction::DismissToast(...))` when triggered from a `rune_kit::Toast`.
pub fn dismiss_toast(state: &mut AppState, key: String) {
    state.dispatch(Action::Shell(ShellAction::DismissToast(key)));
}

pub(super) fn parse_citation_entry(
    v: &Value,
    require_citation_annotation: bool,
) -> Option<CitationSource> {
    let source = if let Some(nested) = v.get("url_citation").and_then(Value::as_object) {
        Some(nested)
    } else if !require_citation_annotation
        || v.get("type").and_then(Value::as_str) == Some("url_citation")
    {
        v.as_object()
    } else {
        None
    }?;
    let url = source
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let pick_str = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|key| {
            source
                .get(*key)
                .or_else(|| v.get(*key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
    };
    Some(CitationSource {
        label: pick_str(&["label"]),
        title: pick_str(&["title"]),
        url,
        domain: pick_str(&["domain"]),
        snippet: pick_str(&["snippet", "cited_text", "citedText"]),
        reference_id: pick_str(&["referenceId", "reference_id"]),
    })
}

pub(super) fn push_dedup_citation(out: &mut Vec<CitationSource>, next: CitationSource) {
    if let Some(existing) = out.iter_mut().find(|c| c.url == next.url) {
        if existing.label.is_none() {
            existing.label = next.label;
        }
        if existing.title.is_none() {
            existing.title = next.title;
        }
        if existing.domain.is_none() {
            existing.domain = next.domain;
        }
        if existing.snippet.is_none() {
            existing.snippet = next.snippet;
        }
        if existing.reference_id.is_none() {
            existing.reference_id = next.reference_id;
        }
    } else {
        out.push(next);
    }
}

pub(super) fn parse_citations_from_item(item: &Value) -> Vec<CitationSource> {
    let mut out = Vec::new();
    if let Some(arr) = item.get("citations").and_then(Value::as_array) {
        for v in arr {
            if let Some(cit) = parse_citation_entry(v, false) {
                push_dedup_citation(&mut out, cit);
            }
        }
    }
    if let Some(arr) = item.get("annotations").and_then(Value::as_array) {
        for v in arr {
            if let Some(cit) = parse_citation_entry(v, true) {
                push_dedup_citation(&mut out, cit);
            }
        }
    }
    out
}

pub(super) fn mime_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("csv") => "text/csv",
        Some("md") | Some("markdown") => "text/markdown",
        Some("json") => "application/json",
        Some("txt") | Some("rs") | Some("ts") | Some("tsx") | Some("py") => "text/plain",
        _ => "application/octet-stream",
    }
}

pub(crate) fn probe_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG IHDR width/height at offsets 16..24.
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((w, h));
    }
    // GIF logical screen width/height at offsets 6..10.
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some((w, h));
    }
    None
}
