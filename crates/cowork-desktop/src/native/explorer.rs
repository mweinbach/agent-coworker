//! Workspace file explorer operations (listing, directory creation, non-clobbering rename,
//! trash, and authorized attachment upload copying) matching `apps/desktop/electron/ipc/files.ts`
//! and `apps/desktop/electron/services/explorerVisibility.ts`.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use cowork_config::canonicalize_sync;

use super::file_entry_rename::FileEntryRenamer;
use super::path_boundary::is_path_equal_or_inside;
use super::path_boundary::is_same_path;
use super::security::{AuthorizedUploadRegistry, MAX_ATTACHMENT_UPLOAD_BYTE_SIZE};
use super::validation::{assert_directory_entry_within_roots, assert_path_within_roots};
use crate::state::WorkspaceFileEntry;

const DEFAULT_WORKSPACE_UPLOADS_DIR_NAME: &str = "uploads";
const WORKSPACE_USER_UPLOADS_SUBDIR: &str = "User Uploads";

/// Hidden files and noisy dependency folders omitted from explorer listings unless requested.
pub fn is_explorer_entry_hidden(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("~$") || name == "node_modules"
}

fn validate_single_entry_name(name: &str, label: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        bail!("Invalid {label}");
    }
    Ok(())
}

/// Lists immediate directory entries inside an authorized workspace root.
pub fn list_workspace_directory(
    workspace_roots: &[PathBuf],
    requested_dir: &Path,
    include_hidden: bool,
) -> Result<Vec<WorkspaceFileEntry>> {
    let safe_dir = assert_path_within_roots(workspace_roots, requested_dir, "path")?;
    let dir_meta = fs::metadata(&safe_dir)
        .with_context(|| format!("Unable to inspect {}", safe_dir.display()))?;
    if !dir_meta.is_dir() {
        bail!("Requested explorer path is not a directory");
    }

    let mut entries = Vec::new();
    for item in fs::read_dir(&safe_dir)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if !include_hidden && is_explorer_entry_hidden(&name) {
            continue;
        }

        let full_path = item.path();
        let (is_dir, size_bytes) = match fs::metadata(&full_path) {
            Ok(meta) => (meta.is_dir(), meta.is_file().then_some(meta.len())),
            Err(_) => {
                // Broken symlinks etc. fall back to dirent metadata without crashing the listing.
                let is_dir = item.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
                (is_dir, None)
            }
        };

        entries.push(WorkspaceFileEntry {
            name,
            path: full_path.to_string_lossy().into_owned(),
            is_dir,
            size_bytes,
            git_status: None,
        });
    }

    let mut keyed: Vec<(bool, String, WorkspaceFileEntry)> = entries
        .into_iter()
        .map(|entry| {
            let lower = entry.name.to_lowercase();
            (!entry.is_dir, lower, entry)
        })
        .collect();
    keyed.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.name.cmp(&right.2.name))
    });
    let entries: Vec<WorkspaceFileEntry> = keyed.into_iter().map(|(_, _, entry)| entry).collect();

    Ok(entries)
}

/// Creates a new subdirectory inside an authorized workspace directory.
pub fn create_workspace_directory(
    workspace_roots: &[PathBuf],
    parent_path: &Path,
    dir_name: &str,
) -> Result<PathBuf> {
    validate_single_entry_name(dir_name, "directory name")?;
    let safe_parent = assert_path_within_roots(workspace_roots, parent_path, "parentPath")?;
    let target = safe_parent.join(dir_name);
    let _ = assert_directory_entry_within_roots(workspace_roots, &target, "path")?;
    fs::create_dir(&target)?;
    assert_path_within_roots(workspace_roots, &target, "path")
}

/// Renames an entry inside an authorized workspace without replacing existing files.
pub async fn rename_workspace_entry(
    renamer: &FileEntryRenamer,
    workspace_roots: &[PathBuf],
    source_path: &Path,
    new_name: &str,
) -> Result<PathBuf> {
    validate_single_entry_name(new_name, "entry name")?;
    let safe_source = assert_directory_entry_within_roots(workspace_roots, source_path, "path")?;

    let is_root_itself = workspace_roots
        .iter()
        .any(|root| is_same_path(&canonicalize_sync(root), &safe_source));
    if is_root_itself {
        bail!("Cannot rename an approved workspace root.");
    }

    let Some(parent) = safe_source.parent() else {
        bail!("Invalid source path");
    };
    let target = parent.join(new_name);
    let safe_target = assert_directory_entry_within_roots(workspace_roots, &target, "target")?;

    renamer.rename(safe_source, safe_target.clone()).await?;
    Ok(safe_target)
}

/// Copies a one-time authorized user-picked file into the workspace's uploads directory
/// (`<workspace>/uploads/User Uploads` by default, matching `cowork-harness` confinement).
/// `registry` is locked only while the token is consumed, not during the copy.
pub fn copy_authorized_upload_to_workspace(
    registry: &Mutex<AuthorizedUploadRegistry>,
    workspace_roots: &[PathBuf],
    workspace_path: &Path,
    source_path: &Path,
    auth_token: &str,
    filename: &str,
    uploads_dir_override: Option<&Path>,
) -> Result<PathBuf> {
    copy_authorized_upload_with(
        registry,
        workspace_roots,
        workspace_path,
        source_path,
        auth_token,
        filename,
        uploads_dir_override,
        |src, dst| io::copy(src, dst),
    )
}

#[allow(clippy::too_many_arguments)]
fn copy_authorized_upload_with(
    registry: &Mutex<AuthorizedUploadRegistry>,
    workspace_roots: &[PathBuf],
    workspace_path: &Path,
    source_path: &Path,
    auth_token: &str,
    filename: &str,
    uploads_dir_override: Option<&Path>,
    copy_contents: impl FnOnce(&mut dyn Read, &mut fs::File) -> io::Result<u64>,
) -> Result<PathBuf> {
    let safe_workspace =
        assert_path_within_roots(workspace_roots, workspace_path, "workspacePath")?;
    validate_single_entry_name(filename, "filename")?;

    // Hold the registry lock only to consume the token and open the authorized file. The
    // picker authorizes files under this lock on the UI thread, so it must not wait on the
    // copy. Everything below reads from this handle, never from the path again, so swapping
    // the file at the path after the lock is released cannot change what is copied.
    let src_file = registry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .consume_and_open(auth_token, source_path)?;
    let requested_uploads_dir = match uploads_dir_override {
        Some(rel_or_abs) if rel_or_abs.is_absolute() => rel_or_abs.to_path_buf(),
        Some(rel) => safe_workspace.join(rel),
        None => safe_workspace
            .join(DEFAULT_WORKSPACE_UPLOADS_DIR_NAME)
            .join(WORKSPACE_USER_UPLOADS_SUBDIR),
    };

    let safe_uploads_base = assert_directory_entry_within_roots(
        std::slice::from_ref(&safe_workspace),
        &requested_uploads_dir,
        "uploadsDirectory",
    )?;
    // If a configured uploads directory resolves to the workspace root itself, narrow to
    // `<workspace>/User Uploads` so `cowork-harness`'s `open_uploaded_file` accepts it.
    let target_uploads_dir = if safe_uploads_base == safe_workspace {
        assert_directory_entry_within_roots(
            std::slice::from_ref(&safe_workspace),
            &safe_workspace.join(WORKSPACE_USER_UPLOADS_SUBDIR),
            "uploadsDirectory",
        )?
    } else {
        safe_uploads_base
    };
    fs::create_dir_all(&target_uploads_dir)?;
    let resolved_uploads_dir = assert_path_within_roots(
        std::slice::from_ref(&safe_workspace),
        &target_uploads_dir,
        "uploadsDirectory",
    )?;

    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{s}"))
        .unwrap_or_default();
    let stem = filename
        .strip_suffix(&ext)
        .filter(|s| !s.is_empty())
        .unwrap_or(filename);

    for attempt in 0..10_000u32 {
        let candidate_name = if attempt == 0 {
            filename.to_string()
        } else {
            format!("{stem}_{attempt}{ext}")
        };
        let target_path = resolved_uploads_dir.join(&candidate_name);
        if !is_path_equal_or_inside(&resolved_uploads_dir, &target_path) {
            bail!("Invalid filename (path traversal)");
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target_path)
        {
            Ok(mut dst_file) => {
                let mut reader = src_file.take(MAX_ATTACHMENT_UPLOAD_BYTE_SIZE + 1);
                let copied = copy_contents(&mut reader, &mut dst_file)?;
                if copied > MAX_ATTACHMENT_UPLOAD_BYTE_SIZE {
                    let _ = fs::remove_file(&target_path);
                    bail!("File too large to upload (max 100MB)");
                }
                dst_file.flush()?;
                return Ok(target_path);
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }

    bail!("Too many colliding upload filenames in uploads directory")
}

fn open_source_file_nofollow(src: &Path) -> io::Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(src)
}

fn copy_open_file_to_new_dest(
    mut src: fs::File,
    dst_path: &Path,
    mut dst: fs::File,
) -> io::Result<()> {
    if let Err(err) = io::copy(&mut src, &mut dst).and_then(|_| dst.flush()) {
        drop(dst);
        let _ = fs::remove_file(dst_path);
        return Err(err);
    }
    Ok(())
}

fn copy_file_to_new_dest(src: &Path, dst: &Path) -> Result<()> {
    let src_file = open_source_file_nofollow(src)?;
    if !src_file.metadata()?.is_file() {
        bail!("Source path is not a regular file");
    }
    let dst_file = OpenOptions::new().write(true).create_new(true).open(dst)?;
    copy_open_file_to_new_dest(src_file, dst, dst_file)?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path, canonical_root_dst: &Path) -> Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let entry_path = entry.path();
        if is_same_path(&canonicalize_sync(&entry_path), canonical_root_dst) {
            continue;
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            fs::create_dir(&target)?;
            copy_dir_recursive(&entry_path, &target, canonical_root_dst)?;
        } else if file_type.is_file() {
            copy_file_to_new_dest(&entry_path, &target)?;
        }
    }
    Ok(())
}

fn is_dest_slot_available(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(err) if err.kind() == ErrorKind::NotFound)
}

fn unique_dest_path(target_dir: &Path, name: &str) -> Result<PathBuf> {
    let candidate = target_dir.join(name);
    if is_dest_slot_available(&candidate) {
        return Ok(candidate);
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|e| e.to_str());
    for i in 2..=1000u32 {
        let alt = match ext {
            Some(ext) if !ext.is_empty() => format!("{stem} ({i}).{ext}"),
            _ => format!("{stem} ({i})"),
        };
        let next = target_dir.join(alt);
        if is_dest_slot_available(&next) {
            return Ok(next);
        }
    }
    bail!("Too many colliding filenames in destination directory")
}

fn open_unique_dest_file(target_dir: &Path, name: &str) -> Result<(PathBuf, fs::File)> {
    for _ in 0..1000 {
        let dst = unique_dest_path(target_dir, name)?;
        match OpenOptions::new().write(true).create_new(true).open(&dst) {
            Ok(file) => return Ok((dst, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    bail!("Too many colliding filenames in destination directory")
}

fn create_unique_dest_dir(target_dir: &Path, name: &str) -> Result<PathBuf> {
    for _ in 0..1000 {
        let dst = unique_dest_path(target_dir, name)?;
        match fs::create_dir(&dst) {
            Ok(()) => return Ok(dst),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    bail!("Too many colliding filenames in destination directory")
}

/// Copies OS-dropped files or folders into a validated workspace directory without overwriting
/// existing entries (skips symlinks and missing paths).
pub fn copy_dropped_paths_to_workspace(
    workspace_roots: &[PathBuf],
    target_dir: &Path,
    sources: &[PathBuf],
) -> Result<usize> {
    let safe_dir = assert_path_within_roots(workspace_roots, target_dir, "dir")?;
    let mut copied = 0usize;
    for src in sources {
        let Ok(meta) = fs::symlink_metadata(src) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(raw_name) = src.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if validate_single_entry_name(raw_name, "name").is_err() {
            continue;
        }
        if meta.is_dir() {
            // Avoid copying a directory into itself or a descendant (including symlinked parents).
            let canonical_src = canonicalize_sync(src);
            if is_path_equal_or_inside(&canonical_src, &safe_dir) {
                continue;
            }
            let dst = create_unique_dest_dir(&safe_dir, raw_name)?;
            let canonical_dst = canonicalize_sync(&dst);
            copy_dir_recursive(src, &dst, &canonical_dst)?;
            copied += 1;
        } else if meta.is_file() {
            let src_file = open_source_file_nofollow(src)?;
            if !src_file.metadata()?.is_file() {
                continue;
            }
            let (dst, dst_file) = open_unique_dest_file(&safe_dir, raw_name)?;
            copy_open_file_to_new_dest(src_file, &dst, dst_file)?;
            copied += 1;
        }
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn copy_dropped_paths_copies_files_and_dirs_without_clobbering() {
        let ws = tempdir().unwrap();
        let src = tempdir().unwrap();
        let file = src.path().join("notes.txt");
        let sub = src.path().join("assets");
        fs::write(&file, "first").unwrap();
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("icon.png"), "png").unwrap();

        let roots = vec![ws.path().to_path_buf()];
        let copied =
            copy_dropped_paths_to_workspace(&roots, ws.path(), &[file.clone(), sub]).unwrap();
        assert_eq!(copied, 2);
        assert_eq!(
            fs::read_to_string(ws.path().join("notes.txt")).unwrap(),
            "first"
        );
        assert_eq!(
            fs::read_to_string(ws.path().join("assets/icon.png")).unwrap(),
            "png"
        );

        fs::write(&file, "second").unwrap();
        let copied_again = copy_dropped_paths_to_workspace(&roots, ws.path(), &[file]).unwrap();
        assert_eq!(copied_again, 1);
        assert_eq!(
            fs::read_to_string(ws.path().join("notes.txt")).unwrap(),
            "first"
        );
        assert_eq!(
            fs::read_to_string(ws.path().join("notes (2).txt")).unwrap(),
            "second"
        );
    }

    #[cfg(unix)]
    #[test]
    fn copy_dropped_paths_does_not_overwrite_dangling_symlink() {
        let ws = tempdir().unwrap();
        let src = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let outside_target = outside.path().join("should-not-exist.txt");
        let link = ws.path().join("notes.txt");
        std::os::unix::fs::symlink(&outside_target, &link).unwrap();

        let dropped = src.path().join("notes.txt");
        fs::write(&dropped, "dropped").unwrap();

        let roots = vec![ws.path().to_path_buf()];
        let copied = copy_dropped_paths_to_workspace(&roots, ws.path(), &[dropped]).unwrap();
        assert_eq!(copied, 1);
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!outside_target.exists());
        assert_eq!(
            fs::read_to_string(ws.path().join("notes (2).txt")).unwrap(),
            "dropped"
        );
    }

    #[cfg(unix)]
    #[test]
    fn copy_dropped_paths_skips_directory_via_symlinked_parent() {
        let tmp = tempdir().unwrap();
        let real_parent = tmp.path().join("real");
        let ws = real_parent.join("workspace");
        let sub = ws.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(ws.join("file.txt"), "hello").unwrap();

        let link_parent = tmp.path().join("link");
        std::os::unix::fs::symlink(&real_parent, &link_parent).unwrap();
        let aliased_ws = link_parent.join("workspace");

        let roots = vec![ws];
        let copied = copy_dropped_paths_to_workspace(&roots, &sub, &[aliased_ws]).unwrap();
        assert_eq!(copied, 0);
        assert!(!sub.join("workspace").exists());
    }

    #[test]
    fn hides_dotfiles_office_locks_and_node_modules_and_sorts_dirs_first() {
        assert!(is_explorer_entry_hidden(".git"));
        assert!(is_explorer_entry_hidden("~$budget.xlsx"));
        assert!(is_explorer_entry_hidden("node_modules"));
        assert!(!is_explorer_entry_hidden("src"));

        let ws = tempdir().unwrap();
        fs::create_dir(ws.path().join("src")).unwrap();
        fs::create_dir(ws.path().join("node_modules")).unwrap();
        fs::write(ws.path().join(".env"), "SECRET=1").unwrap();
        fs::write(ws.path().join("~$lock.docx"), "x").unwrap();
        fs::write(ws.path().join("zeta.txt"), "z").unwrap();
        fs::write(ws.path().join("Alpha.md"), "a").unwrap();

        let roots = vec![ws.path().to_path_buf()];
        let visible = list_workspace_directory(&roots, ws.path(), false).unwrap();
        let names: Vec<&str> = visible.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["src", "Alpha.md", "zeta.txt"]);

        let all = list_workspace_directory(&roots, ws.path(), true).unwrap();
        assert!(all.iter().any(|e| e.name == "node_modules"));
        assert!(all.iter().any(|e| e.name == ".env"));
    }

    #[test]
    fn copy_upload_consumes_one_time_token_and_deduplicates_names() {
        let ws = tempdir().unwrap();
        let src_dir = tempdir().unwrap();
        let src_file = src_dir.path().join("photo.png");
        fs::write(&src_file, b"png-bytes").unwrap();

        let registry = Mutex::new(AuthorizedUploadRegistry::new());
        let tok1 = registry.lock().unwrap().authorize_file(&src_file).unwrap();
        let roots = vec![ws.path().to_path_buf()];

        let out1 = copy_authorized_upload_to_workspace(
            &registry,
            &roots,
            ws.path(),
            &src_file,
            &tok1,
            "photo.png",
            None,
        )
        .unwrap();
        assert_eq!(out1.file_name().and_then(|s| s.to_str()), Some("photo.png"));
        assert!(
            out1.starts_with(
                canonicalize_sync(ws.path())
                    .join("uploads")
                    .join("User Uploads")
            ),
            "default staged upload must live inside <workspace>/uploads/User Uploads (got {})",
            out1.display()
        );

        // Reusing a consumed token must fail closed.
        let reuse_err = copy_authorized_upload_to_workspace(
            &registry,
            &roots,
            ws.path(),
            &src_file,
            &tok1,
            "photo.png",
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(reuse_err.contains("not authorized"));

        // Second valid token writes photo_1.png without clobbering.
        let tok2 = registry.lock().unwrap().authorize_file(&src_file).unwrap();
        let out2 = copy_authorized_upload_to_workspace(
            &registry,
            &roots,
            ws.path(),
            &src_file,
            &tok2,
            "photo.png",
            None,
        )
        .unwrap();
        assert_eq!(
            out2.file_name().and_then(|s| s.to_str()),
            Some("photo_1.png")
        );
    }

    #[test]
    fn upload_copy_refuses_unauthorized_mismatched_and_swapped_sources() {
        let ws = tempdir().unwrap();
        let src_dir = tempdir().unwrap();
        let picked = src_dir.path().join("picked.txt");
        let other = src_dir.path().join("other.txt");
        fs::write(&picked, b"picked").unwrap();
        fs::write(&other, b"other").unwrap();
        let roots = vec![ws.path().to_path_buf()];
        let registry = Mutex::new(AuthorizedUploadRegistry::new());
        let copy = |path: &Path, token: &str| {
            copy_authorized_upload_to_workspace(
                &registry,
                &roots,
                ws.path(),
                path,
                token,
                "staged.txt",
                None,
            )
            .unwrap_err()
            .to_string()
        };

        // A file never picked has no token.
        assert!(copy(&other, "not-a-token").contains("not authorized"));

        // A token for one file does not admit another, and the attempt burns the token.
        let token = registry.lock().unwrap().authorize_file(&picked).unwrap();
        assert!(copy(&other, &token).contains("does not match"));
        assert!(copy(&picked, &token).contains("not authorized"));

        // A file replaced at the picked path after authorization is refused.
        let token = registry.lock().unwrap().authorize_file(&picked).unwrap();
        fs::remove_file(&picked).unwrap();
        fs::write(&picked, b"swapped in after the pick").unwrap();
        assert!(copy(&picked, &token).contains("changed after authorization"));

        assert!(
            !ws.path()
                .join("uploads")
                .join("User Uploads")
                .join("staged.txt")
                .exists(),
            "nothing is staged for a refused source"
        );
    }

    #[test]
    fn picking_files_is_not_blocked_by_an_upload_copy_in_progress() {
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        use crate::native::local_logs::LocalLogger;

        let ws = tempdir().unwrap();
        let src_dir = tempdir().unwrap();
        let log_dir = tempdir().unwrap();
        let src_file = src_dir.path().join("large.bin");
        let next_pick = src_dir.path().join("next.png");
        fs::write(&src_file, b"large-bytes").unwrap();
        fs::write(&next_pick, b"png-bytes").unwrap();
        let roots = vec![ws.path().to_path_buf()];
        let registry = Arc::new(Mutex::new(AuthorizedUploadRegistry::new()));
        let token = registry.lock().unwrap().authorize_file(&src_file).unwrap();

        // Stage the upload on a worker whose copy stalls until released, as a slow disk would.
        let (copy_started_tx, copy_started_rx) = mpsc::channel::<()>();
        let (release_copy_tx, release_copy_rx) = mpsc::channel::<()>();
        let copier = {
            let registry = registry.clone();
            let ws_path = ws.path().to_path_buf();
            let src_file = src_file.clone();
            std::thread::spawn(move || {
                copy_authorized_upload_with(
                    &registry,
                    &roots,
                    &ws_path,
                    &src_file,
                    &token,
                    "large.bin",
                    None,
                    move |src, dst| {
                        copy_started_tx.send(()).unwrap();
                        let _ = release_copy_rx.recv();
                        io::copy(src, dst)
                    },
                )
            })
        };
        copy_started_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the upload copy starts");

        // Meanwhile the user picks another file; the picker authorizes it on the UI thread.
        let (picked_tx, picked_rx) = mpsc::channel();
        let picker = {
            let registry = registry.clone();
            let logger = Arc::new(LocalLogger::new(log_dir.path()));
            std::thread::spawn(move || {
                let paths =
                    crate::native::authorize_picked_files(vec![next_pick], &registry, &logger);
                let _ = picked_tx.send(paths);
            })
        };
        let picked = picked_rx.recv_timeout(Duration::from_secs(10));

        // Always let the copy finish so a failing run does not hang.
        release_copy_tx.send(()).unwrap();
        picker.join().unwrap();
        let staged = copier.join().unwrap().expect("the upload is staged");

        let picked = picked.expect("picking a file must not wait for an upload copy in progress");
        assert_eq!(picked.len(), 1, "the newly picked file is authorized");
        assert_eq!(fs::read(staged).unwrap(), b"large-bytes");
    }

    #[tokio::test]
    async fn enforces_strict_workspace_isolation() {
        let ws_a = tempdir().unwrap();
        let ws_b = tempdir().unwrap();
        fs::write(ws_b.path().join("secret.txt"), "other-workspace").unwrap();

        let err = list_workspace_directory(&[ws_a.path().to_path_buf()], ws_b.path(), false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("outside allowed workspace roots"));

        let err_mkdir =
            create_workspace_directory(&[ws_a.path().to_path_buf()], ws_b.path(), "dir")
                .unwrap_err()
                .to_string();
        assert!(err_mkdir.contains("outside allowed workspace roots"));

        let renamer = FileEntryRenamer::default();
        let err_rename = rename_workspace_entry(
            &renamer,
            &[ws_a.path().to_path_buf()],
            &ws_b.path().join("secret.txt"),
            "renamed.txt",
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err_rename.contains("outside allowed workspace roots"));
    }
}
