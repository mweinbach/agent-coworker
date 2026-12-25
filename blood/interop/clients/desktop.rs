//! Headless driver for the shipping desktop library. No Rune app or native worker starts.
use cowork_desktop::{
    actions::{Action, ChatAction, SettingsAction, StoreEvent},
    native::server_manager::{ServerManager, ServerManagerRuntime, StartWorkspaceServerOptions},
    state::{AppState, ChatInteraction, FeedItem, WorkspaceRecord},
    ws::{WsCommand, WsConnectionState, spawn_ws_manager},
};
use cowork_protocol::ServerRequestReceiptResponse;
use serde_json::json;
use std::{env, path::PathBuf, sync::Arc, time::Duration};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(12);

// Drive the same store as the window. Its ws worker runs normally, without a UI waker.
async fn pump(app: &mut AppState) -> String {
    let event = timeout(WAIT, app.services.event_rx.recv())
        .await
        .expect("desktop timed out waiting for server event")
        .unwrap();
    let label = match &event {
        StoreEvent::WsInvalidMessage { .. } => panic!("desktop rejected a server frame"),
        StoreEvent::WsStateChanged {
            state:
                WsConnectionState::Failed { .. }
                | WsConnectionState::Exhausted { .. }
                | WsConnectionState::Reconnecting { .. },
            ..
        } => panic!("desktop transport failed"),
        StoreEvent::WsInitialized { .. } => "initialized".into(),
        StoreEvent::WsResponse { method, result, .. } => {
            if let Err(err) = result {
                panic!("{method} failed ({}): {}", err.code, err.message);
            }
            method.clone()
        }
        StoreEvent::WsNotification { method, .. }
        | StoreEvent::WsDeltaBatch { method, .. }
        | StoreEvent::WsServerRequest { method, .. } => method.clone(),
        StoreEvent::WsServerResponseResult { ok, .. } => {
            assert!(*ok, "desktop could not answer approval");
            String::new()
        }
        StoreEvent::ServerExited { .. } => panic!("sidecar exited unexpectedly"),
        _ => String::new(),
    };
    app.apply_store_event(event);
    label
}

async fn until(app: &mut AppState, method: &str) {
    timeout(WAIT, async { while pump(app).await != method {} })
        .await
        .unwrap_or_else(|_| panic!("missing desktop {method}"));
}

async fn settle(app: &mut AppState) {
    timeout(WAIT, async {
        while !app.pending_rpc_meta.is_empty() {
            pump(app).await;
        }
    })
    .await
    .expect("desktop bootstrap did not settle");
}

async fn desktop(manager: &ServerManager, mobile: bool, app: &mut AppState) {
    let workspace = env::current_dir().unwrap().join("workspace");
    // The server synthesizes an id from the canonical path when there is no persisted desktop.
    // This is the same FNV-1a over UTF-16 that http_desktop::build_workspace_summaries uses.
    let hash = workspace
        .to_str()
        .unwrap()
        .encode_utf16()
        .fold(0x811c9dc5u32, |n, c| {
            (n ^ u32::from(c)).wrapping_mul(0x01000193)
        });
    let ws = format!("server-{hash:08x}");
    let ws = ws.as_str();
    app.workspaces.push(WorkspaceRecord::new(
        ws,
        "Interop",
        workspace.to_str().unwrap(),
        1,
    ));
    app.active_workspace_id = Some(ws.into());
    app.landing_workspace_id = Some(ws.into());
    app.services.ws_tx = Some(spawn_ws_manager(app.services.event_tx.clone(), None));

    let started = manager
        .start_workspace_server(StartWorkspaceServerOptions {
            workspace_id: ws.into(),
            workspace_path: workspace.clone(),
            yolo: false,
            force_restart: false,
            mobile_h3: Some(mobile),
            rotate_mobile_h3_tls: false,
            feature_flags: Default::default(),
            privacy_telemetry: None,
        })
        .await
        .unwrap_or_else(|_| panic!("desktop could not launch sidecar"));
    assert!(started.ws_url.starts_with("ws://127.0.0.1:"));
    assert!(
        manager
            .get_workspace_server_status(ws)
            .await
            .unwrap()
            .running
    );
    until(app, "initialized").await;
    assert!(app.workspace_runtime_by_id[ws].capabilities.is_some());
    until(app, "thread/list").await;
    settle(app).await;
    let ws_state = &app.workspace_runtime_by_id[ws];
    assert!(
        ws_state.last_error.is_none(),
        "desktop recorded a bootstrap error"
    );
    assert!(
        ws_state.mcp_servers_loaded && ws_state.plugins_loaded && ws_state.skills_loaded,
        "desktop did not reduce the extension catalogs"
    );
    assert!(
        ws_state.memories_loaded
            && ws_state.advanced_memories_loaded
            && ws_state.agent_profiles_loaded,
        "desktop did not reduce the memory or agent catalogs"
    );
    eprintln!("PASS desktop launch, health, initialize and store bootstrap");

    app.dispatch(Action::Settings(SettingsAction::UpdateWorkspaceDefaults {
        workspace_id: ws.into(),
        defaults: json!({"defaultBackupsEnabled": true}),
    }));
    until(app, "cowork/session/defaults/apply").await;
    assert!(app.workspaces[0].default_backups_enabled);
    eprintln!("PASS desktop workspace settings");

    app.dispatch(Action::Chat(ChatAction::CreateThread {
        workspace_id: ws.into(),
        title: None,
    }));
    until(app, "thread/start").await;
    let id = app
        .threads
        .first()
        .expect("missing desktop chat")
        .id
        .clone();
    let send = |text: &str| {
        Action::Chat(ChatAction::SendMessage {
            thread_id: Some(id.clone()),
            text: text.into(),
            busy_policy: Default::default(),
            attachments: vec![],
            references: vec![],
        })
    };
    app.dispatch(send("Write desktop.txt"));
    until(app, "turn/started").await;
    // Steer while the write still needs an answer, so the second message cannot race completion.
    app.dispatch(send("Include the original proof"));
    until(app, "turn/steer").await;
    if app.thread_runtime_by_id[&id]
        .pending_interactions
        .is_empty()
    {
        until(app, "item/commandExecution/requestApproval").await;
    }
    let rt = &app.thread_runtime_by_id[&id];
    let [
        ChatInteraction::FileChangeApproval {
            request_id,
            path: Some(command),
            ..
        },
    ] = rt.pending_interactions.as_slice()
    else {
        panic!("desktop did not reduce the approval")
    };
    let target = workspace.join("desktop.txt");
    assert!(
        command == target.to_str().unwrap()
            || command == &format!("apply_patch {}", target.display())
    );
    assert!(!target.exists());
    app.dispatch(Action::Chat(ChatAction::ResolveServerRequest {
        workspace_id: ws.into(),
        thread_id: id.clone(),
        id: request_id.clone(),
        response: ServerRequestReceiptResponse::Approval { approved: true },
    }));
    until(app, "serverRequest/resolved").await;
    until(app, "item/agentMessage/delta").await;
    assert!(
        app.thread_runtime_by_id[&id].streaming,
        "desktop never showed a live answer"
    );
    until(app, "turn/completed").await;
    assert_eq!(
        std::fs::read_to_string(&target).as_deref().ok(),
        Some("desktop proof"),
        "desktop approval did not authorize the requested write"
    );
    let rt = &app.thread_runtime_by_id[&id];
    assert!(rt.pending_interactions.is_empty());
    assert!(!rt.streaming);
    for expected in ["Include the original proof", "desktop complete"] {
        assert!(rt.feed.iter().any(|entry| {
            matches!(entry, FeedItem::Message { content, streaming: false, .. } if content == expected)
        }),"desktop transcript missing {expected}");
    }
    eprintln!("PASS desktop turn, steer, approval, file and transcript");

    // The desktop reconnect path should subscribe to the selected thread again by itself.
    app.send_ws(WsCommand::ConnectWorkspace {
        workspace_id: ws.into(),
        ws_url: started.ws_url,
        browser_access_token: started.browser_access_token,
    });
    until(app, "initialized").await;
    until(app, "thread/resume").await;
    settle(app).await;
    assert!(app.threads.iter().any(|t| t.id == id));
    assert!(app.workspace_runtime_by_id[ws].last_error.is_none());
    assert!(app.thread_runtime_by_id[&id].hydrated);
    app.dispatch(Action::Chat(ChatAction::ForkThread {
        thread_id: id.clone(),
        turn_id: None,
    }));
    until(app, "thread/fork").await;
    let fork = app
        .active_thread()
        .expect("desktop did not select the fork")
        .id
        .clone();
    assert_ne!(fork, id);
    until(app, "thread/hydrate").await;
    settle(app).await;
    assert!(app.thread_runtime_by_id[&fork].hydrated);
    eprintln!("PASS desktop reconnect, resume, fork and hydrate");

    if mobile {
        let h3 = started.mobile_h3.expect("missing mobile listener");
        // The QR and ephemeral test identifiers stay on the anonymous parent pipe.
        println!("{}", json!({"ticket":h3["ticket"],"threadId":id}));
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        assert!(line.trim() == "grant", "mobile stopped before grant");
        let devices = manager
            .refresh_mobile_h3_trusted_devices(ws)
            .await
            .unwrap()
            .unwrap();
        let phones = devices["trustedDevices"].as_array().unwrap();
        assert_eq!(phones.len(), 1);
        let phone = phones[0]["deviceId"].as_str().unwrap();
        let grants = json!({
            "conversations":true, "turns":true, "workspaceSettings":true, "serverRequests":true,
        });
        manager
            .update_mobile_h3_trusted_device_permissions(ws, phone, grants)
            .await
            .unwrap();
        println!("granted");
        line.clear();
        std::io::stdin().read_line(&mut line).unwrap();
        assert!(line.trim() == "revoke", "mobile stopped before revocation");
        manager
            .forget_mobile_h3_trusted_device(ws, phone)
            .await
            .unwrap();
        let refreshed = manager
            .refresh_mobile_h3_trusted_devices(ws)
            .await
            .unwrap()
            .unwrap();
        assert!(refreshed["trustedDevices"].as_array().unwrap().is_empty());
        println!("revoked");
        // Keep the listener running until the phone observes the revoked session.
        line.clear();
        assert_eq!(
            std::io::stdin().read_line(&mut line).unwrap(),
            0,
            "expected EOF from fixture"
        );
    }
    app.send_ws(WsCommand::Shutdown);
}

fn main() {
    let mobile = env::args().nth(1).as_deref() == Some("--mobile");
    // Never let a direct invocation fall through to the desktop's real profile or sidecar lookup.
    let scratch = env::current_dir().unwrap();
    assert_eq!(
        PathBuf::from(env::var_os("HOME").unwrap()),
        scratch.join("home")
    );
    assert_eq!(
        PathBuf::from(env::var_os("COWORK_HOME_OVERRIDE").unwrap()),
        scratch.join("home")
    );
    assert!(PathBuf::from(env::var_os("COWORK_DESKTOP_SIDECAR_PATH").unwrap()).is_file());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut app = AppState::default();
    let tx = app.services.event_tx.clone();
    let manager = ServerManager::new(
        ServerManagerRuntime {
            user_data_dir: PathBuf::from("user").canonicalize().unwrap(),
            resources_dir: None,
            current_exe_dir: None,
            repo_root: Some(env::current_dir().unwrap()),
            is_packaged: false,
        },
        None,
        Some(Arc::new(move |ev| {
            let _ = tx.send(ev);
        })),
    );
    // A failed contract assertion must still close stdin and reap the native sidecar.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.block_on(desktop(&manager, mobile, &mut app));
    }));
    runtime.block_on(manager.stop_all());
    if let Err(cause) = outcome {
        std::panic::resume_unwind(cause);
    }
}
