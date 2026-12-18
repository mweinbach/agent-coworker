# Session Storage Architecture

This document describes the hybrid session/history architecture introduced with the SQLite cutover.

## Canonical Store

- Canonical session/history storage lives in `~/.cowork/sessions.db`.
- Legacy JSON snapshots in `~/.cowork/sessions/*.json` are read only for one-time startup import.
- Backup/checkpoint artifacts remain filesystem-based under `~/.cowork/session-backups`.

## Data Model

Core tables:

- `schema_migrations(version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL)`
- `sessions(...)` metadata row per session (`status`, `message_count`, `last_event_seq`, etc.)
- `session_state(...)` materialized state (`system_prompt`, `messages_json`, `todos_json`, `harness_context_json`)
- `session_events(...)` append-only semantic event log keyed by `(session_id, seq)`
- `session_snapshots(...)` projected UI replay snapshots keyed by `session_id`
- `external_conversation_imports(...)` idempotency and provenance rows for imported Codex, Claude Code, and Cowork conversations
- `tasks(...)` project-scoped task brief and lifecycle rows with optimistic `revision`
- `task_threads(...)` maps coordinator task threads to canonical session ids
- `task_requirements(...)`, `task_work_items(...)`, and `task_work_item_dependencies(...)` hold the live brief and work graph
- `task_work_item_claims(...)` provides transactional single-owner work-item claims across concurrent task threads
- `task_decisions(...)`, `task_artifacts(...)`, `task_blockers(...)`, and `task_activity(...)` hold durable semantic work state
- `task_questions(...)` stores blocking and non-blocking user decisions, structured options, reversible defaults, provisional decision links, answers, supersession, and resolution state
- `task_artifact_versions(...)` stores immutable version lineage, hashes, provenance, and review state; content-addressed bytes live separately under `~/.cowork/artifacts`
- `task_artifact_revisions(...)` owns focused revision work items and task threads, including rollback state
- `task_checkpoints(...)` stores compact coordinator snapshots for resume
- `task_directive_receipts(...)` deduplicates retried model directives by idempotency key
- `thread_metadata(...)` stores pin/archive state plus project membership, unread, and section assignment; project membership is organizational and never changes `sessions.working_directory`
- `thread_sections(...)` stores ordered, case-insensitively unique custom sections per workspace path
- `thread_organization_revision(...)` is a singleton revision bumped with every successful chat-organization mutation

Indexes:

- `sessions(updated_at DESC)`
- `session_events(session_id, seq DESC)`
- `sessions(status, updated_at DESC)`
- `tasks(workspace_path, updated_at DESC)`
- `task_activity(task_id, seq DESC)`
- `task_questions(task_id, status, created_at)`
- `task_questions(task_id, blocking, status)`

SQLite pragmas at init:

- `journal_mode=WAL`
- `synchronous=NORMAL`
- `foreign_keys=ON`
- `busy_timeout`

## Migration

On server startup:

1. Create/upgrade schema migrations.
   - Migration 21 adds durable task questions and their indexes without replaying task transcripts.
2. If legacy import migration is not marked:
   - Scan `~/.cowork/sessions/*.json`.
   - Parse valid legacy snapshots.
   - Upsert `sessions` + `session_state`.
   - Insert synthetic `session_events` row with `event_type=legacy_import_snapshot`.
3. Mark migration complete.

Legacy files are left untouched for rollback visibility.

## Resume Semantics

When connecting with `thread/resume` (`threadId`, optional `afterSeq`):

1. Try warm in-memory binding in `SessionRegistry` (`crates/cowork-server/src/registry.rs`).
2. If missing, load from SQLite (`crates/cowork-storage/src/session_db.rs`) and cold-rehydrate.
3. Replay monotonic `ThreadJournal` events after `afterSeq`, automatically falling back to full `session_snapshots` reads if a journal gap or parse error occurs.
4. Re-emit any pending `requestUserInput` or `requestApproval` prompts.

## Surface Behavior

- Core server (`crates/cowork-server/` + `crates/cowork-storage/`): writes semantic events, monotonic `thread_journal_events`, and snapshot/state updates transactionally to SQLite under `SessionDbWriteCoordinator` cross-process locks.
- Research work: runs through ordinary chat, task, helper-agent, or bundled `workflows/deep-research.ts` execution paths. Active research state is persisted as the same session, task, artifact, and transcript state used by other harness work; the retired dedicated research product no longer owns a service, UI tab, protocol surface, or active `research` row writer.
- The [task coordinator](../crates/cowork-harness/src/tasks/coordinator.rs) persists questions, provisional defaults, checkpoints, and artifact versions. It resumes the primary thread after the last blocking answer. Task threads use ordinary sessions and stay out of the chat list.
- **Settings → Chats** previews selected local conversation exports and maps missing workspace folders before importing. **Settings → Backups** manages opt-in workspace checkpoints. Skill improvement keeps separate restore points for modified skills.
- CLI/TUI/desktop: list/resume/history operations go through JSON-RPC routes (`thread/list`, `thread/resume`, `thread/read`, `thread/hydrate`, etc.).
- Desktop transcript JSONL remains a cache for fast local rendering, not an authority. The web
  renderer keeps each capture-buffer copy until IndexedDB acknowledges its bounded per-batch
  outbox commit or bounded recovery record, with immutable destination binding, a
  one-owner-per-scope lease, a transactionally allocated monotonic per-scope replay sequence,
  persisted retry scheduling, deletion generations, and stable delivery ids. Client request
  accounting includes the complete JSON envelope and reserved header overhead before enqueue, and
  splits multi-event appends without crossing server request limits. The desktop service validates
  thread ids before capacity accounting and first commits accepted web batches to
  `transcript-inbox.sqlite`; JSONL is a recoverable projection produced under the same process-safe
  transaction lock. The user-data directory is mode `0700`, while the inbox database and any
  WAL/SHM sidecars are mode `0600`. Indexed and bounded inbox receipts plus projection delivery ids
  make ambiguous responses safe across service restarts and independent instances. The native Rune
  desktop app appends locally through its native persistence layer instead of the HTTP inbox.
- Imported external conversations are normal persisted sessions. Their `session_snapshots.feed` stores the reconstructed visible replay, while `session_state.messages_json` stores only sanitized model-facing handoff context and `provider_state_json` stays null.
- Desktop thread removal sends `thread/unsubscribe` / `cowork/session/close` only; explicit "Delete session history" sends `cowork/session/delete`.

## Retired Compatibility State

- Legacy databases may still contain a `research` table and its indexes from the retired dedicated Google Deep Research product. They are migration-compatibility state only, not an active architecture surface.
- Fresh databases do not create the retired `research` table or mark its historical migrations 13–15 as applied. Startup preserves existing legacy rows and clears historical migration markers whose table or columns are missing, allowing an older build to apply the corresponding schema upgrades after a downgrade.
- New research-oriented work should be represented as ordinary session/task/workflow execution and artifacts, not new writes to `research(...)` rows or `~/.cowork/research/<id>/` exports.
