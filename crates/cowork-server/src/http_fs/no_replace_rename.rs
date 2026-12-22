//! Renames that never replace an existing destination, for `/cowork/fs/rename` and
//! `/cowork/fs/trash` (`renameWithoutReplacing` in `src/server/webDesktopRoutes.ts`).
//!
//! `std::fs::rename` silently replaces an existing destination on Unix (and on Windows), so a
//! destination check followed by a rename lets two concurrent requests both pass the check and the
//! second one overwrite the first entry. Two layers close that race:
//!
//! 1. A process-wide lock keyed by destination (parent directory plus lowercased name, like the TS
//!    `pendingRenames` map) serializes the check and the rename against every other server request
//!    aiming at the same name.
//! 2. Where the OS offers one, the rename itself is an atomic no-replace operation (Linux
//!    `renameat2(RENAME_NOREPLACE)`, macOS `renamex_np(RENAME_EXCL)`, Windows `MoveFileExW`
//!    without `MOVEFILE_REPLACE_EXISTING`), so even a process outside the server cannot have its
//!    entry replaced. Filesystems that reject the flag fall back to a plain rename, which the lock
//!    still keeps race-free within the server.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use cowork_config::sync::Mutex;

type DestinationLocks = Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>;

static PENDING_RENAMES: LazyLock<DestinationLocks> = LazyLock::new(Default::default);

/// Lock key for `destination`: its parent with the lowercased file name, so case variants of one
/// name (which collide on case-insensitive filesystems) share a lock.
fn destination_key(destination: &Path) -> PathBuf {
    let name = destination
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match destination.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

/// Runs `f` while holding the process-wide lock for `destination`.
fn with_destination_lock<T>(destination: &Path, f: impl FnOnce() -> T) -> T {
    let key = destination_key(destination);
    let entry = Arc::clone(PENDING_RENAMES.lock().entry(key.clone()).or_default());
    let result = {
        let _guard = entry.lock();
        f()
    };
    let mut map = PENDING_RENAMES.lock();
    // Clones are only taken under the map lock, so a count of 2 (the map's and ours) means no
    // other request is waiting on this destination.
    if map.get(&key).is_some_and(|held| Arc::ptr_eq(held, &entry)) && Arc::strong_count(&entry) == 2
    {
        map.remove(&key);
    }
    result
}

/// Whether `dir` contains an entry whose name is byte-for-byte `name`.
#[cfg(not(unix))]
fn directory_has_exact_entry(dir: &Path, name: &OsStr) -> io::Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        if entry?.file_name() == name {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether renaming `source` to an existing `destination` is only a case change of the source
/// itself on a case-insensitive filesystem: the names differ only in case and the directory has
/// no entry spelled exactly like `destination` (on a case-sensitive filesystem `Report.txt` and
/// `report.txt` can both exist, and the latter is a distinct entry).
#[cfg(not(unix))]
fn is_case_only_rename(source: &Path, destination: &Path) -> io::Result<bool> {
    let (Some(source_name), Some(destination_name), Some(parent)) = (
        source.file_name(),
        destination.file_name(),
        destination.parent(),
    ) else {
        return Ok(false);
    };
    if !source_name
        .to_string_lossy()
        .eq_ignore_ascii_case(&destination_name.to_string_lossy())
    {
        return Ok(false);
    }
    Ok(!directory_has_exact_entry(parent, destination_name)?)
}

/// Renames `source` to `destination` unless an entry already exists there, in which case it
/// fails with [`io::ErrorKind::AlreadyExists`] and touches nothing. A case-only rename of the
/// source on a case-insensitive filesystem is allowed, and `source == destination` only checks
/// that the source exists. Works for files, directories and symlinks (which are not followed).
/// Blocking.
#[cfg(not(unix))]
pub(super) fn rename_without_replacing(source: &Path, destination: &Path) -> io::Result<()> {
    if source == destination {
        return std::fs::symlink_metadata(source).map(|_| ());
    }
    with_destination_lock(destination, || {
        match std::fs::symlink_metadata(destination) {
            Ok(_) => {
                if !is_case_only_rename(source, destination)? {
                    return Err(already_exists());
                }
                // The "existing" destination is the source itself; a no-replace rename would
                // refuse it, and a plain rename only changes the name's case.
                std::fs::rename(source, destination)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                atomic_rename_no_replace(source, destination)
            }
            Err(err) => Err(err),
        }
    })
}

#[cfg(unix)]
fn same_dir(a: &std::fs::File, b: &std::fs::File) -> io::Result<bool> {
    if std::ptr::eq(a, b) {
        return Ok(true);
    }
    Ok(cowork_storage::safe_open::same_file_identity(
        &a.metadata()?,
        &b.metadata()?,
    ))
}

#[cfg(unix)]
pub(super) fn lstat_at(dir: &std::fs::File, name: &OsStr) -> io::Result<libc::stat> {
    use std::os::fd::AsRawFd;
    let c_name = c_os_str(name)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `dir` is a valid open directory fd, `c_name` is a valid NUL-terminated C string,
    // and `fstatat` initializes `stat` on return `0`.
    let rc = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            c_name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc == 0 {
        // SAFETY: `fstatat` returned `0`, so `stat` is initialized.
        Ok(unsafe { stat.assume_init() })
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Clears thread-local `errno` before `libc::readdir` so a `NULL` return distinguishes end of
/// directory (`0`) from an error (non-zero). Returns `false` on Unix targets without a mapped
/// setter so callers do not misread a stale `errno`.
#[cfg(unix)]
fn clear_errno() -> bool {
    #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
    {
        // SAFETY: `__error` returns a valid pointer to the calling thread's `errno`.
        unsafe { *libc::__error() = 0 };
        true
    }
    #[cfg(any(target_os = "linux", target_os = "dragonfly"))]
    {
        // SAFETY: `__errno_location` returns a valid pointer to the calling thread's `errno`.
        unsafe { *libc::__errno_location() = 0 };
        true
    }
    #[cfg(any(target_os = "android", target_os = "openbsd", target_os = "netbsd"))]
    {
        // SAFETY: `__errno` returns a valid pointer to the calling thread's `errno`.
        unsafe { *libc::__errno() = 0 };
        true
    }
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "android",
        target_os = "openbsd",
        target_os = "netbsd",
    )))]
    {
        false
    }
}

/// Whether the pinned directory `dir` contains an entry whose name is byte-for-byte `name`.
#[cfg(unix)]
fn directory_has_exact_entry_at(dir: &std::fs::File, name: &OsStr) -> io::Result<bool> {
    use std::ffi::CStr;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;

    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` came from a successful `fdopendir` and is closed exactly once.
            unsafe { libc::closedir(self.0) };
        }
    }

    let target = name.as_bytes();
    // Open a fresh description of the same directory inode at offset 0 so `fdopendir`/`closedir`
    // owns its own descriptor without disturbing `dir` or traversing any parent path.
    // SAFETY: `dir` is a valid open directory fd and `c"."` is a valid NUL-terminated C string.
    let scan_fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if scan_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `scan_fd` is a freshly opened directory fd owned exclusively here.
    let dirp = unsafe { libc::fdopendir(scan_fd) };
    if dirp.is_null() {
        let err = io::Error::last_os_error();
        // SAFETY: `fdopendir` failed, so ownership of `scan_fd` remains here.
        unsafe { libc::close(scan_fd) };
        return Err(err);
    }
    let _guard = DirGuard(dirp);

    loop {
        let errno_cleared = clear_errno();
        // SAFETY: `dirp` is a valid directory stream used exclusively by this call.
        let entry = unsafe { libc::readdir(dirp) };
        if entry.is_null() {
            if errno_cleared
                && let Some(code) = io::Error::last_os_error().raw_os_error()
                && code != 0
            {
                return Err(io::Error::from_raw_os_error(code));
            }
            return Ok(false);
        }
        // SAFETY: `entry` is non-null until the next `readdir`/`closedir`, and `d_name` is a
        // NUL-terminated C string per POSIX.
        let entry_name =
            unsafe { CStr::from_ptr((&raw const (*entry).d_name).cast::<libc::c_char>()) };
        if entry_name.to_bytes() == target {
            return Ok(true);
        }
    }
}

/// Whether renaming `source_name` in `source_dir` to an existing `destination_name` in
/// `destination_dir` is strictly a case change of the same entry on a case-insensitive filesystem.
#[cfg(unix)]
fn is_case_only_rename_at(
    is_same_dir: bool,
    source_dir: &std::fs::File,
    source_name: &OsStr,
    destination_dir: &std::fs::File,
    destination_name: &OsStr,
    dst_stat: &libc::stat,
) -> io::Result<bool> {
    if !is_same_dir
        || !source_name
            .to_string_lossy()
            .eq_ignore_ascii_case(&destination_name.to_string_lossy())
    {
        return Ok(false);
    }
    let src_stat = lstat_at(source_dir, source_name)?;
    if src_stat.st_dev != dst_stat.st_dev || src_stat.st_ino != dst_stat.st_ino {
        return Ok(false);
    }
    Ok(!directory_has_exact_entry_at(
        destination_dir,
        destination_name,
    )?)
}

/// Directory-fd-pinned counterpart of `rename_without_replacing` on Unix. All metadata checks and
/// renames run relative to `source_dir` and `destination_dir` so swapping an ancestor directory
/// for a symlink cannot redirect the operation. `destination_lock_path` keys the process-wide
/// per-destination lock and is never passed to a filesystem syscall. Blocking.
#[cfg(unix)]
pub(super) fn rename_without_replacing_at(
    source_dir: &std::fs::File,
    source_name: &OsStr,
    destination_dir: &std::fs::File,
    destination_name: &OsStr,
    destination_lock_path: &Path,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    let is_same_dir = same_dir(source_dir, destination_dir)?;
    if is_same_dir && source_name == destination_name {
        return lstat_at(source_dir, source_name).map(|_| ());
    }
    let src_fd = source_dir.as_raw_fd();
    let dst_fd = destination_dir.as_raw_fd();
    with_destination_lock(destination_lock_path, || {
        match lstat_at(destination_dir, destination_name) {
            Ok(dst_stat) => {
                if !is_case_only_rename_at(
                    is_same_dir,
                    source_dir,
                    source_name,
                    destination_dir,
                    destination_name,
                    &dst_stat,
                )? {
                    return Err(already_exists());
                }
                // The "existing" destination is the source itself; a no-replace rename would
                // refuse it, and a plain rename only changes the name's case.
                plain_rename_fds(src_fd, source_name, dst_fd, destination_name)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                atomic_rename_no_replace_fds(src_fd, source_name, dst_fd, destination_name)
            }
            Err(err) => Err(err),
        }
    })
}

fn already_exists() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "An entry with that name already exists",
    )
}

#[cfg(unix)]
fn c_os_str(name: &OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
}

#[cfg(unix)]
fn plain_rename_fds(
    from_dirfd: libc::c_int,
    source_name: &OsStr,
    to_dirfd: libc::c_int,
    destination_name: &OsStr,
) -> io::Result<()> {
    let from = c_os_str(source_name)?;
    let to = c_os_str(destination_name)?;
    // SAFETY: both descriptors are valid open directories and both pointers are valid
    // NUL-terminated C strings that outlive the call.
    let rc = unsafe { libc::renameat(from_dirfd, from.as_ptr(), to_dirfd, to.as_ptr()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Errors meaning the kernel or filesystem does not support the no-replace flag. A genuine error
/// of the same kind resurfaces from the fallback rename, since the destination was just found
/// absent under the lock.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
fn no_replace_unsupported(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(code) if code == libc::ENOSYS
            || code == libc::EINVAL
            || code == libc::ENOTSUP
            || code == libc::EOPNOTSUPP
            || code == libc::EPERM
    )
}

#[cfg(target_os = "linux")]
fn atomic_rename_no_replace_fds(
    from_dirfd: libc::c_int,
    source_name: &OsStr,
    to_dirfd: libc::c_int,
    destination_name: &OsStr,
) -> io::Result<()> {
    let from = c_os_str(source_name)?;
    let to = c_os_str(destination_name)?;
    // Raw syscall rather than the `renameat2` wrapper, which needs glibc 2.28+.
    // SAFETY: both descriptors are valid open directories and both pointers are valid
    // NUL-terminated strings that outlive the call.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            from_dirfd,
            from.as_ptr(),
            to_dirfd,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if no_replace_unsupported(&err) {
        plain_rename_fds(from_dirfd, source_name, to_dirfd, destination_name)
    } else {
        Err(err)
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn atomic_rename_no_replace_fds(
    from_dirfd: libc::c_int,
    source_name: &OsStr,
    to_dirfd: libc::c_int,
    destination_name: &OsStr,
) -> io::Result<()> {
    let from = c_os_str(source_name)?;
    let to = c_os_str(destination_name)?;
    // SAFETY: both descriptors are valid open directories and both pointers are valid
    // NUL-terminated strings that outlive the call.
    let rc = unsafe {
        libc::renameatx_np(
            from_dirfd,
            from.as_ptr(),
            to_dirfd,
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if no_replace_unsupported(&err) {
        plain_rename_fds(from_dirfd, source_name, to_dirfd, destination_name)
    } else {
        Err(err)
    }
}

/// No atomic no-replace rename on this Unix platform: the destination lock keeps the check and
/// the rename race-free within the server.
#[cfg(all(
    unix,
    not(any(target_os = "linux", target_os = "macos", target_os = "ios"))
))]
fn atomic_rename_no_replace_fds(
    from_dirfd: libc::c_int,
    source_name: &OsStr,
    to_dirfd: libc::c_int,
    destination_name: &OsStr,
) -> io::Result<()> {
    plain_rename_fds(from_dirfd, source_name, to_dirfd, destination_name)
}

#[cfg(windows)]
fn atomic_rename_no_replace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }
    let from = wide(source);
    let to = wide(destination);
    // No `MOVEFILE_REPLACE_EXISTING`: an existing destination fails with
    // `ERROR_ALREADY_EXISTS`/`ERROR_FILE_EXISTS`, which std maps to `AlreadyExists`.
    // SAFETY: both pointers are valid NUL-terminated UTF-16 strings that outlive the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// No atomic no-replace rename on this platform: the destination lock keeps the check and the
/// rename race-free within the server.
#[cfg(not(any(unix, windows)))]
fn atomic_rename_no_replace(source: &Path, destination: &Path) -> io::Result<()> {
    std::fs::rename(source, destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn open_parent(path: &Path) -> (std::fs::File, &OsStr) {
        let parent = path.parent().expect("parent");
        let name = path.file_name().expect("file_name");
        (std::fs::File::open(parent).expect("open parent"), name)
    }

    #[cfg(unix)]
    fn rename_without_replacing(source: &Path, destination: &Path) -> io::Result<()> {
        let (src_dir, src_name) = open_parent(source);
        let (dst_dir, dst_name) = open_parent(destination);
        rename_without_replacing_at(&src_dir, src_name, &dst_dir, dst_name, destination)
    }

    #[cfg(unix)]
    fn atomic_rename_no_replace(source: &Path, destination: &Path) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let (src_dir, src_name) = open_parent(source);
        let (dst_dir, dst_name) = open_parent(destination);
        atomic_rename_no_replace_fds(src_dir.as_raw_fd(), src_name, dst_dir.as_raw_fd(), dst_name)
    }

    #[test]
    fn refuses_existing_destination_and_keeps_both_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let err = rename_without_replacing(&a, &b).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "b");
    }

    #[test]
    fn atomic_rename_refuses_existing_destination() {
        // Bypasses the lock and the pre-check, so this exercises the OS-level no-replace path.
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        if cfg!(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "ios",
            windows
        )) {
            match atomic_rename_no_replace(&a, &b) {
                Err(err) => assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}"),
                // A filesystem without no-replace support fell back to a plain rename.
                Ok(()) => assert_eq!(std::fs::read_to_string(&b).unwrap(), "a"),
            }
        }
    }

    #[test]
    fn renames_directories_and_releases_locks() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("f"), "f").unwrap();
        let moved = tmp.path().join("moved");
        rename_without_replacing(&dir, &moved).unwrap();
        assert_eq!(std::fs::read_to_string(moved.join("f")).unwrap(), "f");
        assert!(
            !PENDING_RENAMES
                .lock()
                .contains_key(&destination_key(&moved))
        );
    }

    #[test]
    fn same_path_only_checks_existence() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        assert_eq!(
            rename_without_replacing(&a, &a).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        std::fs::write(&a, "a").unwrap();
        rename_without_replacing(&a, &a).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "a");
    }

    #[cfg(unix)]
    #[test]
    fn pinned_rename_ignores_parent_swap_for_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let real_dir = tmp.path().join("real");
        let moved_dir = tmp.path().join("moved");
        let outside_dir = tmp.path().join("outside");
        std::fs::create_dir(&real_dir).unwrap();
        std::fs::create_dir(&outside_dir).unwrap();
        std::fs::write(real_dir.join("a.txt"), "inside").unwrap();

        let pinned = std::fs::File::open(&real_dir).unwrap();
        std::fs::rename(&real_dir, &moved_dir).unwrap();
        std::os::unix::fs::symlink(&outside_dir, &real_dir).unwrap();

        rename_without_replacing_at(
            &pinned,
            OsStr::new("a.txt"),
            &pinned,
            OsStr::new("b.txt"),
            &real_dir.join("b.txt"),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(moved_dir.join("b.txt")).unwrap(),
            "inside"
        );
        assert!(!outside_dir.join("b.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn directory_has_exact_entry_at_clears_stale_errno_and_matches_exact_name() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("Report.txt"), "r").unwrap();
        let dir = std::fs::File::open(tmp.path()).unwrap();

        // Populate thread-local errno with ENOENT before scanning; EOF must not misreport it.
        assert!(std::fs::File::open(tmp.path().join("definitely-missing")).is_err());
        assert!(!directory_has_exact_entry_at(&dir, OsStr::new("report.txt")).unwrap());
        assert!(directory_has_exact_entry_at(&dir, OsStr::new("Report.txt")).unwrap());
    }
}
