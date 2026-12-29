//! Chat changes that must reach the server, archived chat retention, restarts that interrupt
//! running chats, retry, notices and failure reporting.

use super::super::*;

fn state_with_chat(connected: bool) -> AppState {
    let mut state = AppState {
        now_secs: 1_750_000_000.0,
        ..AppState::default()
    };
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.active_workspace_id = Some("ws-1".into());
    if connected {
        state
            .workspace_socket_by_id
            .insert("ws-1".into(), WsConnectionState::Connected);
    }
    state.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        title: "Quarterly plan".into(),
        session_id: Some("th-1".into()),
        ..ThreadRecord::default()
    });
    state
}

/// `(request_id, params, retry_on_disconnect)` of every request of this method, oldest first.
fn requests(state: &AppState, wanted: &str) -> Vec<(u64, Value, bool)> {
    state
        .services
        .emitted_ws_commands
        .iter()
        .filter_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                retry_on_disconnect,
                ..
            } if method == wanted => Some((*request_id, params.clone(), *retry_on_disconnect)),
            _ => None,
        })
        .collect()
}

fn server_starts(state: &AppState) -> usize {
    state
        .services
        .emitted_native_commands
        .iter()
        .filter(|cmd| matches!(cmd, NativeCommand::StartWorkspaceServer { .. }))
        .count()
}

fn failure(code: i64, message: &str) -> Result<Value, WsRpcError> {
    Err(WsRpcError {
        code,
        message: message.into(),
        data: None,
    })
}

fn toast<'a>(state: &'a AppState, key: &str) -> Option<&'a NotificationRecord> {
    state.toasts.iter().find(|toast| toast.key == key)
}

fn thread<'a>(state: &'a AppState, id: &str) -> &'a ThreadRecord {
    state.threads.iter().find(|t| t.id == id).unwrap()
}

fn chat(action: ChatAction) -> Action {
    Action::Chat(action)
}

fn rename(title: &str) -> Action {
    chat(ChatAction::RenameThread {
        thread_id: "th-1".into(),
        title: title.into(),
    })
}

fn listed(id: &str, archived_at: Option<&str>) -> Value {
    json!({
        "id": id,
        "title": "Quarterly plan",
        "archived": archived_at.is_some(),
        "archivedAt": archived_at,
        "createdAt": "2025-01-01T00:00:00.000Z",
        "updatedAt": "2025-01-01T00:00:00.000Z",
        "cwd": "/tmp/demo",
    })
}

fn apply_list(state: &mut AppState, threads: Vec<Value>) {
    state.apply_ws_response(
        "ws-1",
        9_000,
        "thread/list",
        Ok(json!({ "threads": threads })),
    );
}

#[test]
fn chat_changes_on_a_stopped_workspace_start_the_server_and_wait_for_it() {
    for (action, method) in [
        (rename("Annual plan"), "cowork/session/title/set"),
        (
            chat(ChatAction::SetThreadPinned {
                thread_id: "th-1".into(),
                pinned: true,
            }),
            "thread/pinned/set",
        ),
        (
            chat(ChatAction::SetThreadUnread {
                thread_id: "th-1".into(),
                unread: true,
            }),
            "thread/unread/set",
        ),
        (
            chat(ChatAction::ArchiveThread("th-1".into())),
            "thread/archived/set",
        ),
        (
            chat(ChatAction::DeleteThread("th-1".into())),
            "cowork/session/delete",
        ),
        (
            chat(ChatAction::ForkThread {
                thread_id: "th-1".into(),
                turn_id: None,
            }),
            "thread/fork",
        ),
    ] {
        let mut state = state_with_chat(false);
        state.dispatch(action);
        let sent = requests(&state, method);
        assert_eq!(sent.len(), 1, "{method}");
        assert!(sent[0].2, "{method} must be held until the server is ready");
        assert_eq!(server_starts(&state), 1, "{method} must start the server");
        let commands = &state.services.emitted_ws_commands;
        let position = |wanted: &dyn Fn(&WsCommand) -> bool| commands.iter().position(wanted);
        let awaited = position(&|c| matches!(c, WsCommand::AwaitWorkspace { .. })).unwrap();
        let request =
            position(&|c| matches!(c, WsCommand::SendRequest { method: m, .. } if m == method))
                .unwrap();
        assert!(
            awaited < request,
            "{method} must be sent after the hold starts"
        );
    }
}

#[test]
fn a_failed_server_start_fails_the_requests_held_for_it() {
    let mut state = state_with_chat(false);
    state.dispatch(rename("Annual plan"));
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::ServerExited {
        workspace_id: "ws-1".into(),
        code: None,
        message: Some("port in use".into()),
    });
    assert!(state.services.emitted_ws_commands.iter().any(
        |c| matches!(c, WsCommand::DisconnectWorkspace { workspace_id } if workspace_id == "ws-1")
    ));
}

#[test]
fn repeated_chat_changes_send_only_the_latest_value_after_the_first_answer() {
    let mut state = state_with_chat(true);
    for title in ["One", "Two", "Three"] {
        state.dispatch(rename(title));
    }
    let first = requests(&state, "cowork/session/title/set");
    assert_eq!(first.len(), 1);
    state.apply_ws_response(
        "ws-1",
        first[0].0,
        "cowork/session/title/set",
        Ok(json!({ "event": { "title": "One" } })),
    );
    let sent = requests(&state, "cowork/session/title/set");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].1["title"], "Three");
    assert_eq!(thread(&state, "th-1").title, "Three");
}

#[test]
fn a_rejected_chat_change_names_the_chat_and_reads_the_list_again() {
    let mut state = state_with_chat(true);
    state.dispatch(chat(ChatAction::DeleteThread("th-1".into())));
    let sent = requests(&state, "cowork/session/delete");
    let lists = requests(&state, "thread/list").len();
    state.apply_ws_response(
        "ws-1",
        sent[0].0,
        "cowork/session/delete",
        failure(-32000, "The chat is still running"),
    );
    let notice = toast(&state, "chat-change:th-1").expect("failure notice");
    assert_eq!(notice.title, "Couldn’t delete “Quarterly plan”");
    assert_eq!(
        notice.description.as_deref(),
        Some("The chat is still running")
    );
    assert_eq!(notice.tone, NotificationTone::Error);
    assert!(state.threads.iter().any(|t| t.id == "th-1"));
    assert!(requests(&state, "thread/list").len() > lists);
}

#[test]
fn a_lost_restore_is_sent_again_and_never_re_archived_or_deleted() {
    let mut state = state_with_chat(true);
    state.desktop_settings.archived_chats_auto_delete_days = 30;
    let old = "2025-01-01T00:00:00.000Z";
    state.threads[0].archived = true;
    state.threads[0].archived_at = Some(1_735_689_600_000);

    state.dispatch(chat(ChatAction::RestoreThread("th-1".into())));
    let sent = requests(&state, "thread/archived/set");
    assert_eq!(sent.len(), 1);
    assert!(thread(&state, "th-1").restore_unconfirmed);

    // The list was read before the restore landed.
    apply_list(&mut state, vec![listed("th-1", Some(old))]);
    assert!(!thread(&state, "th-1").archived);
    assert_eq!(requests(&state, "thread/archived/set").len(), 1);
    assert!(requests(&state, "cowork/session/delete").is_empty());

    // The connection was lost with the request: the mark survives, also across a restart.
    state.apply_ws_response(
        "ws-1",
        sent[0].0,
        "thread/archived/set",
        failure(WsRpcError::DISCONNECTED, "Connection closed"),
    );
    assert!(thread(&state, "th-1").restore_unconfirmed);

    apply_list(&mut state, vec![listed("th-1", Some(old))]);
    assert!(!thread(&state, "th-1").archived);
    assert!(state.archived_threads.is_empty());
    let resent = requests(&state, "thread/archived/set");
    assert_eq!(resent.len(), 2);
    assert_eq!(resent[1].1["archived"], false);
    assert!(requests(&state, "cowork/session/delete").is_empty());

    state.apply_ws_response(
        "ws-1",
        resent[1].0,
        "thread/archived/set",
        Ok(json!({ "thread": listed("th-1", None) })),
    );
    assert!(!thread(&state, "th-1").restore_unconfirmed);
    assert!(!thread(&state, "th-1").archived);
}

#[test]
fn archiving_offers_undo_until_it_is_used() {
    let mut state = state_with_chat(true);
    state.dispatch(chat(ChatAction::ArchiveThread("th-1".into())));
    let notice = state
        .toasts
        .iter()
        .find(|t| t.undo_archive_thread_id.as_deref() == Some("th-1"))
        .expect("undo notice");
    assert_eq!(notice.tone, NotificationTone::Info);
    state.dispatch(chat(ChatAction::RestoreThread("th-1".into())));
    assert!(!thread(&state, "th-1").archived);
    assert!(
        state
            .toasts
            .iter()
            .all(|t| t.undo_archive_thread_id.is_none())
    );
    // The restore follows the archive that is still in flight.
    let sent = requests(&state, "thread/archived/set");
    assert_eq!(sent.len(), 1);
    state.apply_ws_response(
        "ws-1",
        sent[0].0,
        "thread/archived/set",
        Ok(json!({ "thread": listed("th-1", Some("2025-06-15T00:00:00.000Z")) })),
    );
    let sent = requests(&state, "thread/archived/set");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].1["archived"], false);
    assert!(!thread(&state, "th-1").archived);
}

fn state_with_running_chats(titles: &[&str]) -> AppState {
    let mut state = state_with_chat(true);
    state.threads.clear();
    for (i, title) in titles.iter().enumerate() {
        let id = format!("th-{i}");
        state.threads.push(ThreadRecord {
            id: id.clone(),
            workspace_id: "ws-1".into(),
            title: (*title).into(),
            ..ThreadRecord::default()
        });
        state.thread_runtime_by_id.insert(
            id,
            ThreadRuntime {
                streaming: true,
                ..ThreadRuntime::default()
            },
        );
    }
    state
}

fn resolve(state: &mut AppState, confirmed: bool) {
    let id = state
        .pending_confirm_dialog
        .as_ref()
        .expect("dialog")
        .id
        .clone();
    state.dispatch(Action::Shell(ShellAction::ResolveConfirmDialog {
        id,
        confirmed,
    }));
}

#[test]
fn replacing_a_busy_server_asks_first_and_names_the_running_chats() {
    let yolo_defaults = |state: &AppState| json!({ "yolo": !state.workspaces[0].yolo });
    type MakeAction = Box<dyn Fn(&AppState) -> Action>;
    let actions: [(&str, MakeAction); 5] = [
        (
            "restart",
            Box::new(|_| Action::Native(NativeAction::RestartWorkspaceServer("ws-1".into()))),
        ),
        (
            "remote on",
            Box::new(|_| Action::Settings(SettingsAction::SetRemoteAccessEnabled(true))),
        ),
        (
            "remote off",
            Box::new(|_| Action::Settings(SettingsAction::SetRemoteAccessEnabled(false))),
        ),
        (
            "rotate",
            Box::new(|_| Action::Settings(SettingsAction::RotateRemoteAccessSession)),
        ),
        (
            "yolo",
            Box::new(move |state| {
                Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
                    workspace_id: "ws-1".into(),
                    defaults: yolo_defaults(state),
                })
            }),
        ),
    ];
    let touches_server = |state: &AppState| {
        state.services.emitted_native_commands.iter().any(|cmd| {
            matches!(
                cmd,
                NativeCommand::StartWorkspaceServer { .. }
                    | NativeCommand::StopWorkspaceServer { .. }
                    | NativeCommand::SetRemoteAccessEnabled(_)
                    | NativeCommand::RotateRemoteAccessSession
            )
        })
    };
    for (name, action) in &actions {
        let mut busy = state_with_running_chats(&["Plan", "Budget", "Hiring", "Travel"]);
        busy.feature_flags.insert("remoteAccess".into(), true);
        let act = action(&busy);
        busy.dispatch(act);
        let dialog = busy
            .pending_confirm_dialog
            .as_ref()
            .unwrap_or_else(|| panic!("{name} must ask"));
        assert!(
            dialog
                .message
                .contains("“Plan”, “Budget”, “Hiring” and 1 more are still running"),
            "{name}: {}",
            dialog.message
        );
        assert!(!touches_server(&busy), "{name} must wait for the answer");
        let yolo = busy.workspaces[0].yolo;

        resolve(&mut busy, false);
        assert!(!touches_server(&busy), "{name} was cancelled");
        assert_eq!(busy.workspaces[0].yolo, yolo);
        assert!(busy.pending_interrupting_action.is_none());

        let act = action(&busy);
        busy.dispatch(act);
        resolve(&mut busy, true);
        assert!(touches_server(&busy), "{name} was confirmed");
        assert!(busy.pending_confirm_dialog.is_none());

        let mut idle = state_with_chat(true);
        idle.feature_flags.insert("remoteAccess".into(), true);
        let act = action(&idle);
        idle.dispatch(act);
        assert!(
            idle.pending_confirm_dialog.is_none(),
            "{name} must not ask when idle"
        );
        assert!(touches_server(&idle), "{name} must run when idle");
    }
}

#[test]
fn a_message_sent_while_reconnecting_waits_for_the_connection() {
    for connection in [
        None,
        Some(WsConnectionState::Connecting),
        Some(WsConnectionState::Reconnecting {
            attempt: 1,
            max_attempts: 5,
            delay_ms: 500,
            reason: "closed".into(),
        }),
    ] {
        let mut state = state_with_chat(false);
        let stopped = connection.is_none();
        if let Some(connection) = connection {
            state
                .workspace_socket_by_id
                .insert("ws-1".into(), connection);
        }
        state.dispatch(chat(ChatAction::SendMessage {
            thread_id: Some("th-1".into()),
            text: "Hello".into(),
            busy_policy: ThreadBusyPolicy::Queue,
            attachments: Vec::new(),
            references: Vec::new(),
        }));
        let sent = requests(&state, "turn/start");
        assert_eq!(sent.len(), 1);
        assert!(sent[0].2, "turn/start must be held until connected");
        assert!(sent[0].1["clientMessageId"].is_string());
        assert_eq!(server_starts(&state), usize::from(stopped));
    }
}

#[test]
fn the_first_quick_chat_is_held_until_its_new_workspace_is_ready() {
    let mut state = AppState::default();
    state.dispatch(Action::Shell(ShellAction::SelectLandingQuickChat));
    state.dispatch(chat(ChatAction::SendMessage {
        thread_id: None,
        text: "Hello".into(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let sent = requests(&state, "thread/start");
    assert_eq!(sent.len(), 1);
    assert!(sent[0].2, "thread/start must be held until connected");
    assert!(sent[0].1["clientThreadId"].is_string());
    assert_eq!(server_starts(&state), 1);
}

fn fail_first_turn(state: &mut AppState) {
    let rt = state.thread_runtime_by_id.entry("th-1".into()).or_default();
    rt.push_feed_item(FeedItem::Message {
        id: "u-1".into(),
        role: FeedMessageRole::User,
        content: "Summarize".into(),
        client_message_id: Some("cm-1".into()),
        attachments: Vec::new(),
        references: Vec::new(),
        citations: Vec::new(),
        streaming: false,
        timestamp_ms: 1,
    });
    rt.push_feed_item(FeedItem::Error {
        id: "err-1".into(),
        message: "Overloaded".into(),
        code: Some("provider_error".into()),
        timestamp_ms: 2,
    });
}

#[test]
fn retry_shows_that_it_is_sending_and_cannot_be_sent_twice() {
    let mut state = state_with_chat(true);
    fail_first_turn(&mut state);
    let retry = || {
        chat(ChatAction::RetryFailedTurn {
            thread_id: "th-1".into(),
        })
    };
    state.dispatch(retry());
    assert!(state.thread_runtime_by_id["th-1"].sending_composer_message());
    state.dispatch(retry());
    let sent = requests(&state, "turn/start");
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].1["clientMessageId"]
            .as_str()
            .is_some_and(|id| id.starts_with("retry-"))
    );
}

#[test]
fn retry_sends_a_queued_message_instead_of_dropping_it() {
    let mut state = state_with_chat(true);
    state
        .thread_runtime_by_id
        .entry("th-1".into())
        .or_default()
        .streaming = true;
    state.dispatch(chat(ChatAction::SendMessage {
        thread_id: Some("th-1".into()),
        text: "And a chart".into(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    assert_eq!(state.pending_thread_messages["th-1"].len(), 1);
    state
        .thread_runtime_by_id
        .get_mut("th-1")
        .unwrap()
        .streaming = false;
    fail_first_turn(&mut state);

    state.dispatch(chat(ChatAction::RetryFailedTurn {
        thread_id: "th-1".into(),
    }));
    let sent = requests(&state, "turn/start");
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1["input"].to_string().contains("And a chart"));
}

#[test]
fn a_failed_settings_change_names_the_action_and_clears_on_success() {
    let mut state = state_with_chat(true);
    let method = "cowork/plugins/install";
    state.apply_ws_response("ws-1", 1, method, failure(-32000, "No such plugin"));
    let key = format!("settings-error:{method}");
    let notice = toast(&state, &key).expect("failure notice");
    assert_eq!(notice.title, "Couldn’t install the plugin");
    assert_eq!(notice.description.as_deref(), Some("No such plugin"));
    // Another action working does not hide it, and a failed read is not reported here.
    state.apply_ws_response("ws-1", 2, "cowork/skills/install", Ok(json!({})));
    state.apply_ws_response(
        "ws-1",
        3,
        "cowork/plugins/catalog/read",
        failure(-32000, "Busy"),
    );
    assert_eq!(state.toasts.len(), 1);
    state.apply_ws_response("ws-1", 4, method, Ok(json!({})));
    assert!(toast(&state, &key).is_none());
}

#[test]
fn notices_replace_their_key_and_only_good_news_expires() {
    let mut state = state_with_chat(true);
    let notice = |key: &str, tone, undo: Option<&str>| NotificationRecord {
        key: key.into(),
        title: key.into(),
        tone,
        undo_archive_thread_id: undo.map(str::to_owned),
        ..NotificationRecord::default()
    };
    state.push_toast(notice("saved", NotificationTone::Success, None));
    state.push_toast(notice("archived", NotificationTone::Success, Some("th-1")));
    state.push_toast(notice("failed", NotificationTone::Error, None));
    state.push_toast(notice("careful", NotificationTone::Warning, None));
    let keys = |state: &AppState| {
        state
            .toasts
            .iter()
            .map(|t| t.key.clone())
            .collect::<Vec<_>>()
    };
    state.now_secs += 3.0;
    state.push_toast(notice("failed", NotificationTone::Error, None));
    assert_eq!(keys(&state), ["saved", "archived", "careful", "failed"]);

    let (changed, wake) = state.tick_toasts();
    assert!(!changed);
    assert!(wake.is_some_and(|delay| (3.0..3.1).contains(&delay)));
    state.now_secs += 3.1;
    let (changed, wake) = state.tick_toasts();
    assert!(changed);
    assert!(wake.is_some());
    assert_eq!(keys(&state), ["archived", "careful", "failed"]);
    state.now_secs += 4.0;
    assert_eq!(state.tick_toasts(), (true, None));
    assert_eq!(keys(&state), ["careful", "failed"]);
    // Nothing left to time: no commit and no wake, however long the window stays open.
    state.now_secs += 86_400.0;
    assert_eq!(state.tick_toasts(), (false, None));
}

#[test]
fn a_failed_state_save_shows_one_warning_until_a_save_works() {
    let mut state = state_with_chat(true);
    for _ in 0..2 {
        state.apply_store_event(StoreEvent::StateSaveHealth {
            error: Some("No space left on device".into()),
        });
    }
    assert_eq!(state.toasts.len(), 1);
    assert_eq!(state.toasts[0].tone, NotificationTone::Warning);
    state.now_secs += 3_600.0;
    assert_eq!(state.tick_toasts(), (false, None));
    state.apply_store_event(StoreEvent::StateSaveHealth { error: None });
    assert!(state.toasts.is_empty());
}

#[test]
fn stop_names_the_turn_and_reports_a_failure() {
    let mut state = state_with_chat(true);
    let rt = state.thread_runtime_by_id.entry("th-1".into()).or_default();
    rt.streaming = true;
    rt.active_turn_id = Some("turn-7".into());
    state.dispatch(chat(ChatAction::CancelTurn {
        thread_id: "th-1".into(),
        include_subagents: false,
    }));
    let sent = requests(&state, "turn/interrupt");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["turnId"], "turn-7");
    state.apply_ws_response(
        "ws-1",
        sent[0].0,
        "turn/interrupt",
        failure(-32000, "Not running"),
    );
    let notice = toast(&state, "stop-turn").expect("failure notice");
    assert_eq!(notice.title, "Couldn’t stop the response");
    assert_eq!(notice.tone, NotificationTone::Error);
}

fn view_show_reply(state: &AppState) -> Option<Value> {
    state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendServerResponse { result, .. } => Some(result.clone()),
            _ => None,
        })
}

#[test]
fn view_show_opens_the_file_on_the_active_thread() {
    let mut state = state_with_chat(true);
    state.nav.update(NavigationPatch {
        active_thread_id: Some(Some("th-1".into())),
        ..Default::default()
    });
    state.apply_ws_server_request(
        "ws-1",
        JsonRpcLiteId::String("show_1".into()),
        "cowork/view/show",
        json!({ "threadId": "th-1", "path": "/tmp/demo/notes.md" }),
    );
    assert!(state.services.emitted_native_commands.iter().any(
        |c| matches!(c, NativeCommand::ReadFilePreview { path, .. } if path.contains("notes.md"))
    ));
    assert_eq!(view_show_reply(&state).unwrap()["status"], "shown");
}

#[test]
fn view_show_on_another_thread_replies_later_and_opens_when_the_user_comes_back() {
    let mut state = state_with_chat(true);
    state.nav.update(NavigationPatch {
        active_thread_id: Some(Some("th-other".into())),
        ..Default::default()
    });
    state.apply_ws_server_request(
        "ws-1",
        JsonRpcLiteId::String("show_2".into()),
        "cowork/view/show",
        json!({ "threadId": "th-1", "path": "/tmp/demo/notes.md" }),
    );
    assert_eq!(view_show_reply(&state).unwrap()["status"], "later");
    assert!(state.later_view_shows.contains_key("th-1"));
    assert!(state.services.emitted_native_commands.is_empty());

    state.dispatch(Action::Navigate(NavAction::OpenThread("th-1".into())));
    assert!(state.services.emitted_native_commands.iter().any(
        |c| matches!(c, NativeCommand::ReadFilePreview { path, .. } if path.contains("notes.md"))
    ));
    assert!(!state.later_view_shows.contains_key("th-1"));
}

#[test]
fn view_show_rejects_a_path_outside_the_project() {
    let mut state = state_with_chat(true);
    state.nav.update(NavigationPatch {
        active_thread_id: Some(Some("th-1".into())),
        ..Default::default()
    });
    state.apply_ws_server_request(
        "ws-1",
        JsonRpcLiteId::String("show_3".into()),
        "cowork/view/show",
        json!({ "threadId": "th-1", "path": "/etc/passwd" }),
    );
    let reply = view_show_reply(&state).unwrap();
    assert_eq!(reply["status"], "failed");
    assert!(state.services.emitted_native_commands.is_empty());
}
