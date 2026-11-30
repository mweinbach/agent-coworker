//! Durable record of MCP tasks in flight, so a task outlives a crash or restart of Cowork: when
//! the same conversation calls the same tool again with the same arguments on the same server,
//! the client polls the task it already started instead of starting the work over (the tasks
//! spec's "store task IDs durably so polling can resume").
//!
//! Records are keyed by a SHA-256 of the conversation, server identity, tool and canonical
//! arguments (no arguments or secrets are stored), removed when the task finishes, fails, is
//! cancelled, or is no longer known to its server, and expire with the task's TTL (at most
//! [`MAX_RECORD_AGE`]). A poll that fails for any other reason (the server unreachable or
//! erroring) keeps the record. While a live call follows a task it holds a [`TaskClaim`], so a
//! second identical call in flight at the same time starts its own task.

use std::path::{Path, PathBuf};
use std::sync::Arc;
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

/// The record key for one call: the conversation that made it, the server, the tool and the
/// arguments. Another conversation calling the same tool with the same arguments never matches.
///
/// Records written before keys carried the conversation (unversioned keys) never match a key
/// built here, so they are not resumed: whose call they were cannot be told. They expire with
/// their TTL.
pub(crate) fn task_key(
    session_id: &str,
    server_identity: &str,
    tool: &str,
    arguments: &Value,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"v2\0");
    hasher.update(session_id.as_bytes());
    hasher.update([0]);
    hasher.update(server_identity.as_bytes());
    hasher.update([0]);
    hasher.update(tool.as_bytes());
    hasher.update([0]);
    hasher.update(canonical(arguments).as_bytes());
    HEXLOWER.encode(&hasher.finalize())
}

/// One task store file, and the claims of the Cowork using it.
#[derive(Debug, Clone)]
pub(crate) struct TaskStore {
    path: PathBuf,
    claims: Arc<TaskClaims>,
}

impl TaskStore {
    pub(crate) fn new(path: PathBuf, claims: Arc<TaskClaims>) -> Self {
        Self { path, claims }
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
    #[cfg(test)]
    pub(crate) fn find(&self, key: &str) -> Option<StoredTask> {
        self.update(|tasks| tasks.iter().find(|t| t.key == key).cloned())
    }

    /// An unexpired task recorded for `key` that no live call in this process is following,
    /// claimed for the caller. A task another call is following (two identical calls in flight
    /// at once) is not taken over: only a call repeated after that one ended resumes it.
    pub(crate) fn find_unclaimed(&self, key: &str) -> Option<(StoredTask, TaskClaim)> {
        let candidates: Vec<StoredTask> =
            self.update(|tasks| tasks.iter().filter(|t| t.key == key).cloned().collect());
        candidates
            .into_iter()
            .find_map(|task| self.claim(key, &task.task_id).map(|claim| (task, claim)))
    }

    /// Claims `task_id` under `key` for a live call, unless another one holds it.
    pub(crate) fn claim(&self, key: &str, task_id: &str) -> Option<TaskClaim> {
        let id = format!("{key}\u{0}{task_id}");
        let newly_claimed = self.claims.0.lock().insert(id.clone());
        // Build the claim only when this call owns it. A `TaskClaim` releases its id when
        // dropped, so a rejected one would release the other call's hold (and, built while the
        // lock is still held, deadlock on it).
        newly_claimed.then(|| TaskClaim {
            claims: Arc::clone(&self.claims),
            id,
        })
    }

    /// Records a task just created (or resumed) for `key`.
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
            tasks.retain(|t| !(t.key == key && t.task_id == task_id));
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

    /// Forgets the record of `task_id` for `key`.
    pub(crate) fn forget(&self, key: &str, task_id: &str) {
        self.update(|tasks| tasks.retain(|t| !(t.key == key && t.task_id == task_id)));
    }
}

/// The recorded tasks one Cowork's live calls are following, as `key\0task_id`. Shared by all
/// connections of one tool cache (one per Cowork process); a crash or restart leaves none behind.
#[derive(Debug, Default)]
pub(crate) struct TaskClaims(Mutex<std::collections::BTreeSet<String>>);

/// One live call's hold on a recorded task; released when dropped.
#[derive(Debug)]
pub(crate) struct TaskClaim {
    claims: Arc<TaskClaims>,
    id: String,
}

impl Drop for TaskClaim {
    fn drop(&mut self) {
        self.claims.0.lock().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_ignore_argument_order_but_not_values() {
        let args = json!({ "x": 1, "y": { "b": 2, "a": [1, 2] } });
        let a = task_key("s1", "srv", "build", &args);
        let b = task_key(
            "s1",
            "srv",
            "build",
            &json!({ "y": { "a": [1, 2], "b": 2 }, "x": 1 }),
        );
        assert_eq!(a, b);
        assert_ne!(a, task_key("s1", "srv", "build", &json!({ "x": 2 })));
        assert_ne!(a, task_key("s1", "other", "build", &args));
        assert_ne!(
            a,
            task_key("s2", "srv", "build", &args),
            "another conversation's identical call has another key"
        );
    }

    #[test]
    fn a_task_followed_by_a_live_call_is_not_handed_to_another() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::new(dir.path().join("mcp-tasks.json"), Arc::default());
        store.remember("claimk", "srv", "build", "t1", "modern", None);
        let (task, claim) = store.find_unclaimed("claimk").unwrap();
        assert_eq!(task.task_id, "t1");
        assert!(
            store.find_unclaimed("claimk").is_none(),
            "held by the first call"
        );
        // A restarted Cowork (its own claims) can resume it: claims never outlive a process.
        let restarted = TaskStore::new(dir.path().join("mcp-tasks.json"), Arc::default());
        assert!(restarted.find_unclaimed("claimk").is_some());
        drop(claim);
        assert!(
            store.find_unclaimed("claimk").is_some(),
            "released when it ends"
        );
    }

    #[test]
    fn remembers_finds_forgets_and_expires_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = TaskStore::new(
            dir.path().join("state").join("mcp-tasks.json"),
            Arc::default(),
        );
        assert!(store.find("k").is_none());

        store.remember("k", "srv", "build", "t1", "modern", Some(60_000));
        let found = store.find("k").unwrap();
        assert_eq!(
            (found.task_id.as_str(), found.era.as_str()),
            ("t1", "modern")
        );

        // A second task for the same key is kept beside the first; each is forgotten by id.
        store.remember("k", "srv", "build", "t2", "modern", None);
        store.forget("k", "t1");
        assert_eq!(store.find("k").unwrap().task_id, "t2");
        store.forget("k", "t1");
        store.forget("k", "t2");
        assert!(store.find("k").is_none());

        store.remember("gone", "srv", "build", "t3", "legacy", Some(0));
        assert!(store.find("gone").is_none(), "a zero TTL expires at once");
        let raw = std::fs::read_to_string(dir.path().join("state").join("mcp-tasks.json")).unwrap();
        assert!(!raw.contains("\"arguments\""), "no arguments are stored");
    }
}
