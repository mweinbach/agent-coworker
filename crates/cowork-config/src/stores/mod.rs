use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

pub mod connections;
pub mod custom_models;
pub mod discovery_cache;
pub mod model_preferences;

/// Maximum byte size accepted when reading a JSON store or discovery cache file (16 MiB).
const MAX_STORE_FILE_BYTES: u64 = 16 * 1024 * 1024;

fn is_symlink_or_reparse_point(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

#[cfg(unix)]
fn restore_blocking_mode(file: &fs::File) {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is a valid open descriptor owned by `file` for the duration of these calls.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 && flags & libc::O_NONBLOCK != 0 {
            libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK);
        }
    }
}

/// Reads a UTF-8 store file without following a final-component symbolic link (or Windows reparse
/// point), rejecting non-regular files and files larger than `max_bytes`.
fn read_store_file_bounded(path: &Path, max_bytes: u64) -> io::Result<String> {
    let lmeta = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse_point(&lmeta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Store path must not be a symbolic link.",
        ));
    }
    if !lmeta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Store path is not a regular file.",
        ));
    }
    if lmeta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Store file exceeds the {max_bytes}-byte size limit."),
        ));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let open_res = opts.open(path);
    #[cfg(unix)]
    let file = open_res.map_err(|err| match err.raw_os_error() {
        Some(code) if code == libc::ELOOP || code == libc::EMLINK => io::Error::new(
            io::ErrorKind::InvalidInput,
            "Store path must not be a symbolic link.",
        ),
        _ => err,
    })?;
    #[cfg(not(unix))]
    let file = open_res?;
    let fmeta = file.metadata()?;
    if is_symlink_or_reparse_point(&fmeta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Store path must not be a symbolic link.",
        ));
    }
    if !fmeta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Store path is not a regular file.",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (fmeta.dev(), fmeta.ino()) != (lmeta.dev(), lmeta.ino()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Store path changed while opening.",
            ));
        }
        restore_blocking_mode(&file);
    }
    if fmeta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Store file exceeds the {max_bytes}-byte size limit."),
        ));
    }

    let cap = usize::try_from(fmeta.len()).unwrap_or(0).min(1024 * 1024);
    let mut bytes = Vec::with_capacity(cap);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Store file exceeds the {max_bytes}-byte size limit."),
        ));
    }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Reads a UTF-8 regular file without following a final-component symbolic link (or Windows
/// reparse point), rejecting non-regular files and files larger than `max_bytes`.
pub(crate) fn read_regular_file_to_string_bounded(
    path: &Path,
    max_bytes: u64,
) -> io::Result<String> {
    read_store_file_bounded(path, max_bytes)
}

fn read_store_file_to_string(path: &Path) -> io::Result<String> {
    read_store_file_bounded(path, MAX_STORE_FILE_BYTES)
}

pub use connections::{
    ConnectionMode, ConnectionStore, StoredConnection, ToolApiKeys, get_saved_provider_api_key,
    parse_connection_store_json, read_connection_store, read_connection_store_for_update_sync,
    read_connection_store_sync, remove_provider_connection, save_provider_connection,
    write_connection_store,
};
pub use custom_models::{
    CustomModelEntry, CustomModelStore, delete_custom_model, normalize_custom_model_id,
    read_custom_model_store, read_custom_model_store_sync, remove_provider_custom_models,
    upsert_custom_model,
};
pub use discovery_cache::{
    CachedModelDiscoveryModel, CachedModelReasoning, DEFAULT_MODEL_DISCOVERY_CACHE_TTL_MS,
    ModelDiscoveryCacheFile, ModelDiscoveryResult, ModelDiscoverySource,
    clear_model_discovery_cache, is_model_discovery_cache_fresh, model_discovery_cache_path,
    read_model_discovery_cache, read_model_discovery_cache_sync, write_model_discovery_cache,
};
pub use model_preferences::{
    ModelCompactionMode, ModelPreferenceEntry, ModelPreferenceUpdate, ModelPreferencesStore,
    read_model_compaction_mode_for_root_sync, read_model_preferences_store,
    read_model_preferences_store_sync, reset_model_preferences, set_model_compaction,
    set_model_preferences, write_model_preferences_store,
};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::paths::{ensure_ai_coworker_home, get_ai_coworker_paths};
    use crate::providers::ProviderName;

    #[test]
    fn read_store_file_bounded_checks_size_type_utf8_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        assert_eq!(
            read_store_file_bounded(&missing, 64).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );

        let file = dir.path().join("ok.json");
        fs::write(&file, "{}").unwrap();
        assert_eq!(read_store_file_bounded(&file, 2).unwrap(), "{}");
        assert_eq!(
            read_store_file_bounded(&file, 1).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let bad_utf8 = dir.path().join("bad.json");
        fs::write(&bad_utf8, [0xff, 0xfe]).unwrap();
        assert_eq!(
            read_store_file_bounded(&bad_utf8, 64).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        assert_eq!(
            read_store_file_bounded(dir.path(), 64).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );

        #[cfg(unix)]
        {
            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert_eq!(
                read_store_file_bounded(&link, 64).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );

            let dangling = dir.path().join("dangling.json");
            std::os::unix::fs::symlink(&missing, &dangling).unwrap();
            assert_eq!(
                read_store_file_bounded(&dangling, 64).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_store_file_bounded_rejects_fifo_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("store.fifo");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `c_path` is a valid NUL-terminated path passed to `mkfifo`.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = read_store_file_bounded(&fifo, 64).map_err(|e| e.kind());
            let _ = tx.send(res);
        });
        let res = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("FIFO must be rejected without blocking");
        assert_eq!(res, Err(io::ErrorKind::InvalidInput));
    }

    #[tokio::test]
    async fn stores_reject_oversized_and_symlinked_files_without_clobbering() {
        let dir = tempfile::tempdir().unwrap();
        let paths = get_ai_coworker_paths(Some(dir.path()), &HashMap::new());
        ensure_ai_coworker_home(&paths).unwrap();

        let custom_path = paths.config_dir.join("custom-models.json");
        let prefs_path = paths.config_dir.join("model-preferences.json");
        let cache_path = model_discovery_cache_path(&paths, ProviderName::Openai, None);
        fs::create_dir_all(cache_path.parent().unwrap()).unwrap();

        for path in [
            &paths.connections_file,
            &custom_path,
            &prefs_path,
            &cache_path,
        ] {
            fs::File::create(path)
                .unwrap()
                .set_len(MAX_STORE_FILE_BYTES + 1)
                .unwrap();
        }

        let make_conn = || StoredConnection {
            service: ProviderName::Anthropic,
            mode: ConnectionMode::ApiKey,
            method_id: None,
            api_key: Some("sk-ant-test".to_string()),
            values: None,
            updated_at: "2026-01-01T00:00:00.000Z".to_string(),
        };
        assert!(read_connection_store_sync(&paths).is_err());
        assert!(read_connection_store_for_update_sync(&paths).is_err());
        assert!(get_saved_provider_api_key(dir.path(), ProviderName::Anthropic).is_err());
        assert!(save_provider_connection(&paths, make_conn()).await.is_err());
        assert!(read_custom_model_store_sync(&paths).is_err());
        assert!(
            upsert_custom_model(&paths, ProviderName::Openai, "m1")
                .await
                .is_err()
        );
        assert!(read_model_preferences_store_sync(&paths).is_err());
        assert!(
            set_model_preferences(
                &paths,
                ProviderName::Openai,
                &[ModelPreferenceUpdate {
                    id: "gpt-5.4".to_string(),
                    enabled: true,
                }],
            )
            .await
            .is_err()
        );
        assert!(read_model_discovery_cache_sync(&paths, ProviderName::Openai, None).is_none());

        #[cfg(unix)]
        {
            let outside_conn = dir.path().join("outside-conn.json");
            fs::write(
                &outside_conn,
                r#"{"version":1,"updatedAt":"2026-01-01T00:00:00.000Z","services":{}}"#,
            )
            .unwrap();
            fs::remove_file(&paths.connections_file).unwrap();
            std::os::unix::fs::symlink(&outside_conn, &paths.connections_file).unwrap();
            assert!(read_connection_store_sync(&paths).is_err());
            assert!(save_provider_connection(&paths, make_conn()).await.is_err());
            assert!(
                fs::symlink_metadata(&paths.connections_file)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );

            let outside_custom = dir.path().join("outside-custom.json");
            fs::write(
                &outside_custom,
                r#"{"version":1,"updatedAt":"2026-01-01T00:00:00.000Z","providers":{}}"#,
            )
            .unwrap();
            fs::remove_file(&custom_path).unwrap();
            std::os::unix::fs::symlink(&outside_custom, &custom_path).unwrap();
            assert!(read_custom_model_store_sync(&paths).is_err());
            assert!(
                upsert_custom_model(&paths, ProviderName::Openai, "m1")
                    .await
                    .is_err()
            );
            assert!(
                fs::symlink_metadata(&custom_path)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );

            let outside_prefs = dir.path().join("outside-prefs.json");
            fs::write(
                &outside_prefs,
                r#"{"version":1,"updatedAt":"2026-01-01T00:00:00.000Z","providers":{}}"#,
            )
            .unwrap();
            fs::remove_file(&prefs_path).unwrap();
            std::os::unix::fs::symlink(&outside_prefs, &prefs_path).unwrap();
            assert!(read_model_preferences_store_sync(&paths).is_err());
            assert!(
                set_model_preferences(
                    &paths,
                    ProviderName::Openai,
                    &[ModelPreferenceUpdate {
                        id: "gpt-5.4".to_string(),
                        enabled: true,
                    }],
                )
                .await
                .is_err()
            );
            assert!(
                fs::symlink_metadata(&prefs_path)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );

            let outside_cache = dir.path().join("outside-cache.json");
            fs::write(
                &outside_cache,
                r#"{"version":1,"provider":"openai","source":"api","updatedAt":"2026-01-01T00:00:00.000Z","models":[{"id":"gpt-5","displayName":"GPT-5"}]}"#,
            )
            .unwrap();
            fs::remove_file(&cache_path).unwrap();
            std::os::unix::fs::symlink(&outside_cache, &cache_path).unwrap();
            assert!(read_model_discovery_cache_sync(&paths, ProviderName::Openai, None).is_none());
        }
    }
}
