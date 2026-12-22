//! Existing-file publication must preserve metadata attached to the original inode, not
//! just the file's bytes or the permissions inherited from its parent.

use std::fs;
use std::path::{Path, PathBuf};

use cowork_config::ProviderName;
use cowork_tools::{ToolExecutionContext, create_builtin_tools};
use serde_json::{Value, json};

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn xattr_set(path: &Path, name: &str, value: &[u8]) -> std::io::Result<()> {
    use std::ffi::{CString, c_void};
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let c_name =
        CString::new(name).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::setxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            value.as_ptr().cast::<c_void>(),
            value.len(),
            0,
        )
    };
    #[cfg(target_os = "macos")]
    let rc = unsafe {
        libc::setxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            value.as_ptr().cast::<c_void>(),
            value.len(),
            0,
            0,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn xattr_get(path: &Path, name: &str) -> std::io::Result<Option<Vec<u8>>> {
    use std::ffi::{CString, c_void};
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let c_name =
        CString::new(name).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    #[cfg(target_os = "linux")]
    const MISSING_ERRNO: libc::c_int = libc::ENODATA;
    #[cfg(target_os = "macos")]
    const MISSING_ERRNO: libc::c_int = libc::ENOATTR;

    for _ in 0..8 {
        #[cfg(target_os = "linux")]
        let len =
            unsafe { libc::getxattr(c_path.as_ptr(), c_name.as_ptr(), std::ptr::null_mut(), 0) };
        #[cfg(target_os = "macos")]
        let len = unsafe {
            libc::getxattr(
                c_path.as_ptr(),
                c_name.as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
                0,
            )
        };
        if len < 0 {
            let err = std::io::Error::last_os_error();
            return if err.raw_os_error() == Some(MISSING_ERRNO) {
                Ok(None)
            } else {
                Err(err)
            };
        }
        if len == 0 {
            return Ok(Some(Vec::new()));
        }
        let mut buf = vec![0u8; len as usize];
        #[cfg(target_os = "linux")]
        let n = unsafe {
            libc::getxattr(
                c_path.as_ptr(),
                c_name.as_ptr(),
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len(),
            )
        };
        #[cfg(target_os = "macos")]
        let n = unsafe {
            libc::getxattr(
                c_path.as_ptr(),
                c_name.as_ptr(),
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len(),
                0,
                0,
            )
        };
        if n >= 0 {
            buf.truncate(n as usize);
            return Ok(Some(buf));
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(MISSING_ERRNO) {
            return Ok(None);
        }
        if err.raw_os_error() != Some(libc::ERANGE) {
            return Err(err);
        }
    }
    Err(std::io::Error::from_raw_os_error(libc::ERANGE))
}

fn fixture(root: &Path) -> (PathBuf, ToolExecutionContext) {
    let root = fs::canonicalize(root).unwrap();
    let home = root.join("home");
    let ws = root.join("workspace");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&ws).unwrap();
    let file = ws.join("notes.txt");
    fs::write(&file, "draft").unwrap();
    (
        file,
        ToolExecutionContext::new_for_tests(home, ws, ProviderName::Openai, "gpt-5.4"),
    )
}

async fn mutate(
    ctx: &ToolExecutionContext,
    tool: &str,
    args: Value,
) -> Result<(), cowork_tools::ToolError> {
    create_builtin_tools(ctx)[tool]
        .execute(serde_json::from_value(args).unwrap(), ctx)
        .await
        .map(|_| ())
}

#[tokio::test]
async fn edit_overwrite_and_append_retain_file_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let (file, ctx) = fixture(dir.path());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    xattr_set(&file, "user.cowork.test", b"tag").unwrap();
    #[cfg(windows)]
    let stream = file.with_file_name("notes.txt:metadata");
    #[cfg(windows)]
    fs::write(&stream, b"tag").unwrap();
    #[cfg(windows)]
    let dacl = || {
        let out = std::process::Command::new("icacls.exe")
            .arg(&file)
            .output()
            .unwrap();
        assert!(out.status.success());
        out.stdout
    };
    #[cfg(windows)]
    let original_dacl = {
        assert!(
            std::process::Command::new("icacls.exe")
                .arg(&file)
                .args(["/deny", "*S-1-1-0:(X)"])
                .status()
                .unwrap()
                .success()
        );
        dacl()
    };
    #[cfg(target_os = "macos")]
    {
        assert!(
            std::process::Command::new("/bin/chmod")
                .args(["+a", "everyone deny execute"])
                .arg(&file)
                .status()
                .unwrap()
                .success()
        );
    }
    for (tool, args, expected) in [
        (
            "edit",
            json!({"filePath":"notes.txt", "oldString":"draft", "newString":"revised"}),
            "revised",
        ),
        (
            "write",
            json!({"filePath":"notes.txt", "content":"final"}),
            "final",
        ),
        (
            "write",
            json!({"filePath":"notes.txt", "content":"!", "mode":"append"}),
            "final!",
        ),
    ] {
        mutate(&ctx, tool, args).await.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        assert_eq!(
            xattr_get(&file, "user.cowork.test").unwrap().as_deref(),
            Some(b"tag".as_slice())
        );
        #[cfg(windows)]
        {
            assert_eq!(fs::read(&stream).unwrap(), b"tag");
            assert_eq!(dacl(), original_dacl);
        }
        #[cfg(target_os = "macos")]
        {
            let acl = std::process::Command::new("/bin/ls")
                .arg("-le")
                .arg(&file)
                .output()
                .unwrap();
            assert!(String::from_utf8_lossy(&acl.stdout).contains("everyone deny execute"));
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn edit_keeps_the_files_acl_not_the_parents_current_default() {
    use std::os::unix::fs::MetadataExt;

    let tmp = tempfile::tempdir().unwrap();
    let (file, ctx) = fixture(tmp.path());
    // Linux's posix_acl_xattr_header v2 and posix_acl_xattr_entry wire format.
    let named_uid = file.metadata().unwrap().uid();
    let acl = |named_perm: u16| {
        let mut bytes = 2u32.to_le_bytes().to_vec();
        for (tag, perm, id) in [
            (1u16, 6u16, u32::MAX),
            (2, named_perm, named_uid),
            (4, 4, u32::MAX),
            (16, 4, u32::MAX),
            (32, 0, u32::MAX),
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(perm.to_le_bytes());
            bytes.extend(id.to_le_bytes());
        }
        bytes
    };
    let access = "system.posix_acl_access";
    xattr_set(file.parent().unwrap(), "system.posix_acl_default", &acl(4)).unwrap();
    // File predates the parent's default ACL. A fresh stage would inherit the named ACE.
    mutate(
        &ctx,
        "write",
        json!({"filePath":"notes.txt", "content":"edited"}),
    )
    .await
    .unwrap();
    assert!(xattr_get(&file, access).unwrap().is_none());
    xattr_set(&file, access, &acl(0)).unwrap();
    mutate(
        &ctx,
        "write",
        json!({"filePath":"notes.txt", "content":"again"}),
    )
    .await
    .unwrap();
    assert_eq!(xattr_get(&file, access).unwrap(), Some(acl(0)));
}

#[cfg(unix)]
#[tokio::test]
async fn replacing_a_set_id_file_fails_without_changing_its_bytes_or_mode() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let (file, ctx) = fixture(tmp.path());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o4755)).unwrap();
    let err = mutate(
        &ctx,
        "write",
        json!({"filePath":"notes.txt", "content":"replacement"}),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("set-id"), "{err}");
    assert_eq!(fs::read(&file).unwrap(), b"draft");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
        0o4755
    );
}
