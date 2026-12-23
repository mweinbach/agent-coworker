//! The Blood port (`blood/storage`) and this crate open the same `sessions.db`.
//!
//! `fixtures/interop` holds one database from each build, copied while it was open, so its last
//! session is only in the `-wal` file, as after a crash. It also has the memories each build saved.
//! `blood/storage/src/interop_tests.blood` reads what Rust saved. Set
//! `COWORK_WRITE_INTEROP_FIXTURE=1` to write that again.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cowork_storage::{
    MemoryScope, MemoryStore, MemoryWriteMode, PersistedSessionSnapshotData, SessionDb,
    SessionDbOptions, ThreadJournal, ThreadJournalEventInput, lock_database_path_for,
};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::storage_contracts::sample_mutation;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(name)
}

async fn open(root: &Path) -> SessionDb {
    let sessions_dir = root.join("sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    SessionDb::open(SessionDbOptions {
        root_dir: root.to_path_buf(),
        sessions_dir,
        db_path: None,
        busy_timeout_ms: Some(5_000),
    })
    .await
    .unwrap()
}

async fn add_session(db: &SessionDb, id: &str) {
    db.persist_session_mutation(sample_mutation(id, "/workspace", None, false, false))
        .await
        .unwrap();
}

const T0: &str = "2026-04-17T12:00:00.000Z";

/// A session that uses every field. `full_session` in `interop_tests.blood` is the same.
fn full_session(id: &str) -> PersistedSessionSnapshotData {
    serde_json::from_value(json!({
        "sessionKind": "agent",
        "parentSessionId": "parent",
        "role": "worker",
        "mode": "collaborative",
        "depth": 2,
        "nickname": "Ada",
        "taskType": "research",
        "targetPaths": ["a", "b/c"],
        "profile": { "id": "x" },
        "requestedModel": "r",
        "effectiveModel": "e",
        "requestedReasoningEffort": "low",
        "effectiveReasoningEffort": "high",
        "executionState": "completed",
        "lastMessagePreview": "hi 👋",
        "title": format!("Session {id}"),
        "titleSource": "heuristic",
        "titleModel": "tm",
        "provider": "codex-cli",
        "model": "m",
        "workingDirectory": "/w",
        "outputDirectory": "/o",
        "uploadsDirectory": "/u",
        "providerOptions": { "n": 1.5 },
        "sandbox": { "mode": "read-only", "network": false, "requireBackend": true },
        "enableMcp": true,
        "backupsEnabledOverride": false,
        "createdAt": T0,
        "updatedAt": T0,
        "status": "active",
        "hasPendingAsk": true,
        "hasPendingApproval": true,
        "systemPrompt": "prompt",
        "messages": [{ "role": "user", "content": "hi 👋" }, { "role": "assistant" }],
        "lastMemoryGeneratedIndex": 1,
        "providerState": [1],
        "todos": [{ "t": 1 }],
        "harnessContext": { "h": null },
        "costTracker": { "c": 0 },
    }))
    .unwrap()
}

fn full_snapshot(id: &str) -> Value {
    json!({
        "title": id,
        "updatedAt": T0,
        "hasPendingAsk": true,
        "taskType": null,
        "targetPaths": null,
        "profile": null,
    })
}

fn item_payload() -> Value {
    json!({ "text": "hi 👋", "n": [1, null] })
}

/// Saves the session, its snapshot and a turn that never ended.
async fn save_full(db: &SessionDb, id: &str) {
    let mut mutation = sample_mutation(id, "/w", None, false, false);
    mutation.snapshot = full_session(id);
    db.persist_session_mutation(mutation).await.unwrap();
    db.persist_session_snapshot(id, &full_snapshot(id))
        .await
        .unwrap();
    let started = ThreadJournalEventInput {
        thread_id: id.to_string(),
        ts: T0.to_string(),
        event_type: "turn/started".to_string(),
        turn_id: Some("t1".to_string()),
        item_id: None,
        request_id: None,
        payload: json!({ "n": 1 }),
    };
    let item = ThreadJournalEventInput {
        event_type: "item/completed".to_string(),
        item_id: Some("i1".to_string()),
        request_id: Some("r1".to_string()),
        payload: item_payload(),
        ..started.clone()
    };
    db.append_thread_journal_events(&[started, item])
        .await
        .unwrap();
}

/// Checks a session Blood saved with the same content as `save_full`.
async fn check_full(db: &Arc<SessionDb>, id: &str) {
    let record = db.get_session_record(id).unwrap().expect("Blood's session");
    let mut saved = serde_json::to_value(&record).unwrap();
    let fields = saved.as_object_mut().unwrap();
    assert_eq!(fields.remove("sessionId"), Some(json!(id)));
    assert_eq!(fields.remove("messageCount"), Some(json!(2)));
    assert_eq!(fields.remove("lastEventSeq"), Some(json!(1)));
    assert_eq!(saved, serde_json::to_value(full_session(id)).unwrap());
    assert_eq!(
        db.get_session_snapshot(id).unwrap(),
        Some(full_snapshot(id))
    );

    let journal = ThreadJournal::new(Arc::clone(db));
    let replay = journal.replay_or_fallback(id, 0).await.unwrap();
    assert!(replay.fallback_snapshot.is_none());
    assert_eq!(replay.events.len(), 2);
    let item = &replay.events[1];
    assert_eq!(item.seq, 2);
    assert_eq!(item.event_type, "item/completed");
    assert_eq!(item.turn_id.as_deref(), Some("t1"));
    assert_eq!(item.item_id.as_deref(), Some("i1"));
    assert_eq!(item.request_id.as_deref(), Some("r1"));
    assert_eq!(item.payload, item_payload());
}

async fn check_blood_database(with_wal: bool, expected_sessions: &[&str]) {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("sessions.db");
    fs::copy(fixture("blood.db"), &path).unwrap();
    if with_wal {
        fs::copy(fixture("blood.db-wal"), home.path().join("sessions.db-wal")).unwrap();
    }

    let db = Arc::new(open(home.path()).await);
    let expected: BTreeSet<u32> = (1..=12).chain(16..=29).collect();
    assert_eq!(db.applied_migration_versions().unwrap(), expected);
    for id in expected_sessions {
        check_full(&db, id).await;
    }
    // The turns Blood left open are closed, and with them the questions they were waiting for.
    db.reconcile_stale_execution_states(None).await.unwrap();
    let record = db.get_session_record("blood-closed").unwrap().unwrap();
    assert!(!record.has_pending_ask);
    let closed = db
        .list_thread_journal_events("blood-closed", 2, None)
        .unwrap();
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].event_type, "turn/completed");
    add_session(&db, "added-by-rust").await;
    db.close();

    let raw = Connection::open(&path).unwrap();
    let integrity: String = raw
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let sessions: i64 = raw
        .query_row("SELECT count(*) FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sessions, expected_sessions.len() as i64 + 1);
    let backups = fs::read_dir(home.path())
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().contains(".corrupt.")
        })
        .count();
    assert_eq!(backups, 0, "Rust treated Blood's database as damaged");
}

#[tokio::test]
async fn opens_a_database_blood_closed() {
    check_blood_database(false, &["blood-closed"]).await;
}

#[tokio::test]
async fn opens_a_database_blood_left_behind_in_a_crash() {
    check_blood_database(true, &["blood-closed", "blood-crashed"]).await;
}

#[test]
fn reads_the_memories_blood_saved() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("memory.sqlite");
    fs::copy(fixture("blood-memory.sqlite"), &path).unwrap();
    let store = MemoryStore::new(home.path().join("ws/memory.sqlite"), path);
    let mut ids: Vec<String> = store
        .list(Some(MemoryScope::User))
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    ids.sort();
    assert_eq!(ids, ["hot", "日本語"]);
    let hot = store
        .get_by_id("hot", Some(MemoryScope::User))
        .unwrap()
        .unwrap();
    assert_eq!(hot.content, "Saved by blood 👋");
    let changed = store
        .upsert(
            MemoryScope::User,
            Some("日本語"),
            "Changed",
            MemoryWriteMode::Upsert,
        )
        .unwrap();
    assert_eq!(changed.id, "日本語");
    assert_eq!(store.list(Some(MemoryScope::User)).unwrap().len(), 2);
}

/// `blood/storage/src/interop_tests.blood` checks the same name, so both builds take the same lock.
#[cfg(unix)]
#[test]
fn file_lock_names_match_blood() {
    let path = lock_database_path_for(Path::new("/No-Such-Dir/Target"), Some(Path::new("/locks")));
    assert_eq!(
        path,
        Path::new("/locks/41d1524ba40f22cf82a40da61f3ab7eaa9c38cc7c82c580b2d721d39a41da8d1.sqlite")
    );
}

#[tokio::test]
async fn write_rust_fixture() {
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_none() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let db = open(home.path()).await;
    save_full(&db, "rust-closed").await;
    db.close();
    drop(db);

    let db = open(home.path()).await;
    save_full(&db, "rust-crashed").await;
    fs::create_dir_all(fixture("")).unwrap();
    for suffix in ["", "-wal"] {
        fs::copy(
            home.path().join(format!("sessions.db{suffix}")),
            fixture(&format!("rust.db{suffix}")),
        )
        .unwrap();
    }
    db.close();

    let path = home.path().join("memory.sqlite");
    let store = MemoryStore::new(home.path().join("ws/memory.sqlite"), path.clone());
    for (id, content) in [("hot", "Saved by rust 👋"), ("日本語", "Note")] {
        store
            .upsert(
                MemoryScope::User,
                Some(id),
                content,
                MemoryWriteMode::Upsert,
            )
            .unwrap();
    }
    drop(store);
    fs::copy(path, fixture("rust-memory.sqlite")).unwrap();
}
