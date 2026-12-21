use super::super::*;

#[test]
fn a_projected_user_item_for_one_original_shrinks_the_joined_retry() {
    let mut rt = ThreadRuntime::default();
    let failed = |text: &str, cid: &str| ComposerSubmissionState {
        message: PendingThreadMessage {
            text: text.to_string(),
            client_message_id: Some(cid.to_string()),
            ..PendingThreadMessage::default()
        },
        status: ComposerSubmissionStatus::Failed("lost".to_string()),
        merged_from: Vec::new(),
    };
    rt.composer_submission = merge_failed_submissions(vec![
        failed("one", "cid-1"),
        failed("two", "cid-2"),
        failed("three", "cid-3"),
    ]);
    // Joining an earlier join again keeps the originals flat and once each.
    rt.composer_submission = merge_failed_submissions(vec![rt.composer_submission.take().unwrap()]);
    assert_eq!(
        rt.composer_submission.as_ref().unwrap().merged_from.len(),
        3
    );

    let removed = rt.remove_submission_by_client_id("cid-2").unwrap();
    assert_eq!(removed.message.text, "two");
    let sub = rt.composer_submission.as_ref().unwrap();
    assert_eq!(sub.message.text, "one\n\nthree");
    assert_eq!(sub.merged_from.len(), 2);

    rt.remove_submission_by_client_id("cid-1").unwrap();
    let sub = rt.composer_submission.as_ref().unwrap();
    assert_eq!(sub.message.text, "three");
    assert_eq!(sub.message.client_message_id.as_deref(), Some("cid-3"));
    assert!(sub.merged_from.is_empty());

    rt.remove_submission_by_client_id("cid-3").unwrap();
    assert!(rt.composer_submission.is_none());
}

#[test]
fn installed_plugin_catalogs_are_scoped_per_workspace_and_preserve_canonical_names() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2));
    state.active_workspace_id = Some("ws-a".to_string());

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: 1,
        method: "cowork/plugins/catalog/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "plugins_catalog",
                "catalog": {
                    "plugins": [{
                        "id": "plug-alpha",
                        "name": "plug-alpha",
                        "displayName": "Alpha Plugin",
                        "scope": "workspace",
                        "enabled": true
                    }],
                    "availablePlugins": [{ "id": "avail-a", "name": "avail-a" }],
                    "warnings": ["warn-a"]
                }
            }
        })),
    });

    // Background response from ws-b must NOT overwrite active ws-a's plugin catalog.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-b".to_string(),
        request_id: 2,
        method: "cowork/plugins/catalog/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "plugins_catalog",
                "catalog": {
                    "plugins": [{
                        "id": "plug-beta",
                        "name": "plug-beta",
                        "displayName": "Beta Plugin",
                        "scope": "user",
                        "enabled": true
                    }],
                    "availablePlugins": [{ "id": "avail-b", "name": "avail-b" }],
                    "warnings": ["warn-b"]
                }
            }
        })),
    });

    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.plugins[0].name, "plug-alpha");
    assert_eq!(state.plugins[0].display_label(), "Alpha Plugin");
    assert_eq!(state.plugins_for_workspace("ws-a")[0].id, "plug-alpha");
    assert_eq!(state.plugins_for_workspace("ws-b")[0].id, "plug-beta");
    assert_eq!(state.plugin_catalog_warnings, vec!["warn-a"]);

    // Mention extraction resolves canonical `@plug-alpha` (matching harness MentionResolver).
    let catalog = crate::views::chat::model::build_mention_catalog(&[], &state.plugins);
    let refs =
        crate::views::chat::model::extract_references_from_text("Use @plug-alpha here", &catalog);
    assert_eq!(
        refs,
        vec![TurnReference {
            kind: "plugin".to_string(),
            name: "plug-alpha".to_string(),
        }]
    );

    // Switching active workspace to ws-b swaps active plugins and clears stale modal selection.
    state.settings_ui.selected_plugin_id = Some("plug-alpha".to_string());
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-b".to_string(),
    )));
    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.plugins[0].name, "plug-beta");
    assert_eq!(state.plugins[0].display_label(), "Beta Plugin");
    assert_eq!(state.plugin_catalog_warnings, vec!["warn-b"]);
    assert!(state.settings_ui.selected_plugin_id.is_none());

    // Scoped plugin enable targeting ws-a resolves ws-a's plugin scope even while ws-b is active.
    state.dispatch(Action::Settings(SettingsAction::SetPluginEnabled {
        workspace_id: "ws-a".to_string(),
        id: "plug-alpha".to_string(),
        enabled: false,
    }));
    let ws_a_req = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                workspace_id,
                method,
                params,
                ..
            } if workspace_id == "ws-a" && method == "cowork/plugins/disable" => {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("disable sent to ws-a");
    assert_eq!(ws_a_req["pluginId"], "plug-alpha");
    assert_eq!(ws_a_req["scope"], "workspace");
}

#[test]
fn workflow_progress_decodes_nested_payload_and_snapshot_runs() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.active_workspace_id = Some("ws-1".to_string());

    state.apply_ws_notification(
        "ws-1",
        "cowork/session/workflowProgress",
        json!({
            "type": "workflow_progress",
            "sessionId": "th-1",
            "progress": {
                "runId": "wf-run-1",
                "name": "nightly-audit",
                "phases": ["scan", "summarize"],
                "currentPhase": "scan",
                "agents": [
                    { "index": 0, "label": "worker-1", "phase": "scan", "state": "completed" },
                    { "index": 1, "label": "worker-2", "phase": "scan", "state": "running" }
                ],
                "logs": ["started scan"],
                "spentUsd": 0.04,
                "outcome": null
            }
        }),
    );
    assert_eq!(state.workflow_runs.len(), 1);
    assert_eq!(state.workflow_runs[0].id, "wf-run-1");
    assert_eq!(state.workflow_runs[0].workflow_name, "nightly-audit");
    assert_eq!(state.workflow_runs[0].status, "running");
    assert!(state.workflow_runs[0].finished_at.is_none());
    assert_eq!(
        state.workflow_runs[0].summary.as_deref(),
        Some("Phase: scan · 1/2 agents")
    );

    // Terminal update populates outcome and finished_at.
    state.apply_ws_notification(
        "ws-1",
        "cowork/session/workflowProgress",
        json!({
            "type": "workflow_progress",
            "sessionId": "th-1",
            "progress": {
                "runId": "wf-run-1",
                "name": "nightly-audit",
                "phases": ["scan", "summarize"],
                "currentPhase": "summarize",
                "agents": [],
                "logs": ["done"],
                "spentUsd": 0.09,
                "outcome": "completed"
            }
        }),
    );
    assert_eq!(state.workflow_runs[0].status, "completed");
    assert!(state.workflow_runs[0].finished_at.is_some());

    // Snapshot hydration (`coworkSnapshot.workflowRuns`) populates workflow_runs too.
    state.apply_thread_snapshot_response(
        "ws-1",
        &json!({
            "coworkSnapshot": {
                "sessionId": "th-1",
                "lastEventSeq": 3,
                "workflowRuns": [{
                    "runId": "wf-run-2",
                    "name": "release-check",
                    "phases": [],
                    "currentPhase": null,
                    "agents": [],
                    "logs": [],
                    "spentUsd": 0.01,
                    "error": "lint failed",
                    "outcome": "failed"
                }]
            }
        }),
    );
    let snap_run = state
        .workflow_runs
        .iter()
        .find(|r| r.id == "wf-run-2")
        .expect("workflow run hydrated from snapshot");
    assert_eq!(snap_run.workflow_name, "release-check");
    assert_eq!(snap_run.status, "failed");
    assert_eq!(snap_run.summary.as_deref(), Some("lint failed"));
}

#[test]
fn skill_catalogs_stay_isolated_per_workspace() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2));
    state.active_workspace_id = Some("ws-b".to_string());

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-b".to_string(),
        request_id: 1,
        method: "cowork/skills/catalog/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "skills_catalog",
                "catalog": {
                    "installations": [{
                        "installationId": "inst-b",
                        "name": "beta-skill",
                        "scope": "project",
                        "enabled": true,
                        "writable": true
                    }],
                    "effectiveSkills": [{ "name": "beta-skill", "scope": "project" }],
                    "availableSkills": [{ "name": "avail-b", "installed": false }]
                }
            }
        })),
    });

    // Delayed response from ws-a must not overwrite active ws-b skills catalog.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: 2,
        method: "cowork/skills/catalog/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "skills_catalog",
                "catalog": {
                    "installations": [{
                        "installationId": "inst-a",
                        "name": "alpha-skill",
                        "scope": "project",
                        "enabled": true,
                        "writable": true
                    }],
                    "effectiveSkills": [{ "name": "alpha-skill", "scope": "project" }],
                    "availableSkills": [{ "name": "avail-a", "installed": false }]
                }
            }
        })),
    });

    assert_eq!(state.skills.len(), 1);
    assert_eq!(state.skills[0].name, "beta-skill");
    assert_eq!(
        state.skill_installations_for_workspace("ws-b")[0]["installationId"],
        "inst-b"
    );
    assert_eq!(
        state.skill_installations_for_workspace("ws-a")[0]["installationId"],
        "inst-a"
    );

    state.settings_ui.selected_skill_id = Some("inst-b".to_string());
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-a".to_string(),
    )));
    assert_eq!(state.skills.len(), 1);
    assert_eq!(state.skills[0].name, "alpha-skill");
    assert!(state.settings_ui.selected_skill_id.is_none());
}

#[test]
fn truncated_canvas_document_blocks_save_as() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.canvas_document = Some(CanvasDocumentSession {
        workspace_id: "ws-1".to_string(),
        document_id: "doc-1".to_string(),
        generation: 1,
        path: "large.txt".to_string(),
        disk_content: "prefix...".to_string(),
        draft_content: "prefix...".to_string(),
        edit_revision: 1,
        last_saved_edit_revision: 1,
        truncated: true,
        revision: None,
        status: CanvasDocumentStatus::Ready,
        last_saved_at_secs: None,
        dirty_since_secs: None,
        last_poll_secs: 0.0,
    });
    state.services.emitted_ws_commands.clear();

    state.dispatch(Action::Chat(ChatAction::SaveCanvasDocumentAs {
        path: "copy.txt".to_string(),
    }));
    assert!(
        state.services.emitted_ws_commands.is_empty(),
        "truncated Canvas document must not send document/saveAs"
    );
}

#[test]
fn lmstudio_local_status_response_reconciles_state_and_provider_status() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.active_workspace_id = Some("ws-1".to_string());

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 10,
        method: "cowork/provider/lmstudio/local/status".to_string(),
        result: Ok(json!({
            "status": {
                "installed": true,
                "running": false,
                "baseUrl": "http://127.0.0.1:1234",
                "canAutoStart": true,
                "message": "LM Studio server at http://127.0.0.1:1234 returned HTTP 401.",
                "checkedAt": "2026-11-21T00:00:00Z"
            }
        })),
    });

    let local = state
        .lmstudio_local_status
        .as_ref()
        .expect("lmstudio local status stored");
    assert_eq!(local["running"], json!(false));
    let ps = state
        .workspace_runtime_by_id
        .get("ws-1")
        .and_then(|rt| {
            rt.provider_statuses
                .iter()
                .find(|p| p.provider == "lmstudio")
        })
        .expect("lmstudio provider status updated");
    assert!(!ps.connected);
    assert!(!ps.healthy);
    assert_eq!(
        ps.detail.as_deref(),
        Some("LM Studio server at http://127.0.0.1:1234 returned HTTP 401.")
    );

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 11,
        method: "cowork/provider/lmstudio/local/status".to_string(),
        result: Ok(json!({
            "status": {
                "installed": true,
                "running": true,
                "baseUrl": "http://127.0.0.1:1234",
                "canAutoStart": true,
                "checkedAt": "2026-11-21T00:00:05Z"
            }
        })),
    });
    let ps_ok = state
        .workspace_runtime_by_id
        .get("ws-1")
        .and_then(|rt| {
            rt.provider_statuses
                .iter()
                .find(|p| p.provider == "lmstudio")
        })
        .unwrap();
    assert!(ps_ok.connected);
    assert!(ps_ok.healthy);
    assert_eq!(
        ps_ok.detail.as_deref(),
        Some("Running at http://127.0.0.1:1234")
    );
}

#[test]
fn chat_history_back_and_forward_restore_owning_workspace_and_catalogs() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2));
    state.threads.push(ThreadRecord {
        id: "th-a".to_string(),
        workspace_id: "ws-a".to_string(),
        title: "Alpha chat".to_string(),
        ..ThreadRecord::default()
    });
    state.threads.push(ThreadRecord {
        id: "th-b".to_string(),
        workspace_id: "ws-b".to_string(),
        title: "Beta chat".to_string(),
        ..ThreadRecord::default()
    });
    state.active_workspace_id = Some("ws-a".to_string());
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: 1,
        method: "cowork/skills/catalog/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "skills_catalog",
                "catalog": {
                    "effectiveSkills": [{ "name": "alpha-skill", "scope": "project" }]
                }
            }
        })),
    });
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-b".to_string(),
        request_id: 2,
        method: "cowork/skills/catalog/read".to_string(),
        result: Ok(json!({
            "event": {
                "type": "skills_catalog",
                "catalog": {
                    "effectiveSkills": [{ "name": "beta-skill", "scope": "project" }]
                }
            }
        })),
    });

    state.dispatch(Action::Navigate(NavAction::OpenThread("th-a".to_string())));
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-a"));
    assert_eq!(state.skills[0].name, "alpha-skill");

    state.dispatch(Action::Navigate(NavAction::OpenThread("th-b".to_string())));
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-b"));
    assert_eq!(state.skills[0].name, "beta-skill");

    // Pressing Back restores th-a AND its owning workspace ws-a + catalogs.
    state.dispatch(Action::Navigate(NavAction::GoBack));
    assert_eq!(state.route().active_thread_id.as_deref(), Some("th-a"));
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-a"));
    assert_eq!(state.skills[0].name, "alpha-skill");

    // Pressing Forward restores th-b AND its owning workspace ws-b + catalogs.
    state.dispatch(Action::Navigate(NavAction::GoForward));
    assert_eq!(state.route().active_thread_id.as_deref(), Some("th-b"));
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-b"));
    assert_eq!(state.skills[0].name, "beta-skill");
}

#[test]
fn task_artifact_accept_reconciles_version_ids_onto_list_and_survives_task_updates() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.dispatch(Action::Navigate(NavAction::OpenTask("task-1".to_string())));

    let canonical_task = json!({
        "id": "task-1",
        "title": "Ship report",
        "status": "in_progress",
        "revision": 2,
        "artifacts": [{
            "id": "art-1",
            "title": "Report",
            "path": "output/report.md",
            "kind": "document"
        }]
    });
    state.apply_task_record_update("ws-1", &canonical_task);
    assert_eq!(
        state.active_task.as_ref().unwrap().artifacts[0].accepted_version_id,
        None
    );

    // `task/artifact/version/accept` returns canonical `task` (without version IDs on
    // `TaskArtifact`) plus `detail` carrying `latestVersionId` and `acceptedVersionId`.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 21,
        method: "task/artifact/version/accept".to_string(),
        result: Ok(json!({
            "task": canonical_task,
            "detail": {
                "artifact": { "id": "art-1", "title": "Report", "path": "output/report.md" },
                "latestVersionId": "ver-2",
                "acceptedVersionId": "ver-2",
                "versions": [{ "id": "ver-2", "reviewStatus": "accepted" }]
            }
        })),
    });
    let art = &state.active_task.as_ref().unwrap().artifacts[0];
    assert_eq!(art.latest_version_id.as_deref(), Some("ver-2"));
    assert_eq!(art.accepted_version_id.as_deref(), Some("ver-2"));

    // Same-revision canonical `task/updated` preserves reconciled acceptance state.
    state.apply_task_record_update("ws-1", &canonical_task);
    let art_same_rev = &state.active_task.as_ref().unwrap().artifacts[0];
    assert_eq!(art_same_rev.latest_version_id.as_deref(), Some("ver-2"));
    assert_eq!(art_same_rev.accepted_version_id.as_deref(), Some("ver-2"));

    // Revision-bumping `task/updated` (e.g. after `capture_artifact_version`) invalidates
    // stale cached details and triggers `task/artifact/read` so the new version is not
    // mislabeled as Accepted.
    state.services.emitted_ws_commands.clear();
    state.apply_task_record_update(
        "ws-1",
        &json!({
            "id": "task-1",
            "title": "Ship report",
            "status": "in_progress",
            "revision": 3,
            "artifacts": [{
                "id": "art-1",
                "title": "Report",
                "path": "output/report.md",
                "kind": "document"
            }]
        }),
    );
    let art_after_bump = &state.active_task.as_ref().unwrap().artifacts[0];
    assert_eq!(art_after_bump.latest_version_id, None);
    assert_eq!(art_after_bump.accepted_version_id, None);
    assert!(
        state
            .active_task
            .as_ref()
            .unwrap()
            .artifact_details_by_id
            .is_empty()
    );
    let refresh_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "task/artifact/read"
                && params["taskId"] == "task-1"
                && params["artifactId"] == "art-1" =>
            {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("expected task/artifact/read refresh");

    // Applying the refreshed detail exposes the new unaccepted `ver-3`.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: refresh_req_id,
        method: "task/artifact/read".to_string(),
        result: Ok(json!({
            "detail": {
                "artifact": { "id": "art-1", "taskId": "task-1", "title": "Report", "path": "output/report.md" },
                "latestVersionId": "ver-3",
                "acceptedVersionId": "ver-2",
                "versions": [
                    { "id": "ver-3", "reviewStatus": "pending" },
                    { "id": "ver-2", "reviewStatus": "accepted" }
                ]
            }
        })),
    });
    let art_refreshed = &state.active_task.as_ref().unwrap().artifacts[0];
    assert_eq!(art_refreshed.latest_version_id.as_deref(), Some("ver-3"));
    assert_eq!(art_refreshed.accepted_version_id.as_deref(), Some("ver-2"));
}

#[test]
fn task_input_requested_activity_dispatches_background_desktop_notification_even_when_unopened() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.tasks.push(TaskSummaryView {
        id: "task-bg".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Quarterly audit".to_string(),
        status: "blocked".to_string(),
        blocking_question_count: 1,
        ..Default::default()
    });
    assert!(state.active_task.is_none());

    state.apply_ws_notification(
        "ws-1",
        "task/activity",
        json!({
            "taskId": "task-bg",
            "activity": {
                "id": "act-101",
                "kind": "input_requested",
                "summary": "Confirm which fiscal quarter to include."
            }
        }),
    );

    let notifications: Vec<_> = state
        .services
        .emitted_native_commands
        .iter()
        .filter_map(|cmd| match cmd {
            NativeCommand::ShowDesktopNotification { title, body } => {
                Some((title.clone(), body.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        notifications,
        vec![(
            "Quarterly audit needs input".to_string(),
            "Confirm which fiscal quarter to include.".to_string(),
        )]
    );
    assert_eq!(state.toasts.len(), 1);
    assert_eq!(state.toasts[0].key, "task-input:act-101");

    // Duplicate activity delivery does not re-notify.
    state.apply_ws_notification(
        "ws-1",
        "task/activity",
        json!({
            "taskId": "task-bg",
            "activity": {
                "id": "act-101",
                "kind": "input_requested",
                "summary": "Confirm which fiscal quarter to include."
            }
        }),
    );
    let notif_count = state
        .services
        .emitted_native_commands
        .iter()
        .filter(|cmd| matches!(cmd, NativeCommand::ShowDesktopNotification { .. }))
        .count();
    assert_eq!(notif_count, 1);

    // Non-blocking task (`blocking_question_count == 0`) does not emit a notification.
    state.tasks.push(TaskSummaryView {
        id: "task-opt".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Optional note".to_string(),
        status: "working".to_string(),
        blocking_question_count: 0,
        ..Default::default()
    });
    state.apply_ws_notification(
        "ws-1",
        "task/activity",
        json!({
            "taskId": "task-opt",
            "activity": {
                "id": "act-102",
                "kind": "input_requested",
                "summary": "Optional clarification."
            }
        }),
    );
    let notif_count_after = state
        .services
        .emitted_native_commands
        .iter()
        .filter(|cmd| matches!(cmd, NativeCommand::ShowDesktopNotification { .. }))
        .count();
    assert_eq!(notif_count_after, 1);
}

#[test]
fn command_approval_server_request_preserves_canonical_dangerous_flag() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Chat".to_string(),
        ..ThreadRecord::default()
    });

    state.apply_store_event(StoreEvent::WsServerRequest {
        workspace_id: "ws-1".to_string(),
        id: JsonRpcLiteId::String("req-cmd-1".to_string()),
        method: "item/commandExecution/requestApproval".to_string(),
        params: json!({
            "threadId": "th-1",
            "itemId": "commandExecution:req-cmd-1",
            "command": "rm -rf build",
            "dangerous": true,
            "reason": "matches_dangerous_pattern"
        }),
    });

    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert_eq!(rt.pending_interactions.len(), 1);
    match &rt.pending_interactions[0] {
        ChatInteraction::CommandApproval {
            command,
            reason,
            risk_code,
            dangerous,
            ..
        } => {
            assert_eq!(command.as_deref(), Some("rm -rf build"));
            assert_eq!(reason.as_deref(), Some("matches_dangerous_pattern"));
            assert_eq!(*risk_code, None);
            assert!(*dangerous);
        }
        other => panic!("expected CommandApproval, got {other:?}"),
    }
}

#[test]
fn recognized_slash_commands_route_through_command_execute_preserving_client_message_id() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Chat".to_string(),
        ..ThreadRecord::default()
    });
    state.commands_by_workspace.insert(
        "ws-1".to_string(),
        vec![CommandInfo {
            name: "deploy".to_string(),
            description: Some("Deploy service".to_string()),
            source: "command".to_string(),
            hints: vec!["$ARGUMENTS".to_string()],
        }],
    );
    state.services.emitted_ws_commands.clear();

    // 1. Built-in `/task` routes through `command/execute` even if absent from `commands_by_workspace`.
    state.send_composer_turn(
        "ws-1",
        "th-1",
        PendingThreadMessage {
            text: "/task Build release notes".to_string(),
            attachments: Vec::new(),
            references: Vec::new(),
            client_message_id: Some("cid-task-1".to_string()),
            draft_submission: None,
        },
    );
    let sent_task = match state.services.emitted_ws_commands.pop().unwrap() {
        WsCommand::SendRequest {
            request_id,
            method,
            params,
            ..
        } => (request_id, method, params),
        other => panic!("expected WsCommand::SendRequest, got {other:?}"),
    };
    assert_eq!(sent_task.1, "command/execute");
    assert_eq!(sent_task.2["threadId"], json!("th-1"));
    assert_eq!(sent_task.2["name"], json!("task"));
    assert_eq!(sent_task.2["arguments"], json!("Build release notes"));
    assert_eq!(sent_task.2["clientMessageId"], json!("cid-task-1"));

    // Completing `command/execute` reconciles `composer_submission` via `finish_composer_turn`.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: sent_task.0,
        method: "command/execute".to_string(),
        result: Ok(json!({ "turn": { "id": "turn-1" } })),
    });
    assert!(
        state
            .thread_runtime_by_id
            .get("th-1")
            .unwrap()
            .composer_submission
            .is_none()
    );

    // 2. Workspace catalog command `/deploy` routes through `command/execute`.
    state.services.emitted_ws_commands.clear();
    state.send_composer_turn(
        "ws-1",
        "th-1",
        PendingThreadMessage {
            text: "/DEPLOY staging".to_string(),
            attachments: Vec::new(),
            references: Vec::new(),
            client_message_id: Some("cid-deploy-1".to_string()),
            draft_submission: None,
        },
    );
    let sent_deploy = match state.services.emitted_ws_commands.pop().unwrap() {
        WsCommand::SendRequest { method, params, .. } => (method, params),
        other => panic!("expected WsCommand::SendRequest, got {other:?}"),
    };
    assert_eq!(sent_deploy.0, "command/execute");
    assert_eq!(sent_deploy.1["name"], json!("deploy"));
    assert_eq!(sent_deploy.1["arguments"], json!("staging"));
    assert_eq!(sent_deploy.1["clientMessageId"], json!("cid-deploy-1"));

    // 3. Unrecognized slash text / file path stays on `turn/start`.
    state.services.emitted_ws_commands.clear();
    state.send_composer_turn(
        "ws-1",
        "th-1",
        PendingThreadMessage {
            text: "/usr/bin/env check this path".to_string(),
            attachments: Vec::new(),
            references: Vec::new(),
            client_message_id: Some("cid-path-1".to_string()),
            draft_submission: None,
        },
    );
    let sent_plain = match state.services.emitted_ws_commands.pop().unwrap() {
        WsCommand::SendRequest { method, .. } => method,
        other => panic!("expected WsCommand::SendRequest, got {other:?}"),
    };
    assert_eq!(sent_plain, "turn/start");
}

#[test]
fn local_transcript_fallback_decodes_legacy_model_stream_chunks_and_deduplicates_summaries() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.threads.push(ThreadRecord {
        id: "th-legacy".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Legacy".to_string(),
        ..ThreadRecord::default()
    });

    let mk = |ts: &str, payload: Value| TranscriptLogEntry {
        ts: ts.to_string(),
        thread_id: "th-legacy".to_string(),
        direction: "in".to_string(),
        payload,
    };
    let entries = vec![
        mk(
            "2026-01-01T00:00:01Z",
            json!({ "type": "user_message", "text": "Inspect README" }),
        ),
        mk(
            "2026-01-01T00:00:02Z",
            json!({
                "type": "model_stream_chunk",
                "turnId": "t1",
                "index": 0,
                "partType": "reasoning_delta",
                "part": { "id": "r1", "text": "Checking file", "mode": "summary" }
            }),
        ),
        mk(
            "2026-01-01T00:00:03Z",
            json!({
                "type": "model_stream_chunk",
                "turnId": "t1",
                "index": 1,
                "partType": "tool_input_start",
                "part": { "toolCallId": "call-1", "toolName": "read" }
            }),
        ),
        mk(
            "2026-01-01T00:00:03Z",
            json!({
                "type": "model_stream_chunk",
                "turnId": "t1",
                "index": 1,
                "partType": "tool_input_delta",
                "part": { "toolCallId": "call-1", "delta": "{\"filePath\":\"README.md\"}" }
            }),
        ),
        mk(
            "2026-01-01T00:00:04Z",
            json!({
                "type": "model_stream_chunk",
                "turnId": "t1",
                "index": 1,
                "partType": "tool_result",
                "part": { "toolCallId": "call-1", "toolName": "read", "output": { "content": "# Hi" } }
            }),
        ),
        mk(
            "2026-01-01T00:00:05Z",
            json!({
                "type": "model_stream_chunk",
                "turnId": "t1",
                "index": 2,
                "partType": "text_delta",
                "part": { "id": "txt-1", "text": "README says Hi." }
            }),
        ),
        // Trailing summary duplicates already-streamed output and must be deduplicated.
        mk(
            "2026-01-01T00:00:06Z",
            json!({ "type": "assistant_message", "text": "README says Hi." }),
        ),
        mk(
            "2026-01-01T00:00:06Z",
            json!({ "type": "reasoning", "text": "Checking file" }),
        ),
        // Second turn interrupted mid-stream without a final `assistant_message`.
        mk(
            "2026-01-01T00:01:00Z",
            json!({ "type": "user_message", "text": "Continue" }),
        ),
        mk(
            "2026-01-01T00:01:01Z",
            json!({
                "type": "model_stream_chunk",
                "turnId": "t2",
                "index": 0,
                "partType": "text_delta",
                "part": { "id": "txt-2", "text": "Partial interrupted reply" }
            }),
        ),
    ];

    state.replay_local_transcript("th-legacy", entries);
    let rt = state.thread_runtime_by_id.get("th-legacy").unwrap();
    let mut assistant_texts = Vec::new();
    let mut reasoning_texts = Vec::new();
    let mut tools = Vec::new();
    for item in &rt.feed {
        match item {
            FeedItem::Message {
                role: FeedMessageRole::Assistant,
                content,
                streaming,
                ..
            } => {
                assert!(!streaming);
                assistant_texts.push(content.clone());
            }
            FeedItem::Reasoning { content, .. } => reasoning_texts.push(content.clone()),
            FeedItem::Tool {
                tool_name,
                status,
                input,
                output,
                ..
            } => tools.push((tool_name.clone(), *status, input.clone(), output.clone())),
            _ => {}
        }
    }
    assert_eq!(
        assistant_texts,
        vec!["README says Hi.", "Partial interrupted reply"]
    );
    assert_eq!(reasoning_texts, vec!["Checking file"]);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].0, "read");
    assert_eq!(tools[0].1, ToolRunStatus::Completed);
    assert_eq!(tools[0].2, json!({ "filePath": "README.md" }));
    assert_eq!(tools[0].3, Some(json!({ "content": "# Hi" })));
}

#[test]
fn memory_and_advanced_memory_snapshots_stay_scoped_per_workspace() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2));
    state.active_workspace_id = Some("ws-a".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-a".to_string(), crate::ws::WsConnectionState::Connected);
    state
        .workspace_socket_by_id
        .insert("ws-b".to_string(), crate::ws::WsConnectionState::Connected);

    // Workspace A receives both legacy and advanced memories.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: 1,
        method: "cowork/memory/list".to_string(),
        result: Ok(json!({
            "event": {
                "type": "memory_list",
                "memories": [
                    { "id": "alpha-fact", "scope": "workspace", "content": "Alpha uses pnpm" }
                ]
            }
        })),
    });
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: 2,
        method: "cowork/memory/advanced/list".to_string(),
        result: Ok(json!({
            "event": {
                "memories": [
                    { "slug": "alpha-guide", "name": "Alpha Guide", "type": "project", "description": "A", "body": "Alpha body" }
                ]
            }
        })),
    });
    assert_eq!(state.scoped_memories.len(), 1);
    assert_eq!(state.scoped_memories[0].id, "alpha-fact");
    assert_eq!(state.advanced_memories.len(), 1);
    assert_eq!(state.advanced_memories[0]["slug"], "alpha-guide");

    // Open an edit dialog in workspace A, then switch to workspace B.
    state.settings_ui.memory_dialog_open = true;
    state.settings_ui.memory_editing_key = Some("alpha-fact".to_string());
    state.settings_ui.advanced_memory_dialog_open = true;
    state.settings_ui.advanced_memory_editing_slug = Some("alpha-guide".to_string());

    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-b".to_string(),
    )));

    // Switching to unloaded workspace B clears A's displayed memories, closes dialogs, and fetches B's memories.
    assert!(state.scoped_memories.is_empty());
    assert!(state.memory_entries.is_empty());
    assert!(state.advanced_memories.is_empty());
    assert!(state.scoped_memories_for_workspace("ws-b").is_empty());
    assert!(state.advanced_memories_for_workspace("ws-b").is_empty());
    assert!(!state.settings_ui.memory_dialog_open);
    assert!(state.settings_ui.memory_editing_key.is_none());
    assert!(!state.settings_ui.advanced_memory_dialog_open);
    assert!(state.settings_ui.advanced_memory_editing_slug.is_none());
    assert!(
        state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { workspace_id, method, .. }
                    if workspace_id == "ws-b" && method == "cowork/memory/list"
            ))
    );
    assert!(
        state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { workspace_id, method, .. }
                    if workspace_id == "ws-b" && method == "cowork/memory/advanced/list"
            ))
    );

    // Workspace B loads its own memories.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-b".to_string(),
        request_id: 3,
        method: "cowork/memory/list".to_string(),
        result: Ok(json!({
            "event": {
                "type": "memory_list",
                "memories": [
                    { "id": "beta-fact", "scope": "workspace", "content": "Beta uses cargo" }
                ]
            }
        })),
    });
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-b".to_string(),
        request_id: 4,
        method: "cowork/memory/advanced/list".to_string(),
        result: Ok(json!({
            "event": {
                "memories": [
                    { "slug": "beta-guide", "name": "Beta Guide", "type": "project", "description": "B", "body": "Beta body" }
                ]
            }
        })),
    });

    // A delayed update from workspace A must NOT overwrite workspace B's displayed memories.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: 5,
        method: "cowork/memory/list".to_string(),
        result: Ok(json!({
            "event": {
                "type": "memory_list",
                "memories": [
                    { "id": "alpha-late", "scope": "workspace", "content": "Late Alpha update" }
                ]
            }
        })),
    });
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: 6,
        method: "cowork/memory/advanced/list".to_string(),
        result: Ok(json!({
            "event": {
                "memories": [
                    { "slug": "alpha-late-adv", "name": "Late Alpha", "type": "note", "description": "L", "body": "Late" }
                ]
            }
        })),
    });

    assert_eq!(state.scoped_memories.len(), 1);
    assert_eq!(state.scoped_memories[0].id, "beta-fact");
    assert_eq!(state.advanced_memories.len(), 1);
    assert_eq!(state.advanced_memories[0]["slug"], "beta-guide");

    // Switching back to workspace A immediately reflects workspace A's stored snapshot.
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-a".to_string(),
    )));
    assert_eq!(state.scoped_memories.len(), 1);
    assert_eq!(state.scoped_memories[0].id, "alpha-late");
    assert_eq!(state.advanced_memories.len(), 1);
    assert_eq!(state.advanced_memories[0]["slug"], "alpha-late-adv");
}

#[test]
fn canvas_close_and_switch_flush_unsaved_edits_and_guard_save_failures() {
    let mut state = AppState {
        now_secs: 100.0,
        ..Default::default()
    };
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), crate::ws::WsConnectionState::Connected);
    state.feature_flags.insert("canvas".to_string(), true);

    // Open README.md and mark Ready.
    state.dispatch(Action::Chat(ChatAction::OpenCanvasDocument {
        workspace_id: "ws-1".to_string(),
        path: "README.md".to_string(),
    }));
    let open_id = match state.services.emitted_ws_commands.last().cloned() {
        Some(WsCommand::SendRequest { request_id, .. }) => request_id,
        other => panic!("expected open request, got {other:?}"),
    };
    let doc_id = state.canvas_document.as_ref().unwrap().document_id.clone();
    let doc_gen = state.canvas_document.as_ref().unwrap().generation;
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: open_id,
        method: "cowork/workspace/document/open".to_string(),
        result: Ok(json!({
            "ok": true,
            "document": {
                "path": "/tmp/repo/README.md",
                "content": "initial",
                "truncated": false
            }
        })),
    });

    // 1. Make an unsaved edit before debounce elapses and click Close: must flush via save first!
    state.dispatch(Action::Chat(ChatAction::UpdateCanvasDraft {
        document_id: doc_id.clone(),
        generation: doc_gen,
        content: "initial + unsaved edit".to_string(),
    }));
    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Chat(ChatAction::CloseCanvasDocument));

    assert!(
        state.canvas_document.is_some(),
        "dirty Canvas document must stay open while flushing edits"
    );
    assert_eq!(
        state.pending_canvas_transition,
        Some(PendingCanvasTransition::Close)
    );
    assert!(
        !state
            .services
            .emitted_ws_commands
            .iter()
            .any(|c| matches!(c, WsCommand::SendRequest { method, .. } if method == "cowork/workspace/document/close")),
        "document/close must not fire before flush save completes"
    );
    let save_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "cowork/workspace/document/save" => {
                assert_eq!(params["content"], "initial + unsaved edit");
                Some(*request_id)
            }
            _ => None,
        })
        .expect("closing dirty Canvas must flush via cowork/workspace/document/save");

    // Once the flush save succeeds, document closes cleanly.
    let edit_rev = state.canvas_document.as_ref().unwrap().edit_revision;
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: save_id,
        method: "cowork/workspace/document/save".to_string(),
        result: Ok(json!({
            "ok": true,
            "status": "saved",
            "editRevision": edit_rev,
            "path": "/tmp/repo/README.md"
        })),
    });
    assert!(state.canvas_document.is_none());
    assert!(state.pending_canvas_transition.is_none());
    assert!(state.services.emitted_ws_commands.iter().any(|c| matches!(
        c,
        WsCommand::SendRequest { method, .. } if method == "cowork/workspace/document/close"
    )));

    // 2. Reopen README.md, edit it, then request opening NOTES.md -> must flush README.md first,
    // and if save fails with conflict, retain README.md draft and open discard confirmation.
    state.dispatch(Action::Chat(ChatAction::OpenCanvasDocument {
        workspace_id: "ws-1".to_string(),
        path: "README.md".to_string(),
    }));
    let open2_id = match state.services.emitted_ws_commands.last().cloned() {
        Some(WsCommand::SendRequest { request_id, .. }) => request_id,
        other => panic!("expected open request, got {other:?}"),
    };
    let doc2_id = state.canvas_document.as_ref().unwrap().document_id.clone();
    let doc2_gen = state.canvas_document.as_ref().unwrap().generation;
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: open2_id,
        method: "cowork/workspace/document/open".to_string(),
        result: Ok(json!({
            "ok": true,
            "document": {
                "path": "/tmp/repo/README.md",
                "content": "v1",
                "truncated": false
            }
        })),
    });
    state.dispatch(Action::Chat(ChatAction::UpdateCanvasDraft {
        document_id: doc2_id,
        generation: doc2_gen,
        content: "v1 + precious draft".to_string(),
    }));
    state.services.emitted_ws_commands.clear();
    state.dispatch(Action::Chat(ChatAction::OpenCanvasDocument {
        workspace_id: "ws-1".to_string(),
        path: "NOTES.md".to_string(),
    }));

    // Must flush README.md rather than opening NOTES.md immediately.
    assert_eq!(
        state.canvas_document.as_ref().unwrap().path,
        "/tmp/repo/README.md"
    );
    let save2_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/workspace/document/save" => Some(*request_id),
            _ => None,
        })
        .expect("switching from dirty Canvas doc must flush save first");
    assert!(
        !state
            .services
            .emitted_ws_commands
            .iter()
            .any(|c| matches!(c, WsCommand::SendRequest { method, .. } if method == "cowork/workspace/document/open")),
        "second document must not open before first document flushes"
    );

    // Simulate save conflict: README.md and its draft stay open, and discard confirm opens.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: save2_id,
        method: "cowork/workspace/document/save".to_string(),
        result: Ok(json!({
            "ok": false,
            "error": { "kind": "conflict", "message": "Changed externally on disk" }
        })),
    });
    let kept = state.canvas_document.as_ref().unwrap();
    assert_eq!(kept.path, "/tmp/repo/README.md");
    assert_eq!(kept.draft_content, "v1 + precious draft");
    assert!(matches!(kept.status, CanvasDocumentStatus::Conflict { .. }));
    let notes_path = Path::new("/tmp/repo")
        .join("NOTES.md")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        state.canvas_discard_confirm,
        Some(PendingCanvasTransition::OpenDocument {
            workspace_id: "ws-1".to_string(),
            path: notes_path.clone(),
        })
    );

    // Explicit discard confirmation completes the switch to NOTES.md.
    state.dispatch(Action::Chat(ChatAction::ConfirmDiscardCanvasTransition));
    assert!(state.canvas_discard_confirm.is_none());
    assert_eq!(state.canvas_document.as_ref().unwrap().path, notes_path);
    assert!(state.services.emitted_ws_commands.iter().any(|c| matches!(
        c,
        WsCommand::SendRequest { method, params, .. }
            if method == "cowork/workspace/document/open"
                && params["path"] == notes_path
    )));
}

#[test]
fn dirty_canvas_load_error_requires_confirmation_and_retry_preserves_draft() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.canvas_document = Some(CanvasDocumentSession {
        workspace_id: "ws-1".to_string(),
        document_id: "doc-1".to_string(),
        generation: 1,
        path: "/tmp/repo/README.md".to_string(),
        disk_content: "initial".to_string(),
        draft_content: "initial + precious draft".to_string(),
        edit_revision: 3,
        last_saved_edit_revision: 1,
        truncated: false,
        revision: None,
        status: CanvasDocumentStatus::Ready,
        last_saved_at_secs: None,
        dirty_since_secs: Some(10.0),
        last_poll_secs: 10.0,
    });

    // A Save As/rename reopen carries the dirty draft into the replacement open session.
    state.reopen_canvas_document_after_rename("RENAMED.md".to_string());
    let reopen_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/workspace/document/open" => Some(*request_id),
            _ => None,
        })
        .expect("rename reopen request");
    state.apply_canvas_rpc_error(
        reopen_id,
        "cowork/workspace/document/open",
        &WsRpcError {
            code: -32000,
            message: "connection dropped".to_string(),
            data: None,
        },
    );
    let doc = state.canvas_document.as_ref().expect("document retained");
    assert!(matches!(doc.status, CanvasDocumentStatus::LoadError { .. }));
    assert!(doc.dirty());
    assert_eq!(doc.draft_content, "initial + precious draft");

    // Closing a dirty load-error session must ask before discarding the preserved edits.
    let close_requests_before = state
        .services
        .emitted_ws_commands
        .iter()
        .filter(|cmd| {
            matches!(cmd, WsCommand::SendRequest { method, .. } if method == "cowork/workspace/document/close")
        })
        .count();
    state.dispatch(Action::Chat(ChatAction::CloseCanvasDocument));
    assert_eq!(
        state.canvas_discard_confirm,
        Some(PendingCanvasTransition::Close)
    );
    assert!(state.canvas_document.is_some());
    let close_requests_after = state
        .services
        .emitted_ws_commands
        .iter()
        .filter(|cmd| {
            matches!(cmd, WsCommand::SendRequest { method, .. } if method == "cowork/workspace/document/close")
        })
        .count();
    assert_eq!(close_requests_after, close_requests_before);
    state.dispatch(Action::Chat(ChatAction::CancelCanvasTransition));

    // Retry reopens the file but keeps the preserved draft pending instead of resetting it.
    state.dispatch(Action::Chat(ChatAction::ReloadCanvasDocument));
    let loading = state.canvas_document.as_ref().expect("retry document");
    assert!(matches!(loading.status, CanvasDocumentStatus::Loading));
    assert_eq!(loading.disk_content, "initial");
    assert_eq!(loading.draft_content, "initial + precious draft");
    assert!(loading.dirty());
    let retry_open_id = state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/workspace/document/open" => Some(*request_id),
            _ => None,
        })
        .max()
        .expect("retry open request");
    assert_ne!(retry_open_id, reopen_id);
    assert_eq!(
        state
            .pending_canvas_rpcs
            .get(&retry_open_id)
            .and_then(|pending| pending.preserved_draft.as_ref())
            .map(|preserved| preserved.draft.as_str()),
        Some("initial + precious draft")
    );

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: retry_open_id,
        method: "cowork/workspace/document/open".to_string(),
        result: Ok(json!({
            "ok": true,
            "document": {
                "path": "/tmp/repo/RENAMED.md",
                "content": "initial",
                "truncated": false
            }
        })),
    });
    let reopened = state.canvas_document.as_ref().expect("reopened document");
    assert!(matches!(reopened.status, CanvasDocumentStatus::Ready));
    assert_eq!(reopened.disk_content, "initial");
    assert_eq!(reopened.draft_content, "initial + precious draft");
    assert!(reopened.dirty());
}

#[test]
fn automatic_oauth_challenge_dispatches_callback_without_code_and_refreshes_on_success() {
    let mut state = AppState::default();
    state
        .workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.provider_auth_method_specs.insert(
        "codex-cli".to_string(),
        vec![ProviderAuthMethodSpec {
            id: "oauth_cli".to_string(),
            method_type: "oauth".to_string(),
            label: Some("Sign in with ChatGPT".to_string()),
            oauth_mode: Some("auto".to_string()),
            fields: Vec::new(),
        }],
    );

    // Automatic OAuth challenge (`challenge.method == "auto"`) must immediately trigger
    // `cowork/provider/auth/callback` with `code: null` and a 330s timeout.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 10,
        method: "cowork/provider/auth/authorize".to_string(),
        result: Ok(json!({
            "event": {
                "type": "provider_auth_challenge",
                "provider": "codex-cli",
                "methodId": "oauth_cli",
                "challenge": {
                    "method": "auto",
                    "url": "https://auth.openai.com/oauth/authorize?state=abc",
                    "instructions": "Continue to browser-based ChatGPT sign-in."
                }
            }
        })),
    });

    assert!(state.last_auth_challenge.is_some());
    let cb_cmd = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                method,
                params,
                timeout_ms,
                ..
            } if method == "cowork/provider/auth/callback" => Some((params.clone(), *timeout_ms)),
            _ => None,
        })
        .expect("automatic OAuth challenge must dispatch cowork/provider/auth/callback");
    assert_eq!(cb_cmd.0["provider"], "codex-cli");
    assert_eq!(cb_cmd.0["methodId"], "oauth_cli");
    assert!(
        cb_cmd.0.get("code").is_none() || cb_cmd.0["code"].is_null(),
        "automatic OAuth callback must not send a pasted authorization code: {:?}",
        cb_cmd.0
    );
    assert_eq!(cb_cmd.1, Some(330_000));

    // Completing the callback clears `last_auth_challenge` and refreshes provider catalog/status.
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 11,
        method: "cowork/provider/auth/callback".to_string(),
        result: Ok(json!({
            "event": {
                "type": "provider_auth_result",
                "provider": "codex-cli",
                "methodId": "oauth_cli",
                "ok": true,
                "mode": "oauth",
                "message": "Codex app-server ChatGPT sign-in completed."
            }
        })),
    });
    assert!(state.last_auth_challenge.is_none());
    assert!(
        state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { method, .. } if method == "cowork/provider/catalog/read"
            ))
    );

    // Manual OAuth challenge must NOT auto-dispatch `cowork/provider/auth/callback`.
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: 12,
        method: "cowork/provider/auth/authorize".to_string(),
        result: Ok(json!({
            "event": {
                "type": "provider_auth_challenge",
                "provider": "anthropic",
                "methodId": "oauth_code",
                "challenge": {
                    "method": "code",
                    "url": "https://example.com/oauth",
                    "instructions": "Paste the authorization code."
                }
            }
        })),
    });
    assert!(
        !state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(cmd, WsCommand::SendRequest { method, .. } if method == "cowork/provider/auth/callback")),
        "manual code-based OAuth challenge must wait for pasted code"
    );
}

#[test]
fn authoritative_session_config_snapshot_clears_omitted_optional_model_overrides() {
    let mut state = AppState::default();
    let mut ws = WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1);
    ws.defaults = json!({
        "memoryGenerationModel": "openai:gpt-4.1-mini",
        "defaultMemoryGenerationModel": "openai:gpt-4.1-mini",
        "skillImprovementModel": "anthropic:claude-sonnet-4-5",
        "defaultSkillImprovementModel": "anthropic:claude-sonnet-4-5"
    });
    state.workspaces.push(ws);

    // Partial user defaults patch omitting those keys must keep them intact.
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({ "advancedMemory": true }),
    }));
    {
        let ws = &state.workspaces[0];
        assert_eq!(ws.defaults["memoryGenerationModel"], "openai:gpt-4.1-mini");
        assert_eq!(
            ws.defaults["skillImprovementModel"],
            "anthropic:claude-sonnet-4-5"
        );
    }

    // Authoritative full `session_config` snapshot omitting both overrides (as emitted by
    // `build_session_config_event` when cleared externally) must remove both desktop & server keys.
    state.apply_session_config_event(
        "ws-1",
        &json!({
            "type": "session_config",
            "config": {
                "yolo": false,
                "advancedMemory": true,
                "skillImprovementEnabled": false,
                "toolOutputOverflowChars": 50000
            }
        }),
    );
    let ws = &state.workspaces[0];
    for key in [
        "memoryGenerationModel",
        "defaultMemoryGenerationModel",
        "skillImprovementModel",
        "defaultSkillImprovementModel",
    ] {
        assert!(
            ws.defaults.get(key).is_none(),
            "authoritative snapshot omitting optional override must clear {key}, got {:?}",
            ws.defaults
        );
    }
}

#[test]
fn update_workspace_defaults_starts_disconnected_workspace_and_flushes_on_ws_initialized() {
    let mut state = AppState::default();
    state.desktop_settings.per_workspace_settings = false;
    let ws_a = WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1);
    let ws_b = WorkspaceRecord::new("ws-b", "Project B", "/tmp/b", 2);
    state.workspaces = vec![ws_a, ws_b];
    state
        .workspace_socket_by_id
        .insert("ws-a".to_string(), WsConnectionState::Connected);
    state.active_workspace_id = Some("ws-a".to_string());

    // Toggle two settings while project B has not yet been started/connected.
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-a".to_string(),
        defaults: json!({
            "defaultAdvancedMemory": true,
            "defaultToolCalling": { "codeMode": true, "deferredToolSearch": true, "strategy": "harness" }
        }),
    }));
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-a".to_string(),
        defaults: json!({
            "defaultChildModelRoutingMode": "same-provider",
            "defaultEnableMcp": false
        }),
    }));

    // Project A (connected) received RPCs immediately; Project B (disconnected) must NOT
    // have sent a doomed SendRequest yet, and must have requested StartWorkspaceServer.
    assert!(state.services.emitted_ws_commands.iter().any(|c| matches!(
        c,
        WsCommand::SendRequest { workspace_id, method, .. }
            if workspace_id == "ws-a" && method == "cowork/session/defaults/apply"
    )));
    assert!(!state.services.emitted_ws_commands.iter().any(|c| matches!(
        c,
        WsCommand::SendRequest { workspace_id, method, .. }
            if workspace_id == "ws-b" && method == "cowork/session/defaults/apply"
    )));
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|c| matches!(
                c,
                NativeCommand::StartWorkspaceServer { workspace_id, .. } if workspace_id == "ws-b"
            ))
    );
    assert!(
        state
            .pending_defaults_apply_by_workspace
            .contains_key("ws-b")
    );

    // An unsolicited startup `session_config` push with B's stale pre-sync defaults must
    // not clobber B's queued desktop defaults before the pending apply is acknowledged.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-b".to_string(),
        method: "cowork/control/event".to_string(),
        params: json!({
            "type": "session_config",
            "config": {
                "advancedMemory": false,
                "enableMcp": true,
                "childModelRoutingMode": "inherit"
            }
        }),
    });
    let b_before_flush = state.workspaces.iter().find(|w| w.id == "ws-b").unwrap();
    assert_eq!(
        b_before_flush.defaults["defaultAdvancedMemory"],
        json!(true)
    );
    assert!(!b_before_flush.default_enable_mcp);
    assert_eq!(
        b_before_flush.default_child_model_routing_mode.as_deref(),
        Some("same-provider")
    );

    // Once Project B's WebSocket initializes, the single merged defaults mutation flushes.
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-b".to_string(),
        epoch: 0,
        state: WsConnectionState::Connected,
    });
    let init_res: InitializeResult = serde_json::from_value(json!({
        "protocolVersion": "1",
        "serverInfo": { "name": "cowork-server" },
        "capabilities": { "experimentalApi": true },
        "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
    }))
    .unwrap();
    state.apply_store_event(StoreEvent::WsInitialized {
        workspace_id: "ws-b".to_string(),
        epoch: 0,
        result: Box::new(init_res),
    });
    let (rpc_id, params) = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                workspace_id,
                request_id,
                method,
                params,
                ..
            } if workspace_id == "ws-b" && method == "cowork/session/defaults/apply" => {
                Some((*request_id, params.clone()))
            }
            _ => None,
        })
        .expect("expected deferred cowork/session/defaults/apply on ws-b init");
    assert_eq!(params["enableMcp"], json!(false));
    assert_eq!(params["config"]["advancedMemory"], json!(true));
    assert_eq!(
        params["config"]["childModelRoutingMode"],
        json!("same-provider")
    );
    assert_eq!(params["config"]["toolCalling"]["codeMode"], json!(true));

    // Acknowledging the flushed RPC clears the pending entry and reconciles B's config.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-b".to_string(),
        request_id: rpc_id,
        method: "cowork/session/defaults/apply".to_string(),
        result: Ok(json!({
            "event": {
                "type": "session_config",
                "config": {
                    "advancedMemory": true,
                    "enableMcp": false,
                    "childModelRoutingMode": "same-provider"
                }
            }
        })),
    });
    assert!(
        !state
            .pending_defaults_apply_by_workspace
            .contains_key("ws-b")
    );
    assert!(
        !state
            .in_flight_defaults_apply_by_rpc_id
            .contains_key(&rpc_id)
    );
}

#[test]
fn task_artifact_response_ignores_stale_or_mismatched_task_details() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.active_workspace_id = Some("ws-1".to_string());

    // Open task A and request Review on artifact A.
    state.dispatch(Action::Navigate(NavAction::OpenTask("task-a".to_string())));
    state.apply_task_record_update(
        "ws-1",
        &json!({
            "id": "task-a",
            "title": "Task A",
            "status": "in_progress",
            "revision": 1,
            "artifacts": [{ "id": "art-a", "title": "Spec A", "path": "a.md", "kind": "document" }]
        }),
    );
    state.dispatch(Action::Task(TaskAction::ReadArtifact {
        workspace_id: "ws-1".to_string(),
        task_id: "task-a".to_string(),
        artifact_id: "art-a".to_string(),
    }));
    let req_a = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/artifact/read" => Some(*request_id),
            _ => None,
        })
        .expect("expected task/artifact/read for task-a");

    // Before task A's artifact detail arrives, user opens task B.
    state.dispatch(Action::Navigate(NavAction::OpenTask("task-b".to_string())));
    state.apply_task_record_update(
        "ws-1",
        &json!({
            "id": "task-b",
            "title": "Task B",
            "status": "in_progress",
            "revision": 2,
            "artifacts": [{ "id": "art-b", "title": "Spec B", "path": "b.md", "kind": "document" }]
        }),
    );

    // Task A's late response arrives (even without taskId or with task-a taskId) and MUST NOT
    // pollute task B's active_artifact_detail or artifact_details_by_id.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: req_a,
        method: "task/artifact/read".to_string(),
        result: Ok(json!({
            "detail": {
                "artifact": { "id": "art-a", "taskId": "task-a", "title": "Spec A" },
                "latestVersionId": "ver-a1",
                "versions": [{ "id": "ver-a1", "reviewStatus": "pending" }]
            }
        })),
    });
    let active_b = state.active_task.as_ref().expect("task-b active");
    assert_eq!(active_b.summary.id, "task-b");
    assert!(
        active_b.active_artifact_detail.is_none(),
        "stale task-a artifact detail must not overwrite task-b active_artifact_detail"
    );
    assert!(
        !active_b.artifact_details_by_id.contains_key("art-a"),
        "stale task-a artifact detail must not be inserted into task-b cache"
    );

    // Requesting and receiving task B's own artifact detail applies cleanly.
    state.dispatch(Action::Task(TaskAction::ReadArtifact {
        workspace_id: "ws-1".to_string(),
        task_id: "task-b".to_string(),
        artifact_id: "art-b".to_string(),
    }));
    let req_b = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/artifact/read" => Some(*request_id),
            _ => None,
        })
        .expect("expected task/artifact/read for task-b");
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: req_b,
        method: "task/artifact/read".to_string(),
        result: Ok(json!({
            "detail": {
                "artifact": { "id": "art-b", "taskId": "task-b", "title": "Spec B" },
                "latestVersionId": "ver-b1"
            }
        })),
    });
    let active_b = state.active_task.as_ref().unwrap();
    assert_eq!(
        active_b
            .active_artifact_detail
            .as_ref()
            .and_then(|d| d["artifact"]["id"].as_str()),
        Some("art-b")
    );
    assert!(active_b.artifact_details_by_id.contains_key("art-b"));
}

#[test]
fn thread_list_refresh_preserves_saved_reasoning_effort_and_reconciles_from_session_config() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Migrated chat".to_string(),
        session_id: Some("th-1".to_string()),
        provider: Some("openai".to_string()),
        model: Some("gpt-5.4".to_string()),
        reasoning_effort: Some("high".to_string()),
        ..ThreadRecord::default()
    });

    // Canonical `thread/list` omits `reasoningEffort`; refresh must preserve saved value.
    state.apply_thread_list_response(
        "ws-1",
        &json!({
            "threads": [{
                "id": "th-1",
                "title": "Migrated chat",
                "modelProvider": "openai",
                "model": "gpt-5.4",
                "updatedAt": 100
            }]
        }),
    );
    let th = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(
        th.reasoning_effort.as_deref(),
        Some("high"),
        "thread/list refresh without reasoningEffort must preserve saved preference"
    );

    // Authoritative session_config with providerOptions reconciles the thread effort.
    state.apply_session_config_event(
        "ws-1",
        &json!({
            "type": "session_config",
            "sessionId": "th-1",
            "config": {
                "provider": "openai",
                "model": "gpt-5.4",
                "providerOptions": {
                    "openai": { "reasoningEffort": "xhigh" }
                }
            }
        }),
    );
    let th = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(th.reasoning_effort.as_deref(), Some("xhigh"));

    // Authoritative coworkSnapshot reconciles Google thinkingLevel too.
    state.apply_thread_snapshot_response(
        "ws-1",
        &json!({
            "coworkSnapshot": {
                "sessionId": "th-1",
                "provider": "google",
                "model": "gemini-3.1-pro",
                "config": {
                    "provider": "google",
                    "providerOptions": {
                        "google": { "thinkingConfig": { "thinkingLevel": "medium" } }
                    }
                }
            }
        }),
    );
    let th = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(th.reasoning_effort.as_deref(), Some("medium"));
}
