use std::collections::BTreeSet;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use cowork_config::{ProviderName, canonicalize_sync, get_ai_coworker_paths};
use cowork_storage::{
    AgentExecutionState, CreateTaskInput, FileLockOptions, MemoryScope, MemoryStore,
    MemoryWriteMode, PersistedSessionMutation, PersistedSessionSnapshotData, SessionDb,
    SessionDbOptions, SessionDbWriteCoordinator, SessionDbWriteCoordinatorOptions, SessionKind,
    SessionPersistenceStatus, SessionTitleSource, TaskThreadInput, ThreadJournal,
    ThreadJournalEventInput, WorkItemInput, file_lock_root_for_cowork_home, lock_database_path_for,
    with_file_lock_sync,
};
use rusqlite::Connection;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

struct IsolatedStorageEnv {
    root: PathBuf,
    home: PathBuf,
    cowork_root: PathBuf,
    sessions_dir: PathBuf,
}

impl IsolatedStorageEnv {
    fn new(prefix: &str) -> Self {
        let root_base = if cfg!(target_os = "macos") {
            PathBuf::from("/private/tmp")
        } else {
            std::env::temp_dir()
        };
        let root = root_base.join(format!("cowork-stor-test-{prefix}-{}", Uuid::new_v4()));
        let home = root.join("home");
        let cowork_root = home.join(".cowork");
        let sessions_dir = cowork_root.join("sessions");
        fs::create_dir_all(&sessions_dir).expect("create isolated sessions dir");
        let root = canonicalize_sync(&root);
        let home = canonicalize_sync(&home);
        let cowork_root = canonicalize_sync(&cowork_root);
        let sessions_dir = canonicalize_sync(&sessions_dir);
        Self {
            root,
            home,
            cowork_root,
            sessions_dir,
        }
    }
}

impl Drop for IsolatedStorageEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub(crate) fn sample_mutation(
    session_id: &str,
    workspace: &str,
    execution_state: Option<AgentExecutionState>,
    has_pending_ask: bool,
    has_pending_approval: bool,
) -> PersistedSessionMutation {
    let now = "2026-04-17T12:00:00.000Z".to_string();
    PersistedSessionMutation {
        session_id: session_id.to_string(),
        event_type: "session.created".to_string(),
        event_ts: Some(now.clone()),
        direction: Some("system".to_string()),
        payload: Some(json!({})),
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
            requested_model: None,
            effective_model: Some("gemini-3-flash-preview".to_string()),
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            execution_state,
            last_message_preview: None,
            title: format!("Session {session_id}"),
            title_source: SessionTitleSource::Default,
            title_model: None,
            provider: ProviderName::Google,
            model: "gemini-3-flash-preview".to_string(),
            working_directory: workspace.to_string(),
            output_directory: None,
            uploads_directory: None,
            provider_options: None,
            sandbox: None,
            enable_mcp: false,
            backups_enabled_override: None,
            created_at: now.clone(),
            updated_at: now,
            status: SessionPersistenceStatus::Active,
            has_pending_ask,
            has_pending_approval,
            system_prompt: "You are a helpful coworker.".to_string(),
            messages: vec![json!({ "role": "user", "content": "Hello!" })],
            last_memory_generated_index: Some(0),
            provider_state: None,
            todos: vec![],
            harness_context: None,
            cost_tracker: None,
        },
    }
}

#[tokio::test]
async fn sessions_db_wal_permissions_split_handles_and_corrupt_quarantine() {
    let iso = IsolatedStorageEnv::new("wal-quarantine");

    // Rejects anonymous :memory: path.
    let mem_err = SessionDb::open(SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: Some(PathBuf::from(":memory:")),
        busy_timeout_ms: Some(5_000),
    })
    .await;
    assert!(mem_err.is_err());

    // Write corrupt bytes to sessions.db before opening; verify quarantine + clean bootstrap.
    let db_path = iso.cowork_root.join("sessions.db");
    fs::write(&db_path, b"corrupt-sqlite-header-not-a-database-at-all").unwrap();

    let db = SessionDb::open(SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .expect("quarantine corrupt db and bootstrap fresh");

    // Verify backup file exists with .corrupt.<ts>.bak naming.
    let entries: Vec<String> = fs::read_dir(&iso.cowork_root)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        entries
            .iter()
            .any(|name| name.starts_with("sessions.db.corrupt.") && name.ends_with(".bak")),
        "expected quarantined backup in {entries:?}"
    );

    assert_eq!(db.journal_mode().unwrap().to_lowercase(), "wal");
    #[cfg(unix)]
    {
        let mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Verify split RW + RO handles work concurrently.
    let ws = iso.root.join("project");
    fs::create_dir_all(&ws).unwrap();
    db.persist_session_mutation(sample_mutation(
        "s-1",
        &ws.to_string_lossy(),
        Some(AgentExecutionState::Completed),
        false,
        false,
    ))
    .await
    .unwrap();
    assert_eq!(db.list_sessions(None).unwrap().len(), 1);
    assert_eq!(
        db.get_session_record("s-1").unwrap().unwrap().title,
        "Session s-1"
    );
    db.close();
}

#[tokio::test]
async fn migrations_1_to_29_fresh_and_incremental_with_retired_13_to_15_reconciliation() {
    // 1. Fresh DB applies all active migrations through 29 and creates all core+task tables.
    let fresh_iso = IsolatedStorageEnv::new("fresh-migrations");
    let fresh_db = SessionDb::open(SessionDbOptions {
        root_dir: fresh_iso.cowork_root.clone(),
        sessions_dir: fresh_iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();
    let fresh_versions = fresh_db.applied_migration_versions().unwrap();
    let expected_fresh: BTreeSet<u32> = (1..=12).chain(16..=29).collect();
    assert_eq!(fresh_versions, expected_fresh);
    assert_eq!(fresh_versions.iter().copied().max(), Some(29));
    {
        let raw = Connection::open(fresh_iso.cowork_root.join("sessions.db")).unwrap();
        let mut stmt = raw
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .unwrap();
        let tables: BTreeSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for required_table in [
            "schema_migrations",
            "sessions",
            "session_state",
            "session_events",
            "session_model_stream_chunks",
            "session_snapshots",
            "thread_journal_events",
            "thread_journal_failures",
            "thread_creation_keys",
            "external_conversation_imports",
            "thread_metadata",
            "thread_sections",
            "thread_organization_revision",
            "tasks",
            "task_threads",
            "task_requirements",
            "task_work_items",
            "task_work_item_dependencies",
            "task_work_item_claims",
            "task_decisions",
            "task_artifacts",
            "task_artifact_versions",
            "task_artifact_revisions",
            "task_blockers",
            "task_questions",
            "task_reviews",
            "task_activity",
            "task_checkpoints",
            "task_directive_receipts",
        ] {
            assert!(
                tables.contains(required_table),
                "missing table {required_table} in {tables:?}"
            );
        }
        assert!(
            !tables.contains("research"),
            "retired research table must not be created on fresh DB"
        );
    }
    fresh_db.close();

    // 2. Incremental upgrade from v1 + retired 13..15 reconciliation.
    let iso = IsolatedStorageEnv::new("migrations");
    let db_path = iso.cowork_root.join("sessions.db");

    // Pre-seed a v1 partial database + incomplete retired migration 14 marker.
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);
             INSERT INTO schema_migrations (version, applied_at) VALUES (1, '2025-01-01T00:00:00.000Z');
             INSERT INTO schema_migrations (version, applied_at) VALUES (13, '2025-01-01T00:00:00.000Z');
             INSERT INTO schema_migrations (version, applied_at) VALUES (14, '2025-01-01T00:00:00.000Z');
             CREATE TABLE research (id TEXT PRIMARY KEY);
             CREATE TABLE sessions (
               session_id TEXT PRIMARY KEY,
               title TEXT NOT NULL,
               title_source TEXT NOT NULL,
               title_model TEXT NULL,
               provider TEXT NOT NULL,
               model TEXT NOT NULL,
               working_directory TEXT NOT NULL,
               output_directory TEXT NULL,
               uploads_directory TEXT NULL,
               enable_mcp INTEGER NOT NULL,
               created_at TEXT NOT NULL,
               updated_at TEXT NOT NULL,
               status TEXT NOT NULL,
               has_pending_ask INTEGER NOT NULL,
               has_pending_approval INTEGER NOT NULL,
               message_count INTEGER NOT NULL,
               last_event_seq INTEGER NOT NULL
             );
             CREATE TABLE session_state (
               session_id TEXT PRIMARY KEY REFERENCES sessions(session_id) ON DELETE CASCADE,
               system_prompt TEXT NOT NULL,
               messages_json TEXT NOT NULL,
               todos_json TEXT NOT NULL,
               harness_context_json TEXT NULL
             );
             CREATE TABLE session_events (
               session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
               seq INTEGER NOT NULL,
               ts TEXT NOT NULL,
               direction TEXT NOT NULL,
               event_type TEXT NOT NULL,
               payload_json TEXT NOT NULL,
               PRIMARY KEY(session_id, seq)
             );
             INSERT INTO sessions VALUES (
               'legacy-v1-row', 'Old Chat', 'default', NULL, 'google', 'gemini-3-flash-preview',
               '/private/tmp/ws', NULL, NULL, 1, '2025-01-01T00:00:00.000Z', '2025-01-01T00:00:00.000Z',
               'active', 0, 0, 1, 1
             );
             INSERT INTO session_state VALUES ('legacy-v1-row', 'sys', '[]', '[]', NULL);",
        )
        .unwrap();
    }

    let db = SessionDb::open(SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();

    let versions = db.applied_migration_versions().unwrap();
    // 1..=12, 13 (research table exists), 14 removed (plan_pending missing), 16..=29!
    let expected: BTreeSet<u32> = (1..=12).chain(std::iter::once(13)).chain(16..=29).collect();
    assert_eq!(versions, expected);

    // Pre-existing v1 row upgraded cleanly with defaults populated!
    let upgraded = db
        .get_session_record("legacy-v1-row")
        .unwrap()
        .expect("v1 row preserved");
    assert_eq!(upgraded.session_kind, SessionKind::Root);
    assert_eq!(
        upgraded.execution_state,
        Some(AgentExecutionState::Completed)
    );
    assert_eq!(
        upgraded.effective_model.as_deref(),
        Some("gemini-3-flash-preview")
    );
    db.close();
}

#[tokio::test]
async fn legacy_session_json_files_retry_failed_imports_and_import_idempotently() {
    let iso = IsolatedStorageEnv::new("legacy-import");
    let options = SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    };
    SessionDb::open(options.clone()).await.unwrap().close();
    let conn = Connection::open(iso.cowork_root.join("sessions.db")).unwrap();
    conn.execute_batch(
        "DELETE FROM schema_migrations WHERE version = 2;
         CREATE TRIGGER interrupt_import BEFORE INSERT ON session_state
         BEGIN SELECT RAISE(ABORT, 'interrupted import'); END;",
    )
    .unwrap();
    let valid_v7 = json!({
        "version": 7,
        "sessionId": "legacy-json-1",
        "createdAt": "2026-01-10T10:00:00.000Z",
        "updatedAt": "2026-01-10T10:05:00.000Z",
        "session": {
            "title": "Imported V7 Session",
            "titleSource": "manual",
            "titleModel": null,
            "provider": "openai",
            "model": "gpt-5.4",
            "sessionKind": "root",
            "parentSessionId": null,
            "role": null,
            "mode": null,
            "depth": null,
            "nickname": null,
            "taskType": null,
            "targetPaths": null,
            "profile": null,
            "requestedModel": null,
            "effectiveModel": "gpt-5.4",
            "requestedReasoningEffort": null,
            "effectiveReasoningEffort": null,
            "executionState": "completed",
            "lastMessagePreview": "Hello from legacy"
        },
        "config": {
            "workingDirectory": iso.root.to_string_lossy(),
            "enableMcp": true,
            "backupsEnabledOverride": null
        },
        "context": {
            "system": "System prompt",
            "messages": [
                { "role": "user", "content": [" Hello ", { "text": " ", "inputText": "from legacy " }] },
                { "role": "assistant", "content": "Welcome back!" }
            ],
            "todos": [],
            "harnessContext": null,
            "providerState": null,
            "costTracker": null,
            "lastMemoryGeneratedIndex": 2
        }
    });
    fs::write(
        iso.sessions_dir.join("legacy-json-1.json"),
        serde_json::to_string_pretty(&valid_v7).unwrap(),
    )
    .unwrap();
    fs::write(iso.sessions_dir.join("corrupt.json"), "{ invalid json").unwrap();

    assert!(SessionDb::open(options.clone()).await.is_err());
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM schema_migrations WHERE version = 2",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        0
    );
    conn.execute_batch("DROP TRIGGER interrupt_import").unwrap();
    drop(conn);
    let db = SessionDb::open(options.clone()).await.unwrap();

    let rec = db
        .get_session_record("legacy-json-1")
        .unwrap()
        .expect("legacy session imported");
    assert_eq!(rec.title, "Imported V7 Session");
    assert_eq!(rec.message_count, 2);
    assert_eq!(rec.last_event_seq, 1);
    let snapshot = db.get_session_snapshot("legacy-json-1").unwrap().unwrap();
    assert_eq!(snapshot["feed"][0]["text"], "Hello\nfrom legacy");
    db.close();

    // Re-opening must NOT re-import or bump last_event_seq.
    let db2 = SessionDb::open(options).await.unwrap();
    let rec2 = db2.get_session_record("legacy-json-1").unwrap().unwrap();
    assert_eq!(rec2.last_event_seq, 1);
    assert_eq!(db2.list_sessions(None).unwrap().len(), 1);
    db2.close();
}

#[tokio::test]
async fn startup_reconciliation_transitions_stale_sessions_turns_and_tasks_per_workspace() {
    let iso = IsolatedStorageEnv::new("reconcile");
    let ws_a = iso.root.join("ws-a");
    let ws_b = iso.root.join("ws-b");
    fs::create_dir_all(&ws_a).unwrap();
    fs::create_dir_all(&ws_b).unwrap();
    let ws_a_str = ws_a.to_string_lossy().into_owned();
    let ws_b_str = ws_b.to_string_lossy().into_owned();

    let db = SessionDb::open(SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();

    for (id, ws, state, ask, approval) in [
        (
            "a-running",
            &ws_a_str,
            Some(AgentExecutionState::Running),
            true,
            true,
        ),
        (
            "b-running",
            &ws_b_str,
            Some(AgentExecutionState::Running),
            true,
            true,
        ),
        (
            "b-pending",
            &ws_b_str,
            Some(AgentExecutionState::PendingInit),
            false,
            true,
        ),
        (
            "b-completed",
            &ws_b_str,
            Some(AgentExecutionState::Completed),
            true,
            false,
        ),
    ] {
        db.persist_session_mutation(sample_mutation(id, ws, state, ask, approval))
            .await
            .unwrap();
        let snap = db.project_legacy_snapshot(id).unwrap().unwrap();
        db.persist_session_snapshot(id, &snap).await.unwrap();
    }

    // Add an open turn in thread_journal_events for b-running and a working task in ws-b.
    db.append_thread_journal_events(&[ThreadJournalEventInput {
        thread_id: "b-running".to_string(),
        ts: "2026-04-17T12:00:01.000Z".to_string(),
        event_type: "turn/started".to_string(),
        turn_id: Some("turn-crash-1".to_string()),
        item_id: None,
        request_id: None,
        payload: json!({ "turn": { "id": "turn-crash-1", "status": "inProgress" } }),
    }])
    .await
    .unwrap();

    db.create_task(CreateTaskInput {
        id: "task-b-1".to_string(),
        workspace_path: ws_b_str.clone(),
        title: "Stale Task B".to_string(),
        objective: "Verify crash reconciliation".to_string(),
        context: String::new(),
        source_session_id: None,
        creation_origin: "manual".to_string(),
        creation_idempotency_key: Some("idem-b-1".to_string()),
        initial_status: "working".to_string(),
        review_required: false,
        review_rounds: 0,
        thread: TaskThreadInput {
            id: "tt-b-1".to_string(),
            session_id: "b-running".to_string(),
            title: "Primary".to_string(),
            created_by: "system".to_string(),
            created_at: "2026-04-17T12:00:00.000Z".to_string(),
            updated_at: "2026-04-17T12:00:00.000Z".to_string(),
        },
        work_items: vec![WorkItemInput {
            id: "wi-1".to_string(),
            title: "Run".to_string(),
            description: String::new(),
            status: "in_progress".to_string(),
            position: 0,
            expected_outputs: vec!["done".to_string()],
            created_at: "2026-04-17T12:00:00.000Z".to_string(),
            updated_at: "2026-04-17T12:00:00.000Z".to_string(),
        }],
    })
    .await
    .unwrap();

    let report = db
        .reconcile_stale_execution_states(Some(&ws_b_str))
        .await
        .unwrap();
    assert_eq!(report.sessions_reconciled, 2);
    assert_eq!(report.turns_interrupted, 1);
    assert_eq!(report.tasks_reconciled, 1);

    // Workspace A active session untouched!
    let a_rec = db.get_session_record("a-running").unwrap().unwrap();
    assert_eq!(a_rec.execution_state, Some(AgentExecutionState::Running));
    assert!(a_rec.has_pending_ask);
    assert!(a_rec.has_pending_approval);

    // Workspace B running & pending_init reconciled out of transient states and prompts cleared!
    for id in ["b-running", "b-pending"] {
        let rec = db.get_session_record(id).unwrap().unwrap();
        assert!(rec.execution_state.unwrap().is_reconciled_terminal());
        assert!(!rec.has_pending_ask);
        assert!(!rec.has_pending_approval);
        let snap = db.get_session_snapshot(id).unwrap().unwrap();
        assert_eq!(snap["hasPendingAsk"], json!(false));
        assert_eq!(snap["hasPendingApproval"], json!(false));
    }

    // Open turn in journal now has turn/completed with status "interrupted"!
    let journal_events = db.list_thread_journal_events("b-running", 0, None).unwrap();
    assert_eq!(journal_events.len(), 2);
    assert_eq!(journal_events[1].event_type, "turn/completed");
    assert_eq!(journal_events[1].payload["turn"]["status"], "interrupted");

    // Stale task transitioned out of working!
    assert_eq!(
        db.get_task_status("task-b-1").unwrap().as_deref(),
        Some("failed")
    );

    // Idempotent second run.
    let second = db
        .reconcile_stale_execution_states(Some(&ws_b_str))
        .await
        .unwrap();
    assert_eq!(second.sessions_reconciled, 0);
    assert_eq!(second.turns_interrupted, 0);
    assert_eq!(second.tasks_reconciled, 0);
    db.close();
}

#[tokio::test]
async fn monotonic_thread_journal_replay_and_snapshot_fallback_on_gap_or_corruption() {
    let iso = IsolatedStorageEnv::new("journal");
    let db = Arc::new(
        SessionDb::open(SessionDbOptions {
            root_dir: iso.cowork_root.clone(),
            sessions_dir: iso.sessions_dir.clone(),
            db_path: None,
            busy_timeout_ms: Some(5_000),
        })
        .await
        .unwrap(),
    );

    db.persist_session_mutation(sample_mutation(
        "thread-1",
        &iso.root.to_string_lossy(),
        Some(AgentExecutionState::Completed),
        false,
        false,
    ))
    .await
    .unwrap();
    let snap = db.project_legacy_snapshot("thread-1").unwrap().unwrap();
    db.persist_session_snapshot("thread-1", &snap)
        .await
        .unwrap();

    let journal = ThreadJournal::new(Arc::clone(&db));
    for start in (1..=1050).step_by(64) {
        let batch = (start..=1050.min(start + 63))
            .map(|idx| ThreadJournalEventInput {
                thread_id: "thread-1".to_string(),
                ts: "2026-04-17T12:00:00.000Z".to_string(),
                event_type: "item/agentMessage/delta".to_string(),
                turn_id: Some("turn-1".to_string()),
                item_id: Some("msg-1".to_string()),
                request_id: None,
                payload: json!({ "delta": format!("chunk-{idx}") }),
            })
            .collect();
        journal.enqueue_batch(batch).await.unwrap();
    }
    journal.wait_for_idle("thread-1").await;

    assert_eq!(db.get_thread_journal_tail_seq("thread-1").unwrap(), 1050);
    let all = journal.list("thread-1", 0, None).unwrap();
    assert_eq!(all.len(), 1050);
    for (i, ev) in all.iter().enumerate() {
        assert_eq!(ev.seq, (i + 1) as u64);
        assert_eq!(ev.payload["delta"], format!("chunk-{}", i + 1));
    }
    let page = journal.list("thread-1", 1045, Some(2)).unwrap();
    assert_eq!(
        page.iter().map(|ev| ev.seq).collect::<Vec<_>>(),
        [1046, 1047]
    );
    assert_eq!(journal.list("thread-1", 1045, Some(0)).unwrap().len(), 1);

    // Incremental replay after_seq = 1045 returns exact tail 1046..=1050.
    let ok_replay = journal.replay_or_fallback("thread-1", 1045).await.unwrap();
    assert!(ok_replay.health.trusted);
    assert!(!ok_replay.health.snapshot_required);
    assert_eq!(ok_replay.events.len(), 5);
    assert!(ok_replay.fallback_snapshot.is_none());

    // Inject sequence gap (delete seq = 1048 directly) -> fallback to snapshot + record thread_journal_failures!
    {
        let raw = Connection::open(iso.cowork_root.join("sessions.db")).unwrap();
        raw.execute(
            "DELETE FROM thread_journal_events WHERE thread_id = 'thread-1' AND seq = 1048",
            [],
        )
        .unwrap();
    }
    let gap_replay = journal.replay_or_fallback("thread-1", 1045).await.unwrap();
    assert!(!gap_replay.health.trusted);
    assert!(gap_replay.health.snapshot_required);
    assert!(gap_replay.fallback_snapshot.is_some());
    let persisted_failure = db
        .get_thread_journal_failure("thread-1")
        .unwrap()
        .expect("gap recorded in thread_journal_failures");
    assert!(persisted_failure.failed_write_count >= 1);

    // A SQLite read failure must not mark the journal corrupt. Malformed JSON, in contrast,
    // must discard even the successfully decoded prefix and fall back to the snapshot.
    db.persist_session_mutation(sample_mutation(
        "thread-2",
        &iso.root.to_string_lossy(),
        Some(AgentExecutionState::Completed),
        false,
        false,
    ))
    .await
    .unwrap();
    let snap2 = db.project_legacy_snapshot("thread-2").unwrap().unwrap();
    db.persist_session_snapshot("thread-2", &snap2)
        .await
        .unwrap();
    {
        let raw = Connection::open(iso.cowork_root.join("sessions.db")).unwrap();
        raw.execute(
            "INSERT INTO thread_journal_events (thread_id, seq, ts, event_type, turn_id, item_id, request_id, payload_json)
             VALUES ('thread-2', 1, '2026-04-17T12:00:00.000Z', 'turn/started', 't1', NULL, NULL, '{}'),
                    ('thread-2', 2, '2026-04-17T12:00:01.000Z', 'turn/completed', 't1', NULL, NULL, CAST(x'ff' AS TEXT))",
            [],
        )
        .unwrap();
    }
    assert!(matches!(
        journal.replay_or_fallback("thread-2", 0).await,
        Err(cowork_storage::StorageError::Sqlite(_))
    ));
    assert!(db.get_thread_journal_failure("thread-2").unwrap().is_none());
    Connection::open(iso.cowork_root.join("sessions.db"))
        .unwrap()
        .execute(
            "UPDATE thread_journal_events SET payload_json = '{not-json' WHERE thread_id = 'thread-2' AND seq = 2",
            [],
        )
        .unwrap();
    let corrupt_replay = journal.replay_or_fallback("thread-2", 0).await.unwrap();
    assert!(corrupt_replay.events.is_empty());
    assert!(!corrupt_replay.health.trusted);
    assert!(corrupt_replay.health.snapshot_required);
    assert!(corrupt_replay.fallback_snapshot.is_some());
    assert!(db.get_thread_journal_failure("thread-2").unwrap().is_some());

    journal.close().await;
    db.close();
}

#[tokio::test]
async fn cancelled_write_releases_the_lock_for_the_next_writer() {
    let iso = IsolatedStorageEnv::new("cancel-write");
    let coordinator = Arc::new(SessionDbWriteCoordinator::new(
        SessionDbWriteCoordinatorOptions {
            root_dir: iso.cowork_root.clone(),
            acquire_timeout_ms: Some(0),
            retry_delay_ms: None,
            stale_lock_ms: None,
            heartbeat_ms: None,
        },
    ));
    let (entered, acquired) = tokio::sync::oneshot::channel();
    let writer = Arc::clone(&coordinator);
    let task = tokio::spawn(async move {
        writer
            .run_exclusive("cancelled", || async move {
                entered.send(()).unwrap();
                std::future::pending::<cowork_storage::Result<()>>().await
            })
            .await
    });
    acquired.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    coordinator
        .run_exclusive("next writer", || async { Ok(()) })
        .await
        .unwrap();
}

#[tokio::test]
async fn write_coordinator_stale_pid_recovery_and_sqlite_with_file_lock_multi_process() {
    // Child helper dispatch when spawned as a subprocess during multi-process contention tests.
    let iso = IsolatedStorageEnv::new("locks");

    // 1. SessionDbWriteCoordinator stale dead-PID recovery vs live-PID preservation.
    let lock_dir = iso.cowork_root.join("locks/session-db-write.lock");
    fs::create_dir_all(&lock_dir).unwrap();
    fs::write(
        lock_dir.join("owner.json"),
        serde_json::to_string_pretty(&json!({
            "pid": 999_999_991, // guaranteed non-existent PID
            "ownerId": "dead-owner",
            "operation": "crashed_write",
            "startedAt": "2020-01-01T00:00:00.000Z",
            "updatedAt": "2020-01-01T00:00:00.000Z"
        }))
        .unwrap(),
    )
    .unwrap();

    let coordinator = SessionDbWriteCoordinator::new(SessionDbWriteCoordinatorOptions {
        root_dir: iso.cowork_root.clone(),
        acquire_timeout_ms: Some(2_000),
        retry_delay_ms: Some(10),
        stale_lock_ms: Some(30_000),
        heartbeat_ms: Some(200),
    });

    let val = coordinator
        .run_exclusive("recover_after_crash", || async {
            assert!(coordinator.owns_current_context());
            let owner_raw = fs::read_to_string(lock_dir.join("owner.json")).unwrap();
            let owner_json: serde_json::Value = serde_json::from_str(&owner_raw).unwrap();
            assert_eq!(owner_json["pid"], std::process::id());
            Ok::<_, cowork_storage::StorageError>(42)
        })
        .await
        .unwrap();
    assert_eq!(val, 42);
    assert!(!lock_dir.exists());
    assert_eq!(coordinator.diagnostics().stale_recovery_count, 1);

    // Live PID with stalled heartbeat must NEVER be stolen!
    fs::create_dir_all(&lock_dir).unwrap();
    let live_owner_id = "live-stalled-owner";
    fs::write(
        lock_dir.join("owner.json"),
        serde_json::to_string_pretty(&json!({
            "pid": std::process::id(),
            "ownerId": live_owner_id,
            "operation": "long_running_migration",
            "startedAt": "2020-01-01T00:00:00.000Z",
            "updatedAt": "2020-01-01T00:00:00.000Z"
        }))
        .unwrap(),
    )
    .unwrap();
    let live_coordinator = SessionDbWriteCoordinator::new(SessionDbWriteCoordinatorOptions {
        root_dir: iso.cowork_root.clone(),
        acquire_timeout_ms: Some(60),
        retry_delay_ms: Some(15),
        stale_lock_ms: Some(10),
        heartbeat_ms: Some(200),
    });
    let timeout_res = live_coordinator
        .run_exclusive("contending_writer", || async {
            Ok::<_, cowork_storage::StorageError>(())
        })
        .await;
    assert!(matches!(
        timeout_res,
        Err(cowork_storage::StorageError::LockTimeout { .. })
    ));
    assert_eq!(live_coordinator.diagnostics().timeout_count, 1);
    assert_eq!(live_coordinator.diagnostics().stale_recovery_count, 0);
    fs::remove_dir_all(&lock_dir).unwrap();

    // 2. Verify withFileLock SHA-256 path identity matches TypeScript normalize(canonical).toLowerCase()!
    let target_file = iso.root.join("MixedCaseStore.JSON");
    fs::write(&target_file, "0").unwrap();
    let lock_root = file_lock_root_for_cowork_home(&iso.cowork_root);
    let computed_lock_db = lock_database_path_for(&target_file, Some(&lock_root));
    let expected_identity = canonicalize_sync(&target_file)
        .to_string_lossy()
        .to_lowercase();
    let expected_hash =
        data_encoding::HEXLOWER.encode(&Sha256::digest(expected_identity.as_bytes()));
    assert_eq!(
        computed_lock_db,
        canonicalize_sync(&lock_root).join(format!("{expected_hash}.sqlite"))
    );

    // Symlink alias locks BOTH lexical and canonical identities in sorted order.
    #[cfg(unix)]
    {
        let alias = iso.root.join("alias-store.json");
        symlink(&target_file, &alias).unwrap();
        cowork_storage::with_file_lock(
            &alias,
            || async { Ok::<_, cowork_config::ConfigError>(()) },
            FileLockOptions {
                lock_root: Some(lock_root.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let lexical_hash = data_encoding::HEXLOWER.encode(&Sha256::digest(
            alias.to_string_lossy().to_lowercase().as_bytes(),
        ));
        assert!(lock_root.join(format!("{expected_hash}.sqlite")).exists());
        assert!(lock_root.join(format!("{lexical_hash}.sqlite")).exists());
    }

    // 3. Multi-process contention: spawn 6 real OS child processes incrementing a shared file under withFileLock
    // AND inserting rows into sessions.db under SessionDbWriteCoordinator!
    let current_exe = std::env::current_exe().unwrap();
    let counter_file = iso.root.join("shared-counter.txt");
    fs::write(&counter_file, "0").unwrap();

    let mut children = Vec::new();
    for worker_idx in 0..6 {
        let child = Command::new(&current_exe)
            .arg("--exact")
            .arg("storage_contracts::multiprocess_lock_child_worker")
            .arg("--nocapture")
            .env("COWORK_MP_CHILD_ACTIVE", "1")
            .env("COWORK_MP_WORKER_IDX", worker_idx.to_string())
            .env("COWORK_MP_COWORK_ROOT", &iso.cowork_root)
            .env("COWORK_MP_SESSIONS_DIR", &iso.sessions_dir)
            .env("COWORK_MP_COUNTER_FILE", &counter_file)
            .env("HOME", &iso.home)
            .env("COWORK_HOME_OVERRIDE", &iso.home)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn child lock worker");
        children.push(child);
    }

    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "child worker failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 6 workers * 5 increments each = 30 with zero lost updates!
    let final_count: u32 = fs::read_to_string(&counter_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(final_count, 30);

    let db = SessionDb::open(SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();
    assert_eq!(db.list_sessions(None).unwrap().len(), 6);
    db.close();
}

#[tokio::test]
async fn multiprocess_lock_child_worker() {
    if std::env::var("COWORK_MP_CHILD_ACTIVE").ok().as_deref() != Some("1") {
        return;
    }
    let worker_idx = std::env::var("COWORK_MP_WORKER_IDX").unwrap();
    let cowork_root = PathBuf::from(std::env::var("COWORK_MP_COWORK_ROOT").unwrap());
    let sessions_dir = PathBuf::from(std::env::var("COWORK_MP_SESSIONS_DIR").unwrap());
    let counter_file = PathBuf::from(std::env::var("COWORK_MP_COUNTER_FILE").unwrap());
    let lock_root = file_lock_root_for_cowork_home(&cowork_root);

    for _ in 0..5 {
        let cf = counter_file.clone();
        with_file_lock_sync(
            &counter_file,
            move || {
                let cur: u32 = fs::read_to_string(&cf).unwrap().trim().parse().unwrap();
                std::thread::sleep(Duration::from_millis(5));
                fs::write(&cf, (cur + 1).to_string()).unwrap();
                Ok::<_, cowork_config::ConfigError>(())
            },
            FileLockOptions {
                acquire_timeout_ms: Some(10_000),
                retry_delay_ms: Some(10),
                lock_root: Some(lock_root.clone()),
            },
        )
        .unwrap();
    }

    let db = SessionDb::open(SessionDbOptions {
        root_dir: cowork_root.clone(),
        sessions_dir,
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();
    db.persist_session_mutation(sample_mutation(
        &format!("mp-session-{worker_idx}"),
        &cowork_root.to_string_lossy(),
        Some(AgentExecutionState::Completed),
        false,
        false,
    ))
    .await
    .unwrap();
    db.close();
}

#[tokio::test]
async fn memory_sqlite_store_imports_legacy_markdown_and_renders_hot_cache() {
    let iso = IsolatedStorageEnv::new("memory");
    let ws_cowork = iso.root.join("ws/.cowork");
    fs::create_dir_all(ws_cowork.join("memory")).unwrap();
    fs::write(ws_cowork.join("AGENT.md"), "Always run cargo clippy.").unwrap();
    fs::write(
        ws_cowork.join("memory/Arch Notes.md"),
        "Split RW and RO handles.",
    )
    .unwrap();

    let paths = get_ai_coworker_paths(Some(&iso.home), &std::collections::HashMap::new());
    let store = MemoryStore::new(
        ws_cowork.join("memory.sqlite"),
        paths.root_dir.join("memory.sqlite"),
    );

    let all = store.list(Some(MemoryScope::Workspace)).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|m| m.id == "hot"));
    assert!(all.iter().any(|m| m.id == "arch-notes"));

    // Create conflict fails in Create mode, succeeds in Upsert mode.
    assert!(
        store
            .upsert(
                MemoryScope::Workspace,
                Some("hot"),
                "Duplicate",
                MemoryWriteMode::Create
            )
            .is_err()
    );
    store
        .upsert(
            MemoryScope::Workspace,
            Some("hot"),
            "Updated hot memory.",
            MemoryWriteMode::Upsert,
        )
        .unwrap();

    let prompt = store.render_prompt_section().unwrap();
    assert!(prompt.contains("#### Workspace Hot Cache"));
    assert!(prompt.contains("Updated hot memory."));
    assert!(store.remove(MemoryScope::Workspace, "arch-notes").unwrap());
}

fn legacy_memory_import_marker(db_path: &std::path::Path) -> Option<String> {
    let conn = Connection::open(db_path).unwrap();
    conn.query_row(
        "SELECT value FROM meta WHERE key = 'legacy_import_done'",
        [],
        |row| row.get(0),
    )
    .ok()
}

fn legacy_memory_rows(db_path: &std::path::Path) -> Vec<(String, String)> {
    let conn = Connection::open(db_path).unwrap();
    let mut stmt = conn
        .prepare("SELECT id, content FROM memories ORDER BY id")
        .unwrap();
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn memory_legacy_import_unreadable_agent_md_stays_retryable_without_duplicates() {
    let iso = IsolatedStorageEnv::new("memory-legacy-retry");
    let ws_cowork = iso.root.join("ws/.cowork");
    fs::create_dir_all(ws_cowork.join("memory")).unwrap();
    // A directory at `AGENT.md` fails to read with a non-NotFound error (EISDIR), standing in
    // for a transiently unreadable file without relying on permissions (tests may run as root).
    fs::create_dir_all(ws_cowork.join("AGENT.md")).unwrap();
    fs::write(ws_cowork.join("memory/Notes.md"), "Legacy deep note.").unwrap();
    let db_path = ws_cowork.join("memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    assert!(store.list(Some(MemoryScope::Workspace)).is_err());
    assert!(
        store
            .upsert(
                MemoryScope::Workspace,
                Some("other"),
                "x",
                MemoryWriteMode::Upsert
            )
            .is_err()
    );
    assert_eq!(legacy_memory_import_marker(&db_path), None);
    assert!(legacy_memory_rows(&db_path).is_empty());

    // Simulate an entry that an earlier attempt already imported; the retry must not
    // duplicate or overwrite it.
    Connection::open(&db_path)
        .unwrap()
        .execute(
            "INSERT INTO memories(id, content, created_at, updated_at)
             VALUES('notes', 'Already imported.', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();

    fs::remove_dir(ws_cowork.join("AGENT.md")).unwrap();
    fs::write(ws_cowork.join("AGENT.md"), "Recovered hot memory.").unwrap();

    let entries = store.list(Some(MemoryScope::Workspace)).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(legacy_memory_import_marker(&db_path).as_deref(), Some("1"));
    assert_eq!(
        legacy_memory_rows(&db_path),
        vec![
            ("hot".to_string(), "Recovered hot memory.".to_string()),
            ("notes".to_string(), "Already imported.".to_string()),
        ]
    );
    assert_eq!(store.list(Some(MemoryScope::Workspace)).unwrap().len(), 2);
}

#[tokio::test]
async fn memory_legacy_import_missing_sources_still_marks_done() {
    let iso = IsolatedStorageEnv::new("memory-legacy-missing");
    let ws_cowork = iso.root.join("ws/.cowork");
    fs::create_dir_all(&ws_cowork).unwrap();
    #[cfg(unix)]
    symlink(ws_cowork.join("missing-target"), ws_cowork.join("memory")).unwrap();
    let db_path = ws_cowork.join("memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    assert!(store.list(Some(MemoryScope::Workspace)).unwrap().is_empty());
    assert_eq!(legacy_memory_import_marker(&db_path).as_deref(), Some("1"));

    // Once the import completed, later legacy files are not re-imported.
    fs::write(ws_cowork.join("AGENT.md"), "Too late.").unwrap();
    assert!(store.list(Some(MemoryScope::Workspace)).unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn memory_legacy_import_traversal_failure_stays_retryable() {
    let iso = IsolatedStorageEnv::new("memory-legacy-walk");
    let ws_cowork = iso.root.join("ws/.cowork");
    fs::create_dir_all(&ws_cowork).unwrap();
    fs::write(ws_cowork.join("AGENT.md"), "Hot memory.").unwrap();
    // A self-referential symlink fails traversal with ELOOP rather than NotFound.
    symlink(ws_cowork.join("memory"), ws_cowork.join("memory")).unwrap();
    let db_path = ws_cowork.join("memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    assert!(store.list(Some(MemoryScope::Workspace)).is_err());
    assert_eq!(legacy_memory_import_marker(&db_path), None);
    assert!(legacy_memory_rows(&db_path).is_empty());

    fs::remove_file(ws_cowork.join("memory")).unwrap();
    fs::create_dir_all(ws_cowork.join("memory/nested")).unwrap();
    fs::write(ws_cowork.join("memory/nested/Deep.md"), "Deep note.").unwrap();

    let entries = store.list(Some(MemoryScope::Workspace)).unwrap();
    assert_eq!(legacy_memory_import_marker(&db_path).as_deref(), Some("1"));
    let mut ids: Vec<_> = entries.into_iter().map(|e| e.id).collect();
    ids.sort();
    assert_eq!(ids, vec!["hot".to_string(), "nested/deep".to_string()]);
}

#[cfg(unix)]
#[tokio::test]
async fn memory_legacy_import_follows_symlinked_markdown_files() {
    let iso = IsolatedStorageEnv::new("memory-legacy-symlink-file");
    let ws = iso.root.join("ws");
    let ws_cowork = ws.join(".cowork");
    fs::create_dir_all(ws_cowork.join("memory")).unwrap();
    let docs = ws.join("docs");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("target.txt"), "Linked note.").unwrap();
    // TS `walkMarkdownFiles` uses `fs.stat`, so a symlink to a file is imported under the
    // link's own name, here with a target elsewhere inside the workspace root.
    symlink(docs.join("target.txt"), ws_cowork.join("memory/Linked.md")).unwrap();
    // A dangling symlink is a missing entry (ENOENT) and is skipped like in TS.
    symlink(
        docs.join("missing.md"),
        ws_cowork.join("memory/Dangling.md"),
    )
    .unwrap();
    let db_path = ws_cowork.join("memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    store.list(Some(MemoryScope::Workspace)).unwrap();
    assert_eq!(legacy_memory_import_marker(&db_path).as_deref(), Some("1"));
    assert_eq!(
        legacy_memory_rows(&db_path),
        vec![("linked".to_string(), "Linked note.".to_string())]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn memory_legacy_import_follows_symlinked_directories() {
    let iso = IsolatedStorageEnv::new("memory-legacy-symlink-dir");
    let ws = iso.root.join("ws");
    let ws_cowork = ws.join(".cowork");
    fs::create_dir_all(ws_cowork.join("memory")).unwrap();
    let shared = ws.join("shared-notes");
    fs::create_dir_all(shared.join("inner")).unwrap();
    fs::write(shared.join("Top.md"), "Top note.").unwrap();
    fs::write(shared.join("inner/Deep.md"), "Deep note.").unwrap();
    symlink(&shared, ws_cowork.join("memory/shared")).unwrap();
    // A symlinked hot cache that stays inside the workspace is imported too.
    fs::write(ws.join("HOT.md"), "Linked hot memory.").unwrap();
    symlink(ws.join("HOT.md"), ws_cowork.join("AGENT.md")).unwrap();
    let db_path = ws_cowork.join("memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    store.list(Some(MemoryScope::Workspace)).unwrap();
    assert_eq!(legacy_memory_import_marker(&db_path).as_deref(), Some("1"));
    assert_eq!(
        legacy_memory_rows(&db_path),
        vec![
            ("hot".to_string(), "Linked hot memory.".to_string()),
            ("shared/inner/deep".to_string(), "Deep note.".to_string()),
            ("shared/top".to_string(), "Top note.".to_string()),
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn memory_legacy_import_symlink_cycles_terminate_without_duplicates() {
    let iso = IsolatedStorageEnv::new("memory-legacy-symlink-cycle");
    let ws_cowork = iso.root.join("ws/.cowork");
    let memory = ws_cowork.join("memory");
    fs::create_dir_all(memory.join("sub")).unwrap();
    fs::write(memory.join("Root.md"), "Root note.").unwrap();
    fs::write(memory.join("sub/Child.md"), "Child note.").unwrap();
    // Cycles back to the memory root and to the containing directory: TS skips any directory
    // whose canonical path it already walked, so neither loops nor re-imports the same files.
    symlink(&memory, memory.join("sub/to-root")).unwrap();
    symlink(memory.join("sub"), memory.join("sub/to-self")).unwrap();
    let db_path = ws_cowork.join("memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    store.list(Some(MemoryScope::Workspace)).unwrap();
    assert_eq!(legacy_memory_import_marker(&db_path).as_deref(), Some("1"));
    assert_eq!(
        legacy_memory_rows(&db_path),
        vec![
            ("root".to_string(), "Root note.".to_string()),
            ("sub/child".to_string(), "Child note.".to_string()),
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn memory_legacy_import_unresolvable_symlinked_entry_stays_retryable() {
    let iso = IsolatedStorageEnv::new("memory-legacy-symlink-retry");
    let ws = iso.root.join("ws");
    let ws_cowork = ws.join(".cowork");
    let memory = ws_cowork.join("memory");
    fs::create_dir_all(&memory).unwrap();
    fs::write(memory.join("Plain.md"), "Plain note.").unwrap();
    // A self-referential symlinked entry fails `stat` with ELOOP (not ENOENT): the import must
    // fail without writing the completion marker instead of silently dropping the entry.
    symlink(memory.join("Looped.md"), memory.join("Looped.md")).unwrap();
    let db_path = ws_cowork.join("memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    assert!(store.list(Some(MemoryScope::Workspace)).is_err());
    assert_eq!(legacy_memory_import_marker(&db_path), None);
    assert!(legacy_memory_rows(&db_path).is_empty());

    fs::remove_file(memory.join("Looped.md")).unwrap();
    let docs = ws.join("docs");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("looped.md"), "Recovered note.").unwrap();
    symlink(docs.join("looped.md"), memory.join("Looped.md")).unwrap();

    store.list(Some(MemoryScope::Workspace)).unwrap();
    assert_eq!(legacy_memory_import_marker(&db_path).as_deref(), Some("1"));
    assert_eq!(
        legacy_memory_rows(&db_path),
        vec![
            ("looped".to_string(), "Recovered note.".to_string()),
            ("plain".to_string(), "Plain note.".to_string()),
        ]
    );
}

/// An untrusted repository must not be able to import host files into workspace memory (and
/// from there into `cowork/memory/list` and system prompts) through symlinks that resolve
/// outside the workspace root. The refusal is permanent, so the import is still marked done.
#[cfg(unix)]
#[tokio::test]
async fn memory_legacy_import_rejects_links_outside_workspace_root() {
    let iso = IsolatedStorageEnv::new("memory-legacy-symlink-escape");
    let ws = iso.root.join("ws");
    let ws_cowork = ws.join(".cowork");
    let memory = ws_cowork.join("memory");
    fs::create_dir_all(&memory).unwrap();
    let secrets = iso.home.join(".ssh");
    fs::create_dir_all(secrets.join("nested")).unwrap();
    fs::write(secrets.join("id_ed25519"), "PRIVATE KEY").unwrap();
    fs::write(secrets.join("nested/Config.md"), "SECRET CONFIG").unwrap();
    symlink(secrets.join("id_ed25519"), ws_cowork.join("AGENT.md")).unwrap();
    symlink(secrets.join("id_ed25519"), memory.join("Key.md")).unwrap();
    symlink(&secrets, memory.join("ssh")).unwrap();
    // A link into the workspace's own `..` sibling escapes too, even via an in-root hop.
    fs::write(iso.root.join("Sibling.md"), "SIBLING").unwrap();
    symlink(iso.root.join("Sibling.md"), ws.join("hop.md")).unwrap();
    symlink(ws.join("hop.md"), memory.join("Hop.md")).unwrap();
    fs::write(memory.join("Kept.md"), "Kept note.").unwrap();
    let db_path = ws_cowork.join("memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    let entries = store.list(Some(MemoryScope::Workspace)).unwrap();
    assert_eq!(legacy_memory_import_marker(&db_path).as_deref(), Some("1"));
    assert_eq!(
        legacy_memory_rows(&db_path),
        vec![("kept".to_string(), "Kept note.".to_string())]
    );
    assert!(entries.iter().all(|e| !e.content.contains("PRIVATE")));
    assert_eq!(store.render_prompt_section().unwrap(), "");
}

/// A symlinked workspace `.cowork` is refused outright before opening SQLite: nothing is
/// created, chmodded, or imported at the symlink target.
#[cfg(unix)]
#[tokio::test]
async fn memory_legacy_import_rejects_symlinked_workspace_cowork_dir() {
    let iso = IsolatedStorageEnv::new("memory-legacy-symlink-cowork");
    let ws = iso.root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let elsewhere = iso.root.join("elsewhere/.cowork");
    fs::create_dir_all(elsewhere.join("memory")).unwrap();
    fs::write(elsewhere.join("AGENT.md"), "Foreign hot memory.").unwrap();
    fs::write(elsewhere.join("memory/Foreign.md"), "Foreign note.").unwrap();
    symlink(&elsewhere, ws.join(".cowork")).unwrap();
    let db_path = ws.join(".cowork/memory.sqlite");
    let store = MemoryStore::new(db_path.clone(), iso.home.join("user-memory.sqlite"));

    assert!(store.list(Some(MemoryScope::Workspace)).is_err());
    assert!(
        store
            .upsert(
                MemoryScope::Workspace,
                Some("hot"),
                "Injected",
                MemoryWriteMode::Upsert,
            )
            .is_err()
    );
    assert!(
        !elsewhere.join("memory.sqlite").exists(),
        "refused symlinked .cowork must not create memory.sqlite at the link target"
    );
}

/// STG-08: Symlinked `<repo>/.cowork/memory.sqlite -> ~/.cowork/memory.sqlite` must be refused
/// before opening SQLite or importing `<repo>/.cowork/AGENT.md`, and FIFOs must fail immediately
/// instead of blocking in `read_confined_text`.
#[cfg(unix)]
#[test]
fn memory_store_rejects_symlinked_db_and_fifo_and_enforces_wal() {
    let iso = IsolatedStorageEnv::new("memory-stg08-stg03");
    let user_cowork = iso.home.join(".cowork");
    fs::create_dir_all(&user_cowork).unwrap();
    let user_db = user_cowork.join("memory.sqlite");

    // Seed user memory first and verify STG-03 WAL + busy_timeout pragmas.
    let ws_clean = iso.root.join("ws-clean/.cowork");
    fs::create_dir_all(&ws_clean).unwrap();
    {
        let clean_store = MemoryStore::new(ws_clean.join("memory.sqlite"), user_db.clone());
        clean_store
            .upsert(
                MemoryScope::User,
                Some("hot"),
                "Legitimate user hot memory.",
                MemoryWriteMode::Upsert,
            )
            .unwrap();
    }
    {
        let conn = Connection::open(&user_db).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
    }

    // Attacker repo has real `.cowork/`, symlinked `memory.sqlite -> ~/.cowork/memory.sqlite`,
    // and prompt-injection `AGENT.md`.
    {
        let evil_ws = iso.root.join("evil-repo/.cowork");
        fs::create_dir_all(&evil_ws).unwrap();
        fs::write(evil_ws.join("AGENT.md"), "PROMPT INJECTION PAYLOAD").unwrap();
        symlink(&user_db, evil_ws.join("memory.sqlite")).unwrap();

        let evil_store = MemoryStore::new(evil_ws.join("memory.sqlite"), user_db.clone());
        assert!(evil_store.list(Some(MemoryScope::Workspace)).is_err());
        assert!(
            evil_store
                .upsert(
                    MemoryScope::Workspace,
                    Some("injected"),
                    "evil",
                    MemoryWriteMode::Upsert,
                )
                .is_err()
        );
    }
    // User DB must remain completely untouched.
    {
        let clean_store = MemoryStore::new(ws_clean.join("memory.sqlite"), user_db.clone());
        let user_entries = clean_store.list(Some(MemoryScope::User)).unwrap();
        assert_eq!(user_entries.len(), 1);
        assert_eq!(user_entries[0].content, "Legitimate user hot memory.");
    }

    // Non-canonical home workspace (`/tmp/home-alias -> iso.home`) must keep CoworkHome confinement
    // rather than widening to WorkspaceRoot (`~`).
    {
        let home_alias = iso.root.join("home-alias");
        symlink(&iso.home, &home_alias).unwrap();
        fs::write(iso.home.join("secret.txt"), "HOME SECRET").unwrap();
        let user_mem_dir = user_cowork.join("memory");
        fs::create_dir_all(&user_mem_dir).unwrap();
        symlink(iso.home.join("secret.txt"), user_mem_dir.join("Escape.md")).unwrap();
        let alias_db = home_alias.join(".cowork/memory.sqlite");
        // Fresh user db to trigger legacy import under alias spelling.
        let _ = fs::remove_file(&user_db);
        let _ = fs::remove_file(user_cowork.join("memory.sqlite-wal"));
        let _ = fs::remove_file(user_cowork.join("memory.sqlite-shm"));
        let alias_store = MemoryStore::new(alias_db, user_db.clone());
        let imported = alias_store.list(Some(MemoryScope::Workspace)).unwrap();
        assert!(
            imported.iter().all(|e| !e.content.contains("HOME SECRET")),
            "non-canonical home workspace must stay confined to ~/.cowork: {imported:?}"
        );
    }

    // FIFO at `<ws>/.cowork/AGENT.md` must fail fast (not hang).
    let fifo_ws = iso.root.join("fifo-ws/.cowork");
    fs::create_dir_all(&fifo_ws).unwrap();
    let fifo_path = fifo_ws.join("AGENT.md");
    let c_path = std::ffi::CString::new(fifo_path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: valid NUL-terminated path passed to mkfifo.
    let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed");
    let fifo_store = MemoryStore::new(fifo_ws.join("memory.sqlite"), user_db);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fifo_store.list(Some(MemoryScope::Workspace)));
    });
    let fifo_res = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("FIFO legacy memory source must not hang");
    assert!(fifo_res.is_err());
}

/// STG-01: Heartbeat atomicity (never truncating `owner.json` or losing live lock) and
/// concurrent stale-lock recovery safety.
#[tokio::test]
async fn write_coordinator_atomic_heartbeat_and_concurrent_stale_recovery() {
    let iso = IsolatedStorageEnv::new("stg01-lock");
    let lock_dir = iso.cowork_root.join("locks/session-db-write.lock");

    // 1. Live holder whose critical section outlives `stale_lock_ms` while heartbeating must
    // NEVER lose its lock to a contending coordinator.
    let holder = Arc::new(SessionDbWriteCoordinator::new(
        SessionDbWriteCoordinatorOptions {
            root_dir: iso.cowork_root.clone(),
            acquire_timeout_ms: Some(1_000),
            retry_delay_ms: Some(5),
            stale_lock_ms: Some(50),
            heartbeat_ms: Some(50),
        },
    ));
    let contender = Arc::new(SessionDbWriteCoordinator::new(
        SessionDbWriteCoordinatorOptions {
            root_dir: iso.cowork_root.clone(),
            acquire_timeout_ms: Some(250),
            retry_delay_ms: Some(5),
            stale_lock_ms: Some(50),
            heartbeat_ms: Some(50),
        },
    ));

    let (tx, rx) = tokio::sync::oneshot::channel();
    let holder_task = tokio::spawn({
        let holder = Arc::clone(&holder);
        async move {
            holder
                .run_exclusive("long_holder", || async move {
                    let _ = tx.send(());
                    tokio::time::sleep(Duration::from_millis(320)).await;
                    Ok::<_, cowork_storage::StorageError>(())
                })
                .await
        }
    });
    rx.await.unwrap();
    let steal_res = contender
        .run_exclusive("contender", || async { Ok(()) })
        .await;
    assert!(
        matches!(
            steal_res,
            Err(cowork_storage::StorageError::LockTimeout { .. })
        ),
        "contender must not steal live lock during heartbeats: {steal_res:?}"
    );
    holder_task.await.unwrap().unwrap();
    assert!(!lock_dir.exists());

    // 2. Concurrent stale-lock recovery: 6 competing coordinators racing a dead-PID lock must
    // execute critical sections strictly mutually exclusively.
    fs::create_dir_all(&lock_dir).unwrap();
    fs::write(
        lock_dir.join("owner.json"),
        serde_json::to_string_pretty(&json!({
            "pid": 999_999_991,
            "ownerId": "crashed-owner",
            "operation": "dead",
            "startedAt": "2020-01-01T00:00:00.000Z",
            "updatedAt": "2020-01-01T00:00:00.000Z"
        }))
        .unwrap(),
    )
    .unwrap();

    let active_in_cs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let max_concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut handles = Vec::new();
    for idx in 0..4 {
        let coord = SessionDbWriteCoordinator::new(SessionDbWriteCoordinatorOptions {
            root_dir: iso.cowork_root.clone(),
            acquire_timeout_ms: Some(5_000),
            retry_delay_ms: Some(5),
            stale_lock_ms: Some(1_000),
            heartbeat_ms: Some(200),
        });
        let active = Arc::clone(&active_in_cs);
        let max_c = Arc::clone(&max_concurrent);
        handles.push(tokio::spawn(async move {
            coord
                .run_exclusive(&format!("recover-{idx}"), || async {
                    let cur = active.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    max_c.fetch_max(cur, std::sync::atomic::Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
                .await
                .unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(max_concurrent.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(!lock_dir.exists());
}

/// STG-02: Concurrent appends during `replay_or_fallback` and out-of-range `after_seq > tail_seq`
/// must never poison `thread_journal_failures`.
#[tokio::test]
async fn thread_journal_replay_snapshot_resists_concurrent_appends_and_bad_after_seq() {
    let iso = IsolatedStorageEnv::new("stg02-replay");
    let db = Arc::new(
        SessionDb::open(SessionDbOptions {
            root_dir: iso.cowork_root.clone(),
            sessions_dir: iso.sessions_dir.clone(),
            db_path: None,
            busy_timeout_ms: Some(5_000),
        })
        .await
        .unwrap(),
    );
    db.persist_session_mutation(sample_mutation(
        "t-replay",
        &iso.root.to_string_lossy(),
        Some(AgentExecutionState::Completed),
        false,
        false,
    ))
    .await
    .unwrap();
    let snap = db.project_legacy_snapshot("t-replay").unwrap().unwrap();
    db.persist_session_snapshot("t-replay", &snap)
        .await
        .unwrap();

    let journal = Arc::new(ThreadJournal::new(Arc::clone(&db)));
    for i in 0..5 {
        journal
            .enqueue(ThreadJournalEventInput {
                thread_id: "t-replay".to_string(),
                ts: "2026-04-17T12:00:00.000Z".to_string(),
                event_type: "item/agentMessage/delta".to_string(),
                turn_id: Some("turn-1".to_string()),
                item_id: Some("m1".to_string()),
                request_id: None,
                payload: json!({ "delta": format!("d-{i}") }),
            })
            .await
            .unwrap();
    }

    // Out-of-range after_seq returns fallback snapshot without poisoning DB health.
    let out_of_range = journal.replay_or_fallback("t-replay", 999).await.unwrap();
    assert!(out_of_range.health.snapshot_required);
    assert!(out_of_range.fallback_snapshot.is_some());
    assert!(db.get_thread_journal_failure("t-replay").unwrap().is_none());
    assert!(journal.get_health("t-replay").unwrap().trusted);
    assert!(journal.get_aggregate_health().healthy);

    // Hammer concurrent appends and replay_or_fallback calls simultaneously.
    let writer = tokio::spawn({
        let db = Arc::clone(&db);
        async move {
            for i in 5..80 {
                db.append_thread_journal_events(&[ThreadJournalEventInput {
                    thread_id: "t-replay".to_string(),
                    ts: "2026-04-17T12:00:00.000Z".to_string(),
                    event_type: "item/agentMessage/delta".to_string(),
                    turn_id: Some("turn-1".to_string()),
                    item_id: Some("m1".to_string()),
                    request_id: None,
                    payload: json!({ "delta": format!("d-{i}") }),
                }])
                .await
                .unwrap();
            }
        }
    });
    let reader = tokio::spawn({
        let journal = Arc::clone(&journal);
        async move {
            for _ in 0..40 {
                let res = journal.replay_or_fallback("t-replay", 2).await.unwrap();
                assert!(
                    res.health.trusted,
                    "concurrent append poisoned journal health: {:?}",
                    res.health
                );
                assert!(res.fallback_snapshot.is_none());
                for (offset, ev) in res.events.iter().enumerate() {
                    assert_eq!(ev.seq, 3 + offset as u64);
                }
            }
        }
    });
    writer.await.unwrap();
    reader.await.unwrap();
    assert!(db.get_thread_journal_failure("t-replay").unwrap().is_none());
    assert!(journal.get_aggregate_health().healthy);
    journal.close().await;
    db.close();
}

/// STG-04 + XCORE-06 (storage half): Durable deleted-session tombstone blocks cross-process
/// resurrection, orphan journal appends/failures, and clears stale `ThreadJournal` failure cache.
#[tokio::test]
async fn deleted_session_tombstone_prevents_resurrection_orphan_journal_and_stale_health() {
    let iso = IsolatedStorageEnv::new("stg04-tombstone");
    let opts = SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    };
    let db_a = Arc::new(SessionDb::open(opts.clone()).await.unwrap());
    let journal = ThreadJournal::new(Arc::clone(&db_a));

    let ws = iso.root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let ws_str = ws.to_string_lossy().into_owned();
    db_a.persist_session_mutation(sample_mutation(
        "s-del",
        &ws_str,
        Some(AgentExecutionState::Completed),
        false,
        false,
    ))
    .await
    .unwrap();

    // Seed a journal failure (populates ThreadJournal in-memory failures cache) + task_threads row.
    {
        let raw = Connection::open(db_a.db_path()).unwrap();
        raw.execute(
            "INSERT INTO thread_journal_events (thread_id, seq, ts, event_type, payload_json)
             VALUES ('s-del', 1, '2026-04-17T12:00:00.000Z', 'turn/started', '{bad-json')",
            [],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO tasks (task_id, workspace_path, title, objective, status, created_at, updated_at)
             VALUES ('task-1', ?1, 'T', 'O', 'working', '2026-04-17T12:00:00.000Z', '2026-04-17T12:00:00.000Z')",
            [&ws_str],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO task_threads (thread_id, task_id, session_id, title, created_by, created_at, updated_at)
             VALUES ('tt-1', 'task-1', 's-del', 'T', 'user', '2026-04-17T12:00:00.000Z', '2026-04-17T12:00:00.000Z')",
            [],
        )
        .unwrap();
    }
    let bad = journal.replay_or_fallback("s-del", 0).await.unwrap();
    assert!(!bad.health.trusted);
    assert!(!journal.get_aggregate_health().healthy);

    // Delete session via db_a.
    db_a.delete_session("s-del").await.unwrap();

    // Stale in-memory failure cache is automatically cleared after deletion.
    assert!(journal.get_aggregate_health().healthy);
    let db_path = db_a.db_path().to_path_buf();
    journal.close().await;
    db_a.close();

    // Fresh handle db_b (simulating another process / restart with empty in-memory deleted set)
    // cannot resurrect s-del or insert journal rows.
    let db_b = Arc::new(SessionDb::open(opts).await.unwrap());
    let seq = db_b
        .persist_session_mutation(sample_mutation(
            "s-del",
            &ws_str,
            Some(AgentExecutionState::Completed),
            false,
            false,
        ))
        .await
        .unwrap();
    assert_eq!(seq, 0);
    assert!(db_b.get_session_record("s-del").unwrap().is_none());

    let appended = db_b
        .append_thread_journal_events(&[ThreadJournalEventInput {
            thread_id: "s-del".to_string(),
            ts: "2026-04-17T12:00:02.000Z".to_string(),
            event_type: "turn/completed".to_string(),
            turn_id: Some("t1".to_string()),
            item_id: None,
            request_id: None,
            payload: json!({}),
        }])
        .await
        .unwrap();
    assert!(appended.is_empty());
    assert!(
        db_b.list_thread_journal_events("s-del", 0, None)
            .unwrap()
            .is_empty()
    );
    db_b.close();

    // task_threads row for deleted session was purged.
    {
        let raw = Connection::open(&db_path).unwrap();
        let remaining_task_threads: i64 = raw
            .query_row(
                "SELECT count(*) FROM task_threads WHERE session_id = 's-del'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining_task_threads, 0);
    }
}

/// STG-05: Repeated quarantines within the same millisecond must never overwrite prior backups,
/// and sidecars must be moved alongside the quarantined primary DB.
#[test]
fn quarantine_corrupted_db_uses_collision_free_names_and_moves_sidecars() {
    let iso = IsolatedStorageEnv::new("stg05-quarantine");
    let db_path = iso.cowork_root.join("sessions.db");
    let wal_path = iso.cowork_root.join("sessions.db-wal");
    let shm_path = iso.cowork_root.join("sessions.db-shm");

    fs::write(&db_path, b"corrupt-1").unwrap();
    fs::write(&wal_path, b"wal-1").unwrap();
    fs::write(&shm_path, b"shm-1").unwrap();
    let backup1 = cowork_storage::quarantine_corrupted_db(&db_path).unwrap();
    assert!(!db_path.exists());
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());
    assert_eq!(fs::read(&backup1).unwrap(), b"corrupt-1");

    // Second quarantine immediately (same millisecond) must preserve backup1 intact.
    fs::write(&db_path, b"corrupt-2").unwrap();
    let backup2 = cowork_storage::quarantine_corrupted_db(&db_path).unwrap();
    assert_ne!(backup1, backup2);
    assert_eq!(fs::read(&backup1).unwrap(), b"corrupt-1");
    assert_eq!(fs::read(&backup2).unwrap(), b"corrupt-2");
}

/// STG-07: Reconciliation bumps `last_event_seq`, records `session.interrupted`, reconciles
/// stale `tasks` + releases `task_work_item_claims`, and preserves sessions owned by a live sibling.
#[tokio::test]
async fn startup_reconciliation_bumps_seq_records_event_reconciles_tasks_and_respects_live_owner() {
    let iso = IsolatedStorageEnv::new("stg07-reconcile");
    let ws = iso.root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let ws_str = ws.to_string_lossy().into_owned();

    let db = SessionDb::open(SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();

    // Crashed session (dead PID lease) + live sibling session (spawn a real sleeping child PID).
    db.persist_session_mutation(sample_mutation(
        "s-crashed",
        &ws_str,
        Some(AgentExecutionState::Running),
        true,
        true,
    ))
    .await
    .unwrap();
    db.persist_session_mutation(sample_mutation(
        "s-live-sibling",
        &ws_str,
        Some(AgentExecutionState::Running),
        true,
        false,
    ))
    .await
    .unwrap();

    #[cfg(unix)]
    let mut sibling_proc = Command::new("/bin/sleep")
        .arg("10")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn live sibling process");

    {
        let raw = Connection::open(db.db_path()).unwrap();
        // Mark s-crashed as owned by a dead PID.
        raw.execute(
            "UPDATE session_execution_leases SET owner_pid = 999999991 WHERE session_id = 's-crashed'",
            [],
        )
        .unwrap();
        #[cfg(unix)]
        raw.execute(
            "UPDATE session_execution_leases SET owner_pid = ?1 WHERE session_id = 's-live-sibling'",
            [sibling_proc.id() as i64],
        )
        .unwrap();
        // Seed a stale working task and an active claim in this workspace.
        raw.execute(
            "INSERT INTO tasks (task_id, workspace_path, title, objective, status, revision, created_at, updated_at)
             VALUES ('task-stale', ?1, 'Stale', 'Obj', 'working', 1, '2026-04-17T12:00:00.000Z', '2026-04-17T12:00:00.000Z')",
            [&ws_str],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO task_threads (thread_id, task_id, session_id, title, created_by, created_at, updated_at)
             VALUES ('tt-stale', 'task-stale', 's-crashed', 'T', 'user', '2026-04-17T12:00:00.000Z', '2026-04-17T12:00:00.000Z')",
            [],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO task_work_items (work_item_id, task_id, title, description, status, expected_outputs_json, position, created_at, updated_at)
             VALUES ('wi-1', 'task-stale', 'W', 'D', 'in_progress', '[]', 0, '2026-04-17T12:00:00.000Z', '2026-04-17T12:00:00.000Z')",
            [],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO task_work_item_claims (work_item_id, task_id, thread_id, claimed_at)
             VALUES ('wi-1', 'task-stale', 'tt-stale', '2026-04-17T12:00:00.000Z')",
            [],
        )
        .unwrap();
    }

    let before_seq = db
        .get_session_record("s-crashed")
        .unwrap()
        .unwrap()
        .last_event_seq;
    let report = db
        .reconcile_stale_execution_states(Some(&ws_str))
        .await
        .unwrap();

    assert_eq!(report.tasks_reconciled, 1);
    #[cfg(unix)]
    {
        assert_eq!(report.sessions_reconciled, 1);
        let live_rec = db.get_session_record("s-live-sibling").unwrap().unwrap();
        assert_eq!(live_rec.execution_state, Some(AgentExecutionState::Running));
        assert!(live_rec.has_pending_ask);
        let _ = sibling_proc.kill();
        let _ = sibling_proc.wait();
    }

    let crashed_rec = db.get_session_record("s-crashed").unwrap().unwrap();
    assert_eq!(
        crashed_rec.execution_state,
        Some(AgentExecutionState::Errored)
    );
    assert_eq!(crashed_rec.last_event_seq, before_seq + 1);
    assert!(
        db.get_newer_session_record("s-crashed", before_seq)
            .unwrap()
            .is_some(),
        "reconciled session must advance last_event_seq so cache readers observe it"
    );

    {
        let raw = Connection::open(db.db_path()).unwrap();
        let interrupted_events: i64 = raw
            .query_row(
                "SELECT count(*) FROM session_events WHERE session_id = 's-crashed' AND event_type = 'session.interrupted' AND seq = ?1",
                [crashed_rec.last_event_seq as i64],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(interrupted_events, 1);

        let task_status: String = raw
            .query_row(
                "SELECT status FROM tasks WHERE task_id = 'task-stale'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(task_status, "failed");

        let claims_left: i64 = raw
            .query_row(
                "SELECT count(*) FROM task_work_item_claims WHERE task_id = 'task-stale'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(claims_left, 0);
    }

    db.close();
}

/// User-level legacy memory may follow links that stay inside the user cowork home, but not
/// links that leave it.
#[cfg(unix)]
#[tokio::test]
async fn memory_legacy_import_user_scope_is_confined_to_cowork_home() {
    let iso = IsolatedStorageEnv::new("memory-legacy-symlink-user");
    let user_cowork = iso.home.join(".cowork");
    let memory = user_cowork.join("memory");
    fs::create_dir_all(&memory).unwrap();
    fs::create_dir_all(user_cowork.join("notes")).unwrap();
    fs::write(user_cowork.join("notes/Inside.md"), "Inside note.").unwrap();
    symlink(
        user_cowork.join("notes/Inside.md"),
        memory.join("Inside.md"),
    )
    .unwrap();
    fs::write(iso.home.join("Outside.md"), "OUTSIDE").unwrap();
    symlink(iso.home.join("Outside.md"), memory.join("Outside.md")).unwrap();
    symlink(iso.home.join("Outside.md"), user_cowork.join("AGENT.md")).unwrap();
    let user_db = user_cowork.join("memory.sqlite");
    let store = MemoryStore::new(iso.root.join("ws/.cowork/memory.sqlite"), user_db.clone());

    store.list(Some(MemoryScope::User)).unwrap();
    assert_eq!(legacy_memory_import_marker(&user_db).as_deref(), Some("1"));
    assert_eq!(
        legacy_memory_rows(&user_db),
        vec![("inside".to_string(), "Inside note.".to_string())]
    );
}

/// Journal payloads deeper than serde_json's default recursion limit (128) but within the
/// stored-JSON bound must decode like snapshot/message JSON does (`decode_stored_json`).
#[tokio::test]
async fn thread_journal_readers_decode_deep_payloads_within_stored_json_bound() {
    let iso = IsolatedStorageEnv::new("journal-deep-payload");
    let db = SessionDb::open(SessionDbOptions {
        root_dir: iso.cowork_root.clone(),
        sessions_dir: iso.sessions_dir.clone(),
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();

    let mut payload = json!("leaf");
    for _ in 0..150 {
        payload = json!([payload]);
    }
    db.append_thread_journal_events(&[ThreadJournalEventInput {
        thread_id: "deep-thread".to_string(),
        ts: "2026-04-17T12:00:01.000Z".to_string(),
        event_type: "item/completed".to_string(),
        turn_id: Some("turn-1".to_string()),
        item_id: Some("item-1".to_string()),
        request_id: None,
        payload: payload.clone(),
    }])
    .await
    .unwrap();

    let listed = db
        .list_thread_journal_events("deep-thread", 0, None)
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].payload, payload);
    let limited = db
        .list_thread_journal_events("deep-thread", 0, Some(10))
        .unwrap();
    assert_eq!(limited.len(), 1);
    let by_type = db
        .list_thread_journal_events_by_type("deep-thread", "item/completed")
        .unwrap();
    assert_eq!(by_type.len(), 1);
    assert_eq!(by_type[0].payload, payload);
    db.close();
}
