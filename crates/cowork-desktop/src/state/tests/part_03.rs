use super::super::*;

#[test]
fn review127_focus_main_window_routes_once_across_quick_chat_and_main() {
    let mut quick = AppState {
        window_mode: WindowMode::QuickChat,
        ..Default::default()
    };
    let mut main = AppState {
        window_mode: WindowMode::Main,
        ..Default::default()
    };
    main.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "One".to_string(),
        path: "/tmp/one".to_string(),
        ..Default::default()
    });
    main.threads.push(ThreadRecord {
        id: "t-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Thread".to_string(),
        ..Default::default()
    });

    main.swap_shared_core(&mut quick);
    let snap_before = quick.nav.current().clone();
    let len_before = quick.nav.len();

    quick.dispatch(Action::Shell(ShellAction::FocusMainWindow {
        open_new_chat_workspace: None,
        open_thread_id: Some("t-1".to_string()),
    }));
    assert_eq!(quick.nav.current(), &snap_before);
    assert_eq!(quick.nav.len(), len_before);

    let (ws_id, thread_id) = match quick.services.emitted_window_commands.pop() {
        Some(WindowCommand::FocusMain {
            open_new_chat_workspace,
            open_thread_id,
        }) => (open_new_chat_workspace, open_thread_id),
        other => panic!("expected FocusMain, got {other:?}"),
    };

    quick.swap_shared_core(&mut main);
    main.apply_main_focus_nav(ws_id, thread_id);
    assert_eq!(main.nav.current().view, ViewId::Chat);
    assert_eq!(main.nav.current().active_thread_id.as_deref(), Some("t-1"));
    assert_eq!(main.active_workspace_id.as_deref(), Some("ws-1"));
}

#[test]
fn review127_per_window_confirm_dialogs_and_scoped_close_guards() {
    let mut main = AppState {
        window_mode: WindowMode::Main,
        ..Default::default()
    };
    let mut quick = AppState {
        window_mode: WindowMode::QuickChat,
        ..Default::default()
    };

    let quick_dialog = ConfirmDialogRequest {
        id: "launchable-open:quick".to_string(),
        title: "Open Script".to_string(),
        message: "Confirm launch".to_string(),
        confirm_label: "Open".to_string(),
        cancel_label: "Cancel".to_string(),
        destructive: true,
    };
    main.set_confirm_dialog_for_window(WindowMode::QuickChat, quick_dialog.clone());
    assert!(main.pending_confirm_dialog.is_none());
    assert_eq!(
        main.services.emitted_window_commands,
        vec![WindowCommand::OpenQuickChat]
    );

    main.swap_shared_core(&mut quick);
    assert!(quick.sync_pending_confirm_dialog_for_window());
    assert_eq!(quick.pending_confirm_dialog.as_ref(), Some(&quick_dialog));
    assert!(!quick.sync_pending_confirm_dialog_for_window());

    // Scoped close guard: streaming/dirty Canvas on Main must not block hiding Utility.
    main.thread_runtime_by_id.insert(
        "t-busy".to_string(),
        ThreadRuntime {
            streaming: true,
            ..Default::default()
        },
    );
    assert!(!main.has_unsaved_or_busy_work_for(WINDOW_UTILITY, false));
    assert!(!main.has_unsaved_or_busy_work_for(WINDOW_QUICK_CHAT, false));
    assert!(main.has_unsaved_or_busy_work_for("main", false));
    assert!(main.has_unsaved_or_busy_work_for(WINDOW_UTILITY, true));

    quick.composer_edit = TextEdit::new("quick draft");
    assert!(quick.has_unsaved_or_busy_work_for(WINDOW_QUICK_CHAT, false));

    // #131: Clean Canvas autosave must clear `has_unsaved_or_busy_work()` even before
    // `chat_ui.canvas` re-syncs, and `CloseCanvasDocument` clears `chat_ui.canvas`.
    main.thread_runtime_by_id.clear();
    main.canvas_document = Some(CanvasDocumentSession {
        workspace_id: "ws-1".to_string(),
        document_id: "doc-1".to_string(),
        generation: 1,
        path: "/tmp/note.md".to_string(),
        disk_content: "saved".to_string(),
        draft_content: "saved".to_string(),
        edit_revision: 1,
        last_saved_edit_revision: 1,
        truncated: false,
        revision: None,
        status: CanvasDocumentStatus::Ready,
        last_saved_at_secs: Some(12.0),
        dirty_since_secs: None,
        last_poll_secs: 12.0,
    });
    main.chat_ui.canvas.sync_session(
        "session\0ws-1\0doc-1",
        "session\0ws-1\0doc-1\x001\0ready",
        1,
        "before-autosave",
        "saved",
        true,
        true,
        false,
    );
    assert!(main.chat_ui.canvas.is_dirty());
    assert!(!main.has_unsaved_or_busy_work());

    main.chat_ui
        .canvas
        .source_edit
        .replace_text("unsynced edit");
    assert!(main.has_unsaved_or_busy_work());
    main.feature_flags.insert("canvas".into(), true);
    main.dispatch(Action::Settings(SettingsAction::SetFeatureFlag {
        flag_id: "canvas".into(),
        enabled: false,
    }));
    assert!(main.is_canvas_enabled());
    main.dispatch(Action::Chat(ChatAction::CloseCanvasDocument));
    assert!(main.canvas_document.is_none());
    assert!(main.chat_ui.canvas.synced_doc_identity.is_none());
    assert!(!main.has_unsaved_or_busy_work());
}

#[test]
fn wave2_launchable_confirm_and_window_close_guard_flows() {
    let mut state = AppState::default();
    assert!(!state.has_unsaved_or_busy_work());

    state.composer_edit = TextEdit::new("unsent text");
    assert!(state.has_unsaved_or_busy_work());
    state.composer_edit = TextEdit::new("");
    assert!(!state.has_unsaved_or_busy_work());

    state.thread_runtime_by_id.insert(
        "t-busy".to_string(),
        ThreadRuntime {
            streaming: true,
            ..Default::default()
        },
    );
    assert!(state.has_unsaved_or_busy_work());
    state.thread_runtime_by_id.clear();

    state.dispatch(Action::Native(NativeAction::OpenInDefaultApp(
        "/tmp/script.sh".to_string(),
    )));
    assert!(matches!(
        state.services.emitted_native_commands.last(),
        Some(NativeCommand::OpenInDefaultApp {
            path,
            confirmed: false,
        }) if path == "/tmp/script.sh"
    ));

    state.apply_store_event(StoreEvent::LaunchableFileConfirmRequired {
        path: "/tmp/script.sh".to_string(),
        file_name: "script.sh".to_string(),
    });
    let launch_id = state
        .pending_confirm_dialog
        .as_ref()
        .expect("launchable confirm dialog should open")
        .id
        .clone();
    state.dispatch(Action::Shell(ShellAction::ResolveConfirmDialog {
        id: launch_id,
        confirmed: true,
    }));
    assert!(matches!(
        state.services.emitted_native_commands.last(),
        Some(NativeCommand::OpenInDefaultApp {
            path,
            confirmed: true,
        }) if path == "/tmp/script.sh"
    ));

    state.apply_store_event(StoreEvent::ConfirmWindowClose {
        window_id: "main".to_string(),
        request_id: "req-1".to_string(),
        title: "Unsaved changes".to_string(),
        message: "Close?".to_string(),
    });
    let close_id = state
        .pending_confirm_dialog
        .as_ref()
        .expect("close confirm dialog should open")
        .id
        .clone();
    state.dispatch(Action::Shell(ShellAction::ResolveConfirmDialog {
        id: close_id,
        confirmed: false,
    }));
    assert!(matches!(
        state.services.emitted_native_commands.last(),
        Some(NativeCommand::ResolveWindowClose {
            window_id,
            request_id,
            confirmed: false,
        }) if window_id == "main" && request_id == "req-1"
    ));
}

#[test]
fn wave2_canvas_routing_lifecycle_debounce_poll_conflict_and_self_echo() {
    let mut state = AppState {
        now_secs: 100.0,
        ..Default::default()
    };
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "Repo".to_string(),
        path: "/tmp/repo".to_string(),
        ..Default::default()
    });
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), crate::ws::WsConnectionState::Connected);

    // Canvas feature flag defaults to false -> Explorer routes markdown to FilePreview.
    assert!(!state.should_open_in_canvas("README.md"));
    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: "ws-1".to_string(),
        path: "README.md".to_string(),
    }));
    assert!(state.canvas_document.is_none());
    assert!(matches!(
        state.services.emitted_native_commands.last(),
        Some(NativeCommand::ReadFilePreview { path, .. }) if Path::new(path) == Path::new("/tmp/repo/README.md")
    ));

    // Enable Canvas flag: text/markdown opens in Canvas, spreadsheets & PDF stay out.
    state.feature_flags.insert("canvas".to_string(), true);
    assert!(state.should_open_in_canvas("README.md"));
    assert!(state.should_open_in_canvas("src/main.rs"));
    assert!(!state.should_open_in_canvas("sheet.xlsx"));
    assert!(!state.should_open_in_canvas("data.csv"));
    assert!(!state.should_open_in_canvas("manual.pdf"));

    // Stale open drops when document closed before response arrives.
    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: "ws-1".to_string(),
        path: "README.md".to_string(),
    }));
    let Some(WsCommand::SendRequest {
        request_id: stale_open_id,
        method,
        ..
    }) = state.services.emitted_ws_commands.last().cloned()
    else {
        panic!("expected document/open request");
    };
    assert_eq!(method, "cowork/workspace/document/open");
    state.dispatch(Action::Chat(ChatAction::CloseCanvasDocument));
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: stale_open_id,
        method: "cowork/workspace/document/open".to_string(),
        result: Ok(json!({
            "ok": true,
            "document": { "path": "README.md", "content": "stale", "truncated": false }
        })),
    });
    assert!(state.canvas_document.is_none());

    // Fresh open -> Ready with initial revision.
    state.dispatch(Action::Chat(ChatAction::OpenCanvasDocument {
        workspace_id: "ws-1".to_string(),
        path: "README.md".to_string(),
    }));
    let Some(WsCommand::SendRequest {
        request_id: open_id,
        ..
    }) = state.services.emitted_ws_commands.last().cloned()
    else {
        panic!("expected document/open request");
    };
    let doc_id = state.canvas_document.as_ref().unwrap().document_id.clone();
    let doc_gen = state.canvas_document.as_ref().unwrap().generation;
    let rev1 =
        json!({ "modifiedAtMs": 1000.0, "changeTimeMs": 1000.0, "size": 5, "fingerprint": "fp-1" });
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: open_id,
        method: "cowork/workspace/document/open".to_string(),
        result: Ok(json!({
            "ok": true,
            "document": {
                "path": "/tmp/repo/README.md",
                "content": "hello",
                "truncated": false,
                "revision": rev1,
            }
        })),
    });
    assert_eq!(
        state.canvas_document.as_ref().unwrap().status,
        CanvasDocumentStatus::Ready
    );
    assert!(!state.has_unsaved_or_busy_work());

    // Self-echo fileChanged with matching revision does NOT schedule a poll.
    let before_cmds = state.services.emitted_ws_commands.len();
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "cowork/workspace/fileChanged".to_string(),
        params: json!({
            "path": "/tmp/repo/README.md",
            "version": rev1,
        }),
    });
    assert_eq!(state.services.emitted_ws_commands.len(), before_cmds);

    // Draft edit sets dirty + schedules 0.6s debounce autosave + marks busy work.
    state.dispatch(Action::Chat(ChatAction::UpdateCanvasDraft {
        document_id: doc_id.clone(),
        generation: doc_gen,
        content: "hello world".to_string(),
    }));
    assert!(state.canvas_document.as_ref().unwrap().dirty());
    assert!(state.has_unsaved_or_busy_work());
    let wake = state.next_canvas_wake_at().expect("wake_at scheduled");
    assert!((wake - (100.0 + CANVAS_AUTOSAVE_DEBOUNCE_SECS)).abs() < 1e-6);

    state.now_secs = 100.0 + CANVAS_AUTOSAVE_DEBOUNCE_SECS;
    assert!(state.drain_events());
    let Some(WsCommand::SendRequest {
        request_id: save_id,
        method: save_method,
        ..
    }) = state.services.emitted_ws_commands.last().cloned()
    else {
        panic!("expected document/save request");
    };
    assert_eq!(save_method, "cowork/workspace/document/save");
    let rev2 = json!({ "modifiedAtMs": 2000.0, "changeTimeMs": 2000.0, "size": 11, "fingerprint": "fp-2" });
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: save_id,
        method: "cowork/workspace/document/save".to_string(),
        result: Ok(json!({
            "ok": true,
            "editRevision": 1,
            "document": {
                "path": "/tmp/repo/README.md",
                "content": "hello world",
                "revision": rev2,
            }
        })),
    });
    assert!(!state.canvas_document.as_ref().unwrap().dirty());
    assert_eq!(
        state.canvas_document.as_ref().unwrap().status,
        CanvasDocumentStatus::Ready
    );

    // SaveAs switches path and triggers workspace file listing refresh.
    state.dispatch(Action::Chat(ChatAction::SaveCanvasDocumentAs {
        path: "/tmp/repo/README-copy.md".to_string(),
    }));
    let Some(WsCommand::SendRequest {
        request_id: save_as_id,
        method: save_as_method,
        ..
    }) = state.services.emitted_ws_commands.last().cloned()
    else {
        panic!("expected document/saveAs request");
    };
    assert_eq!(save_as_method, "cowork/workspace/document/saveAs");
    let rev3 = json!({ "modifiedAtMs": 3000.0, "changeTimeMs": 3000.0, "size": 11, "fingerprint": "fp-3" });
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: save_as_id,
        method: "cowork/workspace/document/saveAs".to_string(),
        result: Ok(json!({
            "ok": true,
            "editRevision": 1,
            "document": {
                "path": "/tmp/repo/README-copy.md",
                "content": "hello world",
                "revision": rev3,
            }
        })),
    });
    assert_eq!(
        state.canvas_document.as_ref().unwrap().path,
        "/tmp/repo/README-copy.md"
    );

    // Revision poll at +1.5s detects external change while dirty -> Conflict.
    state.dispatch(Action::Chat(ChatAction::UpdateCanvasDraft {
        document_id: doc_id,
        generation: doc_gen,
        content: "local unsaved edit".to_string(),
    }));
    state.now_secs = 100.0 + CANVAS_AUTOSAVE_DEBOUNCE_SECS + CANVAS_REVISION_POLL_SECS + 0.1;
    // Simulate save error recovery or pre-autosave dirty conflict by setting status Ready with later dirty_since
    if let Some(doc) = state.canvas_document.as_mut() {
        doc.dirty_since_secs = Some(state.now_secs);
        doc.last_poll_secs = state.now_secs - CANVAS_REVISION_POLL_SECS;
    }
    // The poll only sends the request; nothing a view reads changes until the response.
    assert!(!state.drain_events());
    let Some(WsCommand::SendRequest {
        request_id: rev_id,
        method: rev_method,
        ..
    }) = state.services.emitted_ws_commands.last().cloned()
    else {
        panic!("expected document/revision request");
    };
    assert_eq!(rev_method, "cowork/workspace/document/revision");
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: rev_id,
        method: "cowork/workspace/document/revision".to_string(),
        result: Ok(json!({
            "ok": true,
            "revision": { "modifiedAtMs": 9999.0, "changeTimeMs": 9999.0, "size": 99, "fingerprint": "fp-99" }
        })),
    });
    assert!(matches!(
        state.canvas_document.as_ref().unwrap().status,
        CanvasDocumentStatus::Conflict { .. }
    ));
}

#[test]
fn wave2_offline_transcript_replay_and_analytics_roundtrip() {
    let mut state = AppState {
        now_secs: 1_700_000_000.0,
        ..Default::default()
    };
    let ws = WorkspaceRecord {
        id: "ws-a".to_string(),
        name: "Alpha".to_string(),
        path: "/tmp/alpha".to_string(),
        ..Default::default()
    };
    state.apply_store_event(StoreEvent::WorkspaceAdded(ws));
    assert!(matches!(
        state.services.emitted_native_commands.last(),
        Some(NativeCommand::TrackAnalyticsEvent { name, properties })
            if name == "workspace_added"
                && properties.get("workspaceCount") == Some(&json!(1))
                && properties.get("eventSource") == Some(&json!("renderer"))
    ));

    state.threads.push(ThreadRecord {
        id: "t-1".to_string(),
        workspace_id: "ws-a".to_string(),
        title: "Offline thread".to_string(),
        session_id: Some("sess-1".to_string()),
        ..Default::default()
    });

    // Disconnected HydrateThread falls back to local JSONL transcript read.
    state.dispatch(Action::Chat(ChatAction::HydrateThread("t-1".to_string())));
    let req_id = match state.services.emitted_native_commands.last() {
        Some(NativeCommand::ReadLocalTranscript {
            request_id,
            thread_id,
            candidate_ids,
        }) => {
            assert_eq!(thread_id, "t-1");
            assert_eq!(
                candidate_ids,
                &vec!["t-1".to_string(), "sess-1".to_string()]
            );
            request_id.clone()
        }
        other => panic!("expected ReadLocalTranscript, got {other:?}"),
    };

    state.apply_store_event(StoreEvent::LocalTranscriptLoaded {
        request_id: req_id,
        thread_id: "t-1".to_string(),
        result: Ok(vec![
            TranscriptLogEntry {
                ts: "2026-01-01T00:00:00Z".to_string(),
                thread_id: "t-1".to_string(),
                direction: "client".to_string(),
                payload: json!({
                    "type": "user_message",
                    "clientMessageId": "cm-1",
                    "text": "hello offline",
                }),
            },
            TranscriptLogEntry {
                ts: "2026-01-01T00:00:01Z".to_string(),
                thread_id: "t-1".to_string(),
                direction: "server".to_string(),
                payload: json!({
                    "type": "assistant_message",
                    "text": "cached answer",
                }),
            },
        ]),
    });
    let rt = &state.thread_runtime_by_id["t-1"];
    assert!(rt.hydrated);
    assert!(rt.transcript_only);
    assert_eq!(rt.feed.len(), 2);

    // Live snapshot clears transcript_only.
    state.apply_thread_snapshot_response(
        "ws-a",
        &json!({ "coworkSnapshot": { "sessionId": "t-1", "title": "Live", "lastEventSeq": 1, "events": [] } }),
    );
    assert!(!state.thread_runtime_by_id["t-1"].transcript_only);

    // Analytics state updates & persists in NativeReady / SavePersistedState.
    let analytics_payload = json!({ "distinctId": "anon-1", "optedOut": false });
    state.apply_store_event(StoreEvent::ProductAnalyticsStateUpdated(Some(
        analytics_payload.clone(),
    )));
    assert_eq!(state.product_analytics, Some(analytics_payload.clone()));

    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-a".to_string(),
    )));
    assert!(matches!(
        state
            .services
            .emitted_native_commands
            .iter()
            .rev()
            .find(|c| matches!(c, NativeCommand::TrackAnalyticsEvent { .. })),
        Some(NativeCommand::TrackAnalyticsEvent { name, properties })
            if name == "workspace_removed"
                && properties.get("workspaceCount") == Some(&json!(0))
                && properties.get("eventSource") == Some(&json!("renderer"))
    ));
    assert!(matches!(
        state
            .services
            .emitted_native_commands
            .iter()
            .rev()
            .find(|c| matches!(c, NativeCommand::SavePersistedState(_))),
        Some(NativeCommand::SavePersistedState(persisted))
            if persisted.product_analytics == Some(analytics_payload)
    ));
}

#[test]
fn skip_and_complete_onboarding_preserve_distinct_states() {
    let mut state = AppState::default();
    state.dispatch(Action::Shell(ShellAction::CompleteOnboardingStep(
        "step-1".to_string(),
    )));
    state.dispatch(Action::Shell(ShellAction::SkipOnboarding));
    assert!(state.onboarding.dismissed);
    assert!(!state.onboarding.completed);

    state.dispatch(Action::Shell(ShellAction::CompleteOnboarding));
    assert!(state.onboarding.completed);
    assert!(!state.onboarding.dismissed);
    assert!(state.onboarding.completed_steps.contains("step-1"));
}

#[test]
fn persisted_threads_hydrate_on_native_ready_and_survive_early_saves() {
    let mut state = AppState::default();
    let ws_a = WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1_700_000_000_000);
    let ws_b = WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 1_700_000_000_000);
    let th_a = ThreadRecord {
        id: "th-a".to_string(),
        workspace_id: "ws-a".to_string(),
        title: "Alpha chat".to_string(),
        ..ThreadRecord::default()
    };
    let th_b = ThreadRecord {
        id: "th-b".to_string(),
        workspace_id: "ws-b".to_string(),
        title: "Beta archived".to_string(),
        archived: true,
        updated_at: 1_700_000_050_000,
        ..ThreadRecord::default()
    };
    let orphan = ThreadRecord {
        id: "th-orphan".to_string(),
        workspace_id: "ws-missing".to_string(),
        title: "Orphan".to_string(),
        ..ThreadRecord::default()
    };

    let persisted = PersistedDesktopState {
        workspaces: vec![ws_a, ws_b],
        threads: vec![th_a, th_b, orphan],
        active_workspace_id: Some("ws-a".to_string()),
        ..PersistedDesktopState::default()
    };
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(persisted),
        is_packaged: false,
        system_dark: None,
    });

    assert_eq!(state.threads.len(), 2);
    assert_eq!(state.archived_threads.len(), 1);
    assert_eq!(state.archived_threads[0].id, "th-b");

    // Early persist before `thread/list` returns must preserve restored threads.
    state.dispatch(Action::Shell(ShellAction::SkipOnboarding));
    let Some(saved) = state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            NativeCommand::SavePersistedState(p) => Some(p),
            _ => None,
        })
    else {
        panic!("expected SavePersistedState");
    };
    assert_eq!(saved.threads.len(), 2);

    // Refreshing workspace A keeps workspace B's cached thread intact and persists both.
    state.apply_thread_list_response(
        "ws-a",
        &json!({ "threads": [{ "id": "th-a2", "title": "Fresh A" }] }),
    );
    assert!(state.threads.iter().any(|t| t.id == "th-a2"));
    assert!(state.threads.iter().any(|t| t.id == "th-b"));
    assert!(!state.threads.iter().any(|t| t.id == "th-a"));

    state.dispatch(Action::Native(NativeAction::RemoveWorkspace(
        "ws-b".to_string(),
    )));
    assert!(!state.threads.iter().any(|t| t.workspace_id == "ws-b"));
    assert!(state.archived_threads.is_empty());
}

#[test]
fn wall_clock_timestamps_avoid_epoch_zero_while_wake_delay_stays_relative() {
    let mut state = AppState::default();
    // Even before poll_app initializes `now_secs`, timestamps use system wall clock, not 1970.
    let ms = state.wall_clock_ms();
    assert!(
        ms > 1_700_000_000_000,
        "expected Unix epoch ms > 2023, got {ms}"
    );
    let iso = state.iso_timestamp_now();
    assert!(
        !iso.starts_with("1970-"),
        "timestamp must not land on 1970-01-01: {iso}"
    );

    state.now_secs = 1_750_000_000.0;
    state.app_elapsed_secs = 12.5;
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.canvas_document = Some(CanvasDocumentSession {
        workspace_id: "ws-1".to_string(),
        document_id: "doc-1".to_string(),
        generation: 1,
        path: "README.md".to_string(),
        disk_content: "a".to_string(),
        draft_content: "ab".to_string(),
        edit_revision: 1,
        last_saved_edit_revision: 0,
        truncated: false,
        revision: None,
        status: CanvasDocumentStatus::Ready,
        last_saved_at_secs: None,
        dirty_since_secs: Some(1_750_000_000.0),
        last_poll_secs: 1_750_000_000.0,
    });
    let due = state.next_canvas_wake_at().expect("wake scheduled");
    assert!(due > 1_750_000_000.0);
    let delay = state
        .next_canvas_wake_delay_secs()
        .expect("relative delay scheduled");
    assert!(
        (delay - CANVAS_REVISION_POLL_SECS.min(CANVAS_AUTOSAVE_DEBOUNCE_SECS)).abs() < 1e-6,
        "delay must stay small/relative for tx.wake_at: {delay}"
    );
}

#[test]
fn landing_send_resolves_catalog_model_and_blocks_unconfigured_catalog() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord::new(
        "ws-1",
        "Demo",
        "/tmp/demo",
        1_700_000_000_000,
    ));
    state.active_workspace_id = Some("ws-1".to_string());

    // 1) Loaded catalog with no configured provider blocks sending and preserves text.
    state.provider_catalog = vec![ProviderSummary {
        id: "openai".to_string(),
        name: "OpenAI".to_string(),
        configured: false,
        models: vec![ProviderModelSummary {
            id: "gpt-5.4".to_string(),
            name: "GPT-5.4".to_string(),
            enabled: true,
            custom: false,
            supports_reasoning: true,
            built_in_reasoning: false,
            reasoning_efforts: vec![],
            default_reasoning_effort: None,
            compaction: Default::default(),
        }],
        ..ProviderSummary::default()
    }];
    state.composer_edit = TextEdit::new("Hello without provider");
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "Hello without provider".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    assert!(state.threads.is_empty());
    assert!(state.services.emitted_ws_commands.is_empty());
    assert_eq!(state.composer_edit.text, "Hello without provider");
    assert!(
        state
            .composer_drafts
            .get(&state.landing_composer_key())
            .and_then(|d| d.submission_error.as_deref())
            .is_some()
    );
    assert!(state.toasts.iter().any(|t| t.key == "no-configured-model"));

    // 2) Connected provider with untouched landing draft submits the UI's resolved model.
    state.provider_catalog[0].configured = true;
    state
        .default_model_by_provider
        .insert("openai".to_string(), "gpt-5.4".to_string());
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "Hello with provider".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let draft = state
        .threads
        .iter()
        .find(|t| t.draft)
        .expect("draft created");
    assert_eq!(draft.provider.as_deref(), Some("openai"));
    assert_eq!(draft.model.as_deref(), Some("gpt-5.4"));
    let start_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "thread/start" => {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("thread/start emitted");
    assert_eq!(start_params.get("provider"), Some(&json!("openai")));
    assert_eq!(start_params.get("model"), Some(&json!("gpt-5.4")));
}

#[test]
fn load_file_preview_non_canvas_keeps_side_tabs_rail_open() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord::new(
        "ws-1",
        "Demo",
        "/tmp/demo",
        1_700_000_000_000,
    ));
    state.context_sidebar.set_open(true);
    state.shell_ui.right_overlay_open = true;

    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: "ws-1".to_string(),
        path: "report.pdf".to_string(),
    }));
    assert!(state.context_sidebar.is_open());
    assert!(state.shell_ui.right_overlay_open);
    assert!(state.active_file_preview_request_id.is_some());
}

#[test]
fn defect1_multiwindow_draft_rekey_preserves_main_nav_and_restart_hydrates_active_thread() {
    let mut main_state = AppState::default();
    let ws = WorkspaceRecord::new("ws-1", "Workspace", "/tmp/ws-1", 1);
    main_state.workspaces.push(ws.clone());
    main_state.active_workspace_id = Some("ws-1".to_string());
    main_state.provider_catalog = vec![ProviderSummary {
        id: "openai".to_string(),
        name: "OpenAI".to_string(),
        configured: true,
        models: vec![ProviderModelSummary {
            id: "gpt-5.4".to_string(),
            name: "GPT-5.4".to_string(),
            enabled: true,
            custom: false,
            supports_reasoning: true,
            built_in_reasoning: false,
            reasoning_efforts: vec![],
            default_reasoning_effort: None,
            compaction: Default::default(),
        }],
        ..ProviderSummary::default()
    }];
    main_state
        .default_model_by_provider
        .insert("openai".to_string(), "gpt-5.4".to_string());

    // Main submits from landing -> creates optimistic __draft-1 in Main.nav.
    main_state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "Hello from landing".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    let draft_id = main_state
        .nav
        .current()
        .active_thread_id
        .clone()
        .expect("draft active_thread_id on Main");
    assert!(draft_id.starts_with("__draft-"));
    let start_rpc_id = main_state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "thread/start" => Some(*request_id),
            _ => None,
        })
        .expect("thread/start emitted");

    // Even if another window shares core during thread/start response + persist,
    // reconciling on Main must promote Main.nav to server id and keep activeThreadId persisted.
    let mut quick_state = AppState {
        window_mode: WindowMode::QuickChat,
        ..Default::default()
    };
    main_state.swap_shared_core(&mut quick_state);
    quick_state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: start_rpc_id,
        method: "thread/start".to_string(),
        result: Ok(json!({
            "thread": {
                "id": "th-srv-1",
                "title": "New session"
            }
        })),
    });
    // Secondary window persist must NOT wipe persisted_active_thread_id to None.
    quick_state.dispatch(Action::Shell(ShellAction::SetTheme(ThemePreference::Dark)));
    let persisted_after_quick = quick_state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            NativeCommand::SavePersistedState(p) => Some(p.clone()),
            _ => None,
        })
        .expect("SavePersistedState emitted");

    quick_state.swap_shared_core(&mut main_state);
    assert!(main_state.reconcile_rekeyed_thread_ids());
    assert_eq!(
        main_state.nav.current().active_thread_id.as_deref(),
        Some("th-srv-1")
    );
    assert_eq!(
        main_state.active_thread().map(|t| t.id.as_str()),
        Some("th-srv-1")
    );

    // Quick window theme persist kept None until Main persisted, now Main persists th-srv-1.
    assert_eq!(persisted_after_quick.active_thread_id, None);
    main_state.dispatch(Action::Navigate(NavAction::OpenNewChat {
        workspace_id: Some("ws-1".to_string()),
    }));
    main_state.dispatch(Action::Navigate(NavAction::OpenThread(
        "th-srv-1".to_string(),
    )));
    let persisted_after_main_open = main_state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            NativeCommand::SavePersistedState(p) => Some(p.clone()),
            _ => None,
        })
        .expect("SavePersistedState after OpenThread");
    assert_eq!(
        persisted_after_main_open.active_thread_id.as_deref(),
        Some("th-srv-1")
    );

    // Simulated restart restores active_thread_id and triggers thread/hydrate on WsInitialized.
    let mut restarted = AppState::default();
    restarted.apply_store_event(StoreEvent::NativeReady {
        persisted: persisted_after_main_open,
        is_packaged: false,
        system_dark: None,
    });
    assert_eq!(
        restarted.nav.current().active_thread_id.as_deref(),
        Some("th-srv-1")
    );
    assert_eq!(restarted.active_workspace_id.as_deref(), Some("ws-1"));
    let init_res: InitializeResult = serde_json::from_value(json!({
        "protocolVersion": "1",
        "serverInfo": { "name": "cowork-server" },
        "capabilities": { "experimentalApi": true },
        "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
    }))
    .unwrap();
    restarted.apply_store_event(StoreEvent::WsStateChanged {
        epoch: 0,
        workspace_id: "ws-1".to_string(),
        state: WsConnectionState::Connected,
    });
    restarted.apply_store_event(StoreEvent::WsInitialized {
        epoch: 0,
        workspace_id: "ws-1".to_string(),
        result: Box::new(init_res),
    });
    assert!(restarted.services.emitted_ws_commands.iter().any(|c| {
        matches!(
            c,
            WsCommand::SendRequest { method, params, .. }
                if method == "thread/hydrate" && params.get("threadId") == Some(&json!("th-srv-1"))
        )
    }));
}

#[test]
fn defect2_creation_preflight_requeries_on_provider_catalog_model_and_workspace_changes() {
    let mut state = AppState::default();
    let mut ws_a = WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1);
    ws_a.default_provider = Some("anthropic".to_string());
    ws_a.default_model = Some("claude-sonnet-4-5".to_string());
    let ws_b = WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 1);
    state.workspaces = vec![ws_a, ws_b];
    state.active_workspace_id = Some("ws-a".to_string());

    let init_res: InitializeResult = serde_json::from_value(json!({
        "protocolVersion": "1",
        "serverInfo": { "name": "cowork-server" },
        "capabilities": { "experimentalApi": true },
        "transport": { "type": "websocket", "protocolMode": "jsonrpc-lite" }
    }))
    .unwrap();
    state.apply_store_event(StoreEvent::WsStateChanged {
        epoch: 0,
        workspace_id: "ws-a".to_string(),
        state: WsConnectionState::Connected,
    });
    state.apply_store_event(StoreEvent::WsInitialized {
        epoch: 0,
        workspace_id: "ws-a".to_string(),
        result: Box::new(init_res),
    });
    let first_preflight_id = state.latest_creation_preflight_rpc_id.expect("initial rpc");

    // Catalog update marks OpenAI connected -> automatically re-queries preflight with openai!
    state.apply_provider_catalog_event(&json!({
        "connected": ["openai"],
        "default": { "openai": "gpt-5.4" },
        "all": [{
            "id": "openai",
            "name": "OpenAI",
            "models": [{ "id": "gpt-5.4", "name": "GPT-5.4", "enabled": true }]
        }]
    }));
    let second_preflight_id = state.latest_creation_preflight_rpc_id.expect("updated rpc");
    assert!(second_preflight_id > first_preflight_id);

    // Selecting a different model on landing draft re-queries with that model.
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftModel {
        key: "__new__".to_string(),
        provider: "openai".to_string(),
        model: "gpt-5.4".to_string(),
    }));
    let third_preflight_id = state.latest_creation_preflight_rpc_id.expect("model rpc");
    assert!(third_preflight_id > second_preflight_id);
    let third_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "cowork/creation/preflight" && *request_id == third_preflight_id => {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("third preflight emitted");
    assert_eq!(third_params.get("provider"), Some(&json!("openai")));
    assert_eq!(third_params.get("model"), Some(&json!("gpt-5.4")));
    assert_eq!(third_params.get("kind"), Some(&json!("chat")));
    assert_eq!(third_params.get("cwd"), Some(&json!("/tmp/alpha")));

    // Stale response from first request must NOT overwrite newer readiness result.
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: third_preflight_id,
        method: "cowork/creation/preflight".to_string(),
        result: Ok(json!({ "ready": true, "checks": [] })),
    });
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: first_preflight_id,
        method: "cowork/creation/preflight".to_string(),
        result: Ok(json!({
            "ready": false,
            "checks": [{ "id": "provider_auth", "status": "blocked", "message": "Stale" }]
        })),
    });
    assert!(
        state
            .workspace_creation_preflight
            .as_ref()
            .is_some_and(|p| p.ready)
    );

    // Switching to Quick Chat landing and Task creation re-queries with expected params.
    state.dispatch(Action::Shell(ShellAction::SelectLandingQuickChat));
    let quick_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/creation/preflight" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("quick preflight");
    assert!(quick_params.get("cwd").is_none() || quick_params["cwd"].is_null());

    state.dispatch(Action::Navigate(NavAction::OpenView(ViewId::Task)));
    let task_params = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. }
                if method == "cowork/creation/preflight" =>
            {
                Some(params.clone())
            }
            _ => None,
        })
        .expect("task preflight");
    assert_eq!(task_params.get("kind"), Some(&json!("task")));

    // Successful provider auth mutation triggers catalog + status refresh.
    let before_cmds = state.services.emitted_ws_commands.len();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-a".to_string(),
        request_id: 901,
        method: "cowork/provider/auth/setApiKey".to_string(),
        result: Ok(json!({ "ok": true })),
    });
    assert!(state.services.emitted_ws_commands[before_cmds..]
        .iter()
        .any(|c| matches!(c, WsCommand::SendRequest { method, .. } if method == "cowork/provider/catalog/read")));
}

#[test]
fn defect4_command_palette_toggle_and_set_open_resets_query_and_selection() {
    let mut state = AppState {
        command_palette_query: "stale query".to_string(),
        command_palette_edit: TextEdit::new("stale query"),
        ..Default::default()
    };
    state.shell_ui.command_palette_selected = 4;

    state.dispatch(Action::Shell(ShellAction::ToggleCommandPalette));
    assert!(state.command_palette_open);
    assert!(state.command_palette_query.is_empty());
    assert!(state.command_palette_edit.text.is_empty());
    assert!(state.command_palette_edit.focused);
    assert_eq!(state.shell_ui.command_palette_selected, 0);

    state.command_palette_query = "another".to_string();
    state.command_palette_edit = TextEdit::new("another");
    state.shell_ui.command_palette_selected = 2;
    state.dispatch(Action::Shell(ShellAction::SetCommandPaletteOpen(false)));
    assert!(!state.command_palette_open);
    assert!(state.command_palette_query.is_empty());
    assert!(state.command_palette_edit.text.is_empty());
    assert!(!state.command_palette_edit.focused);
    assert_eq!(state.shell_ui.command_palette_selected, 0);
}

#[test]
fn defect5_live_escalation_hydration_preserves_user_order_and_parses_snapshot_tool_fields() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Bash thread".to_string(),
        ..ThreadRecord::default()
    });
    state.provider_catalog = vec![ProviderSummary {
        id: "openai".to_string(),
        name: "OpenAI".to_string(),
        configured: true,
        models: vec![ProviderModelSummary {
            id: "gpt-5.4".to_string(),
            name: "GPT-5.4".to_string(),
            enabled: true,
            custom: false,
            supports_reasoning: true,
            built_in_reasoning: false,
            reasoning_efforts: vec![],
            default_reasoning_effort: None,
            compaction: Default::default(),
        }],
        ..ProviderSummary::default()
    }];
    state
        .default_model_by_provider
        .insert("openai".to_string(), "gpt-5.4".to_string());
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-1".to_string())));

    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Run pwd".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    // Simulate server projector item/started without clientMessageId, followed by tool & snapshot.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: "ws-1".to_string(),
        method: "item/started".to_string(),
        params: json!({
            "threadId": "th-1",
            "turnId": "turn-1",
            "item": {
                "id": "u-srv-1",
                "type": "userMessage",
                "content": [{ "type": "text", "text": "Run pwd" }]
            }
        }),
    });
    state.apply_thread_snapshot_response(
        "ws-1",
        &json!({
            "coworkSnapshot": {
                "sessionId": "th-1",
                "lastEventSeq": 0,
                "feed": [
                    {
                        "id": "u-srv-1",
                        "kind": "message",
                        "role": "user",
                        "ts": "2026-11-15T12:00:00Z",
                        "text": "Run pwd"
                    },
                    {
                        "id": "tool-1",
                        "kind": "tool",
                        "ts": "2026-11-15T12:00:01Z",
                        "name": "bash",
                        "state": "output-available",
                        "args": { "command": "pwd" },
                        "result": { "stdout": "/tmp/demo" }
                    },
                    {
                        "id": "tool-2",
                        "kind": "tool",
                        "ts": "2026-11-15T12:00:02Z",
                        "name": "write_file",
                        "state": "approval-requested",
                        "args": { "path": "a.txt" }
                    },
                    {
                        "id": "a-srv-1",
                        "kind": "message",
                        "role": "assistant",
                        "ts": "2026-11-15T12:00:03Z",
                        "text": "/tmp/demo"
                    }
                ]
            }
        }),
    );

    let feed = &state.thread_runtime_by_id["th-1"].feed;
    assert_eq!(feed.len(), 4, "confirmed user message must not duplicate");
    assert!(matches!(
        &feed[0],
        FeedItem::Message {
            role: FeedMessageRole::User,
            content,
            ..
        } if content == "Run pwd"
    ));
    assert!(matches!(
        &feed[1],
        FeedItem::Tool {
            tool_name,
            status: ToolRunStatus::Completed,
            streaming: false,
            input,
            output: Some(out),
            ..
        } if tool_name == "bash" && input["command"] == "pwd" && out["stdout"] == "/tmp/demo"
    ));
    assert!(matches!(
        &feed[2],
        FeedItem::Tool {
            tool_name,
            status: ToolRunStatus::Pending,
            streaming: false,
            ..
        } if tool_name == "write_file"
    ));
    assert!(matches!(
        parse_snapshot_feed_item(&json!({
            "id": "tool-err",
            "kind": "tool",
            "name": "bash",
            "state": "output-error",
            "args": { "command": "false" },
            "result": { "error": "exit 1" }
        })),
        Some(FeedItem::Tool {
            status: ToolRunStatus::Failed,
            error: Some(err),
            ..
        }) if err == "exit 1"
    ));
    assert!(matches!(
        parse_snapshot_feed_item(&json!({
            "id": "tool-den",
            "kind": "tool",
            "name": "bash",
            "state": "output-denied"
        })),
        Some(FeedItem::Tool {
            status: ToolRunStatus::Declined,
            ..
        })
    ));

    // Sending the exact same prompt a second time while an older snapshot (with only the
    // first confirmed "Run pwd") arrives must keep the unpersisted second optimistic message.
    state.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: Some("th-1".to_string()),
        text: "Run pwd".to_string(),
        busy_policy: ThreadBusyPolicy::Steer,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    state.apply_thread_snapshot_response(
        "ws-1",
        &json!({
            "coworkSnapshot": {
                "sessionId": "th-1",
                "lastEventSeq": 0,
                "feed": [
                    {
                        "id": "u-srv-1",
                        "kind": "message",
                        "role": "user",
                        "ts": "2026-11-15T12:00:00Z",
                        "text": "Run pwd"
                    },
                    {
                        "id": "a-srv-1",
                        "kind": "message",
                        "role": "assistant",
                        "ts": "2026-11-15T12:00:03Z",
                        "text": "/tmp/demo"
                    }
                ]
            }
        }),
    );
    let feed = &state.thread_runtime_by_id["th-1"].feed;
    assert_eq!(
        feed.len(),
        3,
        "repeat optimistic user prompt must be preserved"
    );
    assert!(matches!(
        &feed[2],
        FeedItem::Message {
            id,
            role: FeedMessageRole::User,
            content,
            client_message_id: Some(_),
            ..
        } if id.starts_with("optimistic-") && content == "Run pwd"
    ));
}

#[test]
fn load_presentation_preview_routes_via_rpc_handles_stale_and_file_changed() {
    let mut state = AppState::default();
    state.workspaces.push(WorkspaceRecord {
        id: "ws-1".to_string(),
        name: "Repo".to_string(),
        path: "/ws".to_string(),
        ..Default::default()
    });

    // 1) Loading a .pptx deck sets loading presentation state and emits JSON-RPC request.
    state.context_sidebar.set_open(true);
    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: "ws-1".to_string(),
        path: "slides/deck.pptx".to_string(),
    }));
    assert!(
        state
            .services
            .emitted_native_commands
            .iter()
            .all(|cmd| !matches!(cmd, NativeCommand::ReadFilePreview { .. })),
        "presentations must not fall back to native ReadFilePreview"
    );
    let (req_1, method_1, params_1) = match state.services.emitted_ws_commands.last() {
        Some(WsCommand::SendRequest {
            request_id,
            method,
            params,
            ..
        }) => (*request_id, method.clone(), params.clone()),
        other => panic!("expected SendRequest, got {other:?}"),
    };
    assert_eq!(method_1, "cowork/workspace/presentation/preview");
    assert_eq!(
        params_1,
        json!({ "cwd": "/ws", "path": Path::new("/ws").join("slides/deck.pptx") })
    );
    let preview = state.active_file_preview.as_ref().expect("preview opened");
    assert_eq!(preview.title, "deck.pptx");
    assert!(preview.error.is_none());
    assert!(preview.presentation.as_ref().is_some_and(|p| p.loading));
    // The deck and the chat share the width, but a maximized deck has room beside the files.
    assert!(!state.context_sidebar.is_open());
    state.context_sidebar.set_open(true);
    state.shell_ui.preview_maximized = true;

    // 2) Switching to another .ppt deck before req_1 finishes ignores late req_1 response.
    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: "ws-1".to_string(),
        path: "/ws/other.ppt".to_string(),
    }));
    let req_2 = match state.services.emitted_ws_commands.last() {
        Some(WsCommand::SendRequest { request_id, .. }) => *request_id,
        other => panic!("expected second SendRequest, got {other:?}"),
    };
    assert_ne!(req_1, req_2);
    assert!(state.context_sidebar.is_open());

    state.apply_ws_response(
        "ws-1",
        req_1,
        "cowork/workspace/presentation/preview",
        Ok(json!({
            "ok": true,
            "slides": [{ "slideIndex": 0, "pngBase64": "data:image/png;base64,AAA=" }],
            "renderingMode": "rendered",
            "warnings": []
        })),
    );
    let current = state.active_file_preview.as_ref().expect("still active");
    assert_eq!(current.path, "/ws/other.ppt");
    assert!(current.presentation.as_ref().is_some_and(|p| p.loading));

    // 3) Valid response for req_2 hydrates presentation slides cleanly.
    state.apply_ws_response(
        "ws-1",
        req_2,
        "cowork/workspace/presentation/preview",
        Ok(json!({
            "ok": true,
            "slides": [
                { "slideIndex": 0, "title": "Intro", "pngBase64": "data:image/png;base64,BBB=" },
                { "slideIndex": 1, "title": "End", "pngBase64": "data:image/png;base64,CCC=" }
            ],
            "renderingMode": "text",
            "warnings": ["Text-only fallback"]
        })),
    );
    let current = state.active_file_preview.as_ref().expect("still active");
    let pres = current.presentation.as_ref().expect("presentation data");
    assert!(!pres.loading);
    assert_eq!(pres.slides.len(), 2);
    assert_eq!(pres.rendering_mode.as_deref(), Some("text"));
    assert!(current.error.is_none());

    // 4) Matching cowork/workspace/fileChanged re-fetches presentation preview.
    let before_cmds = state.services.emitted_ws_commands.len();
    state.apply_workspace_file_changed("ws-1", &json!({ "path": "other.ppt" }));
    assert_eq!(state.services.emitted_ws_commands.len(), before_cmds + 1);
    let req_3 = match state.services.emitted_ws_commands.last() {
        Some(WsCommand::SendRequest {
            request_id, method, ..
        }) if method == "cowork/workspace/presentation/preview" => *request_id,
        other => panic!("expected refresh SendRequest, got {other:?}"),
    };
    assert!(
        state
            .active_file_preview
            .as_ref()
            .and_then(|p| p.presentation.as_ref())
            .is_some_and(|p| p.loading)
    );

    // 5) Offline / transport error populates presentation error without workspace/settings noise.
    state.apply_ws_response(
        "ws-1",
        req_3,
        "cowork/workspace/presentation/preview",
        Err(WsRpcError {
            code: -32000,
            message: "Workspace socket offline".to_string(),
            data: None,
        }),
    );
    let current = state.active_file_preview.as_ref().expect("preview kept");
    assert!(current.error.is_none());
    let pres = current.presentation.as_ref().expect("error presentation");
    assert!(!pres.loading);
    assert_eq!(
        pres.error_message.as_deref(),
        Some("Workspace socket offline")
    );
    assert!(
        state
            .toasts
            .iter()
            .all(|t| t.tone != NotificationTone::Error)
    );
    assert!(
        state
            .workspace_runtime_by_id
            .get("ws-1")
            .is_none_or(|rt| rt.last_error.is_none())
    );
}

#[test]
fn show_menu_bar_defaults_true_and_menu_tx_dispatch_handles_core_commands() {
    assert!(DesktopSettings::default().show_menu_bar);

    let mut legacy_json =
        serde_json::to_value(DesktopSettings::default()).expect("serialize DesktopSettings");
    legacy_json
        .as_object_mut()
        .expect("object")
        .remove("showMenuBar");
    let legacy: DesktopSettings =
        serde_json::from_value(legacy_json).expect("legacy without showMenuBar");
    assert!(legacy.show_menu_bar);

    let mut s = AppState::default();
    let mut tx = rune::Tx::default();

    assert!(s.dispatch_menu_command_with_tx(&mut tx, "view.toggle_show_menu_bar"));
    assert!(!s.desktop_settings.show_menu_bar);
    s.dispatch(Action::Shell(ShellAction::SetShowMenuBar(true)));
    assert!(s.desktop_settings.show_menu_bar);

    assert!(s.dispatch_menu_command_with_tx(&mut tx, "file.open_skills"));
    assert_eq!(s.route().view, ViewId::Settings);
    assert_eq!(s.route().settings_page, SettingsPageId::ToolAccess);

    assert!(s.dispatch_menu_command_with_tx(&mut tx, "app.about"));
    assert!(s.toasts.iter().any(|t| t.key == "app-about"));

    assert!(s.dispatch_menu_command_with_tx(&mut tx, "help.github"));
    assert!(s.dispatch_menu_command_with_tx(&mut tx, "edit.paste"));
    assert!(s.dispatch_menu_command_with_tx(&mut tx, "edit.copy"));
    assert!(s.dispatch_menu_command_with_tx(&mut tx, "view.toggle_fullscreen"));
    assert!(s.dispatch_menu_command_with_tx(&mut tx, "window.minimize"));
    assert!(s.dispatch_menu_command_with_tx(&mut tx, "window.zoom"));
    assert!(s.dispatch_menu_command_with_tx(&mut tx, "file.close_window"));
    assert!(s.dispatch_menu_command_with_tx(&mut tx, "app.quit"));
    assert!(!s.dispatch_menu_command_with_tx(&mut tx, "unknown.command"));

    s.queue_menu_command(&mut tx, "view.toggle_show_menu_bar");
    assert_eq!(
        s.pending_menu_command.as_deref(),
        Some("view.toggle_show_menu_bar")
    );
}

#[test]
fn new_chat_and_create_thread_use_restart_safe_client_thread_ids() {
    let mut s1 = AppState::default();
    s1.workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    s1.active_workspace_id = Some("ws-1".to_string());
    s1.landing_workspace_id = Some("ws-1".to_string());

    let mut s2 = AppState::default();
    s2.workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    s2.active_workspace_id = Some("ws-1".to_string());
    s2.landing_workspace_id = Some("ws-1".to_string());

    // Simulated restart: identical new-chat send sequence on two fresh AppState instances
    // must produce distinct `clientThreadId` values.
    s1.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "first chat".to_string(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: Vec::new(),
        references: Vec::new(),
    }));
    s2.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id: None,
        text: "second chat after restart".to_string(),
        busy_policy: ThreadBusyPolicy::Queue,
        attachments: Vec::new(),
        references: Vec::new(),
    }));

    let first_cid = s1
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "thread/start" => params
                .get("clientThreadId")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        })
        .expect("s1 thread/start clientThreadId");
    let second_cid = s2
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "thread/start" => params
                .get("clientThreadId")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        })
        .expect("s2 thread/start clientThreadId");
    assert!(first_cid.starts_with("__draft-"));
    assert!(second_cid.starts_with("__draft-"));
    assert_ne!(first_cid, second_cid);

    // Explicit CreateThread across two fresh instances must also produce distinct IDs.
    s1.services.emitted_ws_commands.clear();
    s2.services.emitted_ws_commands.clear();
    s1.dispatch(Action::Chat(ChatAction::CreateThread {
        workspace_id: "ws-1".to_string(),
        title: None,
    }));
    s2.dispatch(Action::Chat(ChatAction::CreateThread {
        workspace_id: "ws-1".to_string(),
        title: None,
    }));
    let create1 = s1
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "thread/start" => params
                .get("clientThreadId")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        })
        .expect("s1 CreateThread clientThreadId");
    let create2 = s2
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest { method, params, .. } if method == "thread/start" => params
                .get("clientThreadId")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        })
        .expect("s2 CreateThread clientThreadId");
    assert!(create1.starts_with("client-thread-"));
    assert!(create2.starts_with("client-thread-"));
    assert_ne!(create1, create2);
}

#[test]
fn ws_reconnect_resumes_hydrated_active_thread_and_hydrates_on_untrusted_replay() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state.threads.push(ThreadRecord {
        id: "th-live".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Streaming".to_string(),
        draft: false,
        last_event_seq: 42,
        ..ThreadRecord::default()
    });
    state.thread_runtime_by_id.insert(
        "th-live".to_string(),
        ThreadRuntime {
            hydrated: true,
            transcript_only: false,
            streaming: true,
            last_event_seq: 42,
            ..Default::default()
        },
    );
    state.nav.update(NavigationPatch {
        view: Some(ViewId::Chat),
        active_thread_id: Some(Some("th-live".to_string())),
        ..Default::default()
    });
    state
        .subscribed_threads_by_workspace
        .entry("ws-1".to_string())
        .or_default()
        .insert("th-live".to_string());

    // Socket drops and reconnects during an active turn.
    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-1".to_string(),
        epoch: 0,
        state: WsConnectionState::Reconnecting {
            attempt: 1,
            max_attempts: 5,
            delay_ms: 500,
            reason: "socket closed".to_string(),
        },
    });
    assert!(!state.is_thread_subscribed("ws-1", "th-live"));

    state.apply_store_event(StoreEvent::WsStateChanged {
        workspace_id: "ws-1".to_string(),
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
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsInitialized {
        workspace_id: "ws-1".to_string(),
        epoch: 0,
        result: Box::new(init_res),
    });

    let (resume_rpc_id, resume_params) = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "thread/resume" => Some((*request_id, params.clone())),
            _ => None,
        })
        .expect("expected thread/resume on reconnect for hydrated thread");
    assert_eq!(resume_params["threadId"], json!("th-live"));
    assert_eq!(resume_params["afterSeq"], json!(42));

    // If the server reports untrusted replay health, desktop triggers full thread/hydrate.
    state.services.emitted_ws_commands.clear();
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: resume_rpc_id,
        method: "thread/resume".to_string(),
        result: Ok(json!({
            "thread": { "id": "th-live" },
            "replayHealth": {
                "trusted": false,
                "snapshotRequired": true,
                "reason": "after_seq_beyond_tail",
                "tailSeq": 10,
                "failedWriteCount": 0,
                "droppedEventCount": 0
            }
        })),
    });
    assert!(state.is_thread_subscribed("ws-1", "th-live"));
    assert!(state.services.emitted_ws_commands.iter().any(|c| {
        matches!(
            c,
            WsCommand::SendRequest { method, params, .. }
                if method == "thread/hydrate"
                    && params["threadId"] == json!("th-live")
                    && params.get("afterSeq").is_none_or(Value::is_null)
        )
    }));
}

#[test]
fn an_empty_saved_task_draft_does_not_open_the_task_form() {
    // The previous app saved `creationDrafts.task` for every profile, with a fresh retry key
    // and no project, even when the form was empty.
    let mut state = AppState::default();
    let persisted = PersistedDesktopState {
        workspaces: vec![WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1)],
        active_workspace_id: Some("ws-a".to_string()),
        task_creation_draft: TaskCreationDraftState {
            workspace_id: String::new(),
            title: String::new(),
            objective: String::new(),
            idempotency_key: "8f1d2c3e-legacy".to_string(),
        },
        ..PersistedDesktopState::default()
    };
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(persisted),
        is_packaged: false,
        system_dark: None,
    });
    assert!(!state.shell_ui.task_create_open);
    assert!(state.shell_ui.task_create_idempotency_key.is_none());
    assert!(state.current_task_creation_draft().is_empty());
}

#[test]
fn task_draft_for_another_project_survives_restore_and_returns_when_selected() {
    let mut state = AppState::default();
    let draft = TaskCreationDraftState {
        workspace_id: "ws-a".to_string(),
        title: "Audit migrations".to_string(),
        objective: "Check every persisted field".to_string(),
        idempotency_key: "key-a".to_string(),
    };
    let persisted = PersistedDesktopState {
        workspaces: vec![
            WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1),
            WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2),
        ],
        active_workspace_id: Some("ws-b".to_string()),
        task_creation_draft: draft.clone(),
        ..PersistedDesktopState::default()
    };
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(persisted),
        is_packaged: false,
        system_dark: None,
    });
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-b"));
    // Not shown in project B's form...
    assert!(state.shell_ui.task_create_title_edit.text.is_empty());
    // ...but the next save keeps it instead of overwriting it with the empty form.
    assert_eq!(state.current_task_creation_draft(), draft);

    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-a".to_string(),
    )));
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-a"));
    assert!(state.shell_ui.task_create_open);
    assert_eq!(
        state.shell_ui.task_create_title_edit.text,
        "Audit migrations"
    );
    assert_eq!(
        state.shell_ui.task_create_objective_edit.text,
        "Check every persisted field"
    );
    assert_eq!(
        state.shell_ui.task_create_idempotency_key,
        Some(("ws-a".to_string(), "key-a".to_string()))
    );
    assert!(state.deferred_task_creation_draft.is_none());
    assert_eq!(state.current_task_creation_draft(), draft);
}

#[test]
fn legacy_task_brief_for_another_project_is_kept_and_shown_when_selected() {
    // A draft saved by the old task form, for project A, with sections the native form has
    // no field for.
    let legacy = crate::native::persistence::core_state_from_document(&json!({
        "creationDrafts": { "task": {
            "workspaceId": "ws-a",
            "title": "Audit migrations",
            "objective": "Check every persisted field",
            "context": "Users upgrade from the old app.",
            "acceptanceCriteria": "No field is lost",
            "idempotencyKey": "key-a"
        }}
    }))
    .task_creation_draft;
    let folded = "Check every persisted field\n\n\
            Context:\nUsers upgrade from the old app.\n\n\
            Acceptance criteria:\nNo field is lost";
    assert_eq!(legacy.objective, folded);

    let mut state = AppState::default();
    let persisted = PersistedDesktopState {
        workspaces: vec![
            WorkspaceRecord::new("ws-a", "Alpha", "/tmp/alpha", 1),
            WorkspaceRecord::new("ws-b", "Beta", "/tmp/beta", 2),
        ],
        active_workspace_id: Some("ws-b".to_string()),
        task_creation_draft: legacy.clone(),
        ..PersistedDesktopState::default()
    };
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(persisted),
        is_packaged: false,
        system_dark: None,
    });
    // Held back from project B's form, but saved with its whole brief.
    assert!(state.shell_ui.task_create_objective_edit.text.is_empty());
    assert_eq!(state.current_task_creation_draft(), legacy);

    state.dispatch(Action::Navigate(NavAction::SelectWorkspace(
        "ws-a".to_string(),
    )));
    assert_eq!(state.shell_ui.task_create_objective_edit.text, folded);
    assert_eq!(state.current_task_creation_draft(), legacy);
}

fn canvas_test_state(status: CanvasDocumentStatus, draft: &str) -> AppState {
    let mut state = AppState {
        now_secs: 10.0,
        canvas_document: Some(CanvasDocumentSession {
            workspace_id: "ws-1".to_string(),
            document_id: "doc-1".to_string(),
            generation: 1,
            path: "notes.md".to_string(),
            disk_content: "A".to_string(),
            draft_content: draft.to_string(),
            edit_revision: 1,
            last_saved_edit_revision: 0,
            truncated: false,
            revision: None,
            status,
            last_saved_at_secs: None,
            dirty_since_secs: Some(9.0),
            last_poll_secs: 10.0,
        }),
        ..AppState::default()
    };
    // A draft thread queues sent messages, which makes a dispatched request observable.
    state.threads.push(ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        draft: true,
        ..ThreadRecord::default()
    });
    state.chat_ui.canvas.prompt_edit = TextEdit::new("tighten the intro");
    state
}

fn submit_canvas_request(state: &mut AppState) {
    state.dispatch(Action::Chat(ChatAction::SubmitCanvasEditRequest {
        thread_id: "th-1".to_string(),
        request: "tighten the intro".to_string(),
        text: "<canvas>notes.md</canvas> tighten the intro".to_string(),
        busy_policy: ThreadBusyPolicy::Queue,
        references: Vec::new(),
    }));
}

fn canvas_request_sent(state: &AppState) -> bool {
    state
        .pending_thread_messages
        .get("th-1")
        .is_some_and(|q| q.iter().any(|m| m.text.contains("tighten the intro")))
}

fn last_canvas_save_rpc(state: &AppState) -> u64 {
    state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/workspace/document/save" => Some(*request_id),
            _ => None,
        })
        .expect("canvas save rpc")
}

#[test]
fn canvas_edit_request_waits_for_unsaved_draft_to_save() {
    let mut state = canvas_test_state(CanvasDocumentStatus::Ready, "B");
    submit_canvas_request(&mut state);

    // The agent would read the stale file, so nothing is sent until the draft is saved.
    assert!(!canvas_request_sent(&state));
    assert!(matches!(
        state.canvas_document.as_ref().unwrap().status,
        CanvasDocumentStatus::Saving
    ));
    assert_eq!(state.chat_ui.canvas.prompt_edit.text, "tighten the intro");

    let save_rpc = last_canvas_save_rpc(&state);
    state.apply_canvas_rpc_response(
        save_rpc,
        "cowork/workspace/document/save",
        &json!({ "ok": true, "documentId": "doc-1", "generation": 1, "editRevision": 1, "status": "saved" }),
    );
    assert!(canvas_request_sent(&state));
    assert!(state.pending_canvas_prompt.is_none());
    assert!(state.chat_ui.canvas.prompt_edit.text.is_empty());
}

#[test]
fn canvas_edit_request_is_kept_when_the_flush_save_fails() {
    let mut state = canvas_test_state(CanvasDocumentStatus::Ready, "B");
    submit_canvas_request(&mut state);
    let save_rpc = last_canvas_save_rpc(&state);
    state.apply_canvas_rpc_response(
        save_rpc,
        "cowork/workspace/document/save",
        &json!({
            "ok": false,
            "documentId": "doc-1",
            "generation": 1,
            "error": { "kind": "conflict", "message": "changed on disk" }
        }),
    );
    assert!(!canvas_request_sent(&state));
    assert!(state.pending_canvas_prompt.is_none());
    assert_eq!(state.chat_ui.canvas.prompt_edit.text, "tighten the intro");
    assert!(state.chat_ui.canvas.local_error.is_some());

    // While the conflict stands, a new attempt is refused outright.
    submit_canvas_request(&mut state);
    assert!(!canvas_request_sent(&state));
    assert!(state.pending_canvas_prompt.is_none());
}

#[test]
fn canvas_edit_request_retries_a_failed_save_and_sends_clean_documents_immediately() {
    let mut state = canvas_test_state(
        CanvasDocumentStatus::SaveError {
            kind: None,
            message: "disk full".to_string(),
        },
        "B",
    );
    submit_canvas_request(&mut state);
    assert!(
        !canvas_request_sent(&state),
        "a failed save must be retried first"
    );
    let save_rpc = last_canvas_save_rpc(&state);
    state.apply_canvas_rpc_response(
        save_rpc,
        "cowork/workspace/document/save",
        &json!({ "ok": true, "documentId": "doc-1", "generation": 1, "editRevision": 1, "status": "saved" }),
    );
    assert!(canvas_request_sent(&state));

    // Nothing unsaved: the request goes out right away.
    let mut clean = canvas_test_state(CanvasDocumentStatus::Ready, "A");
    submit_canvas_request(&mut clean);
    assert!(canvas_request_sent(&clean));
}
