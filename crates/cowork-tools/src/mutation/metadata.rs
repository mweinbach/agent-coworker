//! Metadata that must survive replacement of an existing file with a staged inode.

use std::fs::{self, File};
use std::io;
use std::path::Path;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) fn preserve(source: &File, stage: &File) -> io::Result<()> {
    let original = source.metadata()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;

        // ACL entries for the owning user and group only mean the same thing if those
        // identities survive the replacement. Do not grant set-id to changed contents.
        if original.mode() & 0o6000 != 0 {
            return Err(io::Error::other("refusing to replace a set-id file"));
        }
        let staged = stage.metadata()?;
        if (staged.uid(), staged.gid()) != (original.uid(), original.gid()) {
            // SAFETY: stage owns a live fd and the IDs come from the original inode.
            if unsafe { libc::fchown(stage.as_raw_fd(), original.uid(), original.gid()) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    #[cfg(windows)]
    copy_staging_dacl(source, stage)?;
    stage.set_permissions(original.permissions())?;
    #[cfg(target_os = "linux")]
    copy_linux_xattrs(source, stage)?;
    #[cfg(target_os = "macos")]
    copy_macos_metadata(source, stage)?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn preserve(_source: &File, _stage: &File) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "preserving access metadata for existing files is not supported on this platform",
    ))
}

#[cfg(target_os = "linux")]
fn copy_linux_xattrs(source: &File, stage: &File) -> io::Result<()> {
    use std::ffi::{CStr, CString, c_void};
    use std::os::fd::AsRawFd;
    use std::ptr;

    const MAX_XATTR_RETRIES: usize = 8;

    fn list_xattrs(fd: libc::c_int) -> io::Result<Vec<CString>> {
        for _ in 0..MAX_XATTR_RETRIES {
            // SAFETY: `fd` is a live descriptor; null pointer with size 0 queries the byte length.
            let len = unsafe { libc::flistxattr(fd, ptr::null_mut(), 0) };
            if len < 0 {
                return Err(io::Error::last_os_error());
            }
            if len == 0 {
                return Ok(Vec::new());
            }
            let mut buf = vec![0u8; len as usize];
            // SAFETY: `fd` is live and `buf` is valid for `buf.len()` writable bytes.
            let n = unsafe { libc::flistxattr(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                buf.truncate(n as usize);
                return buf
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        CString::new(s).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
                    })
                    .collect();
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ERANGE) {
                return Err(err);
            }
        }
        Err(io::Error::from_raw_os_error(libc::ERANGE))
    }

    fn get_xattr(fd: libc::c_int, name: &CStr) -> io::Result<Option<Vec<u8>>> {
        for _ in 0..MAX_XATTR_RETRIES {
            // SAFETY: `fd` is live, `name` is NUL-terminated, and size 0 queries the byte length.
            let len = unsafe { libc::fgetxattr(fd, name.as_ptr(), ptr::null_mut(), 0) };
            if len < 0 {
                let err = io::Error::last_os_error();
                return if err.raw_os_error() == Some(libc::ENODATA) {
                    Ok(None)
                } else {
                    Err(err)
                };
            }
            if len == 0 {
                return Ok(Some(Vec::new()));
            }
            let mut buf = vec![0u8; len as usize];
            // SAFETY: `fd` is live, `name` is NUL-terminated, and `buf` holds `buf.len()` bytes.
            let n = unsafe {
                libc::fgetxattr(
                    fd,
                    name.as_ptr(),
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len(),
                )
            };
            if n >= 0 {
                buf.truncate(n as usize);
                return Ok(Some(buf));
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENODATA) {
                return Ok(None);
            }
            if err.raw_os_error() != Some(libc::ERANGE) {
                return Err(err);
            }
        }
        Err(io::Error::from_raw_os_error(libc::ERANGE))
    }

    fn set_xattr(fd: libc::c_int, name: &CStr, value: &[u8]) -> io::Result<()> {
        // SAFETY: `fd` is live, `name` is NUL-terminated, and `value` is valid for `value.len()` bytes.
        let rc = unsafe {
            libc::fsetxattr(
                fd,
                name.as_ptr(),
                value.as_ptr().cast::<c_void>(),
                value.len(),
                0,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn remove_xattr(fd: libc::c_int, name: &CStr) -> io::Result<()> {
        // SAFETY: `fd` is live and `name` is NUL-terminated.
        if unsafe { libc::fremovexattr(fd, name.as_ptr()) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    let (src_fd, dst_fd) = (source.as_raw_fd(), stage.as_raw_fd());
    let attrs = match list_xattrs(src_fd) {
        Ok(attrs) => attrs,
        Err(e) if e.raw_os_error() == Some(libc::EOPNOTSUPP) => return Ok(()),
        Err(e) => return Err(e),
    };
    const ACCESS_ACL: &CStr = c"system.posix_acl_access";
    // POSIX ACLs are stored as xattrs. A default ACL on the parent may have given the
    // stage an access ACL that the original explicitly lacked.
    let acl = |fd: libc::c_int| match get_xattr(fd, ACCESS_ACL) {
        Err(e) if e.raw_os_error() == Some(libc::EOPNOTSUPP) => Ok(None),
        result => result,
    };
    let desired = acl(src_fd)?;
    if desired != acl(dst_fd)? {
        match desired {
            Some(acl) => set_xattr(dst_fd, ACCESS_ACL, &acl)?,
            None => remove_xattr(dst_fd, ACCESS_ACL)?,
        }
    }
    for name in attrs {
        if name.as_c_str() == ACCESS_ACL {
            continue;
        }
        if matches!(
            name.as_bytes(),
            b"security.capability" | b"security.ima" | b"security.evm"
        ) {
            return Err(io::Error::other(
                "refusing to transfer privileges or a signature to changed file contents",
            ));
        }
        let value = get_xattr(src_fd, &name)?
            .ok_or_else(|| io::Error::other("file attributes changed during mutation"))?;
        // An automatically assigned SELinux label may already be correct, but not settable.
        if get_xattr(dst_fd, &name)?.as_ref() != Some(&value) {
            set_xattr(dst_fd, &name, &value)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn copy_macos_metadata(source: &File, stage: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::ptr;

    // COPYFILE_XATTR handles Finder metadata and resource forks without buffering the
    // data fork. COPYFILE_ACL merges inherited ACEs with the parent directory's *current*
    // ACL, so instead copy the actual ACL of the inode being replaced.
    let (src, dst) = (source.as_raw_fd(), stage.as_raw_fd());
    copy_macos_acl(src, dst)?;
    // SAFETY: both descriptors remain open and refer to distinct regular files.
    if unsafe { libc::fcopyfile(src, dst, ptr::null_mut(), libc::COPYFILE_XATTR) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn copy_macos_acl(src: libc::c_int, dst: libc::c_int) -> io::Result<()> {
    use std::ffi::c_void;

    unsafe extern "C" {
        fn acl_get_fd(fd: libc::c_int) -> *mut c_void;
        fn acl_init(count: libc::c_int) -> *mut c_void;
        fn acl_set_fd(fd: libc::c_int, acl: *mut c_void) -> libc::c_int;
        fn acl_free(acl: *mut c_void) -> libc::c_int;
    }
    // SAFETY: acl_get_fd returns an owned ACL, or null and errno. An empty ACL clears
    // any inherited entries on the stage when the source has no ACL (ENOENT).
    unsafe {
        let mut acl = acl_get_fd(src);
        if acl.is_null() {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::ENOTSUP) => return Ok(()),
                Some(libc::ENOENT) => {
                    let inherited = acl_get_fd(dst);
                    if inherited.is_null() {
                        let err = io::Error::last_os_error();
                        return if err.raw_os_error() == Some(libc::ENOENT) {
                            Ok(())
                        } else {
                            Err(err)
                        };
                    }
                    acl_free(inherited);
                    acl = acl_init(0);
                }
                _ => return Err(err),
            }
            if acl.is_null() {
                return Err(io::Error::last_os_error());
            }
        }
        let result = if acl_set_fd(dst, acl) == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
        acl_free(acl);
        result
    }
}

#[cfg(windows)]
fn copy_staging_dacl(source: &File, stage: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use std::ptr;
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, PROTECTED_DACL_SECURITY_INFORMATION,
        SetKernelObjectSecurity,
    };

    let mut size = 0;
    // SAFETY: the zero-length call reports the size of the self-relative descriptor;
    // the second call writes into an aligned buffer of at least that size. Both file
    // handles and the descriptor remain live throughout the calls.
    unsafe {
        if GetKernelObjectSecurity(
            source.as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            0,
            &mut size,
        ) == 0
        {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
                return Err(err);
            }
        }
        let mut buf = vec![0u32; (size as usize).div_ceil(4)];
        let descriptor = buf.as_mut_ptr().cast();
        if GetKernelObjectSecurity(
            source.as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            descriptor,
            size,
            &mut size,
        ) == 0
            || SetKernelObjectSecurity(
                stage.as_raw_handle(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                descriptor,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub(super) fn publish(stage: &Path, target: &Path, _existing: bool) -> io::Result<()> {
    #[cfg(windows)]
    if _existing {
        return replace_windows_file(stage, target);
    }
    fs::rename(stage, target)
}

#[cfg(windows)]
fn replace_windows_file(stage: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileW, ReplaceFileW};

    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let recovery = stage.with_extension("orig");
    let (target_w, stage_w, recovery_w) = (wide(target), wide(stage), wide(&recovery));
    // SAFETY: these are terminated path buffers, all live for the call. No ignore-merge
    // flags: the old DACL and alternate streams must survive. Supply a temporary backup
    // because ReplaceFileW can otherwise delete the original on a rename error (1176).
    if unsafe {
        ReplaceFileW(
            target_w.as_ptr(),
            stage_w.as_ptr(),
            recovery_w.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    } == 0
    {
        let err = io::Error::last_os_error();
        if recovery.try_exists()? {
            // Never clobber a target created concurrently during recovery.
            // SAFETY: MoveFileW uses the same live path buffers and does not replace files.
            if unsafe { MoveFileW(recovery_w.as_ptr(), target_w.as_ptr()) } == 0 {
                return Err(io::Error::other(format!(
                    "{err}; recover the original from '{}'",
                    recovery.display()
                )));
            }
        }
        return Err(err);
    }
    fs::remove_file(&recovery).map_err(|e| {
        io::Error::other(format!(
            "replacement was published but its original remains at '{}': {e}",
            recovery.display()
        ))
    })
}
