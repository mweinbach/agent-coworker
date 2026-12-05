//! Serialized, non-clobbering file/folder/symlink rename helper mirroring
//! `apps/desktop/electron/services/fileEntryRename.ts`.

use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use tokio::sync::Mutex;

/// Serializes entry rename requests so non-replace checks cannot interleave in-process.
#[derive(Clone, Debug, Default)]
pub struct FileEntryRenamer {
    gate: Arc<Mutex<()>>,
}

impl FileEntryRenamer {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn rename(&self, source: PathBuf, target: PathBuf) -> Result<()> {
        let _guard = self.gate.lock().await;
        tokio::task::spawn_blocking(move || rename_entry_non_clobbering(&source, &target))
            .await
            .context("Rename task panicked")?
    }
}

/// What a directory entry is, read without following a final symlink: its kind plus its
/// filesystem identity (Unix `dev`/`ino`, Windows volume serial number + file index). Equal
/// identities mean the same underlying entry, so a replacement saved over a path (even one of
/// the same length) never compares equal to the entry it replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EntryIdentity {
    is_file: bool,
    is_dir: bool,
    is_symlink: bool,
    volume: u64,
    index: u64,
}

impl EntryIdentity {
    #[cfg(any(unix, windows))]
    fn new(meta: &Metadata, volume: u64, index: u64) -> Self {
        let file_type = meta.file_type();
        Self {
            is_file: file_type.is_file(),
            is_dir: file_type.is_dir(),
            is_symlink: file_type.is_symlink(),
            volume,
            index,
        }
    }
}

/// `symlink_metadata` of `path` plus its identity, both read from the same lstat (Unix) or the
/// same handle opened on the entry itself (Windows), so they always describe one entry. Fails
/// instead of guessing when the identity cannot be read.
fn stat_entry(path: &Path) -> std::io::Result<(Metadata, EntryIdentity)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path)?;
        let identity = EntryIdentity::new(&meta, meta.dev(), meta.ino());
        Ok((meta, identity))
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, GetFileInformationByHandle,
        };

        // Attribute-only access (std's default share mode allows read/write/delete, so other
        // processes are never blocked). Backup semantics opens directories; the reparse-point
        // flag opens a symlink itself, as `symlink_metadata` does.
        let file = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `file` stays open for the call and `info` is a writable
        // `BY_HANDLE_FILE_INFORMATION`.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        let identity = EntryIdentity::new(&meta, u64::from(info.dwVolumeSerialNumber), index);
        Ok((meta, identity))
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(std::io::Error::new(
            ErrorKind::Unsupported,
            "file identity is unavailable on this platform",
        ))
    }
}

fn entry_identity(path: &Path) -> std::io::Result<EntryIdentity> {
    stat_entry(path).map(|(_, identity)| identity)
}

fn entry_identity_optional(path: &Path) -> std::io::Result<Option<EntryIdentity>> {
    match entry_identity(path) {
        Ok(identity) => Ok(Some(identity)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn directory_contains_exact_name(dir: &Path, expected_name: &str) -> Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_str() == Some(expected_name) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn create_symlink(link_target: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(link_target, target)
    }

    #[cfg(windows)]
    {
        let resolved_target = if link_target.is_absolute() {
            link_target.to_path_buf()
        } else {
            target
                .parent()
                .map(|p| p.join(link_target))
                .unwrap_or_else(|| link_target.to_path_buf())
        };
        if resolved_target.is_dir() {
            std::os::windows::fs::symlink_dir(link_target, target)
        } else {
            std::os::windows::fs::symlink_file(link_target, target)
        }
    }
}

fn is_unsafe_link_fallback_error(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    if let Some(code) = err.raw_os_error() {
        // On Linux glibc `ENOTSUP == EOPNOTSUPP`; `[...].contains` avoids unreachable-pattern warnings.
        return [
            libc::ENOTSUP,
            libc::EOPNOTSUPP,
            libc::EXDEV,
            libc::ENOSYS,
            libc::EPERM,
        ]
        .contains(&code);
    }
    err.kind() == ErrorKind::Unsupported || err.kind() == ErrorKind::PermissionDenied
}

/// Renames `source` to `target` without silently overwriting an existing destination.
pub fn rename_entry_non_clobbering(source: &Path, target: &Path) -> Result<()> {
    let (source_meta, source_id) = stat_entry(source)?;
    if source == target {
        return Ok(());
    }

    if let Some(target_id) = entry_identity_optional(target)? {
        // On case-insensitive filesystems, changing only letter case can resolve `target`
        // to the same underlying inode as `source`. Only proceed when the exact target name
        // does not already exist in the directory.
        if let (Some(src_name), Some(dst_name), Some(parent)) = (
            source.file_name().and_then(|n| n.to_str()),
            target.file_name().and_then(|n| n.to_str()),
            target.parent(),
        ) && source_id == target_id
            && src_name.eq_ignore_ascii_case(dst_name)
            && !directory_contains_exact_name(parent, dst_name)?
        {
            fs::rename(source, target)?;
            return Ok(());
        }
        bail!("A file or folder with that name already exists.");
    }

    if source_meta.is_dir() {
        fs::rename(source, target)?;
        return Ok(());
    }

    let source_is_symlink = source_meta.file_type().is_symlink();
    if !source_meta.is_file() && !source_is_symlink {
        bail!("Only files, folders, and symbolic links can be renamed.");
    }

    let source_link_target = if source_is_symlink {
        Some(fs::read_link(source)?)
    } else {
        None
    };

    let link_result = match source_link_target.as_deref() {
        Some(link_target) => create_symlink(link_target, target),
        None => fs::hard_link(source, target),
    };
    if let Err(err) = link_result {
        if err.kind() == ErrorKind::AlreadyExists {
            bail!("A file or folder with that name already exists.");
        }
        if is_unsafe_link_fallback_error(&err) {
            bail!(
                "This filesystem cannot rename this entry safely. Rename it in your file manager: {err}"
            );
        }
        return Err(err.into());
    }

    finish_linked_rename(source, target, source_id, source_link_target.as_deref())
}

/// After `target` was created as a hard link to (or a symlink copy of) the original `source`,
/// removes `source` only while it is still that original entry (`source_id`, captured before the
/// link was made). A replacement saved over `source` in the meantime is left in place and the
/// rename fails. On failure the new link is removed again, but only while `source` still holds
/// the original and `target` still holds exactly what this rename created.
fn finish_linked_rename(
    source: &Path,
    target: &Path,
    source_id: EntryIdentity,
    source_link_target: Option<&Path>,
) -> Result<()> {
    let linked_id = entry_identity(target);
    let verify_and_unlink = (|| -> Result<()> {
        let linked_id = match &linked_id {
            Ok(identity) => *identity,
            Err(err) => bail!("Could not confirm the renamed entry: {err}"),
        };
        let current_source = entry_identity(source)?;
        let target_matches = match source_link_target {
            None => linked_id == source_id,
            Some(expected_link) => linked_id.is_symlink && fs::read_link(target)? == expected_link,
        };
        if !target_matches || current_source != source_id {
            bail!("The file changed while it was being renamed. Try again.");
        }
        fs::remove_file(source)?;
        Ok(())
    })();

    if let Err(err) = verify_and_unlink {
        // A hard link is the original entry itself; a symlink copy is a new entry of its own.
        let created_id = match source_link_target {
            None => Some(source_id),
            Some(_) => linked_id.ok(),
        };
        if let (Some(created), Ok(Some(src)), Ok(Some(dst))) = (
            created_id,
            entry_identity_optional(source),
            entry_identity_optional(target),
        ) && src == source_id
            && dst == created
        {
            let _ = fs::remove_file(target);
        }
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn renames_regular_file_without_clobbering_existing_destination() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("alpha.txt");
        let dst = tmp.path().join("beta.txt");
        let existing = tmp.path().join("existing.txt");
        fs::write(&src, "hello").unwrap();
        fs::write(&existing, "keep").unwrap();

        rename_entry_non_clobbering(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "hello");

        let err = rename_entry_non_clobbering(&dst, &existing)
            .unwrap_err()
            .to_string();
        assert!(err.contains("already exists"));
        assert_eq!(fs::read_to_string(&dst).unwrap(), "hello");
        assert_eq!(fs::read_to_string(&existing).unwrap(), "keep");
    }

    #[test]
    fn supports_case_only_rename() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("notes.md");
        let dst = tmp.path().join("Notes.md");
        fs::write(&src, "content").unwrap();

        rename_entry_non_clobbering(&src, &dst).unwrap();
        let names: Vec<String> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        assert_eq!(names, vec!["Notes.md"]);
        assert_eq!(fs::read_to_string(&dst).unwrap(), "content");
    }

    /// Simulates an editor's atomic save: write a sibling, then rename it over `path`.
    fn atomic_save(path: &Path, contents: &str) {
        let staged = path.with_extension("staged");
        fs::write(&staged, contents).unwrap();
        fs::rename(&staged, path).unwrap();
    }

    #[test]
    fn identity_distinguishes_same_length_replacement_and_matches_hard_link() {
        let tmp = tempdir().unwrap();
        let original = tmp.path().join("original.txt");
        let other = tmp.path().join("other.txt");
        let linked = tmp.path().join("linked.txt");
        fs::write(&original, "aaaa").unwrap();
        fs::write(&other, "bbbb").unwrap();
        fs::hard_link(&original, &linked).unwrap();

        let original_id = entry_identity(&original).unwrap();
        assert_eq!(entry_identity(&linked).unwrap(), original_id);
        assert_ne!(entry_identity(&other).unwrap(), original_id);

        atomic_save(&original, "cccc");
        assert_ne!(entry_identity(&original).unwrap(), original_id);
        assert_eq!(entry_identity(&linked).unwrap(), original_id);

        let dir_a = tmp.path().join("dir_a");
        let dir_b = tmp.path().join("dir_b");
        fs::create_dir(&dir_a).unwrap();
        fs::create_dir(&dir_b).unwrap();
        let dir_a_id = entry_identity(&dir_a).unwrap();
        assert!(dir_a_id.is_dir && !dir_a_id.is_file && !dir_a_id.is_symlink);
        assert_eq!(entry_identity(&dir_a).unwrap(), dir_a_id);
        assert_ne!(entry_identity(&dir_b).unwrap(), dir_a_id);
    }

    #[test]
    fn same_length_replacement_saved_during_rename_is_not_deleted() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("draft.txt");
        let dst = tmp.path().join("final.txt");
        fs::write(&src, "old text").unwrap();
        let (_, source_id) = stat_entry(&src).unwrap();
        fs::hard_link(&src, &dst).unwrap();

        // An editor saves a same-length replacement between the link and the source unlink.
        atomic_save(&src, "new text");

        let err = finish_linked_rename(&src, &dst, source_id, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("changed while it was being renamed"), "{err}");
        assert_eq!(fs::read_to_string(&src).unwrap(), "new text");
        assert_eq!(fs::read_to_string(&dst).unwrap(), "old text");
    }

    #[test]
    fn foreign_entry_swapped_into_destination_is_not_removed() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("draft.txt");
        let dst = tmp.path().join("final.txt");
        fs::write(&src, "mine").unwrap();
        let (_, source_id) = stat_entry(&src).unwrap();
        fs::hard_link(&src, &dst).unwrap();

        atomic_save(&dst, "else");

        let err = finish_linked_rename(&src, &dst, source_id, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("changed while it was being renamed"), "{err}");
        assert_eq!(fs::read_to_string(&src).unwrap(), "mine");
        assert_eq!(fs::read_to_string(&dst).unwrap(), "else");
    }

    #[cfg(unix)]
    #[test]
    fn renames_symlink_without_dereferencing_target() {
        let tmp = tempdir().unwrap();
        let target = tmp.path().join("real.txt");
        fs::write(&target, "real").unwrap();
        let link_src = tmp.path().join("link_a");
        let link_dst = tmp.path().join("link_b");
        std::os::unix::fs::symlink("real.txt", &link_src).unwrap();

        rename_entry_non_clobbering(&link_src, &link_dst).unwrap();
        assert!(fs::symlink_metadata(&link_src).is_err());
        let meta = fs::symlink_metadata(&link_dst).unwrap();
        assert!(meta.file_type().is_symlink());
        assert_eq!(fs::read_link(&link_dst).unwrap(), PathBuf::from("real.txt"));
    }
}
