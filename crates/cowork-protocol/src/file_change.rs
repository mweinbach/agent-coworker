//! Version captured from the same file read by desktop and server previews.
//! Preserve fractional milliseconds when constructing the optimistic write precondition.

use serde::{Deserialize, Serialize};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(not(unix))]
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileChangeVersion {
    pub modified_at_ms: f64,
    pub change_time_ms: f64,
    pub size: u64,
    pub fingerprint: String,
}

pub fn file_change_version_from_metadata(meta: &fs::Metadata) -> FileChangeVersion {
    #[cfg(unix)]
    {
        let modified_at_ms =
            (meta.mtime() as f64) * 1000.0 + (meta.mtime_nsec() as f64) / 1_000_000.0;
        let change_time_ms =
            (meta.ctime() as f64) * 1000.0 + (meta.ctime_nsec() as f64) / 1_000_000.0;
        let size = meta.len();
        let dev = meta.dev();
        let ino = meta.ino();
        let fingerprint = format!("{dev}:{ino}:{modified_at_ms}:{change_time_ms}:{size}");
        FileChangeVersion {
            modified_at_ms,
            change_time_ms,
            size,
            fingerprint,
        }
    }
    #[cfg(not(unix))]
    {
        let modified_at_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let size = meta.len();
        let fingerprint = format!("{modified_at_ms}:{modified_at_ms}:{size}");
        FileChangeVersion {
            modified_at_ms,
            change_time_ms: modified_at_ms,
            size,
            fingerprint,
        }
    }
}
