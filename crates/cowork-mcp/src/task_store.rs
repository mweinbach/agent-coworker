//! Durable record of MCP tasks in flight, so a task outlives a crash or restart of Cowork: when
//! the same tool is called again with the same arguments on the same server, the client polls the
//! task it already started instead of starting the work over (the tasks spec's "store task IDs
//! durably so polling can resume").
//!
//! Records are keyed by a SHA-256 of the server identity, tool and canonical arguments (no
//! arguments or secrets are stored), removed when the task finishes, fails, or is cancelled, and
//! expire with the task's TTL (at most [`MAX_RECORD_AGE`]).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use data_encoding::HEXLOWER;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The longest a task record is kept, whatever the task's own TTL.
const MAX_RECORD_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Most records kept (oldest dropped first).
const MAX_RECORDS: usize = 256;

/// Serializes every read-modify-write of task store files in this process.
static STORE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StoredTask {
    pub key: String,
    pub server: String,
    pub tool: String,
    pub task_id: String,
    /// `modern` (tasks extension) or `legacy` (2025-11-25 tasks).
    pub era: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreFile {
    tasks: Vec<StoredTask>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// JSON with object keys sorted, so equal arguments hash equally whatever their key order.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical(&map[k])
                    )
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => {
            format!(
                "[{}]",
                items.iter().map(canonical).collect::<Vec<_>>().join(",")
            )
        }
        other => other.to_string(),
    }
}

/// The record key for one call.
pub(crate) fn task_key(server_identity: &str, tool: &str, arguments: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(server_identity.as_bytes());
    hasher.update([0]);
    hasher.update(tool.as_bytes());
    hasher.update([0]);
    hasher.update(canonical(arguments).as_bytes());
    HEXLOWER.encode(&hasher.finalize())
}

/// One task store file.
#[derive(Debug, Clone)]
pub(crate) struct TaskStore {
    path: PathBuf,
}

impl TaskStore {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn read(path: &Path) -> StoreFile {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn write(path: &Path, file: &StoreFile) {
        let Ok(text) = serde_json::to_string_pretty(file) else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    /// Read-modify-write under the process lock, dropping expired records.
    fn update<R>(&self, f: impl FnOnce(&mut Vec<StoredTask>) -> R) -> R {
        let _guard = STORE_LOCK.lock();
        let mut file = Self::read(&self.path);
        let now = now_ms();
        let before = file.tasks.len();
        file.tasks.retain(|t| t.expires_at_ms > now);
        let pruned = file.tasks.len() != before;
        let snapshot = file.tasks.clone();
        let result = f(&mut file.tasks);
        if file.tasks.len() > MAX_RECORDS {
            file.tasks.sort_by_key(|t| t.created_at_ms);
            let excess = file.tasks.len() - MAX_RECORDS;
            file.tasks.drain(..excess);
        }
        if pruned || file.tasks != snapshot {
            Self::write(&self.path, &file);
        }
        result
    }

    /// The unexpired task recorded for `key`, if any.
    pub(crate) fn find(&self, key: &str) -> Option<StoredTask> {
        self.update(|tasks| tasks.iter().find(|t| t.key == key).cloned())
    }

    /// Records a task just created for `key` (replacing an older one).
    pub(crate) fn remember(
        &self,
        key: &str,
        server: &str,
        tool: &str,
        task_id: &str,
        era: &str,
        ttl_ms: Option<u64>,
    ) {
        let now = now_ms();
        let max_age = u64::try_from(MAX_RECORD_AGE.as_millis()).unwrap_or(u64::MAX);
        let age = ttl_ms.map_or(max_age, |ttl| ttl.min(max_age));
        self.update(|tasks| {
            tasks.retain(|t| t.key != key);
            tasks.push(StoredTask {
                key: key.to_owned(),
                server: server.to_owned(),
                tool: tool.to_owned(),
                task_id: task_id.to_owned(),
                era: era.to_owned(),
                created_at_ms: now,
                expires_at_ms: now.saturating_add(age),
            });
        });
    }

    /// Forgets the record for `key` (when it still names `task_id`).
    pub(crate) fn forget(&self, key: &str, task_id: &str) {
        self.update(|tasks| tasks.retain(|t| !(t.key == key && t.task_id == task_id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_ignore_argument_order_but_not_values() {
        let a = task_key(
            "srv",
            "build",
            &json!({ "x": 1, "y": { "b": 2, "a": [1, 2] } }),
        );
        let b = task_key(
            "srv",
            "build",
            &json!({ "y": { "a": [1, 2], "b": 2 }, "x": 1 }),
        );
        assert_eq!(a, b);
        assert_ne!(a, task_key("srv", "build", &json!({ "x": 2 })));
        assert_ne!(
            a,
            task_key(
                "other",
                "build",
                &json!({ "x": 1, "y": { "b": 2, "a": [1, 2] } })
            )
        );
    }

    #[test]
    fn remembers_finds_forgets_and_expires_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::new(dir.path().join("state").join("mcp-tasks.json"));
        assert!(store.find("k").is_none());

        store.remember("k", "srv", "build", "t1", "modern", Some(60_000));
        let found = store.find("k").unwrap();
        assert_eq!(
            (found.task_id.as_str(), found.era.as_str()),
            ("t1", "modern")
        );

        // A newer task for the same key replaces the old record; forgetting a stale id is a no-op.
        store.remember("k", "srv", "build", "t2", "modern", None);
        store.forget("k", "t1");
        assert_eq!(store.find("k").unwrap().task_id, "t2");
        store.forget("k", "t2");
        assert!(store.find("k").is_none());

        store.remember("gone", "srv", "build", "t3", "legacy", Some(0));
        assert!(store.find("gone").is_none(), "a zero TTL expires at once");
        let raw = std::fs::read_to_string(dir.path().join("state").join("mcp-tasks.json")).unwrap();
        assert!(!raw.contains("\"arguments\""), "no arguments are stored");
    }
}
