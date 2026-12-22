//! Files that wait to take the place of a spreadsheet.
//!
//! A large workbook does not fit into one message. The app writes the changed file into a folder that
//! only this user can read, and the server puts it in place after its usual checks.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

const FOLDER: &str = "spreadsheet-saves";
/// Files that nobody asked for, such as after a crash, are removed after this time.
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

fn folder(cowork_home: &Path) -> PathBuf {
    cowork_home.join(FOLDER)
}

/// Writes a file for [`super::spreadsheet::SpreadsheetBatchPatchOperation::Replace`].
pub fn stage(cowork_home: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let folder = folder(cowork_home);
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&folder)?;
    remove_old(&folder);
    let path = folder.join(format!("{}.part", Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path)?;
    if let Err(error) = file.write_all(bytes) {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

fn remove_old(folder: &Path) {
    let now = SystemTime::now();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let changed = entry.metadata().and_then(|m| m.modified());
        let age = changed.ok().and_then(|t| now.duration_since(t).ok());
        if is_staged_name(&entry.path()) && age.is_some_and(|age| age > KEPT) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn is_staged_name(path: &Path) -> bool {
    let stem = path.file_stem().and_then(|s| s.to_str());
    path.extension().is_some_and(|e| e == "part")
        && stem.is_some_and(|s| Uuid::try_parse(s).is_ok())
}

/// Whether [`stage`] could have written this path. Nothing else may be read or removed.
pub(crate) fn is_staged(cowork_home: &Path, path: &Path) -> bool {
    // The home folder can be a link, which only one of the two programs may have followed.
    let real = |path: &Path| path.canonicalize().ok();
    let (parent, folder) = (path.parent().and_then(real), real(&folder(cowork_home)));
    parent.is_some() && parent == folder && is_staged_name(path)
}

/// Removes a staged file that is not needed anymore.
pub fn discard(cowork_home: &Path, path: &Path) {
    if is_staged(cowork_home, path) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_staged_files_are_recognized_and_old_ones_go_away() {
        let home = tempfile::tempdir().unwrap();
        let path = stage(home.path(), b"one").unwrap();
        assert!(is_staged(home.path(), &path));
        let folder = path.parent().unwrap();
        for other in [
            home.path().join("a.part"),
            folder.join("a.part"),
            folder.join("../auth/x.part"),
            folder.join(path.with_extension("json").file_name().unwrap()),
        ] {
            assert!(!is_staged(home.path(), &other), "{other:?}");
        }
        let old = SystemTime::now() - KEPT - Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        fs::write(folder.join("note.txt"), "mine").unwrap();
        let next = stage(home.path(), b"two").unwrap();
        assert!(!path.exists() && next.exists() && folder.join("note.txt").exists());
        discard(home.path(), &folder.join("note.txt"));
        discard(home.path(), &next);
        assert!(!next.exists() && folder.join("note.txt").exists());
    }
}
