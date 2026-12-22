use super::*;

impl AppState {
    /// The workspaces whose server a defaults change replaces: the sandbox setting (`yolo`) is
    /// fixed when a server starts.
    pub(super) fn workspaces_restarted_by_defaults(
        &self,
        workspace_id: &str,
        defaults: &Value,
    ) -> Vec<String> {
        let Some(defaults) = defaults.as_object() else {
            return Vec::new();
        };
        self.resolve_workspace_settings_target_ids(workspace_id)
            .into_iter()
            .filter(|id| {
                self.workspaces
                    .iter()
                    .find(|ws| ws.id == *id)
                    .is_some_and(|ws| {
                        let mut updated = ws.clone();
                        apply_defaults_obj_to_workspace(&mut updated, defaults, false);
                        updated.yolo != ws.yolo
                    })
            })
            .collect()
    }

    fn resolve_workspace_settings_target_ids(&self, workspace_id: &str) -> Vec<String> {
        resolve_workspace_settings_target_ids_impl(self, workspace_id)
    }

    /// Returns `true` while any live `cowork/provider/catalog/read` (`refresh: true`) is in flight
    /// for `workspace_id`.
    pub fn is_provider_catalog_refreshing(&self, workspace_id: &str) -> bool {
        self.pending_provider_catalog_refresh_rpcs
            .values()
            .any(|(ws_id, _)| ws_id == workspace_id)
    }

    fn is_full_provider_catalog_refreshing(&self, workspace_id: &str) -> bool {
        self.pending_provider_catalog_refresh_rpcs
            .values()
            .any(|(ws_id, provider)| ws_id == workspace_id && provider.is_none())
    }

    /// Returns `true` while a full or `provider`-scoped live catalog refresh is in flight
    /// for `workspace_id`.
    pub fn is_provider_catalog_refreshing_for(&self, workspace_id: &str, provider: &str) -> bool {
        self.pending_provider_catalog_refresh_rpcs
            .values()
            .any(|(ws_id, scope)| {
                ws_id == workspace_id && scope.as_deref().is_none_or(|p| p == provider)
            })
    }

    /// Returns `true` while a `cowork/provider/auth/setApiKey` request is in flight for `provider`.
    pub fn is_provider_api_key_saving(&self, workspace_id: &str, provider: &str) -> bool {
        self.pending_provider_api_key_rpcs
            .values()
            .any(|(ws_id, pid)| ws_id == workspace_id && pid == provider)
    }

    /// Returns `true` while a `cowork/provider/runtime/status` probe is in flight for `provider`.
    pub fn is_provider_runtime_checking(&self, workspace_id: &str, provider: &str) -> bool {
        self.pending_provider_runtime_status_rpcs
            .values()
            .any(|(ws_id, pid)| ws_id == workspace_id && pid == provider)
    }

    pub(super) fn request_provider_catalog(&mut self, workspace_id: &str, refresh: bool) {
        request_provider_catalog_impl(self, workspace_id, refresh)
    }

    pub(super) fn request_provider_catalog_refresh(
        &mut self,
        workspace_id: &str,
        force_after_mutation: bool,
    ) {
        request_provider_catalog_refresh_impl(self, workspace_id, force_after_mutation)
    }

    fn request_provider_models_refresh(&mut self, workspace_id: &str, provider: &str) {
        request_provider_models_refresh_impl(self, workspace_id, provider)
    }

    pub(super) fn prune_recently_confirmed_model_prefs(&mut self) {
        if let Some(&min_pending) = self.pending_provider_catalog_read_rpcs.keys().min() {
            self.recently_confirmed_model_prefs
                .retain(|_, (_, rpc_id)| *rpc_id > min_pending);
        } else {
            self.recently_confirmed_model_prefs.clear();
        }
    }

    pub(super) fn finish_provider_catalog_refresh_rpc(
        &mut self,
        workspace_id: &str,
        request_id: u64,
    ) {
        finish_provider_catalog_refresh_rpc_impl(self, workspace_id, request_id)
    }

    fn apply_models_enabled_mutation(
        &mut self,
        workspace_id: String,
        provider: String,
        models: Vec<(String, bool)>,
    ) {
        apply_models_enabled_mutation_impl(self, workspace_id, provider, models)
    }

    pub(super) fn rollback_model_pref_entries(
        &mut self,
        provider: &str,
        entries: &[(String, bool, bool)],
    ) {
        rollback_model_pref_entries_impl(self, provider, entries)
    }

    pub(super) fn reoverlay_pending_model_prefs(&mut self) {
        reoverlay_pending_model_prefs_impl(self)
    }

    pub(super) fn reduce_settings(&mut self, action: SettingsAction) {
        reduce_settings_impl(self, action)
    }
}

// Free-function bodies for non-trivial `AppState` methods above so `rustc` places them
// in this module's CGU instead of collapsing every inherent method into `state::types`.

fn resolve_workspace_settings_target_ids_impl(state: &AppState, workspace_id: &str) -> Vec<String> {
    let mut ids: Vec<String> = if !state.desktop_settings.per_workspace_settings {
        state
            .workspaces
            .iter()
            .filter(|w| !w.archived)
            .map(|w| w.id.clone())
            .collect()
    } else if state
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .is_some_and(|w| w.one_off_chat)
    {
        state
            .workspaces
            .iter()
            .filter(|w| w.one_off_chat && !w.archived)
            .map(|w| w.id.clone())
            .collect()
    } else {
        vec![workspace_id.to_string()]
    };
    if !ids.iter().any(|id| id == workspace_id) {
        ids.insert(0, workspace_id.to_string());
    } else if let Some(pos) = ids.iter().position(|id| id == workspace_id)
        && pos > 0
    {
        let primary = ids.remove(pos);
        ids.insert(0, primary);
    }
    ids
}

fn request_provider_catalog_impl(state: &mut AppState, workspace_id: &str, refresh: bool) {
    let cwd = state.workspace_path(workspace_id);
    let catalog_params = ProviderCatalogReadParams {
        cwd: cwd.clone(),
        refresh: Some(refresh),
        provider: None,
    };
    if let Some(req_id) = state.send_ws_typed(
        workspace_id,
        "cowork/provider/catalog/read",
        &catalog_params,
        true,
    ) {
        state
            .pending_provider_catalog_read_rpcs
            .insert(req_id, (workspace_id.to_owned(), None));
        if refresh {
            state
                .pending_provider_catalog_refresh_rpcs
                .insert(req_id, (workspace_id.to_owned(), None));
        }
    }
    let status_params = ProviderStatusRefreshParams {
        cwd: cwd.clone(),
        refresh_bedrock_discovery: Some(false),
    };
    let _ = state.send_ws_typed(
        workspace_id,
        "cowork/provider/status/refresh",
        &status_params,
        true,
    );
    let auth_methods_params = ProviderAuthMethodsReadParams { cwd };
    let _ = state.send_ws_typed(
        workspace_id,
        "cowork/provider/authMethods/read",
        &auth_methods_params,
        true,
    );
}

fn request_provider_catalog_refresh_impl(
    state: &mut AppState,
    workspace_id: &str,
    force_after_mutation: bool,
) {
    if state.is_workspace_ws_connected(workspace_id) {
        if state.is_full_provider_catalog_refreshing(workspace_id) {
            if force_after_mutation {
                state
                    .queued_provider_catalog_refresh
                    .insert(workspace_id.to_owned());
            }
            return;
        }
        state.request_provider_catalog(workspace_id, true);
    } else if state
        .workspaces
        .iter()
        .any(|ws| ws.id == workspace_id && !ws.archived)
    {
        state
            .workspace_runtime_by_id
            .entry(workspace_id.to_owned())
            .or_default()
            .refresh_providers_on_connect = true;
        state.ensure_workspace_server_started(workspace_id);
    }
}

fn request_provider_models_refresh_impl(state: &mut AppState, workspace_id: &str, provider: &str) {
    if state.is_workspace_ws_connected(workspace_id) {
        if state.is_provider_catalog_refreshing_for(workspace_id, provider) {
            return;
        }
        let cwd = state.workspace_path(workspace_id);
        let catalog_params = ProviderCatalogReadParams {
            cwd,
            refresh: Some(true),
            provider: Some(provider.to_owned()),
        };
        if let Some(req_id) = state.send_ws_typed(
            workspace_id,
            "cowork/provider/catalog/read",
            &catalog_params,
            true,
        ) {
            let entry = (workspace_id.to_owned(), Some(provider.to_owned()));
            state
                .pending_provider_catalog_read_rpcs
                .insert(req_id, entry.clone());
            state
                .pending_provider_catalog_refresh_rpcs
                .insert(req_id, entry);
        }
    } else if state
        .workspaces
        .iter()
        .any(|ws| ws.id == workspace_id && !ws.archived)
    {
        state
            .workspace_runtime_by_id
            .entry(workspace_id.to_owned())
            .or_default()
            .refresh_providers_on_connect = true;
        state.ensure_workspace_server_started(workspace_id);
    }
}

fn finish_provider_catalog_refresh_rpc_impl(
    state: &mut AppState,
    workspace_id: &str,
    request_id: u64,
) {
    state.pending_provider_catalog_read_rpcs.remove(&request_id);
    let removed = state
        .pending_provider_catalog_refresh_rpcs
        .remove(&request_id);
    state.prune_recently_confirmed_model_prefs();
    if removed.is_some()
        && !state.is_full_provider_catalog_refreshing(workspace_id)
        && state.queued_provider_catalog_refresh.remove(workspace_id)
        && state.is_workspace_ws_connected(workspace_id)
    {
        state.request_provider_catalog(workspace_id, true);
    }
}

fn apply_models_enabled_mutation_impl(
    state: &mut AppState,
    workspace_id: String,
    provider: String,
    models: Vec<(String, bool)>,
) {
    if models.is_empty() {
        return;
    }
    let mut rollback_entries: Vec<(String, bool, bool)> = Vec::with_capacity(models.len());
    let mut changed = false;
    if let Some(prov) = state.provider_catalog.iter_mut().find(|p| p.id == provider) {
        for (model_id, enabled) in &models {
            if let Some(m) = prov.models.iter_mut().find(|m| &m.id == model_id) {
                let prev_enabled = m.enabled;
                rollback_entries.push((model_id.clone(), prev_enabled, *enabled));
                if m.enabled != *enabled {
                    m.enabled = *enabled;
                    changed = true;
                }
            }
        }
    }
    if changed {
        state.bump_provider_catalog_rev();
    }
    let cwd = state.workspace_path(&workspace_id);
    let params = ProviderModelSetEnabledParams {
        cwd,
        provider: provider.clone(),
        models: models
            .into_iter()
            .map(|(id, enabled)| ProviderModelPreferencePatch { id, enabled })
            .collect(),
    };
    if let Some(req_id) = state.send_ws_typed(
        &workspace_id,
        "cowork/provider/model/setEnabled",
        &params,
        false,
    ) {
        state
            .pending_model_pref_updates
            .insert(req_id, (workspace_id, provider, rollback_entries));
    } else {
        state.rollback_model_pref_entries(&provider, &rollback_entries);
    }
}

fn rollback_model_pref_entries_impl(
    state: &mut AppState,
    provider: &str,
    entries: &[(String, bool, bool)],
) {
    let mut changed = false;
    if let Some(prov) = state.provider_catalog.iter_mut().find(|p| p.id == provider) {
        for (model_id, prev_enabled, _) in entries {
            let shadowed = state
                .pending_model_pref_updates
                .values()
                .any(|(_, p, list)| p == provider && list.iter().any(|(id, _, _)| id == model_id));
            if !shadowed
                && let Some(m) = prov.models.iter_mut().find(|m| &m.id == model_id)
                && m.enabled != *prev_enabled
            {
                m.enabled = *prev_enabled;
                changed = true;
            }
        }
    }
    if changed {
        state.bump_provider_catalog_rev();
    }
}

fn reoverlay_pending_model_prefs_impl(state: &mut AppState) {
    if state.pending_model_pref_updates.is_empty() {
        return;
    }
    let mut req_ids: Vec<u64> = state.pending_model_pref_updates.keys().copied().collect();
    req_ids.sort_unstable();
    for req_id in req_ids {
        if let Some((_, provider, entries)) = state.pending_model_pref_updates.get(&req_id)
            && let Some(prov) = state
                .provider_catalog
                .iter_mut()
                .find(|p| p.id == *provider)
        {
            for (model_id, _, requested_enabled) in entries {
                if let Some(m) = prov.models.iter_mut().find(|m| &m.id == model_id) {
                    m.enabled = *requested_enabled;
                }
            }
        }
    }
}

fn reduce_settings_impl(state: &mut AppState, action: SettingsAction) {
    match action {
        SettingsAction::UpdateDesktopSettings(settings) => {
            let prev_days = state.desktop_settings.archived_chats_auto_delete_days;
            let visual_changed = settings.theme != state.desktop_settings.theme
                || settings.accent_palette != state.desktop_settings.accent_palette
                || settings.high_contrast != state.desktop_settings.high_contrast
                || settings.reduced_transparency != state.desktop_settings.reduced_transparency;
            state.desktop_settings = settings;
            if visual_changed {
                state.arm_theme_color_motion();
            }
            state.bump_settings_rev();
            if state.desktop_settings.archived_chats_auto_delete_days > 0
                && state.desktop_settings.archived_chats_auto_delete_days != prev_days
            {
                // Deleting works from the server's own archive times: ask for them again.
                let connected: Vec<String> = state
                    .workspaces
                    .iter()
                    .filter(|ws| !ws.archived && state.is_workspace_ws_connected(&ws.id))
                    .map(|ws| ws.id.clone())
                    .collect();
                for workspace_id in connected {
                    state.dispatch(Action::Settings(SettingsAction::ListArchivedThreads {
                        workspace_id,
                    }));
                }
            }
            state.persist_state();
        }
        SettingsAction::SetAccentPalette(palette) => {
            if state.desktop_settings.accent_palette != palette {
                state.desktop_settings.accent_palette = palette;
                state.arm_theme_color_motion();
                state.bump_settings_rev();
                state.persist_state();
            }
        }
        SettingsAction::SetMotionStyle(style) => {
            if state.desktop_settings.motion_style != style {
                state.desktop_settings.motion_style = style;
                state.bump_settings_rev();
                state.persist_state();
            }
        }
        SettingsAction::RefreshProviderCatalog { workspace_id } => {
            state.request_provider_catalog_refresh(&workspace_id, false);
        }
        SettingsAction::RefreshProviderModels {
            workspace_id,
            provider,
        } => {
            state.request_provider_models_refresh(&workspace_id, &provider);
        }
        SettingsAction::SetProviderApiKey {
            workspace_id,
            provider,
            api_key,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let method_id = state
                .resolve_provider_api_key_method(&provider)
                .unwrap_or_else(|| "api_key".to_string());
            let provider_key = provider.clone();
            let params = ProviderAuthSetApiKeyParams {
                cwd,
                provider,
                method_id,
                api_key,
            };
            if let Some(req_id) = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/auth/setApiKey",
                &params,
                false,
            ) {
                state
                    .pending_provider_api_key_rpcs
                    .insert(req_id, (workspace_id, provider_key));
            }
        }
        SettingsAction::SetProviderApiKeyForMethod {
            workspace_id,
            provider,
            method_id,
            api_key,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let provider_key = provider.clone();
            let params = ProviderAuthSetApiKeyParams {
                cwd,
                provider,
                method_id,
                api_key,
            };
            if let Some(req_id) = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/auth/setApiKey",
                &params,
                false,
            ) {
                state
                    .pending_provider_api_key_rpcs
                    .insert(req_id, (workspace_id, provider_key));
            }
        }
        SettingsAction::SetProviderConfigForMethod {
            workspace_id,
            provider,
            method_id,
            values,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderAuthSetConfigParams {
                cwd,
                provider,
                method_id,
                values,
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/auth/setConfig",
                &params,
                false,
            );
        }
        SettingsAction::StartProviderAuth {
            workspace_id,
            provider,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let Some(method_id) = state.resolve_provider_oauth_method(&provider) else {
                return;
            };
            let params = ProviderAuthAuthorizeParams {
                cwd,
                provider,
                method_id,
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/auth/authorize",
                &params,
                false,
            );
        }
        SettingsAction::CompleteProviderAuthCallback {
            workspace_id,
            provider,
            method_id,
            callback_input,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let trimmed = callback_input.trim();
            let params = ProviderAuthCallbackParams {
                cwd,
                provider,
                method_id,
                code: (!trimmed.is_empty()).then(|| trimmed.to_string()),
            };
            // Browser-based OAuth (e.g. Codex ChatGPT login) allows up to 5 minutes on the server.
            let _ = state.send_ws_typed_with_timeout(
                &workspace_id,
                "cowork/provider/auth/callback",
                &params,
                Some(330_000),
                false,
            );
        }
        SettingsAction::SetProviderConfig {
            workspace_id,
            provider,
            config,
        } => {
            let method_id = match state.resolve_provider_config_method(&provider) {
                Ok(id) => id,
                Err(message) => {
                    state.last_auth_result = Some(json!({
                        "ok": false,
                        "provider": provider,
                        "message": message.clone(),
                    }));
                    state
                        .workspace_runtime_by_id
                        .entry(workspace_id)
                        .or_default()
                        .provider_errors
                        .insert("cowork/provider/auth/setConfig".into(), message);
                    return;
                }
            };
            let cwd = state.workspace_path(&workspace_id);
            let values: HashMap<String, String> = config
                .as_object()
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| {
                            v.as_str()
                                .map(|s| (k.clone(), s.to_string()))
                                .or_else(|| (!v.is_null()).then(|| (k.clone(), v.to_string())))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let params = ProviderAuthSetConfigParams {
                cwd,
                provider,
                method_id,
                values,
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/auth/setConfig",
                &params,
                false,
            );
        }
        SettingsAction::LogoutProvider {
            workspace_id,
            provider,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderAuthLogoutParams { cwd, provider };
            let _ =
                state.send_ws_typed(&workspace_id, "cowork/provider/auth/logout", &params, false);
        }
        SettingsAction::SetModelEnabled {
            workspace_id,
            provider,
            model,
            enabled,
        } => {
            state.apply_models_enabled_mutation(workspace_id, provider, vec![(model, enabled)]);
        }
        SettingsAction::SetModelsEnabled {
            workspace_id,
            provider,
            models,
        } => {
            state.apply_models_enabled_mutation(workspace_id, provider, models);
        }
        SettingsAction::SetModelCompaction {
            workspace_id,
            provider,
            model,
            compaction,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let compaction = match compaction {
                cowork_config::ModelCompactionMode::Disabled => {
                    ProviderModelCompactionMode::Disabled
                }
                cowork_config::ModelCompactionMode::Auto => ProviderModelCompactionMode::Auto,
            };
            let params = ProviderModelSetCompactionParams {
                cwd,
                provider,
                model,
                compaction,
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/model/setCompaction",
                &params,
                false,
            );
        }
        SettingsAction::AddCustomModel {
            workspace_id,
            provider,
            model_id,
            ..
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderCustomModelAddParams {
                cwd,
                provider,
                model_id,
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/customModel/add",
                &params,
                false,
            );
        }
        SettingsAction::DeleteCustomModel {
            workspace_id,
            provider,
            model_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderCustomModelDeleteParams {
                cwd,
                provider,
                model_id,
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/customModel/delete",
                &params,
                false,
            );
        }
        SettingsAction::ResetProviderModelPreferences {
            workspace_id,
            provider,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderModelResetEnabledParams { cwd, provider };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/model/resetEnabled",
                &params,
                false,
            );
        }
        SettingsAction::CheckLmStudioStatus {
            workspace_id,
            base_url,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderLmStudioLocalStatusParams { cwd, base_url };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/lmstudio/local/status",
                &params,
                true,
            );
        }
        SettingsAction::StartLmStudio {
            workspace_id,
            base_url,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderLmStudioLocalStartParams {
                cwd,
                base_url,
                timeout_ms: None,
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/lmstudio/local/start",
                &params,
                false,
            );
        }
        SettingsAction::SetLmStudioEnabled {
            workspace_id,
            enabled,
        } => {
            state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                workspace_id,
                defaults: json!({ "lmStudioEnabled": enabled }),
            }));
        }
        SettingsAction::SetLmStudioModelVisible { model_id, visible } => {
            if crate::native::persistence::set_lmstudio_model_hidden(
                &mut state.desktop_settings.lmstudio_hidden_models,
                &model_id,
                !visible,
            ) {
                state.bump_settings_rev();
                state.persist_state();
            }
        }
        SettingsAction::CheckCodexAppServer { workspace_id } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderCodexAppServerStatusParams {
                cwd,
                check_latest: Some(true),
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/codexAppServer/status",
                &params,
                true,
            );
        }
        SettingsAction::UpdateCodexAppServer {
            workspace_id,
            force,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderCodexAppServerUpdateParams {
                cwd,
                force: Some(force),
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/codexAppServer/update",
                &params,
                false,
            );
        }
        SettingsAction::CheckProviderRuntime {
            workspace_id,
            provider,
            check_latest,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderRuntimeStatusParams {
                cwd,
                provider: provider.clone(),
                check_latest: Some(check_latest),
            };
            if let Some(req_id) = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/runtime/status",
                &params,
                true,
            ) {
                state
                    .pending_provider_runtime_status_rpcs
                    .insert(req_id, (workspace_id, provider));
            }
        }
        SettingsAction::UpdateProviderRuntime {
            workspace_id,
            provider,
            force,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ProviderRuntimeUpdateParams {
                cwd,
                provider,
                force: Some(force),
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/provider/runtime/update",
                &params,
                false,
            );
        }
        SettingsAction::UpdateWorkspaceDefaults {
            workspace_id,
            defaults,
        } => {
            let target_ids = state.resolve_workspace_settings_target_ids(&workspace_id);
            let patch_provider = defaults
                .get("defaultProvider")
                .or_else(|| defaults.get("provider"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let patch_model = defaults
                .get("defaultModel")
                .or_else(|| defaults.get("model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let enable_mcp = defaults
                .get("defaultEnableMcp")
                .or_else(|| defaults.get("enableMcp"))
                .and_then(Value::as_bool);
            let config_map = defaults
                .as_object()
                .map(build_session_defaults_config_map)
                .filter(|m| !m.is_empty());

            // Resolve the effective `(provider, model)` pair from the primary target first so
            // every workspace in the shared/grouped scope receives the same coherent selection.
            let primary_prev_provider = state
                .workspaces
                .iter()
                .find(|w| w.id == workspace_id)
                .and_then(|w| w.default_provider.clone());
            let (shared_provider, shared_model) =
                match (patch_provider.clone(), patch_model.clone()) {
                    (Some(p), Some(m)) => (Some(p), Some(m)),
                    (None, Some(m)) => {
                        let provider =
                            state.resolve_effective_provider_for_model(&workspace_id, &m);
                        if provider.is_some() {
                            (provider, Some(m))
                        } else {
                            (None, None)
                        }
                    }
                    (Some(p), None) => {
                        let model = state.resolve_effective_model_for_provider(
                            &workspace_id,
                            &p,
                            primary_prev_provider.as_deref(),
                        );
                        if model.is_some() {
                            (Some(p), model)
                        } else {
                            (None, None)
                        }
                    }
                    (None, None) => (None, None),
                };

            let mut restarts_for_yolo: Vec<(String, String, bool)> = Vec::new();
            let mut rpcs_to_send: Vec<(String, SessionDefaultsApplyParams)> = Vec::new();
            let active_tid = state.nav.current().active_thread_id.clone();
            let mut workspaces_updated = false;

            for target_ws_id in target_ids {
                let cwd = state.workspace_path(&target_ws_id);
                let prev_provider = state
                    .workspaces
                    .iter()
                    .find(|w| w.id == target_ws_id)
                    .and_then(|w| w.default_provider.clone());
                if let Some(ws) = state.workspaces.iter_mut().find(|w| w.id == target_ws_id)
                    && let Some(obj) = defaults.as_object()
                {
                    let prev_yolo = ws.yolo;
                    apply_defaults_obj_to_workspace(ws, obj, false);
                    workspaces_updated = true;
                    if ws.yolo != prev_yolo {
                        restarts_for_yolo.push((target_ws_id.clone(), ws.path.clone(), ws.yolo));
                    }
                }
                let (resolved_provider, resolved_model) = if shared_provider.is_some()
                    && shared_model.is_some()
                {
                    (shared_provider.clone(), shared_model.clone())
                } else {
                    match (patch_provider.clone(), patch_model.clone()) {
                        (Some(p), Some(m)) => (Some(p), Some(m)),
                        (None, Some(m)) => {
                            let p = state.resolve_effective_provider_for_model(&target_ws_id, &m);
                            if p.is_some() {
                                (p, Some(m))
                            } else {
                                (None, None)
                            }
                        }
                        (Some(p), None) => {
                            let m = state.resolve_effective_model_for_provider(
                                &target_ws_id,
                                &p,
                                prev_provider.as_deref(),
                            );
                            if m.is_some() {
                                (Some(p), m)
                            } else {
                                (None, None)
                            }
                        }
                        (None, None) => (None, None),
                    }
                };
                if let (Some(pid), Some(mid)) = (&resolved_provider, &resolved_model)
                    && let Some(ws) = state.workspaces.iter_mut().find(|w| w.id == target_ws_id)
                {
                    if ws
                        .default_provider
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                    {
                        ws.default_provider = Some(pid.clone());
                        workspaces_updated = true;
                    }
                    if ws
                        .default_model
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                    {
                        ws.default_model = Some(mid.clone());
                        workspaces_updated = true;
                    }
                }
                let scoped_thread_id = active_tid.clone().filter(|tid| {
                    state
                        .threads
                        .iter()
                        .find(|t| t.id == *tid)
                        .is_some_and(|t| {
                            t.workspace_id == target_ws_id && !t.draft && t.source_task_id.is_none()
                        })
                });
                rpcs_to_send.push((
                    target_ws_id,
                    SessionDefaultsApplyParams {
                        cwd,
                        thread_id: scoped_thread_id,
                        provider: resolved_provider,
                        model: resolved_model,
                        enable_mcp,
                        config: config_map.clone(),
                    },
                ));
            }

            if workspaces_updated {
                state.bump_workspaces_rev();
            }
            state.persist_state();
            let restarting_ids: HashSet<String> = restarts_for_yolo
                .iter()
                .map(|(ws_id, _, _)| ws_id.clone())
                .collect();
            for (target_ws_id, params) in rpcs_to_send {
                state.enqueue_pending_workspace_defaults(&target_ws_id, params);
                if restarting_ids.contains(&target_ws_id) {
                    // The yolo restart below will reconnect this workspace and flush the
                    // merged defaults once `apply_ws_initialized` runs.
                    continue;
                }
                if state.is_workspace_ws_connected(&target_ws_id) {
                    state.flush_pending_workspace_defaults(&target_ws_id, false);
                } else {
                    state.ensure_workspace_server_started(&target_ws_id);
                }
            }
            if !restarts_for_yolo.is_empty() {
                for (ws_id, path, yolo) in restarts_for_yolo {
                    state.send_native(NativeCommand::StopWorkspaceServer {
                        workspace_id: ws_id.clone(),
                    });
                    state.send_native(NativeCommand::StartWorkspaceServer {
                        workspace_id: ws_id,
                        path,
                        yolo,
                    });
                }
            } else {
                state.refresh_creation_preflight();
            }
        }
        SettingsAction::UpsertMcpServer {
            workspace_id,
            name,
            config,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut server_obj = config.as_object().cloned().unwrap_or_default();
            let source = server_obj
                .remove("source")
                .and_then(|v| v.as_str().map(str::to_string));
            let previous_name = server_obj
                .remove("previousName")
                .and_then(|v| v.as_str().map(str::to_string));
            server_obj
                .entry("name".to_string())
                .or_insert_with(|| Value::String(name));
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("server".to_string(), Value::Object(server_obj));
            if let Some(src) = source {
                body.insert("source".to_string(), Value::String(src));
            }
            if let Some(prev) = previous_name {
                body.insert("previousName".to_string(), Value::String(prev));
            }
            let req_id = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/upsert",
                Value::Object(body),
                false,
            );
            state.pending_mcp_upsert_rpc = Some((req_id, workspace_id));
            state.settings_ui.mcp_editor_saving = true;
            state.settings_ui.mcp_editor_error = None;
        }
        SettingsAction::DeleteMcpServer { workspace_id, name } => {
            let cwd = state.workspace_path(&workspace_id);
            let matching_sources: Vec<String> = state
                .mcp_servers_for_workspace(&workspace_id)
                .iter()
                .filter(|s| s.name == name)
                .filter_map(|s| s.source.clone())
                .collect();
            let source = if matching_sources.len() == 1 {
                Some(matching_sources[0].clone())
            } else {
                None
            };
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("name".to_string(), Value::String(name));
            if let Some(src) = source {
                body.insert("source".to_string(), Value::String(src));
            }
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/delete",
                Value::Object(body),
                false,
            );
        }
        SettingsAction::UpsertScopedMcpServer {
            workspace_id,
            name,
            source,
            previous_name,
            server,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut server_obj = server.as_object().cloned().unwrap_or_default();
            server_obj
                .entry("name".to_string())
                .or_insert_with(|| Value::String(name));
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("source".to_string(), Value::String(source));
            body.insert("server".to_string(), Value::Object(server_obj));
            if let Some(prev) = previous_name.filter(|s| !s.trim().is_empty()) {
                body.insert("previousName".to_string(), Value::String(prev));
            }
            let req_id = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/upsert",
                Value::Object(body),
                false,
            );
            state.pending_mcp_upsert_rpc = Some((req_id, workspace_id));
            state.settings_ui.mcp_editor_saving = true;
            state.settings_ui.mcp_editor_error = None;
        }
        SettingsAction::DeleteScopedMcpServer {
            workspace_id,
            name,
            source,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/delete",
                json!({ "cwd": cwd, "name": name, "source": source }),
                false,
            );
        }
        SettingsAction::SetMcpServerEnabled {
            workspace_id,
            name,
            source,
            enabled,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut params =
                state.build_mcp_target_params(&workspace_id, cwd.as_deref(), &name, &source);
            params.insert("enabled".to_string(), json!(enabled));
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/setEnabled",
                Value::Object(params),
                false,
            );
        }
        SettingsAction::SetMcpServerApiKey {
            workspace_id,
            name,
            source,
            api_key,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut params =
                state.build_mcp_target_params(&workspace_id, cwd.as_deref(), &name, &source);
            params.insert("apiKey".to_string(), json!(api_key));
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/auth/setApiKey",
                Value::Object(params),
                false,
            );
        }
        SettingsAction::ValidateMcpServer {
            workspace_id,
            name,
            source,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params =
                state.build_mcp_target_params(&workspace_id, cwd.as_deref(), &name, &source);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/validate",
                Value::Object(params),
                false,
            );
        }
        SettingsAction::AuthorizeMcpOAuth {
            workspace_id,
            name,
            source,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params =
                state.build_mcp_target_params(&workspace_id, cwd.as_deref(), &name, &source);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/auth/authorize",
                Value::Object(params),
                false,
            );
        }
        SettingsAction::CompleteMcpOAuthCallback {
            workspace_id,
            name,
            source,
            callback_url,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut params =
                state.build_mcp_target_params(&workspace_id, cwd.as_deref(), &name, &source);
            params.insert("code".to_string(), json!(callback_url));
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/mcp/server/auth/callback",
                Value::Object(params),
                false,
            );
        }
        SettingsAction::UpsertSubagent {
            workspace_id,
            profile,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let scope = profile
                .scope
                .clone()
                .filter(|s| s == "global" || s == "workspace")
                .unwrap_or_else(|| "workspace".to_string());
            let base_role = profile
                .tool_preset
                .clone()
                .filter(|r| {
                    matches!(
                        r.as_str(),
                        "default" | "explorer" | "research" | "worker" | "reviewer"
                    )
                })
                .unwrap_or_else(|| "default".to_string());
            let existing = state
                .agent_profiles_catalog_for_workspace(&workspace_id)
                .profiles
                .iter()
                .find(|e| e.profile.id == profile.id && e.scope == scope)
                .map(|e| &e.profile);
            let input = AgentProfileUpsertInputWire {
                scope,
                id: profile.id,
                display_name: profile.name,
                description: profile.description,
                enabled: existing.map(|e| e.enabled).unwrap_or(true),
                base_role,
                prompt: profile.system_prompt,
                allowed_built_in_tools: profile.allowed_tools,
                allowed_mcp_servers: existing
                    .map(|e| e.allowed_mcp_servers.clone())
                    .unwrap_or_default(),
                skill_names: existing.map(|e| e.skill_names.clone()).unwrap_or_default(),
                model: profile.model.filter(|m| !m.trim().is_empty()),
                reasoning_effort: profile.reasoning_effort.filter(|r| !r.trim().is_empty()),
                default_task_type: existing.and_then(|e| e.default_task_type.clone()),
                default_context_mode: existing.and_then(|e| e.default_context_mode.clone()),
            };
            let profile_payload = build_agent_profile_upsert_payload(&input);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/agentProfiles/upsert",
                json!({ "cwd": cwd, "profile": profile_payload }),
                false,
            );
        }
        SettingsAction::DeleteSubagent { workspace_id, id } => {
            let cwd = state.workspace_path(&workspace_id);
            let scope = state
                .agent_profiles_catalog_for_workspace(&workspace_id)
                .profiles
                .iter()
                .find(|p| p.profile.id == id)
                .map(|p| p.scope.clone())
                .or_else(|| {
                    state
                        .subagents_for_workspace(&workspace_id)
                        .iter()
                        .find(|p| p.id == id)
                        .and_then(|p| p.scope.clone())
                })
                .unwrap_or_else(|| "workspace".to_string());
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/agentProfiles/delete",
                json!({ "cwd": cwd, "scope": scope, "id": id }),
                false,
            );
        }
        SettingsAction::ReadAgentProfilesCatalog { workspace_id } => {
            state.ensure_workspace_server_started(&workspace_id);
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/agentProfiles/catalog/read",
                json!({ "cwd": cwd }),
                true,
            );
        }
        SettingsAction::UpsertAgentProfile {
            workspace_id,
            input,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let profile_payload = build_agent_profile_upsert_payload(&input);
            let req_id = state.send_ws_request(
                &workspace_id,
                "cowork/agentProfiles/upsert",
                json!({ "cwd": cwd, "profile": profile_payload }),
                false,
            );
            state.pending_agent_profile_upsert_rpc = Some((req_id, workspace_id));
            state.settings_ui.subagent_saving = true;
            state.settings_ui.subagent_save_error = None;
        }
        SettingsAction::DeleteAgentProfile {
            workspace_id,
            scope,
            id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/agentProfiles/delete",
                json!({ "cwd": cwd, "scope": scope, "id": id }),
                false,
            );
        }
        SettingsAction::SetAgentProfileWorkspaceAvailability {
            workspace_id,
            id,
            disabled,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/agentProfiles/workspaceAvailability/set",
                json!({ "cwd": cwd, "id": id, "disabled": disabled }),
                false,
            );
        }
        SettingsAction::CopyAgentProfile {
            workspace_id,
            id,
            target_scope,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/agentProfiles/copy",
                json!({ "cwd": cwd, "copy": { "sourceRef": id, "targetScope": target_scope } }),
                false,
            );
        }
        SettingsAction::CopyAgentProfileNamed {
            workspace_id,
            source_ref,
            target_scope,
            target_id,
            target_display_name,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut copy = serde_json::Map::new();
            copy.insert("sourceRef".to_string(), Value::String(source_ref));
            copy.insert("targetScope".to_string(), Value::String(target_scope));
            if let Some(tid) = target_id.filter(|s| !s.trim().is_empty()) {
                copy.insert("targetId".to_string(), Value::String(tid));
            }
            if let Some(tdn) = target_display_name.filter(|s| !s.trim().is_empty()) {
                copy.insert("targetDisplayName".to_string(), Value::String(tdn));
            }
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/agentProfiles/copy",
                json!({ "cwd": cwd, "copy": copy }),
                false,
            );
        }
        SettingsAction::UpsertMemory {
            workspace_id,
            key,
            content,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let scope = state
                .scoped_memories_for_workspace(&workspace_id)
                .into_iter()
                .find(|m| m.id == key && !m.scope.is_empty())
                .map(|m| m.scope)
                .unwrap_or_else(|| "workspace".to_string());
            let params = MemoryUpsertParams {
                cwd,
                scope,
                id: (!key.is_empty()).then_some(key),
                content,
                mode: Some("upsert".to_string()),
            };
            let _ = state.send_ws_typed(&workspace_id, "cowork/memory/upsert", &params, false);
        }
        SettingsAction::DeleteMemory { workspace_id, key } => {
            let cwd = state.workspace_path(&workspace_id);
            let scope = state
                .scoped_memories_for_workspace(&workspace_id)
                .into_iter()
                .find(|m| m.id == key && !m.scope.is_empty())
                .map(|m| m.scope)
                .unwrap_or_else(|| "workspace".to_string());
            let params = MemoryDeleteParams {
                cwd,
                scope,
                id: key,
            };
            let _ = state.send_ws_typed(&workspace_id, "cowork/memory/delete", &params, false);
        }
        SettingsAction::ReadMemories {
            workspace_id,
            scope,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = MemoryListParams { cwd, scope };
            let _ = state.send_ws_typed(&workspace_id, "cowork/memory/list", &params, true);
        }
        SettingsAction::UpsertScopedMemory {
            workspace_id,
            scope,
            id,
            content,
            mode,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let normalized_scope = if scope == "user" {
                "user".to_string()
            } else {
                "workspace".to_string()
            };
            let normalized_mode = match mode.as_deref() {
                Some("create") => Some("create".to_string()),
                Some("upsert") => Some("upsert".to_string()),
                _ => Some("upsert".to_string()),
            };
            let params = MemoryUpsertParams {
                cwd,
                scope: normalized_scope,
                id: id.filter(|s| !s.trim().is_empty()),
                content,
                mode: normalized_mode,
            };
            if let Some(request_id) =
                state.send_ws_typed(&workspace_id, "cowork/memory/upsert", &params, false)
            {
                state.pending_memory_upsert_rpc = Some(PendingMemoryEditorSave {
                    request_id,
                    workspace_id,
                    editor_generation: state.settings_ui.memory_editor_generation,
                    draft_fingerprint: state.settings_ui.memory_editor_fingerprint(),
                });
            }
        }
        SettingsAction::DeleteScopedMemory {
            workspace_id,
            scope,
            id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let normalized_scope = if scope == "user" {
                "user".to_string()
            } else {
                "workspace".to_string()
            };
            let params = MemoryDeleteParams {
                cwd,
                scope: normalized_scope,
                id,
            };
            let _ = state.send_ws_typed(&workspace_id, "cowork/memory/delete", &params, false);
        }
        SettingsAction::UpsertAdvancedMemory {
            workspace_id,
            entry,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut payload = entry.as_object().cloned().unwrap_or_default();
            if let Some(c) = cwd {
                payload.entry("cwd".to_string()).or_insert(Value::String(c));
            }
            let request_id = state.send_ws_request(
                &workspace_id,
                "cowork/memory/advanced/upsert",
                Value::Object(payload),
                false,
            );
            state.pending_advanced_memory_upsert_rpc = Some(PendingMemoryEditorSave {
                request_id,
                workspace_id,
                editor_generation: state.settings_ui.advanced_memory_editor_generation,
                draft_fingerprint: state.settings_ui.advanced_memory_editor_fingerprint(),
            });
        }
        SettingsAction::DeleteAdvancedMemory { workspace_id, id } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = MemoryAdvancedDeleteParams { cwd, slug: id };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/memory/advanced/delete",
                &params,
                false,
            );
        }
        SettingsAction::RefreshSkillImprovementStatus { workspace_id } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/skills/improvement/status",
                json!({ "cwd": cwd }),
                true,
            );
        }
        SettingsAction::RunSkillImprovement { workspace_id } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/skills/improvement/run",
                json!({ "cwd": cwd }),
                false,
            );
        }
        SettingsAction::RestoreSkillImprovement {
            workspace_id,
            skill_name,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/skills/improvement/restore",
                json!({ "cwd": cwd, "skillName": skill_name }),
                false,
            );
        }
        SettingsAction::RefreshPluginsAndSkills { workspace_id } => {
            let cwd = state.workspace_path(&workspace_id);
            let c = json!({ "cwd": cwd });
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/plugins/catalog/read",
                c.clone(),
                true,
            );
            let _ = state.send_ws_request(&workspace_id, "cowork/skills/list", c.clone(), true);
            let _ =
                state.send_ws_request(&workspace_id, "cowork/skills/catalog/read", c.clone(), true);
            let _ =
                state.send_ws_request(&workspace_id, "cowork/marketplaces/read", c.clone(), true);
            let _ = state.send_ws_request(&workspace_id, "cowork/mcp/servers/read", c, true);
        }
        SettingsAction::InstallPlugin {
            workspace_id,
            mut params,
        } => {
            inject_cwd(&mut params, state.workspace_path(&workspace_id));
            let _ = state.send_ws_request(&workspace_id, "cowork/plugins/install", params, false);
        }
        SettingsAction::SetPluginEnabled {
            workspace_id,
            id,
            enabled,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let method = if enabled {
                "cowork/plugins/enable"
            } else {
                "cowork/plugins/disable"
            };
            let matching_scopes: Vec<String> = state
                .plugins_for_workspace(&workspace_id)
                .iter()
                .filter(|p| p.id == id)
                .filter_map(|p| p.scope.clone())
                .collect();
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("pluginId".to_string(), Value::String(id));
            if matching_scopes.len() == 1 {
                body.insert(
                    "scope".to_string(),
                    Value::String(matching_scopes[0].clone()),
                );
            }
            let _ = state.send_ws_request(&workspace_id, method, Value::Object(body), false);
        }
        SettingsAction::SetPluginEnabledScoped {
            workspace_id,
            id,
            scope,
            enabled,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let method = if enabled {
                "cowork/plugins/enable"
            } else {
                "cowork/plugins/disable"
            };
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("pluginId".to_string(), Value::String(id));
            if let Some(s) = scope.filter(|s| !s.trim().is_empty()) {
                body.insert("scope".to_string(), Value::String(s));
            }
            let _ = state.send_ws_request(&workspace_id, method, Value::Object(body), false);
        }
        SettingsAction::DeletePlugin { workspace_id, id } => {
            let cwd = state.workspace_path(&workspace_id);
            let matching_scopes: Vec<String> = state
                .plugins_for_workspace(&workspace_id)
                .iter()
                .filter(|p| p.id == id)
                .filter_map(|p| p.scope.clone())
                .collect();
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("pluginId".to_string(), Value::String(id));
            if matching_scopes.len() == 1 {
                body.insert(
                    "scope".to_string(),
                    Value::String(matching_scopes[0].clone()),
                );
            }
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/plugins/delete",
                Value::Object(body),
                false,
            );
        }
        SettingsAction::DeletePluginScoped {
            workspace_id,
            id,
            scope,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("pluginId".to_string(), Value::String(id));
            if let Some(s) = scope.filter(|s| !s.trim().is_empty()) {
                body.insert("scope".to_string(), Value::String(s));
            }
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/plugins/delete",
                Value::Object(body),
                false,
            );
        }
        SettingsAction::UpdatePlugin { workspace_id, id } => {
            let cwd = state.workspace_path(&workspace_id);
            let matching_scopes: Vec<String> = state
                .plugins_for_workspace(&workspace_id)
                .iter()
                .filter(|p| p.id == id)
                .filter_map(|p| p.scope.clone())
                .collect();
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("pluginId".to_string(), Value::String(id));
            if matching_scopes.len() == 1 {
                body.insert(
                    "scope".to_string(),
                    Value::String(matching_scopes[0].clone()),
                );
            }
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/plugins/update",
                Value::Object(body),
                false,
            );
        }
        SettingsAction::UpdatePluginScoped {
            workspace_id,
            id,
            scope,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut body = serde_json::Map::new();
            body.insert("cwd".to_string(), json!(cwd));
            body.insert("pluginId".to_string(), Value::String(id));
            if let Some(s) = scope.filter(|s| !s.trim().is_empty()) {
                body.insert("scope".to_string(), Value::String(s));
            }
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/plugins/update",
                Value::Object(body),
                false,
            );
        }
        SettingsAction::InstallSkill {
            workspace_id,
            mut params,
        } => {
            inject_cwd(&mut params, state.workspace_path(&workspace_id));
            let _ = state.send_ws_request(&workspace_id, "cowork/skills/install", params, false);
        }
        SettingsAction::SetSkillEnabled {
            workspace_id,
            name,
            enabled,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let method = if enabled {
                "cowork/skills/enable"
            } else {
                "cowork/skills/disable"
            };
            let _ = state.send_ws_request(
                &workspace_id,
                method,
                json!({ "cwd": cwd, "skillName": name }),
                false,
            );
        }
        SettingsAction::DeleteSkill { workspace_id, name } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/skills/delete",
                json!({ "cwd": cwd, "skillName": name }),
                false,
            );
        }
        SettingsAction::SetSkillInstallationEnabled {
            workspace_id,
            installation_id,
            enabled,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let method = if enabled {
                "cowork/skills/installation/enable"
            } else {
                "cowork/skills/installation/disable"
            };
            let _ = state.send_ws_request(
                &workspace_id,
                method,
                json!({ "cwd": cwd, "installationId": installation_id }),
                false,
            );
        }
        SettingsAction::DeleteSkillInstallation {
            workspace_id,
            installation_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/skills/installation/delete",
                json!({ "cwd": cwd, "installationId": installation_id }),
                false,
            );
        }
        SettingsAction::UpdateSkillInstallation {
            workspace_id,
            installation_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/skills/installation/update",
                json!({ "cwd": cwd, "installationId": installation_id }),
                false,
            );
        }
        SettingsAction::AddMarketplace { workspace_id, url } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/marketplaces/add",
                json!({ "cwd": cwd, "sourceInput": url }),
                false,
            );
        }
        SettingsAction::RemoveMarketplace { workspace_id, id } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/marketplaces/remove",
                json!({ "cwd": cwd, "id": id }),
                false,
            );
        }
        SettingsAction::RefreshOpenAiNativeConnectors { workspace_id } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ConnectorsOpenAiNativeRefreshParams { cwd };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/connectors/openai-native/refresh",
                &params,
                true,
            );
        }
        SettingsAction::SetOpenAiNativeConnectorEnabled {
            workspace_id,
            connector_id,
            enabled,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ConnectorsOpenAiNativeSetEnabledParams {
                cwd,
                connector_id,
                enabled,
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/connectors/openai-native/setEnabled",
                &params,
                false,
            );
        }
        SettingsAction::SetFeatureFlag { flag_id, enabled } => {
            if (state.is_packaged && !is_desktop_preference(&flag_id))
                || desktop_feature_env_override(&flag_id).is_some()
                || (!enabled && flag_id == "canvas" && state.has_unsaved_canvas_edits())
                || (!enabled && flag_id == "remoteAccess" && state.remote_access.running)
            {
                return;
            }
            state.feature_flag_overrides.insert(flag_id, enabled);
            state.feature_flags =
                resolve_feature_flags(state.is_packaged, &state.feature_flag_overrides);
            state.bump_settings_rev();
            state.persist_state();
        }
        SettingsAction::RefreshDiagnostics { workspace_id } => {
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/runtime/diagnostics/read",
                &RuntimeDiagnosticsReadParams {},
                true,
            );
        }
        SettingsAction::CheckLibreOfficeRuntime { workspace_id } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = RuntimeLibreOfficeCheckParams {
                cwd,
                smoke: Some(true),
            };
            let _ = state.send_ws_typed(
                &workspace_id,
                "cowork/runtime/libreoffice/check",
                &params,
                true,
            );
        }
        SettingsAction::CheckUpdates => {
            state.send_native(NativeCommand::CheckForUpdates);
        }
        SettingsAction::DownloadUpdate => {
            state.send_native(NativeCommand::DownloadUpdate);
        }
        SettingsAction::QuitAndInstallUpdate => {
            state.send_native(NativeCommand::QuitAndInstallUpdate);
        }
        SettingsAction::ListArchivedThreads { workspace_id } => {
            let cwd = state.workspace_path(&workspace_id);
            let params = ThreadListParams {
                cwd,
                project_id: Some(workspace_id.clone()),
                limit: None,
                offset: None,
            };
            let _ = state.send_ws_typed(&workspace_id, "thread/list", &params, true);
        }
        SettingsAction::ListBackups { workspace_id } => {
            state.refresh_workspace_backups(&workspace_id);
        }
        SettingsAction::CreateBackup {
            workspace_id,
            target_session_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/backups/workspace/checkpoint",
                json!({ "cwd": cwd, "targetSessionId": target_session_id }),
                false,
            );
        }
        SettingsAction::InspectBackup {
            workspace_id,
            target_session_id,
            checkpoint_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                    &workspace_id,
                    "cowork/backups/workspace/delta/read",
                    json!({ "cwd": cwd, "targetSessionId": target_session_id, "checkpointId": checkpoint_id }),
                    true,
                );
        }
        SettingsAction::DeleteBackup {
            workspace_id,
            target_session_id,
            checkpoint_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                    &workspace_id,
                    "cowork/backups/workspace/deleteCheckpoint",
                    json!({ "cwd": cwd, "targetSessionId": target_session_id, "checkpointId": checkpoint_id }),
                    false,
                );
        }
        SettingsAction::DeleteBackupEntry {
            workspace_id,
            target_session_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/backups/workspace/deleteEntry",
                json!({ "cwd": cwd, "targetSessionId": target_session_id }),
                false,
            );
        }
        SettingsAction::RestoreBackup {
            workspace_id,
            backup_id,
        } => {
            let (target_session_id, checkpoint_id) = match backup_id.split_once("::") {
                Some((sid, cp)) => (sid.to_string(), Some(cp.to_string())),
                None => (backup_id, None),
            };
            state.dispatch(Action::Settings(SettingsAction::RestoreBackupCheckpoint {
                workspace_id,
                target_session_id,
                checkpoint_id,
            }));
        }
        SettingsAction::RestoreBackupCheckpoint {
            workspace_id,
            target_session_id,
            checkpoint_id,
        } => {
            let cwd = state.workspace_path(&workspace_id);
            let mut params = Map::new();
            params.insert("cwd".to_string(), json!(cwd));
            params.insert("targetSessionId".to_string(), json!(target_session_id));
            if let Some(cp) = checkpoint_id.filter(|s| !s.is_empty()) {
                params.insert("checkpointId".to_string(), json!(cp));
            }
            let _ = state.send_ws_request(
                &workspace_id,
                "cowork/backups/workspace/restore",
                Value::Object(params),
                false,
            );
        }
        SettingsAction::PreviewConversationImport => conversation_import::scan(state),
        SettingsAction::ExecuteConversationImport => conversation_import::submit(state),
        SettingsAction::SetRemoteAccessEnabled(enabled) => {
            state.send_native(NativeCommand::SetRemoteAccessEnabled(enabled));
        }
        SettingsAction::RotateRemoteAccessSession => {
            state.send_native(NativeCommand::RotateRemoteAccessSession);
        }
        SettingsAction::RefreshRemoteAccess => {
            state.send_native(NativeCommand::RefreshRemoteAccessTrustedDevices);
        }
        SettingsAction::SetTrustedPhonePermission {
            phone_id,
            key,
            enabled,
        } => {
            if let Some(p) = state
                .remote_access
                .trusted_phones
                .iter_mut()
                .find(|p| p.id == phone_id)
            {
                p.permissions =
                    crate::views::settings::remote_access::update_phone_permission_string(
                        &p.permissions,
                        &key,
                        enabled,
                    );
            }
            state.send_native(NativeCommand::SetTrustedPhonePermission {
                phone_id,
                key,
                enabled,
            });
        }
        SettingsAction::ForgetTrustedPhone { phone_id } => {
            state
                .remote_access
                .trusted_phones
                .retain(|p| p.id != phone_id);
            state.send_native(NativeCommand::ForgetTrustedPhone(phone_id));
        }
        SettingsAction::RevokeAllTrustedPhones => {
            state.remote_access.trusted_phones.clear();
            state.send_native(NativeCommand::RevokeAllTrustedPhones);
        }
        SettingsAction::UpdatePrivacyTelemetry(privacy) => {
            state.desktop_settings.privacy_telemetry = privacy;
            state.bump_settings_rev();
            state.persist_state();
        }
        SettingsAction::RefreshTelemetryStatus => {
            state.send_native(NativeCommand::RefreshTelemetryStatus);
        }
        SettingsAction::ExportDiagnosticsBundle => {
            state.send_native(NativeCommand::ExportDiagnosticsBundle);
        }
        SettingsAction::OpenLogsFolder => {
            state.send_native(NativeCommand::OpenLogsFolder);
        }
        SettingsAction::RevealDiagnosticsBundle { path } => {
            let target = path.or_else(|| state.diagnostics_bundle.as_ref().map(|b| b.path.clone()));
            state.send_native(NativeCommand::RevealDiagnosticsBundle(target));
        }
        SettingsAction::UploadDiagnosticsBundle { path, confirmed } => {
            let target = path.or_else(|| state.diagnostics_bundle.as_ref().map(|b| b.path.clone()));
            state.send_native(NativeCommand::UploadDiagnosticsBundle {
                path: target,
                confirmed,
            });
        }
        SettingsAction::RestartOnboarding => {
            state.onboarding = OnboardingState::default();
            state.shell_ui.reset_onboarding_transient();
            state.bump_settings_rev();
            if state.route().view == ViewId::Settings {
                if state.nav.can_go_back() {
                    state.nav.go_back();
                } else {
                    let target = state.route().last_non_settings_view;
                    state.nav.update(NavigationPatch {
                        view: Some(target),
                        ..Default::default()
                    });
                }
            }
            state.persist_state();
        }
    }
}
