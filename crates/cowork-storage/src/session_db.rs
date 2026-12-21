use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cowork_config::sync::Mutex;
use cowork_config::{ProviderName, SandboxConfig, SandboxMode, same_workspace_path};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::{Result, StorageError, is_corruption_error};
use crate::hardening::{ensure_private_directory, harden_sqlite_family, quarantine_corrupted_db};
use crate::legacy_import::{create_legacy_session_snapshot, import_legacy_snapshots_from_dir};
use crate::migrations::{bootstrap_session_db, get_applied_migration_versions};
use crate::types::{
    AgentExecutionState, ConversationImportPersistResult, CreateTaskInput,
    PersistedExternalConversationImport, PersistedExternalConversationImportMutation,
    PersistedSessionMutation, PersistedSessionRecord, PersistedSessionSnapshotData,
    PersistedSessionSummary, PersistedThreadJournalEvent, PersistedThreadJournalFailure,
    PersistedThreadMetadata, PersistedThreadMetadataPatch, RootThreadListRow, RootThreadListing,
    SessionDbOptions, SessionKind, SessionPersistenceStatus, SessionTitleSource,
    StartupReconciliationReport, TURN_OWNER_EVENT, ThreadJournalEventInput, ThreadSection,
    UpsertThreadSectionInput,
};
use crate::write_coordinator::{
    SessionDbWriteCoordinator, SessionDbWriteCoordinatorOptions, SessionDbWriteLockDiagnostics,
    now_iso, process_alive,
};

pub const DEFAULT_BUSY_TIMEOUT_MS: u64 = 5_000;
const ANONYMOUS_IN_MEMORY_DB_PATH: &str = ":memory:";
// Legacy JS tool results may exceed serde_json's default limit of 128. Keep the
// resulting Value bounded for subsequent recursive clones, serialization and drop.
const MAX_STORED_JSON_DEPTH: usize = 192;
const MAX_THREAD_SECTIONS_PER_PROJECT: usize = 100;
const MAX_THREAD_SECTION_ID_LEN: usize = 64;
const MAX_THREAD_SECTION_NAME_LEN: usize = 80;

fn thread_organization_validation(field: &str, message: impl Into<String>) -> StorageError {
    StorageError::Validation {
        field: field.to_owned(),
        message: message.into(),
    }
}

fn validate_thread_section_id(section_id: &str) -> Result<()> {
    let valid = !section_id.is_empty()
        && section_id.len() <= MAX_THREAD_SECTION_ID_LEN
        && section_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if !valid {
        return Err(thread_organization_validation(
            "sectionId",
            format!(
                "must be 1..{MAX_THREAD_SECTION_ID_LEN} ASCII letters, digits, hyphens, or underscores"
            ),
        ));
    }
    Ok(())
}

fn validate_thread_project_path(project_path: &str) -> Result<()> {
    if project_path.trim().is_empty() {
        return Err(thread_organization_validation(
            "projectPath",
            "must not be empty",
        ));
    }
    Ok(())
}

fn increment_thread_organization_revision(conn: &Connection) -> Result<()> {
    let changed = conn.execute(
        "UPDATE thread_organization_revision
         SET revision = revision + 1
         WHERE singleton = 1",
        [],
    )?;
    if changed != 1 {
        return Err(StorageError::Conflict(
            "Thread organization revision singleton is missing".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) fn decode_stored_json<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    if let Ok(value) = serde_json::from_str(raw) {
        return Ok(value);
    }
    let mut bytes = raw.bytes();
    let mut depth = 0_usize;
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                while let Some(ch) = bytes.next() {
                    match ch {
                        b'"' => break,
                        b'\\' => {
                            bytes.next();
                        }
                        _ => {}
                    }
                }
            }
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_STORED_JSON_DEPTH {
                    return Err(StorageError::Validation {
                        field: "stored JSON".to_owned(),
                        message: format!("nesting depth exceeds {MAX_STORED_JSON_DEPTH}"),
                    });
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let mut decoder = serde_json::Deserializer::from_str(raw);
    decoder.disable_recursion_limit();
    let value = T::deserialize(&mut decoder)?;
    decoder.end()?;
    Ok(value)
}

/// Durable SQLite session database engine compatible with `src/server/sessionDb.ts`.
///
/// Maintains a WAL read-write handle and an isolated committed read-only handle,
/// enforces `0600` file permissions, quarantines corrupted DB files to `.corrupt.<ISO>.bak`,
/// applies schema migrations `1..29`, and coordinates writes via `SessionDbWriteCoordinator`.
pub struct SessionDb {
    db_path: PathBuf,
    sessions_dir: PathBuf,
    busy_timeout_ms: u64,
    pub(crate) rw_conn: Mutex<Option<Connection>>,
    pub(crate) ro_conn: Mutex<Option<Connection>>,
    pub(crate) write_coordinator: Arc<SessionDbWriteCoordinator>,
    closed: AtomicBool,
    /// Session ids removed by `delete_session` (ids are never reused). A late
    /// `persist_session_mutation` for one of them, or for a new child of one of them, is a
    /// no-op so an in-flight writer (e.g. a cancelled child agent's final persist) cannot
    /// recreate a deleted session as an orphan.
    deleted_session_ids: Mutex<HashSet<String>>,
}

pub(crate) struct ThreadJournalReplaySnapshot {
    pub is_deleted: bool,
    pub failure: Option<PersistedThreadJournalFailure>,
    pub tail_seq: u64,
    pub events: Option<Result<Vec<PersistedThreadJournalEvent>>>,
}

impl SessionDb {
    pub async fn open(opts: SessionDbOptions) -> Result<Self> {
        ensure_private_directory(&opts.root_dir)?;

        let db_path = opts
            .db_path
            .unwrap_or_else(|| opts.root_dir.join("sessions.db"));
        if db_path.as_os_str() == ANONYMOUS_IN_MEMORY_DB_PATH {
            return Err(StorageError::InvalidPath(
                "SessionDb requires a durable file-backed database path; anonymous :memory: databases cannot provide committed-reader isolation.".to_string(),
            ));
        }

        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            ensure_private_directory(parent)?;
        }

        let busy_timeout_ms = opts.busy_timeout_ms.unwrap_or(DEFAULT_BUSY_TIMEOUT_MS);
        let write_coordinator = Arc::new(SessionDbWriteCoordinator::new(
            SessionDbWriteCoordinatorOptions {
                root_dir: opts.root_dir.clone(),
                acquire_timeout_ms: None,
                retry_delay_ms: None,
                stale_lock_ms: None,
                heartbeat_ms: None,
            },
        ));

        let sessions_dir = opts.sessions_dir.clone();
        let db_path_for_init = db_path.clone();
        let sessions_dir_for_init = sessions_dir.clone();

        let (rw, ro) = write_coordinator
            .run_exclusive("bootstrap_session_db", || async move {
                match open_and_bootstrap_pair(
                    &db_path_for_init,
                    &sessions_dir_for_init,
                    busy_timeout_ms,
                ) {
                    Ok(pair) => Ok(pair),
                    Err(err) if is_corruption_error(&err) => {
                        quarantine_corrupted_db(&db_path_for_init)?;
                        open_and_bootstrap_pair(
                            &db_path_for_init,
                            &sessions_dir_for_init,
                            busy_timeout_ms,
                        )
                    }
                    Err(err) => Err(err),
                }
            })
            .await?;

        Ok(Self {
            db_path,
            sessions_dir,
            busy_timeout_ms,
            rw_conn: Mutex::new(Some(rw)),
            ro_conn: Mutex::new(Some(ro)),
            write_coordinator,
            closed: AtomicBool::new(false),
            deleted_session_ids: Mutex::new(HashSet::new()),
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn sessions_dir(&self) -> &Path {
        &self.sessions_dir
    }

    pub fn busy_timeout_ms(&self) -> u64 {
        self.busy_timeout_ms
    }

    pub fn write_coordinator(&self) -> &Arc<SessionDbWriteCoordinator> {
        &self.write_coordinator
    }

    pub fn write_lock_diagnostics(&self) -> SessionDbWriteLockDiagnostics {
        self.write_coordinator.diagnostics()
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.ro_conn.lock().take();
        let _ = self.rw_conn.lock().take();
    }

    pub(crate) fn with_read_conn<T, F>(&self, op: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        if self.write_coordinator.owns_current_context() {
            let guard = self.rw_conn.lock();
            let conn = guard
                .as_ref()
                .ok_or_else(|| StorageError::InvalidPath("SessionDb is closed".to_string()))?;
            op(conn)
        } else {
            let guard = self.ro_conn.lock();
            let conn = guard
                .as_ref()
                .ok_or_else(|| StorageError::InvalidPath("SessionDb is closed".to_string()))?;
            op(conn)
        }
    }

    pub(crate) fn with_read_conn_mut<T, F>(&self, op: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T>,
    {
        if self.write_coordinator.owns_current_context() {
            let mut guard = self.rw_conn.lock();
            let conn = guard
                .as_mut()
                .ok_or_else(|| StorageError::InvalidPath("SessionDb is closed".to_string()))?;
            op(conn)
        } else {
            let mut guard = self.ro_conn.lock();
            let conn = guard
                .as_mut()
                .ok_or_else(|| StorageError::InvalidPath("SessionDb is closed".to_string()))?;
            op(conn)
        }
    }

    pub(crate) fn with_rw_conn_mut<T, F>(&self, op: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T>,
    {
        let mut guard = self.rw_conn.lock();
        let conn = guard
            .as_mut()
            .ok_or_else(|| StorageError::InvalidPath("SessionDb is closed".to_string()))?;
        op(conn)
    }

    pub fn journal_mode(&self) -> Result<String> {
        let guard = self.rw_conn.lock();
        let conn = guard
            .as_ref()
            .ok_or_else(|| StorageError::InvalidPath("SessionDb is closed".to_string()))?;
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        Ok(mode)
    }

    pub fn applied_migration_versions(&self) -> Result<BTreeSet<u32>> {
        self.with_read_conn(get_applied_migration_versions)
    }

    pub async fn persist_session_mutation(
        &self,
        mutation: PersistedSessionMutation,
    ) -> Result<u64> {
        self.persist_session_mutation_at_revision(mutation, None)
            .await
    }

    /// Compare-and-swap for writers holding a cached full session. Revision zero denotes
    /// creation. Do not let a serialized but stale writer replace a newer canonical transcript.
    pub async fn persist_session_mutation_at_revision(
        &self,
        mutation: PersistedSessionMutation,
        expected_revision: Option<u64>,
    ) -> Result<u64> {
        self.write_coordinator
            .run_exclusive("persist_session_mutation", || async {
                // Checked under the write lock so it is ordered against `delete_session`.
                if self.is_deleted_session_or_child_in_memory(&mutation) {
                    return Ok(0);
                }
                self.with_rw_conn_mut(|conn| {
                    let tx = conn.transaction()?;
                    if is_deleted_session_or_child_in_tx(&tx, &mutation)? {
                        tx.commit()?;
                        return Ok(0);
                    }
                    let seq =
                        persist_session_mutation_in_tx(&tx, &mutation, None, expected_revision)?;
                    tx.commit()?;
                    Ok(seq)
                })
            })
            .await
    }

    /// Persists `mutation` after letting `reconcile` adjust its snapshot against the session's
    /// currently stored record, read in the same write transaction. A writer that owns only
    /// part of a session's state (e.g. a metadata update to a child agent whose transcript and
    /// lifecycle its parent's `AgentControl` persists directly) adopts the other writer's
    /// committed fields here, so no concurrent commit can fall between the read and the write.
    ///
    /// Returns the event sequence (0 when the session was deleted) and the snapshot as written.
    pub async fn persist_session_mutation_reconciled<F>(
        &self,
        mutation: PersistedSessionMutation,
        reconcile: F,
    ) -> Result<(u64, PersistedSessionSnapshotData)>
    where
        F: FnOnce(Option<&PersistedSessionRecord>, &mut PersistedSessionSnapshotData) + Send,
    {
        self.write_coordinator
            .run_exclusive("persist_session_mutation", || async move {
                let mut mutation = mutation;
                // Checked under the write lock so it is ordered against `delete_session`.
                if self.is_deleted_session_or_child_in_memory(&mutation) {
                    return Ok((0, mutation.snapshot));
                }
                self.with_rw_conn_mut(|conn| {
                    let tx = conn.transaction()?;
                    if is_deleted_session_or_child_in_tx(&tx, &mutation)? {
                        tx.commit()?;
                        return Ok((0, mutation.snapshot));
                    }
                    let stored = read_session_record_from_conn(&tx, &mutation.session_id)?;
                    reconcile(stored.as_ref(), &mut mutation.snapshot);
                    let next_seq = persist_session_mutation_in_tx(&tx, &mutation, None, None)?;
                    tx.commit()?;
                    Ok((next_seq, mutation.snapshot))
                })
            })
            .await
    }

    fn is_deleted_session_or_child_in_memory(&self, mutation: &PersistedSessionMutation) -> bool {
        let deleted = self.deleted_session_ids.lock();
        deleted.contains(&mutation.session_id)
            || mutation
                .snapshot
                .parent_session_id
                .as_ref()
                .is_some_and(|parent| deleted.contains(parent))
    }

    /// Returns whether `session_id` has been deleted (either in this process or durably in SQLite).
    pub fn is_session_deleted(&self, session_id: &str) -> bool {
        if self.deleted_session_ids.lock().contains(session_id) {
            return true;
        }
        self.with_read_conn(|conn| is_session_deleted_in_conn(conn, session_id))
            .unwrap_or(false)
    }

    pub async fn persist_session_snapshot(&self, session_id: &str, snapshot: &Value) -> Result<()> {
        self.persist_session_snapshot_at_revision(session_id, snapshot, None)
            .await
    }

    /// A concurrent session commit owns the newer projection; never replace it with a
    /// snapshot built for an earlier revision.
    pub async fn persist_session_snapshot_at_revision(
        &self,
        session_id: &str,
        snapshot: &Value,
        revision: Option<u64>,
    ) -> Result<()> {
        let updated_at = snapshot
            .get("updatedAt")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(now_iso);
        let serialized = serde_json::to_string(snapshot)?;
        let sid = session_id.to_string();
        // SQLite integers are signed 64-bit; `last_event_seq` never exceeds that, so a larger
        // revision simply matches no row.
        let revision_param = revision.map(|r| i64::try_from(r).unwrap_or(i64::MAX));

        self.write_coordinator
            .run_exclusive("persist_session_snapshot", || async move {
                self.with_rw_conn_mut(|conn| {
                    conn.execute(
                        "INSERT INTO session_snapshots (session_id, updated_at, snapshot_json)
                         SELECT ?1, ?2, ?3 WHERE ?4 IS NULL OR EXISTS (
                             SELECT 1 FROM sessions WHERE session_id = ?1 AND last_event_seq = ?4
                         )
                         ON CONFLICT(session_id) DO UPDATE SET
                           updated_at = excluded.updated_at,
                           snapshot_json = excluded.snapshot_json",
                        params![sid, updated_at, serialized, revision_param],
                    )?;
                    Ok(())
                })
            })
            .await
    }

    pub fn get_session_snapshot(&self, session_id: &str) -> Result<Option<Value>> {
        self.with_read_conn(|conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT snapshot_json FROM session_snapshots WHERE session_id = ?1 LIMIT 1",
                    params![session_id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(json_str) = raw else {
                return Ok(None);
            };
            let mut parsed: Value = decode_stored_json(&json_str)?;
            if let Some(obj) = parsed.as_object_mut() {
                obj.entry("taskType").or_insert(Value::Null);
                obj.entry("targetPaths").or_insert(Value::Null);
                obj.entry("profile").or_insert(Value::Null);
            }
            Self::hydrate_tool_retry_snapshot_metadata(&mut parsed);
            Ok(Some(parsed))
        })
    }

    /// Ports `hydrateToolRetrySnapshotMetadata` (`src/shared/toolRetrySnapshot.ts`). The TS
    /// snapshot writer moved tool rows' `inputDigest` / `retryOf` into a versioned
    /// `cowork.toolRetryMetadata` annotation on the last feed message (so older readers would not
    /// choke on them); expand those entries back onto their tool rows by item id and drop the
    /// annotation. Entries are scanned newest-first and the newest entry per item id wins, within
    /// the same `SESSION_FEED_ITEM_LIMIT` budget the TS reader used.
    ///
    /// Unlike the TS reader this keeps hidden `cowork.toolRetryTurn` user messages: Rust-written
    /// snapshots store them on purpose and `project_tool_retry_compatibility` hides them from
    /// clients without `toolRetryLineage` (TS-written snapshots never contain them).
    fn hydrate_tool_retry_snapshot_metadata(snapshot: &mut Value) {
        const TOOL_RETRY_METADATA_ANNOTATION_TYPE: &str = "cowork.toolRetryMetadata";
        const TOOL_RETRY_METADATA_VERSION: u64 = 1;
        const SESSION_FEED_ITEM_LIMIT: usize = 2_000;

        fn is_metadata_annotation(value: &Value) -> bool {
            value.get("type").and_then(Value::as_str) == Some(TOOL_RETRY_METADATA_ANNOTATION_TYPE)
                && value.get("version").and_then(Value::as_u64) == Some(TOOL_RETRY_METADATA_VERSION)
        }

        /// `toolInputDigestSchema`: a strict `{ algorithm: "sha256", value: <64 hex>,
        /// canonicalBytes: <safe non-negative integer> }`.
        fn is_tool_input_digest(value: &Value) -> bool {
            let Some(obj) = value.as_object() else {
                return false;
            };
            obj.len() == 3
                && obj.get("algorithm").and_then(Value::as_str) == Some("sha256")
                && obj.get("value").and_then(Value::as_str).is_some_and(|v| {
                    v.len() == 64 && v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                })
                && obj.get("canonicalBytes").is_some_and(|n| {
                    // JSON numbers are untyped: `12` and `12.0` are the same integer to zod.
                    n.as_u64()
                        .map(|n| n as f64)
                        .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0))
                        .is_some_and(|n| n <= 9_007_199_254_740_991.0)
                })
        }

        /// `(inputDigest, retryOf)` for a valid entry, or `None` (`parseEntry`).
        fn parse_entry(value: &Value) -> Option<(String, Option<Value>, Option<String>)> {
            let item_id = value
                .get("itemId")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())?;
            let input_digest = value
                .get("inputDigest")
                .filter(|d| is_tool_input_digest(d))
                .cloned();
            let retry_of = value
                .get("retryOf")
                .and_then(Value::as_str)
                .filter(|r| !r.trim().is_empty())
                .map(ToOwned::to_owned);
            if input_digest.is_none() && retry_of.is_none() {
                return None;
            }
            Some((item_id.to_owned(), input_digest, retry_of))
        }

        fn is_message(item: &Value) -> bool {
            item.get("kind").and_then(Value::as_str) == Some("message")
        }

        let Some(feed) = snapshot.get_mut("feed").and_then(Value::as_array_mut) else {
            return;
        };

        let mut metadata_by_item_id: HashMap<String, (Option<Value>, Option<String>)> =
            HashMap::new();
        let mut remaining = SESSION_FEED_ITEM_LIMIT;
        for item in feed.iter().rev() {
            if !is_message(item) {
                continue;
            }
            let Some(annotations) = item.get("annotations").and_then(Value::as_array) else {
                continue;
            };
            for annotation in annotations.iter().rev() {
                if remaining == 0 {
                    break;
                }
                if !is_metadata_annotation(annotation) {
                    continue;
                }
                let Some(entries) = annotation.get("entries").and_then(Value::as_array) else {
                    continue;
                };
                for entry in entries.iter().rev() {
                    if remaining == 0 {
                        break;
                    }
                    remaining -= 1;
                    if let Some((item_id, digest, retry_of)) = parse_entry(entry) {
                        metadata_by_item_id
                            .entry(item_id)
                            .or_insert((digest, retry_of));
                    }
                }
            }
        }

        for item in feed.iter_mut() {
            if is_message(item) {
                let Some(obj) = item.as_object_mut() else {
                    continue;
                };
                let Some(annotations) = obj.get_mut("annotations").and_then(Value::as_array_mut)
                else {
                    continue;
                };
                annotations.retain(|annotation| !is_metadata_annotation(annotation));
                if annotations.is_empty() {
                    obj.remove("annotations");
                }
                continue;
            }
            if item.get("kind").and_then(Value::as_str) != Some("tool") {
                continue;
            }
            let Some(obj) = item.as_object_mut() else {
                continue;
            };
            let Some((digest, retry_of)) = obj
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| metadata_by_item_id.get(id))
            else {
                continue;
            };
            if let Some(digest) = digest {
                obj.insert("inputDigest".to_owned(), digest.clone());
            }
            if let Some(retry_of) = retry_of {
                obj.insert("retryOf".to_owned(), Value::String(retry_of.clone()));
            }
        }
    }

    pub fn project_legacy_snapshot(&self, session_id: &str) -> Result<Option<Value>> {
        let Some(rec) = self.get_session_record(session_id)? else {
            return Ok(None);
        };
        Ok(Some(create_legacy_session_snapshot(&rec)))
    }

    pub fn get_session_record(&self, session_id: &str) -> Result<Option<PersistedSessionRecord>> {
        self.with_read_conn(|conn| read_session_record_from_conn(conn, session_id))
    }

    /// Avoid decoding the canonical messages on every cache hit. The caller's subsequent
    /// write still has to check the revision in its transaction.
    pub fn get_newer_session_record(
        &self,
        session_id: &str,
        known_revision: u64,
    ) -> Result<Option<PersistedSessionRecord>> {
        self.with_read_conn(|conn| {
            let revision = conn
                .query_row(
                    "SELECT last_event_seq FROM sessions WHERE session_id = ?1",
                    params![session_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .map(|seq| seq.max(0) as u64);
            match revision {
                Some(current) if current != known_revision => {
                    read_session_record_from_conn(conn, session_id)?
                        .map(Some)
                        .ok_or_else(|| StorageError::NotFound(session_id.to_owned()))
                }
                None if known_revision > 0 => Err(StorageError::NotFound(session_id.to_owned())),
                _ => Ok(None),
            }
        })
    }

    /// Every distinct workspace directory that has at least one persisted thread, so a
    /// workspace-wide change (such as disconnecting a provider) can reach each workspace's
    /// `.cowork/config.json` even when that workspace has no live session.
    pub fn list_workspace_directories(&self) -> Result<Vec<String>> {
        self.with_read_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT DISTINCT working_directory FROM sessions
                 WHERE working_directory IS NOT NULL AND working_directory != ''",
            )?;
            let dirs = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(dirs)
        })
    }

    pub fn get_session_working_directory(&self, session_id: &str) -> Result<Option<String>> {
        self.with_read_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT working_directory FROM sessions WHERE session_id = ?",
                    [session_id],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// Lists the ids of every persisted descendant of `session_id` (children, grandchildren, ...),
    /// excluding `session_id` itself (`sessionDb.listSessionTreeIds` parity).
    pub fn list_session_tree_ids(&self, session_id: &str) -> Result<Vec<String>> {
        self.with_read_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "WITH RECURSIVE session_tree(session_id) AS (
                   SELECT ?1
                   UNION
                   SELECT sessions.session_id FROM sessions
                   JOIN session_tree ON sessions.parent_session_id = session_tree.session_id
                 )
                 SELECT session_id FROM session_tree WHERE session_id != ?1",
            )?;
            let ids = stmt
                .query_map(params![session_id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(ids)
        })
    }

    /// Lists persisted child agent sessions belonging to `parent_session_id` in creation order.
    pub fn list_agent_sessions(
        &self,
        parent_session_id: &str,
    ) -> Result<Vec<PersistedSessionRecord>> {
        let parent_id = parent_session_id.trim();
        if parent_id.is_empty() {
            return Ok(Vec::new());
        }
        self.with_read_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT session_id
                 FROM sessions
                 WHERE parent_session_id = ?1 AND session_kind != 'root'
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let ids: Vec<String> = stmt
                .query_map(params![parent_id], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(rec) = read_session_record_from_conn(conn, &id)? {
                    out.push(rec);
                }
            }
            Ok(out)
        })
    }

    pub fn list_sessions(
        &self,
        working_directory: Option<&str>,
    ) -> Result<Vec<PersistedSessionSummary>> {
        let filter_ws = working_directory.map(str::trim).filter(|s| !s.is_empty());

        self.with_read_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT
                   session_id, title, title_source, title_model, provider, model,
                   created_at, updated_at, message_count, last_event_seq,
                   has_pending_ask, has_pending_approval, working_directory
                 FROM sessions
                 WHERE session_kind = 'root'
                 ORDER BY updated_at DESC",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            let mut path_matches = HashMap::new();
            while let Some(row) = rows.next()? {
                if let Some(target) = filter_ws {
                    let wd: String = row.get("working_directory")?;
                    if wd != target
                        && !*path_matches
                            .entry(wd.clone())
                            .or_insert_with(|| same_workspace_path(&wd, target))
                    {
                        continue;
                    }
                }
                if let Some(summary) = read_session_summary(row)? {
                    out.push(summary);
                }
            }
            Ok(out)
        })
    }

    /// List chat summaries in one read. Keep idle roots here: a busy live session may
    /// override an otherwise unlistable row. The server merges live state before paging,
    /// using `listed_elsewhere` so loaded chats follow the same project membership.
    pub fn list_root_thread_summaries(&self, workspace: Option<&str>) -> Result<RootThreadListing> {
        self.with_read_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT s.session_id, s.title, s.title_source, s.title_model, s.provider, s.model,
                        s.created_at, s.updated_at, s.message_count, s.last_event_seq,
                        s.has_pending_ask, s.has_pending_approval, s.working_directory,
                        s.execution_state, s.last_message_preview, m.pinned, m.pinned_at,
                        m.archived, m.archived_at, m.project_id, m.project_path, m.section_id,
                        m.unread, m.updated_at AS metadata_updated_at,
                        COALESCE(m.project_path, s.working_directory) AS effective_project_path,
                        (SELECT MAX(seq) FROM thread_journal_events WHERE thread_id = s.session_id) AS journal_tail
                 FROM sessions s
                 LEFT JOIN thread_metadata m ON m.thread_id = s.session_id
                 WHERE s.session_kind = 'root' AND s.parent_session_id IS NULL
                   AND s.role IS NULL AND s.agent_type IS NULL
                   AND NOT EXISTS (SELECT 1 FROM task_threads t WHERE t.session_id = s.session_id)
                   AND EXISTS (SELECT 1 FROM session_state st WHERE st.session_id = s.session_id)",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            let mut listed_elsewhere = HashSet::new();
            let mut path_matches = HashMap::new();
            while let Some(row) = rows.next()? {
                let effective_project_path: String = row.get("effective_project_path")?;
                if let Some(target) = workspace
                    && effective_project_path != target
                    && !*path_matches.entry(effective_project_path.clone()).or_insert_with(|| {
                        same_workspace_path(&effective_project_path, target)
                    })
                {
                    listed_elsewhere.insert(row.get("session_id")?);
                    continue;
                }
                let Some(session) = read_session_summary(row)? else { continue };
                let metadata = PersistedThreadMetadata {
                    thread_id: session.session_id.clone(),
                    pinned: row.get::<_, Option<bool>>("pinned")?.unwrap_or(false),
                    pinned_at: row.get("pinned_at")?,
                    archived: row.get::<_, Option<bool>>("archived")?.unwrap_or(false),
                    archived_at: row.get("archived_at")?,
                    project_id: row.get("project_id")?,
                    project_path: row.get("project_path")?,
                    section_id: row.get("section_id")?,
                    unread: row.get::<_, Option<bool>>("unread")?.unwrap_or(false),
                    updated_at: row.get::<_, Option<String>>("metadata_updated_at")?.unwrap_or_default(),
                };
                out.push(RootThreadListRow {
                    working_directory: row.get("working_directory")?,
                    project_path: metadata
                        .project_path
                        .clone()
                        .unwrap_or_else(|| effective_project_path.clone()),
                    project_id: metadata.project_id.clone(),
                    section_id: metadata.section_id.clone(),
                    unread: metadata.unread,
                    last_message_preview: row.get::<_, Option<String>>("last_message_preview")?.unwrap_or_default(),
                    execution_state: row.get::<_, Option<String>>("execution_state")?.as_deref().and_then(AgentExecutionState::from_db),
                    metadata,
                    journal_tail_seq: row.get::<_, Option<i64>>("journal_tail")?.unwrap_or(0).max(0) as u64,
                    session,
                });
            }
            Ok(RootThreadListing {
                workspace: workspace.map(str::to_owned),
                rows: out,
                listed_elsewhere,
            })
        })
    }

    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        self.delete_session_tree(session_id, None).await.map(drop)
    }

    /// Checks the archive token (when supplied) and removes the tree in one transaction.
    /// Returns its IDs so callers can still retire cached descendants after the links are gone.
    pub async fn delete_session_tree(
        &self,
        session_id: &str,
        if_archived_at: Option<&str>,
    ) -> Result<Vec<String>> {
        self.write_coordinator
            .run_exclusive("delete_session", || async {
                self.with_rw_conn_mut(|conn| {
                    let tx = conn.transaction()?;
                    if let Some(expected) = if_archived_at {
                        let matches: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM sessions s
                             JOIN thread_metadata m ON m.thread_id = s.session_id
                             WHERE s.session_id = ?1 AND m.archived = 1 AND m.archived_at = ?2)",
                            params![session_id, expected],
                            |row| row.get(0),
                        )?;
                        if !matches {
                            return Err(StorageError::Conflict(
                                "Session is no longer archived at ifArchivedAt".to_owned(),
                            ));
                        }
                    }
                    let tree_ids: Vec<String> = {
                        let mut stmt = tx.prepare(
                            "WITH RECURSIVE session_tree(session_id) AS (
                               SELECT ?1
                               UNION
                               SELECT sessions.session_id FROM sessions
                               JOIN session_tree ON sessions.parent_session_id = session_tree.session_id
                             )
                             SELECT session_id FROM session_tree",
                        )?;
                        let mapped = stmt.query_map(params![session_id], |r| r.get::<_, String>(0))?;
                        mapped.collect::<rusqlite::Result<_>>()?
                    };
                    self.delete_session_rows(tx, &tree_ids)?;
                    Ok(tree_ids)
                })
            })
            .await
    }

    /// Drains any late writes for a retired tree; never discovers extra targets on this pass.
    pub async fn sweep_deleted_session_rows(&self, tree_ids: &[String]) -> Result<()> {
        self.write_coordinator
            .run_exclusive("sweep_deleted_session_rows", || async {
                self.with_rw_conn_mut(|conn| {
                    self.delete_session_rows(conn.transaction()?, tree_ids)
                })
            })
            .await
    }

    fn delete_session_rows(
        &self,
        tx: rusqlite::Transaction<'_>,
        tree_ids: &[String],
    ) -> Result<()> {
        let deleted_at = now_iso();
        for id in tree_ids {
            tx.execute(
                "INSERT OR REPLACE INTO deleted_sessions (session_id, deleted_at)
                 VALUES (?1, ?2)",
                params![id, deleted_at],
            )?;
            tx.execute(
                "DELETE FROM thread_journal_events WHERE thread_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM thread_journal_failures WHERE thread_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM thread_metadata WHERE thread_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM thread_creation_keys WHERE thread_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM task_threads WHERE session_id = ?1 OR thread_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM session_execution_leases WHERE session_id = ?1",
                params![id],
            )?;
            tx.execute("DELETE FROM sessions WHERE session_id = ?1", params![id])?;
        }
        tx.commit()?;
        self.deleted_session_ids
            .lock()
            .extend(tree_ids.iter().cloned());
        Ok(())
    }

    pub fn get_messages(
        &self,
        session_id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Value>, usize)> {
        self.with_read_conn(|conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT messages_json FROM session_state WHERE session_id = ?1",
                    params![session_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(json_str) = raw else {
                return Ok((Vec::new(), 0));
            };
            let all: Vec<Value> = decode_stored_json(&json_str)?;
            let total = all.len();
            let safe_limit = limit.max(1);
            let slice = all
                .into_iter()
                .skip(offset)
                .take(safe_limit)
                .collect::<Vec<_>>();
            Ok((slice, total))
        })
    }

    pub async fn append_thread_journal_events(
        &self,
        events: &[ThreadJournalEventInput],
    ) -> Result<Vec<u64>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        self.write_coordinator
            .run_exclusive("append_thread_journal_events", || async {
                let mem_deleted: HashSet<String> = {
                    let deleted = self.deleted_session_ids.lock();
                    events
                        .iter()
                        .filter(|e| deleted.contains(&e.thread_id))
                        .map(|e| e.thread_id.clone())
                        .collect()
                };
                self.with_rw_conn_mut(|conn| {
                    append_thread_journal_events_sync_with_tombstones(conn, events, &mem_deleted)
                })
            })
            .await
    }

    /// Reads journal failure state, current `tail_seq`, and events in `(after_seq, tail_seq]`
    /// from a single SQLite read snapshot so concurrent appends cannot cause false-positive tail
    /// mismatches during `ThreadJournal::replay_or_fallback`.
    pub(crate) fn read_thread_journal_replay_snapshot(
        &self,
        thread_id: &str,
        after_seq: u64,
    ) -> Result<ThreadJournalReplaySnapshot> {
        self.with_read_conn_mut(|conn| {
            let sp = conn.savepoint()?;
            let is_deleted = is_session_deleted_in_conn(&sp, thread_id)?;
            if is_deleted {
                sp.commit()?;
                return Ok(ThreadJournalReplaySnapshot {
                    is_deleted: true,
                    failure: None,
                    tail_seq: 0,
                    events: None,
                });
            }
            let failure: Option<PersistedThreadJournalFailure> = sp
                .query_row(
                    "SELECT thread_id, failed_write_count, dropped_event_count,
                            last_failure_at, last_failure_message
                     FROM thread_journal_failures
                     WHERE thread_id = ?1",
                    params![thread_id],
                    |row| {
                        Ok(PersistedThreadJournalFailure {
                            thread_id: row.get(0)?,
                            failed_write_count: row.get::<_, i64>(1)?.max(0) as u64,
                            dropped_event_count: row.get::<_, i64>(2)?.max(0) as u64,
                            last_failure_at: row.get(3)?,
                            last_failure_message: row.get(4)?,
                        })
                    },
                )
                .optional()?;
            let tail_seq: u64 = sp
                .query_row(
                    "SELECT seq FROM thread_journal_events
                     WHERE thread_id = ?1
                     ORDER BY seq DESC
                     LIMIT 1",
                    params![thread_id],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
                .unwrap_or(0)
                .max(0) as u64;

            let events_res = if failure.is_none() && after_seq <= tail_seq {
                match query_journal_events(
                    &sp,
                    thread_id,
                    "SELECT seq, ts, event_type, turn_id, item_id, request_id, payload_json
                     FROM thread_journal_events
                     WHERE thread_id = ?1 AND seq > ?2 AND seq <= ?3
                     ORDER BY seq ASC",
                    params![thread_id, after_seq as i64, tail_seq as i64],
                ) {
                    // Only a bad payload should trigger snapshot fallback, not a failed read.
                    Err(err @ StorageError::Sqlite(_)) => return Err(err),
                    decoded => Some(decoded),
                }
            } else {
                None
            };

            sp.commit()?;
            Ok(ThreadJournalReplaySnapshot {
                is_deleted: false,
                failure,
                tail_seq,
                events: events_res,
            })
        })
    }

    pub fn get_thread_journal_tail_seq(&self, thread_id: &str) -> Result<u64> {
        self.with_read_conn(|conn| {
            let seq: Option<i64> = conn
                .query_row(
                    "SELECT seq FROM thread_journal_events
                     WHERE thread_id = ?1
                     ORDER BY seq DESC
                     LIMIT 1",
                    params![thread_id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(seq.unwrap_or(0).max(0) as u64)
        })
    }

    pub fn list_thread_journal_events(
        &self,
        thread_id: &str,
        after_seq: u64,
        limit: Option<usize>,
    ) -> Result<Vec<PersistedThreadJournalEvent>> {
        let Ok(after_seq) = i64::try_from(after_seq) else {
            return Ok(Vec::new());
        };
        let limit = clamp_journal_limit(limit);
        self.with_read_conn(|conn| {
            query_journal_events(
                conn,
                thread_id,
                "SELECT seq, ts, event_type, turn_id, item_id, request_id, payload_json
                 FROM thread_journal_events
                 WHERE thread_id = ?1 AND seq > ?2
                 ORDER BY seq ASC LIMIT ?3",
                params![thread_id, after_seq, limit],
            )
        })
    }

    /// Journal events of one `event_type` for a thread, oldest first.
    pub fn list_thread_journal_events_by_type(
        &self,
        thread_id: &str,
        event_type: &str,
    ) -> Result<Vec<PersistedThreadJournalEvent>> {
        self.with_read_conn(|conn| {
            query_journal_events(
                conn,
                thread_id,
                "SELECT seq, ts, event_type, turn_id, item_id, request_id, payload_json
                 FROM thread_journal_events
                 WHERE thread_id = ?1 AND event_type = ?2
                 ORDER BY seq ASC",
                params![thread_id, event_type],
            )
        })
    }

    /// The oldest `event_type` journal event of a thread whose payload has the string `value` at
    /// top-level key `payload_key`.
    pub fn find_thread_journal_event_by_payload_string(
        &self,
        thread_id: &str,
        event_type: &str,
        payload_key: &str,
        value: &str,
    ) -> Result<Option<PersistedThreadJournalEvent>> {
        let path = format!("$.\"{}\"", payload_key.replace('"', ""));
        self.with_read_conn(|conn| {
            let events = query_journal_events(
                conn,
                thread_id,
                "SELECT seq, ts, event_type, turn_id, item_id, request_id, payload_json
                 FROM thread_journal_events
                 WHERE thread_id = ?1 AND event_type = ?2
                   AND json_valid(payload_json) AND json_extract(payload_json, ?3) = ?4
                 ORDER BY seq ASC
                 LIMIT 1",
                params![thread_id, event_type, path, value],
            )?;
            Ok(events.into_iter().next())
        })
    }

    pub async fn record_thread_journal_failure(
        &self,
        failure: &PersistedThreadJournalFailure,
    ) -> Result<()> {
        self.write_coordinator
            .run_exclusive("record_thread_journal_failure", || async {
                if self.deleted_session_ids.lock().contains(&failure.thread_id) {
                    return Ok(());
                }
                self.with_rw_conn_mut(|conn| {
                    if is_session_deleted_in_conn(conn, &failure.thread_id)? {
                        return Ok(());
                    }
                    conn.execute(
                        "INSERT INTO thread_journal_failures (
                           thread_id, failed_write_count, dropped_event_count,
                           last_failure_at, last_failure_message
                         ) VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(thread_id) DO UPDATE SET
                           failed_write_count = excluded.failed_write_count,
                           dropped_event_count = excluded.dropped_event_count,
                           last_failure_at = excluded.last_failure_at,
                           last_failure_message = excluded.last_failure_message",
                        params![
                            failure.thread_id,
                            failure.failed_write_count as i64,
                            failure.dropped_event_count as i64,
                            failure.last_failure_at,
                            failure.last_failure_message,
                        ],
                    )?;
                    Ok(())
                })
            })
            .await
    }

    pub fn get_thread_journal_failure(
        &self,
        thread_id: &str,
    ) -> Result<Option<PersistedThreadJournalFailure>> {
        self.with_read_conn(|conn| {
            conn.query_row(
                "SELECT thread_id, failed_write_count, dropped_event_count,
                        last_failure_at, last_failure_message
                 FROM thread_journal_failures
                 WHERE thread_id = ?1",
                params![thread_id],
                |row| {
                    Ok(PersistedThreadJournalFailure {
                        thread_id: row.get(0)?,
                        failed_write_count: row.get::<_, i64>(1)?.max(0) as u64,
                        dropped_event_count: row.get::<_, i64>(2)?.max(0) as u64,
                        last_failure_at: row.get(3)?,
                        last_failure_message: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub fn list_thread_journal_failures(&self) -> Result<Vec<PersistedThreadJournalFailure>> {
        self.with_read_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT thread_id, failed_write_count, dropped_event_count,
                        last_failure_at, last_failure_message
                 FROM thread_journal_failures",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(PersistedThreadJournalFailure {
                    thread_id: row.get(0)?,
                    failed_write_count: row.get::<_, i64>(1)?.max(0) as u64,
                    dropped_event_count: row.get::<_, i64>(2)?.max(0) as u64,
                    last_failure_at: row.get(3)?,
                    last_failure_message: row.get(4)?,
                })
            })?;
            let mut out = Vec::new();
            for item in rows {
                out.push(item?);
            }
            Ok(out)
        })
    }

    pub async fn upsert_thread_metadata(
        &self,
        patch: PersistedThreadMetadataPatch,
    ) -> Result<PersistedThreadMetadata> {
        self.write_coordinator
            .run_exclusive("upsert_thread_metadata", || async move {
                self.with_rw_conn_mut(|conn| {
                    let PersistedThreadMetadataPatch {
                        thread_id,
                        pinned,
                        pinned_at,
                        archived,
                        archived_at,
                        project_id,
                        project_path,
                        section_id,
                        unread,
                        updated_at,
                    } = patch;
                    let tx =
                        conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    let working_directory: String = tx
                        .query_row(
                            "SELECT working_directory FROM sessions WHERE session_id = ?1",
                            params![thread_id],
                            |row| row.get(0),
                        )
                        .optional()?
                        .ok_or_else(|| StorageError::NotFound(thread_id.clone()))?;
                    let existing = tx
                        .query_row(
                            "SELECT thread_id, pinned, pinned_at, archived, archived_at,
                                    project_id, project_path, section_id, unread, updated_at
                             FROM thread_metadata WHERE thread_id = ?1",
                            params![thread_id],
                            |row| {
                                Ok(PersistedThreadMetadata {
                                    thread_id: row.get(0)?,
                                    pinned: row.get::<_, i64>(1)? != 0,
                                    pinned_at: row.get(2)?,
                                    archived: row.get::<_, i64>(3)? != 0,
                                    archived_at: row.get(4)?,
                                    project_id: row.get(5)?,
                                    project_path: row.get(6)?,
                                    section_id: row.get(7)?,
                                    unread: row.get::<_, i64>(8)? != 0,
                                    updated_at: row.get(9)?,
                                })
                            },
                        )
                        .optional()?
                        .unwrap_or_default();

                    let next_pinned = pinned.unwrap_or(existing.pinned);
                    let next_pinned_at = match pinned_at {
                        Some(value) => value,
                        None if next_pinned => existing.pinned_at.or_else(|| Some(now_iso())),
                        None => None,
                    };
                    let next_archived = archived.unwrap_or(existing.archived);
                    let next_archived_at = match archived_at {
                        Some(value) => value,
                        None if next_archived => existing.archived_at.or_else(|| Some(now_iso())),
                        None => None,
                    };
                    let next_project_id = match project_id {
                        Some(value) => value,
                        None => existing.project_id,
                    };
                    let next_project_path = match project_path {
                        Some(value) => value,
                        None => existing.project_path.clone(),
                    };
                    if next_project_id.is_some() != next_project_path.is_some() {
                        return Err(thread_organization_validation(
                            "projectOverride",
                            "projectId and projectPath must be set or cleared together",
                        ));
                    }
                    if let Some(project_id) = next_project_id.as_deref()
                        && project_id.trim().is_empty()
                    {
                        return Err(thread_organization_validation(
                            "projectId",
                            "must not be empty",
                        ));
                    }
                    if let Some(project_path) = next_project_path.as_deref() {
                        validate_thread_project_path(project_path)?;
                    }
                    let effective_project_path = next_project_path
                        .clone()
                        .unwrap_or_else(|| working_directory.clone());

                    let section_was_patched = section_id.is_some();
                    let mut next_section_id = match section_id {
                        Some(value) => value,
                        None => existing.section_id,
                    };
                    if next_project_path != existing.project_path && !section_was_patched {
                        next_section_id = None;
                    }
                    if let Some(section_id) = next_section_id.as_deref() {
                        validate_thread_section_id(section_id)?;
                        let section_project_path: Option<String> = tx
                            .query_row(
                                "SELECT project_path FROM thread_sections WHERE section_id = ?1",
                                params![section_id],
                                |row| row.get(0),
                            )
                            .optional()?;
                        let section_project_path = section_project_path
                            .ok_or_else(|| StorageError::NotFound(section_id.to_owned()))?;
                        if section_project_path != effective_project_path {
                            return Err(StorageError::Conflict(
                                "Section belongs to a different project".to_owned(),
                            ));
                        }
                    }
                    let next_unread = unread.unwrap_or(existing.unread);
                    let next_updated_at = updated_at.unwrap_or_else(now_iso);

                    let changed = tx.execute(
                        "INSERT INTO thread_metadata (
                           thread_id, pinned, pinned_at, archived, archived_at,
                           project_id, project_path, section_id, unread, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                         ON CONFLICT(thread_id) DO UPDATE SET
                           pinned = excluded.pinned,
                           pinned_at = excluded.pinned_at,
                           archived = excluded.archived,
                           archived_at = excluded.archived_at,
                           project_id = excluded.project_id,
                           project_path = excluded.project_path,
                           section_id = excluded.section_id,
                           unread = excluded.unread,
                           updated_at = excluded.updated_at",
                        params![
                            thread_id,
                            if next_pinned { 1_i64 } else { 0_i64 },
                            next_pinned_at,
                            if next_archived { 1_i64 } else { 0_i64 },
                            next_archived_at,
                            next_project_id,
                            next_project_path,
                            next_section_id,
                            if next_unread { 1_i64 } else { 0_i64 },
                            next_updated_at,
                        ],
                    )?;
                    if changed == 0 {
                        return Err(StorageError::NotFound(thread_id));
                    }
                    increment_thread_organization_revision(&tx)?;
                    tx.commit()?;
                    Ok(PersistedThreadMetadata {
                        thread_id,
                        pinned: next_pinned,
                        pinned_at: next_pinned_at,
                        archived: next_archived,
                        archived_at: next_archived_at,
                        project_id: next_project_id,
                        project_path: next_project_path,
                        section_id: next_section_id,
                        unread: next_unread,
                        updated_at: next_updated_at,
                    })
                })
            })
            .await
    }

    pub async fn set_thread_project_override(
        &self,
        thread_id: &str,
        project_id: Option<String>,
        project_path: Option<String>,
    ) -> Result<PersistedThreadMetadata> {
        self.upsert_thread_metadata(PersistedThreadMetadataPatch {
            thread_id: thread_id.to_owned(),
            project_id: Some(project_id),
            project_path: Some(project_path),
            ..Default::default()
        })
        .await
    }

    pub async fn set_thread_unread(
        &self,
        thread_id: &str,
        unread: bool,
    ) -> Result<PersistedThreadMetadata> {
        self.upsert_thread_metadata(PersistedThreadMetadataPatch {
            thread_id: thread_id.to_owned(),
            unread: Some(unread),
            ..Default::default()
        })
        .await
    }

    pub async fn set_thread_section(
        &self,
        thread_id: &str,
        section_id: Option<String>,
    ) -> Result<PersistedThreadMetadata> {
        self.upsert_thread_metadata(PersistedThreadMetadataPatch {
            thread_id: thread_id.to_owned(),
            section_id: Some(section_id),
            ..Default::default()
        })
        .await
    }

    pub async fn upsert_thread_section(
        &self,
        input: UpsertThreadSectionInput,
    ) -> Result<ThreadSection> {
        self.write_coordinator
            .run_exclusive("upsert_thread_section", || async move {
                self.with_rw_conn_mut(|conn| {
                    validate_thread_section_id(&input.section_id)?;
                    validate_thread_project_path(&input.project_path)?;
                    if input.name.chars().any(char::is_control) {
                        return Err(thread_organization_validation(
                            "sectionName",
                            "must not contain control characters",
                        ));
                    }
                    let name = input.name.trim();
                    if name.is_empty() || name.chars().count() > MAX_THREAD_SECTION_NAME_LEN {
                        return Err(thread_organization_validation(
                            "sectionName",
                            format!(
                                "must contain 1..{MAX_THREAD_SECTION_NAME_LEN} characters after trimming"
                            ),
                        ));
                    }
                    if input.position.is_some_and(|position| position < 0) {
                        return Err(thread_organization_validation(
                            "sectionPosition",
                            "must be nonnegative",
                        ));
                    }

                    let tx = conn.transaction_with_behavior(
                        rusqlite::TransactionBehavior::Immediate,
                    )?;
                    let existing: Option<(String, i64, String)> = tx
                        .query_row(
                            "SELECT project_path, position, created_at
                             FROM thread_sections WHERE section_id = ?1",
                            params![input.section_id],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                        )
                        .optional()?;
                    if let Some((existing_project_path, _, _)) = &existing
                        && existing_project_path != &input.project_path
                    {
                        return Err(StorageError::Conflict(
                            "Section already belongs to a different project".to_owned(),
                        ));
                    }
                    let conflicting_section: Option<String> = tx
                        .query_row(
                            "SELECT section_id FROM thread_sections
                             WHERE project_path = ?1 AND name = ?2 AND section_id <> ?3",
                            params![input.project_path, name, input.section_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    if conflicting_section.is_some() {
                        return Err(StorageError::Conflict(
                            "A section with this name already exists in the project".to_owned(),
                        ));
                    }

                    let mut other_sections: Vec<(String, i64)> = {
                        let mut stmt = tx.prepare(
                            "SELECT section_id, position FROM thread_sections
                             WHERE project_path = ?1 AND section_id <> ?2
                             ORDER BY position ASC, section_id ASC",
                        )?;
                        let rows = stmt.query_map(
                            params![input.project_path, input.section_id],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )?;
                        rows.collect::<rusqlite::Result<_>>()?
                    };
                    if existing.is_none()
                        && other_sections.len() >= MAX_THREAD_SECTIONS_PER_PROJECT
                    {
                        return Err(thread_organization_validation(
                            "sectionId",
                            format!(
                                "a project can contain at most {MAX_THREAD_SECTIONS_PER_PROJECT} sections"
                            ),
                        ));
                    }
                    let last_position = other_sections.len() as i64;
                    let position = match input.position {
                        Some(position) => position.min(last_position),
                        None => existing
                            .as_ref()
                            .map(|(_, position, _)| *position)
                            .unwrap_or(last_position)
                            .min(last_position),
                    };
                    let now = now_iso();
                    if existing.is_some() {
                        tx.execute(
                            "UPDATE thread_sections
                             SET project_path = ?2, name = ?3, position = ?4, updated_at = ?5
                             WHERE section_id = ?1",
                            params![input.section_id, input.project_path, name, position, now],
                        )?;
                    } else {
                        tx.execute(
                            "INSERT INTO thread_sections (
                               section_id, project_path, name, position, created_at, updated_at
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![input.section_id, input.project_path, name, position, now, now],
                        )?;
                    }

                    other_sections.insert(position as usize, (input.section_id.clone(), position));
                    for (index, (section_id, _)) in other_sections.iter().enumerate() {
                        tx.execute(
                            "UPDATE thread_sections SET position = ?1, updated_at = ?2
                             WHERE section_id = ?3",
                            params![index as i64, now, section_id],
                        )?;
                    }
                    increment_thread_organization_revision(&tx)?;
                    tx.commit()?;
                    Ok(ThreadSection {
                        section_id: input.section_id,
                        project_path: input.project_path,
                        name: name.to_owned(),
                        position,
                        created_at: existing
                            .map(|(_, _, created_at)| created_at)
                            .unwrap_or_else(|| now.clone()),
                        updated_at: now,
                    })
                })
            })
            .await
    }

    pub async fn delete_thread_section(
        &self,
        project_path: &str,
        section_id: &str,
    ) -> Result<bool> {
        let project_path = project_path.to_owned();
        let section_id = section_id.to_owned();
        self.write_coordinator
            .run_exclusive("delete_thread_section", || async move {
                self.with_rw_conn_mut(|conn| {
                    validate_thread_project_path(&project_path)?;
                    validate_thread_section_id(&section_id)?;
                    let tx =
                        conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    let existing_project_path: Option<String> = tx
                        .query_row(
                            "SELECT project_path FROM thread_sections WHERE section_id = ?1",
                            params![section_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    let Some(existing_project_path) = existing_project_path else {
                        return Ok(false);
                    };
                    if existing_project_path != project_path {
                        return Err(StorageError::Conflict(
                            "Section belongs to a different project".to_owned(),
                        ));
                    }
                    let now = now_iso();
                    tx.execute(
                        "UPDATE thread_metadata SET section_id = NULL, updated_at = ?1
                         WHERE section_id = ?2",
                        params![now, section_id],
                    )?;
                    tx.execute(
                        "DELETE FROM thread_sections WHERE section_id = ?1",
                        params![section_id],
                    )?;
                    increment_thread_organization_revision(&tx)?;
                    tx.commit()?;
                    Ok(true)
                })
            })
            .await
    }

    pub fn list_thread_sections(&self, project_path: &str) -> Result<Vec<ThreadSection>> {
        validate_thread_project_path(project_path)?;
        self.with_read_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT section_id, project_path, name, position, created_at, updated_at
                 FROM thread_sections
                 WHERE project_path = ?1
                 ORDER BY position ASC, section_id ASC",
            )?;
            let rows = stmt.query_map(params![project_path], |row| {
                Ok(ThreadSection {
                    section_id: row.get(0)?,
                    project_path: row.get(1)?,
                    name: row.get(2)?,
                    position: row.get(3)?,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })?;
            let mut sections = Vec::new();
            for section in rows {
                sections.push(section?);
            }
            Ok(sections)
        })
    }

    pub fn get_thread_organization_revision(&self) -> Result<u64> {
        self.with_read_conn(|conn| {
            let revision = conn.query_row(
                "SELECT revision FROM thread_organization_revision WHERE singleton = 1",
                [],
                |row| row.get::<_, i64>(0),
            )?;
            Ok(revision.max(0) as u64)
        })
    }

    pub fn get_thread_metadata(&self, thread_id: &str) -> Result<Option<PersistedThreadMetadata>> {
        self.with_read_conn(|conn| {
            conn.query_row(
                "SELECT thread_id, pinned, pinned_at, archived, archived_at,
                        project_id, project_path, section_id, unread, updated_at
                 FROM thread_metadata WHERE thread_id = ?1",
                params![thread_id],
                |r| {
                    Ok(PersistedThreadMetadata {
                        thread_id: r.get(0)?,
                        pinned: r.get::<_, i64>(1)? != 0,
                        pinned_at: r.get(2)?,
                        archived: r.get::<_, i64>(3)? != 0,
                        archived_at: r.get(4)?,
                        project_id: r.get(5)?,
                        project_path: r.get(6)?,
                        section_id: r.get(7)?,
                        unread: r.get::<_, i64>(8)? != 0,
                        updated_at: r.get(9)?,
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    pub async fn bind_thread_creation_key(
        &self,
        creation_key: &str,
        thread_id: &str,
    ) -> Result<String> {
        let key = creation_key.to_string();
        let tid = thread_id.to_string();
        self.write_coordinator
            .run_exclusive("bind_thread_creation_key", || async move {
                self.with_rw_conn_mut(|conn| {
                    let now = now_iso();
                    conn.execute(
                        "INSERT OR IGNORE INTO thread_creation_keys (
                           creation_key, thread_id, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4)",
                        params![key, tid, now, now],
                    )?;
                    let bound: String = conn.query_row(
                        "SELECT thread_id FROM thread_creation_keys WHERE creation_key = ?1",
                        params![key],
                        |r| r.get(0),
                    )?;
                    Ok(bound)
                })
            })
            .await
    }

    /// Binds `creation_key` to `initial.session_id` and inserts that initial session row in one
    /// SQLite transaction, so no process sharing this database can observe the key bound to a
    /// thread whose session row does not exist yet.
    ///
    /// Returns the thread the key is bound to, plus the event sequence of the initial row when
    /// this call created it. When another creator (in this or another process) already
    /// committed the key together with its session, nothing is written and `None` is returned:
    /// the caller must load that committed thread rather than create a new one. A key left
    /// bound to a missing session (bound before key and row were committed together) is
    /// re-bound to `initial.session_id`.
    pub async fn bind_thread_creation_key_with_session(
        &self,
        creation_key: &str,
        initial: PersistedSessionMutation,
    ) -> Result<(String, Option<u64>)> {
        let key = creation_key.to_string();
        self.write_coordinator
            .run_exclusive("bind_thread_creation_key_with_session", || async move {
                self.with_rw_conn_mut(|conn| {
                    // IMMEDIATE takes SQLite's write lock up front, so a concurrent creator in
                    // another process waits on `busy_timeout` instead of reading a stale binding.
                    let tx =
                        conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    let now = now_iso();
                    tx.execute(
                        "INSERT OR IGNORE INTO thread_creation_keys (
                           creation_key, thread_id, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4)",
                        params![key, initial.session_id, now, now],
                    )?;
                    let bound: String = tx.query_row(
                        "SELECT thread_id FROM thread_creation_keys WHERE creation_key = ?1",
                        params![key],
                        |r| r.get(0),
                    )?;
                    if bound != initial.session_id {
                        let bound_session_exists = tx
                            .query_row(
                                "SELECT 1 FROM sessions WHERE session_id = ?1",
                                params![bound],
                                |_| Ok(()),
                            )
                            .optional()?
                            .is_some();
                        if bound_session_exists {
                            tx.commit()?;
                            return Ok((bound, None));
                        }
                        tx.execute(
                            "UPDATE thread_creation_keys SET thread_id = ?2, updated_at = ?3
                             WHERE creation_key = ?1",
                            params![key, initial.session_id, now],
                        )?;
                    }
                    let seq = persist_session_mutation_in_tx(&tx, &initial, None, None)?;
                    tx.commit()?;
                    Ok((initial.session_id.clone(), Some(seq)))
                })
            })
            .await
    }

    pub fn get_external_conversation_import(
        &self,
        source: &str,
        fingerprint: &str,
    ) -> Result<Option<PersistedExternalConversationImport>> {
        self.with_read_conn(|conn| {
            read_external_conversation_import_from_conn(conn, source, fingerprint)
        })
    }

    pub async fn persist_external_conversation_import(
        &self,
        input: PersistedExternalConversationImportMutation,
    ) -> Result<ConversationImportPersistResult> {
        self.write_coordinator
            .run_exclusive("persist_external_conversation_import", || async move {
                self.with_rw_conn_mut(|conn| {
                    let tx = conn.transaction()?;
                    if let Some(existing) = read_external_conversation_import_from_conn(
                        &tx,
                        &input.record.source,
                        &input.record.fingerprint,
                    )? {
                        let existing_snap_raw: Option<String> = tx
                            .query_row(
                                "SELECT snapshot_json FROM session_snapshots WHERE session_id = ?1 LIMIT 1",
                                params![existing.imported_session_id],
                                |r| r.get(0),
                            )
                            .optional()?;
                        let snapshot_feed = existing_snap_raw
                            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                            .and_then(|v| v.get("feed").and_then(Value::as_array).cloned())
                            .unwrap_or_default();
                        let model_messages = read_session_record_from_conn(
                            &tx,
                            &existing.imported_session_id,
                        )?
                        .map(|r| r.messages)
                        .unwrap_or_default();
                        return Ok(ConversationImportPersistResult {
                            thread_id: existing.imported_session_id,
                            snapshot_feed,
                            model_messages,
                        });
                    }

                    let session_id = input.mutation.session_id.clone();
                    let snap_session_id = input
                        .snapshot
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if input.record.imported_session_id != session_id
                        || snap_session_id != session_id
                    {
                        return Err(StorageError::InvalidPath(
                            "Imported conversation session IDs must match.".to_string(),
                        ));
                    }

                    let session_exists: Option<i64> = tx
                        .query_row(
                            "SELECT 1 FROM sessions WHERE session_id = ?1 LIMIT 1",
                            params![session_id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if session_exists.is_some() {
                        return Err(StorageError::InvalidPath(format!(
                            "Cannot import into {session_id}: the existing conversation has been preserved."
                        )));
                    }

                    let override_msg_count = input
                        .snapshot
                        .get("messageCount")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize);
                    let last_event_seq = persist_session_mutation_in_tx(
                        &tx,
                        &input.mutation,
                        override_msg_count,
                        None,
                    )?;

                    let mut full_snapshot = input.snapshot.clone();
                    if let Some(obj) = full_snapshot.as_object_mut() {
                        obj.insert("lastEventSeq".to_string(), json!(last_event_seq));
                    }
                    let updated_at = full_snapshot
                        .get("updatedAt")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(now_iso);
                    let serialized_snapshot = serde_json::to_string(&full_snapshot)?;
                    tx.execute(
                        "INSERT INTO session_snapshots (session_id, updated_at, snapshot_json)
                         VALUES (?1, ?2, ?3)
                         ON CONFLICT(session_id) DO UPDATE SET
                           updated_at = excluded.updated_at,
                           snapshot_json = excluded.snapshot_json",
                        params![session_id, updated_at, serialized_snapshot],
                    )?;

                    let metadata_json = serde_json::to_string(&input.record.metadata)?;
                    tx.execute(
                        "INSERT INTO external_conversation_imports (
                           source, fingerprint, imported_session_id, source_id, source_path,
                           original_provider, original_model, imported_at, metadata_json
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                         ON CONFLICT(source, fingerprint) DO UPDATE SET
                           imported_session_id = excluded.imported_session_id,
                           source_id = excluded.source_id,
                           source_path = excluded.source_path,
                           original_provider = excluded.original_provider,
                           original_model = excluded.original_model,
                           imported_at = excluded.imported_at,
                           metadata_json = excluded.metadata_json",
                        params![
                            input.record.source,
                            input.record.fingerprint,
                            input.record.imported_session_id,
                            input.record.source_id,
                            input.record.source_path,
                            input.record.original_provider,
                            input.record.original_model,
                            input.record.imported_at,
                            metadata_json,
                        ],
                    )?;

                    tx.commit()?;

                    let snapshot_feed = full_snapshot
                        .get("feed")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    Ok(ConversationImportPersistResult {
                        thread_id: session_id,
                        snapshot_feed,
                        model_messages: input.mutation.snapshot.messages,
                    })
                })
            })
            .await
    }

    pub async fn record_external_conversation_import(
        &self,
        record: &PersistedExternalConversationImport,
    ) -> Result<()> {
        let metadata_json = serde_json::to_string(&record.metadata)?;
        self.write_coordinator
            .run_exclusive("record_external_conversation_import", || async move {
                self.with_rw_conn_mut(|conn| {
                    conn.execute(
                        "INSERT INTO external_conversation_imports (
                           source, fingerprint, imported_session_id, source_id, source_path,
                           original_provider, original_model, imported_at, metadata_json
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                         ON CONFLICT(source, fingerprint) DO UPDATE SET
                           imported_session_id = excluded.imported_session_id,
                           source_id = excluded.source_id,
                           source_path = excluded.source_path,
                           original_provider = excluded.original_provider,
                           original_model = excluded.original_model,
                           imported_at = excluded.imported_at,
                           metadata_json = excluded.metadata_json",
                        params![
                            record.source,
                            record.fingerprint,
                            record.imported_session_id,
                            record.source_id,
                            record.source_path,
                            record.original_provider,
                            record.original_model,
                            record.imported_at,
                            metadata_json,
                        ],
                    )?;
                    Ok(())
                })
            })
            .await
    }

    pub async fn create_task(&self, input: CreateTaskInput) -> Result<()> {
        self.write_coordinator
            .run_exclusive("create_task", || async move {
                self.with_rw_conn_mut(|conn| {
                    let tx = conn.transaction()?;
                    let now = input.thread.created_at.clone();
                    tx.execute(
                        "INSERT INTO tasks (
                           task_id, workspace_path, title, objective, context,
                           source_session_id, creation_origin, creation_idempotency_key,
                           status, revision, review_required, review_rounds,
                           created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12, ?13)",
                        params![
                            input.id,
                            input.workspace_path,
                            input.title,
                            input.objective,
                            input.context,
                            input.source_session_id,
                            input.creation_origin,
                            input.creation_idempotency_key,
                            input.initial_status,
                            if input.review_required { 1_i64 } else { 0_i64 },
                            input.review_rounds,
                            now,
                            now,
                        ],
                    )?;
                    tx.execute(
                        "INSERT INTO task_threads (
                           thread_id, task_id, session_id, title, created_by, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            input.thread.id,
                            input.id,
                            input.thread.session_id,
                            input.thread.title,
                            input.thread.created_by,
                            input.thread.created_at,
                            input.thread.updated_at,
                        ],
                    )?;
                    for wi in &input.work_items {
                        let outputs_json = serde_json::to_string(&wi.expected_outputs)?;
                        tx.execute(
                            "INSERT INTO task_work_items (
                               work_item_id, task_id, title, description, status,
                               assigned_thread_id, expected_outputs_json, completion_evidence,
                               position, created_at, updated_at
                             ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, NULL, ?7, ?8, ?9)",
                            params![
                                wi.id,
                                input.id,
                                wi.title,
                                wi.description,
                                wi.status,
                                outputs_json,
                                wi.position,
                                wi.created_at,
                                wi.updated_at,
                            ],
                        )?;
                    }
                    tx.execute(
                        "INSERT INTO task_activity (
                           activity_id, task_id, seq, thread_id, work_item_id,
                           kind, summary, detail, created_at
                         ) VALUES (?1, ?2, 1, ?3, NULL, 'task_created', ?4, NULL, ?5)",
                        params![
                            Uuid::new_v4().to_string(),
                            input.id,
                            input.thread.id,
                            format!("Task created: {}", input.title),
                            now,
                        ],
                    )?;
                    tx.commit()?;
                    Ok(())
                })
            })
            .await
    }

    pub fn get_task_status(&self, task_id: &str) -> Result<Option<String>> {
        self.with_read_conn(|conn| {
            conn.query_row(
                "SELECT status FROM tasks WHERE task_id = ?1",
                params![task_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(StorageError::from)
        })
    }

    /// Startup crash-recovery reconciliation scoped optionally to a single workspace.
    ///
    /// - Transitions stale `sessions` (`execution_state IN ('running', 'pending_init')`) out of
    ///   transient states (`errored` per `agentExecutionStateSchema`), clears `has_pending_ask` &
    ///   `has_pending_approval` in both `sessions` and `session_snapshots`, and appends a
    ///   `session.interrupted` event.
    /// - Appends `turn/completed` with `status: "interrupted"` in `thread_journal_events` for any
    ///   open `turn/started` turn on reconciled sessions, and on every other session (root chats
    ///   carry no `execution_state`) whose latest turn is open and not owned by a live sibling
    ///   process ([`TURN_OWNER_EVENT`]).
    /// - Transitions stale `tasks` (`status IN ('working', 'planning')`) in the target workspace
    ///   whose sessions crashed to `failed`, releasing any active `task_work_item_claims`.
    pub async fn reconcile_stale_execution_states(
        &self,
        working_directory: Option<&str>,
    ) -> Result<StartupReconciliationReport> {
        let ws_filter = working_directory
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        self.write_coordinator
            .run_exclusive("reconcile_stale_execution_states", || async move {
                self.with_rw_conn_mut(|conn| {
                    reconcile_stale_execution_states_sync(conn, ws_filter.as_deref())
                })
            })
            .await
    }
}

impl Drop for SessionDb {
    fn drop(&mut self) {
        self.close();
    }
}

fn open_and_bootstrap_pair(
    db_path: &Path,
    sessions_dir: &Path,
    busy_timeout_ms: u64,
) -> Result<(Connection, Connection)> {
    let mut rw = Connection::open(db_path)?;

    if let Err(err) = bootstrap_session_db(&mut rw, busy_timeout_ms, |conn| {
        import_legacy_snapshots_from_dir(conn, sessions_dir)
    }) {
        drop(rw);
        return Err(err);
    }

    harden_sqlite_family(db_path);

    let ro_flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let ro = match Connection::open_with_flags(db_path, ro_flags) {
        Ok(c) => c,
        Err(err) => {
            drop(rw);
            return Err(StorageError::Sqlite(err));
        }
    };
    if let Err(err) = ro.execute_batch(&format!(
        "PRAGMA busy_timeout={};
         PRAGMA foreign_keys=ON;",
        busy_timeout_ms
    )) {
        drop(ro);
        drop(rw);
        return Err(StorageError::Sqlite(err));
    }

    Ok((rw, ro))
}

type RawExternalConversationImportRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
);

fn map_external_conversation_import_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<RawExternalConversationImportRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

fn read_external_conversation_import_from_conn(
    conn: &Connection,
    source: &str,
    fingerprint: &str,
) -> Result<Option<PersistedExternalConversationImport>> {
    let raw: Option<RawExternalConversationImportRow> = conn
        .query_row(
            "SELECT source, fingerprint, imported_session_id, source_id, source_path,
                    original_provider, original_model, imported_at, metadata_json
             FROM external_conversation_imports
             WHERE source = ?1 AND fingerprint = ?2
             LIMIT 1",
            params![source, fingerprint],
            map_external_conversation_import_row,
        )
        .optional()?;
    let Some((
        src,
        fp,
        imported_session_id,
        source_id,
        source_path,
        original_provider,
        original_model,
        imported_at,
        metadata_json,
    )) = raw
    else {
        return Ok(None);
    };
    let metadata: Value = serde_json::from_str(&metadata_json).unwrap_or_else(|_| json!({}));
    Ok(Some(PersistedExternalConversationImport {
        source: src,
        fingerprint: fp,
        imported_session_id,
        source_id,
        source_path,
        original_provider,
        original_model,
        imported_at,
        metadata,
    }))
}

fn persist_session_mutation_in_tx(
    tx: &Connection,
    input: &PersistedSessionMutation,
    override_message_count: Option<usize>,
    expected_revision: Option<u64>,
) -> Result<u64> {
    let existing_seq: Option<i64> = tx
        .query_row(
            "SELECT last_event_seq FROM sessions WHERE session_id = ?1",
            params![input.session_id],
            |r| r.get(0),
        )
        .optional()?;
    let current_revision = existing_seq.unwrap_or(0).max(0) as u64;
    if expected_revision.is_some_and(|expected| expected != current_revision) {
        return Err(StorageError::Conflict(format!(
            "Session {} changed in another writer. Reload the thread and retry.",
            input.session_id
        )));
    }
    let next_seq = current_revision + 1;

    let snap = &input.snapshot;
    let target_paths_json = snap
        .target_paths
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let agent_profile_json = snap
        .profile
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let provider_state_json = snap
        .provider_state
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let provider_options_json = snap
        .provider_options
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let sandbox_json = snap
        .sandbox
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let cost_tracker_json = snap
        .cost_tracker
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let messages_json = serde_json::to_string(&snap.messages)?;
    let todos_json = serde_json::to_string(&snap.todos)?;
    let harness_context_json = serde_json::to_string(&snap.harness_context)?;

    let last_mem_idx = snap
        .last_memory_generated_index
        .unwrap_or(snap.messages.len())
        .min(snap.messages.len());
    let backups_override = snap
        .backups_enabled_override
        .map(|b| if b { 1_i64 } else { 0_i64 });

    let ts = input
        .event_ts
        .clone()
        .unwrap_or_else(|| snap.updated_at.clone());
    let direction = input.direction.as_deref().unwrap_or("system");
    let payload_json = serde_json::to_string(&input.payload.clone().unwrap_or_else(|| json!({})))?;

    tx.execute(
        "INSERT INTO sessions (
           session_id, session_kind, parent_session_id, role, agent_type, mode, depth,
           nickname, task_type, target_paths_json, agent_profile_json, requested_model,
           effective_model, requested_reasoning_effort, effective_reasoning_effort,
           execution_state, last_message_preview, title, title_source, title_model,
           provider, model, working_directory, output_directory, uploads_directory,
           enable_mcp, backups_enabled_override, created_at, updated_at, status,
           has_pending_ask, has_pending_approval, message_count, last_event_seq
         ) VALUES (
           ?1, ?2, ?3, ?4, NULL, ?5, ?6,
           ?7, ?8, ?9, ?10, ?11,
           ?12, ?13, ?14,
           ?15, ?16, ?17, ?18, ?19,
           ?20, ?21, ?22, ?23, ?24,
           ?25, ?26, ?27, ?28, ?29,
           ?30, ?31, ?32, ?33
         )
         ON CONFLICT(session_id) DO UPDATE SET
           session_kind = excluded.session_kind,
           parent_session_id = excluded.parent_session_id,
           role = excluded.role,
           agent_type = excluded.agent_type,
           mode = excluded.mode,
           depth = excluded.depth,
           nickname = excluded.nickname,
           task_type = excluded.task_type,
           target_paths_json = excluded.target_paths_json,
           agent_profile_json = excluded.agent_profile_json,
           requested_model = excluded.requested_model,
           effective_model = excluded.effective_model,
           requested_reasoning_effort = excluded.requested_reasoning_effort,
           effective_reasoning_effort = excluded.effective_reasoning_effort,
           execution_state = excluded.execution_state,
           last_message_preview = excluded.last_message_preview,
           title = excluded.title,
           title_source = excluded.title_source,
           title_model = excluded.title_model,
           provider = excluded.provider,
           model = excluded.model,
           working_directory = excluded.working_directory,
           output_directory = excluded.output_directory,
           uploads_directory = excluded.uploads_directory,
           enable_mcp = excluded.enable_mcp,
           backups_enabled_override = excluded.backups_enabled_override,
           updated_at = excluded.updated_at,
           status = excluded.status,
           has_pending_ask = excluded.has_pending_ask,
           has_pending_approval = excluded.has_pending_approval,
           message_count = excluded.message_count,
           last_event_seq = excluded.last_event_seq",
        params![
            input.session_id,
            snap.session_kind.as_str(),
            snap.parent_session_id,
            snap.role,
            snap.mode,
            snap.depth,
            snap.nickname,
            snap.task_type,
            target_paths_json,
            agent_profile_json,
            snap.requested_model,
            snap.effective_model,
            snap.requested_reasoning_effort,
            snap.effective_reasoning_effort,
            snap.execution_state.map(|s| s.as_str()),
            snap.last_message_preview,
            snap.title,
            snap.title_source.as_str(),
            snap.title_model,
            snap.provider.as_str(),
            snap.model,
            snap.working_directory,
            snap.output_directory,
            snap.uploads_directory,
            if snap.enable_mcp { 1_i64 } else { 0_i64 },
            backups_override,
            snap.created_at,
            snap.updated_at,
            snap.status.as_str(),
            if snap.has_pending_ask { 1_i64 } else { 0_i64 },
            if snap.has_pending_approval {
                1_i64
            } else {
                0_i64
            },
            override_message_count.unwrap_or(snap.messages.len()) as i64,
            next_seq as i64,
        ],
    )?;

    tx.execute(
        "INSERT INTO session_state (
           session_id, system_prompt, messages_json, last_memory_generated_index,
           provider_state_json, provider_options_json, sandbox_json, todos_json,
           harness_context_json, cost_tracker_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(session_id) DO UPDATE SET
           system_prompt = excluded.system_prompt,
           messages_json = excluded.messages_json,
           last_memory_generated_index = excluded.last_memory_generated_index,
           provider_state_json = excluded.provider_state_json,
           provider_options_json = excluded.provider_options_json,
           sandbox_json = excluded.sandbox_json,
           todos_json = excluded.todos_json,
           harness_context_json = excluded.harness_context_json,
           cost_tracker_json = excluded.cost_tracker_json",
        params![
            input.session_id,
            snap.system_prompt,
            messages_json,
            last_mem_idx as i64,
            provider_state_json,
            provider_options_json,
            sandbox_json,
            todos_json,
            harness_context_json,
            cost_tracker_json,
        ],
    )?;

    tx.execute(
        "INSERT INTO session_events (
           session_id, seq, ts, direction, event_type, payload_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            input.session_id,
            next_seq as i64,
            ts,
            direction,
            input.event_type,
            payload_json,
        ],
    )?;

    if snap
        .execution_state
        .is_some_and(AgentExecutionState::is_transient)
    {
        tx.execute(
            "INSERT INTO session_execution_leases (session_id, owner_pid, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET
               owner_pid = excluded.owner_pid,
               updated_at = excluded.updated_at",
            params![input.session_id, std::process::id() as i64, snap.updated_at],
        )?;
    } else {
        tx.execute(
            "DELETE FROM session_execution_leases WHERE session_id = ?1",
            params![input.session_id],
        )?;
    }

    Ok(next_seq)
}

fn is_session_deleted_in_conn(conn: &Connection, session_id: &str) -> Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM deleted_sessions WHERE session_id = ?1 LIMIT 1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn is_deleted_session_or_child_in_tx(
    tx: &Connection,
    mutation: &PersistedSessionMutation,
) -> Result<bool> {
    if is_session_deleted_in_conn(tx, &mutation.session_id)? {
        return Ok(true);
    }
    if let Some(parent) = mutation.snapshot.parent_session_id.as_deref()
        && is_session_deleted_in_conn(tx, parent)?
    {
        return Ok(true);
    }
    Ok(false)
}

fn append_thread_journal_events_sync_with_tombstones(
    conn: &mut Connection,
    inputs: &[ThreadJournalEventInput],
    mem_deleted: &HashSet<String>,
) -> Result<Vec<u64>> {
    let tx = conn.transaction()?;
    let mut next_seq_by_thread: HashMap<&str, u64> = HashMap::new();
    let mut deleted_cache: HashMap<&str, bool> = HashMap::new();
    let mut inserted = Vec::with_capacity(inputs.len());

    let mut insert = tx.prepare(
        "INSERT INTO thread_journal_events (
               thread_id, seq, ts, event_type, turn_id, item_id, request_id, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;

    for input in inputs {
        let tid = input.thread_id.as_str();
        let is_deleted = match deleted_cache.get(tid).copied() {
            Some(v) => v,
            None => {
                let v = mem_deleted.contains(tid) || is_session_deleted_in_conn(&tx, tid)?;
                deleted_cache.insert(tid, v);
                v
            }
        };
        if is_deleted {
            continue;
        }
        let next_seq = match next_seq_by_thread.get(tid).copied() {
            Some(seq) => seq,
            None => {
                let latest: Option<i64> = tx
                    .query_row(
                        "SELECT seq FROM thread_journal_events
                         WHERE thread_id = ?1
                         ORDER BY seq DESC
                         LIMIT 1",
                        params![input.thread_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                (latest.unwrap_or(0).max(0) as u64) + 1
            }
        };
        let payload_json = serde_json::to_string(&input.payload)?;
        insert.execute(params![
            input.thread_id,
            next_seq as i64,
            input.ts,
            input.event_type,
            input.turn_id,
            input.item_id,
            input.request_id,
            payload_json,
        ])?;
        inserted.push(next_seq);
        next_seq_by_thread.insert(tid, next_seq + 1);
    }

    drop(insert);
    tx.commit()?;
    Ok(inserted)
}

fn has_live_sibling_owner(tx: &Connection, session_id: &str, current_pid: u32) -> Result<bool> {
    let owner_pid: Option<i64> = tx
        .query_row(
            "SELECT owner_pid FROM session_execution_leases WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(pid) = owner_pid.and_then(|p| u32::try_from(p).ok()) else {
        return Ok(false);
    };
    Ok(pid != current_pid && process_alive(pid))
}

fn reconcile_stale_execution_states_sync(
    conn: &mut Connection,
    workspace_filter: Option<&str>,
) -> Result<StartupReconciliationReport> {
    let tx = conn.transaction()?;
    let now = now_iso();
    let current_pid = std::process::id();

    let candidates: Vec<(String, String, i64)> = {
        let mut stmt = tx.prepare(
            "SELECT session_id, working_directory, last_event_seq
             FROM sessions
             WHERE execution_state IN ('running', 'pending_init')",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut reconciled_session_ids: Vec<String> = Vec::new();
    for (session_id, wd, current_seq) in candidates {
        if let Some(target_ws) = workspace_filter
            && !same_workspace_path(&wd, target_ws)
        {
            continue;
        }
        // Never interrupt a session currently owned by another live OS process sharing sessions.db.
        if has_live_sibling_owner(&tx, &session_id, current_pid)? {
            continue;
        }
        let next_seq = current_seq.max(0) + 1;
        let changed = tx.execute(
            "UPDATE sessions
             SET execution_state = 'errored',
                 has_pending_ask = 0,
                 has_pending_approval = 0,
                 updated_at = ?2,
                 last_event_seq = ?3
             WHERE session_id = ?1
               AND execution_state IN ('running', 'pending_init')",
            params![session_id, now, next_seq],
        )?;
        if changed == 0 {
            continue;
        }

        tx.execute(
            "INSERT INTO session_events (
               session_id, seq, ts, direction, event_type, payload_json
             ) VALUES (?1, ?2, ?3, 'system', 'session.interrupted', ?4)",
            params![
                session_id,
                next_seq,
                now,
                r#"{"reason":"startup_reconciliation"}"#
            ],
        )?;

        tx.execute(
            "DELETE FROM session_execution_leases WHERE session_id = ?1",
            params![session_id],
        )?;

        // Keep session_snapshots JSON synchronized with cleared prompt gates and terminal state.
        tx.execute(
            "UPDATE session_snapshots
             SET updated_at = ?2,
                 snapshot_json = json_set(
                   snapshot_json,
                   '$.executionState', 'errored',
                   '$.hasPendingAsk', json('false'),
                   '$.hasPendingApproval', json('false'),
                   '$.updatedAt', ?2
                 )
             WHERE session_id = ?1
               AND json_valid(snapshot_json)",
            params![session_id, now],
        )?;

        reconciled_session_ids.push(session_id);
    }

    // Reconcile open turns in thread_journal_events for reconciled sessions.
    let mut turns_interrupted = 0_usize;
    for session_id in &reconciled_session_ids {
        let open_turns = find_open_journal_turns(&tx, session_id)?;
        turns_interrupted += close_journal_turns(&tx, session_id, &open_turns, &now)?;
    }

    // Root chats (and child agents taking a direct user turn) have no transient
    // `execution_state`, so a crash shows only as a turn the journal never closed.
    for session_id in sessions_with_open_latest_turn(&tx, workspace_filter)? {
        if has_live_sibling_owner(&tx, &session_id, current_pid)? {
            continue;
        }
        let mut abandoned = Vec::new();
        for turn_id in find_open_journal_turns(&tx, &session_id)? {
            if !turn_has_live_sibling_owner(&tx, &session_id, &turn_id, current_pid)? {
                abandoned.push(turn_id);
            }
        }
        if abandoned.is_empty() {
            continue;
        }
        turns_interrupted += close_journal_turns(&tx, &session_id, &abandoned, &now)?;
        // A prompt the dead process was waiting on can no longer be answered.
        let cleared = tx.execute(
            "UPDATE sessions SET has_pending_ask = 0, has_pending_approval = 0
             WHERE session_id = ?1 AND (has_pending_ask <> 0 OR has_pending_approval <> 0)",
            params![session_id],
        )?;
        if cleared > 0 {
            tx.execute(
                "UPDATE session_snapshots
                 SET snapshot_json = json_set(
                       snapshot_json,
                       '$.hasPendingAsk', json('false'),
                       '$.hasPendingApproval', json('false')
                     )
                 WHERE session_id = ?1
                   AND json_valid(snapshot_json)",
                params![session_id],
            )?;
        }
    }

    // Reconcile active tasks in ('working', 'planning') scoped to target workspace whose
    // *primary* task thread crashed. The primary thread is the first thread in task order
    // (`ORDER BY created_at, thread_id`, matching `get_task` / TS `getTask().threads[0]`).
    // An errored secondary thread must not fail the task: `TaskCoordinator::fail_primary_task_run`
    // and TS `reconcileFailedRuns` both ignore non-primary threads, and failing here would also
    // drop every work-item claim and block in-progress items of a recoverable task.
    let active_tasks: Vec<(String, String, String, Option<String>)> = {
        let mut stmt = tx.prepare(
            "SELECT t.task_id, t.workspace_path, tt.thread_id, t.source_session_id
             FROM tasks t
             JOIN task_threads tt ON tt.thread_id = (
                 SELECT first.thread_id
                 FROM task_threads first
                 WHERE first.task_id = t.task_id
                 ORDER BY first.created_at, first.thread_id
                 LIMIT 1
             )
             JOIN sessions s ON s.session_id = tt.session_id
             WHERE t.status IN ('working', 'planning')
               AND s.execution_state = 'errored'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut tasks_reconciled = 0_usize;
    for (task_id, ws_path, primary_thread_id, source_session_id) in active_tasks {
        if let Some(target_ws) = workspace_filter
            && !same_workspace_path(&ws_path, target_ws)
        {
            continue;
        }
        // Skip if any backing thread or source session is still actively owned by a live sibling.
        let mut live_owner = false;
        if let Some(src_sid) = source_session_id.as_deref()
            && has_live_sibling_owner(&tx, src_sid, current_pid)?
        {
            live_owner = true;
        }
        if !live_owner {
            let backing_sessions: Vec<String> = {
                let mut stmt =
                    tx.prepare("SELECT session_id FROM task_threads WHERE task_id = ?1")?;
                let rows = stmt.query_map(params![task_id], |r| r.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for sid in backing_sessions {
                if has_live_sibling_owner(&tx, &sid, current_pid)? {
                    live_owner = true;
                    break;
                }
            }
        }
        if live_owner {
            continue;
        }
        let changed = tx.execute(
            "UPDATE tasks
             SET status = 'failed',
                 revision = revision + 1,
                 updated_at = ?2
             WHERE task_id = ?1
               AND status IN ('working', 'planning')",
            params![task_id, now],
        )?;
        if changed > 0 {
            // Same terminal side effects as `set_status_in_open_tx` (cancel active artifact
            // revisions, log `status_changed`) before the crash-specific claim/item cleanup.
            crate::tasks::record_startup_task_failure_in_open_tx(
                &tx,
                &task_id,
                Some(&primary_thread_id),
                &now,
            )?;
            tx.execute(
                "DELETE FROM task_work_item_claims WHERE task_id = ?1",
                params![task_id],
            )?;
            tx.execute(
                "UPDATE task_work_items
                 SET status = 'blocked', updated_at = ?2
                 WHERE task_id = ?1 AND status = 'in_progress'",
                params![task_id, now],
            )?;
            tasks_reconciled += changed;
        }
    }

    tx.commit()?;
    Ok(StartupReconciliationReport {
        sessions_reconciled: reconciled_session_ids.len(),
        turns_interrupted,
        tasks_reconciled,
    })
}

/// Sessions (in `workspace_filter`, when given) whose newest journaled turn boundary is a
/// `turn/started`, i.e. whose latest turn never completed.
fn sessions_with_open_latest_turn(
    conn: &Connection,
    workspace_filter: Option<&str>,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT s.session_id, s.working_directory
         FROM sessions s
         WHERE (
             SELECT j.event_type
             FROM thread_journal_events j
             WHERE j.thread_id = s.session_id
               AND j.event_type IN ('turn/started', 'turn/completed')
             ORDER BY j.seq DESC
             LIMIT 1
         ) = 'turn/started'
         ORDER BY s.session_id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut sessions = Vec::new();
    for row in rows {
        let (session_id, working_directory) = row?;
        if workspace_filter.is_none_or(|target| same_workspace_path(&working_directory, target)) {
            sessions.push(session_id);
        }
    }
    Ok(sessions)
}

/// Whether the process that journaled [`TURN_OWNER_EVENT`] for `turn_id` is another live one.
/// A turn without the event predates it and has no known owner.
fn turn_has_live_sibling_owner(
    conn: &Connection,
    thread_id: &str,
    turn_id: &str,
    current_pid: u32,
) -> Result<bool> {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload_json FROM thread_journal_events
             WHERE thread_id = ?1 AND event_type = ?2 AND turn_id = ?3
             ORDER BY seq DESC LIMIT 1",
            params![thread_id, TURN_OWNER_EVENT, turn_id],
            |r| r.get(0),
        )
        .optional()?;
    let owner_pid = payload
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|payload| payload.get("ownerPid").and_then(Value::as_u64))
        .and_then(|pid| u32::try_from(pid).ok());
    Ok(owner_pid.is_some_and(|pid| pid != current_pid && process_alive(pid)))
}

/// Appends an `interrupted` `turn/completed` for each of `turn_ids`; returns how many.
fn close_journal_turns(
    tx: &Connection,
    thread_id: &str,
    turn_ids: &[String],
    now: &str,
) -> Result<usize> {
    if turn_ids.is_empty() {
        return Ok(0);
    }
    let latest_seq: i64 = tx
        .query_row(
            "SELECT seq FROM thread_journal_events
             WHERE thread_id = ?1 ORDER BY seq DESC LIMIT 1",
            params![thread_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    for (next_seq, turn_id) in (latest_seq + 1..).zip(turn_ids) {
        let payload_json = serde_json::to_string(&json!({
            "threadId": thread_id,
            "turn": {
                "id": turn_id,
                "status": "interrupted",
            }
        }))?;
        tx.execute(
            "INSERT INTO thread_journal_events (
               thread_id, seq, ts, event_type, turn_id, item_id, request_id, payload_json
             ) VALUES (?1, ?2, ?3, 'turn/completed', ?4, NULL, NULL, ?5)",
            params![thread_id, next_seq, now, turn_id, payload_json],
        )?;
    }
    Ok(turn_ids.len())
}

fn find_open_journal_turns(conn: &Connection, thread_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT event_type, turn_id
         FROM thread_journal_events
         WHERE thread_id = ?1
         ORDER BY seq ASC",
    )?;
    let rows = stmt.query_map(params![thread_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    })?;

    let mut open_order: Vec<String> = Vec::new();
    let mut closed: BTreeSet<String> = BTreeSet::new();
    for item in rows {
        let (event_type, Some(turn_id)) = item? else {
            continue;
        };
        if event_type == "turn/started" {
            closed.remove(&turn_id);
            if !open_order.contains(&turn_id) {
                open_order.push(turn_id);
            }
        } else if event_type == "turn/completed" {
            closed.insert(turn_id);
        }
    }
    open_order.retain(|tid| !closed.contains(tid));
    Ok(open_order)
}

fn read_session_summary(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Option<PersistedSessionSummary>> {
    let Some(provider) = ProviderName::parse(&row.get::<_, String>("provider")?) else {
        return Ok(None);
    };
    Ok(Some(PersistedSessionSummary {
        session_id: row.get("session_id")?,
        title: row.get("title")?,
        title_source: SessionTitleSource::from_db(&row.get::<_, String>("title_source")?),
        title_model: row.get("title_model")?,
        provider,
        model: row.get("model")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        message_count: row.get::<_, i64>("message_count")?.max(0) as usize,
        last_event_seq: row.get::<_, i64>("last_event_seq")?.max(0) as u64,
        has_pending_ask: row.get("has_pending_ask")?,
        has_pending_approval: row.get("has_pending_approval")?,
    }))
}

pub(crate) fn read_session_record_from_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<PersistedSessionRecord>> {
    let row = conn
        .query_row(
            "SELECT
               s.session_id,
               s.session_kind,
               s.parent_session_id,
               COALESCE(
                 s.role,
                 CASE s.agent_type
                   WHEN 'general' THEN 'worker'
                   WHEN 'explore' THEN 'explorer'
                   ELSE s.agent_type
                 END
               ) AS role,
               s.mode,
               s.depth,
               s.nickname,
               s.task_type,
               s.target_paths_json,
               s.agent_profile_json,
               s.requested_model,
               s.effective_model,
               s.requested_reasoning_effort,
               s.effective_reasoning_effort,
               s.execution_state,
               s.last_message_preview,
               s.title,
               s.title_source,
               s.title_model,
               s.provider,
               s.model,
               s.working_directory,
               s.output_directory,
               s.uploads_directory,
               s.enable_mcp,
               s.backups_enabled_override,
               s.created_at,
               s.updated_at,
               s.status,
               s.has_pending_ask,
               s.has_pending_approval,
               s.message_count,
               s.last_event_seq,
               st.system_prompt,
               st.messages_json,
               st.last_memory_generated_index,
               st.provider_state_json,
               st.provider_options_json,
               st.sandbox_json,
               st.todos_json,
               st.harness_context_json,
               st.cost_tracker_json
             FROM sessions s
             JOIN session_state st ON st.session_id = s.session_id
             WHERE s.session_id = ?1
             LIMIT 1",
            params![session_id],
            |r| {
                Ok(RawSessionRecordRow {
                    session_id: r.get(0)?,
                    session_kind: r.get(1)?,
                    parent_session_id: r.get(2)?,
                    role: r.get(3)?,
                    mode: r.get(4)?,
                    depth: r.get(5)?,
                    nickname: r.get(6)?,
                    task_type: r.get(7)?,
                    target_paths_json: r.get(8)?,
                    agent_profile_json: r.get(9)?,
                    requested_model: r.get(10)?,
                    effective_model: r.get(11)?,
                    requested_reasoning_effort: r.get(12)?,
                    effective_reasoning_effort: r.get(13)?,
                    execution_state: r.get(14)?,
                    last_message_preview: r.get(15)?,
                    title: r.get(16)?,
                    title_source: r.get(17)?,
                    title_model: r.get(18)?,
                    provider: r.get(19)?,
                    model: r.get(20)?,
                    working_directory: r.get(21)?,
                    output_directory: r.get(22)?,
                    uploads_directory: r.get(23)?,
                    enable_mcp: r.get(24)?,
                    backups_enabled_override: r.get(25)?,
                    created_at: r.get(26)?,
                    updated_at: r.get(27)?,
                    status: r.get(28)?,
                    has_pending_ask: r.get(29)?,
                    has_pending_approval: r.get(30)?,
                    message_count: r.get(31)?,
                    last_event_seq: r.get(32)?,
                    system_prompt: r.get(33)?,
                    messages_json: r.get(34)?,
                    last_memory_generated_index: r.get(35)?,
                    provider_state_json: r.get(36)?,
                    provider_options_json: r.get(37)?,
                    sandbox_json: r.get(38)?,
                    todos_json: r.get(39)?,
                    harness_context_json: r.get(40)?,
                    cost_tracker_json: r.get(41)?,
                })
            },
        )
        .optional()?;

    let Some(raw) = row else {
        return Ok(None);
    };
    let Some(provider) = ProviderName::parse(&raw.provider) else {
        return Ok(None);
    };

    let target_paths: Option<Vec<String>> = raw
        .target_paths_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let profile: Option<Value> = raw
        .agent_profile_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .filter(|v: &Value| !v.is_null());
    let messages: Vec<Value> = decode_stored_json(&raw.messages_json)?;
    let todos: Vec<Value> = decode_stored_json(&raw.todos_json)?;
    let provider_state: Option<Value> = raw
        .provider_state_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .filter(|v: &Value| !v.is_null());
    let provider_options: Option<Value> = raw
        .provider_options_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .filter(|v: &Value| !v.is_null());
    let sandbox = raw
        .sandbox_json
        .as_deref()
        .and_then(|s| parse_persisted_sandbox(&raw.session_id, s));
    let harness_context: Option<Value> = raw
        .harness_context_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .filter(|v: &Value| !v.is_null());
    let cost_tracker: Option<Value> = raw
        .cost_tracker_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .filter(|v: &Value| !v.is_null());

    Ok(Some(PersistedSessionRecord {
        session_id: raw.session_id,
        session_kind: SessionKind::from_db(&raw.session_kind),
        parent_session_id: raw.parent_session_id,
        role: raw.role,
        mode: raw.mode,
        depth: raw.depth,
        nickname: raw.nickname,
        task_type: raw.task_type,
        target_paths,
        profile,
        requested_model: raw.requested_model,
        effective_model: raw.effective_model,
        requested_reasoning_effort: raw.requested_reasoning_effort,
        effective_reasoning_effort: raw.effective_reasoning_effort,
        execution_state: raw
            .execution_state
            .as_deref()
            .and_then(AgentExecutionState::from_db),
        last_message_preview: raw.last_message_preview,
        title: raw.title,
        title_source: SessionTitleSource::from_db(&raw.title_source),
        title_model: raw.title_model,
        provider,
        model: raw.model,
        working_directory: raw.working_directory,
        output_directory: raw.output_directory,
        uploads_directory: raw.uploads_directory,
        provider_options,
        sandbox,
        enable_mcp: raw.enable_mcp != 0,
        backups_enabled_override: raw.backups_enabled_override.map(|v| v != 0),
        created_at: raw.created_at,
        updated_at: raw.updated_at,
        status: SessionPersistenceStatus::from_db(&raw.status)
            .unwrap_or(SessionPersistenceStatus::Active),
        has_pending_ask: raw.has_pending_ask != 0,
        has_pending_approval: raw.has_pending_approval != 0,
        message_count: raw.message_count.max(0) as usize,
        last_event_seq: raw.last_event_seq.max(0) as u64,
        system_prompt: raw.system_prompt,
        messages,
        last_memory_generated_index: raw.last_memory_generated_index.map(|n| n.max(0) as usize),
        provider_state,
        todos,
        harness_context,
        cost_tracker,
    }))
}

struct RawSessionRecordRow {
    session_id: String,
    session_kind: String,
    parent_session_id: Option<String>,
    role: Option<String>,
    mode: Option<String>,
    depth: Option<i64>,
    nickname: Option<String>,
    task_type: Option<String>,
    target_paths_json: Option<String>,
    agent_profile_json: Option<String>,
    requested_model: Option<String>,
    effective_model: Option<String>,
    requested_reasoning_effort: Option<String>,
    effective_reasoning_effort: Option<String>,
    execution_state: Option<String>,
    last_message_preview: Option<String>,
    title: String,
    title_source: String,
    title_model: Option<String>,
    provider: String,
    model: String,
    working_directory: String,
    output_directory: Option<String>,
    uploads_directory: Option<String>,
    enable_mcp: i64,
    backups_enabled_override: Option<i64>,
    created_at: String,
    updated_at: String,
    status: String,
    has_pending_ask: i64,
    has_pending_approval: i64,
    message_count: i64,
    last_event_seq: i64,
    system_prompt: String,
    messages_json: String,
    last_memory_generated_index: Option<i64>,
    provider_state_json: Option<String>,
    provider_options_json: Option<String>,
    sandbox_json: Option<String>,
    todos_json: String,
    harness_context_json: Option<String>,
    cost_tracker_json: Option<String>,
}

fn clamp_journal_limit(limit: Option<usize>) -> i64 {
    // SQLite treats a negative LIMIT as unbounded.
    limit.map_or(-1, |n| i64::try_from(n.max(1)).unwrap_or(i64::MAX))
}

fn query_journal_events(
    conn: &Connection,
    thread_id: &str,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<PersistedThreadJournalEvent>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query(params)?;
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        // Decode SQLite's borrowed text before advancing, rather than buffering a second history.
        let json = row.get_ref(6)?.as_str().map_err(rusqlite::Error::from)?;
        events.push(PersistedThreadJournalEvent {
            thread_id: thread_id.to_owned(),
            seq: row.get::<_, i64>(0)?.max(0) as u64,
            ts: row.get(1)?,
            event_type: row.get(2)?,
            turn_id: row.get(3)?,
            item_id: row.get(4)?,
            request_id: row.get(5)?,
            payload: decode_stored_json(json)?,
        });
    }
    Ok(events)
}

/// Fail-closed policy for a stored `sandbox_json` that cannot be parsed: read-only, no network,
/// and an enforcing backend required.
const UNPARSEABLE_SANDBOX_FALLBACK: SandboxConfig = SandboxConfig {
    mode: SandboxMode::ReadOnly,
    network: false,
    require_backend: true,
};

/// Parses a session's stored `sandbox_json`. Optional `network` / `requireBackend` take their
/// TS defaults (see [`SandboxConfig`]), so legacy policies like `{"mode":"read-only"}` keep
/// their restrictions. JSON `null` means no stored policy. Anything else that fails to parse
/// (unknown mode, wrong field types, malformed JSON) must not silently become `None`: the
/// resumed session would then fall back to the (possibly wider) workspace defaults. TS refuses
/// to load such a record (`parseJsonStringWithSchema` throws); here the record still loads
/// (so listing/reading it keeps working) but runs under [`UNPARSEABLE_SANDBOX_FALLBACK`].
fn parse_persisted_sandbox(session_id: &str, raw: &str) -> Option<SandboxConfig> {
    match serde_json::from_str::<Option<SandboxConfig>>(raw) {
        Ok(parsed) => parsed,
        Err(error) => {
            tracing::warn!(
                session_id,
                %error,
                "stored session sandbox is invalid; applying fail-closed read-only policy"
            );
            Some(UNPARSEABLE_SANDBOX_FALLBACK)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn list_thread_journal_events_handles_u64_and_usize_overflow() {
        assert_eq!(clamp_journal_limit(None), -1);
        assert_eq!(clamp_journal_limit(Some(0)), 1);
        assert_eq!(clamp_journal_limit(Some(5)), 5);
        assert!(clamp_journal_limit(Some(usize::MAX)) > 0);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(clamp_journal_limit(Some(usize::MAX)), i64::MAX);
            assert_eq!(clamp_journal_limit(Some((i64::MAX as usize) + 1)), i64::MAX);
        }

        let tmp = tempfile::tempdir().unwrap();
        let sessions_dir = tmp.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let db = SessionDb::open(SessionDbOptions {
            root_dir: tmp.path().join("root"),
            sessions_dir,
            db_path: None,
            busy_timeout_ms: Some(5_000),
        })
        .await
        .unwrap();

        let inputs: Vec<ThreadJournalEventInput> = (1..=2)
            .map(|n| ThreadJournalEventInput {
                thread_id: "thread-1".to_owned(),
                ts: "2026-01-01T00:00:00.000Z".to_owned(),
                event_type: "item/completed".to_owned(),
                turn_id: None,
                item_id: None,
                request_id: None,
                payload: json!({ "n": n }),
            })
            .collect();
        assert_eq!(
            db.append_thread_journal_events(&inputs).await.unwrap(),
            vec![1, 2]
        );

        for after_seq in [i64::MAX as u64, (i64::MAX as u64) + 1, u64::MAX] {
            let events = db
                .list_thread_journal_events("thread-1", after_seq, None)
                .unwrap();
            assert!(
                events.is_empty(),
                "after_seq={after_seq} must not wrap negative and replay history: {events:?}"
            );
        }

        assert_eq!(
            db.list_thread_journal_events("thread-1", 0, Some(1))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            db.list_thread_journal_events("thread-1", 0, Some(usize::MAX))
                .unwrap()
                .len(),
            2
        );

        let snap = db
            .read_thread_journal_replay_snapshot("thread-1", u64::MAX)
            .unwrap();
        assert_eq!(snap.tail_seq, 2);
        assert!(snap.events.is_none());
    }
}
