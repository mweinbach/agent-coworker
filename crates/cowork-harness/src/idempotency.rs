use std::collections::{HashSet, VecDeque};

use cowork_config::sync::{Mutex, MutexGuard};
use cowork_protocol::{JsonRpcLiteError, TurnAttachmentInputPart, TurnToolsMode, error_codes};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// In-memory cache size per thread. The durable journal (`internal/userMessageAccepted`
/// receipts) stays authoritative: once the cache has evicted anything, a miss is resolved
/// against it before a new turn is admitted (`*_with_journal`).
const MAX_IDEMPOTENCY_ENTRIES: usize = 256;

#[derive(Debug, Clone)]
pub struct AcceptedTurnRecord {
    pub client_message_id: String,
    pub turn_id: String,
    pub payload_fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct IdempotencyCheckOutcome {
    pub turn_id: String,
    pub payload_fingerprint: String,
    pub was_duplicate: bool,
}

#[derive(Default)]
struct LedgerCache {
    /// Least recently used first.
    records: VecDeque<AcceptedTurnRecord>,
    /// Keys evicted from `records` during journal hydration only, preserving first-acceptance
    /// canonicality across >256 hydrated receipts without retaining keys across runtime turns.
    /// Never populated by runtime insertions and released on the first post-hydration lookup or
    /// admission.
    hydration_seen_keys: HashSet<String>,
    /// The cache has dropped at least one accepted receipt, so a miss is not authoritative.
    evicted: bool,
}

impl LedgerCache {
    fn find(&mut self, cid: &str) -> Option<AcceptedTurnRecord> {
        let idx = self
            .records
            .iter()
            .position(|r| r.client_message_id == cid)?;
        let record = self.records.remove(idx)?;
        self.records.push_back(record.clone());
        Some(record)
    }

    fn insert(&mut self, record: AcceptedTurnRecord) -> Option<AcceptedTurnRecord> {
        let mut evicted = None;
        while self.records.len() >= MAX_IDEMPOTENCY_ENTRIES {
            evicted = self.records.pop_front();
            self.evicted = true;
        }
        self.records.push_back(record);
        evicted
    }

    fn clear_hydration_seen(&mut self) {
        if self.hydration_seen_keys.capacity() > 0 {
            self.hydration_seen_keys = HashSet::new();
        }
    }
}

fn parse_journal_payload(payload: &Value) -> Option<AcceptedTurnRecord> {
    let cid = payload
        .get("clientMessageId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let turn_id = payload
        .get("turnId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let fp = payload
        .get("payloadFingerprint")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Some(AcceptedTurnRecord {
        client_message_id: cid.to_owned(),
        turn_id: turn_id.to_owned(),
        payload_fingerprint: fp,
    })
}

#[derive(Default)]
pub struct TurnIdempotencyLedger {
    cache: Mutex<LedgerCache>,
}

impl TurnIdempotencyLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks the cache as possibly missing accepted keys (e.g. journal hydration failed), so
    /// every miss consults the durable journal.
    pub fn mark_incomplete(&self) {
        self.cache.lock().evicted = true;
    }

    pub fn fingerprint_input(text: &str, attachments: &[TurnAttachmentInputPart]) -> String {
        Self::fingerprint_turn_input(text, attachments, None)
    }

    pub fn fingerprint_turn_input(
        text: &str,
        attachments: &[TurnAttachmentInputPart],
        tools: Option<TurnToolsMode>,
    ) -> String {
        Self::fingerprint_turn_input_with_context(text, attachments, tools, None, None)
    }

    /// Computes a turn idempotency fingerprint binding text, attachments, `tools` mode,
    /// `references_key`, and `retry_key`. Produces the exact legacy hash when `tools`,
    /// `references_key`, and `retry_key` are all `None` (or empty).
    pub fn fingerprint_turn_input_with_context(
        text: &str,
        attachments: &[TurnAttachmentInputPart],
        tools: Option<TurnToolsMode>,
        references_key: Option<&str>,
        retry_key: Option<&str>,
    ) -> String {
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        hasher.update([0u8]);
        if let Ok(att_bytes) = serde_json::to_vec(attachments) {
            hasher.update(&att_bytes);
        }
        if let Some(tools_mode) = tools {
            hasher.update([0u8]);
            match tools_mode {
                TurnToolsMode::None => hasher.update(b"tools:none"),
            }
        }
        if let Some(refs) = references_key.filter(|s| !s.is_empty()) {
            hasher.update([0u8]);
            hasher.update(b"refs:");
            hasher.update((refs.len() as u64).to_le_bytes());
            hasher.update(refs.as_bytes());
        }
        if let Some(retry) = retry_key.filter(|s| !s.is_empty()) {
            hasher.update([0u8]);
            hasher.update(b"retry:");
            hasher.update((retry.len() as u64).to_le_bytes());
            hasher.update(retry.as_bytes());
        }
        data_encoding::HEXLOWER.encode(&hasher.finalize())
    }

    pub fn hydrate_from_journal_payload(&self, payload: &Value) {
        let Some(record) = parse_journal_payload(payload) else {
            return;
        };
        let mut guard = self.cache.lock();
        // The first acceptance of a key is canonical even if it was evicted from the LRU.
        if guard
            .hydration_seen_keys
            .contains(&record.client_message_id)
            || guard
                .records
                .iter()
                .any(|r| r.client_message_id == record.client_message_id)
        {
            return;
        }
        if let Some(evicted) = guard.insert(record) {
            guard.hydration_seen_keys.insert(evicted.client_message_id);
        }
    }

    /// Releases the hydration-only deduplication set once journal replay finishes. Also invoked
    /// automatically on the first post-hydration lookup or admission.
    pub fn finish_hydration(&self) {
        self.cache.lock().clear_hydration_seen();
    }

    /// Acquires `self.cache` and, on a cache miss after eviction, loads the key's canonical
    /// durable receipt (`internal/userMessageAccepted`) via `load_receipt` **without** holding the
    /// mutex, then re-acquires and re-checks `records` before inserting so first-acceptance
    /// canonicality is preserved.
    fn lock_and_ensure_cached(
        &self,
        cid: &str,
        load_receipt: impl FnOnce(&str) -> Option<Value>,
    ) -> MutexGuard<'_, LedgerCache> {
        {
            let mut guard = self.cache.lock();
            guard.clear_hydration_seen();
            if !guard.evicted || guard.records.iter().any(|r| r.client_message_id == cid) {
                return guard;
            }
        }
        let loaded = load_receipt(cid).and_then(|payload| parse_journal_payload(&payload));
        let mut guard = self.cache.lock();
        guard.clear_hydration_seen();
        if let Some(record) = loaded
            && !guard
                .records
                .iter()
                .any(|r| r.client_message_id == record.client_message_id)
        {
            guard.insert(record);
        }
        guard
    }

    fn classify(
        existing: AcceptedTurnRecord,
        cid: &str,
        fp: String,
    ) -> Result<IdempotencyCheckOutcome, JsonRpcLiteError> {
        if existing.payload_fingerprint == fp || existing.payload_fingerprint.is_empty() {
            return Ok(IdempotencyCheckOutcome {
                turn_id: existing.turn_id,
                payload_fingerprint: fp,
                was_duplicate: true,
            });
        }
        Err(JsonRpcLiteError::new(
            error_codes::INVALID_REQUEST,
            format!(
                "clientMessageId '{cid}' was already used with a different turn payload on this thread."
            ),
        ))
    }

    pub fn build_journal_payload(
        client_message_id: &str,
        turn_id: &str,
        payload_fingerprint: &str,
    ) -> Value {
        json!({
            "clientMessageId": client_message_id,
            "turnId": turn_id,
            "payloadFingerprint": payload_fingerprint,
        })
    }

    /// Looks up an existing turn receipt, consulting `load_receipt` (the durable journal) when the
    /// key is not cached and the cache can no longer prove it was never accepted.
    pub fn lookup_existing_with_journal(
        &self,
        client_message_id: &str,
        text: &str,
        attachments: &[TurnAttachmentInputPart],
        load_receipt: impl FnOnce(&str) -> Option<Value>,
    ) -> Result<Option<IdempotencyCheckOutcome>, JsonRpcLiteError> {
        self.lookup_existing_turn_with_journal(
            client_message_id,
            text,
            attachments,
            None,
            load_receipt,
        )
    }

    /// Like [`Self::lookup_existing_with_journal`], also binding the per-turn `tools` mode into
    /// the idempotency fingerprint.
    pub fn lookup_existing_turn_with_journal(
        &self,
        client_message_id: &str,
        text: &str,
        attachments: &[TurnAttachmentInputPart],
        tools: Option<TurnToolsMode>,
        load_receipt: impl FnOnce(&str) -> Option<Value>,
    ) -> Result<Option<IdempotencyCheckOutcome>, JsonRpcLiteError> {
        self.lookup_existing_turn_with_journal_and_context(
            client_message_id,
            text,
            attachments,
            tools,
            None,
            None,
            load_receipt,
        )
    }

    /// Like [`Self::lookup_existing_turn_with_journal`], also binding optional `references_key`
    /// and `retry_key` into the idempotency fingerprint.
    #[allow(clippy::too_many_arguments)]
    pub fn lookup_existing_turn_with_journal_and_context(
        &self,
        client_message_id: &str,
        text: &str,
        attachments: &[TurnAttachmentInputPart],
        tools: Option<TurnToolsMode>,
        references_key: Option<&str>,
        retry_key: Option<&str>,
        load_receipt: impl FnOnce(&str) -> Option<Value>,
    ) -> Result<Option<IdempotencyCheckOutcome>, JsonRpcLiteError> {
        let cid = client_message_id.trim();
        if cid.is_empty() {
            return Ok(None);
        }
        let fp = Self::fingerprint_turn_input_with_context(
            text,
            attachments,
            tools,
            references_key,
            retry_key,
        );
        let mut guard = self.lock_and_ensure_cached(cid, load_receipt);
        let existing = guard.find(cid);
        drop(guard);
        existing
            .map(|existing| Self::classify(existing, cid, fp))
            .transpose()
    }

    pub fn check_or_record(
        &self,
        client_message_id: &str,
        proposed_turn_id: &str,
        text: &str,
        attachments: &[TurnAttachmentInputPart],
    ) -> Result<IdempotencyCheckOutcome, JsonRpcLiteError> {
        self.check_or_record_turn_with_journal(
            client_message_id,
            proposed_turn_id,
            text,
            attachments,
            None,
            |_| None,
        )
    }

    /// Like [`Self::check_or_record`], consulting `load_receipt` (the durable journal) on a
    /// non-authoritative cache miss so an evicted key replays its original turn instead of
    /// admitting a new one.
    pub fn check_or_record_with_journal(
        &self,
        client_message_id: &str,
        proposed_turn_id: &str,
        text: &str,
        attachments: &[TurnAttachmentInputPart],
        load_receipt: impl FnOnce(&str) -> Option<Value>,
    ) -> Result<IdempotencyCheckOutcome, JsonRpcLiteError> {
        self.check_or_record_turn_with_journal(
            client_message_id,
            proposed_turn_id,
            text,
            attachments,
            None,
            load_receipt,
        )
    }

    /// Like [`Self::check_or_record_with_journal`], also binding the per-turn `tools` mode into
    /// the idempotency fingerprint.
    pub fn check_or_record_turn_with_journal(
        &self,
        client_message_id: &str,
        proposed_turn_id: &str,
        text: &str,
        attachments: &[TurnAttachmentInputPart],
        tools: Option<TurnToolsMode>,
        load_receipt: impl FnOnce(&str) -> Option<Value>,
    ) -> Result<IdempotencyCheckOutcome, JsonRpcLiteError> {
        self.check_or_record_turn_with_journal_and_context(
            client_message_id,
            proposed_turn_id,
            text,
            attachments,
            tools,
            None,
            None,
            load_receipt,
        )
    }

    /// Like [`Self::check_or_record_turn_with_journal`], also binding optional `references_key`
    /// and `retry_key` into the idempotency fingerprint. Releases the cache mutex while invoking
    /// `load_receipt` and re-checks the cache before inserting.
    #[allow(clippy::too_many_arguments)]
    pub fn check_or_record_turn_with_journal_and_context(
        &self,
        client_message_id: &str,
        proposed_turn_id: &str,
        text: &str,
        attachments: &[TurnAttachmentInputPart],
        tools: Option<TurnToolsMode>,
        references_key: Option<&str>,
        retry_key: Option<&str>,
        load_receipt: impl FnOnce(&str) -> Option<Value>,
    ) -> Result<IdempotencyCheckOutcome, JsonRpcLiteError> {
        let cid = client_message_id.trim();
        let fp = Self::fingerprint_turn_input_with_context(
            text,
            attachments,
            tools,
            references_key,
            retry_key,
        );
        if cid.is_empty() {
            return Ok(IdempotencyCheckOutcome {
                turn_id: proposed_turn_id.to_owned(),
                payload_fingerprint: fp,
                was_duplicate: false,
            });
        }
        let mut guard = self.lock_and_ensure_cached(cid, load_receipt);
        if let Some(existing) = guard.find(cid) {
            return Self::classify(existing, cid, fp);
        }
        guard.insert(AcceptedTurnRecord {
            client_message_id: cid.to_owned(),
            turn_id: proposed_turn_id.to_owned(),
            payload_fingerprint: fp.clone(),
        });
        Ok(IdempotencyCheckOutcome {
            turn_id: proposed_turn_id.to_owned(),
            payload_fingerprint: fp,
            was_duplicate: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_turn_input_preserves_legacy_hash_when_tools_none_and_binds_tools_mode() {
        let legacy = TurnIdempotencyLedger::fingerprint_input("hello world", &[]);
        let default_mode = TurnIdempotencyLedger::fingerprint_turn_input("hello world", &[], None);
        let tools_disabled = TurnIdempotencyLedger::fingerprint_turn_input(
            "hello world",
            &[],
            Some(TurnToolsMode::None),
        );
        assert_eq!(default_mode, legacy);
        assert_ne!(tools_disabled, legacy);
    }

    #[test]
    fn runtime_insertions_do_not_grow_hydration_seen_keys_and_post_hydration_clears_it() {
        let ledger = TurnIdempotencyLedger::new();
        for i in 0..(MAX_IDEMPOTENCY_ENTRIES + 40) {
            ledger
                .check_or_record(&format!("rt-{i}"), &format!("turn-{i}"), "hi", &[])
                .unwrap();
        }
        {
            let guard = ledger.cache.lock();
            assert_eq!(guard.records.len(), MAX_IDEMPOTENCY_ENTRIES);
            assert!(guard.hydration_seen_keys.is_empty());
            assert_eq!(guard.hydration_seen_keys.capacity(), 0);
        }

        let hydrated = TurnIdempotencyLedger::new();
        let fp = TurnIdempotencyLedger::fingerprint_input("first", &[]);
        hydrated.hydrate_from_journal_payload(&TurnIdempotencyLedger::build_journal_payload(
            "h-0",
            "turn-first",
            &fp,
        ));
        for i in 1..=(MAX_IDEMPOTENCY_ENTRIES + 5) {
            hydrated.hydrate_from_journal_payload(&TurnIdempotencyLedger::build_journal_payload(
                &format!("h-{i}"),
                &format!("turn-{i}"),
                "fp",
            ));
        }
        assert!(hydrated.cache.lock().hydration_seen_keys.contains("h-0"));
        // Duplicate of evicted key during hydration is ignored.
        hydrated.hydrate_from_journal_payload(&TurnIdempotencyLedger::build_journal_payload(
            "h-0", "turn-dup", &fp,
        ));
        assert!(
            !hydrated
                .cache
                .lock()
                .records
                .iter()
                .any(|r| r.client_message_id == "h-0")
        );

        let canonical = TurnIdempotencyLedger::build_journal_payload("h-0", "turn-first", &fp);
        let outcome = hydrated
            .lookup_existing_with_journal("h-0", "first", &[], |_| Some(canonical.clone()))
            .unwrap()
            .expect("evicted key restored from journal");
        assert_eq!(outcome.turn_id, "turn-first");
        let guard = hydrated.cache.lock();
        assert!(guard.hydration_seen_keys.is_empty());
        assert_eq!(guard.hydration_seen_keys.capacity(), 0);
    }

    #[test]
    fn load_receipt_runs_without_holding_cache_lock_and_preserves_concurrent_insert() {
        let ledger = TurnIdempotencyLedger::new();
        ledger.mark_incomplete();
        let fp = TurnIdempotencyLedger::fingerprint_input("payload", &[]);
        let stale_journal = TurnIdempotencyLedger::build_journal_payload("cid-race", "turn-2", &fp);

        let mut unlocked_during_lookup = false;
        let outcome = ledger
            .check_or_record_with_journal("cid-race", "turn-proposed", "payload", &[], |_| {
                unlocked_during_lookup = ledger.cache.try_lock().is_some();
                // Simulate another thread recording canonical `turn-1` while we were unlocked.
                ledger.cache.lock().insert(AcceptedTurnRecord {
                    client_message_id: "cid-race".to_owned(),
                    turn_id: "turn-1".to_owned(),
                    payload_fingerprint: fp.clone(),
                });
                Some(stale_journal.clone())
            })
            .unwrap();
        assert!(unlocked_during_lookup);
        assert!(outcome.was_duplicate);
        assert_eq!(outcome.turn_id, "turn-1");
    }
}
