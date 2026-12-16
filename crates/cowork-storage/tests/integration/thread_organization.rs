use std::fs;
use std::path::PathBuf;

use cowork_config::ProviderName;
use cowork_storage::{
    AgentExecutionState, PersistedSessionMutation, PersistedSessionSnapshotData, SessionDb,
    SessionDbOptions, SessionKind, SessionPersistenceStatus, SessionTitleSource, StorageError,
    UpsertThreadSectionInput,
};
use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::TempDir;

struct TestDb {
    _dir: TempDir,
    db: SessionDb,
    db_path: PathBuf,
    root_dir: PathBuf,
    sessions_dir: PathBuf,
}

impl TestDb {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root_dir = dir.path().join("cowork");
        let sessions_dir = root_dir.join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let db_path = root_dir.join("sessions.db");
        let db = SessionDb::open(SessionDbOptions {
            root_dir: root_dir.clone(),
            sessions_dir: sessions_dir.clone(),
            db_path: None,
            busy_timeout_ms: Some(5_000),
        })
        .await
        .unwrap();
        Self {
            _dir: dir,
            db,
            db_path,
            root_dir,
            sessions_dir,
        }
    }

    async fn reopen(&mut self) {
        self.db.close();
        self.db = SessionDb::open(SessionDbOptions {
            root_dir: self.root_dir.clone(),
            sessions_dir: self.sessions_dir.clone(),
            db_path: None,
            busy_timeout_ms: Some(5_000),
        })
        .await
        .unwrap();
    }

    async fn insert_thread(&self, thread_id: &str, working_directory: &str) {
        let now = "2026-05-01T12:00:00.000Z".to_string();
        self.db
            .persist_session_mutation(PersistedSessionMutation {
                session_id: thread_id.to_owned(),
                event_type: "session.created".to_owned(),
                event_ts: Some(now.clone()),
                direction: Some("system".to_owned()),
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
                    effective_model: Some("gemini-3-flash-preview".to_owned()),
                    requested_reasoning_effort: None,
                    effective_reasoning_effort: None,
                    execution_state: Some(AgentExecutionState::Completed),
                    last_message_preview: Some(format!("Preview {thread_id}")),
                    title: format!("Thread {thread_id}"),
                    title_source: SessionTitleSource::Default,
                    title_model: None,
                    provider: ProviderName::Google,
                    model: "gemini-3-flash-preview".to_owned(),
                    working_directory: working_directory.to_owned(),
                    output_directory: None,
                    uploads_directory: None,
                    provider_options: None,
                    sandbox: None,
                    enable_mcp: false,
                    backups_enabled_override: None,
                    created_at: now.clone(),
                    updated_at: now,
                    status: SessionPersistenceStatus::Active,
                    has_pending_ask: false,
                    has_pending_approval: false,
                    system_prompt: "You are a helpful coworker.".to_owned(),
                    messages: vec![json!({ "role": "user", "content": "Hello" })],
                    last_memory_generated_index: Some(0),
                    provider_state: None,
                    todos: vec![],
                    harness_context: None,
                    cost_tracker: None,
                },
            })
            .await
            .unwrap();
    }

    fn mark_task_owned(&self, thread_id: &str) {
        let conn = Connection::open(&self.db_path).unwrap();
        let now = "2026-05-01T12:00:00.000Z";
        conn.execute(
            "INSERT INTO tasks (
               task_id, workspace_path, title, objective, status, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, 'working', ?5, ?5)",
            params![
                format!("task-{thread_id}"),
                "/projects/alpha",
                "Task",
                "Objective",
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_threads (
               thread_id, task_id, session_id, title, created_by, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?3, 'test', ?4, ?4)",
            params![
                format!("task-thread-{thread_id}"),
                format!("task-{thread_id}"),
                thread_id,
                now
            ],
        )
        .unwrap();
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        self.db.close();
    }
}

fn section_input(
    section_id: &str,
    project_path: &str,
    name: &str,
    position: Option<i64>,
) -> UpsertThreadSectionInput {
    UpsertThreadSectionInput {
        section_id: section_id.to_owned(),
        project_path: project_path.to_owned(),
        name: name.to_owned(),
        position,
    }
}

#[tokio::test]
async fn migration_29_preserves_legacy_metadata_defaults_and_seeds_revision() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("sessions.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
               version INTEGER PRIMARY KEY,
               applied_at TEXT NOT NULL
             );
             CREATE TABLE thread_metadata (
               thread_id TEXT PRIMARY KEY,
               pinned INTEGER NOT NULL DEFAULT 0,
               pinned_at TEXT NULL,
               archived INTEGER NOT NULL DEFAULT 0,
               archived_at TEXT NULL,
               updated_at TEXT NOT NULL
             );
             INSERT INTO thread_metadata (
               thread_id, pinned, pinned_at, archived, archived_at, updated_at
             ) VALUES ('legacy-thread', 1, '2026-04-01T00:00:00.000Z', 0, NULL,
                       '2026-04-01T00:00:00.000Z');",
        )
        .unwrap();
        for version in (1..=28).filter(|version| !(13..=15).contains(version)) {
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, '2026-04-01T00:00:00.000Z')",
                params![version],
            )
            .unwrap();
        }
    }

    let root_dir = dir.path().join("cowork");
    let sessions_dir = root_dir.join("sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    let db = SessionDb::open(SessionDbOptions {
        root_dir,
        sessions_dir,
        db_path: Some(db_path.clone()),
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap();

    assert!(db.applied_migration_versions().unwrap().contains(&29));
    assert_eq!(db.get_thread_organization_revision().unwrap(), 0);
    {
        let conn = Connection::open(&db_path).unwrap();
        let defaults: (Option<String>, Option<String>, Option<String>, i64, i64) = conn
            .query_row(
                "SELECT project_id, project_path, section_id, unread, pinned
                 FROM thread_metadata WHERE thread_id = 'legacy-thread'",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(defaults, (None, None, None, 0, 1));
    }
}

#[tokio::test]
async fn project_override_controls_effective_listing_without_changing_cwd() {
    let env = TestDb::new().await;
    env.insert_thread("thread-alpha", "/projects/alpha").await;

    let initial = env
        .db
        .list_root_thread_summaries(Some("/projects/alpha"))
        .unwrap()
        .rows;
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].project_path, "/projects/alpha");
    assert_eq!(initial[0].project_id, None);
    assert_eq!(initial[0].metadata.project_path, None);

    let metadata = env
        .db
        .set_thread_project_override(
            "thread-alpha",
            Some("project-beta".to_owned()),
            Some("/projects/beta".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(metadata.project_id.as_deref(), Some("project-beta"));
    assert_eq!(metadata.project_path.as_deref(), Some("/projects/beta"));
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 1);

    let beta_rows = env
        .db
        .list_root_thread_summaries(Some("/projects/beta"))
        .unwrap()
        .rows;
    assert_eq!(beta_rows.len(), 1);
    assert_eq!(beta_rows[0].working_directory, "/projects/alpha");
    assert_eq!(beta_rows[0].project_path, "/projects/beta");
    assert_eq!(beta_rows[0].project_id.as_deref(), Some("project-beta"));
    let alpha = env
        .db
        .list_root_thread_summaries(Some("/projects/alpha"))
        .unwrap();
    assert!(alpha.rows.is_empty());
    // A loaded chat still running in alpha must stay out of alpha's listing.
    assert!(!alpha.includes_live_without_row("thread-alpha", "/projects/alpha"));
    assert!(alpha.includes_live_without_row("unsaved-thread", "/projects/alpha"));
    assert_eq!(
        env.db
            .get_session_record("thread-alpha")
            .unwrap()
            .unwrap()
            .working_directory,
        "/projects/alpha"
    );

    env.db
        .set_thread_project_override("thread-alpha", None, None)
        .await
        .unwrap();
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 2);
    let inherited = env
        .db
        .list_root_thread_summaries(Some("/projects/alpha"))
        .unwrap()
        .rows;
    assert_eq!(inherited.len(), 1);
    assert_eq!(inherited[0].project_path, "/projects/alpha");
    assert_eq!(inherited[0].metadata.project_path, None);
}

#[tokio::test]
async fn unread_persists_for_cold_threads_and_revision_tracks_mutations() {
    let mut env = TestDb::new().await;
    env.insert_thread("cold-thread", "/projects/alpha").await;
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 0);

    env.db.set_thread_unread("cold-thread", true).await.unwrap();
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 1);
    env.reopen().await;

    assert!(
        env.db
            .get_thread_metadata("cold-thread")
            .unwrap()
            .unwrap()
            .unread
    );
    let rows = env.db.list_root_thread_summaries(None).unwrap().rows;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].unread);
    assert!(rows[0].metadata.unread);

    env.db
        .set_thread_unread("cold-thread", false)
        .await
        .unwrap();
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 2);
    assert!(
        !env.db
            .get_thread_metadata("cold-thread")
            .unwrap()
            .unwrap()
            .unread
    );
}

#[tokio::test]
async fn sections_upsert_idempotently_renumber_and_delete() {
    let env = TestDb::new().await;
    let project = "/projects/alpha";

    let first = env
        .db
        .upsert_thread_section(section_input("section-a", project, "First", None))
        .await
        .unwrap();
    env.db
        .upsert_thread_section(section_input("section-b", project, "Second", None))
        .await
        .unwrap();
    env.db
        .upsert_thread_section(section_input("section-c", project, "Third", Some(1)))
        .await
        .unwrap();
    let ordered = env.db.list_thread_sections(project).unwrap();
    assert_eq!(
        ordered
            .iter()
            .map(|section| section.section_id.as_str())
            .collect::<Vec<_>>(),
        vec!["section-a", "section-c", "section-b"]
    );
    assert_eq!(
        ordered
            .iter()
            .map(|section| section.position)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 3);

    let repeated = env
        .db
        .upsert_thread_section(section_input("section-a", project, "First", None))
        .await
        .unwrap();
    assert_eq!(repeated.position, 0);
    assert_eq!(repeated.created_at, first.created_at);
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 4);

    let renamed = env
        .db
        .upsert_thread_section(section_input("section-a", project, "Renamed", None))
        .await
        .unwrap();
    assert_eq!(renamed.name, "Renamed");
    assert_eq!(renamed.created_at, first.created_at);
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 5);

    assert!(
        !env.db
            .delete_thread_section(project, "missing-section")
            .await
            .unwrap()
    );
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 5);
    assert!(
        env.db
            .delete_thread_section(project, "section-b")
            .await
            .unwrap()
    );
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 6);
    let remaining = env.db.list_thread_sections(project).unwrap();
    assert_eq!(remaining.len(), 2);
    assert_eq!(remaining[0].section_id, "section-a");
    assert_eq!(remaining[1].section_id, "section-c");
    assert_eq!(remaining[1].position, 1);
}

#[tokio::test]
async fn section_validation_and_uniqueness_are_scoped_to_project() {
    let env = TestDb::new().await;
    let project = "/projects/alpha";
    for input in [
        section_input("../unsafe", project, "Safe", None),
        section_input("bad id", project, "Safe", None),
        section_input("section-a", project, "   ", None),
        section_input("section-a", project, &"x".repeat(81), None),
        section_input(
            "section-a",
            project,
            &format!("bad{}name", char::from_u32(10).unwrap()),
            None,
        ),
        section_input(
            "section-a",
            project,
            &format!("{}bad", char::from_u32(9).unwrap()),
            None,
        ),
        section_input("section-a", project, "Safe", Some(-1)),
    ] {
        assert!(matches!(
            env.db.upsert_thread_section(input).await,
            Err(StorageError::Validation { .. })
        ));
    }
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 0);

    env.db
        .upsert_thread_section(section_input("section-a", project, "Work", None))
        .await
        .unwrap();
    assert!(matches!(
        env.db
            .upsert_thread_section(section_input("section-b", project, "work", None))
            .await,
        Err(StorageError::Conflict(_))
    ));
    env.db
        .upsert_thread_section(section_input("section-b", "/projects/beta", "Work", None))
        .await
        .unwrap();
    assert!(matches!(
        env.db
            .upsert_thread_section(section_input("section-a", "/projects/beta", "Moved", None))
            .await,
        Err(StorageError::Conflict(_))
    ));
    assert!(matches!(
        env.db
            .delete_thread_section("/projects/beta", "section-a")
            .await,
        Err(StorageError::Conflict(_))
    ));
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 2);
    assert_eq!(env.db.list_thread_sections(project).unwrap().len(), 1);
    assert_eq!(
        env.db.list_thread_sections("/projects/beta").unwrap().len(),
        1
    );
}

#[tokio::test]
async fn section_limit_allows_updates_at_capacity_but_rejects_new_sections() {
    let env = TestDb::new().await;
    let project = "/projects/alpha";
    {
        let conn = Connection::open(&env.db_path).unwrap();
        for index in 0..100 {
            conn.execute(
                "INSERT INTO thread_sections (
                   section_id, project_path, name, position, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, '2026-05-01T00:00:00.000Z', '2026-05-01T00:00:00.000Z')",
                params![
                    format!("section-{index}"),
                    project,
                    format!("Section {index}"),
                    index
                ],
            )
            .unwrap();
        }
    }

    assert!(matches!(
        env.db
            .upsert_thread_section(section_input("overflow", project, "Overflow", None))
            .await,
        Err(StorageError::Validation { .. })
    ));
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 0);
    env.db
        .upsert_thread_section(section_input("section-0", project, "Updated", None))
        .await
        .unwrap();
    assert_eq!(env.db.list_thread_sections(project).unwrap().len(), 100);
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 1);
}

#[tokio::test]
async fn section_assignment_rejects_cross_project_and_delete_clears_threads() {
    let env = TestDb::new().await;
    env.insert_thread("thread-alpha", "/projects/alpha").await;
    env.db
        .upsert_thread_section(section_input(
            "beta-section",
            "/projects/beta",
            "Beta",
            None,
        ))
        .await
        .unwrap();
    assert!(matches!(
        env.db
            .set_thread_section("thread-alpha", Some("beta-section".to_owned()))
            .await,
        Err(StorageError::Conflict(_))
    ));
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 1);

    env.db
        .upsert_thread_section(section_input(
            "alpha-section",
            "/projects/alpha",
            "Alpha",
            None,
        ))
        .await
        .unwrap();
    let assigned = env
        .db
        .set_thread_section("thread-alpha", Some("alpha-section".to_owned()))
        .await
        .unwrap();
    assert_eq!(assigned.section_id.as_deref(), Some("alpha-section"));
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 3);

    assert!(
        env.db
            .delete_thread_section("/projects/alpha", "alpha-section")
            .await
            .unwrap()
    );
    let cleared = env.db.get_thread_metadata("thread-alpha").unwrap().unwrap();
    assert_eq!(cleared.section_id, None);
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 4);
    assert!(
        !env.db
            .delete_thread_section("/projects/alpha", "alpha-section")
            .await
            .unwrap()
    );
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 4);
    assert!(matches!(
        env.db
            .set_thread_section("thread-alpha", Some("missing-section".to_owned()))
            .await,
        Err(StorageError::NotFound(_))
    ));
    assert_eq!(env.db.get_thread_organization_revision().unwrap(), 4);

    env.db
        .upsert_thread_section(section_input(
            "alpha-section",
            "/projects/alpha",
            "Alpha",
            None,
        ))
        .await
        .unwrap();
    env.db
        .set_thread_section("thread-alpha", Some("alpha-section".to_owned()))
        .await
        .unwrap();
    let moved = env
        .db
        .set_thread_project_override(
            "thread-alpha",
            Some("project-beta".to_owned()),
            Some("/projects/beta".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(moved.section_id, None);
}

#[tokio::test]
async fn root_listing_keeps_task_owned_threads_excluded() {
    let env = TestDb::new().await;
    env.insert_thread("normal-thread", "/projects/alpha").await;
    env.insert_thread("task-thread", "/projects/alpha").await;
    env.mark_task_owned("task-thread");
    env.db.set_thread_unread("task-thread", true).await.unwrap();

    let rows = env.db.list_root_thread_summaries(None).unwrap().rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session.session_id, "normal-thread");
}
