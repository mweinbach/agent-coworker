//! The Blood port (`blood/storage`) and this crate open the same `sessions.db`.
//!
//! `fixtures/interop` holds one database from each build, copied while it was open, so its last
//! session is only in the `-wal` file, as after a crash. `blood/storage/src/interop_tests.blood`
//! reads `rust.db`. Set `COWORK_WRITE_INTEROP_FIXTURE=1` to write `rust.db` again.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use cowork_storage::{SessionDb, SessionDbOptions, lock_database_path_for};
use rusqlite::Connection;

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

async fn check_blood_database(with_wal: bool, expected_sessions: &[&str]) {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("sessions.db");
    fs::copy(fixture("blood.db"), &path).unwrap();
    if with_wal {
        fs::copy(fixture("blood.db-wal"), home.path().join("sessions.db-wal")).unwrap();
    }

    let db = open(home.path()).await;
    let expected: BTreeSet<u32> = (1..=12).chain(16..=29).collect();
    assert_eq!(db.applied_migration_versions().unwrap(), expected);
    for id in expected_sessions {
        let record = db.get_session_record(id).unwrap().expect("Blood's session");
        assert_eq!(record.title, format!("Session {id}"));
    }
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
    add_session(&db, "rust-closed").await;
    db.close();
    drop(db);

    let db = open(home.path()).await;
    add_session(&db, "rust-crashed").await;
    fs::create_dir_all(fixture("")).unwrap();
    for suffix in ["", "-wal"] {
        fs::copy(
            home.path().join(format!("sessions.db{suffix}")),
            fixture(&format!("rust.db{suffix}")),
        )
        .unwrap();
    }
    db.close();
}
