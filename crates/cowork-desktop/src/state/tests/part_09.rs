use super::super::*;
use super::uploaded;

fn section_requests_since(state: &AppState, from: usize) -> Vec<(u64, String, Value)> {
    state.services.emitted_ws_commands[from..]
        .iter()
        .filter_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method.starts_with("thread/section/") => {
                Some((*request_id, method.clone(), params.clone()))
            }
            _ => None,
        })
        .collect()
}

fn state_with_sectioned_thread() -> AppState {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.thread_sections.push(ThreadSection {
        id: "section-old".to_string(),
        project_id: "ws-1".to_string(),
        name: "Old".to_string(),
        position: 0,
    });
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Test".to_string(),
        section_id: Some("section-old".to_string()),
        ..Default::default()
    });
    state
}

#[test]
fn create_thread_section_assigns_chat_only_after_section_upsert_succeeds() {
    let mut state = state_with_sectioned_thread();
    let before = state.services.emitted_ws_commands.len();

    state.dispatch(Action::Chat(ChatAction::CreateThreadSection {
        thread_id: "th-1".to_string(),
        name: "Later".to_string(),
    }));

    let sent = section_requests_since(&state, before);
    assert_eq!(sent.len(), 1, "only the upsert goes out first: {sent:?}");
    let (upsert_id, method, params) = sent[0].clone();
    assert_eq!(method, "thread/section/upsert");
    let section_id = params["sectionId"].as_str().unwrap().to_string();
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.section_id.as_deref(), Some(section_id.as_str()));

    let after_upsert = state.services.emitted_ws_commands.len();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: upsert_id,
        method: "thread/section/upsert".to_string(),
        result: Ok(json!({ "section": { "id": section_id } })),
    });

    let sent = section_requests_since(&state, after_upsert);
    assert_eq!(
        sent.len(),
        1,
        "assignment follows the acknowledgement: {sent:?}"
    );
    assert_eq!(sent[0].1, "thread/section/set");
    assert_eq!(sent[0].2["threadId"], "th-1");
    assert_eq!(sent[0].2["sectionId"], section_id.as_str());
    assert!(state.pending_section_create_by_rpc_id.is_empty());
}

#[test]
fn create_thread_section_failure_rolls_back_optimistic_section_and_placement() {
    let mut state = state_with_sectioned_thread();
    let before = state.services.emitted_ws_commands.len();

    state.dispatch(Action::Chat(ChatAction::CreateThreadSection {
        thread_id: "th-1".to_string(),
        name: "Later".to_string(),
    }));
    let (upsert_id, _, params) = section_requests_since(&state, before)
        .into_iter()
        .find(|(_, method, _)| method == "thread/section/upsert")
        .expect("expected thread/section/upsert");
    let section_id = params["sectionId"].as_str().unwrap().to_string();
    assert!(state.thread_sections.iter().any(|s| s.id == section_id));

    let after_upsert = state.services.emitted_ws_commands.len();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: upsert_id,
        method: "thread/section/upsert".to_string(),
        result: Err(WsRpcError {
            code: -32602,
            message: "invalid section".to_string(),
            data: None,
        }),
    });

    assert!(
        section_requests_since(&state, after_upsert).is_empty(),
        "a failed section must not be assigned"
    );
    assert!(!state.thread_sections.iter().any(|s| s.id == section_id));
    assert!(state.thread_sections.iter().any(|s| s.id == "section-old"));
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.section_id.as_deref(), Some("section-old"));
    assert!(state.pending_section_create_by_rpc_id.is_empty());
}

#[test]
fn create_thread_section_skips_assignment_when_chat_moved_before_acknowledgement() {
    let mut state = state_with_sectioned_thread();
    let before = state.services.emitted_ws_commands.len();

    state.dispatch(Action::Chat(ChatAction::CreateThreadSection {
        thread_id: "th-1".to_string(),
        name: "Later".to_string(),
    }));
    let (upsert_id, _, _) = section_requests_since(&state, before)
        .into_iter()
        .find(|(_, method, _)| method == "thread/section/upsert")
        .expect("expected thread/section/upsert");
    state.dispatch(Action::Chat(ChatAction::SetThreadSection {
        thread_id: "th-1".to_string(),
        section_id: Some("section-old".to_string()),
    }));

    let after_move = state.services.emitted_ws_commands.len();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: upsert_id,
        method: "thread/section/upsert".to_string(),
        result: Ok(json!({})),
    });

    assert!(section_requests_since(&state, after_move).is_empty());
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.section_id.as_deref(), Some("section-old"));
}

/// Creates section "Later" for `th-1`, then applies a `thread/list` the server built before
/// the upsert: it still places the chat in `section-old` and does not list the new section.
/// Returns the upsert request id and the new section id.
fn create_section_then_apply_stale_list(state: &mut AppState) -> (u64, String) {
    let before = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Chat(ChatAction::CreateThreadSection {
        thread_id: "th-1".to_string(),
        name: "Later".to_string(),
    }));
    let (upsert_id, _, params) = section_requests_since(state, before)
        .into_iter()
        .find(|(_, method, _)| method == "thread/section/upsert")
        .expect("expected thread/section/upsert");
    let section_id = params["sectionId"].as_str().unwrap().to_string();
    state.apply_ws_response(
        "ws-1",
        9_001,
        "thread/list",
        Ok(json!({
            "projectId": "ws-1",
            "threads": [{ "id": "th-1", "title": "Test", "sectionId": "section-old" }],
            "sections": [{ "id": "section-old", "projectId": "ws-1", "name": "Old", "position": 0 }],
        })),
    );
    (upsert_id, section_id)
}

#[test]
fn create_thread_section_survives_stale_thread_list_before_acknowledgement() {
    let mut state = state_with_sectioned_thread();
    let (upsert_id, section_id) = create_section_then_apply_stale_list(&mut state);

    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.section_id.as_deref(), Some(section_id.as_str()));
    assert!(state.thread_sections.iter().any(|s| s.id == section_id));
    assert!(state.thread_sections.iter().any(|s| s.id == "section-old"));

    let after_list = state.services.emitted_ws_commands.len();
    state.apply_ws_response(
        "ws-1",
        upsert_id,
        "thread/section/upsert",
        Ok(json!({ "section": { "id": section_id } })),
    );

    let sent = section_requests_since(&state, after_list);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1, "thread/section/set");
    assert_eq!(sent[0].2["threadId"], "th-1");
    assert_eq!(sent[0].2["sectionId"], section_id.as_str());
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.section_id.as_deref(), Some(section_id.as_str()));

    // Once acknowledged, the server's lists are authoritative again.
    state.apply_ws_response("ws-1", sent[0].0, "thread/section/set", Ok(json!({})));
    state.apply_ws_response(
        "ws-1",
        9_002,
        "thread/list",
        Ok(json!({
            "projectId": "ws-1",
            "threads": [{ "id": "th-1", "title": "Test", "sectionId": "section-old" }],
            "sections": [{ "id": "section-old", "projectId": "ws-1", "name": "Old", "position": 0 }],
        })),
    );
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.section_id.as_deref(), Some("section-old"));
    assert!(!state.thread_sections.iter().any(|s| s.id == section_id));
}

#[test]
fn create_thread_section_skips_assignment_when_chat_moved_after_stale_thread_list() {
    let mut state = state_with_sectioned_thread();
    let (upsert_id, _) = create_section_then_apply_stale_list(&mut state);
    state.dispatch(Action::Chat(ChatAction::SetThreadSection {
        thread_id: "th-1".to_string(),
        section_id: None,
    }));

    let after_move = state.services.emitted_ws_commands.len();
    state.apply_ws_response("ws-1", upsert_id, "thread/section/upsert", Ok(json!({})));

    assert!(section_requests_since(&state, after_move).is_empty());
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.section_id, None);
}

#[test]
fn create_thread_section_failure_after_stale_thread_list_restores_previous_section() {
    let mut state = state_with_sectioned_thread();
    let (upsert_id, section_id) = create_section_then_apply_stale_list(&mut state);

    let after_list = state.services.emitted_ws_commands.len();
    state.apply_ws_response(
        "ws-1",
        upsert_id,
        "thread/section/upsert",
        Err(WsRpcError {
            code: -32602,
            message: "invalid section".to_string(),
            data: None,
        }),
    );

    assert!(section_requests_since(&state, after_list).is_empty());
    assert!(!state.thread_sections.iter().any(|s| s.id == section_id));
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.section_id.as_deref(), Some("section-old"));
    assert!(state.pending_section_create_by_rpc_id.is_empty());
}

#[test]
fn create_thread_section_reuses_existing_section_with_immediate_assignment() {
    let mut state = state_with_sectioned_thread();
    state.threads[0].section_id = None;
    let before = state.services.emitted_ws_commands.len();

    state.dispatch(Action::Chat(ChatAction::CreateThreadSection {
        thread_id: "th-1".to_string(),
        name: "old".to_string(),
    }));

    let sent = section_requests_since(&state, before);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1, "thread/section/set");
    assert_eq!(sent[0].2["sectionId"], "section-old");
    assert!(state.pending_section_create_by_rpc_id.is_empty());
}

fn thread_requests_since(state: &AppState, from: usize, wanted: &str) -> Vec<(u64, String, Value)> {
    state.services.emitted_ws_commands[from..]
        .iter()
        .filter_map(|cmd| match cmd {
            WsCommand::SendRequest {
                workspace_id,
                request_id,
                method,
                params,
                ..
            } if method == wanted => Some((*request_id, workspace_id.clone(), params.clone())),
            _ => None,
        })
        .collect()
}

/// Chat `th-1` runs in project `ws-a`, sits in one of its sections and has an unsent draft;
/// project `ws-b` is connected too.
fn state_with_movable_thread() -> AppState {
    let mut state = state_with_sectioned_thread();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Other", "/tmp/other", 2));
    state
        .workspace_socket_by_id
        .insert("ws-b".to_string(), WsConnectionState::Connected);
    state
        .composer_drafts
        .entry("th-1".to_string())
        .or_default()
        .text = "unsent words".to_string();
    state
}

fn move_th1_to_ws_b(state: &mut AppState) -> u64 {
    let before = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Chat(ChatAction::MoveThreadToProject {
        thread_id: "th-1".to_string(),
        project_id: "ws-b".to_string(),
    }));
    let moves = thread_requests_since(state, before, "thread/project/set");
    assert_eq!(moves.len(), 1, "{moves:?}");
    assert_eq!(moves[0].1, "ws-1");
    assert!(
        thread_requests_since(state, before, "thread/list").is_empty(),
        "the destination list waits for the move to be acknowledged"
    );
    moves[0].0
}

#[test]
fn moved_thread_survives_destination_list_read_before_the_move_lands() {
    let mut state = state_with_movable_thread();
    let move_id = move_th1_to_ws_b(&mut state);

    // A destination list the server built before the move omits the chat; an origin list
    // from the same moment still places it in the old project.
    state.apply_ws_response(
        "ws-b",
        9_001,
        "thread/list",
        Ok(json!({ "projectId": "ws-b", "threads": [] })),
    );
    state.apply_ws_response(
        "ws-1",
        9_002,
        "thread/list",
        Ok(json!({
            "projectId": "ws-1",
            "threads": [{
                "id": "th-1",
                "title": "Test",
                "sectionId": "section-old",
            }],
        })),
    );
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.project_id.as_deref(), Some("ws-b"));
    assert_eq!(thread.section_id, None);
    assert_eq!(
        state
            .persistable_composer_drafts()
            .get("th-1")
            .map(|d| d.text.as_str()),
        Some("unsent words")
    );

    let after_move = state.services.emitted_ws_commands.len();
    state.apply_ws_response(
        "ws-1",
        move_id,
        "thread/project/set",
        Ok(json!({ "thread": { "id": "th-1" }, "previousProjectId": null })),
    );
    let lists = thread_requests_since(&state, after_move, "thread/list");
    assert_eq!(lists.len(), 1, "{lists:?}");
    assert_eq!(lists[0].1, "ws-b");
    assert_eq!(lists[0].2["projectId"], "ws-b");
    assert!(state.pending_project_move_by_rpc_id.is_empty());

    // The acknowledged destination list is authoritative again.
    state.apply_ws_response(
        "ws-b",
        lists[0].0,
        "thread/list",
        Ok(json!({
            "projectId": "ws-b",
            "threads": [{ "id": "th-1", "title": "Test", "projectId": "ws-b" }],
        })),
    );
    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.project_id.as_deref(), Some("ws-b"));
    state.apply_ws_response(
        "ws-b",
        9_003,
        "thread/list",
        Ok(json!({ "projectId": "ws-b", "threads": [] })),
    );
    assert!(
        !state.threads.iter().any(|t| t.id == "th-1"),
        "once the move settled, a list without the chat removes it as before"
    );
}

#[test]
fn rejected_thread_move_returns_chat_to_its_project_and_section() {
    let mut state = state_with_movable_thread();
    let move_id = move_th1_to_ws_b(&mut state);

    let after_move = state.services.emitted_ws_commands.len();
    state.apply_ws_response(
        "ws-1",
        move_id,
        "thread/project/set",
        Err(WsRpcError {
            code: -32602,
            message: "Unknown project: ws-b".to_string(),
            data: None,
        }),
    );

    let thread = state.threads.iter().find(|t| t.id == "th-1").unwrap();
    assert_eq!(thread.project_id, None);
    assert_eq!(thread.effective_project_id(), "ws-1");
    assert_eq!(thread.section_id.as_deref(), Some("section-old"));
    assert!(thread_requests_since(&state, after_move, "thread/list").is_empty());
    assert!(state.pending_project_move_by_rpc_id.is_empty());
}

fn state_with_high_effort_thread() -> AppState {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        provider: Some("openai".to_string()),
        model: Some("gpt-5".to_string()),
        reasoning_effort: Some("medium".to_string()),
        ..Default::default()
    });
    state
}

fn send_during_model_change() -> (AppState, u64) {
    let mut state = state_with_high_effort_thread();
    state.dispatch(Action::Chat(ChatAction::SetThreadModel {
        thread_id: "th-1".into(),
        provider: "openai".into(),
        model: "gpt-5.4".into(),
        rollback: None,
    }));
    let request_id = thread_requests_since(&state, 0, "cowork/session/model/set")[0].0;
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".into()),
        text: "Review this chart".into(),
        attachments: vec![uploaded("report.md")],
        references: vec![TurnReference {
            kind: "plugin".into(),
            name: "charts".into(),
        }],
        busy_policy: ThreadBusyPolicy::Steer,
    }));
    (state, request_id)
}

#[test]
fn model_change_holds_only_its_own_turn_and_keeps_one_optimistic_message() {
    let (mut state, request_id) = send_during_model_change();
    assert!(thread_requests_since(&state, 0, "turn/start").is_empty());
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(rt.sending_composer_message());
    assert_eq!(rt.pending_turn_count, 1);
    assert_eq!(rt.feed.len(), 1);
    let message = rt.composer_submission.as_ref().unwrap().message.clone();
    state.send_composer_turn(
        "ws-1",
        "th-2",
        PendingThreadMessage {
            text: "Unrelated chat".into(),
            ..Default::default()
        },
    );
    let turns = thread_requests_since(&state, 0, "turn/start");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].2["threadId"], "th-2");

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".into(),
        request_id,
        method: "cowork/session/model/set".into(),
        result: Ok(json!({})),
    });
    let turns = thread_requests_since(&state, 0, "turn/start");
    assert_eq!(turns.len(), 2);
    let (id, _, params) = &turns[1];
    assert_eq!(params["clientMessageId"], json!(message.client_message_id));
    assert_eq!(params["threadId"], "th-1");
    assert_eq!(params["references"][0]["name"], "charts");
    assert_eq!(params["input"].as_array().unwrap().len(), 2);
    let rt = &state.thread_runtime_by_id["th-1"];
    assert_eq!(rt.pending_turn_count, 1);
    assert_eq!(rt.feed.len(), 1);
    assert_eq!(
        rt.composer_submission.as_ref().unwrap().status,
        ComposerSubmissionStatus::Sending(*id)
    );
    assert!(rt.displaced_submissions.is_empty());
    state.apply_ws_response(
        "ws-1",
        request_id,
        "cowork/session/model/set",
        Ok(json!({})),
    );
    assert_eq!(thread_requests_since(&state, 0, "turn/start").len(), 2);
}

#[test]
fn model_change_rejection_or_stop_keeps_unsent_text_and_attachments_for_retry() {
    for cancel in [false, true] {
        let (mut state, request_id) = send_during_model_change();
        let result = if cancel {
            state.dispatch(Action::Chat(ChatAction::CancelTurn {
                thread_id: "th-1".into(),
                include_subagents: true,
            }));
            assert!(thread_requests_since(&state, 0, "turn/interrupt").is_empty());
            Ok(json!({}))
        } else {
            Err(WsRpcError {
                code: -32000,
                message: "Agent is busy".into(),
                data: None,
            })
        };
        state.apply_store_event(StoreEvent::WsResponse {
            workspace_id: "ws-1".into(),
            request_id,
            method: "cowork/session/model/set".into(),
            result,
        });
        assert!(thread_requests_since(&state, 0, "turn/start").is_empty());
        let rt = &state.thread_runtime_by_id["th-1"];
        assert_eq!(rt.pending_turn_count, 0);
        assert!(rt.feed.is_empty());
        let failed = rt
            .composer_submission
            .as_ref()
            .expect("retryable submission");
        assert!(matches!(failed.status, ComposerSubmissionStatus::Failed(_)));
        assert_eq!(failed.message.text, "Review this chart");
        assert_eq!(failed.message.attachments, [uploaded("report.md")]);
        assert_eq!(failed.message.references[0].name, "charts");
        let original_id = failed.message.client_message_id.clone();
        state.dispatch(Action::Chat(ChatAction::RetryComposerSubmission(
            "th-1".into(),
        )));
        let turns = thread_requests_since(&state, 0, "turn/start");
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].2["clientMessageId"], json!(original_id));
    }
}

fn send_during_effort_change() -> (AppState, u64) {
    let mut state = state_with_high_effort_thread();
    let request_id = pick_effort(&mut state, ReasoningEffortValue::High);
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".into()),
        text: "Review this chart".into(),
        attachments: vec![uploaded("report.md")],
        references: Vec::new(),
        busy_policy: ThreadBusyPolicy::Steer,
    }));
    (state, request_id)
}

#[test]
fn effort_change_holds_the_turn_until_the_server_acknowledges_it() {
    let (mut state, request_id) = send_during_effort_change();
    assert!(thread_requests_since(&state, 0, "turn/start").is_empty());
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(rt.sending_composer_message());
    assert_eq!(rt.pending_turn_count, 1);
    assert_eq!(rt.feed.len(), 1);
    let message = rt.composer_submission.as_ref().unwrap().message.clone();

    state.apply_ws_response(
        "ws-1",
        request_id,
        "cowork/session/config/set",
        Ok(openai_effort_config("high")),
    );
    let turns = thread_requests_since(&state, 0, "turn/start");
    assert_eq!(turns.len(), 1);
    let (id, _, params) = &turns[0];
    assert_eq!(params["clientMessageId"], json!(message.client_message_id));
    assert_eq!(params["threadId"], "th-1");
    assert_eq!(params["input"].as_array().unwrap().len(), 2);
    let rt = &state.thread_runtime_by_id["th-1"];
    assert_eq!(rt.pending_turn_count, 1);
    assert_eq!(rt.feed.len(), 1);
    assert_eq!(
        rt.composer_submission.as_ref().unwrap().status,
        ComposerSubmissionStatus::Sending(*id)
    );
    assert!(rt.displaced_submissions.is_empty());
}

#[test]
fn turn_waits_for_every_model_and_effort_change_in_flight() {
    for effort_lands_first in [false, true] {
        let mut state = state_with_high_effort_thread();
        state.dispatch(Action::Chat(ChatAction::SetThreadModel {
            thread_id: "th-1".into(),
            provider: "openai".into(),
            model: "gpt-5.4".into(),
            rollback: None,
        }));
        let model_request = thread_requests_since(&state, 0, "cowork/session/model/set")[0].0;
        let effort_request = pick_effort(&mut state, ReasoningEffortValue::High);
        state.send_composer_turn(
            "ws-1",
            "th-1",
            PendingThreadMessage {
                text: "Review this chart".into(),
                ..Default::default()
            },
        );
        let acknowledge = |state: &mut AppState, effort: bool| {
            if effort {
                state.apply_ws_response(
                    "ws-1",
                    effort_request,
                    "cowork/session/config/set",
                    Ok(openai_effort_config("high")),
                );
            } else {
                state.apply_ws_response(
                    "ws-1",
                    model_request,
                    "cowork/session/model/set",
                    Ok(json!({})),
                );
            }
        };

        // One change has landed; the other is still in flight.
        acknowledge(&mut state, effort_lands_first);
        assert!(thread_requests_since(&state, 0, "turn/start").is_empty());
        assert!(state.thread_runtime_by_id["th-1"].sending_composer_message());

        acknowledge(&mut state, !effort_lands_first);
        assert_eq!(thread_requests_since(&state, 0, "turn/start").len(), 1);
        let rt = &state.thread_runtime_by_id["th-1"];
        assert_eq!(rt.pending_turn_count, 1);
        assert_eq!(rt.feed.len(), 1);
    }
}

#[test]
fn effort_change_rejection_or_stop_keeps_unsent_text_and_attachments_for_retry() {
    for cancel in [false, true] {
        let (mut state, request_id) = send_during_effort_change();
        let result = if cancel {
            state.dispatch(Action::Chat(ChatAction::CancelTurn {
                thread_id: "th-1".into(),
                include_subagents: true,
            }));
            assert!(thread_requests_since(&state, 0, "turn/interrupt").is_empty());
            Ok(openai_effort_config("high"))
        } else {
            Err(WsRpcError {
                code: -32000,
                message: "Agent is busy".into(),
                data: None,
            })
        };
        state.apply_ws_response("ws-1", request_id, "cowork/session/config/set", result);
        assert!(thread_requests_since(&state, 0, "turn/start").is_empty());
        let rt = &state.thread_runtime_by_id["th-1"];
        assert_eq!(rt.pending_turn_count, 0);
        assert!(rt.feed.is_empty());
        let failed = rt
            .composer_submission
            .as_ref()
            .expect("retryable submission");
        assert!(matches!(failed.status, ComposerSubmissionStatus::Failed(_)));
        assert_eq!(failed.message.text, "Review this chart");
        assert_eq!(failed.message.attachments, [uploaded("report.md")]);
        let original_id = failed.message.client_message_id.clone();
        state.dispatch(Action::Chat(ChatAction::RetryComposerSubmission(
            "th-1".into(),
        )));
        let turns = thread_requests_since(&state, 0, "turn/start");
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].2["clientMessageId"], json!(original_id));
    }
}

#[test]
fn selecting_a_project_opens_the_chats_grouped_under_it() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2));
    // Created in Alpha, then moved to Beta: it still runs in Alpha's workspace.
    state.threads.push(ThreadRecord {
        id: "moved".to_string(),
        workspace_id: "ws-a".to_string(),
        project_id: Some("ws-b".to_string()),
        updated_at: 9,
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "alpha-chat".to_string(),
        workspace_id: "ws-a".to_string(),
        updated_at: 1,
        ..Default::default()
    });
    state.dispatch(Action::Navigate(NavAction::OpenThread("moved".to_string())));
    let active_thread = |state: &AppState| state.nav.current().active_thread_id.clone();
    assert_eq!(active_thread(&state).as_deref(), Some("moved"));

    // Alpha's header leaves the chat that now sits under Beta.
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-a".to_string(),
    )));
    assert_eq!(active_thread(&state).as_deref(), Some("alpha-chat"));
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-a"));

    // Beta's header opens the chat listed under it, not an empty composer.
    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-b".to_string(),
    )));
    assert_eq!(active_thread(&state).as_deref(), Some("moved"));
}

fn pick_effort(state: &mut AppState, effort: ReasoningEffortValue) -> u64 {
    let before = state.services.emitted_ws_commands.len();
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftEffort {
        key: "th-1".to_string(),
        effort: Some(effort),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadReasoningEffort {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        effort,
    }));
    thread_requests_since(state, before, "cowork/session/config/set")[0].0
}

fn openai_effort_config(effort: &str) -> Value {
    json!({
        "type": "config_updated",
        "sessionId": "th-1",
        "config": { "providerOptions": { "openai": { "reasoningEffort": effort } } },
    })
}

fn draft_effort(state: &AppState) -> Option<ReasoningEffortValue> {
    state
        .composer_drafts
        .get("th-1")
        .and_then(|d| d.reasoning_effort)
}

#[test]
fn server_effort_change_from_another_client_updates_composer_draft() {
    let mut state = state_with_high_effort_thread();
    let pick = pick_effort(&mut state, ReasoningEffortValue::High);
    state.apply_ws_response(
        "ws-1",
        pick,
        "cowork/session/config/set",
        Ok(openai_effort_config("high")),
    );
    assert_eq!(draft_effort(&state), Some(ReasoningEffortValue::High));

    state.apply_session_config_event("ws-1", &openai_effort_config("low"));

    assert_eq!(state.threads[0].reasoning_effort.as_deref(), Some("low"));
    assert_eq!(draft_effort(&state), Some(ReasoningEffortValue::Low));
}

#[test]
fn server_effort_change_keeps_unacknowledged_local_pick() {
    let mut state = state_with_high_effort_thread();
    let pick = pick_effort(&mut state, ReasoningEffortValue::High);

    // An older server value arriving while the pick is in flight does not undo it.
    state.apply_session_config_event("ws-1", &openai_effort_config("low"));
    assert_eq!(draft_effort(&state), Some(ReasoningEffortValue::High));

    state.apply_ws_response(
        "ws-1",
        pick,
        "cowork/session/config/set",
        Ok(openai_effort_config("high")),
    );
    assert_eq!(state.threads[0].reasoning_effort.as_deref(), Some("high"));
    assert_eq!(draft_effort(&state), Some(ReasoningEffortValue::High));
}

#[test]
fn rejected_effort_pick_takes_the_server_effort_reported_meanwhile() {
    let mut state = state_with_high_effort_thread();
    let pick = pick_effort(&mut state, ReasoningEffortValue::High);
    state.apply_session_config_event("ws-1", &openai_effort_config("low"));

    state.apply_ws_response(
        "ws-1",
        pick,
        "cowork/session/config/set",
        Err(WsRpcError {
            code: -32000,
            message: "config write failed".to_string(),
            data: None,
        }),
    );

    assert_eq!(state.threads[0].reasoning_effort.as_deref(), Some("low"));
    assert_eq!(draft_effort(&state), Some(ReasoningEffortValue::Low));
}

#[test]
fn superseded_ws_actor_epoch_cannot_clobber_connected_state_or_subscriptions() {
    let mut state = AppState {
        scene_mode: true,
        ..Default::default()
    };
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        title: "Active".into(),
        ..Default::default()
    });

    // Replacement actor (epoch 2) connects and subscribes th-1.
    assert!(state.apply_store_event_tracked(StoreEvent::WsStateChanged {
        workspace_id: "ws-1".into(),
        epoch: 2,
        state: WsConnectionState::Connected,
    }));
    state
        .subscribed_threads_by_workspace
        .entry("ws-1".into())
        .or_default()
        .insert("th-1".into());

    // Late Disconnected event from superseded actor (epoch 1) must be ignored.
    assert!(
        !state.apply_store_event_tracked(StoreEvent::WsStateChanged {
            workspace_id: "ws-1".into(),
            epoch: 1,
            state: WsConnectionState::Disconnected,
        })
    );
    assert!(state.is_workspace_ws_connected("ws-1"));
    assert!(state.is_thread_subscribed("ws-1", "th-1"));
}

#[test]
fn ws_notification_deduplicates_replayed_seq_and_stale_snapshot_rehydrates() {
    let mut state = AppState {
        scene_mode: true,
        ..Default::default()
    };
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state
        .workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        title: "Stream".into(),
        session_id: Some("th-1".into()),
        ..Default::default()
    });

    // Witness B: snapshot includes delta seq 55 ("hello"); late duplicate delta seq 55 must drop.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".into(),
        request_id: 1,
        method: "thread/hydrate".into(),
        result: Ok(json!({
            "thread": { "id": "th-1", "lastEventSeq": 55, "status": { "type": "running" } },
            "coworkSnapshot": {
                "sessionId": "th-1",
                "lastEventSeq": 55,
                "feed": [
                    { "id": "msg-1", "kind": "assistant", "content": "hello", "streaming": true }
                ]
            }
        })),
    });
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".into(),
        method: "item/agentMessage/delta".into(),
        params: json!({
            "threadId": "th-1",
            "itemId": "msg-1",
            "delta": "hello",
            "seq": 55
        }),
    });
    let rt = state.thread_runtime_by_id.get("th-1").unwrap();
    assert!(matches!(
        rt.feed.first(),
        Some(FeedItem::Message { content, .. }) if content == "hello"
    ));

    // Witness A: reconnect resume requires snapshot, live seq 56 arrives before snap seq 54 ->
    // client must trigger a fresh re-hydrate instead of permanently dropping the gap.
    state
        .pending_resume_threads_by_rpc_id
        .insert(2, "th-1".into());
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".into(),
        request_id: 2,
        method: "thread/resume".into(),
        result: Ok(json!({
            "thread": { "id": "th-1" },
            "replayHealth": { "trusted": false, "snapshotRequired": true }
        })),
    });
    let first_hydrate_id = *state
        .pending_hydrate_threads_by_rpc_id
        .keys()
        .next()
        .expect("expected initial thread/hydrate");
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".into(),
        method: "item/agentMessage/delta".into(),
        params: json!({
            "threadId": "th-1",
            "itemId": "msg-1",
            "delta": " world",
            "seq": 56
        }),
    });
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".into(),
        request_id: first_hydrate_id,
        method: "thread/hydrate".into(),
        result: Ok(json!({
            "thread": { "id": "th-1", "lastEventSeq": 54 },
            "coworkSnapshot": {
                "sessionId": "th-1",
                "lastEventSeq": 54,
                "feed": [{ "id": "msg-gap", "kind": "assistant", "content": "gap" }]
            }
        })),
    });
    assert!(
        state
            .thread_runtime_by_id
            .get("th-1")
            .unwrap()
            .snapshot_required,
        "stale snapshot during required recovery must keep snapshot_required=true"
    );
    assert!(
        state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { method, params, .. }
                    if method == "thread/hydrate" && params["threadId"] == "th-1"
            )),
        "stale snapshot during required recovery must trigger a fresh thread/hydrate"
    );
}

#[test]
fn thread_window_target_repaints_on_delta_clears_on_delete_and_resubscribes_on_reconnect() {
    let mut state = AppState {
        scene_mode: true,
        ..Default::default()
    };
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state
        .workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    state.threads.push(ThreadRecord {
        id: "th-main".into(),
        workspace_id: "ws-1".into(),
        title: "Main".into(),
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "th-pop".into(),
        workspace_id: "ws-1".into(),
        title: "Popout".into(),
        ..Default::default()
    });
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-main".into())));
    state.thread_window_target = Some("th-pop".into());
    {
        let rt = state
            .thread_runtime_by_id
            .entry("th-pop".into())
            .or_default();
        rt.hydrated = true;
        rt.streaming = true;
    }

    // CLI-05: streaming delta for thread_window_target must NOT suppress repaint.
    assert!(state.apply_store_event_tracked(StoreEvent::WsNotification {
        workspace_id: "ws-1".into(),
        method: "item/agentMessage/delta".into(),
        params: json!({
            "threadId": "th-pop",
            "itemId": "m-1",
            "delta": "chunk",
            "seq": 1
        }),
    }));

    // CLI-06: idle thread_window_target must be re-subscribed on WS reconnect.
    state
        .thread_runtime_by_id
        .get_mut("th-pop")
        .unwrap()
        .streaming = false;
    state.subscribed_threads_by_workspace.clear();
    state.services.emitted_ws_commands.clear();
    let init_res: InitializeResult = serde_json::from_value(json!({
        "protocolVersion": "1",
        "serverInfo": { "name": "cowork-server" },
        "capabilities": { "experimentalApi": true },
        "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
    }))
    .unwrap();
    state.apply_store_event(StoreEvent::WsInitialized {
        workspace_id: "ws-1".into(),
        epoch: 1,
        result: Box::new(init_res),
    });
    assert!(
        state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { method, params, .. }
                    if method == "thread/resume" && params["threadId"] == "th-pop"
            )),
        "reconnect must re-subscribe idle thread_window_target"
    );

    // CLI-06: deleting th-pop clears thread_window_target, and Thread window clears per-window nav.
    let mut pop_window = AppState {
        scene_mode: true,
        window_mode: WindowMode::Thread,
        ..Default::default()
    };
    pop_window.threads = state.threads.clone();
    pop_window.thread_window_target = Some("th-pop".into());
    assert!(pop_window.bind_thread_window_if_needed());
    assert_eq!(
        pop_window.route().active_thread_id.as_deref(),
        Some("th-pop")
    );

    state.reconcile_deleted_thread("ws-1", "th-pop");
    assert!(state.thread_window_target.is_none());

    pop_window.threads = state.threads.clone();
    pop_window.thread_window_target = state.thread_window_target.clone();
    assert!(pop_window.bind_thread_window_if_needed());
    assert!(pop_window.route().active_thread_id.is_none());
    assert!(pop_window.thread_window_bound_thread_id.is_none());
}

#[test]
fn cancel_subagents_modal_clears_on_external_list_deletion_and_window_turn() {
    let mut state = AppState {
        scene_mode: true,
        ..Default::default()
    };
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "App", "/tmp/app", 1));
    state.threads.push(ThreadRecord {
        id: "th-a".into(),
        workspace_id: "ws-1".into(),
        title: "A".into(),
        ..Default::default()
    });
    state.chat_ui.cancel_subagents_open = true;
    state.chat_ui.cancel_subagents_thread_id = Some("th-a".into());

    // External deletion via thread/list omits th-a -> modal clears.
    state.apply_thread_list_response("ws-1", &json!({ "threads": [] }));
    assert!(!state.chat_ui.cancel_subagents_open);
    assert!(state.chat_ui.cancel_subagents_thread_id.is_none());

    // Secondary window per-window chat_ui clears stale cancel_subagents on begin_window_turn.
    state.chat_ui.cancel_subagents_open = true;
    state.chat_ui.cancel_subagents_thread_id = Some("th-gone".into());
    state.begin_window_turn();
    assert!(!state.chat_ui.cancel_subagents_open);
    assert!(state.chat_ui.cancel_subagents_thread_id.is_none());
}

#[test]
fn turn_completed_failure_deduplicates_prior_error_item_and_bumps_rev() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        ..Default::default()
    });
    state.apply_ws_notification(
        "ws-1",
        "turn/started",
        json!({ "threadId": "th-1", "turnId": "turn-1" }),
    );
    state.apply_ws_notification(
        "ws-1",
        "item/started",
        json!({
            "threadId": "th-1",
            "item": {
                "id": "err-1",
                "type": "error",
                "code": "provider_error",
                "message": "HTTP 404: Model 'bad-model' not found. See https://ai.google.dev/gemini-api/docs/models"
            }
        }),
    );
    let rev_before = state.thread_runtime_by_id["th-1"].item_revs[0];
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({
            "threadId": "th-1",
            "turn": { "id": "turn-1", "status": "failed" }
        }),
    );
    let rt = &state.thread_runtime_by_id["th-1"];
    let errors: Vec<_> = rt
        .feed
        .iter()
        .filter_map(|item| match item {
            FeedItem::Error { message, code, .. } => Some((message.as_str(), code.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].1, Some("provider_error"));
    assert!(errors[0].0.contains("HTTP 404"));
    assert_eq!(rt.last_error.as_deref(), Some(errors[0].0));
    assert!(
        rt.item_revs[0] > rev_before,
        "turn/completed must bump error item rev so Retry visibility refreshes"
    );

    // cowork_event("error") followed by generic/duplicate turn/completed error also deduplicates.
    state.apply_ws_notification(
        "ws-1",
        "turn/started",
        json!({ "threadId": "th-1", "turnId": "turn-2" }),
    );
    state.apply_ws_notification(
        "ws-1",
        "cowork/session/info",
        json!({
            "event": {
                "threadId": "th-1",
                "type": "error",
                "code": "provider_error",
                "message": "Rate limit exceeded"
            }
        }),
    );
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({
            "threadId": "th-1",
            "turn": { "id": "turn-2", "status": "failed", "error": { "message": "Turn failed" } }
        }),
    );
    let errors_after_t2: Vec<_> = state.thread_runtime_by_id["th-1"]
        .feed
        .iter()
        .filter(|item| matches!(item, FeedItem::Error { .. }))
        .collect();
    assert_eq!(errors_after_t2.len(), 2);
    assert_eq!(
        state.thread_runtime_by_id["th-1"].last_error.as_deref(),
        Some("Rate limit exceeded")
    );

    // A failed turn with no prior error item still appends one "Turn failed" error card.
    state.apply_ws_notification(
        "ws-1",
        "turn/started",
        json!({ "threadId": "th-1", "turnId": "turn-3" }),
    );
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({
            "threadId": "th-1",
            "turn": { "id": "turn-3", "status": "failed" }
        }),
    );
    let rt = &state.thread_runtime_by_id["th-1"];
    assert_eq!(
        rt.feed
            .iter()
            .filter(|item| matches!(item, FeedItem::Error { .. }))
            .count(),
        3
    );
    assert_eq!(rt.last_error.as_deref(), Some("Turn failed"));
}

#[test]
fn turn_completed_failure_keeps_distinct_error_message() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        ..Default::default()
    });
    state.apply_ws_notification(
        "ws-1",
        "turn/started",
        json!({ "threadId": "th-1", "turnId": "turn-1" }),
    );
    state.apply_ws_notification(
        "ws-1",
        "item/started",
        json!({
            "threadId": "th-1",
            "item": {
                "id": "err-1",
                "type": "error",
                "code": "provider_error",
                "message": "Upstream timeout"
            }
        }),
    );
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({
            "threadId": "th-1",
            "turn": { "id": "turn-1", "status": "failed", "error": { "message": "HTTP 500: Fatal" } }
        }),
    );
    let errors: Vec<_> = state.thread_runtime_by_id["th-1"]
        .feed
        .iter()
        .filter_map(|item| match item {
            FeedItem::Error { message, .. } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(errors, vec!["Upstream timeout", "HTTP 500: Fatal"]);
}

#[test]
fn retry_failed_turn_ignores_busy_and_read_only_threads() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        ..Default::default()
    });
    let rt = state.thread_runtime_by_id.entry("th-1".into()).or_default();
    rt.push_feed_item(FeedItem::Message {
        id: "u-1".into(),
        role: FeedMessageRole::User,
        content: "Try again".into(),
        client_message_id: Some("cm-1".into()),
        attachments: Vec::new(),
        references: Vec::new(),
        citations: Vec::new(),
        streaming: false,
        timestamp_ms: 1,
    });
    rt.push_feed_item(FeedItem::Error {
        id: "err-1".into(),
        message: "HTTP 404".into(),
        code: Some("provider_error".into()),
        timestamp_ms: 2,
    });

    // Streaming blocks retry.
    state
        .thread_runtime_by_id
        .get_mut("th-1")
        .unwrap()
        .streaming = true;
    state.dispatch(Action::Chat(ChatAction::RetryFailedTurn {
        thread_id: "th-1".into(),
    }));
    assert!(thread_requests_since(&state, 0, "turn/start").is_empty());

    // Read-only notice blocks retry.
    let rt = state.thread_runtime_by_id.get_mut("th-1").unwrap();
    rt.streaming = false;
    rt.read_only_notice = Some(ChatViewReadOnlyNotice {
        id: None,
        title: "Read only".into(),
        detail: "Locked".into(),
    });
    state.dispatch(Action::Chat(ChatAction::RetryFailedTurn {
        thread_id: "th-1".into(),
    }));
    assert!(thread_requests_since(&state, 0, "turn/start").is_empty());

    // Source task lock blocks retry.
    let rt = state.thread_runtime_by_id.get_mut("th-1").unwrap();
    rt.read_only_notice = None;
    rt.source_task = Some(SourceTaskLock {
        task_id: "task-1".into(),
        task_title: "Locked task".into(),
        read_only: true,
    });
    state.dispatch(Action::Chat(ChatAction::RetryFailedTurn {
        thread_id: "th-1".into(),
    }));
    assert!(thread_requests_since(&state, 0, "turn/start").is_empty());
}

#[test]
fn initial_send_and_queued_follow_ups_track_pending_turn_count_accurately() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state
        .workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        session_id: Some("th-1".into()),
        ..Default::default()
    });

    // Initial idle send: pending_turn_count == 1, streaming == false (no queued follow-up).
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".into()),
        text: "First prompt".into(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let turns = thread_requests_since(&state, 0, "turn/start");
    assert_eq!(turns.len(), 1);
    let first_rpc = turns[0].0;
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(!rt.streaming);
    assert_eq!(rt.pending_turn_count, 1);
    assert!(!state.pending_thread_messages.contains_key("th-1"));

    // Acknowledge turn/start before turn/started arrives.
    state.apply_ws_response("ws-1", first_rpc, "turn/start", Ok(json!({})));
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(!rt.streaming);
    assert_eq!(rt.pending_turn_count, 1);

    // Two follow-ups sent with Queue while initial turn is unstarted must queue instead of
    // firing extra turn/start RPCs immediately.
    for follow_up in ["Second prompt", "Third prompt"] {
        state.dispatch(Action::Chat(ChatAction::SendMessage {
            thread_id: Some("th-1".into()),
            text: follow_up.into(),
            busy_policy: ThreadBusyPolicy::Queue,
            attachments: Vec::new(),
            references: Vec::new(),
        }));
    }
    assert_eq!(thread_requests_since(&state, 0, "turn/start").len(), 1);
    assert_eq!(state.pending_thread_messages["th-1"].len(), 2);
    assert_eq!(state.thread_runtime_by_id["th-1"].pending_turn_count, 3);

    // turn/started for turn 1 decrements the initial in-flight slot; 2 follow-ups remain.
    state.apply_ws_notification(
        "ws-1",
        "turn/started",
        json!({ "threadId": "th-1", "turnId": "turn-1" }),
    );
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(rt.streaming);
    assert_eq!(rt.pending_turn_count, 2);

    // turn/completed for turn 1 flushes "Second prompt" and leaves 1 queued ("Third prompt").
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-1", "status": "completed" }),
    );
    let turns = thread_requests_since(&state, 0, "turn/start");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].2["input"], "Second prompt");
    assert_eq!(state.pending_thread_messages["th-1"].len(), 1);
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(!rt.streaming);
    assert_eq!(rt.pending_turn_count, 2);

    // Complete turn 2: flushes "Third prompt" with pending_turn_count == 1 (0 waiting).
    state.apply_ws_notification(
        "ws-1",
        "turn/started",
        json!({ "threadId": "th-1", "turnId": "turn-2" }),
    );
    assert_eq!(state.thread_runtime_by_id["th-1"].pending_turn_count, 1);
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-2", "status": "completed" }),
    );
    let turns = thread_requests_since(&state, 0, "turn/start");
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[2].2["input"], "Third prompt");
    assert!(!state.pending_thread_messages.contains_key("th-1"));
    assert_eq!(state.thread_runtime_by_id["th-1"].pending_turn_count, 1);

    // Complete turn 3: fully idle.
    state.apply_ws_notification(
        "ws-1",
        "turn/started",
        json!({ "threadId": "th-1", "turnId": "turn-3" }),
    );
    assert_eq!(state.thread_runtime_by_id["th-1"].pending_turn_count, 0);
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-1", "turnId": "turn-3", "status": "completed" }),
    );
    let rt = &state.thread_runtime_by_id["th-1"];
    assert!(!rt.streaming);
    assert_eq!(rt.pending_turn_count, 0);
}

#[test]
fn queued_draft_message_keeps_pending_turn_count_when_flushed_after_turn_completed() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state
        .workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    state.threads.push(ThreadRecord {
        id: "draft-1".into(),
        workspace_id: "ws-1".into(),
        draft: true,
        ..Default::default()
    });

    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("draft-1".into()),
        text: "First draft prompt".into(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let start_rpc = thread_requests_since(&state, 0, "thread/start")[0].0;
    assert_eq!(state.thread_runtime_by_id["draft-1"].pending_turn_count, 1);

    // Simulate a 2nd draft message already queued with its optimistic item (as in the
    // `creation_in_flight` path) before `thread/start` completes.
    state.queue_pending_thread_message(
        "draft-1",
        PendingThreadMessage {
            text: "Second draft prompt".into(),
            client_message_id: Some("cm-draft-2".into()),
            ..Default::default()
        },
        false,
    );
    let draft_rt = state.thread_runtime_by_id.get_mut("draft-1").unwrap();
    draft_rt.pending_turn_count += 1;
    draft_rt.push_feed_item(FeedItem::Message {
        id: "optimistic-cm-draft-2".into(),
        role: FeedMessageRole::User,
        content: "Second draft prompt".into(),
        client_message_id: Some("cm-draft-2".into()),
        attachments: Vec::new(),
        references: Vec::new(),
        citations: Vec::new(),
        streaming: false,
        timestamp_ms: 2,
    });
    assert_eq!(state.thread_runtime_by_id["draft-1"].pending_turn_count, 2);

    state.apply_ws_response(
        "ws-1",
        start_rpc,
        "thread/start",
        Ok(json!({ "thread": { "id": "th-srv", "title": "Draft" } })),
    );
    assert_eq!(state.thread_runtime_by_id["th-srv"].pending_turn_count, 2);

    state.apply_ws_notification(
        "ws-1",
        "turn/started",
        json!({ "threadId": "th-srv", "turnId": "turn-1" }),
    );
    assert_eq!(state.thread_runtime_by_id["th-srv"].pending_turn_count, 1);

    // turn/completed flushes the 2nd draft message, whose optimistic row already exists.
    state.apply_ws_notification(
        "ws-1",
        "turn/completed",
        json!({ "threadId": "th-srv", "turnId": "turn-1", "status": "completed" }),
    );
    let turns = thread_requests_since(&state, 0, "turn/start");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].2["input"], "Second draft prompt");
    assert_eq!(state.thread_runtime_by_id["th-srv"].pending_turn_count, 1);
}

#[test]
fn local_transcript_loaded_rejects_stale_deleted_and_live_threads() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "One", "/tmp/one", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        ..Default::default()
    });
    let entry = |text: &str| TranscriptLogEntry {
        ts: "2026-01-01T00:00:00Z".into(),
        thread_id: "th-1".into(),
        direction: "client".into(),
        payload: json!({ "type": "user_message", "text": text }),
    };

    // Mismatched / unrequested request_id is ignored.
    state.apply_store_event(StoreEvent::LocalTranscriptLoaded {
        request_id: "transcript-unknown".into(),
        thread_id: "th-1".into(),
        result: Ok(vec![entry("stale")]),
    });
    assert!(!state.thread_runtime_by_id.contains_key("th-1"));

    // Second request supersedes the first.
    state.request_local_transcript("th-1");
    let first_id = state.pending_local_transcript_request_by_thread["th-1"].clone();
    state.request_local_transcript("th-1");
    let second_id = state.pending_local_transcript_request_by_thread["th-1"].clone();
    assert_ne!(first_id, second_id);
    state.apply_store_event(StoreEvent::LocalTranscriptLoaded {
        request_id: first_id,
        thread_id: "th-1".into(),
        result: Ok(vec![entry("old")]),
    });

    // Live hydrated snapshot with last_event_seq == 0 clears pending tracking and blocks overwrite.
    state.apply_thread_snapshot_response(
        "ws-1",
        &json!({ "coworkSnapshot": { "sessionId": "th-1", "title": "Live", "lastEventSeq": 0 } }),
    );
    assert!(
        !state
            .pending_local_transcript_request_by_thread
            .contains_key("th-1")
    );
    state.apply_store_event(StoreEvent::LocalTranscriptLoaded {
        request_id: second_id,
        thread_id: "th-1".into(),
        result: Ok(vec![entry("old-2")]),
    });
    assert!(state.thread_runtime_by_id["th-1"].feed.is_empty());
    assert!(!state.thread_runtime_by_id["th-1"].transcript_only);

    // Even with a fresh request, replay skips overwriting an active/streaming runtime.
    state.request_local_transcript("th-1");
    let third_id = state.pending_local_transcript_request_by_thread["th-1"].clone();
    let rt = state.thread_runtime_by_id.get_mut("th-1").unwrap();
    rt.hydrated = false;
    rt.streaming = true;
    rt.hydrating = true;
    state.apply_store_event(StoreEvent::LocalTranscriptLoaded {
        request_id: third_id,
        thread_id: "th-1".into(),
        result: Ok(vec![entry("should-skip")]),
    });
    assert!(!state.thread_runtime_by_id["th-1"].hydrating);
    assert!(state.thread_runtime_by_id["th-1"].streaming);
    assert!(state.thread_runtime_by_id["th-1"].feed.is_empty());

    // Deleting a thread clears pending transcript tracking and chat_ui per-thread caches.
    state.request_local_transcript("th-1");
    state
        .chat_ui
        .feed_visible_count_by_thread
        .insert("th-1".into(), 120);
    state
        .chat_ui
        .cached_composer_edits
        .insert("th-1".into(), TextEdit::new("draft"));
    state.reconcile_deleted_thread("ws-1", "th-1");
    assert!(
        !state
            .pending_local_transcript_request_by_thread
            .contains_key("th-1")
    );
    assert!(
        !state
            .chat_ui
            .feed_visible_count_by_thread
            .contains_key("th-1")
    );
    assert!(!state.chat_ui.cached_composer_edits.contains_key("th-1"));
}

#[test]
fn remove_workspace_and_ws_disconnect_prune_pending_state_and_guard_late_events() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "One", "/tmp/one", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-2", "Two", "/tmp/two", 2));
    state.active_workspace_id = Some("ws-1".into());
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        ..Default::default()
    });
    state.threads.push(ThreadRecord {
        id: "th-2".into(),
        workspace_id: "ws-2".into(),
        ..Default::default()
    });

    // WsStateChanged (non-Connected) prunes pending_hydrate_threads_by_rpc_id for that workspace.
    state
        .pending_hydrate_threads_by_rpc_id
        .insert(10, "th-1".into());
    state
        .pending_hydrate_threads_by_rpc_id
        .insert(11, "th-2".into());
    state
        .thread_runtime_by_id
        .entry("th-1".into())
        .or_default()
        .hydrating = true;
    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-1".into(),
        epoch: 1,
        state: WsConnectionState::Disconnected,
    });
    assert!(!state.pending_hydrate_threads_by_rpc_id.contains_key(&10));
    assert!(state.pending_hydrate_threads_by_rpc_id.contains_key(&11));
    assert!(!state.thread_runtime_by_id["th-1"].hydrating);

    // Populate all pending maps + settings drafts + canvas session for ws-1.
    state.pending_rpc_meta.insert(
        20,
        PendingRpcMeta {
            workspace_id: "ws-1".into(),
            method: "thread/resume".into(),
        },
    );
    state.pending_rpc_meta.insert(
        21,
        PendingRpcMeta {
            workspace_id: "ws-2".into(),
            method: "thread/resume".into(),
        },
    );
    state
        .pending_resume_threads_by_rpc_id
        .insert(20, "th-1".into());
    state
        .pending_resume_threads_by_rpc_id
        .insert(21, "th-2".into());
    state
        .pending_hydrate_threads_by_rpc_id
        .insert(22, "th-1".into());
    state
        .pending_delete_threads_by_rpc_id
        .insert(23, "th-1".into());
    state
        .pending_draft_threads_by_rpc_id
        .insert(24, "th-1".into());
    state
        .pending_draft_config_by_rpc_id
        .insert(25, "th-1".into());
    state
        .pending_reasoning_effort_config_by_rpc_id
        .insert(26, ("th-1".into(), None, "high".into()));
    state.pending_model_set_by_rpc_id.insert(
        27,
        PendingThreadModelRollback {
            thread_id: "th-1".into(),
            previous_thread_provider: None,
            previous_thread_model: None,
            previous_thread_reasoning_effort: None,
            requested_provider: "openai".into(),
            requested_model: "gpt-5.4".into(),
            optimistic_thread_reasoning_effort: None,
            optimistic_composer_reasoning_effort: None,
            composer: None,
        },
    );
    state.pending_section_create_by_rpc_id.insert(
        28,
        PendingThreadSectionCreate {
            thread_id: "th-1".into(),
            section_id: "sec-1".into(),
            previous_section_id: None,
        },
    );
    state.pending_project_move_by_rpc_id.insert(
        29,
        PendingThreadProjectMove {
            thread_id: "th-1".into(),
            project_id: "ws-2".into(),
            previous_project_id: None,
            previous_section_id: None,
        },
    );
    state.pending_canvas_rpcs.insert(
        30,
        PendingCanvasRpc {
            document_id: "doc-1".into(),
            generation: 7,
            edit_revision: 1,
            target_path: None,
            submitted_content: None,
            preserved_draft: None,
        },
    );
    state.canvas_document = Some(CanvasDocumentSession {
        workspace_id: "ws-1".into(),
        document_id: "doc-1".into(),
        generation: 7,
        path: "a.md".into(),
        disk_content: "hi".into(),
        draft_content: "hi".into(),
        edit_revision: 1,
        last_saved_edit_revision: 1,
        truncated: false,
        revision: None,
        status: CanvasDocumentStatus::Ready,
        last_saved_at_secs: None,
        dirty_since_secs: None,
        last_poll_secs: 0.0,
    });
    state.request_local_transcript("th-1");
    state
        .chat_ui
        .feed_visible_count_by_thread
        .insert("th-1".into(), 120);
    state.settings_ui.tool_key_exa_edit = TextEdit::new("exa-secret");
    state.settings_ui.tool_key_parallel_edit = TextEdit::new("parallel-secret");
    state.settings_ui.tool_key_perplexity_edit = TextEdit::new("perplexity-secret");
    state.settings_ui.developer_overflow_threshold_workspace = Some("ws-1".into());
    state.settings_ui.developer_overflow_threshold_edit = TextEdit::new("5000");

    state.dispatch(Action::Native(NativeAction::RemoveWorkspace("ws-1".into())));

    assert!(
        !state
            .pending_rpc_meta
            .values()
            .any(|m| m.workspace_id == "ws-1")
    );
    assert!(state.pending_rpc_meta.contains_key(&21));
    assert!(!state.pending_resume_threads_by_rpc_id.contains_key(&20));
    assert!(state.pending_resume_threads_by_rpc_id.contains_key(&21));
    assert!(!state.pending_hydrate_threads_by_rpc_id.contains_key(&22));
    assert!(state.pending_delete_threads_by_rpc_id.is_empty());
    assert!(state.pending_draft_threads_by_rpc_id.is_empty());
    assert!(state.pending_draft_config_by_rpc_id.is_empty());
    assert!(state.pending_reasoning_effort_config_by_rpc_id.is_empty());
    assert!(state.pending_model_set_by_rpc_id.is_empty());
    assert!(state.pending_section_create_by_rpc_id.is_empty());
    assert!(state.pending_project_move_by_rpc_id.is_empty());
    assert!(state.pending_canvas_rpcs.is_empty());
    assert!(state.pending_local_transcript_request_by_thread.is_empty());
    assert!(
        !state
            .chat_ui
            .feed_visible_count_by_thread
            .contains_key("th-1")
    );
    assert!(state.settings_ui.tool_key_exa_edit.text.is_empty());
    assert!(state.settings_ui.tool_key_parallel_edit.text.is_empty());
    assert!(state.settings_ui.tool_key_perplexity_edit.text.is_empty());
    assert!(state.settings_ui.skill_restore_confirm_name.is_none());
    assert!(
        state
            .settings_ui
            .developer_overflow_threshold_workspace
            .is_none()
    );
    assert!(
        state
            .settings_ui
            .developer_overflow_threshold_synced
            .is_none()
    );
    assert!(
        state
            .settings_ui
            .developer_overflow_threshold_edit
            .text
            .is_empty()
    );

    // Late ServerListening and thread/start for the removed workspace are ignored.
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::ServerListening {
        workspace_id: "ws-1".into(),
        ws_url: "ws://127.0.0.1:9999/ws".into(),
        port: 9999,
        browser_access_token: None,
    });
    assert!(!state.workspace_runtime_by_id.contains_key("ws-1"));
    assert!(state.services.emitted_ws_commands.is_empty());

    state.apply_ws_response(
        "ws-1",
        99,
        "thread/start",
        Ok(json!({ "thread": { "id": "th-zombie", "title": "Zombie" } })),
    );
    assert!(!state.threads.iter().any(|t| t.id == "th-zombie"));
}

#[test]
fn upsert_and_global_catalog_responses_ignore_stale_or_unmatched_rpcs() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "One", "/tmp/one", 1));
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-2", "Two", "/tmp/two", 2));

    // Upsert dialogs stay open when pending RPC is None or belongs to another workspace/id.
    state.settings_ui.mcp_editor_open = true;
    state.apply_ws_response(
        "ws-1",
        1,
        "cowork/mcp/server/upsert",
        Ok(json!({ "event": { "servers": [] } })),
    );
    assert!(state.settings_ui.mcp_editor_open);
    state.pending_mcp_upsert_rpc = Some((2, "ws-1".into()));
    state.apply_ws_response(
        "ws-2",
        2,
        "cowork/mcp/server/upsert",
        Ok(json!({ "event": { "servers": [] } })),
    );
    assert!(state.settings_ui.mcp_editor_open);
    state.apply_ws_response(
        "ws-1",
        2,
        "cowork/mcp/server/upsert",
        Ok(json!({ "event": { "servers": [] } })),
    );
    assert!(!state.settings_ui.mcp_editor_open);

    state.settings_ui.subagent_dialog_open = true;
    state.apply_ws_response(
        "ws-1",
        3,
        "cowork/agentProfiles/upsert",
        Ok(json!({ "event": { "profiles": [] } })),
    );
    assert!(state.settings_ui.subagent_dialog_open);
    state.pending_agent_profile_upsert_rpc = Some((4, "ws-1".into()));
    state.apply_ws_response(
        "ws-2",
        4,
        "cowork/agentProfiles/upsert",
        Ok(json!({ "event": { "profiles": [] } })),
    );
    assert!(state.settings_ui.subagent_dialog_open);
    state.apply_ws_response(
        "ws-1",
        4,
        "cowork/agentProfiles/upsert",
        Ok(json!({ "event": { "profiles": [] } })),
    );
    assert!(!state.settings_ui.subagent_dialog_open);

    // Global catalogs ignore strictly older positive request_ids (while allowing 0).
    let catalog = |id: &str| {
        json!({
            "event": {
                "type": "provider_catalog",
                "all": [{ "id": id, "name": id, "defaultModel": "m", "state": "ready", "models": [] }],
                "default": {},
                "connected": []
            }
        })
    };
    state.apply_ws_response(
        "ws-1",
        10,
        "cowork/provider/catalog/read",
        Ok(catalog("new")),
    );
    state.apply_ws_response(
        "ws-2",
        5,
        "cowork/provider/catalog/read",
        Ok(catalog("old")),
    );
    assert_eq!(state.provider_catalog[0].id, "new");

    state.apply_ws_response(
        "ws-1",
        10,
        "cowork/connectors/openai-native/list",
        Ok(json!({ "event": { "connectors": [{ "id": "c-new" }] } })),
    );
    state.apply_ws_response(
        "ws-2",
        5,
        "cowork/connectors/openai-native/list",
        Ok(json!({ "event": { "connectors": [{ "id": "c-old" }] } })),
    );
    assert_eq!(state.openai_native_connectors[0]["id"], "c-new");

    state.apply_ws_response(
        "ws-1",
        10,
        "cowork/marketplaces/read",
        Ok(json!({ "event": { "marketplaces": [{ "id": "m-new" }] } })),
    );
    state.apply_ws_response(
        "ws-2",
        5,
        "cowork/marketplaces/read",
        Ok(json!({ "event": { "marketplaces": [{ "id": "m-old" }] } })),
    );
    assert_eq!(state.marketplaces[0]["id"], "m-new");

    // request_canvas_save_as verifies expected document_id and generation when supplied.
    state.canvas_document = Some(CanvasDocumentSession {
        workspace_id: "ws-1".into(),
        document_id: "doc-1".into(),
        generation: 3,
        path: "a.md".into(),
        disk_content: "hi".into(),
        draft_content: "hi".into(),
        edit_revision: 1,
        last_saved_edit_revision: 1,
        truncated: false,
        revision: None,
        status: CanvasDocumentStatus::Ready,
        last_saved_at_secs: None,
        dirty_since_secs: None,
        last_poll_secs: 0.0,
    });
    state.services.emitted_ws_commands.clear();
    state.request_canvas_save_as("copy.md".into(), Some("doc-2".into()), Some(3));
    state.request_canvas_save_as("copy.md".into(), Some("doc-1".into()), Some(2));
    assert!(state.services.emitted_ws_commands.is_empty());
    state.request_canvas_save_as("copy.md".into(), Some("doc-1".into()), Some(3));
    assert_eq!(state.services.emitted_ws_commands.len(), 1);
}
