use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use cowork_storage::safe_open::{open_no_follow, restore_blocking_mode};
use sha2::{Digest, Sha256};

const SKIPPED_NAMES: &[&str] = &[".git", ".DS_Store", ".cowork-skill.json"];
const MAX_COPY_DEPTH: usize = 64;
const MAX_COPY_ENTRIES: usize = 20_000;
const MAX_HASH_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_HASH_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
const HASH_STREAM_BUF_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy)]
struct HashLimits {
    max_depth: usize,
    max_entries: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
}

const DEFAULT_HASH_LIMITS: HashLimits = HashLimits {
    max_depth: MAX_COPY_DEPTH,
    max_entries: MAX_COPY_ENTRIES,
    max_file_bytes: MAX_HASH_FILE_BYTES,
    max_total_bytes: MAX_HASH_TOTAL_BYTES,
};

enum HashEntryKind {
    Symlink { target: String },
    File { path: PathBuf },
}

fn should_skip_rel(rel: &str, file_name: &str) -> bool {
    if SKIPPED_NAMES.contains(&file_name)
        || file_name.starts_with(".incoming-")
        || file_name.starts_with(".backup-")
    {
        return true;
    }
    rel == ".cowork-plugin/install.json" || rel == ".codex-plugin/install.json"
}

/// Deterministic content hash matching `src/skills/sourceRootHash.ts` (`sha256:<hex>`).
pub fn compute_source_root_hash(dir: &Path) -> Result<String, String> {
    compute_source_root_hash_with_limits(dir, DEFAULT_HASH_LIMITS)
}

struct HashWalkState {
    limits: HashLimits,
    entry_count: usize,
    total_bytes: u64,
}

fn compute_source_root_hash_with_limits(dir: &Path, limits: HashLimits) -> Result<String, String> {
    let canonical_root = fs::canonicalize(dir)
        .map_err(|e| format!("failed to canonicalize {}: {e}", dir.display()))?;
    let mut records: Vec<(String, HashEntryKind)> = Vec::new();
    let mut state = HashWalkState {
        limits,
        entry_count: 0,
        total_bytes: 0,
    };
    collect_hash_records(
        &canonical_root,
        &canonical_root,
        0,
        &mut state,
        &mut records,
    )?;
    records.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    hasher.update(b"cowork-source-root-v1\0");
    let mut buf = vec![0u8; HASH_STREAM_BUF_BYTES];
    let mut streamed_total_bytes: u64 = 0;

    for (rel, kind) in records {
        match kind {
            HashEntryKind::Symlink { target } => {
                hasher.update(b"symlink\0");
                hasher.update(rel.as_bytes());
                hasher.update([0u8]);
                hasher.update(target.as_bytes());
                hasher.update([0u8]);
            }
            HashEntryKind::File { path } => {
                let mut file = open_no_follow(&path)
                    .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
                let meta = file
                    .metadata()
                    .map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
                if !meta.is_file() {
                    return Err(format!(
                        "refusing to hash non-regular file '{}': {}",
                        rel,
                        path.display()
                    ));
                }
                if meta.len() > limits.max_file_bytes {
                    return Err(format!(
                        "refusing to hash file '{}' exceeding maximum size ({} bytes)",
                        rel, limits.max_file_bytes
                    ));
                }
                restore_blocking_mode(&file);

                hasher.update(b"file\0");
                hasher.update(rel.as_bytes());
                hasher.update([0u8]);

                let mut file_bytes: u64 = 0;
                loop {
                    let n = match file.read(&mut buf) {
                        Ok(n) => n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
                    };
                    if n == 0 {
                        break;
                    }
                    let chunk_len = n as u64;
                    file_bytes = file_bytes.saturating_add(chunk_len);
                    if file_bytes > limits.max_file_bytes {
                        return Err(format!(
                            "refusing to hash file '{}' exceeding maximum size ({} bytes)",
                            rel, limits.max_file_bytes
                        ));
                    }
                    streamed_total_bytes = streamed_total_bytes.saturating_add(chunk_len);
                    if streamed_total_bytes > limits.max_total_bytes {
                        return Err(format!(
                            "refusing to hash directory tree exceeding maximum total size ({} bytes)",
                            limits.max_total_bytes
                        ));
                    }
                    hasher.update(&buf[..n]);
                }
                hasher.update([0u8]);
            }
        }
    }
    Ok(format!(
        "sha256:{}",
        data_encoding::HEXLOWER.encode(&hasher.finalize())
    ))
}

fn collect_hash_records(
    canonical_root: &Path,
    current_dir: &Path,
    depth: usize,
    state: &mut HashWalkState,
    out: &mut Vec<(String, HashEntryKind)>,
) -> Result<(), String> {
    if depth > state.limits.max_depth {
        return Err(format!(
            "refusing to hash directory tree exceeding maximum depth ({}): {}",
            state.limits.max_depth,
            current_dir.display()
        ));
    }
    let entries = fs::read_dir(current_dir)
        .map_err(|e| format!("failed to read directory {}: {e}", current_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read entry: {e}"))?;
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let rel = path
            .strip_prefix(canonical_root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if should_skip_rel(&rel, &file_name) {
            continue;
        }
        state.entry_count += 1;
        if state.entry_count > state.limits.max_entries {
            return Err(format!(
                "refusing to hash directory tree exceeding maximum entry count ({})",
                state.limits.max_entries
            ));
        }
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            let link_target = fs::read_link(&path)
                .map_err(|e| format!("failed to read symlink {}: {e}", path.display()))?;
            let resolved = fs::canonicalize(&path).map_err(|_| {
                format!(
                    "symlink '{}' escapes or points to missing target outside '{}'",
                    rel,
                    canonical_root.display()
                )
            })?;
            if !resolved.starts_with(canonical_root) {
                return Err(format!(
                    "symlink '{}' escapes source root '{}'",
                    rel,
                    canonical_root.display()
                ));
            }
            out.push((
                rel,
                HashEntryKind::Symlink {
                    target: link_target.to_string_lossy().replace('\\', "/"),
                },
            ));
        } else if ft.is_dir() {
            collect_hash_records(canonical_root, &path, depth + 1, state, out)?;
        } else if ft.is_file() {
            let len = meta.len();
            if len > state.limits.max_file_bytes {
                return Err(format!(
                    "refusing to hash file '{}' exceeding maximum size ({} bytes)",
                    rel, state.limits.max_file_bytes
                ));
            }
            state.total_bytes = state.total_bytes.saturating_add(len);
            if state.total_bytes > state.limits.max_total_bytes {
                return Err(format!(
                    "refusing to hash directory tree exceeding maximum total size ({} bytes)",
                    state.limits.max_total_bytes
                ));
            }
            out.push((rel, HashEntryKind::File { path }));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn dir_inode_key(dir: &Path) -> Result<Option<(u64, u64)>, String> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(dir)
        .map_err(|e| format!("failed to stat directory {}: {e}", dir.display()))?;
    Ok(Some((meta.dev(), meta.ino())))
}

#[cfg(not(unix))]
fn dir_inode_key(_dir: &Path) -> Result<Option<(u64, u64)>, String> {
    Ok(None)
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

struct CopyState {
    active_paths: HashSet<PathBuf>,
    active_inodes: HashSet<(u64, u64)>,
    copied_entries: usize,
    total_bytes: u64,
    max_file_bytes: u64,
    max_total_bytes: u64,
}

enum CopyFileError {
    LimitExceeded,
    Other(String),
}

fn copy_regular_file_bounded(
    src: &Path,
    dst: &Path,
    remaining_bytes: u64,
) -> Result<u64, CopyFileError> {
    let file = open_no_follow(src)
        .map_err(|e| CopyFileError::Other(format!("failed to open {}: {e}", src.display())))?;
    let meta = file
        .metadata()
        .map_err(|e| CopyFileError::Other(format!("failed to stat {}: {e}", src.display())))?;
    if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_file() {
        return Err(CopyFileError::Other(format!(
            "refusing to copy non-regular file: {}",
            src.display()
        )));
    }
    if meta.len() > remaining_bytes {
        return Err(CopyFileError::LimitExceeded);
    }
    restore_blocking_mode(&file);

    let mut dst_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| CopyFileError::Other(format!("failed to create {}: {e}", dst.display())))?;

    match io::copy(
        &mut file.take(remaining_bytes.saturating_add(1)),
        &mut dst_file,
    ) {
        Ok(n) if n <= remaining_bytes => Ok(n),
        Ok(_) => {
            drop(dst_file);
            let _ = fs::remove_file(dst);
            Err(CopyFileError::LimitExceeded)
        }
        Err(e) => {
            drop(dst_file);
            let _ = fs::remove_file(dst);
            Err(CopyFileError::Other(format!(
                "failed to copy {} to {}: {e}",
                src.display(),
                dst.display()
            )))
        }
    }
}

fn copy_file_into_state(src: &Path, dst: &Path, state: &mut CopyState) -> Result<(), String> {
    let remaining_total = state.max_total_bytes.saturating_sub(state.total_bytes);
    let limit = state.max_file_bytes.min(remaining_total);
    let copied = copy_regular_file_bounded(src, dst, limit).map_err(|err| match err {
        CopyFileError::LimitExceeded if state.max_file_bytes <= remaining_total => format!(
            "refusing to copy file '{}' exceeding maximum size ({} bytes)",
            src.display(),
            state.max_file_bytes
        ),
        CopyFileError::LimitExceeded => format!(
            "refusing to copy directory tree exceeding maximum total size ({} bytes)",
            state.max_total_bytes
        ),
        CopyFileError::Other(msg) => msg,
    })?;
    state.total_bytes = state.total_bytes.saturating_add(copied);
    Ok(())
}

/// Recursively copies `src` into `dst`, skipping `.git` and verifying symlinks stay confined to `src`.
pub fn copy_dir_confined(src: &Path, dst: &Path) -> Result<(), String> {
    copy_dir_confined_with_limits(src, dst, MAX_HASH_FILE_BYTES, MAX_HASH_TOTAL_BYTES)
}

fn copy_dir_confined_with_limits(
    src: &Path,
    dst: &Path,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<(), String> {
    let canonical_src = fs::canonicalize(src)
        .map_err(|e| format!("failed to canonicalize {}: {e}", src.display()))?;
    let mut state = CopyState {
        active_paths: HashSet::new(),
        active_inodes: HashSet::new(),
        copied_entries: 0,
        total_bytes: 0,
        max_file_bytes,
        max_total_bytes,
    };
    copy_dir_inner(&canonical_src, &canonical_src, dst, 0, &mut state)
}

fn copy_dir_inner(
    canonical_src: &Path,
    cur_src: &Path,
    cur_dst: &Path,
    depth: usize,
    state: &mut CopyState,
) -> Result<(), String> {
    if depth > MAX_COPY_DEPTH {
        return Err(format!(
            "refusing to copy directory tree exceeding maximum depth ({MAX_COPY_DEPTH}): {}",
            cur_src.display()
        ));
    }
    let canonical_cur = fs::canonicalize(cur_src)
        .map_err(|e| format!("failed to canonicalize {}: {e}", cur_src.display()))?;
    if !canonical_cur.starts_with(canonical_src) {
        return Err(format!(
            "refusing to copy directory escaping source root: {}",
            cur_src.display()
        ));
    }
    let inode_key = dir_inode_key(&canonical_cur)?;
    if !state.active_paths.insert(canonical_cur.clone()) {
        return Err(format!(
            "refusing to copy cyclic directory symlink: {}",
            cur_src.display()
        ));
    }
    if let Some(key) = inode_key
        && !state.active_inodes.insert(key)
    {
        state.active_paths.remove(&canonical_cur);
        return Err(format!(
            "refusing to copy cyclic directory inode: {}",
            cur_src.display()
        ));
    }

    let result = (|| -> Result<(), String> {
        fs::create_dir_all(cur_dst)
            .map_err(|e| format!("failed to create directory {}: {e}", cur_dst.display()))?;
        for entry in fs::read_dir(cur_src)
            .map_err(|e| format!("failed to read {}: {e}", cur_src.display()))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str == ".git"
                || name_str == ".DS_Store"
                || name_str.starts_with(".incoming-")
                || name_str.starts_with(".backup-")
            {
                continue;
            }
            state.copied_entries += 1;
            if state.copied_entries > MAX_COPY_ENTRIES {
                return Err(format!(
                    "refusing to copy directory tree exceeding maximum entry count ({MAX_COPY_ENTRIES})"
                ));
            }
            let src_path = entry.path();
            let dst_path: PathBuf = cur_dst.join(&name);
            let meta = fs::symlink_metadata(&src_path).map_err(|e| e.to_string())?;
            let ft = meta.file_type();
            if ft.is_symlink() || is_reparse_point(&meta) {
                let resolved = fs::canonicalize(&src_path)
                    .map_err(|_| format!("broken symlink: {}", src_path.display()))?;
                if !resolved.starts_with(canonical_src) {
                    return Err(format!(
                        "refusing to copy symlink escaping source root: {}",
                        src_path.display()
                    ));
                }
                if resolved.is_dir() {
                    copy_dir_inner(canonical_src, &resolved, &dst_path, depth + 1, state)?;
                } else {
                    copy_file_into_state(&resolved, &dst_path, state)?;
                }
            } else if ft.is_dir() {
                copy_dir_inner(canonical_src, &src_path, &dst_path, depth + 1, state)?;
            } else if ft.is_file() {
                copy_file_into_state(&src_path, &dst_path, state)?;
            }
        }
        Ok(())
    })();

    state.active_paths.remove(&canonical_cur);
    if let Some(key) = inode_key {
        state.active_inodes.remove(&key);
    }
    result
}

/// Deterministic unmanaged installation ID `adopted-<sha256[..24]>`.
pub fn unmanaged_skill_installation_id(scope: &str, dir_path: &Path) -> String {
    let canonical = fs::canonicalize(dir_path).unwrap_or_else(|_| dir_path.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(format!("{scope}:{}", canonical.display()).as_bytes());
    let hex_digest = data_encoding::HEXLOWER.encode(&hasher.finalize());
    format!("adopted-{}", &hex_digest[..24])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_source_root_hash_matches_legacy_wire_framing_across_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join(".cowork-plugin")).unwrap();

        let small = b"hello world\n";
        let large: Vec<u8> = (0..(HASH_STREAM_BUF_BYTES * 2 + 123))
            .map(|i| (i % 251) as u8)
            .collect();
        fs::write(root.join("a.txt"), small).unwrap();
        fs::write(root.join("sub/large.bin"), &large).unwrap();
        fs::write(root.join("empty.txt"), b"").unwrap();
        // Skipped entries must not influence the digest.
        fs::write(root.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
        fs::write(root.join(".DS_Store"), b"junk").unwrap();
        fs::write(root.join(".cowork-skill.json"), b"{}").unwrap();
        fs::write(root.join(".cowork-plugin/install.json"), b"{}").unwrap();
        fs::write(root.join(".incoming-tmp"), b"tmp").unwrap();
        fs::write(root.join(".backup-tmp"), b"tmp").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink("../a.txt", root.join("sub/link.txt")).unwrap();

        let mut expected = Sha256::new();
        expected.update(b"cowork-source-root-v1\0");
        let entries: Vec<(&[u8], &str, &[u8])> = vec![
            (b"file\0", "a.txt", small),
            (b"file\0", "empty.txt", b""),
            (b"file\0", "sub/large.bin", &large),
            #[cfg(unix)]
            (b"symlink\0", "sub/link.txt", b"../a.txt"),
        ];
        for (tag, rel, body) in entries {
            expected.update(tag);
            expected.update(rel.as_bytes());
            expected.update([0u8]);
            expected.update(body);
            expected.update([0u8]);
        }
        let expected_hex = format!(
            "sha256:{}",
            data_encoding::HEXLOWER.encode(&expected.finalize())
        );
        assert_eq!(compute_source_root_hash(root).unwrap(), expected_hex);
    }

    #[test]
    fn compute_source_root_hash_enforces_depth_entry_and_byte_limits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("d1/d2")).unwrap();
        fs::write(root.join("d1/d2/file.txt"), b"abcd").unwrap();
        fs::write(root.join("top.txt"), b"efgh").unwrap();

        let depth_err = compute_source_root_hash_with_limits(
            root,
            HashLimits {
                max_depth: 1,
                ..DEFAULT_HASH_LIMITS
            },
        )
        .unwrap_err();
        assert!(depth_err.contains("maximum depth"), "{depth_err}");

        let entry_err = compute_source_root_hash_with_limits(
            root,
            HashLimits {
                max_entries: 3,
                ..DEFAULT_HASH_LIMITS
            },
        )
        .unwrap_err();
        assert!(entry_err.contains("maximum entry count"), "{entry_err}");

        let file_err = compute_source_root_hash_with_limits(
            root,
            HashLimits {
                max_file_bytes: 3,
                ..DEFAULT_HASH_LIMITS
            },
        )
        .unwrap_err();
        assert!(file_err.contains("maximum size"), "{file_err}");

        let total_err = compute_source_root_hash_with_limits(
            root,
            HashLimits {
                max_file_bytes: 4,
                max_total_bytes: 7,
                ..DEFAULT_HASH_LIMITS
            },
        )
        .unwrap_err();
        assert!(total_err.contains("maximum total size"), "{total_err}");

        // Exact fit succeeds.
        assert!(
            compute_source_root_hash_with_limits(
                root,
                HashLimits {
                    max_depth: 2,
                    max_entries: 4,
                    max_file_bytes: 4,
                    max_total_bytes: 8,
                },
            )
            .is_ok()
        );
    }

    #[test]
    fn copy_dir_confined_enforces_byte_limits_and_refuses_symlink_destination() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src = root.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.txt"), b"abcd").unwrap();
        fs::write(src.join("sub/b.txt"), b"efgh").unwrap();

        let dst_file_cap = root.join("dst-file-cap");
        let file_err = copy_dir_confined_with_limits(&src, &dst_file_cap, 3, 100).unwrap_err();
        assert!(file_err.contains("maximum size"), "{file_err}");
        assert!(!dst_file_cap.join("a.txt").exists());
        assert!(!dst_file_cap.join("sub/b.txt").exists());

        let dst_total_cap = root.join("dst-total-cap");
        let total_err = copy_dir_confined_with_limits(&src, &dst_total_cap, 4, 7).unwrap_err();
        assert!(total_err.contains("maximum total size"), "{total_err}");
        assert!(
            !(dst_total_cap.join("a.txt").exists() && dst_total_cap.join("sub/b.txt").exists())
        );

        // Exact fit succeeds.
        let dst_exact = root.join("dst-exact");
        copy_dir_confined_with_limits(&src, &dst_exact, 4, 8).unwrap();
        assert_eq!(fs::read(dst_exact.join("a.txt")).unwrap(), b"abcd");
        assert_eq!(fs::read(dst_exact.join("sub/b.txt")).unwrap(), b"efgh");

        // Refuses to overwrite an existing regular destination file.
        let err = copy_dir_confined(&src, &dst_exact).unwrap_err();
        assert!(err.contains("failed to create"), "{err}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            // Confined symlinked file counts toward the copy byte budget.
            symlink("a.txt", src.join("alias.txt")).unwrap();
            let dst_over = root.join("dst-alias-over");
            let alias_err = copy_dir_confined_with_limits(&src, &dst_over, 4, 11).unwrap_err();
            assert!(alias_err.contains("maximum total size"), "{alias_err}");

            // Refuses to overwrite an existing symlink destination or its target.
            let outside = root.join("outside.txt");
            fs::write(&outside, b"keep").unwrap();
            let dst_symlink = root.join("dst-symlink");
            fs::create_dir_all(&dst_symlink).unwrap();
            let dst_link = dst_symlink.join("a.txt");
            symlink(&outside, &dst_link).unwrap();
            assert!(copy_dir_confined(&src, &dst_symlink).is_err());
            assert_eq!(fs::read(&outside).unwrap(), b"keep");
            let link_meta = fs::symlink_metadata(&dst_link).unwrap();
            assert!(link_meta.file_type().is_symlink());
        }
    }
}
