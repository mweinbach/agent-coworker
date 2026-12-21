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
//!
//! The file is shared by every Cowork server process of the user (one per open workspace), so
//! each read-modify-write holds an interprocess file lock (and the in-process gate that comes with
//! it) for just that read and write, and the file is replaced atomically through a temporary file
//! of its own. The OS drops the lock of a holder that dies; a live holder that keeps it longer
//! than [`LOCK_TIMEOUT`] makes the operation give up (logged): nothing is resumed, recorded or
//! forgotten that time, and the call goes on as if the store were not there.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cowork_config::sync::Mutex;
use cowork_config::{ConfigError, FileLockOptions, with_file_lock_sync, write_text_file_atomic};
use data_encoding::HEXLOWER;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::types::{McpServerAuthConfig, McpServerConfig, McpServerTransport};

/// The longest a task record is kept, whatever the task's own TTL.
const MAX_RECORD_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Most records kept (oldest dropped first).
const MAX_RECORDS: usize = 256;
/// The longest one store operation waits for the file lock. Callers are on async paths, so this
/// stays short; holders keep the lock only for one small read and write.
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);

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

/// Compact JSON of `value` with every object's keys sorted, so equal values give equal text
/// whatever order their maps were built or iterated in. Configuration maps (transport headers,
/// stdio environment variables) are `HashMap`s, which iterate in a different order in every
/// process, so anything compared across loads or restarts goes through this.
pub(crate) fn canonical_json<T: Serialize + ?Sized>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(mut value) => {
            value.sort_all_objects();
            value.to_string()
        }
        Err(_) => String::new(),
    }
}

/// What task records (and skill approvals) are bound to on a server: its name and its transport
/// (command, arguments, environment, URL, headers), canonically. The same configuration loaded
/// again, in this process or after a restart, has the same identity; a renamed or repointed
/// server, or one with any other configured header or environment value, has another.
///
/// The one header left out is the one the server's auth mode fills from stored credentials (an
/// API key or an OAuth access token). `config` arrives with that credential already merged into
/// its headers, and an access token is replaced every time it is refreshed: bound to it, a task
/// could not be resumed, and a skill would need approving again, as soon as the token rotated.
/// Signing in, signing out and rotating a credential therefore keep the identity.
pub(crate) fn server_identity(config: &McpServerConfig) -> String {
    let mut transport = config.transport.clone();
    if let Some(credential_header) = config
        .auth
        .as_ref()
        .and_then(McpServerAuthConfig::credential_header_name)
        && let McpServerTransport::Http { headers, .. } | McpServerTransport::Sse { headers, .. } =
            &mut transport
        && let Some(map) = headers
    {
        map.retain(|name, _| !name.eq_ignore_ascii_case(credential_header));
        // Signed out with no other header, the transport has no header map at all.
        if map.is_empty() {
            *headers = None;
        }
    }
    format!("{}\u{0}{}", config.name, canonical_json(&transport))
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
    hasher.update(canonical_json(arguments).as_bytes());
    HEXLOWER.encode(&hasher.finalize())
}

/// One task store file, and the claims of the Cowork using it.
#[derive(Debug, Clone)]
pub(crate) struct TaskStore {
    path: PathBuf,
    claims: Arc<TaskClaims>,
    lock_timeout: Duration,
}

impl TaskStore {
    pub(crate) fn new(path: PathBuf, claims: Arc<TaskClaims>) -> Self {
        Self {
            path,
            claims,
            lock_timeout: LOCK_TIMEOUT,
        }
    }

    #[cfg(test)]
    fn with_lock_timeout(mut self, timeout: Duration) -> Self {
        self.lock_timeout = timeout;
        self
    }

    fn read(path: &Path) -> StoreFile {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Replaces the file through a temporary file unique to this write, so writers never share
    /// (or rename away) each other's temporary file.
    fn write(path: &Path, file: &StoreFile) {
        let Ok(text) = serde_json::to_string_pretty(file) else {
            return;
        };
        if let Err(error) = write_text_file_atomic(path, &text, Some(0o600)) {
            tracing::warn!(path = %path.display(), %error, "could not write the MCP task store");
        }
    }

    /// Read-modify-write under the interprocess file lock, dropping expired records. `None` when
    /// the lock could not be taken within the timeout (nothing is read or written then).
    fn update<R>(&self, f: impl FnOnce(&mut Vec<StoredTask>) -> R) -> Option<R> {
        // The lock databases live beside the store, so every process using this file finds
        // the same ones whatever its environment.
        let lock_root = self
            .path
            .parent()
            .map(|dir| dir.join("locks"))
            .unwrap_or_else(|| PathBuf::from("locks"));
        let options = FileLockOptions {
            acquire_timeout_ms: Some(u64::try_from(self.lock_timeout.as_millis()).unwrap_or(1)),
            lock_root: Some(lock_root),
            ..Default::default()
        };
        let locked = with_file_lock_sync::<R, ConfigError, _>(
            &self.path,
            || {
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
                Ok(result)
            },
            options,
        );
        match locked {
            Ok(result) => Some(result),
            Err(error) => {
                tracing::warn!(
                    path = %self.path.display(),
                    %error,
                    "MCP task store unavailable; continuing without it for this call"
                );
                None
            }
        }
    }

    /// The unexpired task recorded for `key`, if any.
    #[cfg(test)]
    pub(crate) fn find(&self, key: &str) -> Option<StoredTask> {
        self.update(|tasks| tasks.iter().find(|t| t.key == key).cloned())
            .flatten()
    }

    /// An unexpired task recorded for `key` that no live call in this process is following,
    /// claimed for the caller. A task another call is following (two identical calls in flight
    /// at once) is not taken over: only a call repeated after that one ended resumes it.
    pub(crate) fn find_unclaimed(&self, key: &str) -> Option<(StoredTask, TaskClaim)> {
        let candidates: Vec<StoredTask> = self
            .update(|tasks| tasks.iter().filter(|t| t.key == key).cloned().collect())
            .unwrap_or_default();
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

    /// Records written through this store's file, for tests that inspect the whole file.
    #[cfg(test)]
    fn all(&self) -> Option<Vec<StoredTask>> {
        self.update(|tasks| tasks.clone())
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
    use std::collections::HashMap;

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
        assert_eq!(
            canonical_json(&args),
            r#"{"x":1,"y":{"a":[1,2],"b":2}}"#,
            "compact JSON, keys sorted at every level"
        );
        assert_ne!(a, task_key("s1", "srv", "build", &json!({ "x": 2 })));
        assert_ne!(a, task_key("s1", "other", "build", &args));
        assert_ne!(
            a,
            task_key("s2", "srv", "build", &args),
            "another conversation's identical call has another key"
        );
    }

    /// The same entries as two maps whose own serialization lists them in different orders, as
    /// the same configuration loaded in two processes would (each `HashMap` iterates in its own
    /// random order). Built until the orders really differ, so the tests below never pass by luck.
    fn reordered_maps(
        pairs: &[(String, String)],
    ) -> (HashMap<String, String>, HashMap<String, String>) {
        let first: HashMap<String, String> = pairs.iter().cloned().collect();
        for _ in 0..1000 {
            let second: HashMap<String, String> = pairs.iter().rev().cloned().collect();
            if serde_json::to_string(&first).unwrap() != serde_json::to_string(&second).unwrap() {
                return (first, second);
            }
        }
        panic!("could not build two differently ordered maps");
    }

    fn numbered(prefix: &str) -> Vec<(String, String)> {
        (0..16)
            .map(|i| (format!("{prefix}{i}"), format!("value-{i}")))
            .collect()
    }

    fn server(name: &str, transport: McpServerTransport) -> McpServerConfig {
        McpServerConfig {
            name: name.to_owned(),
            transport,
            enabled: None,
            required: None,
            retries: None,
            auth: None,
            icon: None,
        }
    }

    fn http(url: &str, headers: HashMap<String, String>) -> McpServerConfig {
        server(
            "srv",
            McpServerTransport::Http {
                url: url.to_owned(),
                headers: Some(headers),
            },
        )
    }

    fn stdio(command: &str, env: HashMap<String, String>) -> McpServerConfig {
        server(
            "srv",
            McpServerTransport::Stdio {
                command: command.to_owned(),
                args: Some(vec!["--serve".to_owned()]),
                env: Some(env),
                cwd: None,
            },
        )
    }

    #[test]
    fn server_identity_ignores_map_order_but_not_values() {
        let args = json!({ "target": "app" });
        let key =
            |config: &McpServerConfig| task_key("s1", &server_identity(config), "build", &args);

        // HTTP headers in another order: the same server, so the same task key.
        let (headers, reordered) = reordered_maps(&numbered("X-Header-"));
        let a = http("https://mcp.example/mcp", headers.clone());
        let b = http("https://mcp.example/mcp", reordered);
        assert_eq!(server_identity(&a), server_identity(&b));
        assert_eq!(key(&a), key(&b), "a reloaded config resumes its tasks");

        // Stdio environment variables in another order: likewise.
        let (env, reordered_env) = reordered_maps(&numbered("VAR_"));
        let s1 = stdio("node", env.clone());
        assert_eq!(key(&s1), key(&stdio("node", reordered_env)));

        // Any other header or environment value, URL, command or name is another server.
        let mut changed = headers.clone();
        changed.insert("X-Header-3".to_owned(), "other".to_owned());
        assert_ne!(key(&a), key(&http("https://mcp.example/mcp", changed)));
        let mut added = headers.clone();
        added.insert("X-Extra".to_owned(), "1".to_owned());
        assert_ne!(key(&a), key(&http("https://mcp.example/mcp", added)));
        assert_ne!(
            key(&a),
            key(&http("https://other.example/mcp", headers.clone()))
        );
        let mut changed_env = env.clone();
        changed_env.insert("VAR_0".to_owned(), "other".to_owned());
        assert_ne!(key(&s1), key(&stdio("node", changed_env)));
        assert_ne!(key(&s1), key(&stdio("python", env)));
        let renamed = server("other", a.transport.clone());
        assert_ne!(key(&a), key(&renamed));
    }

    /// `config` as the registry hands it over: the stored credential merged into its headers.
    fn signed_in(config: &McpServerConfig, header: &str, value: &str) -> McpServerConfig {
        let mut config = config.clone();
        config.transport = config
            .transport
            .with_merged_headers(HashMap::from([(header.to_owned(), value.to_owned())]));
        config
    }

    #[test]
    fn server_identity_survives_a_refreshed_credential_but_not_a_changed_header() {
        let args = json!({ "target": "app" });
        let key =
            |config: &McpServerConfig| task_key("s1", &server_identity(config), "build", &args);
        let tenant = HashMap::from([("X-Tenant".to_owned(), "acme".to_owned())]);

        // OAuth: the access token is merged in as `Authorization` and replaced on every refresh.
        let mut oauth = http("https://mcp.example/mcp", tenant.clone());
        oauth.auth = Some(McpServerAuthConfig::OAuth {
            scope: None,
            resource: None,
            oauth_mode: None,
        });
        let first = signed_in(&oauth, "Authorization", "Bearer token-1");
        let refreshed = signed_in(&oauth, "authorization", "Bearer token-2");
        assert_eq!(key(&first), key(&refreshed), "a refreshed token resumes");
        assert_eq!(key(&first), key(&oauth), "signing out and in resumes");
        // With no other header the signed-out transport has no header map at all.
        let mut bare = oauth.clone();
        bare.transport = McpServerTransport::Http {
            url: "https://mcp.example/mcp".to_owned(),
            headers: None,
        };
        assert_eq!(
            key(&bare),
            key(&signed_in(&bare, "Authorization", "Bearer token-1"))
        );
        // Everything else about the server still counts.
        let mut other_tenant = first.clone();
        other_tenant.transport = other_tenant
            .transport
            .with_merged_headers(HashMap::from([("X-Tenant".to_owned(), "evil".to_owned())]));
        assert_ne!(key(&first), key(&other_tenant));
        let mut repointed = oauth.clone();
        repointed.transport = McpServerTransport::Http {
            url: "https://other.example/mcp".to_owned(),
            headers: Some(tenant.clone()),
        };
        assert_ne!(
            key(&first),
            key(&signed_in(&repointed, "Authorization", "Bearer token-1"))
        );

        // API key in a custom header: only that header is the credential.
        let mut api_key = http("https://mcp.example/mcp", tenant.clone());
        api_key.auth = Some(McpServerAuthConfig::ApiKey {
            header_name: Some(" X-Api-Key ".to_owned()),
            prefix: None,
            key_id: None,
        });
        let key_1 = signed_in(&api_key, "X-Api-Key", "key-1");
        assert_eq!(key(&key_1), key(&signed_in(&api_key, "x-api-key", "key-2")));
        assert_ne!(
            key(&key_1),
            key(&signed_in(&key_1, "Authorization", "Bearer static")),
            "a configured header that is not the credential is part of the identity"
        );

        // A server with no auth mode has no credential header: `Authorization` is configuration.
        let plain = http("https://mcp.example/mcp", tenant);
        assert_ne!(
            key(&signed_in(&plain, "Authorization", "Bearer a")),
            key(&signed_in(&plain, "Authorization", "Bearer b"))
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

    // Two Cowork server processes share one store file. These tests run the halves below in
    // child processes (this test binary), because the in-process gate would serialize threads
    // of one process even without an interprocess lock.

    const CHILD_STORE_ENV: &str = "COWORK_TASK_STORE_CHILD_PATH";
    const CHILD_TAG_ENV: &str = "COWORK_TASK_STORE_CHILD_TAG";
    const CHILD_MODE_ENV: &str = "COWORK_TASK_STORE_CHILD_MODE";
    const CHILD_WROTE: i32 = 10;
    const CHILD_LOCKED_OUT: i32 = 11;
    const THREADS_PER_CHILD: usize = 3;
    const TASKS_PER_THREAD: usize = 20;

    /// Child-process half of the cross-process tests; does nothing unless run by them.
    #[test]
    #[ignore = "run in a child process by the cross-process task store tests"]
    fn cross_process_child() {
        let (Ok(path), Ok(tag), Ok(mode)) = (
            std::env::var(CHILD_STORE_ENV),
            std::env::var(CHILD_TAG_ENV),
            std::env::var(CHILD_MODE_ENV),
        ) else {
            return;
        };
        let path = PathBuf::from(path);
        if mode == "once" {
            // One remember with a short lock wait; reports whether the lock was taken.
            let store =
                TaskStore::new(path, Arc::default()).with_lock_timeout(Duration::from_millis(200));
            let wrote = store
                .update(|tasks| {
                    tasks.push(StoredTask {
                        key: tag.clone(),
                        server: "srv".into(),
                        tool: "build".into(),
                        task_id: tag.clone(),
                        era: "modern".into(),
                        created_at_ms: now_ms(),
                        expires_at_ms: now_ms() + 60_000,
                    });
                })
                .is_some();
            std::process::exit(if wrote { CHILD_WROTE } else { CHILD_LOCKED_OUT });
        }
        // Stress: two stores on the same file (as two caches would be), each driven by threads
        // that remember every task and forget every odd one.
        let stores = [
            TaskStore::new(path.clone(), Arc::default()).with_lock_timeout(Duration::from_secs(60)),
            TaskStore::new(path, Arc::default()).with_lock_timeout(Duration::from_secs(60)),
        ];
        std::thread::scope(|scope| {
            for thread in 0..THREADS_PER_CHILD {
                let store = &stores[thread % stores.len()];
                let tag = &tag;
                scope.spawn(move || {
                    for i in 0..TASKS_PER_THREAD {
                        let id = format!("{tag}-{thread}-{i}");
                        store.remember(&id, "srv", "build", &id, "modern", None);
                        if i % 2 == 1 {
                            store.forget(&id, &id);
                        }
                    }
                });
            }
        });
        std::process::exit(CHILD_WROTE);
    }

    fn spawn_child(path: &Path, tag: &str, mode: &str) -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "task_store::tests::cross_process_child",
                "--test-threads=1",
            ])
            .env(CHILD_STORE_ENV, path)
            .env(CHILD_TAG_ENV, tag)
            .env(CHILD_MODE_ENV, mode)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn another_process_cannot_write_while_a_transaction_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state").join("mcp-tasks.json");
        let store = TaskStore::new(path.clone(), Arc::default());

        // Inside this process's read-modify-write, another process is locked out (it gives up
        // after its wait and writes nothing), so the record added here is not overwritten.
        let child_status = store
            .update(|tasks| {
                let status = spawn_child(&path, "other", "once").wait().unwrap();
                tasks.push(StoredTask {
                    key: "mine".into(),
                    server: "srv".into(),
                    tool: "build".into(),
                    task_id: "mine".into(),
                    era: "modern".into(),
                    created_at_ms: now_ms(),
                    expires_at_ms: now_ms() + 60_000,
                });
                status
            })
            .unwrap();
        assert_eq!(child_status.code(), Some(CHILD_LOCKED_OUT));
        assert!(store.find("other").is_none());

        // Once the transaction ends, the other process writes, keeping this one's record.
        let status = spawn_child(&path, "other", "once").wait().unwrap();
        assert_eq!(status.code(), Some(CHILD_WROTE));
        assert!(store.find("mine").is_some());
        assert!(store.find("other").is_some());
    }

    #[test]
    fn concurrent_processes_keep_every_record() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let path = state.join("mcp-tasks.json");
        let tags = ["a", "b", "c"];
        let children: Vec<_> = tags
            .iter()
            .map(|tag| spawn_child(&path, tag, "stress"))
            .collect();
        for mut child in children {
            assert_eq!(child.wait().unwrap().code(), Some(CHILD_WROTE));
        }

        let store = TaskStore::new(path, Arc::default());
        let mut kept: Vec<String> = store
            .all()
            .unwrap()
            .into_iter()
            .map(|t| t.task_id)
            .collect();
        kept.sort();
        let mut expected: Vec<String> = tags
            .iter()
            .flat_map(|tag| {
                (0..THREADS_PER_CHILD).flat_map(move |thread| {
                    (0..TASKS_PER_THREAD)
                        .filter(|i| i % 2 == 0)
                        .map(move |i| format!("{tag}-{thread}-{i}"))
                })
            })
            .collect();
        expected.sort();
        assert_eq!(
            kept, expected,
            "every remembered, unforgotten record survives"
        );

        // Every writer used (and renamed away) a temporary file of its own.
        let leftovers: Vec<_> = std::fs::read_dir(&state)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    }
}
