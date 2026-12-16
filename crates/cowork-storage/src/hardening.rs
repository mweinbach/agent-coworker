use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use uuid::Uuid;

use crate::error::Result;

pub fn ensure_private_directory(dir_path: &Path) -> Result<()> {
    cowork_config::ensure_private_dir_sync(dir_path)?;
    Ok(())
}

pub fn harden_private_file(file_path: &Path) {
    cowork_config::harden_private_file_sync(file_path);
}

pub fn harden_sqlite_family(db_path: &Path) {
    harden_private_file(db_path);
    for suffix in ["-wal", "-shm"] {
        let sidecar = append_file_suffix(db_path, suffix);
        if sidecar.exists() {
            harden_private_file(&sidecar);
        }
    }
}

/// Quarantines a corrupted SQLite database to `<dbPath>.corrupt.<ISO-timestamp>.<unique>.bak`.
/// Fails closed if the primary database file or any `-wal`/`-shm` sidecar cannot be moved out
/// of the way so prior backups are never overwritten and stale sidecars are never replayed.
pub fn quarantine_corrupted_db(db_path: &Path) -> Result<PathBuf> {
    let ts = Utc::now()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        .replace(':', "-");
    let backup_path = loop {
        let unique = Uuid::new_v4().simple();
        let suffix = format!(".corrupt.{ts}.{unique}.bak");
        let candidate = append_file_suffix(db_path, &suffix);
        if fs::symlink_metadata(&candidate).is_err() {
            break candidate;
        }
    };

    // Recovery MUST stop if the primary corrupt copy cannot be preserved.
    fs::rename(db_path, &backup_path)?;
    harden_private_file(&backup_path);

    // Move stale WAL/SHM sidecars alongside the quarantined copy if present so the
    // freshly created replacement database never replays corrupted WAL frames.
    // Propagate any non-NotFound error so startup fails closed instead of leaving a
    // corrupted sidecar next to a freshly created database.
    for sidecar_ext in ["-wal", "-shm"] {
        let sidecar = append_file_suffix(db_path, sidecar_ext);
        if fs::symlink_metadata(&sidecar).is_ok() {
            let sidecar_backup = append_file_suffix(&backup_path, sidecar_ext);
            match fs::rename(&sidecar, &sidecar_backup) {
                Ok(()) => harden_private_file(&sidecar_backup),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
    }

    Ok(backup_path)
}

fn append_file_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}
