use super::super::*;

#[test]
fn workflow_progress_stays_scoped_to_originating_session_and_task() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/b", 2));
    state.threads.push(ThreadRecord {
        id: "th-a".to_string(),
        workspace_id: "ws-a".to_string(),
        title: "Chat A".to_string(),
        session_id: Some("th-a".to_string()),
        ..ThreadRecord::default()
    });
    state.threads.push(ThreadRecord {
        id: "th-b".to_string(),
        workspace_id: "ws-a".to_string(),
        title: "Chat B".to_string(),
        session_id: Some("th-b".to_string()),
        ..ThreadRecord::default()
    });
    state.active_workspace_id = Some("ws-a".to_string());

    // Workflow runs in conversation A.
    state.apply_ws_notification(
        "ws-a",
        "cowork/session/workflowProgress",
        json!({
            "type": "workflow_progress",
            "sessionId": "th-a",
            "progress": {
                "runId": "wf-a",
                "name": "audit-a",
                "currentPhase": "scan",
                "outcome": null
            }
        }),
    );

    // Opening conversation A shows wf-a in context sidebar.
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-a".to_string())));
    let runs_a = state.workflow_runs_for_active_context();
    assert_eq!(runs_a.len(), 1);
    assert_eq!(runs_a[0].id, "wf-a");

    // Opening unrelated conversation B must NOT show A's workflow run.
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-b".to_string())));
    assert!(
        state.workflow_runs_for_active_context().is_empty(),
        "unrelated conversation B must not display conversation A's workflow runs"
    );

    // Opening an unrelated task with empty task.runs must NOT fall back to A's workflow run.
    state.dispatch(Action::Navigate(NavAction::OpenTask(
        "task-unrelated".to_string(),
    )));
    state.apply_task_record_update(
        "ws-a",
        &json!({
            "id": "task-unrelated",
            "title": "Unrelated Task",
            "status": "in_progress",
            "revision": 1,
            "threads": [{ "sessionId": "th-b", "title": "Chat B" }],
            "runs": []
        }),
    );
    let unrelated_task = state.active_task.as_ref().unwrap();
    assert!(
        state.workflow_runs_for_task(unrelated_task).is_empty(),
        "task details must not leak runs from unrelated conversations"
    );
    assert!(state.workflow_runs_for_active_context().is_empty());

    // Workspace B's tasks landing panel must not show Workspace A's workflow runs.
    assert_eq!(state.workflow_runs_for_workspace("ws-a").len(), 1);
    assert!(state.workflow_runs_for_workspace("ws-b").is_empty());
}

#[test]
fn remove_workspace_clears_active_thread_nav_history_and_reconciles_composer() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/b", 2));
    state.workspace_order = vec!["ws-a".to_string(), "ws-b".to_string()];
    state.active_workspace_id = Some("ws-a".to_string());
    state.threads.push(ThreadRecord {
        id: "th-a".to_string(),
        workspace_id: "ws-a".to_string(),
        title: "Alpha chat".to_string(),
        session_id: Some("th-a".to_string()),
        ..ThreadRecord::default()
    });
    state.composer_drafts.insert(
        "th-a".to_string(),
        ComposerDraft {
            text: "old alpha draft".to_string(),
            ..Default::default()
        },
    );
    state.composer_drafts.insert(
        "new:project:ws-b".to_string(),
        ComposerDraft {
            text: "beta landing draft".to_string(),
            ..Default::default()
        },
    );

    // Open Alpha conversation, then navigate to Settings (Behavior).
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-a".to_string())));
    assert_eq!(
        state.nav.current().active_thread_id.as_deref(),
        Some("th-a")
    );
    assert_eq!(state.composer_key(), "th-a");
    assert_eq!(state.composer_edit.text, "old alpha draft");

    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::Workspaces,
    ))));
    assert_eq!(state.nav.current().view, ViewId::Settings);
    assert_eq!(
        state.nav.current().active_thread_id.as_deref(),
        Some("th-a")
    );

    // Remove Alpha workspace while in Settings.
    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-a".to_string(),
    )));
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-b"));
    assert_eq!(state.nav.current().active_thread_id, None);
    assert_eq!(state.composer_key(), "new:project:ws-b");
    assert_eq!(state.composer_edit.text, "beta landing draft");
    assert!(!state.composer_drafts.contains_key("th-a"));

    // Navigating back to chat (including via Back history) must stay on landing, not deleted th-a.
    state.dispatch(Action::Navigate(NavAction::GoBack));
    assert_eq!(state.nav.current().view, ViewId::Chat);
    assert_eq!(state.nav.current().active_thread_id, None);
    assert_eq!(state.composer_key(), "new:project:ws-b");

    // Submitting from the landing creates a new draft chat in Beta instead of silently no-oping.
    crate::views::chat::composer::submit_composer_message(&mut state);
    let active = state
        .active_thread()
        .expect("sending from landing after workspace removal should create a new thread");
    assert_eq!(active.workspace_id, "ws-b");
}

#[test]
fn remove_workspace_clears_matching_pending_trash_entry_and_trash_path_rejects_relative() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/b", 2));
    state.active_workspace_id = Some("ws-b".to_string());
    state.shell_ui.pending_trash_entry = Some(crate::views::shell::state::PendingTrashEntry {
        workspace_id: "ws-a".to_string(),
        path: "src/notes.md".to_string(),
        name: "notes.md".to_string(),
        is_dir: false,
    });

    // Removing an unrelated workspace leaves the pending trash prompt intact.
    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-b".to_string(),
    )));
    assert!(state.shell_ui.pending_trash_entry.is_some());

    // Removing the owning workspace clears the pending trash prompt.
    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-a".to_string(),
    )));
    assert!(state.shell_ui.pending_trash_entry.is_none());

    // Relative and empty paths are dropped instead of being re-based onto the active workspace.
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-c", "Gamma", "/tmp/c", 3));
    state.active_workspace_id = Some("ws-c".to_string());
    state.services.emitted_native_commands.clear();
    state.dispatch(Action::Native(NativeAction::TrashPath(
        "src/notes.md".to_string(),
    )));
    state.dispatch(Action::Native(NativeAction::TrashPath("   ".to_string())));
    assert!(
        !state
            .services
            .emitted_native_commands
            .iter()
            .any(|cmd| matches!(cmd, NativeCommand::TrashPath(_)))
    );

    let abs_path = std::env::temp_dir()
        .join("demo")
        .join("notes.md")
        .to_string_lossy()
        .into_owned();
    state.dispatch(Action::Native(NativeAction::TrashPath(abs_path.clone())));
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|cmd| matches!(cmd, NativeCommand::TrashPath(p) if p == &abs_path))
    );
}

#[test]
fn switching_workspace_clears_mcp_auth_drafts_only_when_target_changes() {
    let seed_drafts = |state: &mut AppState| {
        state
            .settings_ui
            .mcp_api_key_edits
            .insert("workspace::srv".to_string(), TextEdit::new("secret-key"));
        state.settings_ui.mcp_oauth_entry_key = Some("workspace::oauth".to_string());
        state.settings_ui.mcp_oauth_code_edit = TextEdit::new("oauth-code");
    };
    let assert_drafts_present = |state: &AppState| {
        assert_eq!(state.settings_ui.mcp_api_key_edits.len(), 1);
        assert_eq!(
            state.settings_ui.mcp_oauth_entry_key.as_deref(),
            Some("workspace::oauth")
        );
        assert_eq!(state.settings_ui.mcp_oauth_code_edit.text, "oauth-code");
    };
    let assert_drafts_cleared = |state: &AppState| {
        assert!(state.settings_ui.mcp_api_key_edits.is_empty());
        assert!(state.settings_ui.mcp_oauth_entry_key.is_none());
        assert!(state.settings_ui.mcp_oauth_code_edit.text.is_empty());
    };

    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/b", 2));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-c", "Gamma", "/tmp/c", 3));
    state.active_workspace_id = Some("ws-a".to_string());
    state.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
        SettingsPageId::ToolAccess,
    ))));
    seed_drafts(&mut state);

    // No-op re-selection, same-workspace update, and removing an unrelated workspace keep drafts.
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-a".to_string(),
    )));
    assert_drafts_present(&state);

    state.apply_store_event(StoreEvent::WorkspaceAdded(WorkspaceRecord::new(
        "ws-a", "Alpha", "/tmp/a", 1,
    )));
    assert_drafts_present(&state);

    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-c".to_string(),
    )));
    assert_drafts_present(&state);

    // Switching to a different workspace clears drafts.
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-b".to_string(),
    )));
    assert_drafts_cleared(&state);

    // Removing the active workspace clears drafts.
    seed_drafts(&mut state);
    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-b".to_string(),
    )));
    assert_drafts_cleared(&state);

    // Removing the fallback management workspace when active_workspace_id is None clears drafts.
    state.active_workspace_id = None;
    seed_drafts(&mut state);
    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-a".to_string(),
    )));
    assert_drafts_cleared(&state);
}

#[test]
fn task_artifact_read_fetches_version_preview_and_guards_stale_preview_responses() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.dispatch(Action::Navigate(NavAction::OpenTask("task-a".to_string())));
    state.apply_task_record_update(
        "ws-1",
        &json!({
            "id": "task-a",
            "title": "Task A",
            "status": "waiting_for_input",
            "revision": 2,
            "artifacts": [{
                "id": "art-1",
                "path": "reports/summary.md",
                "title": "Summary",
                "kind": "markdown"
            }]
        }),
    );

    // Inspect artifact: sends `task/artifact/read`.
    state.dispatch(Action::Task(TaskAction::ReadArtifact {
        workspace_id: "ws-1".to_string(),
        task_id: "task-a".to_string(),
        artifact_id: "art-1".to_string(),
    }));
    let read_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/artifact/read" => Some(*request_id),
            _ => None,
        })
        .expect("expected task/artifact/read request");

    // Canonical `TaskArtifactDetail` carries metadata & versions, not inline content.
    state.apply_ws_response(
        "ws-1",
        read_req_id,
        "task/artifact/read",
        Ok(json!({
            "artifact": {
                "id": "art-1",
                "taskId": "task-a",
                "path": "reports/summary.md",
                "title": "Summary",
                "kind": "markdown"
            },
            "versions": [
                { "id": "ver-1", "artifactId": "art-1", "version": 1, "changeSummary": "Draft" },
                { "id": "ver-2", "artifactId": "art-1", "version": 2, "changeSummary": "Final" }
            ],
            "latestVersionId": "ver-2",
            "acceptedVersionId": null
        })),
    );

    // Must automatically request `task/artifact/version/preview` for latestVersionId `ver-2`.
    let (preview_req_id, preview_params) = state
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
            } if method == "task/artifact/version/preview" => Some((*request_id, params.clone())),
            _ => None,
        })
        .expect("expected automatic task/artifact/version/preview request");
    assert_eq!(preview_params["taskId"], "task-a");
    assert_eq!(preview_params["artifactId"], "art-1");
    assert_eq!(preview_params["versionId"], "ver-2");

    state.apply_ws_response(
        "ws-1",
        preview_req_id,
        "task/artifact/version/preview",
        Ok(json!({
            "versionId": "ver-2",
            "preview": {
                "kind": "text",
                "filename": "summary.md",
                "mimeType": "text/markdown",
                "sizeBytes": 18,
                "sha256": "abc123",
                "warnings": [],
                "text": "# Final Summary\nOk",
                "encoding": "utf-8"
            }
        })),
    );
    let active = state.active_task.as_ref().unwrap();
    assert_eq!(
        active.selected_artifact_version_id.as_deref(),
        Some("ver-2")
    );
    assert_eq!(
        active
            .artifact_previews_by_version_id
            .get("ver-2")
            .and_then(|p| p.get("text"))
            .and_then(Value::as_str),
        Some("# Final Summary\nOk")
    );

    // Request preview of older version `ver-1`, then switch to `task-b` before reply arrives.
    state.dispatch(Action::Task(TaskAction::PreviewArtifactVersion {
        workspace_id: "ws-1".to_string(),
        task_id: "task-a".to_string(),
        artifact_id: "art-1".to_string(),
        version_id: "ver-1".to_string(),
    }));
    let stale_preview_req_id = state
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
            } if method == "task/artifact/version/preview" && params["versionId"] == "ver-1" => {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("expected task/artifact/version/preview for ver-1");

    state.dispatch(Action::Navigate(NavAction::OpenTask("task-b".to_string())));
    state.apply_task_record_update(
        "ws-1",
        &json!({
            "id": "task-b",
            "title": "Task B",
            "status": "running",
            "revision": 1,
            "artifacts": []
        }),
    );
    state.apply_ws_response(
        "ws-1",
        stale_preview_req_id,
        "task/artifact/version/preview",
        Ok(json!({
            "versionId": "ver-1",
            "preview": { "kind": "text", "text": "Stale draft from task-a" }
        })),
    );
    assert!(
        !state
            .active_task
            .as_ref()
            .unwrap()
            .artifact_previews_by_version_id
            .contains_key("ver-1"),
        "late preview response from task-a must not pollute task-b"
    );
}

#[test]
fn task_request_changes_retains_feedback_on_failure_and_clears_on_success() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.shell_ui.open_task_feedback("ws-1", "task-1");
    *state.shell_ui.task_feedback_edit_mut("ws-1", "task-1") =
        TextEdit::new("Add error handling for timeouts");

    let feedback_text = state
        .shell_ui
        .task_feedback_edit("ws-1", "task-1")
        .unwrap()
        .text
        .clone();
    state.dispatch(Action::Task(TaskAction::RequestChanges {
        workspace_id: "ws-1".to_string(),
        task_id: "task-1".to_string(),
        expected_revision: 3,
        feedback: feedback_text,
    }));
    let req_1 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/requestChanges" => Some(*request_id),
            _ => None,
        })
        .expect("expected task/requestChanges request");
    assert!(state.shell_ui.is_task_feedback_open("ws-1", "task-1"));
    assert!(state.shell_ui.is_task_feedback_submitting("ws-1", "task-1"));
    assert_eq!(
        state
            .shell_ui
            .task_feedback_edit("ws-1", "task-1")
            .unwrap()
            .text,
        "Add error handling for timeouts"
    );

    // Revision conflict or disconnect error must keep the editor open & preserve text for retry.
    state.apply_ws_response(
        "ws-1",
        req_1,
        "task/requestChanges",
        Err(WsRpcError {
            code: -32000,
            message: "Revision conflict".to_string(),
            data: None,
        }),
    );
    assert!(state.shell_ui.is_task_feedback_open("ws-1", "task-1"));
    assert!(!state.shell_ui.is_task_feedback_submitting("ws-1", "task-1"));
    assert_eq!(
        state
            .shell_ui
            .task_feedback_edit("ws-1", "task-1")
            .unwrap()
            .text,
        "Add error handling for timeouts"
    );

    // Retry with updated revision succeeds -> closes and clears feedback editor.
    let retry_text = state
        .shell_ui
        .task_feedback_edit("ws-1", "task-1")
        .unwrap()
        .text
        .clone();
    state.dispatch(Action::Task(TaskAction::RequestChanges {
        workspace_id: "ws-1".to_string(),
        task_id: "task-1".to_string(),
        expected_revision: 4,
        feedback: retry_text,
    }));
    let req_2 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/requestChanges" => Some(*request_id),
            _ => None,
        })
        .expect("expected retry task/requestChanges request");
    state.apply_ws_response(
        "ws-1",
        req_2,
        "task/requestChanges",
        Ok(json!({
            "task": {
                "id": "task-1",
                "title": "Task 1",
                "status": "in_progress",
                "revision": 5
            }
        })),
    );
    assert!(!state.shell_ui.is_task_feedback_open("ws-1", "task-1"));
    assert!(!state.shell_ui.is_task_feedback_submitting("ws-1", "task-1"));
    assert!(
        state
            .shell_ui
            .task_feedback_edit("ws-1", "task-1")
            .is_none()
    );
}

#[test]
fn task_request_changes_drafts_are_scoped_per_task_across_navigation() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.active_workspace_id = Some("ws-1".to_string());

    // User opens Request changes on task A and enters feedback.
    state.shell_ui.open_task_feedback("ws-1", "task-a");
    state.shell_ui.task_feedback_edit_mut("ws-1", "task-a").text =
        "Fix regression in task A".to_string();

    // Navigating to task B must NOT expose task A's open bar or draft text.
    assert!(state.shell_ui.is_task_feedback_open("ws-1", "task-a"));
    assert!(!state.shell_ui.is_task_feedback_open("ws-1", "task-b"));
    assert!(
        state
            .shell_ui
            .task_feedback_edit("ws-1", "task-b")
            .is_none()
    );

    // Submitting task A while opening an independent draft on task B isolates both tasks.
    state.dispatch(Action::Task(TaskAction::RequestChanges {
        workspace_id: "ws-1".to_string(),
        task_id: "task-a".to_string(),
        expected_revision: 2,
        feedback: "Fix regression in task A".to_string(),
    }));
    let req_a = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/requestChanges" => Some(*request_id),
            _ => None,
        })
        .expect("expected task/requestChanges request for task-a");

    state.shell_ui.open_task_feedback("ws-1", "task-b");
    state.shell_ui.task_feedback_edit_mut("ws-1", "task-b").text =
        "Refine summary in task B".to_string();
    assert!(state.shell_ui.is_task_feedback_open("ws-1", "task-b"));
    assert!(!state.shell_ui.is_task_feedback_open("ws-1", "task-a"));
    assert!(state.shell_ui.is_task_feedback_submitting("ws-1", "task-a"));
    assert!(!state.shell_ui.is_task_feedback_submitting("ws-1", "task-b"));

    // Task A completing clears ONLY task A; task B's open draft stays untouched.
    state.apply_ws_response(
        "ws-1",
        req_a,
        "task/requestChanges",
        Ok(json!({
            "task": {
                "id": "task-a",
                "title": "Task A",
                "status": "in_progress",
                "revision": 3
            }
        })),
    );
    assert!(!state.shell_ui.is_task_feedback_submitting("ws-1", "task-a"));
    assert!(
        state
            .shell_ui
            .task_feedback_edit("ws-1", "task-a")
            .is_none()
    );
    assert!(state.shell_ui.is_task_feedback_open("ws-1", "task-b"));
    assert_eq!(
        state
            .shell_ui
            .task_feedback_edit("ws-1", "task-b")
            .map(|e| e.text.as_str()),
        Some("Refine summary in task B")
    );
}

#[test]
fn task_resolve_questions_retains_drafts_on_failure_and_clears_acknowledged_on_success() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.active_workspace_id = Some("ws-1".to_string());

    let q1_key = ("task-1".to_string(), "q-1".to_string());
    let q2_key = ("task-1".to_string(), "q-2".to_string());
    let q3_key = ("task-1".to_string(), "q-3".to_string());
    let other_task_key = ("task-2".to_string(), "q-1".to_string());

    state
        .shell_ui
        .task_question_answers
        .insert(q1_key.clone(), "opt-a".to_string());
    state
        .shell_ui
        .task_question_reply_edits
        .insert(q2_key.clone(), TextEdit::new("Use staging endpoint"));
    state
        .shell_ui
        .task_question_reply_edits
        .insert(q3_key.clone(), TextEdit::new("Unsent draft for q3"));
    state
        .shell_ui
        .task_question_reply_edits
        .insert(other_task_key.clone(), TextEdit::new("Other task draft"));

    let answers = vec![
        crate::actions::TaskQuestionAnswerParam {
            question_id: "q-1".to_string(),
            option_id: Some("opt-a".to_string()),
            text: None,
        },
        crate::actions::TaskQuestionAnswerParam {
            question_id: "q-2".to_string(),
            option_id: None,
            text: Some("Use staging endpoint".to_string()),
        },
    ];

    state.dispatch(Action::Task(TaskAction::ResolveQuestions {
        workspace_id: "ws-1".to_string(),
        task_id: "task-1".to_string(),
        expected_revision: 2,
        answers: answers.clone(),
    }));
    let req_1 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/questions/resolve" => Some(*request_id),
            _ => None,
        })
        .expect("expected task/questions/resolve request");
    assert!(state.pending_task_questions_rpcs.contains_key(&req_1));

    // RPC failure must unlock submission while retaining all drafts for retry.
    state.apply_ws_response(
        "ws-1",
        req_1,
        "task/questions/resolve",
        Err(WsRpcError {
            code: -32000,
            message: "Revision conflict".to_string(),
            data: None,
        }),
    );
    assert!(!state.pending_task_questions_rpcs.contains_key(&req_1));
    assert_eq!(
        state
            .shell_ui
            .task_question_answers
            .get(&q1_key)
            .map(String::as_str),
        Some("opt-a")
    );
    assert_eq!(
        state
            .shell_ui
            .task_question_reply_edits
            .get(&q2_key)
            .map(|e| e.text.as_str()),
        Some("Use staging endpoint")
    );

    // Disconnecting mid-flight must also unlock submission while preserving drafts.
    state.dispatch(Action::Task(TaskAction::ResolveQuestions {
        workspace_id: "ws-1".to_string(),
        task_id: "task-1".to_string(),
        expected_revision: 3,
        answers: answers.clone(),
    }));
    assert_eq!(state.pending_task_questions_rpcs.len(), 1);
    state.apply_store_event(StoreEvent::WsStateChanged {
        epoch: 0,
        workspace_id: "ws-1".to_string(),
        state: WsConnectionState::Reconnecting {
            attempt: 1,
            max_attempts: 5,
            delay_ms: 1000,
            reason: "dropped".to_string(),
        },
    });
    assert!(state.pending_task_questions_rpcs.is_empty());
    assert!(
        state
            .shell_ui
            .task_question_reply_edits
            .contains_key(&q2_key)
    );

    // Successful retry clears ONLY the acknowledged answers/replies while keeping open q-3 and task-2 drafts.
    state.dispatch(Action::Task(TaskAction::ResolveQuestions {
        workspace_id: "ws-1".to_string(),
        task_id: "task-1".to_string(),
        expected_revision: 3,
        answers,
    }));
    let req_3 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "task/questions/resolve" => Some(*request_id),
            _ => None,
        })
        .expect("expected retry task/questions/resolve request");
    state.apply_ws_response(
        "ws-1",
        req_3,
        "task/questions/resolve",
        Ok(json!({
            "task": {
                "id": "task-1",
                "title": "Task 1",
                "status": "needs_input",
                "revision": 4,
                "questions": [{ "id": "q-3", "prompt": "Still open?" }]
            }
        })),
    );
    assert!(state.pending_task_questions_rpcs.is_empty());
    assert!(!state.shell_ui.task_question_answers.contains_key(&q1_key));
    assert!(
        !state
            .shell_ui
            .task_question_reply_edits
            .contains_key(&q2_key)
    );
    assert_eq!(
        state
            .shell_ui
            .task_question_reply_edits
            .get(&q3_key)
            .map(|e| e.text.as_str()),
        Some("Unsent draft for q3")
    );
    assert_eq!(
        state
            .shell_ui
            .task_question_reply_edits
            .get(&other_task_key)
            .map(|e| e.text.as_str()),
        Some("Other task draft")
    );
}

#[test]
fn task_create_preserves_idempotency_key_across_disconnect_and_error_retries() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.shell_ui.task_create_open = true;
    state.shell_ui.task_create_title_edit = TextEdit::new("Audit dependencies");
    state.shell_ui.task_create_objective_edit =
        TextEdit::new("Check outdated crates and open follow-ups");

    let make_action = || {
        Action::Task(TaskAction::CreateTask {
            workspace_id: "ws-1".to_string(),
            title: "Audit dependencies".to_string(),
            objective: "Check outdated crates and open follow-ups".to_string(),
            context: None,
            review_required: Some(true),
            provider: None,
            model: None,
            idempotency_key: None,
            requirements: Vec::new(),
            work_items: Vec::new(),
        })
    };
    let last_create_req = |state: &AppState| {
        state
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
                } if method == "task/create" => Some((
                    *request_id,
                    params["idempotencyKey"].as_str().unwrap_or("").to_string(),
                )),
                _ => None,
            })
            .expect("expected task/create request")
    };

    state.dispatch(make_action());
    let (_req_1, key_1) = last_create_req(&state);
    assert!(!key_1.is_empty());
    assert!(state.shell_ui.task_create_submitting);

    // Lost response on disconnect unlocks retry while preserving the exact idempotency key.
    state.apply_store_event(StoreEvent::WsStateChanged {
        epoch: 0,
        workspace_id: "ws-1".to_string(),
        state: WsConnectionState::Reconnecting {
            attempt: 1,
            max_attempts: 5,
            delay_ms: 1000,
            reason: "dropped".to_string(),
        },
    });
    assert!(!state.shell_ui.task_create_submitting);
    assert!(state.shell_ui.task_create_open);

    state.dispatch(make_action());
    let (req_2, key_2) = last_create_req(&state);
    assert_eq!(
        key_2, key_1,
        "retry after disconnect must reuse idempotencyKey"
    );

    // RPC error also unlocks retry while retaining the same idempotency key.
    state.apply_ws_response(
        "ws-1",
        req_2,
        "task/create",
        Err(WsRpcError {
            code: -32000,
            message: "Temporary error".to_string(),
            data: None,
        }),
    );
    assert!(!state.shell_ui.task_create_submitting);
    state.dispatch(make_action());
    let (req_3, key_3) = last_create_req(&state);
    assert_eq!(
        key_3, key_1,
        "retry after RPC error must reuse idempotencyKey"
    );

    // Server acknowledgement clears the draft and its idempotency key so the next task gets a fresh key.
    state.apply_ws_response(
        "ws-1",
        req_3,
        "task/create",
        Ok(json!({
            "task": {
                "id": "task-1",
                "title": "Audit dependencies",
                "status": "in_progress",
                "revision": 1
            }
        })),
    );
    assert!(!state.shell_ui.task_create_open);
    assert!(!state.shell_ui.task_create_submitting);
    assert!(state.shell_ui.task_create_idempotency_key.is_none());

    state.shell_ui.task_create_open = true;
    state.dispatch(make_action());
    let (_req_4, key_4) = last_create_req(&state);
    assert_ne!(
        key_4, key_1,
        "new draft after acknowledgement must get a fresh idempotencyKey"
    );

    // Explicit discard clears the draft and key so reopening starts with a fresh key.
    state.shell_ui.reset_task_create_draft();
    assert!(state.shell_ui.task_create_idempotency_key.is_none());
    state.shell_ui.task_create_open = true;
    state.dispatch(make_action());
    let (_req_5, key_5) = last_create_req(&state);
    assert_ne!(
        key_5, key_4,
        "draft after explicit cancel must get a fresh idempotencyKey"
    );
}

#[test]
fn workspace_list_changed_reconciles_server_added_worktree_and_preserves_across_save() {
    let mut state = AppState::default();
    let ws_1 = WorkspaceRecord::new("ws-1", "Main Repo", "/tmp/main-repo", 1_700_000_000_000);
    state.workspaces.push(ws_1.clone());
    state.workspace_order.push("ws-1".to_string());
    state.active_workspace_id = Some("ws-1".to_string());
    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-1".to_string(),
        epoch: 0,
        state: WsConnectionState::Connected,
    });
    state.services.emitted_ws_commands.clear();
    state.services.emitted_native_commands.clear();

    // Simulate the server registering a managed worktree project in `state.json` before
    // the desktop reconciles `workspace/listChanged`.
    let on_disk_doc = json!({
        "version": 2,
        "workspaces": [
            {
                "id": "ws-1",
                "name": "Main Repo",
                "path": "/tmp/main-repo",
                "workspaceKind": "project",
                "createdAt": "2023-11-14T22:13:20.000Z",
                "lastOpenedAt": "2023-11-14T22:13:20.000Z",
                "defaultEnableMcp": true,
                "yolo": false
            },
            {
                "id": "project-wt1",
                "name": "Feature Worktree",
                "path": "/tmp/main-repo-wt1",
                "workspaceKind": "project",
                "createdAt": "2023-11-14T22:14:00.000Z",
                "lastOpenedAt": "2023-11-14T22:14:00.000Z",
                "defaultEnableMcp": true,
                "yolo": false
            }
        ],
        "threads": [
            {
                "id": "th-wt1",
                "workspaceId": "project-wt1",
                "title": "Worktree thread",
                "status": "active",
                "sessionId": "th-wt1",
                "createdAt": "2023-11-14T22:14:00.000Z",
                "lastMessageAt": "2023-11-14T22:14:00.000Z"
            }
        ]
    });

    // A desktop save before `workspace/list` returns must preserve the server-added project and its thread.
    state.persist_state_for_shutdown();
    let pre_sync_snapshot = state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            NativeCommand::SavePersistedState(snap) => Some(snap.as_ref().clone()),
            _ => None,
        })
        .expect("expected SavePersistedState");
    let saved_before_sync = crate::native::persistence::merge_core_snapshot_into_document(
        on_disk_doc.clone(),
        &pre_sync_snapshot,
    );
    let ws_ids_before_sync: Vec<&str> = saved_before_sync["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["id"].as_str())
        .collect();
    assert!(
        ws_ids_before_sync.contains(&"project-wt1"),
        "desktop save must preserve server-added worktree workspace before reconciliation: {ws_ids_before_sync:?}"
    );
    assert!(
        saved_before_sync["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "th-wt1"),
        "desktop save must preserve threads anchored to server-added worktree workspace"
    );

    // Consuming `workspace/listChanged` fetches `workspace/list` and reconciles `project-wt1`.
    state.services.emitted_ws_commands.clear();
    state.services.emitted_native_commands.clear();
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "workspace/listChanged".to_string(),
        params: json!({}),
    });
    let list_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "workspace/list" => Some(*request_id),
            _ => None,
        })
        .expect("workspace/listChanged must request workspace/list");

    state.apply_ws_response(
        "ws-1",
        list_req_id,
        "workspace/list",
        Ok(json!({
            "workspaces": on_disk_doc["workspaces"],
            "activeWorkspaceId": "ws-1"
        })),
    );
    assert!(
        state.workspaces.iter().any(|w| w.id == "project-wt1"),
        "reconciled workspace/list must add project-wt1 to sidebar workspaces"
    );
    assert!(state.workspace_order.iter().any(|id| id == "project-wt1"));
    assert!(state.services.emitted_native_commands.iter().any(|cmd| {
        matches!(
            cmd,
            NativeCommand::StartWorkspaceServer { workspace_id, path, .. }
                if workspace_id == "project-wt1" && path == "/tmp/main-repo-wt1"
        )
    }));

    // Echoed `workspace/listChanged` with identical workspace list must not persist again (no loop).
    state.services.emitted_ws_commands.clear();
    state.services.emitted_native_commands.clear();
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "workspace/listChanged".to_string(),
        params: json!({}),
    });
    let echo_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "workspace/list" => Some(*request_id),
            _ => None,
        })
        .expect("expected echo workspace/list");
    state.apply_ws_response(
        "ws-1",
        echo_req_id,
        "workspace/list",
        Ok(json!({
            "workspaces": on_disk_doc["workspaces"],
            "activeWorkspaceId": "ws-1"
        })),
    );
    assert_eq!(state.workspaces.len(), 2);
    assert!(
        !state
            .services
            .emitted_native_commands
            .iter()
            .any(|cmd| matches!(cmd, NativeCommand::SavePersistedState(_))),
        "identical workspace/list echo must not re-save state.json"
    );

    // Explicit `RemoveWorkspace` still removes the workspace while preserving unrelated server-added workspaces.
    state.services.emitted_native_commands.clear();
    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "project-wt1".to_string(),
    )));
    let removal_snapshot = state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            NativeCommand::SavePersistedState(snap) => Some(snap.as_ref().clone()),
            _ => None,
        })
        .expect("expected SavePersistedState after RemoveWorkspace");
    assert!(
        removal_snapshot
            .removed_workspace_ids
            .iter()
            .any(|id| id == "project-wt1")
    );
    let mut disk_with_wt2 = on_disk_doc.clone();
    disk_with_wt2["workspaces"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": "project-wt2",
            "name": "Second Worktree",
            "path": "/tmp/main-repo-wt2",
            "workspaceKind": "project",
            "createdAt": "2023-11-14T22:15:00.000Z",
            "lastOpenedAt": "2023-11-14T22:15:00.000Z",
            "defaultEnableMcp": true,
            "yolo": false
        }));
    let after_remove_doc = crate::native::persistence::merge_core_snapshot_into_document(
        disk_with_wt2,
        &removal_snapshot,
    );
    let ws_ids_after_remove: Vec<&str> = after_remove_doc["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["id"].as_str())
        .collect();
    assert!(!ws_ids_after_remove.contains(&"project-wt1"));
    assert!(ws_ids_after_remove.contains(&"project-wt2"));
}

#[test]
fn skill_improvement_status_stays_scoped_per_workspace() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Project A", "/tmp/a", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Project B", "/tmp/b", 2));
    state.active_workspace_id = Some("ws-a".to_string());

    state.apply_ws_response(
        "ws-a",
        1,
        "cowork/skills/improvement/status",
        Ok(json!({
            "event": {
                "type": "skill_improvement_status",
                "excludedSkills": ["skill-a-excluded"],
                "skills": [{ "skillName": "skill-a-only", "writable": true }]
            }
        })),
    );

    assert!(
        state
            .skill_improvement_status_for_workspace("ws-a")
            .is_some()
    );
    assert!(
        state
            .skill_improvement_status_for_workspace("ws-b")
            .is_none(),
        "Project A's skill improvement status must not leak into Project B"
    );

    // Late response from ws-a after switching to ws-b stays scoped to ws-a.
    state.active_workspace_id = Some("ws-b".to_string());
    state.apply_ws_response(
        "ws-b",
        2,
        "cowork/skills/improvement/status",
        Ok(json!({
            "event": {
                "type": "skill_improvement_status",
                "excludedSkills": ["skill-b-excluded"],
                "skills": [{ "skillName": "skill-b-only", "writable": true }]
            }
        })),
    );
    assert_eq!(
        state
            .skill_improvement_status_for_workspace("ws-a")
            .unwrap()["event"]["excludedSkills"],
        json!(["skill-a-excluded"])
    );
    assert_eq!(
        state
            .skill_improvement_status_for_workspace("ws-b")
            .unwrap()["event"]["excludedSkills"],
        json!(["skill-b-excluded"])
    );
}

#[test]
fn task_lifecycle_reconciles_and_clears_source_session_lock() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.threads.push(ThreadRecord {
        id: "th-src".to_string(),
        session_id: Some("sess-src".to_string()),
        workspace_id: "ws-1".to_string(),
        title: "Original chat".to_string(),
        ..ThreadRecord::default()
    });

    // Task promotion via `task/created` locks the source conversation (matched by sessionId).
    state.apply_ws_notification(
        "ws-1",
        "task/created",
        json!({
            "task": {
                "id": "task-42",
                "title": "Migrate DB",
                "status": "in_progress",
                "revision": 1,
                "sourceSessionId": "sess-src"
            }
        }),
    );
    let lock = state
        .thread_runtime_by_id
        .get("th-src")
        .and_then(|rt| rt.source_task.as_ref())
        .expect("source thread must be locked after task promotion");
    assert_eq!(lock.task_id, "task-42");
    assert_eq!(lock.task_title, "Migrate DB");
    assert!(lock.read_only);

    // Terminal task update clears the source-session lock.
    state.apply_ws_notification(
        "ws-1",
        "task/updated",
        json!({
            "task": {
                "id": "task-42",
                "title": "Migrate DB",
                "status": "completed",
                "revision": 2,
                "sourceSessionId": "sess-src"
            }
        }),
    );
    assert!(
        state
            .thread_runtime_by_id
            .get("th-src")
            .and_then(|rt| rt.source_task.as_ref())
            .is_none(),
        "terminal task must release source-session lock"
    );

    // `task/list` restores active lock and clears stale locks on refresh.
    state.apply_ws_response(
        "ws-1",
        10,
        "task/list",
        Ok(json!({
            "tasks": [{
                "id": "task-42",
                "title": "Migrate DB (reopened)",
                "status": "awaiting_review",
                "revision": 3,
                "sourceSessionId": "sess-src"
            }]
        })),
    );
    let restored = state
        .thread_runtime_by_id
        .get("th-src")
        .and_then(|rt| rt.source_task.as_ref())
        .expect("active task in task/list must lock source thread");
    assert_eq!(restored.task_title, "Migrate DB (reopened)");
}

#[test]
fn subagent_upsert_retains_draft_on_failure_and_closes_on_success() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.settings_ui.subagent_dialog_open = true;
    state.settings_ui.subagent_editing_id = Some("reviewer".to_string());
    state.settings_ui.subagent_prompt_edit = TextEdit::new("Custom security audit prompt");

    let input = AgentProfileUpsertInputWire {
        scope: "workspace".to_string(),
        id: "reviewer".to_string(),
        display_name: "Reviewer".to_string(),
        description: "Audits changes".to_string(),
        enabled: true,
        base_role: "reviewer".to_string(),
        prompt: "Custom security audit prompt".to_string(),
        allowed_built_in_tools: vec!["read".to_string()],
        allowed_mcp_servers: Vec::new(),
        skill_names: Vec::new(),
        model: None,
        reasoning_effort: None,
        default_task_type: None,
        default_context_mode: None,
    };
    state.dispatch(Action::Settings(SettingsAction::UpsertAgentProfile {
        workspace_id: "ws-1".to_string(),
        input: input.clone(),
    }));
    let req_1 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/agentProfiles/upsert" => Some(*request_id),
            _ => None,
        })
        .expect("expected cowork/agentProfiles/upsert request");
    assert!(state.settings_ui.subagent_dialog_open);
    assert!(state.settings_ui.subagent_saving);

    // Save error keeps dialog open, preserves editing ID & custom prompt, and surfaces error.
    state.apply_ws_response(
        "ws-1",
        req_1,
        "cowork/agentProfiles/upsert",
        Err(WsRpcError {
            code: -32000,
            message: "Disk full".to_string(),
            data: None,
        }),
    );
    assert!(state.settings_ui.subagent_dialog_open);
    assert!(!state.settings_ui.subagent_saving);
    assert_eq!(
        state.settings_ui.subagent_editing_id.as_deref(),
        Some("reviewer")
    );
    assert_eq!(
        state.settings_ui.subagent_prompt_edit.text,
        "Custom security audit prompt"
    );
    assert_eq!(
        state.settings_ui.subagent_save_error.as_deref(),
        Some("Disk full")
    );

    // Retry succeeds -> closes editor and clears editing/saving state.
    state.dispatch(Action::Settings(SettingsAction::UpsertAgentProfile {
        workspace_id: "ws-1".to_string(),
        input,
    }));
    let req_2 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/agentProfiles/upsert" => Some(*request_id),
            _ => None,
        })
        .expect("expected retry cowork/agentProfiles/upsert request");
    state.apply_ws_response(
        "ws-1",
        req_2,
        "cowork/agentProfiles/upsert",
        Ok(json!({ "event": { "type": "agent_profiles_catalog", "profiles": [] } })),
    );
    assert!(!state.settings_ui.subagent_dialog_open);
    assert!(!state.settings_ui.subagent_saving);
    assert!(state.settings_ui.subagent_editing_id.is_none());
    assert!(state.settings_ui.subagent_save_error.is_none());
}

#[test]
fn add_workspace_queues_inherited_defaults_for_apply_on_initialize() {
    let mut state = AppState::default();
    let mut existing = WorkspaceRecord::new("ws-base", "Base", "/tmp/base", 1);
    existing.default_enable_mcp = false;
    existing.default_provider = Some("openai".to_string());
    existing.default_model = Some("gpt-5.4".to_string());
    existing.default_child_model_routing_mode = Some("cross-provider-allowlist".to_string());
    existing.provider_options = Some(json!({
        "openai": {
            "baseURL": "https://example.invalid/v1",
            "reasoningEffort": "high"
        }
    }));
    existing.defaults = json!({
        "defaultToolCalling": { "codeMode": true },
        "defaultToolOutputOverflowChars": Value::Null
    });
    state.workspaces.push(existing);
    state.active_workspace_id = Some("ws-base".to_string());

    state.dispatch(Action::Native(NativeAction::AddWorkspace {
        path: std::path::PathBuf::from("/tmp/new-proj"),
        name: Some("New Project".to_string()),
    }));
    let new_id = state
        .active_workspace_id
        .clone()
        .expect("new workspace active");
    assert_ne!(new_id, "ws-base");
    assert!(
        state
            .pending_defaults_apply_by_workspace
            .contains_key(&new_id),
        "AddWorkspace must enqueue inherited defaults before server initialization"
    );

    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: new_id.clone(),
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
        workspace_id: new_id.clone(),
        epoch: 0,
        result: Box::new(init_res),
    });
    let applied = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                workspace_id,
                method,
                params,
                ..
            } if workspace_id == &new_id && method == "cowork/session/defaults/apply" => {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("expected cowork/session/defaults/apply flushed on initialize");
    assert_eq!(applied["enableMcp"], json!(false));
    assert_eq!(applied["provider"], json!("openai"));
    assert_eq!(applied["model"], json!("gpt-5.4"));
    assert_eq!(
        applied["config"]["childModelRoutingMode"],
        json!("cross-provider-allowlist")
    );
    assert_eq!(applied["config"]["toolCalling"]["codeMode"], json!(true));
    assert_eq!(
        applied["config"].get("toolOutputOverflowChars"),
        Some(&Value::Null),
        "inherited explicit null overflow disablement must be preserved in defaults apply"
    );
    assert!(
        applied["config"]
            .get("clearToolOutputOverflowChars")
            .is_none(),
        "explicit null overflow disablement must not be rewritten into a clear sentinel"
    );
    assert_eq!(
        applied["config"]["providerOptions"]["openai"]["reasoningEffort"],
        json!("high")
    );
    assert!(
        applied["config"]["providerOptions"]["openai"]
            .get("baseURL")
            .is_none(),
        "inherited providerOptions must strip endpoint overrides before defaults apply"
    );
}

#[test]
fn mcp_upsert_retains_draft_on_failure_and_closes_on_success() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1));
    state.settings_ui.mcp_editor_open = true;
    state.settings_ui.mcp_editing_name = Some("docs".to_string());
    state.settings_ui.mcp_editing_source = Some("user".to_string());
    state.settings_ui.mcp_editing_base_config = Some(json!({ "extra": 1 }));
    state.settings_ui.mcp_url_edit = TextEdit::new("https://mcp.example.com");

    state.dispatch(Action::Settings(SettingsAction::UpsertScopedMcpServer {
        workspace_id: "ws-1".to_string(),
        name: "docs".to_string(),
        source: "user".to_string(),
        previous_name: None,
        server: json!({
            "enabled": true,
            "transport": { "type": "http", "url": "https://mcp.example.com" }
        }),
    }));
    let req_1 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/mcp/server/upsert" => Some(*request_id),
            _ => None,
        })
        .expect("expected cowork/mcp/server/upsert request");
    assert!(state.settings_ui.mcp_editor_open);
    assert!(state.settings_ui.mcp_editor_saving);

    state.apply_ws_response(
        "ws-1",
        req_1,
        "cowork/mcp/server/upsert",
        Err(WsRpcError {
            code: -32000,
            message: "Permission denied writing mcp config".to_string(),
            data: None,
        }),
    );
    assert!(state.settings_ui.mcp_editor_open);
    assert!(!state.settings_ui.mcp_editor_saving);
    assert_eq!(state.settings_ui.mcp_editing_name.as_deref(), Some("docs"));
    assert!(state.settings_ui.mcp_editing_base_config.is_some());
    assert_eq!(
        state.settings_ui.mcp_url_edit.text,
        "https://mcp.example.com"
    );
    assert_eq!(
        state.settings_ui.mcp_editor_error.as_deref(),
        Some("Permission denied writing mcp config")
    );

    // Retry succeeds -> closes editor and resets draft metadata.
    state.dispatch(Action::Settings(SettingsAction::UpsertScopedMcpServer {
        workspace_id: "ws-1".to_string(),
        name: "docs".to_string(),
        source: "user".to_string(),
        previous_name: None,
        server: json!({
            "enabled": true,
            "transport": { "type": "http", "url": "https://mcp.example.com" }
        }),
    }));
    let req_2 = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/mcp/server/upsert" => Some(*request_id),
            _ => None,
        })
        .expect("expected retry cowork/mcp/server/upsert request");
    state.apply_ws_response(
        "ws-1",
        req_2,
        "cowork/mcp/server/upsert",
        Ok(json!({ "event": { "servers": [] } })),
    );
    assert!(!state.settings_ui.mcp_editor_open);
    assert!(!state.settings_ui.mcp_editor_saving);
    assert!(state.settings_ui.mcp_editing_name.is_none());
    assert!(state.settings_ui.mcp_editing_base_config.is_none());
    assert!(state.settings_ui.mcp_editor_error.is_none());
}

#[test]
fn workspace_file_changed_refreshes_non_presentation_file_preview() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/repo", 1));
    state.active_file_preview = Some(FilePreviewState {
        workspace_id: "ws-1".to_string(),
        path: "/tmp/repo/report.csv".to_string(),
        title: "report.csv".to_string(),
        content: Some("a,b\n1,2\n".to_string()),
        is_binary: false,
        is_markdown: false,
        truncated: false,
        error: None,
        spreadsheet: None,
        image: None,
        presentation: None,
    });
    state.services.emitted_native_commands.clear();

    state.apply_ws_notification(
        "ws-1",
        "cowork/workspace/fileChanged",
        json!({ "path": "report.csv", "kind": "changed" }),
    );
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                NativeCommand::ReadFilePreview { workspace_id, path, .. }
                    if workspace_id == "ws-1" && path == "/tmp/repo/report.csv"
            )),
        "ordinary file previews must reload on cowork/workspace/fileChanged"
    );
}

#[test]
fn archive_thread_updates_archived_chats_list_immediately_and_reconciles_response() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/repo", 1));
    state.threads.push(ThreadRecord {
        id: "th-arch".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Design review".to_string(),
        ..ThreadRecord::default()
    });

    state.dispatch(Action::Chat(ChatAction::ArchiveThread(
        "th-arch".to_string(),
    )));
    assert_eq!(state.archived_threads.len(), 1);
    assert_eq!(state.archived_threads[0].id, "th-arch");
    assert_eq!(state.archived_threads[0].title, "Design review");

    // Server `thread/archived/set` response reconciles authoritative archivedAt & unarchive.
    state.apply_ws_response(
        "ws-1",
        42,
        "thread/archived/set",
        Ok(json!({
            "thread": {
                "id": "th-arch",
                "title": "Design review",
                "archived": true,
                "archivedAt": 1_770_000_000_000_i64
            }
        })),
    );
    assert_eq!(state.archived_threads.len(), 1);
    assert_eq!(state.archived_threads[0].archived_at, 1_770_000_000_000_i64);

    state.apply_ws_response(
        "ws-1",
        43,
        "thread/archived/set",
        Ok(json!({
            "thread": {
                "id": "th-arch",
                "title": "Design review",
                "archived": false
            }
        })),
    );
    assert!(state.archived_threads.is_empty());
}

#[test]
fn live_clock_advances_only_once_per_second_while_a_thread_is_busy() {
    let mut state = AppState {
        now_secs: 100.25,
        ..AppState::default()
    };
    assert_eq!(state.tick_live_clock(), (false, None));
    assert_eq!(state.live_clock_secs(), 100.25);

    state.thread_runtime_by_id.insert(
        "th-busy".to_string(),
        ThreadRuntime {
            streaming: true,
            ..ThreadRuntime::default()
        },
    );
    let (changed, wake) = state.tick_live_clock();
    assert!(changed);
    assert!(wake.is_some_and(|d| (d - 0.755).abs() < 1e-6));
    assert_eq!(state.live_clock_secs(), 100.0);

    // Polls within the same second refresh `now_secs` but leave the rendered clock alone.
    state.now_secs = 100.9;
    assert!(!state.tick_live_clock().0);
    assert_eq!(state.live_clock_secs(), 100.0);

    state.now_secs = 101.1;
    assert!(state.tick_live_clock().0);
    assert_eq!(state.live_clock_secs(), 101.0);

    state.thread_runtime_by_id.clear();
    assert_eq!(state.tick_live_clock(), (false, None));
    assert_eq!(state.live_clock_second, None);
}

#[test]
fn mcp_auth_challenge_toast_links_the_url_and_clears_on_result() {
    let mut state = AppState::default();
    let challenge = json!({
        "type": "mcp_server_auth_challenge",
        "name": "Executor",
        "challenge": {
            "instructions": "Complete sign-in in your browser.",
            "url": "https://app.executor.sh/api/auth/oauth2/authorize?response_type=code&client_id=abc",
        },
    });
    state.apply_mcp_auth_event("ws-1", &challenge);
    state.apply_mcp_auth_event("ws-1", &challenge);
    assert_eq!(
        state.toasts.len(),
        1,
        "a repeated challenge replaces its toast"
    );
    let toast = &state.toasts[0];
    assert_eq!(toast.key, "mcp-auth-challenge:Executor");
    assert_eq!(
        toast.description.as_deref(),
        Some("Complete sign-in in your browser. Sign-in page: app.executor.sh")
    );
    assert_eq!(
        toast.link.as_deref(),
        Some("https://app.executor.sh/api/auth/oauth2/authorize?response_type=code&client_id=abc")
    );

    state.apply_mcp_auth_event(
        "ws-1",
        &json!({
            "type": "mcp_server_auth_result",
            "name": "Executor",
            "ok": true,
            "message": "OAuth authorization completed.",
        }),
    );
    let keys: Vec<&str> = state.toasts.iter().map(|t| t.key.as_str()).collect();
    assert_eq!(keys, ["mcp-auth-result:Executor"]);
}

#[test]
fn thread_window_bind_pins_project_membership_without_moving_execution_workspace() {
    let mut state = AppState {
        scene_mode: true,
        window_mode: WindowMode::Thread,
        ..Default::default()
    };
    state.workspaces.push(crate::state::WorkspaceRecord {
        id: "ws-exec".into(),
        name: "Execution".into(),
        path: "/tmp/exec".into(),
        ..Default::default()
    });
    state.workspaces.push(crate::state::WorkspaceRecord {
        id: "ws-project".into(),
        name: "Project".into(),
        path: "/tmp/project".into(),
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "th-window".into(),
        workspace_id: "ws-exec".into(),
        project_id: Some("ws-project".into()),
        title: "Window chat".into(),
        unread: true,
        ..Default::default()
    });
    state.composer_drafts.insert(
        "th-window".into(),
        ComposerDraft {
            text: "draft in shared core".into(),
            ..Default::default()
        },
    );
    state.active_workspace_id = Some("ws-main".into());
    state.thread_window_target = Some("th-window".into());
    state.thread_window_bind_pending = true;

    assert!(state.bind_thread_window_if_needed());
    assert_eq!(state.route().active_thread_id.as_deref(), Some("th-window"));
    assert_eq!(
        state.active_workspace_id.as_deref(),
        Some("ws-main"),
        "binding a popped-out thread window must not clobber Main's shared active_workspace_id"
    );
    assert_eq!(state.composer_edit.text, "draft in shared core");
    assert_eq!(
        state.thread_window_bound_thread_id.as_deref(),
        Some("th-window")
    );
    assert_eq!(
        state.threads[0].workspace_id, "ws-exec",
        "project membership must not change command execution cwd"
    );
    assert!(!state.threads[0].unread);
    assert!(!state.bind_thread_window_if_needed());
}

#[test]
fn cowork_log_prefers_line_and_falls_back_to_message() {
    let mut state = AppState::default();
    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "log",
            "sessionId": "th-1",
            "level": "warn",
            "line": "[warn] approval timed out"
        }),
        100,
    );
    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "log",
            "sessionId": "th-1",
            "level": "info",
            "message": "legacy log payload"
        }),
        200,
    );
    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert_eq!(rt.feed.len(), 2);
    match &rt.feed[0] {
        FeedItem::Log { level, message, .. } => {
            assert_eq!(level, "warn");
            assert_eq!(message, "[warn] approval timed out");
        }
        other => panic!("expected FeedItem::Log, got {other:?}"),
    }
    match &rt.feed[1] {
        FeedItem::Log { level, message, .. } => {
            assert_eq!(level, "info");
            assert_eq!(message, "legacy log payload");
        }
        other => panic!("expected FeedItem::Log, got {other:?}"),
    }
}

#[test]
fn session_settings_accepts_flat_fields_without_nested_config() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Settings test".to_string(),
        ..Default::default()
    });
    state
        .workspace_runtime_by_id
        .entry("ws-1".to_string())
        .or_default()
        .control_session_config = Some(json!({ "uploadsDirectory": "/tmp/uploads" }));

    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "session_settings",
            "sessionId": "th-1",
            "enableMcp": false,
            "enableMemory": true,
            "memoryRequireApproval": true,
            "provider": "anthropic",
            "model": "claude-sonnet-4-6"
        }),
        50,
    );

    let ws = state.workspaces.iter().find(|w| w.id == "ws-1").unwrap();
    assert!(!ws.default_enable_mcp);
    assert_eq!(ws.default_provider.as_deref(), Some("anthropic"));
    assert_eq!(ws.default_model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(ws.defaults.get("enableMemory"), Some(&json!(true)));
    assert!(ws.defaults.get("type").is_none());
    assert!(ws.defaults.get("sessionId").is_none());

    let rt_cfg = state
        .workspace_runtime_by_id
        .get("ws-1")
        .unwrap()
        .control_session_config
        .as_ref()
        .unwrap();
    assert_eq!(rt_cfg["uploadsDirectory"], json!("/tmp/uploads"));
    assert_eq!(rt_cfg["enableMcp"], json!(false));

    let th = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(th.provider.as_deref(), Some("anthropic"));
    assert_eq!(th.model.as_deref(), Some("claude-sonnet-4-6"));
}

#[test]
fn budget_warning_does_not_overwrite_usage_hard_cap() {
    let mut state = AppState::default();
    state.thread_runtime_by_id.insert(
        "th-1".to_string(),
        ThreadRuntime {
            usage_hard_cap: Some(5.0),
            ..Default::default()
        },
    );

    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "budget_warning",
            "sessionId": "th-1",
            "currentCostUsd": 2.1,
            "thresholdUsd": 2.0,
            "message": "Reached warning threshold"
        }),
        10,
    );

    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert_eq!(rt.usage_warning_threshold, Some(2.0));
    assert!(rt.usage_warning_reached);
    assert_eq!(rt.usage_hard_cap, Some(5.0));
    assert!(!rt.usage_hard_cap_reached);

    state.reduce_cowork_event(
        "ws-1",
        &json!({
            "type": "budget_exceeded",
            "sessionId": "th-1",
            "currentCostUsd": 5.1,
            "thresholdUsd": 5.0,
            "message": "Budget exceeded"
        }),
        20,
    );

    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert_eq!(rt.usage_warning_threshold, Some(2.0));
    assert!(rt.usage_warning_reached);
    assert_eq!(rt.usage_hard_cap, Some(5.0));
    assert!(rt.usage_hard_cap_reached);
}
