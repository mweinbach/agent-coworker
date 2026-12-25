//! Exercise the Rust tools against two disposable stores. See blood/memory_tools/src/interop_tests.blood.
//! COWORK_WRITE_INTEROP_FIXTURE=1 cargo test -p cowork-tools --test blood_memory_tools
use std::fs;
use std::path::Path;
use std::sync::Arc;

use cowork_config::ProviderName;
use cowork_storage::{
    AgentExecutionState, MemoryStore, PersistedSessionMutation, PersistedSessionSnapshotData,
    SessionDb, SessionDbOptions, SessionKind, SessionPersistenceStatus, SessionTitleSource,
};
use cowork_tools::{
    AdvancedMemoryStore, BuiltinTool, ManageMemoryTool, MemoryTool, ReadPastConversationTool,
    RecallMemoryTool, ToolExecutionContext, memory::slugify_memory_name,
};
use serde_json::{Value, json};

// Same snapshot as read_past_conversation_workspace_match_tests with a tool call across pages.
async fn seed_session(
    db: &SessionDb,
    session_id: &str,
    working_directory: String,
    messages: Vec<Value>,
) {
    db.persist_session_mutation(PersistedSessionMutation {
        session_id: session_id.to_owned(),
        event_type: "session_saved".to_owned(),
        event_ts: Some("2026-10-30T10:05:00.000Z".to_owned()),
        direction: None,
        payload: None,
        snapshot: PersistedSessionSnapshotData {
            session_kind: SessionKind::Root,
            parent_session_id: None,
            role: None,
            mode: None,
            depth: None,
            nickname: None,
            task_type: None,
            target_paths: None,
            profile: None,
            requested_model: Some("gpt-5.4".to_owned()),
            effective_model: Some("gpt-5.4".to_owned()),
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            execution_state: Some(AgentExecutionState::Completed),
            last_message_preview: Some("preview".to_owned()),
            title: format!("Title {session_id}"),
            title_source: SessionTitleSource::Model,
            title_model: None,
            provider: ProviderName::Openai,
            model: "gpt-5.4".to_owned(),
            working_directory,
            output_directory: None,
            uploads_directory: None,
            provider_options: None,
            sandbox: None,
            enable_mcp: false,
            backups_enabled_override: None,
            created_at: "2026-10-30T10:00:00.000Z".to_owned(),
            updated_at: "2026-10-30T10:05:00.000Z".to_owned(),
            status: SessionPersistenceStatus::Active,
            has_pending_ask: false,
            has_pending_approval: false,
            system_prompt: String::new(),
            messages,
            last_memory_generated_index: Some(0),
            provider_state: None,
            todos: Vec::new(),
            harness_context: None,
            cost_tracker: None,
        },
    })
    .await
    .unwrap();
}

fn portable(value: &mut Value, home: &str, folder: &str) {
    match value {
        Value::Array(items) => {
            for item in items {
                portable(item, home, folder);
            }
        }
        Value::Object(fields) => {
            for (key, field) in fields {
                if key == "updatedAt" {
                    assert!(!field.as_str().unwrap().is_empty());
                    *field = json!("TIME");
                } else {
                    portable(field, home, folder);
                }
            }
        }
        Value::String(s) => {
            *s = s.replace(home, "ROOT").replace(folder, "WORKSPACE");
            if cfg!(windows) && s.starts_with("ROOT") {
                *s = s.replace('\\', "/");
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn four_memory_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("home");
    let ws = base.join("project");
    let root = home.join(".cowork");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&root).unwrap();
    let advanced = Arc::new(AdvancedMemoryStore::new(
        root.clone(),
        ws.clone(),
        root.join("workspaces/chats"),
    ));
    let mut ctx =
        ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::Openai, "gpt-5.4");
    ctx.memory_store = Some(Arc::new(MemoryStore::new(
        ws.join(".cowork/memory.sqlite"),
        root.join("memory.sqlite"),
    )));
    ctx.advanced_memory_store = Some(Arc::clone(&advanced));
    let db = Arc::new(
        SessionDb::open(SessionDbOptions {
            root_dir: root.clone(),
            sessions_dir: root.join("sessions"),
            db_path: Some(root.join("sessions.db")),
            busy_timeout_ms: Some(5_000),
        })
        .await
        .unwrap(),
    );
    let messages = vec![
        json!({"role":"user","content":[{"type":"text","text":"Which "},{"type":"text","text":"database?"}]}),
        json!({"role":"assistant","content":[{"type":"reasoning","text":"private"},{"type":"toolCall","id":"x","name":"lookup","arguments":{"query":"db"}}]}),
        json!({"role":"tool","content":[{"type":"toolResult","toolCallId":"x","content":[{"type":"text","text":"SQLite"},{"type":"media","kind":"image","source":{"mimeType":"image/png","data":"YWJj"}}]}]}),
        json!({"role":"assistant","content":[{"type":"text","text":"SQLite."}]}),
    ];
    seed_session(
        &db,
        "past",
        format!("{}{}", ws.display(), std::path::MAIN_SEPARATOR),
        messages.clone(),
    )
    .await;
    ctx.session_db = Some(db);
    let directory = advanced.resolve_scope_dir("general", None).unwrap();
    fs::create_dir_all(&directory).unwrap();
    let legacy = "---\nname: Style\ndescription: Shared\nmetadata:\n  type: feedback\n  originSessionId: ts-1\n---\n\nUse tabs.\n";
    fs::write(directory.join("team_style.md"), legacy).unwrap();
    let tools: [&dyn BuiltinTool; 4] = [
        &MemoryTool,
        &RecallMemoryTool,
        &ManageMemoryTool,
        &ReadPastConversationTool,
    ];
    let definitions: Vec<_> = tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name(), "description": t.description(), "parameters": t.input_schema()
            })
        })
        .collect();
    let mut cases = Vec::new();
    for (tool, arguments) in [
        (0, json!({"action":"read"})),
        (
            0,
            json!({"action":"write","key":"AGENT.md","content":"  Hot note  "}),
        ),
        (
            0,
            json!({"action":"write","scope":"global","key":"Preferences.md","content":"Global note"}),
        ),
        (0, json!({"action":"read"})),
        (0, json!({"action":"search","query":"GLOBAL"})),
        (
            0,
            json!({"action":"delete","scope":"global","key":"Preferences.md"}),
        ),
        (0, json!({"action":"search","query":"global"})),
        (1, json!({"name":"Style"})),
        (1, json!({"query":"tabs","scope":"global"})),
        (
            2,
            json!({"action":"create","name":"Team Notes","slug":"Team_Notes.md","type":"project","description":"Guide","body":" v1 "}),
        ),
        (
            2,
            json!({"action":"update","name":"team_notes","body":"v2"}),
        ),
        (
            2,
            json!({"action":"edit","slug":"team_notes","name":"Renamed"}),
        ),
        (2, json!({"action":"list"})),
        (2, json!({"action":"read","name":"renamed"})),
        (2, json!({"action":"read","name":"Style","source":"chats"})),
        (2, json!({"action":"read","slug":"missing"})),
        (2, json!({"action":"edit","slug":"missing","body":"never"})),
        (2, json!({"action":"refresh_index"})),
        (1, json!({"query":"v2"})),
        (2, json!({"action":"delete","slug":"team_notes"})),
        (3, json!({"list":true})),
        (3, json!({"sessionId":"past"})),
        (3, json!({"sessionId":"past","maxTurns":2})),
        (3, json!({"sessionId":"past","offset":2})),
        (3, json!({"sessionId":"past","offset":9})),
    ] {
        ctx.advanced_memory = tool != 0;
        let built = tools[tool];
        let result = built
            .execute(arguments.as_object().unwrap().clone(), &ctx)
            .await
            .unwrap();
        let mut output = result.to_json_value();
        portable(
            &mut output,
            &root.to_string_lossy(),
            &advanced.workspace_folder_key(),
        );
        cases.push(json!({"name":built.name(), "args":arguments, "output":output}));
    }
    let slugs: Vec<_> = [
        "Team_Preferences.md",
        "notes.v2.md",
        "İstanbul",
        "a..b__c--d",
        "foo.md.md",
        "\u{FEFF}Team_Notes.md\u{FEFF}",
        "x.md\u{0085}",
        "日本語メモ",
        "café_menu.v1",
        "--x--",
        "Build Commands",
        "Memory.MD",
        "   ",
        "Mixed_Case.Notes",
    ]
    .iter()
    .map(|raw| json!([raw, slugify_memory_name(raw)]))
    .collect();
    let fixture = json!({
        "tools":definitions, "cases":cases, "messages":messages, "legacy":legacy, "slugs":slugs
    });
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop/memory_tools.json");
    if std::env::var("COWORK_WRITE_INTEROP_FIXTURE").as_deref() == Ok("1") {
        fs::write(
            &path,
            serde_json::to_string_pretty(&fixture).unwrap() + "\n",
        )
        .unwrap();
    }
    let expected: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(fixture, expected);
}
