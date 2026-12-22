use super::super::*;

#[test]
fn resolve_submission_model_respects_workspace_lmstudio_enabled_setting() {
    let mut state = AppState::default();
    let mut ws = WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1);
    ws.defaults = json!({ "lmStudioEnabled": false });
    state.workspaces.push(ws.clone());
    state.active_workspace_id = Some("ws-1".to_string());
    state.provider_catalog = vec![
        ProviderSummary {
            id: "lmstudio".to_string(),
            name: "LM Studio".to_string(),
            configured: true,
            models: vec![ProviderModelSummary {
                id: "llama-3.1-8b".to_string(),
                name: "Llama 3.1 8B".to_string(),
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        },
        ProviderSummary {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            configured: true,
            models: vec![ProviderModelSummary {
                id: "gpt-5.4".to_string(),
                name: "GPT-5.4".to_string(),
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        },
    ];

    // Fallback model selection skips LM Studio when lmStudioEnabled is false.
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("openai".to_string(), "gpt-5.4".to_string()))
    );

    // Even if the workspace previously defaulted to lmstudio, disabling the integration
    // falls back to an enabled provider instead of keeping lmstudio.
    ws.default_provider = Some("lmstudio".to_string());
    ws.default_model = Some("llama-3.1-8b".to_string());
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("openai".to_string(), "gpt-5.4".to_string()))
    );

    // Re-enabling lmStudioEnabled restores LM Studio eligibility.
    ws.defaults = json!({ "lmStudioEnabled": true });
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("lmstudio".to_string(), "llama-3.1-8b".to_string()))
    );
}

#[test]
fn user_hidden_lmstudio_models_are_skipped_by_fallback_but_keep_explicit_selections() {
    let model = |id: &str| ProviderModelSummary {
        id: id.to_string(),
        name: id.to_string(),
        enabled: true,
        ..Default::default()
    };
    let mut state = AppState::default();
    let mut ws = WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1);
    ws.defaults = json!({ "lmStudioEnabled": true });
    state.workspaces.push(ws.clone());
    state.active_workspace_id = Some("ws-1".to_string());
    state.provider_catalog = vec![
        ProviderSummary {
            id: "lmstudio".to_string(),
            name: "LM Studio".to_string(),
            configured: true,
            models: vec![model("llama-3.1-8b"), model("qwen2.5-coder")],
            ..Default::default()
        },
        ProviderSummary {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            configured: true,
            models: vec![model("gpt-5.4")],
            ..Default::default()
        },
    ];
    state
        .default_model_by_provider
        .insert("lmstudio".to_string(), "llama-3.1-8b".to_string());
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("lmstudio".to_string(), "llama-3.1-8b".to_string()))
    );

    let hide = |state: &mut AppState, id: &str, visible: bool| {
        state.dispatch(Action::Settings(SettingsAction::SetLmStudioModelVisible {
            model_id: id.to_string(),
            visible,
        }));
    };
    hide(&mut state, "llama-3.1-8b", false);
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("lmstudio".to_string(), "qwen2.5-coder".to_string()))
    );

    hide(&mut state, "qwen2.5-coder", false);
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("openai".to_string(), "gpt-5.4".to_string()))
    );
    // A workspace that only names LM Studio also falls back past its hidden models.
    ws.default_provider = Some("lmstudio".to_string());
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("openai".to_string(), "gpt-5.4".to_string()))
    );

    // A thread (or workspace) that already selected a hidden model keeps using it.
    ws.default_model = Some("llama-3.1-8b".to_string());
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("lmstudio".to_string(), "llama-3.1-8b".to_string()))
    );
    let thread = ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        provider: Some("lmstudio".to_string()),
        model: Some("qwen2.5-coder".to_string()),
        ..ThreadRecord::default()
    };
    assert_eq!(
        state.resolve_submission_model(Some(&thread), None, Some(&ws)),
        Some(("lmstudio".to_string(), "qwen2.5-coder".to_string()))
    );

    // Showing a model again makes it eligible again.
    ws.default_provider = None;
    ws.default_model = None;
    hide(&mut state, "llama-3.1-8b", true);
    assert_eq!(
        state.resolve_submission_model(None, None, Some(&ws)),
        Some(("lmstudio".to_string(), "llama-3.1-8b".to_string()))
    );
}

#[test]
fn set_lmstudio_model_visible_updates_the_hidden_list_and_saves_desktop_state() {
    let mut state = AppState::default();
    let saved_hidden = |state: &AppState| match state.services.emitted_native_commands.last() {
        Some(NativeCommand::SavePersistedState(snapshot)) => {
            snapshot.settings.lmstudio_hidden_models.clone()
        }
        other => panic!("expected a desktop-state save, got {other:?}"),
    };

    state.dispatch(Action::Settings(SettingsAction::SetLmStudioModelVisible {
        model_id: "qwen2.5-coder".to_string(),
        visible: false,
    }));
    state.dispatch(Action::Settings(SettingsAction::SetLmStudioModelVisible {
        model_id: "llama-3.2-vision".to_string(),
        visible: false,
    }));
    let expected = vec!["llama-3.2-vision".to_string(), "qwen2.5-coder".to_string()];
    assert_eq!(state.desktop_settings.lmstudio_hidden_models, expected);
    assert_eq!(saved_hidden(&state), expected);

    state.services.emitted_native_commands.clear();
    state.dispatch(Action::Settings(SettingsAction::SetLmStudioModelVisible {
        model_id: "qwen2.5-coder".to_string(),
        visible: false,
    }));
    assert!(
        state.services.emitted_native_commands.is_empty(),
        "hiding an already hidden model changes nothing and saves nothing"
    );

    state.dispatch(Action::Settings(SettingsAction::SetLmStudioModelVisible {
        model_id: "qwen2.5-coder".to_string(),
        visible: true,
    }));
    assert_eq!(
        state.desktop_settings.lmstudio_hidden_models,
        vec!["llama-3.2-vision".to_string()]
    );
    assert_eq!(saved_hidden(&state), vec!["llama-3.2-vision".to_string()]);
    assert!(
        state.services.emitted_ws_commands.is_empty(),
        "visibility is a desktop preference, not a server model setting"
    );
}

#[test]
fn explicit_quit_with_unsaved_draft_opens_close_confirmation_instead_of_quitting() {
    let mut state = AppState::default();
    state.composer_edit.text = "unsent message".to_string();
    let mut tx = rune::Tx::default();

    assert!(state.dispatch_menu_command_with_tx(&mut tx, "app.quit"));
    let dialog = state
        .pending_confirm_dialog
        .as_ref()
        .expect("expected close confirmation dialog on dirty quit");
    let (win_key, req_id) =
        crate::native::window_lifecycle::parse_window_close_confirm_id(&dialog.id)
            .expect("expected window-close confirm dialog ID");
    assert_eq!(win_key, "main");
    // Clean up shared coordinator state so parallel tests remain isolated.
    assert_eq!(
        crate::native::window_lifecycle::plan_window_close_resolution(
            crate::native::shared_close_coordinator_for_tests(),
            win_key,
            req_id,
            false,
            true,
            false,
        ),
        crate::native::window_lifecycle::WindowCloseResolutionAction::Ignore
    );
}

#[test]
fn composer_drafts_roundtrip_through_persistence_and_native_ready() {
    let legacy_doc = json!({
        "version": 2,
        "workspaces": [
            {
                "id": "ws-1",
                "name": "Alpha",
                "path": "/tmp/alpha",
                "workspaceKind": "project",
                "createdAt": "2026-01-01T00:00:00Z",
                "lastOpenedAt": "2026-01-01T00:00:00Z",
                "archived": false
            }
        ],
        "threads": [
            {
                "id": "th-1",
                "workspaceId": "ws-1",
                "title": "Existing chat",
                "createdAt": "2026-01-01T00:00:00Z",
                "lastMessageAt": "2026-01-01T00:00:01Z",
                "archived": false
            }
        ],
        "activeWorkspaceId": "ws-1",
        "activeThreadId": "th-1",
        "composerDrafts": {
            "thread:th-1": {
                "text": "unsent reply from electron",
                "provider": "google",
                "model": "gemini-3-flash",
                "reasoningEffort": "dynamic",
                "attachments": [
                    {
                        "filename": "note.txt",
                        "mimeType": "text/plain",
                        "contentBase64": "aGVsbG8="
                    }
                ],
                "references": []
            },
            "new:project:ws-1": {
                "text": "new chat draft",
                "provider": "codex-cli",
                "model": "gpt-5.6-sol",
                "reasoningEffort": "max",
                "attachments": [],
                "references": []
            }
        }
    });

    let loaded = crate::native::persistence::core_state_from_document(&legacy_doc);
    assert_eq!(
        loaded.composer_drafts.get("th-1").map(|d| d.text.as_str()),
        Some("unsent reply from electron")
    );
    assert_eq!(
        loaded
            .composer_drafts
            .get("th-1")
            .and_then(|d| d.reasoning_effort),
        Some(ReasoningEffortValue::Dynamic)
    );
    assert_eq!(
        loaded
            .composer_drafts
            .get("th-1")
            .map(|d| d.attachments.len()),
        Some(1)
    );
    assert_eq!(
        loaded
            .composer_drafts
            .get("new:project:ws-1")
            .map(|d| (d.text.as_str(), d.reasoning_effort)),
        Some(("new chat draft", Some(ReasoningEffortValue::Max)))
    );

    let mut state = AppState::default();
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(loaded),
        is_packaged: false,
        system_dark: None,
    });
    assert_eq!(state.composer_edit.text, "unsent reply from electron");

    // Edit active composer text and save snapshot via shutdown flush.
    state.composer_edit = TextEdit::new("updated unsent draft");
    state.persist_state_for_shutdown();
    let saved_snapshot = state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            NativeCommand::SavePersistedState(snap) => Some(snap.as_ref().clone()),
            _ => None,
        })
        .expect("expected SavePersistedState");
    let saved_doc =
        crate::native::persistence::merge_core_snapshot_into_document(legacy_doc, &saved_snapshot);
    let reloaded = crate::native::persistence::core_state_from_document(&saved_doc);
    assert_eq!(
        reloaded
            .composer_drafts
            .get("th-1")
            .map(|d| d.text.as_str()),
        Some("updated unsent draft")
    );
    assert_eq!(
        reloaded
            .composer_drafts
            .get("new:project:ws-1")
            .map(|d| d.text.as_str()),
        Some("new chat draft")
    );
}

/// One turn of `window` on the shared core `hub`, the way `lib.rs`'s turn scope runs it.
fn window_turn<R>(
    window: &mut AppState,
    hub: &mut AppState,
    f: impl FnOnce(&mut AppState) -> R,
) -> R {
    window.swap_shared_core(hub);
    window.begin_window_turn();
    let out = f(window);
    window.end_window_turn();
    window.swap_shared_core(hub);
    out
}

/// The shared core plus Main and a popout window both showing chat `th-1`.
fn main_and_popout_on_one_chat() -> (AppState, AppState, AppState) {
    let mut hub = AppState::default();
    hub.workspaces.push(WorkspaceRecord {
        id: "ws-1".into(),
        name: "Alpha".into(),
        path: "/tmp/alpha".into(),
        ..Default::default()
    });
    hub.threads.push(ThreadRecord {
        id: "th-1".into(),
        workspace_id: "ws-1".into(),
        title: "Chat".into(),
        session_id: Some("th-1".into()),
        ..Default::default()
    });
    hub.workspace_socket_by_id
        .insert("ws-1".into(), WsConnectionState::Connected);
    let mut main = AppState::default();
    window_turn(&mut main, &mut hub, |s| {
        s.dispatch(Action::Navigate(NavAction::OpenThread("th-1".into())));
        s.thread_window_target = Some("th-1".into());
    });
    let mut popout = AppState {
        window_mode: WindowMode::Thread,
        ..Default::default()
    };
    window_turn(&mut popout, &mut hub, |s| {
        assert!(s.bind_thread_window_if_needed());
    });
    (hub, main, popout)
}

/// The composer field's edit followed by its `on_input_change`, which mirrors the text into
/// the shared draft.
fn type_in_composer(s: &mut AppState, text: &str) {
    s.composer_edit.insert(text);
    let key = s.composer_key();
    s.composer_drafts
        .entry(key)
        .or_default()
        .text
        .clone_from(&s.composer_edit.text);
}

/// Selects everything in the composer and types `text` over it.
fn retype_composer(s: &mut AppState, text: &str) {
    let len = s.composer_edit.text.len();
    s.composer_edit.set_selection(0, len);
    type_in_composer(s, text);
}

fn saved_draft_text(hub: &AppState, key: &str) -> Option<String> {
    last_saved_snapshot(hub)
        .composer_drafts
        .get(key)
        .map(|draft| draft.text.clone())
}

#[test]
fn popout_reply_survives_main_saving_with_a_blank_composer() {
    let (mut hub, mut main, mut popout) = main_and_popout_on_one_chat();
    window_turn(&mut popout, &mut hub, |s| type_in_composer(s, "reply"));

    // The orderly-quit save runs in Main's turn.
    window_turn(&mut main, &mut hub, |s| s.persist_state_for_shutdown());
    assert_eq!(saved_draft_text(&hub, "th-1").as_deref(), Some("reply"));
    assert_eq!(
        main.composer_edit.text, "reply",
        "Main shows the newer draft"
    );

    // A later edit in the popout reaches an ordinary (debounced) save from Main too.
    window_turn(&mut popout, &mut hub, |s| type_in_composer(s, " more"));
    window_turn(&mut main, &mut hub, |s| s.persist_state());
    assert_eq!(
        saved_draft_text(&hub, "th-1").as_deref(),
        Some("reply more")
    );
}

#[test]
fn newest_composer_edit_in_either_window_is_the_saved_draft() {
    let (mut hub, mut main, mut popout) = main_and_popout_on_one_chat();
    window_turn(&mut main, &mut hub, |s| retype_composer(s, "a"));
    window_turn(&mut popout, &mut hub, |s| {
        assert_eq!(s.composer_edit.text, "a", "the popout shows Main's draft");
        retype_composer(s, "b");
    });
    window_turn(&mut main, &mut hub, |s| s.persist_state_for_shutdown());
    assert_eq!(saved_draft_text(&hub, "th-1").as_deref(), Some("b"));
    assert_eq!(main.composer_edit.text, "b");

    let (mut hub, mut main, mut popout) = main_and_popout_on_one_chat();
    window_turn(&mut popout, &mut hub, |s| retype_composer(s, "b"));
    window_turn(&mut main, &mut hub, |s| {
        assert_eq!(s.composer_edit.text, "b", "Main shows the popout's draft");
        retype_composer(s, "a");
        s.persist_state();
    });
    assert_eq!(saved_draft_text(&hub, "th-1").as_deref(), Some("a"));
    window_turn(&mut popout, &mut hub, |_| {});
    assert_eq!(popout.composer_edit.text, "a");
}

#[test]
fn message_sent_from_popout_is_not_resurrected_by_main() {
    let (mut hub, mut main, mut popout) = main_and_popout_on_one_chat();
    window_turn(&mut popout, &mut hub, |s| type_in_composer(s, "reply"));
    window_turn(&mut main, &mut hub, |s| {
        assert_eq!(s.composer_edit.text, "reply");
        s.persist_state();
    });
    assert_eq!(saved_draft_text(&hub, "th-1").as_deref(), Some("reply"));

    window_turn(&mut popout, &mut hub, |s| {
        crate::views::chat::composer::submit_composer_message(s);
        assert_eq!(s.composer_edit.text, "");
        assert_eq!(
            s.composer_drafts["th-1"].text, "",
            "sending clears the draft"
        );
    });
    window_turn(&mut main, &mut hub, |s| s.persist_state_for_shutdown());
    assert_eq!(saved_draft_text(&hub, "th-1"), None);
    assert_eq!(main.composer_edit.text, "");
}

#[test]
fn composer_mid_composition_keeps_its_text_and_drafts_stay_put_in_one_window() {
    // A window composing with an input method keeps its own text: that edit is the newest.
    let (mut hub, mut main, mut popout) = main_and_popout_on_one_chat();
    window_turn(&mut main, &mut hub, |s| {
        type_in_composer(s, "a");
        s.composer_edit
            .ime(&rune::Ime::Preedit("k".into(), None, Vec::new()));
        assert!(s.composer_edit.is_composing());
    });
    window_turn(&mut popout, &mut hub, |s| retype_composer(s, "b"));
    window_turn(&mut main, &mut hub, |s| {
        assert!(s.composer_edit.is_composing());
        assert_eq!(s.composer_edit.text, "a");
    });

    // One window: a composer change the shared draft never saw (made outside the field)
    // is not reverted by the next turn, and a save persists it.
    let mut hub = AppState::default();
    let mut main = AppState::default();
    window_turn(&mut main, &mut hub, |s| type_in_composer(s, "typed"));
    main.composer_edit = TextEdit::new("set directly");
    window_turn(&mut main, &mut hub, |s| {
        assert_eq!(s.composer_edit.text, "set directly");
        s.persist_state_for_shutdown();
    });
    assert_eq!(
        saved_draft_text(&hub, "new:oneOff").as_deref(),
        Some("set directly")
    );
}

#[test]
fn retargeted_popout_does_not_carry_the_previous_chats_text() {
    let (mut hub, mut main, mut popout) = main_and_popout_on_one_chat();
    hub.threads.push(ThreadRecord {
        id: "th-2".into(),
        workspace_id: "ws-1".into(),
        title: "Other chat".into(),
        ..Default::default()
    });
    window_turn(&mut popout, &mut hub, |s| type_in_composer(s, "for th-1"));
    window_turn(&mut main, &mut hub, |s| {
        s.thread_window_target = Some("th-2".into());
    });
    window_turn(&mut popout, &mut hub, |s| {
        assert!(s.bind_thread_window_if_needed());
        assert_eq!(s.composer_edit.text, "");
        type_in_composer(s, "for th-2");
    });
    assert_eq!(hub.composer_drafts["th-1"].text, "for th-1");
    assert_eq!(hub.composer_drafts["th-2"].text, "for th-2");
}

#[test]
fn quick_chat_and_main_share_the_newest_new_chat_draft() {
    let mut hub = AppState::default();
    let mut main = AppState::default();
    let mut quick = AppState {
        window_mode: WindowMode::QuickChat,
        ..Default::default()
    };
    window_turn(&mut main, &mut hub, |_| {});
    window_turn(&mut quick, &mut hub, |s| {
        type_in_composer(s, "quick question")
    });
    window_turn(&mut main, &mut hub, |s| {
        assert_eq!(s.composer_key(), "new:oneOff");
        s.persist_state_for_shutdown();
    });
    assert_eq!(
        saved_draft_text(&hub, "new:oneOff").as_deref(),
        Some("quick question")
    );
}

#[test]
fn archived_chat_keeps_its_unsent_draft_across_a_restart_until_deleted() {
    let doc = json!({
        "version": 2,
        "workspaces": [{
            "id": "ws-1",
            "name": "Alpha",
            "path": "/tmp/alpha",
            "workspaceKind": "project",
            "createdAt": "2026-01-01T00:00:00Z",
            "lastOpenedAt": "2026-01-01T00:00:00Z"
        }],
        "threads": [
            {
                "id": "th-1",
                "workspaceId": "ws-1",
                "title": "Existing chat",
                "createdAt": "2026-01-01T00:00:00Z",
                "lastMessageAt": "2026-01-01T00:00:01Z"
            },
            {
                "id": "th-2",
                "workspaceId": "ws-1",
                "title": "Other chat",
                "createdAt": "2026-01-01T00:00:00Z",
                "lastMessageAt": "2026-01-01T00:00:02Z"
            }
        ],
        "activeWorkspaceId": "ws-1",
        "activeThreadId": "th-2",
        "composerDrafts": {
            "thread:th-1": {
                "text": "half-written reply",
                "attachments": [{
                    "filename": "note.txt",
                    "mimeType": "text/plain",
                    "contentBase64": "aGVsbG8="
                }],
                "references": []
            }
        }
    });
    let boot = |doc: &Value| {
        let mut state = AppState::default();
        state.apply_store_event(StoreEvent::NativeReady {
            persisted: Box::new(crate::native::persistence::core_state_from_document(doc)),
            is_packaged: false,
            system_dark: None,
        });
        state
    };
    let save = |state: &mut AppState, doc: Value| {
        state.persist_state_for_shutdown();
        let snapshot = state
            .services
            .emitted_native_commands
            .iter()
            .rev()
            .find_map(|cmd| match cmd {
                NativeCommand::SavePersistedState(snap) => Some(snap.as_ref().clone()),
                _ => None,
            })
            .expect("expected SavePersistedState");
        crate::native::persistence::merge_core_snapshot_into_document(doc, &snapshot)
    };

    // Archive the chat that holds the draft, then quit.
    let mut state = boot(&doc);
    state.dispatch(Action::Chat(ChatAction::ArchiveThread("th-1".to_string())));
    let archived_doc = save(&mut state, doc);
    assert_eq!(
        archived_doc["composerDrafts"]["thread:th-1"]["text"],
        "half-written reply"
    );

    // Relaunch and restore it: the text and attachment are still there.
    let mut state = boot(&archived_doc);
    assert!(state.threads.iter().any(|t| t.id == "th-1" && t.archived));
    state.dispatch(Action::Chat(ChatAction::RestoreThread("th-1".to_string())));
    let draft = state.composer_drafts.get("th-1").expect("restored draft");
    assert_eq!(draft.text, "half-written reply");
    assert_eq!(draft.attachments.len(), 1);

    // Deleting the chat is what discards its draft.
    state.reconcile_deleted_thread("ws-1", "th-1");
    let deleted_doc = save(&mut state, archived_doc);
    assert!(deleted_doc["composerDrafts"].get("thread:th-1").is_none());
}

/// An upgraded profile whose only unfinished prompt is the old app's
/// `creationDrafts.research`, optionally next to native `composerDrafts`.
fn legacy_research_profile(composer_drafts: Option<Value>, research: Value) -> Value {
    let mut doc = json!({
        "version": 2,
        "workspaces": [{
            "id": "ws-1",
            "name": "Alpha",
            "path": "/tmp/alpha",
            "workspaceKind": "project",
            "createdAt": "2026-01-01T00:00:00Z",
            "lastOpenedAt": "2026-01-01T00:00:00Z"
        }],
        "threads": [],
        "activeWorkspaceId": "ws-1",
        "creationDrafts": { "research": research }
    });
    if let Some(drafts) = composer_drafts {
        doc["composerDrafts"] = drafts;
    }
    doc
}

fn legacy_research_value(attachments: Value) -> Value {
    json!({
        "revision": 2,
        "generation": 0,
        "updatedAt": "2026-01-02T00:00:00.000Z",
        "text": "draft from the old app",
        "attachments": attachments,
        "references": [],
        "provider": null,
        "model": null,
        "reasoningEffort": null
    })
}

fn hydrate_from_doc(doc: &Value) -> AppState {
    let mut state = AppState::default();
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(crate::native::persistence::core_state_from_document(doc)),
        is_packaged: false,
        system_dark: None,
    });
    state
}

fn last_saved_snapshot(state: &AppState) -> PersistedDesktopState {
    state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            NativeCommand::SavePersistedState(snap) => Some(snap.as_ref().clone()),
            _ => None,
        })
        .expect("expected SavePersistedState")
}

#[test]
fn session_info_updates_and_saves_titles_without_undoing_a_rename() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Cowork", "/tmp/cowork", 1));
    state.threads.push(ThreadRecord {
        id: "chat".into(),
        workspace_id: "ws-1".into(),
        title: "New session".into(),
        ..Default::default()
    });
    let info = |title: &str, source: &str, timestamp: i64| {
        json!({
            "type": "session_info", "sessionId": "chat", "title": title,
            "titleSource": source, "provider": "codex-cli", "model": "helio-alpha",
            "updatedAt": timestamp
        })
    };
    let method = "cowork/session/info";
    state.apply_ws_notification("ws-1", method, info("Research NVIDIA", "heuristic", 1000));
    assert_eq!(state.threads[0].title, "Research NVIDIA");
    assert_eq!(state.threads[0].model.as_deref(), Some("helio-alpha"));
    let rev = state.threads_rev;
    state.apply_ws_notification("ws-1", method, info("NVIDIA news roundup", "model", 2000));
    assert!(state.threads_rev > rev);
    let saved = last_saved_snapshot(&state);
    assert_eq!(saved.threads[0].title, "NVIDIA news roundup");
    assert_eq!(
        saved.threads[0].title_source,
        Some(ThreadTitleSource::Model)
    );

    state.apply_thread_list_response(
        "ws-1",
        &json!({"threads": [
            {"id":"chat","title":"New session","updatedAt":1000}
        ]}),
    );
    state.apply_thread_snapshot_response(
        "ws-1",
        &json!({
            "coworkSnapshot": info("Research NVIDIA", "heuristic", 3000)
        }),
    );
    state.apply_ws_notification("ws-1", method, info("Old title", "model", 1500));
    state.apply_ws_notification("ws-1", method, info("  ", "model", 3000));
    assert_eq!(state.threads[0].title, "NVIDIA news roundup");

    state.dispatch(Action::Chat(ChatAction::RenameThread {
        thread_id: "chat".into(),
        title: "My notes".into(),
    }));
    // The acknowledgement repeats the optimistic title but advances its timestamp.
    state.apply_ws_notification("ws-1", method, info("My notes", "manual", 3500));
    state.apply_thread_list_response(
        "ws-1",
        &json!({"threads":[
            {"id":"chat", "title":"NVIDIA news roundup", "updatedAt":3200}
        ]}),
    );
    state.apply_ws_notification("ws-1", method, info("Late title", "model", 4000));
    assert_eq!(state.threads[0].title, "My notes");
    assert_eq!(
        last_saved_snapshot(&state).threads[0].title_source,
        Some(ThreadTitleSource::Manual)
    );
    state.apply_ws_notification(
        "ws-1",
        method,
        json!({"event":info("Shared notes", "manual", 5000)}),
    );
    assert_eq!(state.threads[0].title, "Shared notes");
}

#[test]
fn legacy_research_draft_restores_into_landing_composer_once() {
    let legacy_doc = legacy_research_profile(
        None,
        legacy_research_value(json!([{
            "filename": "notes.txt",
            "mimeType": "text/plain",
            "size": 5,
            "contentBase64": "aGVsbG8="
        }])),
    );
    let state = hydrate_from_doc(&legacy_doc);
    assert_eq!(state.composer_key(), "new:project:ws-1");
    assert_eq!(state.composer_edit.text, "draft from the old app");
    let draft = state.composer_drafts.get("new:project:ws-1").unwrap();
    assert_eq!(draft.attachments.len(), 1);
    assert!(
        !state
            .toasts
            .iter()
            .any(|t| t.key == "legacy-draft-attachments")
    );

    // The migration is saved right away and the legacy entry is gone from that save.
    let saved_doc = crate::native::persistence::merge_core_snapshot_into_document(
        legacy_doc,
        &last_saved_snapshot(&state),
    );
    assert!(saved_doc["creationDrafts"].get("research").is_none());
    assert_eq!(
        saved_doc["composerDrafts"]["new:project:ws-1"]["text"],
        json!("draft from the old app")
    );

    // A second launch restores the same single draft and has nothing left to migrate.
    let reloaded_core = crate::native::persistence::core_state_from_document(&saved_doc);
    assert!(reloaded_core.legacy_research_draft.is_none());
    let reloaded = hydrate_from_doc(&saved_doc);
    assert_eq!(reloaded.composer_edit.text, "draft from the old app");
    let new_chat_drafts: Vec<&String> = reloaded
        .composer_drafts
        .keys()
        .filter(|k| k.starts_with("new:"))
        .collect();
    assert_eq!(new_chat_drafts, vec!["new:project:ws-1"]);
    assert_eq!(
        reloaded.composer_drafts.get("new:project:ws-1"),
        Some(draft)
    );
}

#[test]
fn newer_native_new_chat_draft_wins_over_legacy_research_draft() {
    let legacy_doc = legacy_research_profile(
        Some(json!({
            "new:project:ws-1": {
                "text": "typed in the native app",
                "attachments": [],
                "references": []
            }
        })),
        legacy_research_value(json!([{ "filename": "lost.pdf" }])),
    );
    let state = hydrate_from_doc(&legacy_doc);
    assert_eq!(state.composer_edit.text, "typed in the native app");
    assert_eq!(
        state
            .composer_drafts
            .get("new:project:ws-1")
            .map(|d| (d.text.as_str(), d.attachments.len())),
        Some(("typed in the native app", 0))
    );
    // The superseded legacy draft is not announced either.
    assert!(
        !state
            .toasts
            .iter()
            .any(|t| t.key == "legacy-draft-attachments")
    );

    let saved_doc = crate::native::persistence::merge_core_snapshot_into_document(
        legacy_doc,
        &last_saved_snapshot(&state),
    );
    assert!(saved_doc["creationDrafts"].get("research").is_none());
    assert_eq!(
        saved_doc["composerDrafts"]["new:project:ws-1"]["text"],
        json!("typed in the native app")
    );
}

#[test]
fn sent_or_cleared_legacy_research_draft_leaves_nothing_to_resurrect() {
    let legacy_doc = legacy_research_profile(None, legacy_research_value(json!([])));
    let mut state = hydrate_from_doc(&legacy_doc);
    assert_eq!(state.composer_edit.text, "draft from the old app");
    // What a send (or clearing the composer) leaves behind for the landing composer.
    state.composer_drafts.remove("new:project:ws-1");
    state.composer_edit = TextEdit::new("");
    state.persist_state_for_shutdown();

    // Even against the on-disk document that still holds the legacy entry.
    let saved_doc = crate::native::persistence::merge_core_snapshot_into_document(
        legacy_doc,
        &last_saved_snapshot(&state),
    );
    assert!(saved_doc["creationDrafts"].get("research").is_none());
    assert!(saved_doc.get("composerDrafts").is_none());
    let reloaded = hydrate_from_doc(&saved_doc);
    assert!(reloaded.composer_edit.text.is_empty());
    assert!(!reloaded.composer_drafts.contains_key("new:project:ws-1"));
}

#[test]
fn legacy_research_draft_names_attachments_it_could_not_restore() {
    let legacy_doc = legacy_research_profile(
        None,
        legacy_research_value(json!([
            { "filename": "kept.txt", "mimeType": "text/plain", "contentBase64": "aGk=" },
            { "filename": "missing.pdf", "mimeType": "application/pdf", "size": 2048 }
        ])),
    );
    let state = hydrate_from_doc(&legacy_doc);
    assert_eq!(state.composer_edit.text, "draft from the old app");
    assert_eq!(
        state
            .composer_drafts
            .get("new:project:ws-1")
            .map(|d| d.attachments.clone()),
        Some(vec![TurnAttachmentInputPart::InlineFile {
            filename: "kept.txt".to_string(),
            content_base64: "aGk=".to_string(),
            mime_type: "text/plain".to_string(),
        }])
    );
    let toast = state
        .toasts
        .iter()
        .find(|t| t.key == "legacy-draft-attachments")
        .expect("user is told which attachments were left out");
    let description = toast.description.as_deref().unwrap_or_default();
    assert!(description.contains("missing.pdf"), "{description}");
    assert!(!description.contains("kept.txt"), "{description}");
}

#[test]
fn workspace_keyed_new_chat_drafts_do_not_overwrite_each_other_across_switches() {
    let multi_doc = json!({
        "version": 2,
        "workspaces": [
            { "id": "ws-a", "name": "Alpha", "path": "/tmp/alpha", "workspaceKind": "project" },
            { "id": "ws-b", "name": "Beta", "path": "/tmp/beta", "workspaceKind": "project" }
        ],
        "threads": [
            { "id": "th-b", "workspaceId": "ws-b", "title": "Beta chat" }
        ],
        "activeWorkspaceId": "ws-a",
        "activeThreadId": null,
        "composerDrafts": {
            "new:project:ws-a": {
                "text": "draft for alpha",
                "attachments": [
                    { "filename": "alpha.txt", "mimeType": "text/plain", "contentBase64": "QQ==" }
                ],
                "references": []
            },
            "new:project:ws-b": {
                "text": "draft for beta",
                "attachments": [],
                "references": []
            },
            "new:oneOff": {
                "text": "quick chat draft",
                "attachments": [],
                "references": []
            }
        }
    });

    let loaded = crate::native::persistence::core_state_from_document(&multi_doc);
    let mut state = AppState::default();
    state.apply_store_event(StoreEvent::NativeReady {
        persisted: Box::new(loaded),
        is_packaged: false,
        system_dark: None,
    });
    assert_eq!(state.composer_key(), "new:project:ws-a");
    assert_eq!(state.composer_edit.text, "draft for alpha");

    // Opening an existing thread in Beta switches `active_workspace_id` to `ws-b` and
    // persists state — Alpha's draft MUST stay on `new:project:ws-a` and MUST NOT clobber Beta.
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-b".to_string())));
    assert_eq!(state.active_workspace_id.as_deref(), Some("ws-b"));
    state.persist_state_for_shutdown();

    let saved_snapshot = state
        .services
        .emitted_native_commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            NativeCommand::SavePersistedState(snap) => Some(snap.as_ref().clone()),
            _ => None,
        })
        .expect("expected SavePersistedState");
    let saved_doc =
        crate::native::persistence::merge_core_snapshot_into_document(multi_doc, &saved_snapshot);
    assert_eq!(
        saved_doc["composerDrafts"]["new:project:ws-a"]["text"],
        json!("draft for alpha")
    );
    assert_eq!(
        saved_doc["composerDrafts"]["new:project:ws-a"]["attachments"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        saved_doc["composerDrafts"]["new:project:ws-b"]["text"],
        json!("draft for beta")
    );
    assert_eq!(
        saved_doc["composerDrafts"]["new:oneOff"]["text"],
        json!("quick chat draft")
    );

    // Navigating back to landing and switching between Alpha, Beta, and Quick Chat restores
    // each workspace's distinct draft into `composer_edit`.
    state.dispatch(Action::Navigate(NavAction::OpenNewChat {
        workspace_id: Some("ws-b".to_string()),
    }));
    assert_eq!(state.composer_key(), "new:project:ws-b");
    assert_eq!(state.composer_edit.text, "draft for beta");

    state.dispatch(Action::Shell(ShellAction::SelectLandingQuickChat));
    assert_eq!(state.composer_key(), "new:oneOff");
    assert_eq!(state.composer_edit.text, "quick chat draft");

    state.dispatch(Action::Shell(ShellAction::SetLandingWorkspace(Some(
        "ws-a".to_string(),
    ))));
    assert_eq!(state.composer_key(), "new:project:ws-a");
    assert_eq!(state.composer_edit.text, "draft for alpha");
}

#[test]
fn open_agent_viewer_hydrates_subscribes_and_populates_child_feed_without_sidebar_entry() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Alpha", "/tmp/alpha", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);
    state.threads.push(ThreadRecord {
        id: "th-parent".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Parent".to_string(),
        ..ThreadRecord::default()
    });
    state.dispatch(Action::Navigate(NavAction::OpenThread(
        "th-parent".to_string(),
    )));
    state.services.emitted_ws_commands.clear();

    state.dispatch(Action::Chat(ChatAction::OpenAgentViewer {
        agent_id: "agent-child-1".to_string(),
        title: Some("Researcher".to_string()),
    }));

    let hydrate_req_id = state
        .services
        .emitted_ws_commands
        .iter()
        .find_map(|cmd| match cmd {
            WsCommand::SendRequest {
                request_id,
                method,
                params,
                ..
            } if method == "thread/hydrate"
                && params.get("threadId").and_then(Value::as_str) == Some("agent-child-1") =>
            {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("expected thread/hydrate for inspected subagent");

    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: hydrate_req_id,
        method: "thread/hydrate".to_string(),
        result: Ok(json!({
            "thread": { "id": "agent-child-1", "lastEventSeq": 4 },
            "coworkSnapshot": {
                "sessionId": "agent-child-1",
                "sessionKind": "agent",
                "parentSessionId": "th-parent",
                "title": "Researcher",
                "lastEventSeq": 4,
                "sessionUsage": {
                    "totalPromptTokens": 800,
                    "totalCompletionTokens": 200,
                    "estimatedTotalCostUsd": 0.04
                },
                "feed": [
                    {
                        "id": "m-child-1",
                        "kind": "assistant",
                        "content": "Investigated the subagent logs."
                    }
                ]
            }
        })),
    });

    // Subagent must NOT pollute the main sidebar thread list.
    assert!(state.threads.iter().all(|t| t.id != "agent-child-1"));
    // Hydrating the inspected subagent must populate its runtime feed and subscribe via thread/resume.
    let child_rt = state
        .thread_runtime_by_id
        .get("agent-child-1")
        .expect("child runtime");
    assert!(child_rt.hydrated);
    assert_eq!(child_rt.feed.len(), 1);
    // The child keeps its identity, so its usage (already charged to the parent) stays
    // out of the Usage overview's root-session totals.
    assert!(child_rt.child_session);
    assert!(child_rt.usage.is_some());
    let agg = crate::views::settings::usage::aggregate_usage(&state);
    assert!(
        !agg.has_usage,
        "child usage must not be summed into the overview"
    );
    assert!(
        state
            .services
            .emitted_ws_commands
            .iter()
            .any(|cmd| matches!(
                cmd,
                WsCommand::SendRequest { method, params, .. }
                    if method == "thread/resume"
                        && params.get("threadId").and_then(Value::as_str)
                            == Some("agent-child-1")
            )),
        "expected thread/resume subscription for inspected subagent"
    );
}

#[test]
fn changing_model_reconciles_stale_draft_and_thread_reasoning_effort() {
    let mut state = AppState::default();
    let ws = WorkspaceRecord::new("ws-1", "Repo", "/tmp/repo", 1);
    state.workspaces.push(ws);
    state.provider_catalog = vec![
        ProviderSummary {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            configured: true,
            models: vec![
                ProviderModelSummary {
                    id: "gpt-5".to_string(),
                    name: "GPT-5".to_string(),
                    enabled: true,
                    custom: false,
                    supports_reasoning: true,
                    built_in_reasoning: false,
                    reasoning_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                        "xhigh".to_string(),
                    ],
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                },
                ProviderModelSummary {
                    id: "o3".to_string(),
                    name: "o3".to_string(),
                    enabled: true,
                    custom: false,
                    supports_reasoning: true,
                    built_in_reasoning: false,
                    reasoning_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                    ],
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                },
                ProviderModelSummary {
                    id: "gpt-4o".to_string(),
                    name: "GPT-4o".to_string(),
                    enabled: true,
                    custom: false,
                    supports_reasoning: false,
                    built_in_reasoning: false,
                    reasoning_efforts: Vec::new(),
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                },
            ],
            ..ProviderSummary::default()
        },
        ProviderSummary {
            id: "anthropic".to_string(),
            name: "Anthropic".to_string(),
            configured: true,
            models: vec![ProviderModelSummary {
                id: "claude-opus-4-6".to_string(),
                name: "Claude Opus 4.6".to_string(),
                enabled: true,
                custom: false,
                supports_reasoning: true,
                built_in_reasoning: false,
                reasoning_efforts: vec![
                    "low".to_string(),
                    "medium".to_string(),
                    "high".to_string(),
                    "max".to_string(),
                ],
                default_reasoning_effort: None,
                compaction: Default::default(),
            }],
            ..ProviderSummary::default()
        },
    ];

    let th = ThreadRecord {
        id: "th-1".to_string(),
        workspace_id: "ws-1".to_string(),
        title: "Reasoning test".to_string(),
        provider: Some("openai".to_string()),
        model: Some("gpt-5".to_string()),
        ..ThreadRecord::default()
    };
    state.threads.push(th);
    state.active_workspace_id = Some("ws-1".to_string());
    state.dispatch(Action::Navigate(NavAction::OpenThread("th-1".to_string())));

    // Select High on gpt-5 (both composer draft and thread record).
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftEffort {
        key: "th-1".to_string(),
        effort: Some(ReasoningEffortValue::High),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadReasoningEffort {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        effort: ReasoningEffortValue::High,
    }));

    // Switching to another same-provider model that supports High preserves it.
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftModel {
        key: "th-1".to_string(),
        provider: "openai".to_string(),
        model: "o3".to_string(),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadModel {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        model: "o3".to_string(),
        rollback: None,
    }));
    assert_eq!(state.threads[0].reasoning_effort.as_deref(), Some("high"));
    assert_eq!(
        state
            .composer_drafts
            .get("th-1")
            .and_then(|d| d.reasoning_effort),
        Some(ReasoningEffortValue::High)
    );

    // Switching to a non-reasoning model clears both draft and thread reasoning effort,
    // so switching back does not resurrect the stale High selection.
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftModel {
        key: "th-1".to_string(),
        provider: "openai".to_string(),
        model: "gpt-4o".to_string(),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadModel {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        model: "gpt-4o".to_string(),
        rollback: None,
    }));
    assert_eq!(state.threads[0].reasoning_effort, None);
    assert_eq!(
        state
            .composer_drafts
            .get("th-1")
            .and_then(|d| d.reasoning_effort),
        None
    );

    state.dispatch(Action::Chat(ChatAction::SetComposerDraftModel {
        key: "th-1".to_string(),
        provider: "openai".to_string(),
        model: "gpt-5".to_string(),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadModel {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        model: "gpt-5".to_string(),
        rollback: None,
    }));
    assert_eq!(state.threads[0].reasoning_effort, None);
    assert_eq!(
        state
            .composer_drafts
            .get("th-1")
            .and_then(|d| d.reasoning_effort),
        None
    );

    // Switching across providers clears provider-scoped effort even if both support High.
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftEffort {
        key: "th-1".to_string(),
        effort: Some(ReasoningEffortValue::High),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadReasoningEffort {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        effort: ReasoningEffortValue::High,
    }));
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftModel {
        key: "th-1".to_string(),
        provider: "anthropic".to_string(),
        model: "claude-opus-4-6".to_string(),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadModel {
        thread_id: "th-1".to_string(),
        provider: "anthropic".to_string(),
        model: "claude-opus-4-6".to_string(),
        rollback: None,
    }));
    assert_eq!(state.threads[0].reasoning_effort, None);
    assert_eq!(
        state
            .composer_drafts
            .get("th-1")
            .and_then(|d| d.reasoning_effort),
        None
    );

    // Server-side `config_updated` switching to a non-reasoning model also clears stale effort.
    state.dispatch(Action::Chat(ChatAction::SetThreadModel {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        model: "gpt-5".to_string(),
        rollback: None,
    }));
    state.dispatch(Action::Chat(ChatAction::SetComposerDraftEffort {
        key: "th-1".to_string(),
        effort: Some(ReasoningEffortValue::Xhigh),
    }));
    state.dispatch(Action::Chat(ChatAction::SetThreadReasoningEffort {
        thread_id: "th-1".to_string(),
        provider: "openai".to_string(),
        effort: ReasoningEffortValue::Xhigh,
    }));
    state.apply_session_config_event(
        "ws-1",
        &json!({
            "type": "config_updated",
            "sessionId": "th-1",
            "config": {
                "provider": "openai",
                "model": "o3"
            }
        }),
    );
    // `o3` does not support `xhigh`, so both thread and draft effort must be cleared.
    assert_eq!(state.threads[0].reasoning_effort, None);
    assert_eq!(
        state
            .composer_drafts
            .get("th-1")
            .and_then(|d| d.reasoning_effort),
        None
    );
}

#[test]
fn parse_provider_model_summary_parses_and_filters_default_reasoning_effort() {
    let model = parse_provider_model_summary(&json!({
        "id": "gemini-4-example-b-eap",
        "displayName": "Gemini 4 Example B EAP",
        "reasoning": {
            "defaultEffort": " high ",
            "availableEfforts": ["low", "medium", "high", "xhigh"]
        }
    }))
    .expect("model parsed");
    assert_eq!(model.default_reasoning_effort.as_deref(), Some("high"));

    let dropped_dynamic = parse_provider_model_summary(&json!({
        "id": "gemini-4-neon",
        "reasoning": {
            "defaultEffort": "dynamic",
            "availableEfforts": ["low", "medium", "high", "xhigh"]
        }
    }))
    .expect("model parsed");
    assert_eq!(dropped_dynamic.default_reasoning_effort, None);

    let top_level_override = parse_provider_model_summary(&json!({
        "id": "gemini-3.1-flash-lite",
        "defaultReasoningEffort": "minimal",
        "reasoningEfforts": ["minimal", "low", "medium", "high"]
    }))
    .expect("model parsed");
    assert_eq!(
        top_level_override.default_reasoning_effort.as_deref(),
        Some("minimal")
    );
}

#[test]
fn apply_provider_catalog_event_reconciles_stale_efforts_and_preserves_valid_or_unknown() {
    let mut state = AppState {
        threads: vec![
            ThreadRecord {
                id: "th-dynamic".to_string(),
                workspace_id: "ws-1".to_string(),
                provider: Some("google".to_string()),
                model: Some("gemini-4-example-b-eap".to_string()),
                reasoning_effort: Some("dynamic".to_string()),
                ..ThreadRecord::default()
            },
            ThreadRecord {
                id: "th-probed-out".to_string(),
                workspace_id: "ws-1".to_string(),
                provider: Some("google".to_string()),
                model: Some("gemini-4-argon".to_string()),
                reasoning_effort: Some("xhigh".to_string()),
                ..ThreadRecord::default()
            },
            ThreadRecord {
                id: "th-valid".to_string(),
                workspace_id: "ws-1".to_string(),
                provider: Some("google".to_string()),
                model: Some("gemini-4-example-b-eap".to_string()),
                reasoning_effort: Some("xhigh".to_string()),
                ..ThreadRecord::default()
            },
            ThreadRecord {
                id: "th-no-reasoning".to_string(),
                workspace_id: "ws-1".to_string(),
                provider: Some("google".to_string()),
                model: Some("gemini-2.5-pro".to_string()),
                reasoning_effort: Some("high".to_string()),
                ..ThreadRecord::default()
            },
            ThreadRecord {
                id: "th-unknown-model".to_string(),
                workspace_id: "ws-1".to_string(),
                provider: Some("google".to_string()),
                model: Some("custom-unlisted-gemini".to_string()),
                reasoning_effort: Some("dynamic".to_string()),
                ..ThreadRecord::default()
            },
            ThreadRecord {
                id: "th-unknown-provider".to_string(),
                workspace_id: "ws-1".to_string(),
                provider: Some("offline-provider".to_string()),
                model: Some("offline-model".to_string()),
                reasoning_effort: Some("high".to_string()),
                ..ThreadRecord::default()
            },
        ],
        ..AppState::default()
    };
    state.composer_drafts.insert(
        "th-dynamic".to_string(),
        ComposerDraft {
            provider: Some("google".to_string()),
            model: Some("gemini-4-example-b-eap".to_string()),
            reasoning_effort: Some(ReasoningEffortValue::Dynamic),
            ..ComposerDraft::default()
        },
    );
    state.composer_drafts.insert(
        "th-probed-out".to_string(),
        ComposerDraft {
            reasoning_effort: Some(ReasoningEffortValue::Xhigh),
            ..ComposerDraft::default()
        },
    );
    state.composer_drafts.insert(
        "th-valid".to_string(),
        ComposerDraft {
            provider: Some("google".to_string()),
            model: Some("gemini-4-example-b-eap".to_string()),
            reasoning_effort: Some(ReasoningEffortValue::Xhigh),
            ..ComposerDraft::default()
        },
    );
    state.composer_drafts.insert(
        "th-unknown-model".to_string(),
        ComposerDraft {
            provider: Some("google".to_string()),
            model: Some("custom-unlisted-gemini".to_string()),
            reasoning_effort: Some(ReasoningEffortValue::Dynamic),
            ..ComposerDraft::default()
        },
    );

    let rev_before = state.provider_catalog_rev;
    let threads_rev_before = state.threads_rev;
    state.apply_provider_catalog_event(&json!({
        "type": "provider_catalog",
        "connected": ["google"],
        "all": [{
            "id": "google",
            "name": "Google",
            "models": [
                {
                    "id": "gemini-4-example-b-eap",
                    "displayName": "Gemini 4 Example B EAP",
                    "reasoning": {
                        "defaultEffort": "high",
                        "availableEfforts": ["low", "medium", "high", "xhigh"]
                    }
                },
                {
                    "id": "gemini-4-argon",
                    "displayName": "Gemini 4 Argon",
                    "reasoning": {
                        "defaultEffort": "medium",
                        "availableEfforts": ["low", "medium", "high"]
                    }
                },
                {
                    "id": "gemini-2.5-pro",
                    "displayName": "Gemini 2.5 Pro",
                    "supportsReasoning": false
                }
            ]
        }]
    }));

    assert!(state.provider_catalog_rev > rev_before);
    assert!(state.threads_rev > threads_rev_before);
    assert_eq!(state.threads[0].reasoning_effort, None);
    assert_eq!(state.threads[1].reasoning_effort, None);
    assert_eq!(state.threads[2].reasoning_effort.as_deref(), Some("xhigh"));
    assert_eq!(state.threads[3].reasoning_effort, None);
    assert_eq!(
        state.threads[4].reasoning_effort.as_deref(),
        Some("dynamic")
    );
    assert_eq!(state.threads[5].reasoning_effort.as_deref(), Some("high"));

    assert_eq!(
        state
            .composer_drafts
            .get("th-dynamic")
            .and_then(|d| d.reasoning_effort),
        None
    );
    assert_eq!(
        state
            .composer_drafts
            .get("th-probed-out")
            .and_then(|d| d.reasoning_effort),
        None
    );
    assert_eq!(
        state
            .composer_drafts
            .get("th-valid")
            .and_then(|d| d.reasoning_effort),
        Some(ReasoningEffortValue::Xhigh)
    );
    assert_eq!(
        state
            .composer_drafts
            .get("th-unknown-model")
            .and_then(|d| d.reasoning_effort),
        Some(ReasoningEffortValue::Dynamic)
    );
}

#[test]
fn subagent_lifecycle_notifications_and_snapshots_reconcile_runtime_agents() {
    use crate::views::chat::model::count_active_child_agents;

    let mut state = AppState::default();
    let ws_id = "ws-1";
    let parent_id = "th-parent";
    state
        .workspaces
        .push(WorkspaceRecord::new(ws_id, "Demo", "/tmp/demo", 1));

    let spawned_summary = json!({
        "agentId": "child-1",
        "parentSessionId": parent_id,
        "role": "researcher",
        "mode": "read_only",
        "depth": 1,
        "nickname": "Scout",
        "effectiveModel": "openai:gpt-5",
        "title": "Investigate parser",
        "provider": "openai",
        "createdAt": "2026-11-21T08:00:00Z",
        "updatedAt": "2026-11-21T08:00:01Z",
        "lifecycleState": "active",
        "executionState": "running",
        "busy": true,
        "sessionUsage": {
            "totalPromptTokens": 1200,
            "totalCompletionTokens": 300,
            "estimatedTotalCostUsd": 0.02
        }
    });

    // 1. cowork/session/agentSpawned populates active subagent.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: ws_id.to_string(),
        method: "cowork/session/agentSpawned".to_string(),
        params: json!({
            "type": "agent_spawned",
            "sessionId": parent_id,
            "agent": spawned_summary
        }),
    });
    let rt = state
        .thread_runtime_by_id
        .get(parent_id)
        .expect("parent runtime should exist");
    assert_eq!(rt.agents.len(), 1);
    assert_eq!(rt.agents[0].agent_id, "child-1");
    assert_eq!(rt.agents[0].name, "Scout");
    assert_eq!(rt.agents[0].title.as_deref(), Some("Investigate parser"));
    assert_eq!(rt.agents[0].role.as_deref(), Some("researcher"));
    assert_eq!(rt.agents[0].depth, 1);
    assert_eq!(rt.agents[0].status, "running");
    assert_eq!(rt.agents[0].model.as_deref(), Some("openai:gpt-5"));
    assert_eq!(
        rt.agents[0].usage_label.as_deref(),
        Some("1.5k tok · $0.02")
    );
    assert!(rt.agents[0].completed_at.is_none());
    assert_eq!(count_active_child_agents(&rt.agents), 1);

    // 2. cowork/session/agentStatus -> completed clears active count.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: ws_id.to_string(),
        method: "cowork/session/agentStatus".to_string(),
        params: json!({
            "type": "agent_status",
            "sessionId": parent_id,
            "agent": {
                "agentId": "child-1",
                "parentSessionId": parent_id,
                "role": "researcher",
                "mode": "read_only",
                "depth": 1,
                "nickname": "Scout",
                "effectiveModel": "openai:gpt-5",
                "title": "Investigate parser",
                "provider": "openai",
                "createdAt": "2026-11-21T08:00:00Z",
                "updatedAt": "2026-11-21T08:00:10Z",
                "lifecycleState": "active",
                "executionState": "completed",
                "busy": false
            }
        }),
    });
    let rt = state.thread_runtime_by_id.get(parent_id).unwrap();
    assert_eq!(rt.agents[0].status, "completed");
    assert!(rt.agents[0].completed_at.is_some());
    assert_eq!(count_active_child_agents(&rt.agents), 0);

    // 3. cowork/session/agentStatus -> running again clears completed_at.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: ws_id.to_string(),
        method: "cowork/session/agentStatus".to_string(),
        params: json!({
            "type": "agent_status",
            "sessionId": parent_id,
            "agent": {
                "agentId": "child-1",
                "parentSessionId": parent_id,
                "role": "researcher",
                "mode": "read_only",
                "depth": 1,
                "nickname": "Scout",
                "effectiveModel": "openai:gpt-5",
                "title": "Investigate parser",
                "provider": "openai",
                "createdAt": "2026-11-21T08:00:00Z",
                "updatedAt": "2026-11-21T08:00:20Z",
                "lifecycleState": "active",
                "executionState": "running",
                "busy": true
            }
        }),
    });
    let rt = state.thread_runtime_by_id.get(parent_id).unwrap();
    assert_eq!(rt.agents[0].status, "running");
    assert!(rt.agents[0].completed_at.is_none());
    assert_eq!(count_active_child_agents(&rt.agents), 1);

    // 4. cowork/session/agentStatus -> errored maps to failed and is inactive.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: ws_id.to_string(),
        method: "cowork/session/agentStatus".to_string(),
        params: json!({
            "type": "agent_status",
            "sessionId": parent_id,
            "agent": {
                "agentId": "child-1",
                "parentSessionId": parent_id,
                "role": "researcher",
                "mode": "read_only",
                "depth": 1,
                "nickname": "Scout",
                "effectiveModel": "openai:gpt-5",
                "title": "Investigate parser",
                "provider": "openai",
                "createdAt": "2026-11-21T08:00:00Z",
                "updatedAt": "2026-11-21T08:00:25Z",
                "lifecycleState": "active",
                "executionState": "errored",
                "busy": false
            }
        }),
    });
    let rt = state.thread_runtime_by_id.get(parent_id).unwrap();
    assert_eq!(rt.agents[0].status, "failed");
    assert_eq!(count_active_child_agents(&rt.agents), 0);

    // 5. cowork/session/agentList reconciles full list and handles lifecycleState=closed.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: ws_id.to_string(),
        method: "cowork/session/agentList".to_string(),
        params: json!({
            "type": "agent_list",
            "sessionId": parent_id,
            "agents": [
                {
                    "agentId": "child-1",
                    "parentSessionId": parent_id,
                    "role": "researcher",
                    "mode": "read_only",
                    "depth": 1,
                    "nickname": "Scout",
                    "effectiveModel": "openai:gpt-5",
                    "title": "Investigate parser",
                    "provider": "openai",
                    "createdAt": "2026-11-21T08:00:00Z",
                    "updatedAt": "2026-11-21T08:00:30Z",
                    "lifecycleState": "closed",
                    "executionState": "closed",
                    "busy": false
                },
                {
                    "agentId": "child-2",
                    "parentSessionId": parent_id,
                    "role": "coder",
                    "mode": "workspace_write",
                    "depth": 1,
                    "effectiveModel": "anthropic:claude-sonnet-4-6",
                    "title": "Patch composer",
                    "provider": "anthropic",
                    "createdAt": "2026-11-21T08:00:31Z",
                    "updatedAt": "2026-11-21T08:00:31Z",
                    "lifecycleState": "active",
                    "executionState": "running",
                    "busy": true
                }
            ]
        }),
    });
    let rt = state.thread_runtime_by_id.get(parent_id).unwrap();
    assert_eq!(rt.agents.len(), 2);
    assert_eq!(rt.agents[0].status, "closed");
    assert_eq!(rt.agents[1].agent_id, "child-2");
    assert_eq!(rt.agents[1].name, "Patch composer");
    assert_eq!(rt.agents[1].status, "running");
    assert_eq!(count_active_child_agents(&rt.agents), 1);

    // 6. cowork/session/agentWaitResult updates waited subset without dropping siblings.
    state.apply_store_event(StoreEvent::WsNotification {
        workspace_id: ws_id.to_string(),
        method: "cowork/session/agentWaitResult".to_string(),
        params: json!({
            "type": "agent_wait_result",
            "sessionId": parent_id,
            "agents": [{
                "agentId": "child-2",
                "parentSessionId": parent_id,
                "role": "coder",
                "mode": "workspace_write",
                "depth": 1,
                "effectiveModel": "anthropic:claude-sonnet-4-6",
                "title": "Patch composer",
                "provider": "anthropic",
                "createdAt": "2026-11-21T08:00:31Z",
                "updatedAt": "2026-11-21T08:00:40Z",
                "lifecycleState": "active",
                "executionState": "completed",
                "busy": false
            }]
        }),
    });
    let rt = state.thread_runtime_by_id.get(parent_id).unwrap();
    assert_eq!(rt.agents.len(), 2);
    assert_eq!(rt.agents[1].status, "completed");
    assert_eq!(count_active_child_agents(&rt.agents), 0);

    // 7. Snapshot hydration (`coworkSnapshot.agents`) parses wire PersistentAgentSummary entries.
    state.apply_thread_snapshot_response(
        ws_id,
        &json!({
            "coworkSnapshot": {
                "sessionId": "th-reloaded",
                "lastEventSeq": 12,
                "agents": [{
                    "agentId": "child-snap",
                    "parentSessionId": "th-reloaded",
                    "role": "reviewer",
                    "mode": "read_only",
                    "depth": 1,
                    "nickname": "Auditor",
                    "effectiveModel": "openai:gpt-5",
                    "title": "Audit changes",
                    "provider": "openai",
                    "createdAt": "2026-11-21T08:01:00Z",
                    "updatedAt": "2026-11-21T08:01:05Z",
                    "lifecycleState": "active",
                    "executionState": "running",
                    "busy": true
                }]
            }
        }),
    );
    let reloaded = state
        .thread_runtime_by_id
        .get("th-reloaded")
        .expect("reloaded runtime should exist");
    assert_eq!(reloaded.agents.len(), 1);
    assert_eq!(reloaded.agents[0].agent_id, "child-snap");
    assert_eq!(reloaded.agents[0].name, "Auditor");
    assert_eq!(reloaded.agents[0].status, "running");
    assert_eq!(count_active_child_agents(&reloaded.agents), 1);
}

#[test]
fn reset_overflow_default_keeps_inherited_value_out_of_persisted_defaults() {
    use crate::views::settings::developer::resolve_workspace_overflow_config;

    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));
    state.active_workspace_id = Some("ws-1".to_string());
    state
        .workspace_socket_by_id
        .insert("ws-1".to_string(), WsConnectionState::Connected);

    // Set explicit override first.
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({ "defaultToolOutputOverflowChars": 32768 }),
    }));
    assert_eq!(
        state.workspaces[0].defaults["defaultToolOutputOverflowChars"],
        json!(32768)
    );

    // Reset to default.
    state.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: "ws-1".to_string(),
        defaults: json!({ "clearDefaultToolOutputOverflowChars": true }),
    }));
    let rpc_id = state
        .services
        .emitted_ws_commands
        .iter()
        .rev()
        .find_map(|c| match c {
            WsCommand::SendRequest {
                request_id, method, ..
            } if method == "cowork/session/defaults/apply" => Some(*request_id),
            _ => None,
        })
        .expect("expected defaults/apply RPC");

    // Server responds with effective inherited `toolOutputOverflowChars` and omits
    // `defaultToolOutputOverflowChars` (no project override).
    state.apply_store_event(StoreEvent::WsResponse {
        workspace_id: "ws-1".to_string(),
        request_id: rpc_id,
        method: "cowork/session/defaults/apply".to_string(),
        result: Ok(json!({
            "event": {
                "type": "session_config",
                "config": {
                    "toolOutputOverflowChars": 65536
                }
            }
        })),
    });
    assert!(
        state.workspaces[0]
            .defaults
            .get("defaultToolOutputOverflowChars")
            .is_none(),
        "inherited effective overflow must not be written back as a persisted override"
    );
    assert!(
        state.workspaces[0]
            .defaults
            .get("toolOutputOverflowChars")
            .is_none()
    );
    let (enabled, uses_inherited, inherited_is_null, threshold) = resolve_workspace_overflow_config(
        Some(&state.workspaces[0]),
        state.workspace_runtime_by_id.get("ws-1"),
    );
    assert!(enabled);
    assert!(uses_inherited);
    assert!(!inherited_is_null);
    assert_eq!(threshold, 65536);

    // An explicit `null` override from the server IS preserved.
    state.apply_session_config_event(
        "ws-1",
        &json!({
            "type": "session_config",
            "config": {
                "toolOutputOverflowChars": Value::Null,
                "defaultToolOutputOverflowChars": Value::Null
            }
        }),
    );
    assert_eq!(
        state.workspaces[0]
            .defaults
            .get("defaultToolOutputOverflowChars"),
        Some(&Value::Null)
    );
    // A subsequent authoritative snapshot omitting `defaultToolOutputOverflowChars` clears it.
    state.apply_session_config_event(
        "ws-1",
        &json!({
            "type": "session_config",
            "config": {
                "toolOutputOverflowChars": 65536
            }
        }),
    );
    assert!(
        state.workspaces[0]
            .defaults
            .get("defaultToolOutputOverflowChars")
            .is_none()
    );
}

#[test]
fn missing_file_preview_reports_the_read_failure() {
    let mut state = AppState {
        active_file_preview_request_id: Some("preview-1".into()),
        ..Default::default()
    };
    state.apply_store_event(StoreEvent::FilePreviewLoaded {
        workspace_id: "workspace".into(),
        request_id: "preview-1".into(),
        path: "missing.txt".into(),
        result: Err("missing.txt does not exist".into()),
    });
    assert!(state.active_file_preview.is_none());
    assert_eq!(
        state.toasts.last().and_then(|t| t.description.as_deref()),
        Some("missing.txt does not exist")
    );
}

#[test]
fn stale_file_preview_results_are_ignored_on_switch_and_close() {
    let mut state = AppState::default();
    state
        .workspaces
        .push(WorkspaceRecord::new("ws-1", "Demo", "/tmp/demo", 1));

    let next_preview_req = |state: &AppState| {
        state
            .services
            .emitted_native_commands
            .iter()
            .rev()
            .find_map(|c| match c {
                NativeCommand::ReadFilePreview { request_id, .. } => Some(request_id.clone()),
                _ => None,
            })
            .expect("expected ReadFilePreview command")
    };

    // Open binary/image preview A, then immediately switch to B before A completes.
    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: "ws-1".to_string(),
        path: "/tmp/demo/a.png".to_string(),
    }));
    let req_a = next_preview_req(&state);

    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: "ws-1".to_string(),
        path: "/tmp/demo/b.png".to_string(),
    }));
    let req_b = next_preview_req(&state);
    assert_ne!(req_a, req_b);

    let make_preview = |path: &str, title: &str| FilePreviewState {
        workspace_id: "ws-1".to_string(),
        path: path.to_string(),
        title: title.to_string(),
        content: None,
        is_binary: true,
        is_markdown: false,
        truncated: false,
        error: None,
        spreadsheet: None,
        image: None,
        presentation: None,
    };

    // Late result for A must be ignored.
    state.apply_store_event(StoreEvent::FilePreviewLoaded {
        request_id: req_a,
        workspace_id: "ws-1".to_string(),
        path: "/tmp/demo/a.png".to_string(),
        result: Ok(make_preview("/tmp/demo/a.png", "a.png")),
    });
    assert!(state.active_file_preview.is_none());

    // Current result for B is installed.
    state.apply_store_event(StoreEvent::FilePreviewLoaded {
        request_id: req_b,
        workspace_id: "ws-1".to_string(),
        path: "/tmp/demo/b.png".to_string(),
        result: Ok(make_preview("/tmp/demo/b.png", "b.png")),
    });
    assert_eq!(
        state.active_file_preview.as_ref().map(|p| p.path.as_str()),
        Some("/tmp/demo/b.png")
    );

    // Closing preview while C is pending invalidates C so it cannot reopen the pane.
    state.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: "ws-1".to_string(),
        path: "/tmp/demo/c.png".to_string(),
    }));
    let req_c = next_preview_req(&state);
    state.dispatch(Action::Shell(ShellAction::CloseFilePreview));
    state.apply_store_event(StoreEvent::FilePreviewLoaded {
        request_id: req_c,
        workspace_id: "ws-1".to_string(),
        path: "/tmp/demo/c.png".to_string(),
        result: Ok(make_preview("/tmp/demo/c.png", "c.png")),
    });
    assert!(state.active_file_preview.is_none());
}
