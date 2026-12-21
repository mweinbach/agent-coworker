use super::*;

impl AppState {
    fn is_effective_memory_workspace(&self, workspace_id: &str) -> bool {
        if let Some(id) = self.resolve_management_workspace_id() {
            return id == workspace_id;
        }
        self.is_active_or_sole_workspace(workspace_id)
    }

    fn memory_entries_from_scoped(scoped: &[ScopedMemoryEntry]) -> Vec<MemoryEntry> {
        scoped
            .iter()
            .map(|m| MemoryEntry {
                key: m.id.clone(),
                content: m.content.clone(),
                updated_at: m.updated_at_ms,
            })
            .collect()
    }

    pub fn scoped_memories_for_workspace(&self, workspace_id: &str) -> Vec<ScopedMemoryEntry> {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.memories_loaded
        {
            return rt.scoped_memories.clone();
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.memories_loaded)
            && self.is_effective_memory_workspace(workspace_id)
        {
            if !self.scoped_memories.is_empty() {
                return self.scoped_memories.clone();
            }
            return self
                .memory_entries
                .iter()
                .map(|entry| ScopedMemoryEntry {
                    id: entry.key.clone(),
                    scope: "workspace".to_string(),
                    content: entry.content.clone(),
                    created_at: None,
                    updated_at: None,
                    updated_at_ms: entry.updated_at,
                })
                .collect();
        }
        Vec::new()
    }

    pub fn advanced_memories_for_workspace(&self, workspace_id: &str) -> &[Value] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.advanced_memories_loaded
        {
            return &rt.advanced_memories;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.advanced_memories_loaded)
            && self.is_effective_memory_workspace(workspace_id)
        {
            return &self.advanced_memories;
        }
        &[]
    }

    pub(super) fn sync_active_workspace_memories(&mut self) {
        self.settings_ui.memory_dialog_open = false;
        self.settings_ui.memory_editing_key = None;
        self.settings_ui.memory_delete_confirm = None;
        self.settings_ui.memory_delete_confirm_key = None;
        self.settings_ui.expanded_memory_keys.clear();
        self.settings_ui.advanced_memory_dialog_open = false;
        self.settings_ui.advanced_memory_editing_slug = None;
        self.settings_ui.advanced_memory_delete_confirm_slug = None;
        self.settings_ui.expanded_advanced_memory_slugs.clear();
        self.settings_ui.skill_restore_confirm_name = None;

        let target_ws_id = self
            .resolve_management_workspace_id()
            .map(str::to_string)
            .or_else(|| self.active_workspace_id.clone());
        if let Some(ws_id) = target_ws_id.as_deref()
            && let Some(rt) = self.workspace_runtime_by_id.get(ws_id)
        {
            if rt.memories_loaded {
                self.scoped_memories = rt.scoped_memories.clone();
                self.memory_entries = rt.memory_entries.clone();
            } else {
                self.scoped_memories.clear();
                self.memory_entries.clear();
            }
            if rt.advanced_memories_loaded {
                self.advanced_memories = rt.advanced_memories.clone();
            } else {
                self.advanced_memories.clear();
            }
        } else {
            self.scoped_memories.clear();
            self.memory_entries.clear();
            self.advanced_memories.clear();
        }
    }

    pub(super) fn refresh_workspace_memories(&mut self, workspace_id: &str) {
        if !self.is_workspace_ws_connected(workspace_id) {
            return;
        }
        let cwd = self.workspace_path(workspace_id);
        let _ = self.send_ws_typed(
            workspace_id,
            "cowork/memory/list",
            &MemoryListParams {
                cwd: cwd.clone(),
                scope: None,
            },
            true,
        );
        let _ = self.send_ws_typed(
            workspace_id,
            "cowork/memory/advanced/list",
            &MemoryAdvancedListParams { cwd },
            true,
        );
    }

    pub(super) fn refresh_active_workspace_memories(&mut self) {
        let Some(ws_id) = self.resolve_management_workspace_id().map(str::to_string) else {
            return;
        };
        self.refresh_workspace_memories(&ws_id);
    }

    pub(super) fn apply_memory_list_event(&mut self, workspace_id: &str, evt: &Value) {
        let Some(arr) = evt
            .get("memories")
            .or_else(|| evt.get("entries"))
            .and_then(Value::as_array)
        else {
            return;
        };
        let parsed: Vec<ScopedMemoryEntry> =
            arr.iter().filter_map(parse_scoped_memory_entry).collect();
        let scoped_only = (evt.get("entry").is_none() && evt.get("deleted").is_none())
            .then(|| {
                evt.get("scope")
                    .and_then(Value::as_str)
                    .filter(|s| *s == "user" || *s == "workspace")
            })
            .flatten();
        let (scoped, entries) = {
            let rt = self
                .workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default();
            if let Some(target_scope) = scoped_only {
                rt.scoped_memories.retain(|m| m.scope != target_scope);
                rt.scoped_memories.extend(parsed);
            } else {
                rt.scoped_memories = parsed;
            }
            rt.memory_entries = Self::memory_entries_from_scoped(&rt.scoped_memories);
            rt.memories_loaded = true;
            (rt.scoped_memories.clone(), rt.memory_entries.clone())
        };
        if self.is_effective_memory_workspace(workspace_id) {
            self.scoped_memories = scoped;
            self.memory_entries = entries;
        }
    }

    pub(super) fn memory_generation_notice(
        &mut self,
        workspace_id: &str,
        tone: NotificationTone,
        title: &str,
        description: &str,
    ) {
        self.dispatch(Action::Shell(ShellAction::PushToast {
            key: format!("memory-generation-{workspace_id}"),
            title: title.into(),
            description: Some(description.into()),
            tone,
        }));
    }

    pub(crate) fn can_generate_memory_for_thread(&self, thread: &ThreadRecord) -> bool {
        // A freshly sent message can precede the next thread/list snapshot.
        thread.is_standard_chat()
            && !thread.draft
            && (thread.message_count > 0
                || thread
                    .preview
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                || self.thread_runtime_by_id.get(&thread.id).is_some_and(|rt| {
                    rt.feed.iter().any(|item| {
                        matches!(
                            item,
                            FeedItem::Message {
                                role: FeedMessageRole::User | FeedMessageRole::Assistant,
                                ..
                            }
                        )
                    })
                }))
    }

    pub(crate) fn generate_memory_for_thread(&mut self, thread_id: &str) {
        let Some(thread) = self
            .threads
            .iter()
            .find(|t| t.id == thread_id && self.can_generate_memory_for_thread(t))
        else {
            return;
        };
        // A display-only move to another sidebar project never changes the
        // execution workspace or memory folder of the original conversation.
        let workspace_id = thread.workspace_id.clone();
        if self.pending_memory_generation.contains_key(&workspace_id) {
            return;
        }
        let Some(workspace) = self
            .workspaces
            .iter()
            .find(|w| w.id == workspace_id && !w.archived)
        else {
            return;
        };
        // The server intentionally treats disabled advanced memory as a no-op.
        // Explain how to enable it without changing the user's settings.
        if !crate::views::settings::memory::is_advanced_memory_enabled(workspace) {
            self.memory_generation_notice(
                &workspace_id,
                NotificationTone::Info,
                "Advanced memory is off",
                "Enable advanced memory in Profile & Memory for this workspace first.",
            );
            return;
        }
        self.pending_memory_generation
            .insert(workspace_id.clone(), (thread_id.into(), None));
        self.memory_generation_notice(
            &workspace_id,
            NotificationTone::Info,
            "Generating memory",
            "Reviewing the selected conversation.",
        );
        if self.is_workspace_ws_connected(&workspace_id) {
            self.flush_memory_generation(&workspace_id);
        } else {
            self.ensure_workspace_server_started(&workspace_id);
        }
    }

    pub(super) fn fail_pending_memory_generation(&mut self, workspace_id: &str, reason: &str) {
        if self
            .pending_memory_generation
            .remove(workspace_id)
            .is_some()
        {
            self.memory_generation_notice(
                workspace_id,
                NotificationTone::Error,
                "Could not generate memory",
                reason,
            );
        }
    }

    pub(super) fn flush_memory_generation(&mut self, workspace_id: &str) {
        let Some((thread_id, None)) = self.pending_memory_generation.get(workspace_id) else {
            return;
        };
        // Generation can otherwise be silently skipped while an enable or model
        // change is still in flight. The final defaults acknowledgment flushes it.
        if self
            .pending_defaults_apply_by_workspace
            .contains_key(workspace_id)
        {
            return;
        }
        let Some(workspace) = self
            .workspaces
            .iter()
            .find(|w| w.id == workspace_id && !w.archived)
        else {
            self.pending_memory_generation.remove(workspace_id);
            return;
        };
        if !self.threads.iter().any(|t| {
            t.id == *thread_id
                && t.workspace_id == workspace_id
                && self.can_generate_memory_for_thread(t)
        }) || !crate::views::settings::memory::is_advanced_memory_enabled(workspace)
        {
            self.pending_memory_generation.remove(workspace_id);
            self.memory_generation_notice(
                workspace_id,
                NotificationTone::Warning,
                "Memory generation canceled",
                "Check the conversation and this workspace’s memory settings.",
            );
            return;
        }
        let params = MemoryAdvancedGenerateParams {
            cwd: Some(workspace.path.clone()),
            thread_id: thread_id.clone(),
        };
        // Never retry a possibly completed model request automatically.
        let request_id = self.send_ws_typed_with_timeout(
            workspace_id,
            "cowork/memory/advanced/generate",
            &params,
            Some(180_000),
            false,
        );
        if let Some(request_id) = request_id {
            self.pending_memory_generation
                .insert(workspace_id.into(), (params.thread_id, Some(request_id)));
        } else {
            self.pending_memory_generation.remove(workspace_id);
            self.memory_generation_notice(
                workspace_id,
                NotificationTone::Error,
                "Could not generate memory",
                "Unable to prepare the request.",
            );
        }
    }

    pub(super) fn apply_advanced_memory_list_event(&mut self, workspace_id: &str, evt: &Value) {
        let Some(entries) = evt
            .get("memories")
            .or_else(|| evt.get("entries"))
            .and_then(Value::as_array)
        else {
            return;
        };
        let cloned = entries.clone();
        {
            let rt = self
                .workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default();
            rt.advanced_memories = cloned.clone();
            rt.advanced_memories_loaded = true;
        }
        if self.is_effective_memory_workspace(workspace_id) {
            self.advanced_memories = cloned;
        }
    }

    pub(super) fn apply_plugins_catalog_event(&mut self, workspace_id: &str, evt: &Value) {
        let catalog = evt.get("catalog");
        let sync_active = self.is_active_or_sole_workspace(workspace_id);
        let seed_available = (!self
            .workspace_runtime_by_id
            .get(workspace_id)
            .is_some_and(|rt| rt.plugins_loaded)
            && sync_active
            && !self.available_plugins.is_empty())
        .then(|| self.available_plugins.clone());
        let (plugins, installed_entries, available_plugins, warnings) = {
            let rt = self
                .workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default();
            if rt.available_plugins.is_empty()
                && let Some(seeded) = seed_available
            {
                rt.available_plugins = seeded;
            }
            rt.plugins_loaded = true;
            if let Some(arr) = evt
                .get("plugins")
                .or_else(|| {
                    catalog.and_then(|c| c.get("plugins").or_else(|| c.get("installedPlugins")))
                })
                .and_then(Value::as_array)
            {
                rt.installed_plugin_entries = arr.clone();
                rt.plugins = arr.iter().filter_map(parse_plugin_summary).collect();
            }
            let available_partial =
                evt.get("availablePluginsPartial").and_then(Value::as_bool) == Some(true);
            if let Some(avail) = catalog
                .and_then(|c| c.get("availablePlugins"))
                .or_else(|| evt.get("availablePlugins"))
                .and_then(Value::as_array)
            {
                if available_partial && avail.is_empty() && !rt.available_plugins.is_empty() {
                    let installed_ids: HashSet<&str> =
                        rt.plugins.iter().map(|p| p.id.as_str()).collect();
                    rt.available_plugins.retain(|p| {
                        p.get("id")
                            .and_then(Value::as_str)
                            .is_none_or(|id| !installed_ids.contains(id))
                    });
                } else {
                    rt.available_plugins = avail.clone();
                }
            }
            if let Some(warnings) = catalog
                .and_then(|c| c.get("warnings"))
                .or_else(|| evt.get("warnings"))
                .and_then(Value::as_array)
            {
                rt.plugin_catalog_warnings = warnings
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
            }
            (
                rt.plugins.clone(),
                rt.installed_plugin_entries.clone(),
                rt.available_plugins.clone(),
                rt.plugin_catalog_warnings.clone(),
            )
        };
        if sync_active {
            self.plugins = plugins;
            self.installed_plugin_entries = installed_entries;
            self.available_plugins = available_plugins;
            self.plugin_catalog_warnings = warnings;
        }
        self.bump_skills_rev();
    }

    pub(super) fn apply_skills_catalog_event(&mut self, workspace_id: &str, evt: &Value) {
        let catalog = evt.get("catalog").unwrap_or(evt);
        let sync_active = self.is_active_or_sole_workspace(workspace_id);
        let seed_available = (!self
            .workspace_runtime_by_id
            .get(workspace_id)
            .is_some_and(|rt| rt.skills_loaded)
            && sync_active
            && !self.available_skills.is_empty())
        .then(|| self.available_skills.clone());
        let (scopes, installations, available, effective, skills) = {
            let rt = self
                .workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default();
            if rt.available_skills.is_empty()
                && let Some(seeded) = seed_available
            {
                rt.available_skills = seeded;
            }
            rt.skills_loaded = true;
            if let Some(scopes) = catalog.get("scopes").and_then(Value::as_array) {
                rt.skill_scopes = scopes.clone();
            }
            if let Some(installations) = catalog.get("installations").and_then(Value::as_array) {
                rt.skill_installations = installations.clone();
            }
            let available_partial =
                evt.get("availableSkillsPartial").and_then(Value::as_bool) == Some(true);
            if let Some(avail) = catalog.get("availableSkills").and_then(Value::as_array) {
                if available_partial && avail.is_empty() && !rt.available_skills.is_empty() {
                    let installed_names: HashSet<&str> = rt
                        .skill_installations
                        .iter()
                        .filter_map(|s| s.get("name").and_then(Value::as_str))
                        .collect();
                    rt.available_skills.retain(|s| {
                        s.get("name")
                            .and_then(Value::as_str)
                            .is_none_or(|name| !installed_names.contains(name))
                    });
                } else {
                    rt.available_skills = avail.clone();
                }
            }
            if let Some(effective) = catalog.get("effectiveSkills").and_then(Value::as_array) {
                rt.effective_skills = effective.clone();
                rt.skills = effective.iter().filter_map(parse_skill_summary).collect();
            } else if let Some(installations) =
                catalog.get("installations").and_then(Value::as_array)
                && rt.skills.is_empty()
            {
                rt.skills = installations
                    .iter()
                    .filter_map(parse_skill_summary)
                    .collect();
            }
            (
                rt.skill_scopes.clone(),
                rt.skill_installations.clone(),
                rt.available_skills.clone(),
                rt.effective_skills.clone(),
                rt.skills.clone(),
            )
        };
        if sync_active {
            self.skill_scopes = scopes;
            self.skill_installations = installations;
            self.available_skills = available;
            self.effective_skills = effective;
            self.skills = skills;
        }
        self.bump_skills_rev();
    }

    pub(super) fn bootstrap_active_workspace_tool_access(&mut self) {
        let Some(ws_id) = self.active_workspace_id.clone() else {
            return;
        };
        let is_running = self
            .workspace_runtime_by_id
            .get(&ws_id)
            .is_some_and(|rt| matches!(rt.server_state, ServerLifecycleState::Running { .. }))
            || self
                .workspace_socket_by_id
                .get(&ws_id)
                .is_some_and(|s| !matches!(s, WsConnectionState::Disconnected));
        if !is_running {
            return;
        }
        self.bootstrap_tool_access_catalogs(&ws_id);
    }

    pub(super) fn bootstrap_tool_access_catalogs(&mut self, workspace_id: &str) {
        let cwd = self.workspace_path(workspace_id);
        let params = json!({ "cwd": cwd });
        for method in [
            "cowork/plugins/catalog/read",
            "cowork/skills/catalog/read",
            "cowork/marketplaces/read",
            "cowork/mcp/servers/read",
        ] {
            let _ = self.send_ws_request(workspace_id, method, params.clone(), true);
        }
    }

    pub fn mcp_servers_for_workspace(&self, workspace_id: &str) -> &[McpServerSummary] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.mcp_servers_loaded
        {
            return &rt.mcp_servers;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.mcp_servers_loaded)
            && (self.active_workspace_id.as_deref() == Some(workspace_id)
                || self.active_workspace_id.is_none())
        {
            return &self.mcp_servers;
        }
        &[]
    }

    fn is_active_or_sole_workspace(&self, workspace_id: &str) -> bool {
        self.active_workspace_id.as_deref() == Some(workspace_id)
            || self.active_workspace_id.is_none()
    }

    pub(super) fn clear_manage_models_state(&mut self) {
        self.settings_ui.manage_models_provider_id = None;
        self.settings_ui.manage_models_workspace_id = None;
        self.settings_ui.manage_models_for = None;
        self.settings_ui.manage_models_context_menu = None;
        self.settings_ui.models_search_edit = TextEdit::new("");
        self.settings_ui.custom_model_id_edit = TextEdit::new("");
        self.settings_ui.custom_model_name_edit = TextEdit::new("");
    }

    pub(super) fn clear_mcp_auth_drafts(&mut self) {
        self.settings_ui.mcp_api_key_edits.clear();
        self.settings_ui.mcp_oauth_entry_key = None;
        self.settings_ui.mcp_oauth_code_edit = TextEdit::new("");
        self.settings_ui.provider_config_field_edits.clear();
        self.settings_ui.api_key_revealed = false;
        self.settings_ui.tool_key_exa_edit = TextEdit::new("");
        self.settings_ui.tool_key_parallel_edit = TextEdit::new("");
        self.settings_ui.tool_key_perplexity_edit = TextEdit::new("");
        self.settings_ui.skill_restore_confirm_name = None;
        let current_ws = self
            .resolve_management_workspace_id()
            .or(self.active_workspace_id.as_deref());
        if self
            .settings_ui
            .manage_models_workspace_id
            .as_deref()
            .is_some_and(|pinned| current_ws != Some(pinned))
        {
            self.clear_manage_models_state();
        }
    }

    pub(super) fn sync_active_workspace_mcp_servers(&mut self) {
        if let Some(ws_id) = self.active_workspace_id.as_deref() {
            self.mcp_servers = self
                .workspace_runtime_by_id
                .get(ws_id)
                .filter(|rt| rt.mcp_servers_loaded)
                .map(|rt| rt.mcp_servers.clone())
                .unwrap_or_default();
        } else {
            self.mcp_servers.clear();
        }
    }

    pub fn plugins_for_workspace(&self, workspace_id: &str) -> &[PluginSummary] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.plugins_loaded
        {
            return &rt.plugins;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.plugins_loaded)
            && self.is_active_or_sole_workspace(workspace_id)
        {
            return &self.plugins;
        }
        &[]
    }

    pub fn available_plugins_for_workspace(&self, workspace_id: &str) -> &[Value] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.plugins_loaded
        {
            return &rt.available_plugins;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.plugins_loaded)
            && self.is_active_or_sole_workspace(workspace_id)
        {
            return &self.available_plugins;
        }
        &[]
    }

    pub fn plugin_catalog_warnings_for_workspace(&self, workspace_id: &str) -> &[String] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.plugins_loaded
        {
            return &rt.plugin_catalog_warnings;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.plugins_loaded)
            && self.is_active_or_sole_workspace(workspace_id)
        {
            return &self.plugin_catalog_warnings;
        }
        &[]
    }

    pub(super) fn sync_active_workspace_plugins(&mut self) {
        self.settings_ui.selected_plugin_id = None;
        self.settings_ui.selected_plugin_scope = None;
        self.settings_ui.plugin_delete_confirm_scoped = None;
        if let Some(ws_id) = self.active_workspace_id.as_deref() {
            if let Some(rt) = self
                .workspace_runtime_by_id
                .get(ws_id)
                .filter(|rt| rt.plugins_loaded)
            {
                self.plugins = rt.plugins.clone();
                self.installed_plugin_entries = rt.installed_plugin_entries.clone();
                self.available_plugins = rt.available_plugins.clone();
                self.plugin_catalog_warnings = rt.plugin_catalog_warnings.clone();
            } else {
                self.plugins.clear();
                self.installed_plugin_entries.clear();
                self.available_plugins.clear();
                self.plugin_catalog_warnings.clear();
            }
        } else {
            self.plugins.clear();
            self.installed_plugin_entries.clear();
            self.available_plugins.clear();
            self.plugin_catalog_warnings.clear();
        }
        self.bump_skills_rev();
    }

    pub fn skills_for_workspace(&self, workspace_id: &str) -> &[SkillSummary] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.skills_loaded
        {
            return &rt.skills;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.skills_loaded)
            && self.is_active_or_sole_workspace(workspace_id)
        {
            return &self.skills;
        }
        &[]
    }

    pub fn skill_installations_for_workspace(&self, workspace_id: &str) -> &[Value] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.skills_loaded
        {
            return &rt.skill_installations;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.skills_loaded)
            && self.is_active_or_sole_workspace(workspace_id)
        {
            return &self.skill_installations;
        }
        &[]
    }

    pub fn available_skills_for_workspace(&self, workspace_id: &str) -> &[Value] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.skills_loaded
        {
            return &rt.available_skills;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.skills_loaded)
            && self.is_active_or_sole_workspace(workspace_id)
        {
            return &self.available_skills;
        }
        &[]
    }

    pub(super) fn sync_active_workspace_skills(&mut self) {
        self.settings_ui.selected_skill_id = None;
        self.settings_ui.skill_delete_confirm = None;
        self.settings_ui.skill_delete_confirm_inst = None;
        if let Some(ws_id) = self.active_workspace_id.as_deref() {
            if let Some(rt) = self
                .workspace_runtime_by_id
                .get(ws_id)
                .filter(|rt| rt.skills_loaded)
            {
                self.skills = rt.skills.clone();
                self.skill_installations = rt.skill_installations.clone();
                self.available_skills = rt.available_skills.clone();
                self.effective_skills = rt.effective_skills.clone();
                self.skill_scopes = rt.skill_scopes.clone();
            } else {
                self.skills.clear();
                self.skill_installations.clear();
                self.available_skills.clear();
                self.effective_skills.clear();
                self.skill_scopes.clear();
            }
        } else {
            self.skills.clear();
            self.skill_installations.clear();
            self.available_skills.clear();
            self.effective_skills.clear();
            self.skill_scopes.clear();
        }
        self.bump_skills_rev();
    }

    fn effective_subagent_workspace_id(&self) -> Option<&str> {
        if let Some(ws) = crate::views::settings::subagents::resolve_subagent_workspace(self) {
            return Some(ws.id.as_str());
        }
        self.settings_ui
            .subagent_workspace_id
            .as_deref()
            .or(self.active_workspace_id.as_deref())
    }

    pub(super) fn is_effective_subagent_workspace(&self, workspace_id: &str) -> bool {
        self.effective_subagent_workspace_id()
            .is_none_or(|effective| effective == workspace_id)
    }

    pub fn agent_profiles_catalog_for_workspace(
        &self,
        workspace_id: &str,
    ) -> &AgentProfilesCatalogState {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.agent_profiles_loaded
        {
            return &rt.agent_profiles_catalog;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.agent_profiles_loaded)
            && self.is_effective_subagent_workspace(workspace_id)
        {
            return &self.agent_profiles_catalog;
        }
        static EMPTY: std::sync::OnceLock<AgentProfilesCatalogState> = std::sync::OnceLock::new();
        EMPTY.get_or_init(AgentProfilesCatalogState::default)
    }

    pub fn subagents_for_workspace(&self, workspace_id: &str) -> &[SubagentProfile] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.agent_profiles_loaded
        {
            return &rt.subagents;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.agent_profiles_loaded)
            && self.is_effective_subagent_workspace(workspace_id)
        {
            return &self.subagents;
        }
        &[]
    }

    pub(crate) fn sync_active_workspace_agent_profiles(&mut self) {
        if let Some(ws_id) = self.effective_subagent_workspace_id().map(str::to_string) {
            if let Some(rt) = self
                .workspace_runtime_by_id
                .get(&ws_id)
                .filter(|rt| rt.agent_profiles_loaded)
            {
                self.agent_profiles_catalog = rt.agent_profiles_catalog.clone();
                self.subagents = rt.subagents.clone();
            } else {
                self.agent_profiles_catalog = AgentProfilesCatalogState::default();
                self.subagents.clear();
            }
        } else {
            self.agent_profiles_catalog = AgentProfilesCatalogState::default();
            self.subagents.clear();
        }
    }

    pub(super) fn refresh_active_workspace_agent_profiles(&mut self) {
        let Some(ws_id) = self.effective_subagent_workspace_id().map(str::to_string) else {
            return;
        };
        self.ensure_workspace_server_started(&ws_id);
        if !self.is_workspace_ws_connected(&ws_id) {
            return;
        }
        let cwd = self.workspace_path(&ws_id);
        let _ = self.send_ws_request(
            &ws_id,
            "cowork/agentProfiles/catalog/read",
            json!({ "cwd": cwd }),
            true,
        );
    }

    pub fn backups_for_workspace(&self, workspace_id: &str) -> &[BackupSummary] {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && rt.backups_loaded
        {
            return &rt.backups;
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.backups_loaded)
            && self.is_active_or_sole_workspace(workspace_id)
        {
            return &self.backups;
        }
        &[]
    }

    pub fn backup_delta_for_workspace(&self, workspace_id: &str) -> Option<&BackupDeltaView> {
        if let Some(rt) = self.workspace_runtime_by_id.get(workspace_id)
            && (rt.backups_loaded || rt.backup_delta.is_some())
        {
            return rt.backup_delta.as_ref();
        }
        if self
            .workspace_runtime_by_id
            .values()
            .all(|rt| !rt.backups_loaded && rt.backup_delta.is_none())
            && self.is_active_or_sole_workspace(workspace_id)
        {
            return self.backup_delta.as_ref();
        }
        None
    }

    pub(super) fn sync_active_workspace_backups(&mut self) {
        self.settings_ui.backup_selected_id = None;
        self.settings_ui.backup_delete_confirm_id = None;
        self.settings_ui.backup_restore_confirm_id = None;
        if let Some(ws_id) = self.active_workspace_id.as_deref() {
            if let Some(rt) = self.workspace_runtime_by_id.get(ws_id) {
                self.backups = if rt.backups_loaded {
                    rt.backups.clone()
                } else {
                    Vec::new()
                };
                self.backup_delta = rt.backup_delta.clone();
                self.last_backup_restore = rt.last_backup_restore.clone();
            } else {
                self.backups.clear();
                self.backup_delta = None;
                self.last_backup_restore = None;
            }
        } else {
            self.backups.clear();
            self.backup_delta = None;
            self.last_backup_restore = None;
        }
    }

    pub(super) fn backups_enabled(&self, workspace_id: &str) -> bool {
        self.workspaces
            .iter()
            .any(|w| w.id == workspace_id && !w.archived && w.default_backups_enabled)
    }

    pub(super) fn refresh_active_workspace_backups(&mut self) {
        if let Some(ws_id) = self.resolve_management_workspace_id().map(str::to_string) {
            self.refresh_workspace_backups(&ws_id);
        }
    }

    pub(super) fn refresh_visible_backups_for(&mut self, workspace_id: &str) {
        if self.route().view == ViewId::Settings
            && self.route().settings_page.canonical() == SettingsPageId::Backup
            && self.resolve_management_workspace_id() == Some(workspace_id)
        {
            self.refresh_workspace_backups(workspace_id);
        }
    }

    pub(super) fn refresh_workspace_backups(&mut self, workspace_id: &str) {
        // Reads require the workspace opt-in on the server. Wait for defaults/apply
        // before requesting a snapshot after enabling backups or reconnecting.
        if !self.backups_enabled(workspace_id)
            || self
                .pending_defaults_apply_by_workspace
                .contains_key(workspace_id)
        {
            return;
        }
        if !self.is_workspace_ws_connected(workspace_id) {
            self.ensure_workspace_server_started(workspace_id);
            return;
        }
        let cwd = self.workspace_path(workspace_id);
        self.send_ws_request(
            workspace_id,
            "cowork/backups/workspace/read",
            json!({ "cwd": cwd }),
            true,
        );
    }

    pub(super) fn apply_workspace_backups_snapshot(
        &mut self,
        workspace_id: &str,
        entries: Vec<BackupSummary>,
        clear_orphan_delta: bool,
    ) {
        let next_delta = {
            let rt = self
                .workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default();
            rt.backups = entries.clone();
            rt.backups_loaded = true;
            if clear_orphan_delta
                && let Some(ref delta) = rt.backup_delta
                && !rt
                    .backups
                    .iter()
                    .any(|b| b.target_session_id == delta.target_session_id)
            {
                rt.backup_delta = None;
            }
            rt.backup_delta.clone()
        };
        if self.is_active_or_sole_workspace(workspace_id) {
            self.backups = entries;
            if clear_orphan_delta {
                self.backup_delta = next_delta;
            }
        }
    }

    pub(super) fn apply_workspace_backup_delta(
        &mut self,
        workspace_id: &str,
        delta: BackupDeltaView,
    ) {
        let rt = self
            .workspace_runtime_by_id
            .entry(workspace_id.to_string())
            .or_default();
        rt.backup_delta = Some(delta.clone());
        if self.is_active_or_sole_workspace(workspace_id) {
            self.backup_delta = Some(delta);
        }
    }

    pub(super) fn apply_workspace_backup_restore(&mut self, workspace_id: &str, payload: Value) {
        let rt = self
            .workspace_runtime_by_id
            .entry(workspace_id.to_string())
            .or_default();
        rt.last_backup_restore = Some(payload.clone());
        if self.is_active_or_sole_workspace(workspace_id) {
            self.last_backup_restore = Some(payload);
        }
    }

    pub(super) fn apply_session_usage_event(&mut self, evt: &Value) {
        let usage_val = evt.get("usage").unwrap_or(evt);
        let usage = parse_usage_summary(usage_val);
        let tid = evt
            .get("sessionId")
            .or_else(|| evt.get("threadId"))
            .or_else(|| usage_val.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(id) = tid {
            let rt = self.thread_runtime_by_id.entry(id.clone()).or_default();
            rt.usage = Some(usage.clone());
            reconcile_usage_budget_status(rt, usage_val);
            self.usage_by_thread.insert(id, evt.clone());
        }
        self.usage_summary = Some(usage);
    }

    pub(super) fn build_mcp_target_params(
        &self,
        workspace_id: &str,
        cwd: Option<&str>,
        name: &str,
        source: &str,
    ) -> serde_json::Map<String, Value> {
        let mut params = serde_json::Map::new();
        params.insert("cwd".to_string(), json!(cwd));
        params.insert("name".to_string(), json!(name));
        if !source.is_empty() {
            params.insert("source".to_string(), json!(source));
        }
        if let Some(srv) = self
            .mcp_servers_for_workspace(workspace_id)
            .iter()
            .find(|srv| {
                srv.name == name && (source.is_empty() || srv.source.as_deref() == Some(source))
            })
        {
            if let Some(plugin_id) = srv
                .plugin_id
                .as_deref()
                .or_else(|| srv.config.get("pluginId").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
            {
                params.insert("pluginId".to_string(), json!(plugin_id));
            }
            if let Some(plugin_scope) = srv
                .plugin_scope
                .as_deref()
                .or_else(|| srv.config.get("pluginScope").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
            {
                params.insert("pluginScope".to_string(), json!(plugin_scope));
            }
        }
        params
    }

    pub(super) fn apply_skills_list_event(&mut self, workspace_id: &str, evt: &Value) {
        let Some(arr) = evt.get("skills").and_then(Value::as_array) else {
            return;
        };
        let sync_active = self.is_active_or_sole_workspace(workspace_id);
        let fallback_skills = self.skills.clone();
        let fallback_installations = self.skill_installations.clone();
        let updated = {
            let rt = self
                .workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default();
            let prev_skills = if rt.skills_loaded || !sync_active {
                rt.skills.as_slice()
            } else {
                fallback_skills.as_slice()
            };
            let prev_installations = if rt.skills_loaded || !sync_active {
                rt.skill_installations.as_slice()
            } else {
                fallback_installations.as_slice()
            };
            let updated: Vec<SkillSummary> = arr
                .iter()
                .filter_map(|v| {
                    let mut summary = parse_skill_summary(v)?;
                    let has_explicit_scope = v
                        .get("scope")
                        .or_else(|| v.get("origin").and_then(|o| o.get("scope")))
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    let prev = summary
                        .id
                        .as_deref()
                        .and_then(|id| prev_skills.iter().find(|s| s.id.as_deref() == Some(id)))
                        .or_else(|| prev_skills.iter().find(|s| s.name == summary.name));
                    let inst = summary
                        .installation_id
                        .as_deref()
                        .and_then(|iid| {
                            prev_installations.iter().find(|i| {
                                i.get("installationId").and_then(Value::as_str) == Some(iid)
                            })
                        })
                        .or_else(|| {
                            prev_installations.iter().find(|i| {
                                i.get("name")
                                    .or_else(|| i.get("skillName"))
                                    .and_then(Value::as_str)
                                    == Some(summary.name.as_str())
                            })
                        });
                    if summary.installation_id.is_none() {
                        summary.installation_id =
                            prev.and_then(|s| s.installation_id.clone()).or_else(|| {
                                inst.and_then(|i| i.get("installationId"))
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            });
                    }
                    if !has_explicit_scope {
                        if let Some(prev_scope) =
                            prev.map(|s| s.scope.as_str()).filter(|s| !s.is_empty())
                        {
                            summary.scope = prev_scope.to_string();
                        } else if let Some(inst_scope) = inst
                            .and_then(|i| i.get("scope"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            summary.scope = inst_scope.to_string();
                        }
                    }
                    if summary.source.is_none() {
                        summary.source = prev.and_then(|s| s.source.clone()).or_else(|| {
                            inst.and_then(|i| {
                                i.get("source")
                                    .or_else(|| i.get("origin").and_then(|o| o.get("kind")))
                            })
                            .and_then(Value::as_str)
                            .map(str::to_string)
                        });
                    }
                    if summary.version.is_none() {
                        summary.version = prev.and_then(|s| s.version.clone()).or_else(|| {
                            inst.and_then(|i| i.get("version"))
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        });
                    }
                    Some(summary)
                })
                .collect();
            rt.skills = updated.clone();
            rt.skills_loaded = true;
            updated
        };
        if sync_active {
            self.skills = updated;
        }
        self.bump_skills_rev();
    }

    pub(super) fn update_mcp_servers_from_event(&mut self, workspace_id: &str, evt: &Value) {
        let mut servers = Vec::new();
        for key in ["workspaceServers", "userServers", "servers"] {
            let default_source = if key == "userServers" {
                "user"
            } else {
                "workspace"
            };
            if let Some(arr) = evt.get(key).and_then(Value::as_array) {
                for v in arr {
                    if let Some(summary) = parse_mcp_server_summary(v, default_source) {
                        servers.push(summary);
                    }
                }
            }
        }
        if !servers.is_empty()
            || evt.get("servers").is_some()
            || evt.get("workspaceServers").is_some()
            || evt.get("userServers").is_some()
        {
            let rt = self
                .workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default();
            rt.mcp_servers = servers.clone();
            rt.mcp_servers_loaded = true;
            if self.is_active_or_sole_workspace(workspace_id) {
                self.mcp_servers = servers;
            }
        }
    }

    pub(super) fn apply_provider_auth_methods_event(&mut self, evt: &Value) {
        let target = evt.get("event").unwrap_or(evt);
        let Some(obj) = target
            .get("methods")
            .or_else(|| target.get("methodsByProvider"))
            .and_then(Value::as_object)
        else {
            return;
        };
        for (prov, val) in obj {
            if let Some(arr) = val.as_array() {
                let specs: Vec<ProviderAuthMethodSpec> = arr
                    .iter()
                    .filter_map(parse_provider_auth_method_spec)
                    .collect();
                let ids: Vec<String> = specs.iter().map(|m| m.id.clone()).collect();
                self.provider_auth_methods.insert(prov.clone(), ids);
                self.provider_auth_method_specs.insert(prov.clone(), specs);
            }
        }
        self.bump_provider_catalog_rev();
    }

    pub(super) fn apply_provider_catalog_event(&mut self, evt: &Value) {
        self.apply_provider_catalog_event_scoped(evt, None, 0, true);
    }

    pub(super) fn apply_model_set_enabled_response(
        &mut self,
        provider_id: &str,
        evt: &Value,
    ) -> bool {
        let Some(prov) = self
            .provider_catalog
            .iter_mut()
            .find(|p| p.id == provider_id)
        else {
            return false;
        };
        let target = evt.get("event").unwrap_or(evt);
        let mut updated_default = target
            .get("default")
            .and_then(|d| d.get(provider_id))
            .and_then(Value::as_str)
            .filter(|m| !m.trim().is_empty())
            .map(str::to_string);
        if let Some(arr) = target
            .get("all")
            .or_else(|| target.get("providers"))
            .or_else(|| target.get("catalog"))
            .and_then(Value::as_array)
            && let Some(entry) = arr
                .iter()
                .find(|v| v.get("id").and_then(Value::as_str) == Some(provider_id))
        {
            if updated_default.is_none() {
                updated_default = entry
                    .get("defaultModel")
                    .and_then(Value::as_str)
                    .filter(|m| !m.trim().is_empty())
                    .map(str::to_string);
            }
            if let Some(models) = entry.get("models").and_then(Value::as_array) {
                let enabled_by_id: HashMap<&str, bool> = models
                    .iter()
                    .filter_map(|m| {
                        let id = m.get("id").and_then(Value::as_str)?;
                        let enabled = m.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                        Some((id, enabled))
                    })
                    .collect();
                for m in &mut prov.models {
                    if let Some(&enabled) = enabled_by_id.get(m.id.as_str()) {
                        m.enabled = enabled;
                    }
                }
            }
        }
        if let Some(def) = updated_default {
            self.default_model_by_provider
                .insert(provider_id.to_string(), def);
        }
        self.reoverlay_pending_model_prefs();
        self.reconcile_reasoning_efforts_with_catalog();
        self.bump_provider_catalog_rev();
        self.refresh_creation_preflight();
        true
    }

    fn preserve_snapshot_provider_fields(
        &self,
        next: &mut ProviderSummary,
        prev_by_id: &HashMap<String, ProviderSummary>,
    ) {
        if next.catalog_state().is_none()
            && let Some(prev) = prev_by_id.get(&next.id)
            && prev.catalog_state().is_some()
            && let Some(obj) = next.config.as_object_mut()
        {
            if let Some(st) = prev.config.get("state") {
                obj.insert("state".to_string(), st.clone());
            }
            if let Some(msg) = prev.config.get("message") {
                obj.insert("message".to_string(), msg.clone());
            }
        }
        if !next.configured
            && self.workspace_runtime_by_id.values().any(|rt| {
                rt.provider_statuses
                    .iter()
                    .any(|st| st.provider == next.id && (st.connected || st.healthy))
            })
        {
            next.configured = true;
        }
    }

    fn reoverlay_recently_confirmed_model_prefs(&mut self, catalog_rpc_id: u64) {
        if catalog_rpc_id == 0 || self.recently_confirmed_model_prefs.is_empty() {
            return;
        }
        for ((provider_id, model_id), &(enabled, pref_rpc_id)) in
            &self.recently_confirmed_model_prefs
        {
            if pref_rpc_id > catalog_rpc_id
                && let Some(prov) = self
                    .provider_catalog
                    .iter_mut()
                    .find(|p| p.id == *provider_id)
                && let Some(m) = prov.models.iter_mut().find(|m| m.id == *model_id)
            {
                m.enabled = enabled;
            }
        }
    }

    pub(super) fn apply_provider_catalog_event_scoped(
        &mut self,
        evt: &Value,
        scope_provider: Option<&str>,
        catalog_rpc_id: u64,
        preserve_snapshot_state: bool,
    ) {
        let target = evt.get("event").unwrap_or(evt);
        let connected: HashSet<&str> = target
            .get("connected")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if let Some(defaults) = target.get("default").and_then(Value::as_object) {
            for (prov, model_val) in defaults {
                if scope_provider.is_some_and(|scope| scope != prov) {
                    continue;
                }
                if scope_provider.is_none()
                    && catalog_rpc_id > 0
                    && self
                        .last_applied_provider_catalog_by_provider
                        .get(prov)
                        .copied()
                        .unwrap_or(0)
                        > catalog_rpc_id
                {
                    continue;
                }
                if let Some(model) = model_val.as_str().filter(|m| !m.trim().is_empty()) {
                    self.default_model_by_provider
                        .insert(prov.clone(), model.to_string());
                }
            }
        }
        if let Some(arr) = target
            .get("all")
            .or_else(|| target.get("providers"))
            .or_else(|| target.get("catalog"))
            .and_then(Value::as_array)
        {
            let prev_by_id: HashMap<String, ProviderSummary> = self
                .provider_catalog
                .iter()
                .cloned()
                .map(|p| (p.id.clone(), p))
                .collect();
            if let Some(target_id) = scope_provider {
                if let Some(v) = arr
                    .iter()
                    .find(|v| v.get("id").and_then(Value::as_str) == Some(target_id))
                    && let Some(mut next) = parse_provider_summary(v, &connected)
                {
                    if let Some(def) = v
                        .get("defaultModel")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        self.default_model_by_provider
                            .entry(target_id.to_string())
                            .or_insert_with(|| def.to_string());
                    }
                    if preserve_snapshot_state {
                        self.preserve_snapshot_provider_fields(&mut next, &prev_by_id);
                    }
                    if let Some(existing) =
                        self.provider_catalog.iter_mut().find(|p| p.id == target_id)
                    {
                        *existing = next;
                    } else {
                        self.provider_catalog.push(next);
                    }
                }
            } else {
                for v in arr {
                    if let (Some(id), Some(def)) = (
                        v.get("id").and_then(Value::as_str),
                        v.get("defaultModel")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty()),
                    ) {
                        self.default_model_by_provider
                            .entry(id.to_string())
                            .or_insert_with(|| def.to_string());
                    }
                }
                let mut next_catalog = Vec::with_capacity(arr.len());
                for v in arr {
                    let Some(mut next) = parse_provider_summary(v, &connected) else {
                        continue;
                    };
                    if catalog_rpc_id > 0
                        && self
                            .last_applied_provider_catalog_by_provider
                            .get(&next.id)
                            .copied()
                            .unwrap_or(0)
                            > catalog_rpc_id
                        && let Some(prev) = prev_by_id.get(&next.id)
                    {
                        next_catalog.push(prev.clone());
                        continue;
                    }
                    if preserve_snapshot_state {
                        self.preserve_snapshot_provider_fields(&mut next, &prev_by_id);
                    }
                    next_catalog.push(next);
                }
                self.provider_catalog = next_catalog;
            }
            self.reoverlay_recently_confirmed_model_prefs(catalog_rpc_id);
            self.reoverlay_pending_model_prefs();
            self.reconcile_reasoning_efforts_with_catalog();
        }
        self.bump_provider_catalog_rev();
        self.refresh_creation_preflight();
    }

    fn reconcile_reasoning_efforts_with_catalog(&mut self) {
        if self.provider_catalog.is_empty() {
            return;
        }
        let mut threads_changed = false;
        for t in &mut self.threads {
            let (Some(p), Some(m), Some(eff)) = (
                t.provider.as_deref(),
                t.model.as_deref(),
                t.reasoning_effort.as_deref(),
            ) else {
                continue;
            };
            if catalog_rejects_reasoning_effort(&self.provider_catalog, p, m, eff) {
                t.reasoning_effort = None;
                threads_changed = true;
            }
        }
        for (key, draft) in &mut self.composer_drafts {
            let Some(eff) = draft.reasoning_effort else {
                continue;
            };
            let thread = self.threads.iter().find(|t| t.id == *key);
            let thread_provider = thread.and_then(|t| t.provider.as_deref());
            let thread_model = thread.and_then(|t| t.model.as_deref());
            let (provider, model) = match (draft.provider.as_deref(), draft.model.as_deref()) {
                (Some(p), Some(m)) => (Some(p), Some(m)),
                (None, Some(m)) => (thread_provider, Some(m)),
                (Some(p), None) if thread_provider.is_some_and(|tp| tp.eq_ignore_ascii_case(p)) => {
                    (Some(p), thread_model)
                }
                (None, None) => (thread_provider, thread_model),
                _ => (None, None),
            };
            if let (Some(p), Some(m)) = (provider, model)
                && catalog_rejects_reasoning_effort(&self.provider_catalog, p, m, eff.as_str())
            {
                draft.reasoning_effort = None;
            }
        }
        if threads_changed {
            self.bump_threads_rev();
        }
    }

    pub(super) fn apply_provider_status_event(&mut self, workspace_id: &str, evt: &Value) {
        let target = evt.get("event").unwrap_or(evt);
        if let Some(arr) = target
            .get("providers")
            .or_else(|| target.get("statuses"))
            .and_then(Value::as_array)
        {
            let statuses: Vec<ProviderStatusSummary> = arr
                .iter()
                .filter_map(parse_provider_status_summary)
                .collect();
            self.workspace_runtime_by_id
                .entry(workspace_id.to_string())
                .or_default()
                .provider_statuses = statuses;
        }
        self.bump_provider_catalog_rev();
        self.refresh_creation_preflight();
    }

    pub(super) fn apply_lmstudio_local_status(&mut self, workspace_id: &str, payload: &Value) {
        let status_val = payload.get("status").unwrap_or(payload);
        if !status_val.is_object() {
            return;
        }
        self.lmstudio_local_status = Some(status_val.clone());
        let running = status_val
            .get("running")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let installed = status_val
            .get("installed")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let base_url = status_val
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let detail = status_val
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if running {
                    match base_url {
                        Some(url) => format!("Running at {url}"),
                        None => "LM Studio server is reachable".to_string(),
                    }
                } else if !installed {
                    "LM Studio is not installed".to_string()
                } else {
                    match base_url {
                        Some(url) => format!("Offline at {url}"),
                        None => "LM Studio server is offline".to_string(),
                    }
                }
            });

        let rt = self
            .workspace_runtime_by_id
            .entry(workspace_id.to_string())
            .or_default();
        if let Some(existing) = rt
            .provider_statuses
            .iter_mut()
            .find(|s| s.provider == "lmstudio")
        {
            existing.healthy = running;
            existing.connected = running;
            existing.detail = Some(detail);
        } else {
            rt.provider_statuses.push(ProviderStatusSummary {
                provider: "lmstudio".to_string(),
                healthy: running,
                connected: running,
                auth_method: None,
                detail: Some(detail),
                ..ProviderStatusSummary::default()
            });
        }
        self.bump_provider_catalog_rev();
        self.refresh_creation_preflight();
    }

    pub(super) fn apply_mcp_validation_event(&mut self, workspace_id: &str, evt: &Value) {
        let Some(name) = evt.get("name").and_then(Value::as_str) else {
            return;
        };
        let ok = evt.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let message = evt
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.mcp_validation_by_server
            .insert(name.to_string(), evt.clone());
        let apply_to_list = |list: &mut [McpServerSummary]| {
            for srv in list {
                if srv.name == name {
                    srv.status = Some(if ok { "connected" } else { "error" }.to_string());
                    srv.error = if ok { None } else { message.clone() };
                }
            }
        };
        if let Some(rt) = self.workspace_runtime_by_id.get_mut(workspace_id) {
            apply_to_list(&mut rt.mcp_servers);
        }
        if self.is_active_or_sole_workspace(workspace_id) {
            apply_to_list(&mut self.mcp_servers);
        }
        self.toasts.push(NotificationRecord {
            key: format!("mcp-validate:{name}"),
            title: if ok {
                format!("MCP validation passed: {name}")
            } else {
                format!("MCP validation failed: {name}")
            },
            description: message,
            tone: if ok {
                NotificationTone::Success
            } else {
                NotificationTone::Error
            },
            created_at_secs: self.wall_clock_secs(),
            link: None,
        });
    }

    pub(super) fn apply_mcp_auth_event(&mut self, workspace_id: &str, evt: &Value) {
        match evt.get("type").and_then(Value::as_str) {
            Some("mcp_server_auth_challenge") => self.apply_mcp_auth_challenge_event(evt),
            _ => self.apply_mcp_auth_result_event(workspace_id, evt),
        }
    }

    pub(super) fn apply_mcp_auth_challenge_event(&mut self, evt: &Value) {
        self.mcp_auth_challenge = Some(evt.clone());
        let name = evt
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("MCP server");
        let instructions = evt
            .pointer("/challenge/instructions")
            .and_then(Value::as_str)
            .unwrap_or("");
        let url = evt
            .pointer("/challenge/url")
            .and_then(Value::as_str)
            .filter(|u| !u.trim().is_empty());
        // The full URL rides on the toast's Open / Copy actions; the text names only its host.
        let host = url.and_then(|u| {
            url::Url::parse(u)
                .ok()
                .and_then(|parsed| parsed.host_str().map(str::to_owned))
        });
        let instructions = instructions.trim();
        let detail = match (instructions.is_empty(), host) {
            (false, Some(h)) => Some(format!("{instructions} Sign-in page: {h}")),
            (false, None) => Some(instructions.to_string()),
            (true, Some(h)) => Some(format!("Sign in at {h} to finish connecting.")),
            (true, None) => None,
        };
        let key = format!("mcp-auth-challenge:{name}");
        self.toasts.retain(|t| t.key != key);
        self.toasts.push(NotificationRecord {
            key,
            title: format!("Sign in to {name}"),
            description: detail,
            tone: NotificationTone::Info,
            created_at_secs: self.wall_clock_secs(),
            link: url.map(str::to_owned),
        });
    }

    pub(super) fn apply_mcp_auth_result_event(&mut self, workspace_id: &str, evt: &Value) {
        self.mcp_auth_result = Some(evt.clone());
        let Some(name) = evt.get("name").and_then(Value::as_str) else {
            return;
        };
        let ok = evt.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let mode = evt.get("mode").and_then(Value::as_str).map(str::to_string);
        let message = evt
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let apply_to_list = |list: &mut [McpServerSummary]| {
            for srv in list {
                if srv.name == name {
                    if let Some(m) = mode.clone() {
                        srv.auth_mode = Some(m.clone());
                        srv.auth_status = Some(m.clone());
                        if let Some(obj) = srv.config.as_object_mut() {
                            obj.insert("authMode".to_string(), json!(m));
                        }
                    }
                    srv.auth_message = message.clone();
                    srv.error = if ok { None } else { message.clone() };
                }
            }
        };
        if let Some(rt) = self.workspace_runtime_by_id.get_mut(workspace_id) {
            apply_to_list(&mut rt.mcp_servers);
        }
        if self.is_active_or_sole_workspace(workspace_id) {
            apply_to_list(&mut self.mcp_servers);
        }
        // The sign-in flow is over either way: its challenge toast (and any earlier result for
        // this server) would otherwise linger beside the new result.
        let challenge_key = format!("mcp-auth-challenge:{name}");
        let result_key = format!("mcp-auth-result:{name}");
        self.toasts
            .retain(|t| t.key != challenge_key && t.key != result_key);
        self.toasts.push(NotificationRecord {
            key: result_key,
            title: if ok {
                format!("MCP auth updated: {name}")
            } else {
                format!("MCP auth failed: {name}")
            },
            description: message,
            tone: if ok {
                NotificationTone::Success
            } else {
                NotificationTone::Error
            },
            created_at_secs: self.wall_clock_secs(),
            link: None,
        });
    }
}
