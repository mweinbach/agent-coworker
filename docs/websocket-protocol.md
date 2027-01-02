# WebSocket Protocol Reference

Canonical JSON-RPC protocol contract for `agent-coworker` WebSocket clients.

Cowork supports one live WebSocket protocol on `/ws`: JSON-RPC-lite. The canonical subprotocol is `cowork.jsonrpc.v1`; clients may also omit the subprotocol and still speak JSON-RPC-lite on the socket. Existing persisted desktop workspaces are normalized to `jsonrpc` on load.

## Connection

- URL: `ws://127.0.0.1:{port}/ws`
- Current protocol version: `7.56`
- WebSocket protocol mode: `jsonrpc`

Every client sends the access token of the server on `/ws`, `/rpc`, and `/cowork/*`, also on loopback
(`127.0.0.1`, `localhost`, or `::1`), because every program and account on a computer can reach a
loopback port. `cowork-server` creates a random token each time it starts and reports it once, as
`browserAccessToken` in the `server_listening` event, or as printed text without `--json`.
`COWORK_BROWSER_ACCESS_TOKEN` sets it instead. The desktop app and the CLI start their own server and
pass the token on by themselves, so nobody has to enter it. Send the token to `/ws` as
`?coworkBrowserToken=<token>`; send it to `/rpc` and `/cowork/*` HTTP routes as `X-Cowork-Browser-Token`.
A request without it gets HTTP `401`. Phones and other computers don't use this token: they pair
through the [mobile gateway](./quic-pairing.md).

### Desktop loopback HTTP JSON-RPC (`POST /rpc`)

Native desktop clients that cannot speak WebSocket (for example the Native SDK TypeScript core,
which only has buffered HTTP effects) use the same JSON-RPC-lite schema over the main sidecar:

- `POST /rpc` accepts one JSON-RPC-lite request, notification, or client response per body.
  HTTP callers may include `"jsonrpc": "2.0"`. Malformed JSON and invalid envelopes return HTTP `400`.
- Sticky connection state is keyed by the required `X-Cowork-Client-Id` header (handshake and
  pending requests survive across POSTs for that id).
- Notifications and client responses return HTTP `202` with an empty body. Requests return
  HTTP `200` with the JSON-RPC result or method error.
- `/rpc` rejects non-loopback remotes even when a browser token is present.
- `initialize.result.transport` reports `{ "type": "http", "protocolMode": "jsonrpc" }`.

`GET /events` SSE for this loopback path is not implemented yet; live notifications and
server-initiated requests still require WebSocket `/ws` or the mobile H3 `/events` stream.

### Web transcript batch delivery

The browser desktop compatibility cache appends transcript events through
`POST /cowork/desktop/transcript/batch`. Authenticated clients must send
`X-Cowork-Browser-Token` on every request. Retry-safe clients send the same stable batch id in both
the `Idempotency-Key` header and this JSON body:

```json
{
  "batchId": "transcript-550e8400-e29b-41d4-a716-446655440000",
  "events": [
    {
      "ts": "2026-07-09T20:00:00.000Z",
      "threadId": "thread-123",
      "direction": "server",
      "payload": { "type": "agent_message", "text": "Hello" },
      "generation": 0
    }
  ]
}
```

The server accepts at most 100 events, 256 KiB of serialized event data, and 272 KiB for the full
JSON request body per batch; oversized bodies return `413`. It transactionally commits the batch
id, digest, unique delivery ids, and captured transcript generation to a process-safe SQLite inbox
before updating JSONL. JSONL is only a compatibility projection. Replaying an acknowledged or
ambiguously completed batch with the same id and identical events returns `204` without duplicate
lines, including when another service instance handles the replay. Reusing an id with different
event data returns `409`. Dedupe receipts are indexed and bounded to 10,000 batches or 30 days;
delivery ids in retained JSONL projections continue to suppress identical older replays. The legacy
array-only body remains accepted for older clients but receives only a server-generated idempotency
key.

The web client keeps its capture-buffer copy until the transactional IndexedDB enqueue resolves.
Only a durable commit or an acknowledged bounded recovery record releases that copy; generation
read or persistence errors therefore cannot silently drop the event. Every outbox record binds the
full collision-safe `(server URL, workspace path)` scope and immutable destination URL. A renewable
IndexedDB lease permits one sender per scope; other tabs may enqueue but cannot acknowledge or
erase the owner's batch. Replacing or closing a sender cancels its scheduler and active request,
releases only its lease, and leaves every unacknowledged record available to the next owner. Each
accepted scope enqueue transaction also reserves the next persisted monotonic sequence. That
sequence, not capture timestamp or random batch id, defines replay order across equal timestamps,
tabs, refreshes, and process restarts.

The outbox is bounded to 512 batches, 4,096 events, 4 MiB total, 100 events and 256 KiB of serialized
event data per request, and 272 KiB for the complete request body. Client accounting includes the
batch-id envelope and a 16 KiB envelope/header reserve before enqueue. Multi-event appends split in
capture order before either server limit is crossed; one event that cannot fit is rejected without
network delivery. Capacity, generation, or quota failures receive unique recovery ids and visible
Retry/Discard guidance instead of silently deduplicating or evicting failures. Rejected payload
fallback is separately bounded to 32 records, 256 events, and 1 MiB and expires after five minutes;
failure notifications carry metadata, not transcript payloads. Retry attempts, blocked state, and
`nextAttemptAt` are persisted. Storage and lease exceptions are reported and rescheduled rather
than leaving the queue dormant. Transient network, timeout, `408`, `425`, `429`, and `5xx` failures
retry in order with bounded backoff; a valid `Retry-After` delta or HTTP date sets the minimum
delay. Permanent and retry-exhausted heads block later delivery until the user chooses Retry or
Discard. Every selected IndexedDB head is revalidated, and malformed records are quarantined and
reported even when another tab inserts them after an earlier scan. A `404` marks the endpoint
capability absent, clears that scope, and suppresses capture for 60 seconds before probing again, so
older servers do not accumulate failures while upgrades can recover.

`pagehide`/`beforeunload` first waits for already-started capture transactions, then performs one
best-effort authenticated `keepalive` send for the ordered head. Retained data is rehydrated with
the same idempotency key after refresh. `DELETE /cowork/desktop/transcript?threadId=<id>&generation=N`
persists generation `N` as a deletion tombstone. The browser increments the same generation and
transactionally cancels matching outbox batches before sending DELETE; stale in-flight or replayed
events carry the older generation and are acknowledged without projection, so they cannot
resurrect a deleted transcript.

## Mobile direct HTTP/3 transport

Cowork Mobile uses the same JSON-RPC schema through a direct local HTTPS/HTTP/3 listener
started by the desktop sidecar. Pairing details are in
[`docs/quic-pairing.md`](./quic-pairing.md).

- `POST /pair` accepts a scanned `cowork-pair://` ticket, nonce, and mobile identity,
  validates the full advertised endpoint material, then returns a bearer session token.
- `POST /rpc` accepts one JSON-RPC-lite request/notification/response per body and returns
  the JSON-RPC response payload.
- `GET /events` streams JSON-RPC-lite notifications and server requests as Server-Sent Events.

`/rpc` and `/events` require both `Authorization: Bearer <sessionToken>` and the paired
`x-cowork-mobile-device-id` header. The H3 listener keeps one trusted-device record per mobile
device id, and desktop-side per-device permissions gate JSON-RPC methods such as turns, provider
auth, MCP auth, backups, workspace settings, and server-request responses. Reading thread history
(`thread/list`, `thread/read`, `thread/hydrate`, and `thread/resume`, which streams a thread's live
content) requires the `conversations` permission; only `thread/unsubscribe` (subscription teardown)
stays always-allowed. Thread mutations (`thread/pinned/set` and `thread/archived/set`) require both
the `turns` and `conversations` permissions because they expose and change persisted thread state. `thread/fork` requires both `turns`
and `conversations`: it creates persisted state and copies the source conversation history.
Newly paired devices
default to no `conversations` access until it is granted; devices paired before this permission
existed are grandfathered to preserve their prior read access.
Task reads (`task/list`, `task/read`, `task/artifact/version/compare`, and
`task/artifact/version/preview`) also require `conversations`. Task mutations, lifecycle operations,
task thread creation, direct task creation, and artifact writes require both `conversations` and
`turns`. `task/artifact/read` also requires both `conversations` and `turns` because active legacy
artifact reads can lazily materialize the immutable baseline. Sub-agent execution
(`cowork/session/agent/spawn`, `cowork/session/agent/input/send`, `cowork/session/agent/resume`,
and `cowork/session/agent/close`) requires both `conversations` and `turns`, because child agents run
model turns with workspace tools; `cowork/session/agent/list`, `cowork/session/agent/inspect`, and
`cowork/session/agent/wait` require `conversations`. The MCP config surface
(`cowork/mcp/servers/read`, `cowork/mcp/server/upsert`,
`cowork/mcp/server/delete`, and `cowork/mcp/server/setEnabled`) requires the workspace-settings
permission, because reads can expose configured transport env/headers. Anything that can connect to
a configured server also requires `turns`, because connecting starts a stdio server's configured
command (an unsandboxed, unapproved local subprocess): `cowork/mcp/server/validate` requires
`workspaceSettings` and `turns`, and `cowork/mcp/server/auth/setApiKey` and
`cowork/mcp/server/auth/callback` require `mcpAuth`, `workspaceSettings`, and `turns` (successful
credential saves may validate the server). `cowork/mcp/server/auth/authorize` requires only the
MCP-auth permission; any other `cowork/mcp/*` method fails closed to the strictest set. Paired
devices may only edit workspace-scoped MCP servers, whatever their permissions: `upsert`/`delete`
with `source: "user"` (or any source other than omitted/`"workspace"`) and `setEnabled` targeting
the user layer (`source: "user"`, or `source: "plugin"` without `pluginScope: "workspace"`) are
refused before dispatch with a JSON-RPC `-32600` error whose `data.reason` is
`userMcpConfigReadOnly`. Because user-scoped plugins bundle MCP servers into that same layer,
`cowork/plugins/install` and `cowork/import/plugin` require `targetScope: "workspace"`, and
`cowork/plugins/update`, `cowork/plugins/enable`, `cowork/plugins/disable`, and
`cowork/plugins/delete` require `scope: "workspace"` (an omitted scope can match a user plugin, so
it is refused too); anything else gets the same `-32600` error with `data.reason`
`userPluginConfigReadOnly`. Plugin and MCP configuration mutations also require an authorized workspace directory.
Before dispatch, the server checks each destination for links and for overlap with user-level
plugin, config, or credential directories. User-layer servers start in every workspace and skip the
`trustWorkspaceMcp` gate, so changing them stays a desktop-only action. A user-scoped (`global`)
skill is loaded as instructions into every workspace's turns, so `cowork/skills/install` and
`cowork/skills/installation/copy` require `targetScope: "project"` and `cowork/import/skill`
requires `targetScope: "workspace"`; anything else is refused with `data.reason`
`userSkillConfigReadOnly`. Enabling, disabling, deleting, or updating an installed skill is not
refused. User (`global`) agent profiles and user-scoped memory reach every workspace too, so
`cowork/agentProfiles/upsert` requires `profile.scope: "workspace"`, `cowork/agentProfiles/delete`
requires `scope: "workspace"`, and `cowork/agentProfiles/copy` requires `copy.targetScope:
"workspace"` (otherwise `data.reason` `userAgentProfileConfigReadOnly`), and `cowork/memory/upsert`
and `cowork/memory/delete` require `scope: "workspace"` (otherwise `data.reason`
`userMemoryReadOnly`). Workspace-scoped skill, agent profile (including
`cowork/agentProfiles/workspaceAvailability/set`), and memory writes need an authorized workspace
directory whose destination is not, and does not lead into, the user skills (`~/.cowork/skills`,
`~/.agents/skills`), agent profiles, or memory database, so they are refused when the workspace is
the home directory itself. User-layer locations are resolved from the server's Cowork home and,
when `COWORK_HOME_OVERRIDE` or `HOME` names a different home, from that one too. The `turns` requirement and the user-layer
refusals are deliberately stricter than the TypeScript server, which gated the whole
`cowork/mcp/*` and plugin surfaces on `workspaceSettings` alone. The `cowork/memory/*` surface (including the
`cowork/memory/list` and `cowork/memory/advanced/*` reads) likewise requires the
workspace-settings permission, because memory holds long-lived private user/project content.
`cowork/skills/improvement/*` likewise requires workspace-settings access because it reads skill
usage state, runs local skill-file edits, and can restore skill backups.
Routes that start a local process or run a model job also require `turns`:
`cowork/skills/improvement/run`, `cowork/skills/improvement/restore`,
`cowork/provider/lmstudio/local/start` (starts the local LM Studio server),
`cowork/provider/codexAppServer/update` (closes pooled Codex app-server processes and re-checks the system CLI or override; rejects managed downloads), and
`cowork/provider/runtime/update` (installs/replaces a Cowork-managed provider runtime binary) require
`workspaceSettings` and `turns`; `cowork/memory/advanced/generate` and
`cowork/memory/advanced/folder/generate` (which also read the source thread's conversation)
require `workspaceSettings`, `conversations`, and `turns`. Persisted session state is gated like threads:
`cowork/session/harnessContext/get` requires `conversations`, and `cowork/session/delete`,
`cowork/session/title/set`, and `cowork/session/harnessContext/set` require `conversations` and
`turns`. External conversation import reads transcripts outside the workspace, so
`cowork/conversationImport/sources/list`, `cowork/conversationImport/preview`, and
`cowork/conversationImport/workspaceMappings/validate` require `workspaceSettings` and
`conversations`; `cowork/conversationImport/import` (and any other `cowork/conversationImport/*`
method) requires `workspaceSettings`, `conversations`, and `turns`, and the import itself is then
refused with `data.reason` `conversationImportDesktopOnly`, because it persists root threads and
can register arbitrary existing host directories as workspaces. These grants are deliberately
stricter than the TypeScript server, which always allowed `cowork/session/harnessContext/get` and
gated the rest on `workspaceSettings` alone.
`cowork/plugins/install/preview` and `cowork/skills/install/preview` also require the
workspace-settings permission, because they materialize an attacker-selectable local or GitHub
source (only the passive plugin/skill catalog/list/detail reads stay always-allowed). The workspace
document surfaces `cowork/workspace/document/*` (which read and atomically mutate Canvas files
under the server-owned workspace root), `cowork/workspace/office/*` (which read and edit DOCX and PPTX files in authorized workspaces), `cowork/workspace/presentation/preview` (which renders an
exported PowerPoint deck under that workspace root), and `cowork/workspace/spreadsheet/*` (which read bounded CSV/XLSX content from a
caller-selected `cwd` that is not confined to the active workspace) require the workspace-settings
permission. `cowork/session/state/read` (workspace/session config, provider options,
userName/userProfile) also requires the workspace-settings permission, and
`cowork/workspace/bootstrap` requires both the workspace-settings and conversations permissions
because it returns that control state plus thread summaries. None of these are always-allowed
defaults.

The JSON-RPC handshake (`initialize`, then `initialized`) is still required before calling
`thread/*`, `turn/*`, or `cowork/*`.

## Protocol negotiation

Cowork negotiates JSON-RPC only. When multiple subprotocols are offered, the server selects `cowork.jsonrpc.v1` if present and rejects any unsupported subprotocol list that does not include it. The `?protocol=` query parameter and server-side protocol default override have been removed.

### Supported WebSocket subprotocol

- `cowork.jsonrpc.v1`

### Example: implicit JSON-RPC mode

```ts
const ws = new WebSocket(`ws://127.0.0.1:7337/ws?coworkBrowserToken=${token}`);
```

### Example: JSON-RPC subprotocol

```ts
const ws = new WebSocket(
  `ws://127.0.0.1:7337/ws?coworkBrowserToken=${token}`,
  "cowork.jsonrpc.v1",
);
```

## JSON-RPC-lite overview

The JSON-RPC mode follows the Codex-style wire shape:

- request: `{ "id": 1, "method": "thread/start", "params": { ... } }`
- response: `{ "id": 1, "result": { ... } }`
- error: `{ "id": 1, "error": { "code": -32601, "message": "..." } }`
- notification: `{ "method": "turn/started", "params": { ... } }`
- server request: `{ "id": "req-123", "method": "item/commandExecution/requestApproval", "params": { ... } }`

`"jsonrpc": "2.0"` is intentionally omitted on the wire. Each WebSocket text frame carries exactly one JSON-RPC-lite message.

### JSON-RPC handshake

JSON-RPC connections do **not** receive an immediate `server_hello`.

Clients must:

1. send `initialize`
2. wait for the `initialize` result
3. send the `initialized` notification
4. only then call `thread/*`, `turn/*`, or `cowork/*` methods

Any request before the handshake completes is rejected with a JSON-RPC error:

```json
{ "id": 1, "error": { "code": -32002, "message": "Not initialized" } }
```

### JSON-RPC capabilities

`initialize.params.capabilities` currently supports:

- `experimentalApi: boolean` (reserved compatibility field; server currently returns `true` regardless of this input)
- `toolRetryLineage: boolean` (opt in to exact tool retry requests and `retryOf` fields; the server echoes this capability only when the client requested it)
- `optOutNotificationMethods: string[]`

Clients that do not request `toolRetryLineage` receive the legacy strict response shape: the
capability, retry metadata, and semantic retry-turn messages are omitted from notifications, thread
reads, and hydration snapshots. New clients should retry `initialize` once without
`toolRetryLineage` when an older strict server rejects that capability with `-32602`; exact retry UI
must remain disabled after that fallback.

### Core JSON-RPC methods currently available

- `thread/start`
- `thread/resume`
- `thread/list`
- `thread/read`
- `thread/unsubscribe`
- `thread/hydrate`
- `thread/fork`
- `thread/pinned/set`
- `thread/archived/set`
- `thread/project/set`
- `thread/unread/set`
- `thread/section/set`
- `thread/section/upsert`
- `thread/section/delete`
- `workspace/list`
- `workspace/switch`
- `turn/start`
- `turn/steer`
- `turn/interrupt`
- `command/list`
- `command/execute`
- `task/create`
- `task/list`
- `task/read`
- `task/questions/resolve`
- `task/artifact/read`
- `task/artifact/version/compare`
- `task/artifact/version/preview`
- `task/artifact/revision/start`
- `cowork/workspace/bootstrap`
- `cowork/workspace/document/open`
- `cowork/workspace/document/revision`
- `cowork/workspace/document/save`
- `cowork/workspace/document/saveAs`
- `cowork/workspace/document/close`
- `cowork/workspace/spreadsheet/workbook`
- `cowork/workspace/spreadsheet/version`
- `cowork/workspace/spreadsheet/patch`
- `cowork/workspace/office/open`
- `cowork/workspace/office/save`
- `cowork/workspace/presentation/preview`

`thread/start` accepts optional `clientThreadId`. Clients that create local draft threads should pass a stable draft id so reconnect retries return the already-created live thread instead of creating a duplicate. `turn/start` and `turn/steer` also accept an optional `clientMessageId` string so JSON-RPC clients can correlate optimistic user UI state with the projected user message items. For `turn/start`, the key is idempotent within a thread: retrying the exact request returns the original turn with `replayed: true` on the `turn/start` result (never on the `turn/started` notification), including after a WebSocket reconnect or server restart, instead of appending another user message or starting another model run. The server retains the accepted key and payload fingerprint for the full retained thread journal horizon; reusing a key with different text, attachments, references, or `tools` mode is rejected.

A successful `turn/start` result acknowledges admission of that request's message, not completion of the full model turn. Concurrent requests receive independent admission results; a busy or rejected send cannot borrow another request's turn ID. This also applies when `clientMessageId` is omitted.

For `turn/steer`, `clientMessageId` is an idempotency key for the active thread session. Retrying the exact turn id, text, attachments, input parts, and references replays `{ turnId, steerRequestId, replayed: true }` without admitting a second steer; changing that payload rejects the reused key. The first accepted result is `{ turnId, steerRequestId }`. `steerRequestId` remains stable through the accepted notification, projected user-message materialization, and any later projected dropped-steer error. If an accepted queued steer is dropped before materialization, the server releases its provisional claim so the client can retry the exact draft. Clients must retain the same key and payload until the steer materializes or reports a correlated error.

A client can receive the steer's `userMessage` while the turn is still running. Codex forwards eligible steers as soon as its native turn is available and projects the message after native acknowledgement. A steer can redirect a streaming API answer within the same turn when another step is available. Active tools, required provider continuations, and SDK-managed loops finish before queued input is applied. Clear the pending indicator on the correlated user item or error, even if it arrives before the RPC response.

`turn/interrupt` accepts `{ threadId, turnId?, includeSubagents? }`. Pass the `turnId` the user
is stopping: when the thread has already moved on to another turn, including one still being set up,
the request is ignored, subagents included, and returns `{ interrupted: false }`. Without `turnId`
it applies to whichever turn is running. Servers that predate the field reject it as an unknown
parameter. Omitting
`includeSubagents`, or explicitly passing `false`, cancels only the thread's own active turn.
Passing `includeSubagents: true` also cancels its running descendant agents, including when the
parent thread is already idle. Clients must forward the user's explicit cancellation choice instead
of silently interrupting only the parent. The result includes `{ interrupted: boolean }`, indicating
whether the parent thread had an active turn immediately before cancellation. An idle or already
completed parent returns `{ interrupted: false }` even when descendant cancellation was requested;
clients must immediately clear stale parent stopping indicators instead of waiting for a terminal
event that cannot arrive. Running parents return `{ interrupted: true }`, and clients should await
their authoritative `turn/completed` notification. Older servers may return `{}`; clients should
preserve their existing event-driven behavior when `interrupted` is absent.

A turn that uses up its step budget (`maxSteps`) still completes with `status: "completed"`, after an
`error` item (`code: "validation_failed"`, `source: "session"`) saying it stopped at the limit and may
be unfinished.

An accepted user message is saved to the thread's model history before the turn runs, so a later
turn has it even when the provider cannot be started or the server dies. A turn that fails before it
reaches the provider still emits `turn/started` and its `userMessage` item. A server that is stopping
interrupts running turns, waits up to 2.5 seconds for them to save their work, and rejects new ones
with `-32600`. On startup the server closes turns whose process died with
`turn/completed` `status: "interrupted"`; turns run by another live process are left alone.

After negotiating `toolRetryLineage`, `turn/start` also accepts
`retry: { "toolItemIds": string[] }` with 1–16 exact failed projected tool item IDs. The server
resolves each ID against the current bounded session snapshot, requires the target to remain failed
or denied, and uses its persisted SHA-256 digest and canonical byte count. The digest is derived from
the complete raw tool name and arguments before normalization; raw arguments are never persisted in
retry metadata. A replacement invocation receives `retryOf` only when both digest fields exactly
match one targeted occurrence.
Same-name calls with different arguments, unrelated tools, and turns without structured retry
metadata do not recover a failure. Projected tool IDs are scoped by turn, provider call key, and
occurrence, so provider call-ID reuse across turns cannot create lineage collisions.

Confirmed lineage is additive: both the failed tool item and its replacement remain in
`item/started`, `item/completed`, `thread/read`, and `thread/hydrate` data. The replacement tool has
`retryOf: "<failed projected item id>"`. Completed lineage survives snapshot persistence and server
restart through a bounded, versioned message-annotation sidecar that older strict snapshot parsers
already tolerate. Failed retry attempts remain in the same explicit chain and remain retryable; only
a successful exact descendant recovers the chain. Snapshots remain bounded by the existing
session-feed limit.

`turn/start` also accepts optional `tools: "none"` to disable all tool exposure and execution for that single turn only, including built-in tools, MCP tools, deferred tool-search and code-mode meta-tools, and provider-native tools. Any hallucinated tool call emitted by the model during that turn is refused without side effects, while subsequent turns on the same thread retain normal tool availability. Combining `tools: "none"` with `retry` is rejected with `-32602`.

`thread/fork` takes `{ threadId, environment?, title?, prompt?, model?, thinking? }` and returns `{ sourceThreadId, thread, forked, queued, environment }`. The optional environment is `{ type: "local" }` or `{ type: "worktree", ref?, branchName?, startingState? }`; managed worktrees are created under `~/.cowork/worktrees` from `HEAD` unless a safe explicit ref is supplied. `prompt`, when present, is queued as the first follow-up turn in the forked thread. `thread/pinned/set` takes `{ threadId, pinned }` and returns `{ thread }` with `pinned` / `pinnedAt` metadata. `thread/archived/set` takes `{ threadId, archived }` and returns `{ thread }` with `archived` / `archivedAt` metadata. These flags are persisted server-side and mirrored into desktop state when available.

`thread/project/set` takes `{ threadId, projectId }` and returns `{ thread, previousProjectId }`. It changes sidebar project membership only: the chat keeps its execution `cwd`, sandbox, upload, memory, MCP, and tool authority. Moving a chat back to its cwd project clears the stored override. `thread/unread/set` takes `{ threadId, unread }` and persists the manual unread marker; opening a chat clears it without touching transient background-turn unread state. `thread/section/upsert` takes `{ cwd?, projectId, sectionId, name, position? }`, `thread/section/set` takes `{ threadId, sectionId }` (explicit `null` clears it), and `thread/section/delete` takes `{ cwd?, projectId, sectionId }`. Section IDs are client-generated safe strings, names are unique per project, and deleting a section clears its chat assignments.

`thread/list` accepts an optional `projectId` alongside `cwd`. When supplied, the server lists chats whose effective project membership matches that project, even when their execution cwd differs, and returns `{ threads, total, projectId, sections }`. `cowork/workspace/bootstrap` accepts the same optional `projectId` and returns its project's `sections` alongside `threads` and `state`. Thread projections add optional `projectId`, optional `sectionId`, and boolean `unread`.

`command/list` takes `{ threadId }` and returns the server-resolved slash command catalog, including enabled skills. `command/execute` takes `{ threadId, name, arguments?, clientMessageId? }`, expands the command or skill in the harness, and starts a normal projected turn. Clients should send `/task ...` through `command/execute` with `name: "task"` rather than treating it as ordinary message text.

#### File attachments in `turn/start` and `turn/steer`

The `input` array accepts three part types:

- `{ "type": "text", "text": "..." }` — a text message part
- `{ "type": "file", "filename": "image.png", "contentBase64": "iVBORw0KGgo...", "mimeType": "image/png" }` — an inline file attachment
- `{ "type": "uploadedFile", "filename": "large-video.mov", "path": "/workspace/User Uploads/large-video.mov", "mimeType": "video/quicktime" }` — a previously uploaded file reference

Inline `file` parts are capped at `25MB` of decoded file content each, with a combined inline budget of `25MB` per turn. The WebSocket frame limit is 40 MiB and the `POST /rpc` body limit is 140 MiB so those payloads fit after base64 encoding. All file attachments are surfaced to the model as hidden system notes containing the saved path in the workspace uploads directory.

For inline `file` parts, models that support multimodal input (`supportsImageInput: true`) also receive image bytes directly. Google/Gemini sessions additionally receive inline audio, video, and PDF bytes when those parts are sent as inline `file` attachments. `uploadedFile` parts are path-only references and are not inlined into the provider payload.

Use `cowork/session/file/upload` first when a file is too large for inline transport or when the client wants to avoid sending multimodal bytes inline.

Example request with an inline file attachment:

```json
{
  "id": 5,
  "method": "turn/start",
  "params": {
    "threadId": "abc-123",
    "input": [
      { "type": "text", "text": "What's in this image?" },
      { "type": "file", "filename": "photo.jpg", "contentBase64": "...", "mimeType": "image/jpeg" }
    ]
  }
}
```

Example request with a previously uploaded file path:

```json
{
  "id": 6,
  "method": "turn/start",
  "params": {
    "threadId": "abc-123",
    "input": [
      { "type": "text", "text": "Analyze this large capture." },
      {
        "type": "uploadedFile",
        "filename": "capture.mov",
        "path": "/workspace/User Uploads/capture.mov",
        "mimeType": "video/quicktime"
      }
    ]
  }
}
```

#### Skill and plugin references in `turn/start` and `turn/steer`

Both `turn/start` and `turn/steer` accept an optional `references` array so clients can let users "@-mention" skills and plugins inline in the composer and have the model forced/biased toward them:

```json
{
  "kind": "skill" | "plugin",
  "name": "documents"
}
```

- A **`skill`** reference is a _hard force_: the server loads the skill's `SKILL.md` body and appends it to the model-facing user/steer message as plain text. The user's visible message stays unchanged, and no synthetic tool-call or tool-result history is fabricated.
- A **`plugin`** reference is _soft awareness_: it is resolved against the plugin catalog and rendered into a turn-scoped `## Referenced Plugins` system block listing the plugin's bundled skills, biasing the model toward them without force-loading any.

The array is capped at 32 entries. Names that no longer resolve to an enabled skill / installed plugin at send time are skipped (the turn proceeds). Skill names take precedence over plugin names when a name matches both. The client derives `references` from the composer text against the live skill/plugin catalog; the typed text is sent unchanged as the user message.

Example request referencing a skill and a plugin:

```json
{
  "id": 7,
  "method": "turn/start",
  "params": {
    "threadId": "abc-123",
    "input": [{ "type": "text", "text": "Draft the Q3 report with @documents using @acme-suite." }],
    "references": [
      { "kind": "skill", "name": "documents" },
      { "kind": "plugin", "name": "acme-suite" }
    ]
  }
}
```

#### The open file in `turn/start`, `turn/steer`, and `command/execute`

A client that shows a file beside the chat can say so with the optional `viewing` object. The Blood
server hands it to the model in a block of its own after the message, so "make this shorter" is
enough. The transcript, the chat's title, and the projected user message only hold the text itself.

```json
{
  "path": "/work/plan.docx",
  "place": "Page 3",
  "paragraph": "The paragraph that the selection is in.",
  "selection": "the selection",
  "unsaved": true,
  "hidden": true,
  "otherTabs": ["/work/budget.xlsx"]
}
```

Only `path` is required. `place` is text for the model, such as `Slide 2`, `Budget!B2:C9`, or
`Line 14`. `unsaved` says that the file on disk is older than what the user sees, `hidden` that the
file is open but not in view, and `otherTabs` (at most 32) names the other open files. `viewing` is
not part of a message's identity: a retry with the same `clientMessageId` and another `viewing` is
the same message. The Rust server refuses this field, as it refuses every field it does not know.

### Cowork JSON-RPC control namespace

Cowork also exposes a workspace-scoped control namespace over the same JSON-RPC connection. Some methods return typed session event payloads inside `{ "event": ... }` or `{ "events": [...] }` so clients can share reducers for control state and live notifications.

Currently implemented `cowork/*` methods include:

- session/thread controls
  - `cowork/session/title/set`
  - `cowork/session/state/read`
  - `cowork/session/model/set`
  - `cowork/session/usageBudget/set`
  - `cowork/session/config/set`
  - `cowork/session/harnessContext/get`
  - `cowork/session/harnessContext/set`
  - `cowork/session/defaults/apply`
  - `cowork/session/file/upload`
  - `cowork/session/delete`
  - `cowork/session/agent/inspect`
  - `cowork/session/agent/spawn`
  - `cowork/session/agent/list`
  - `cowork/session/agent/input/send`
  - `cowork/session/agent/wait`
  - `cowork/session/agent/resume`
  - `cowork/session/agent/close`
- agent profile controls
  - `cowork/agentProfiles/catalog/read`
  - `cowork/agentProfiles/upsert`
  - `cowork/agentProfiles/delete`
  - `cowork/agentProfiles/copy`
  - `cowork/agentProfiles/workspaceAvailability/set`
- provider controls
  - `cowork/provider/catalog/read`
  - `cowork/provider/authMethods/read`
  - `cowork/provider/status/refresh`
  - `cowork/provider/capabilities/check`
  - `cowork/provider/codexAppServer/status`
  - `cowork/provider/codexAppServer/update`
  - `cowork/provider/runtime/status`
  - `cowork/provider/runtime/update`
  - `cowork/provider/lmstudio/local/status`
  - `cowork/provider/lmstudio/local/start`
  - `cowork/provider/auth/authorize`
  - `cowork/provider/auth/logout`
  - `cowork/provider/auth/callback`
  - `cowork/provider/auth/setApiKey`
  - `cowork/provider/auth/setConfig`
  - `cowork/provider/auth/copyApiKey`
  - `cowork/provider/customModel/add`
  - `cowork/provider/customModel/delete`
  - `cowork/provider/model/setEnabled`
  - `cowork/provider/model/resetEnabled`
  - `cowork/provider/model/setCompaction`
- creation readiness
  - `cowork/creation/preflight`
- runtime diagnostics
  - `cowork/runtime/diagnostics/read`
- MCP controls
  - `cowork/mcp/servers/read`
  - `cowork/mcp/server/upsert`
  - `cowork/mcp/server/delete`
  - `cowork/mcp/server/setEnabled`
  - `cowork/mcp/server/validate`
  - `cowork/mcp/server/auth/authorize`
  - `cowork/mcp/server/auth/callback`
  - `cowork/mcp/server/auth/setApiKey`
- OpenAI native connector controls
  - `cowork/connectors/openai-native/list`
  - `cowork/connectors/openai-native/refresh`
  - `cowork/connectors/openai-native/setEnabled`
- skills controls
  - `cowork/skills/catalog/read`
  - `cowork/skills/list`
  - `cowork/skills/read`
  - `cowork/skills/disable`
  - `cowork/skills/enable`
  - `cowork/skills/delete`
  - `cowork/skills/installation/read`
  - `cowork/skills/install/preview`
  - `cowork/skills/install`
  - `cowork/skills/installation/enable`
  - `cowork/skills/installation/disable`
  - `cowork/skills/installation/delete`
  - `cowork/skills/installation/update`
  - `cowork/skills/installation/copy`
  - `cowork/skills/installation/checkUpdate`
  - `cowork/skills/improvement/status`
  - `cowork/skills/improvement/run`
  - `cowork/skills/improvement/restore`
- plugin controls
  - `cowork/plugins/catalog/read`
  - `cowork/plugins/read`
  - `cowork/plugins/install/preview`
  - `cowork/plugins/install`
  - `cowork/plugins/enable`
  - `cowork/plugins/disable`
  - `cowork/plugins/delete`
  - `cowork/plugins/checkUpdate`
  - `cowork/plugins/update`
- marketplace registry controls (configure additional plugin/skill marketplaces)
  - `cowork/marketplaces/read`
  - `cowork/marketplaces/detail`
  - `cowork/marketplaces/add`
  - `cowork/marketplaces/remove`
- import controls (import plugins/skills already on disk from Claude Code `~/.claude` and Codex `~/.codex`)
  - `cowork/import/list`
  - `cowork/import/plugin`
  - `cowork/import/skill`
  - `cowork/conversationImport/sources/list`
  - `cowork/conversationImport/preview`
  - `cowork/conversationImport/workspaceMappings/validate`
  - `cowork/conversationImport/import`
- memory controls (legacy SQLite hot-cache memory)
  - `cowork/memory/list`
  - `cowork/memory/upsert` — params `{ cwd?, scope, id?, content, mode? }`, where
    `mode` is `"create"` or `"upsert"` (default). Create mode rejects an existing
    normalized ID without changing its contents; use it for Add actions. Upsert
    mode preserves the existing edit/tool behavior. Omitted IDs generate a new ID.
  - `cowork/memory/delete`
- advanced memory controls (file-based, agent-driven memory under `~/.cowork/memories/<folder>/`;
  active when `advancedMemory` is enabled). Each result returns an `advanced_memory_list` event with
  the resolved `folder`, the list of `folders`, and the folder's `memories` (frontmatter-parsed
  `{ slug, name, description, type, originSessionId?, body, updatedAt }`). The base routes always
  target the current session/workspace folder and reject arbitrary `folder` params.
  - `cowork/memory/advanced/list` — params `{ cwd? }`; lists folders + current-folder memories.
  - `cowork/memory/advanced/upsert` — params `{ cwd?, slug?, name, description, type?, body }`;
    creates/overwrites a current-folder memory and regenerates the folder's `MEMORY.md` index.
  - `cowork/memory/advanced/delete` — params `{ cwd?, slug }`; removes a current-folder memory and
    regenerates the index.
  - `cowork/memory/advanced/generate` — params `{ cwd?, threadId }`; loads an existing conversation
    and runs the advanced-memory generator for the thread's current folder.
  - `cowork/memory/advanced/folder/list` — params `{ cwd?, folder }`; administrative explicit-folder
    browse route.
  - `cowork/memory/advanced/folder/upsert` — params `{ cwd?, folder, slug?, name, description, type?, body }`;
    administrative explicit-folder create/overwrite route.
  - `cowork/memory/advanced/folder/delete` — params `{ cwd?, folder, slug }`; administrative
    explicit-folder delete route.
  - `cowork/memory/advanced/folder/generate` — params `{ cwd?, folder, threadId }`; administrative
    explicit-folder history-generation route.
- leads controls (alpha, off by default; gated by `COWORK_ENABLE_LEADS=1` / `Leads (Alpha)` desktop
  setting; returns an invalid-request error when disabled). Each `LeadRecord` includes `id`, `name`,
  `instructions`, `rootSessionId`, optional `statusText`, `provider`, `model`, `reasoningEffort`,
  `sandboxMode`, `enabled`, `folders` (`{ path, projectId?, accessMode, createdAt }[]` where
  `accessMode` is `"read_only"` or `"read_write"`), `createdAt`, and `updatedAt`.
  - `cowork/lead/list` — no params; returns `{ leads }`.
  - `cowork/lead/get` — params `{ leadId }`; returns `{ lead }`.
  - `cowork/lead/create` — params `{ name, instructions?, provider?, model?, reasoningEffort?, sandboxMode?, folders? }`, where each folder entry is `{ path, accessMode? }`; creates a private lead directory under `<home.root>/leads/<id>` and its persisted root session, validates and canonicalizes initial folders before persisting, and returns `{ lead }`.
  - `cowork/lead/update` — params `{ leadId, name?, instructions?, provider?, model?, reasoningEffort?, sandboxMode?, enabled? }`; returns `{ lead }`.
  - `cowork/lead/delete` — params `{ leadId }`; removes the lead, its child rows, its root session tree, and its private lead and dedicated memory folders (`<home.root>/leads/<id>` and `<home.root>/memories/lead-<id>`) without touching linked project folders or their memories; returns `{ deleted }`.
  - `cowork/lead/folder/add` — params `{ leadId, path, accessMode? }`; returns `{ lead }`.
  - `cowork/lead/folder/remove` — params `{ leadId, path }`; canonicalizes `path` before removing and returns `{ lead }`.
- skill improvement controls (beta; uses recent skill usage to update eligible local skills and
  keeps restore backups before edits). Each result returns a `skill_improvement_status` event with
  `{ enabled, model?, scope, excludedSkills, busy, blockReason, pendingJobs, runHistory, backups, skills }`.
  `skills[]` reports eligibility/inclusion per installed skill; `pendingJobs[]` reports debounced
  usage-driven jobs; `backups[]` are restorable pre-change copies. The `user` scope covers writable
  user-installed skills; the `all` scope adds marketplace/plugin skills (improved in place after the
  original is backed up) and bundled built-in skills (improved via a backed-up shadow copy under the
  global skills directory). After background scheduler runs finish, the server also pushes a fresh
  `skill_improvement_status` event to subscribed clients as a `cowork/control/event` notification.
  - `cowork/skills/improvement/status` — params `{ cwd? }`; reads queue, history, backup, and
    eligibility state.
  - `cowork/skills/improvement/run` — params `{ cwd?, skillName? }`; with `skillName`, runs that
    skill's queued job now (a skill with no recorded usage evidence records a `skipped` history
    entry instead of running without evidence); without `skillName`, drains every queued job in
    order. Busy-session and cross-process gates still apply; gated manual runs record a `skipped`
    history entry and stay queued. Project-scope skills queue per workspace (the request `cwd`
    selects among same-named jobs), and usage recorded while a run is in flight stays queued for
    the next debounce window.
  - `cowork/skills/improvement/restore` — params `{ cwd?, skillName }`; restores the pre-improvement
    original for that skill (or deletes the shadow copy for built-ins) and removes the backup
    record. Fails with a JSON-RPC error while a session is running or when no backup exists.
  - Failed improvement runs roll back that run's changes from a pre-run snapshot, so earlier
    improvements and manual edits survive; the `Restore` action always returns to the state before
    the first improvement. Serialized turn transcripts for queued jobs are stored under
    `~/.cowork/skill-improvement/` until the job runs; plugin updates overwrite in-place
    improvements (the backup still restores the pre-improvement original).
  - The Blood server also pushes the status when a use is queued, when a run starts, and when chats
    start or stop working. The job that runs has `status: "running"`, and `blockReason` says why
    nothing can start now. A run without `skillName` fails while a chat works. The model edits a
    copy, so a failed run changes nothing on disk; its evidence stays queued and is tried again
    after a day.
- advanced workspace backup controls (registered by default, active only when `backupsEnabled` is true)
  - `cowork/backups/workspace/read`
  - `cowork/backups/workspace/delta/read`
  - `cowork/backups/workspace/checkpoint` (only for a `targetSessionId` that already has a backup
    recorded for `cwd`; otherwise it fails with `Unknown workspace backup: <id>` and initializes
    nothing)
  - `cowork/backups/workspace/restore`
  - `cowork/backups/workspace/deleteCheckpoint`
  - `cowork/backups/workspace/deleteEntry`

The desktop JSON-RPC path now uses this namespace so one workspace connection can drive:

- thread lifecycle
- message turns
- approvals / asks
- provider panels
- plugin catalog + detail
- skills management
- MCP management
- memories

Server-initiated interactions use JSON-RPC requests: `item/tool/requestUserInput` for asks and
`item/commandExecution/requestApproval` for approvals. An approval of something that is no shell
command, such as running the macro of a workbook, has a `title` that says what is asked and a
`detail` that says what it means; clients show them as the heading and the text. Each request is independently identified by
its thread and request ID. Pending interactions replay in their original arrival order after
`thread/resume`, with the same request IDs; replay does not collapse or replace sibling requests.
Clients should disable an interaction's response controls after the first send, but keep the item
until the server emits `serverRequest/resolved`. A local send failure remains retryable with the
same response, while an invalid response remains pending and may be corrected. The server journals
each accepted response as a bounded receipt containing the request ID and canonical ask/approval
result. For five minutes (up to 128 retained receipts), `thread/resume` replays
`serverRequest/resolved`, including its `response`, so an acknowledgement lost during disconnect
cannot leave the interaction stuck. Repeating the same response returns that prior resolution;
reusing the request ID with a different response returns `-32602` with
`error.data.category: "interaction_response_conflict"` and never changes the committed result. A
terminal `turn/completed` notification expires any requests that remain outstanding for that turn,
including requests ended by cancellation or the server-side prompt timeout.

`cowork/view/show` is no question to the user: the assistant calls it through its `showFile` tool to
open a file beside the chat and select a place in it. The server sends it only to a client that names
itself `cowork-desktop` in `initialize` and that follows the thread, and it never replays it. `path`
is absolute and inside the project. One kind of place can come with it: `page`, `slide`, `range`
(`Q3!B2:C9`, a sheet, or a name of the workbook), or `line` with an optional `lastLine`. All numbers
count from 1. `text` is a passage to find and select, alone or on that page or slide. The client
answers with a `status` and an optional `detail` for the assistant:

- `shown`: the user sees the place. `detail` says what is selected.
- `opened`: the file is open, but not at the place. `detail` says why.
- `offered`: the user is busy, so the client left the screen alone and offered a button.
- `later`: the thread is not on the screen, and the file opens when the user comes back to it.
- `failed`: nothing opened. `detail` says why.

The client leaves the keyboard focus where it is, and keeps unsaved changes. If no client takes the
request within 1.5 seconds, the tool tells the assistant that no window has the chat open.

`cowork/plugins/read`, `cowork/plugins/enable`, `cowork/plugins/disable`, `cowork/plugins/delete`, `cowork/plugins/checkUpdate`, and `cowork/plugins/update` accept an optional `scope` field (`workspace` or `user`) so callers can address a specific installed copy when the same plugin id exists in both scopes. Plugin catalog snapshots keep installed plugins in `plugins`; built-in remote marketplace offers live in `availablePlugins`, use `installed: false`, include `installSource`, and do not expose local paths until installed.

A marketplace `marketplace.json` may include `sourceHash: "sha256:<64 hex chars>"` on plugin and standalone skill entries. Installed marketplace copies report `installedSourceHash`, `latestSourceHash`, and `updateAvailable` when Cowork can compare the stored install hash with the latest marketplace hash. Updates stay opt-in: clients should offer `cowork/plugins/update` or `cowork/skills/installation/update` only when the catalog or explicit check says an update is available.

A marketplace `marketplace.json` may also declare a `skills` array (same entry shape as `plugins`) for standalone skills. These surface in skill catalog snapshots under `availableSkills` (`installed: false`, each with an `installSource` GitHub URL); installed skills stay in `installations`. The `skills_catalog` event sets `availableSkillsPartial: true` whenever the remote marketplace was not fetched (local-only refresh) or the fetch failed, so clients keep their cached available-skill rows instead of clearing them. Install an available skill by passing its `installSource` to `cowork/skills/install` (no new method is required).

Marketplace entries (plugins and skills) may carry optional icon metadata in `interface`: `icon` or `logo` (an image URL or `data:` URI) and `brandColor`. Parsed plugin entries expose them as `availablePlugins[].interface.logo` / `interface.brandColor`; parsed skill entries expose them as `availableSkills[].interface.iconSmall` / `interface.iconLarge`. Installed plugin skills additionally embed `iconSmall` / `iconLarge` `data:` URIs when the skill's `agents/*.yaml` declares `icon_small` / `icon_large` file paths, matching standalone skill catalog behavior.

Marketplace registry controls let a client configure additional marketplaces beyond the built-in one. A marketplace is a public GitHub repository whose manifest lives at `.agents/plugins/marketplace.json` (the built-in layout). User-added marketplaces persist in `~/.cowork/config/marketplaces.json`; the built-in marketplace is implicit — always present, always listed first, never persisted, never removable. Marketplace identity is the lowercase-normalized owner/repo slug. Catalog snapshots (`availablePlugins` / `availableSkills`) and update-check annotation aggregate every configured marketplace in list order, deduping same-name offers with earlier marketplaces (built-in first) winning; a single failing marketplace marks the snapshot partial (`availablePluginsPartial` / `availableSkillsPartial`) while the others still contribute rows.

- `cowork/marketplaces/read` — params `{ cwd? }`. Returns `{ event }` where `event.type` is `marketplaces_list` (see [marketplaces_list](#marketplaces_list)). Each entry's `displayName`, `pluginCount`, and `skillCount` come from fetching that marketplace's manifest; when a fetch fails the entry carries `fetchError` instead and omits the counts.
- `cowork/marketplaces/detail` — params `{ cwd?, id: string }`. Returns `{ event }` where `event.type` is `marketplace_detail` (see [marketplace_detail](#marketplace_detail)): everything the marketplace includes — its plugins, standalone skills, and connectors (MCP servers) from installed plugins — annotated with local installed/enabled state. An unknown id or a manifest fetch failure returns a standard error with the underlying message.
- `cowork/marketplaces/add` — params `{ cwd?, sourceInput: string }`. `sourceInput` accepts owner/repo shorthand, `https://github.com/owner/repo`, or `https://github.com/owner/repo/tree/<ref>` (ref defaults to `main`). The server validates the source by fetching and parsing its manifest before persisting; on failure the request returns a standard error with the underlying fetch/parse message (duplicates — including the built-in marketplace — are rejected). On success the result returns the updated `marketplaces_list` event and the server refreshes the remote-inclusive plugin and skill catalogs so marketplace rows update immediately.
- `cowork/marketplaces/remove` — params `{ cwd?, id: string }`. Removes a configured marketplace by id. Removing the built-in marketplace or an unknown id returns an error. On success the result returns the updated `marketplaces_list` event and the same catalog refreshes as `cowork/marketplaces/add`.

The import controls let a client browse and copy plugins/skills that already exist on disk from other agent tools:

- `cowork/import/list` — params `{ cwd?, source: "claude" | "codex", kind: "plugin" | "skill" }`. Returns an `import_list` event `{ source, kind, homeExists, items }`. Each `ImportableItem` has `{ kind, source, id, displayName, description, version?, sourcePath, alreadyInstalledGlobal, alreadyInstalledWorkspace, diagnostics, conversionRequired? }`. A non-empty `diagnostics` array means the item is surfaced but not importable. `conversionRequired` marks Claude `.claude-plugin` bundles that are converted on import. Discovery scans only `~/.claude/plugins/{cache,marketplaces}` + `~/.codex/plugins/cache` for plugin manifests, and `~/.{claude,codex}/skills` for `SKILL.md` bundles.
- `cowork/import/plugin` — params `{ cwd?, source, sourcePath, conversionRequired, targetScope: "workspace" | "user" }`. Copies the plugin into the target scope (Claude bundles are converted first), reusing the standard install pipeline. Emits the same events as `cowork/plugins/install` (`plugins_catalog`, `plugin_detail`, `skills_catalog`, …).
- `cowork/import/skill` — params `{ cwd?, source, sourcePath, targetScope: "workspace" | "user" }`. Copies a standalone `SKILL.md` bundle into the target scope (mapped to `global`/`project`) and emits `skills_catalog`.

Conversation import controls let a client import historical chats as real Cowork threads while avoiding unsafe provider continuation reuse:

- `cowork/conversationImport/sources/list` — params `{ sources?: Array<{ source: "codex" | "claude-code" | "cowork", path?: string }>, includeCodex?, includeClaudeCode?, includeCowork?, explicitPaths? }`. Omitting `sources` scans the default Codex and Claude Code homes. Codex discovery reads `~/.codex/state_5.sqlite`, `~/.codex/sessions`, and `~/.codex/archived_sessions` (never Cowork-owned `~/.cowork/auth/codex-cli` caches); Claude Code discovery reads `~/.claude/projects`; Cowork requires an explicit alternate `.cowork` directory or `sessions.db` path and rejects the current live Cowork DB. Returns `{ sources }`, where each source has `{ source, id, path, available, conversationCount?, warning? }`.
- `cowork/conversationImport/preview` — params `{ sources?, includeCodex?, includeClaudeCode?, includeCowork?, explicitPaths?, limit?, includeArchived? }`. Returns `{ conversations }`. The limit applies across all selected sources, preferring unimported conversations; already-imported conversations fill any remaining slots. Each preview item has `{ source, sourceId, sourcePath, fingerprint, title, cwd, createdAt, updatedAt, originalProvider, originalModel, messageCount, toolCount, warnings, mapping, alreadyImportedThreadId }`. `mapping` is `{ status: "matched", workspaceId, workspacePath }`, `{ status: "create", workspacePath, name }`, or `{ status: "missing", originalPath, reason }`.
- `cowork/conversationImport/workspaceMappings/validate` — params `{ mappings: Record<string, WorkspaceMappingInput> }`. Returns `{ valid, mappings, errors }` so clients can block import until every missing conversation fingerprint has a usable existing/fallback workspace or an existing path to create.
- `cowork/conversationImport/import` — params `{ sources?, includeCodex?, includeClaudeCode?, includeCowork?, explicitPaths?, selected, mappings?, provider?, model?, defaultProvider?, defaultModel?, mode?: "skip-existing", includeArchived? }`, where `selected` is an array of `{ source, fingerprint }`. `mappings` is keyed by `fingerprint` or `${source}:${fingerprint}` and accepts `{ kind: "existing" | "fallback", workspaceId }` or `{ kind: "create", path, name? }`. Returns `{ imported, skipped, failed, createdWorkspaces }`; duplicate imports are reported in `skipped` with `reason: "already_imported"`. A `create` mapping (explicit or derived from a conversation's original `cwd`) must name an existing directory (nothing is created), and a directory inside the Cowork data root (`~/.cowork`, other than inside the managed one-off chat and worktree roots) is refused for that conversation, which is reported in `failed`.

Imported conversations are persisted in `~/.cowork/sessions.db` with normal `sessions`, `session_state`, and `session_snapshots` rows plus an idempotency record keyed by `(source, fingerprint)`. The snapshot feed stores the reconstructed visible replay, including user/assistant messages and display-only tool cards. `session_state.provider_state_json` is always `NULL`, and model-facing history contains only a sanitized `<past_conversation>` summary; raw tool-call IDs, provider response/thread IDs, thinking signatures, encrypted reasoning, and hidden chain-of-thought are intentionally omitted. If import creates a new project workspace, the server emits `workspace/listChanged`.

- opt-in workspace backups

Agent profile controls let clients manage user-created subagent profiles without expanding the built-in child-agent role enum:

- `cowork/agentProfiles/catalog/read` — params `{ cwd? }`. Returns `{ event }` where `event.type` is `agent_profiles_catalog`. The catalog includes `profiles`, `effectiveProfiles`, `diagnostics`, and `roots: { globalDir, workspaceDir }`. The five built-in subagent profiles (`default`, `explorer`, `research`, `worker`, `reviewer`) are surfaced as global catalog entries unless a global user profile overrides the same id. Catalog entries may include `builtIn: true` for built-in templates and `locked: true` for profiles that cannot be disabled; the built-in `default` profile is the locked Main Agent clone.
- `cowork/agentProfiles/upsert` — params `{ cwd?, profile }`, where `profile` includes `id`, `scope: "global" | "workspace"`, `displayName`, optional `description`, `enabled`, `baseRole: "default" | "explorer" | "research" | "worker" | "reviewer"`, optional `prompt`, `allowedBuiltInTools`, `allowedMcpServers`, `skillNames`, `model`, `reasoningEffort`, `defaultTaskType`, and `defaultContextMode`. The result returns the updated `agent_profiles_catalog` event.
- `cowork/agentProfiles/delete` — params `{ cwd?, scope, id }`. Deletes the profile file in the requested scope and returns the updated catalog. Deleting a workspace profile may reveal a shadowed global profile with the same id.
- `cowork/agentProfiles/copy` — params `{ cwd?, copy: { sourceRef, targetScope, targetId?, targetDisplayName? } }`. `sourceRef` accepts either a bare profile id or a scoped ref. The result returns the updated catalog.
- `cowork/agentProfiles/workspaceAvailability/set` — params `{ cwd?, id, disabled }`. Disables (or re-enables) a global profile — including built-in templates — for the current workspace only, without editing the global profile itself. Overrides persist in `<workspaceDir>/workspace-overrides.json` (`{ version: 1, disabledGlobalProfileIds: [] }`); the file is removed when the list empties. Workspace-disabled global entries are reported with `workspaceDisabled: true`, drop out of `effectiveProfiles`, and reject spawn resolution with a workspace-specific error. The locked `default` (Main Agent) profile cannot be workspace-disabled.

Profile ids resolve with workspace-over-global precedence. Bare refs such as `"qa-reviewer"` resolve the effective profile for the active workspace. Scoped refs use `"workspace:qa-reviewer"` or `"global:qa-reviewer"`.

`cowork/session/agent/spawn` and the model-facing `spawnAgent` tool accept `profileRef?: string`. When both `role` and `profileRef` are present, `profileRef` wins. The resolved profile supplies the child agent's base role, prompt appendix, optional model/reasoning defaults, built-in tool allowlist, MCP server grants, and skill allowlist. The server stores a resolved profile snapshot on the child session so resumed child agents keep the exact prompt/tool/skill policy they were spawned with even if the source profile changes later.

`thread/list` and workspace-scoped `cowork/*` control methods now default omitted `cwd` to the sidecar/server working directory. Mobile and other remote clients no longer need to know a host filesystem path just to list threads or read workspace control state.

`thread/list` accepts optional pagination params on a workspace's thread summaries:

- `limit`: positive integer maximum number of entries to return after sorting
- `offset`: zero-based index into the sorted list (defaults to `0`)

When either param is provided, the server filters and deduplicates thread summaries, sorts them by `updatedAt` descending, slices with `[offset, offset + limit)`, and returns `{ threads, total }` where `total` is the full sorted count before slicing. Omit both `limit` and `offset` to preserve the previous unbounded behavior (still returns `total`).

Canonical thread summaries include optional `hasPendingAsk` and `hasPendingApproval` booleans.
Current servers populate both fields from authoritative live or persisted session state on
`thread/list`, `thread/start`, `thread/resume`, `thread/read`, `thread/hydrate`, and workspace
bootstrap results. Clients can therefore show that a background or unsubscribed conversation needs
human input without subscribing to every thread; actual prompt details still arrive through the
existing server-initiated request after the user opens that conversation. Older servers may omit
these fields.

`workspace/list` returns the desktop workspace catalog when the sidecar is started with `COWORK_WEB_DESKTOP_SERVICE=1` (desktop/mobile relay). Each workspace summary includes `id`, `name`, `path`, `workspaceKind` (`project` or `oneOffChat`), timestamps, and default settings. The result also includes `activeWorkspaceId` for the workspace matching the sidecar working directory, or the most recently opened workspace when no exact match exists. Outside desktop mode, the server returns a single `project` workspace for the current working directory.

`workspace/switch` validates a workspace id from the catalog and returns `{ workspaceId, name, path }`. Mobile/desktop clients use this as the control-plane handoff before reconnecting transport state to the selected workspace server.

`workspace/listChanged` is a server notification emitted when the desktop-persisted workspace/thread state changes or when live session metadata changes enough to affect thread summaries, such as a mobile-initiated turn updating title, preview, timestamp, status, or counters. Clients should treat it as an invalidation signal, then refetch `workspace/list` and their bounded `thread/list` summaries to stay in sync with actions from any connected surface.

One-off chat thread workspaces must live under the global `~/.cowork/chats` directory. Project-local `.cowork/chats` paths are not accepted for `thread/list` or `thread/start`.

`cowork/session/state/read` returns the current workspace control session state as a bundle of `config_updated`, `session_settings`, and `session_config` session events so JSON-RPC clients can hydrate provider/model defaults before diffing local settings.

`cowork/runtime/diagnostics/read` returns `{ diagnostics }` with `startup.ready`, optional `startup.error` and `startup.progress` (`phase`, `version`, `transferredBytes`, `totalBytes`, and `percent`), `sendQueue` counters (`queuedSends`, `droppedDeltas`, `droppedImportant`, serialization/send failures, max/current queue depth), `journal` counters (untrusted thread count, failed writes, dropped journal events, pending threads), and `dbLocks` counters (write-lock waits, timeouts, SQLite lock errors, stale lock recoveries). Clients should use these counters for support diagnostics and to decide whether a reconnect gap needs a full thread snapshot refresh. While `startup.ready` is false, thread list/read/hydrate traffic may continue, but new turn mutations are held until background startup finishes.

`cowork/session/defaults/apply` remains the composite "apply provider/model, editable defaults, and MCP enablement" write. Supplying only `cwd` targets the workspace control session; supplying `threadId` as well applies the same composite write directly to that loaded thread session. Within `config`, `memoryGenerationModel` sets an explicit advanced-memory generation model; `clearMemoryGenerationModel: true` removes that workspace override so future generation inherits the session model. The two fields are mutually exclusive. Skill improvement defaults use `skillImprovementEnabled`, `skillImprovementModel`, `clearSkillImprovementModel`, `skillImprovementScope: "user" | "all"`, and `skillImprovementExcludedSkills: string[]`; `skillImprovementModel` and `clearSkillImprovementModel` are mutually exclusive. Tool-calling defaults use `toolCalling: { codeMode?, deferredToolSearch?, strategy? }` (`strategy` ∈ `"auto" | "native" | "harness"`) and `clearToolCalling: true` (mutually exclusive) to persist or clear workspace tool-calling overrides. Provider-specific editable defaults use `providerOptions` and `clearProviderOptions: true` (mutually exclusive) to persist or clear workspace provider-option overrides while preserving tool-calling toggles.

`cowork/provider/capabilities/check` resolves native tool-search and programmatic tool-calling capabilities for `{ cwd?, threadId?, provider?, model?, baseUrl?, strategy?, refresh? }`, performing a bounded live `/v1/models/{id}` or `/models/{id}` probe (cached for 15 minutes unless `refresh: true` is set) and returning `{ provider, model, strategy, capabilities: { provider, modelId, endpointHost?, nativeToolSearch?, nativeProgrammaticToolCalling?, source, checkedAtMs?, detail? } }`. When the caller supplies a `baseUrl` override that differs from the configured provider base URL, saved API keys are omitted from the probe request.

The optional `provider` and `model` fields in `cowork/session/defaults/apply` must be supplied together. The response contains the final `session_config` after the composite operation finishes; validation or persistence errors are returned as errors rather than an earlier intermediate success. Workspace control mutations likewise wait for their awaited catalog and configuration refresh work before acknowledging success.

`cowork/session/delete` is workspace-scoped. The control session may delete sessions in the active workspace, but attempts to delete a live or persisted session from another workspace fail with a JSON-RPC error. For retention cleanup, pass `ifArchivedAt` with the exact non-empty `archivedAt` string from the thread. Deletion requires the thread to still exist and be archived with that timestamp when the database deletes it. A restored, re-archived (different timestamp), or missing thread yields `INVALID_REQUEST` without deleting or interrupting it. Omit `ifArchivedAt` for an unconditional delete; `null` is invalid. Success returns `{ event: { type: "session_deleted", sessionId, targetSessionId } }`.

`cowork/session/file/upload` writes a file into the workspace uploads directory and returns a `file_uploaded` session event envelope. JSON-RPC clients can then reference that saved file from `turn/start` or `turn/steer` with an `uploadedFile` input part when the file is too large to send inline.

`cowork/workspace/document/open` starts a Canvas persistence session for `{ path, documentId, generation, maxBytes? }`. Canvas methods do not accept `cwd`; the server binds the session to its own canonical workspace root, resolves the path inside that root, returns bounded UTF-8 content plus `{ modifiedAtMs, changeTimeMs, size, fingerprint }`, and permanently binds that `documentId`/`generation` pair to the resolved path. Clients must ignore a response whose generation is no longer current and should close stale successful sessions.

`cowork/workspace/document/revision` reads the current on-disk revision for an open `{ documentId, generation }` session. `cowork/workspace/document/save` accepts `{ documentId, generation, editRevision, content }` without a mutable path: saves are serialized by session and resolved path, stale lower edit revisions return `status: "superseded"`, and commits run under a cross-process conditional transaction lock with canonical containment and fingerprint checks immediately before temporary-file creation and atomic replacement. A changed on-disk fingerprint returns `{ ok: false, error: { kind: "conflict", ... }, currentRevision? }` without overwriting either version. Successful writes return the revision fingerprint derived from the exact temporary-file inode committed, not a later pathname read.

`cowork/workspace/document/saveAs` adds a destination `path`, revalidates its canonical parent before staging and commit, creates the new file atomically without replacing an existing destination, and rebinds the session to the returned path only after success. `cowork/workspace/document/close` waits behind pending session operations before retiring the session. Read, containment, write, and conflict failures are structured results so clients can preserve local content and offer Retry, Save As, or reload-from-disk recovery.

`cowork/workspace/spreadsheet/workbook` reads a CSV or Excel file, or an `.ods` file, from the active workspace and returns a full workbook snapshot for spreadsheet editors such as the desktop Univer canvas. The result includes all sheets, sparse cells, formulas, styles, merged ranges, column widths, table metadata, chart metadata, the active sheet, and warnings. This is a read-only harness boundary: clients receive editor-ready data without parsing spreadsheet bytes, and `.xlsx` objects that the OSS editor cannot render fully (for example native Excel charts) remain preserved in the original file.

`cowork/workspace/spreadsheet/version` returns a lightweight file-version fingerprint for a CSV, Excel, or `.ods` file in the active workspace. Desktop spreadsheet canvases use this to auto-refresh when the source workbook changes on disk, including updates made by an agent, without reparsing the full workbook on every poll.

`cowork/workspace/spreadsheet/patch` applies a bounded batch of spreadsheet mutations generated by an embedded editor. It changes CSV, TSV, `.xlsx`, `.xlsm`, `.xltx`, `.xltm`, and `.xlam` files. Each operation is one of `{ type: "cell", sheetName?, address, rawInput }`, `{ type: "format", sheetName?, range, style }`, `{ type: "merge", sheetName?, range, merged }`, `{ type: "columnWidth", sheetName?, col, widthPx }`, `{ type: "edit", operation }`, `{ type: "restore", content }`, or `{ type: "replace", path, size }`. `edit.operation` is one operation of the sheet engine, written as in the [`sheet_edit` tool](../skills/spreadsheets/references/operations.md). `restore` puts earlier contents of the whole file back (Base64, the same file type) to undo a saved change, and has to be the only operation. `replace` does the same for files that are too large to send. The client writes the whole new file to `<Cowork home>/spreadsheet-saves/<uuid>.part` first, and the server accepts only a file of that size in that folder, up to 100 MB. It puts the file in place and removes the prepared one. This works only for clients on the same computer. The engine operation `change_macros`, `{ op, changes, password? }`, changes VBA code in `.xlsm` and `.xltm` files. Its `changes` are those of the [`sheet_edit_macros` tool](../skills/spreadsheets/SKILL.md#macros), and the client has to show the person what changes. With `saveAs`, the name of a new file in the same folder, the result goes there and the original stays as it is. This turns an `.xlsx` into an `.xlsm`, or an `.xltx` into an `.xltm`, with a `change_macros` operation that adds the first macro. It is also how changes to an `.xls`, `.xlt`, `.xla`, `.xlsb`, or `.ods` file are saved: the server converts it and writes the new `.xlsx`, `.xlsm`, `.xltx`, `.xltm`, or `.xlam`. Without `saveAs` such a file gives `unsupported_format`, because an original is never written. With `saveAs`, `restore` and `replace` give the whole contents of the new file. An existing file is never replaced and gives the error `already_exists`. `columnWidth.widthPx` is either a positive pixel width or `null` to clear a custom width. Empty batches are accepted as no-ops and non-empty batches are capped at 50,000 operations. Clients may pass `expectedFileVersion` from `cowork/workspace/spreadsheet/workbook` or `cowork/workspace/spreadsheet/version`; when present, the server rejects the patch if the on-disk fingerprint changed before writing. The Blood server also takes `userOverride: true`, with which the batch may change what the author of the workbook restricts, remove the restrictions, or have a `password`. A client may send it only after the person decided this for the open file, and the tools of agents have no such parameter. The Rust server refuses the field. The server executes all operations as one atomic read-modify-write, stops on the first structured failure, keeps every part of the `.xlsx` package that it does not change, and recalculates the formulas that depend on a change. The result is `{ "ok": true, "version"? }`, where `version` is the version of the written file, or `{ "ok": false, "error": { "kind", "message" } }` (`kind` ∈ `unsupported_format | not_found | outside_workspace | parse_error | write_error | already_exists`). Paths are resolved under the workspace root, symlink escapes return `outside_workspace`, and remote trusted devices require the `workspaceSettings` permission.

XLSX column widths use one stable seven-pixel maximum-digit-width baseline for the canvas reader and writer. Non-null pixel widths are rounded to whole pixels, encoded as OOXML outer widths in 1/256 units, and limited to 1,785 pixels (255 width units); oversized requests fail without changing the file. Snapshot pixel widths do not depend on previously opened workbooks or a parser's font-width guess. Native spreadsheet applications may display different physical widths with other fonts, DPI, or scaling settings.

Use `cowork/workspace/office/open` with `{ cwd?, path }` to read an editable Word document (`.docx`) or PowerPoint deck (`.pptx`). The server returns `{ ok: true, path, version, kind, pageCount, blocks }`. The canonical path stays within an authorized workspace. `version` contains `modifiedAtMs`, `changeTimeMs`, `size` and a SHA-256 fingerprint of the exact archive bytes. Word uses `kind: "word"` and a single continuous page. PowerPoint uses `kind: "slides"` and zero-based slide numbers in presentation order.

Each block has an opaque revision-specific `id`, a zero-based `page`, a `label`, `text`, `bold`, `italic`, `underline`, and optional `style` and `ranges`. A slide text box may also include a normalized `rect` with `x`, `y`, `width` and `height`. For example, a client can open a file with the following request.

```json
{ "id": "read-1", "method": "cowork/workspace/office/open", "params": { "path": "Review.docx" } }
```

Send `cowork/workspace/office/save` with `{ cwd?, path, expectedFileVersion, changes, slideOrder?, saveAs? }`. Pass the previous `version` unchanged as `expectedFileVersion`. Each change identifies one block by `id` and may set `text`, `bold`, `italic`, `underline`, a Word paragraph `style` (`Normal`, `Title`, `Heading1`, or `Heading2`), and `ranges`. Ranges set bold, italic or underline within a half-open interval `[start, end)` in UTF-8 bytes of the updated text. They must be sorted, disjoint and on character boundaries. To reorder slides, pass a permutation of the original slide indices as `slideOrder`. For example, `[1, 0]` swaps the two slides in a two-slide deck. Each save accepts up to 50,000 block changes and 10,000 slide indices.

An editor can also work on the whole file. Open it with `includeFile: true` to get the file as base64 in `file`, with an empty `blocks`. Save the edited file by sending it back in `file` with an empty `changes` and no `slideOrder`. This works for `.docx`, `.docm`, `.pptx`, `.pptm`, `.ppsx`, `.ppsm`, `.potx`, and `.potm` files. For a presentation, `saveAs` can change between the PowerPoint types. `.doc`, `.rtf`, and `.odt` files open this way too, as `kind: "word"` with the original bytes in `file`. The client makes a `.docx` from them. A save must send that `.docx` in `file` with a `saveAs` that ends in `.docx`, or in `.docm` when the file has the macros of the original; saving over the original returns `unsupported_format`. Old presentations (`.ppt`, `.pps`, and `.pot`) are sent as they are, and the editor converts them. The edited file has to be in the new format, with a `saveAs` that ends in `.pptx`, `.ppsx`, or `.potx`, or in `.pptm`, `.ppsm`, or `.potm` when it has macros. Without one, the save returns `unsupported_format`. The limit is 28 MiB, so that the file fits in one WebSocket frame. The server checks that a received file opens before it replaces anything. With both `file` and `saveAs`, the original is not read, so a copy can be saved after the original changed or was deleted. Opening a digitally signed file with `includeFile` returns `parse_error`, because an edited file could not be saved.

A successful save atomically replaces the file or creates a copy at `saveAs` in an existing workspace folder. A copy keeps the extension of the original, except for a deck or an older Word format sent in `file`. The response has the same shape as open. Replace local IDs and the version with those in the response. The server broadcasts `cowork/workspace/fileChanged` for the written path. On failure, `{ ok: false, error: { kind, message } }` describes `unsupported_format`, `not_found`, `outside_workspace`, `parse_error`, `conflict`, `write_error` or `too_large`. A stale fingerprint or an occupied Save As destination returns `conflict` without overwriting the file. The service limits archives to 100 MiB and encoded editor content to 32 MiB. Paired phones need the `workspaceSettings` permission for both methods.

`cowork/workspace/presentation/preview` resolves an exported PowerPoint deck (`.pptx` or `.ppt`) inside the server-owned workspace boundary. Decks in `.pptm`, `.ppsx`, `.ppsm`, `.potx`, `.potm`, `.pps`, and `.pot` files work too. Previewing never executes workspace JavaScript or reads guessed PNG caches. The server draws an immutable snapshot itself, with a 25-second overall deadline and bounded output. Successful results are `{ ok: true, dependencies, path, slides, version, renderingMode?, warnings? }`, where `path` is the canonical source path, `dependencies` contains that deck, and `version.fingerprint` is the SHA-256 of the exact source bytes. New servers always provide `renderingMode` (`rendered` or `text`) and `warnings`; clients must visibly identify `text` results as text-only previews that omit images, charts, layout, and styling. If a deck cannot be drawn, the server can return a complete text-only slide set with an explanation; partial slide sets are never reported as rendered. Old `.ppt` decks are converted before they are drawn, and `warnings` names what that leaves out. A slide with video or sound has `media`, a list of `{ shapeId, name, isVideo, left, top, width, height }` with the position in thousandths of the slide, so that a client can show where it can be played. The media itself is not in the answer. JavaScript slide sources must be exported before previewing. Previews are limited to 100 MiB source files, 200 slides, 4 MiB per rendered PNG, and 16 MiB of rendered image data in total.

`cowork/workspace/fileChanged` is a generic invalidation notification emitted for monitored external and agent changes plus successful Canvas, Office, spreadsheet, and web filesystem mutations. Params are `{ cwd, kind: "changed", path, version }` for a changed file or directory and `{ cwd, kind: "deleted", path, version: null }` for a deleted path. Clients should invalidate resources whose requested, canonical, alias, or declared dependency path matches `path`; receiving the same version again is a no-op. A paired mobile (H3) device receives it only after its `initialize`/`initialized` handshake and only with the `workspaceSettings` permission, because it carries workspace file paths.

`cowork/session/agent/wait` is compact by default: the `agent_wait_result` event returns child summaries, `readyAgentIds`, and `erroredAgentIds`. Clients may set `includeFinalMessage: true` and/or `includeReport: true`; when either flag is set, the wait result includes an `inspections` array for the returned child summaries, including children that remain running when a wait times out. `includeFinalMessage` adds each child's full latest assistant text. `includeReport` adds parsed `<agent_report>` data plus report status fields (`reportRequired`, `reportFound`, `reportValid`, `reportBlockCount`, and `reportDiagnostic`).

Child execution state reflects live ownership, not the presence of assistant text. Newly admitted initialization remains `pending_init`, and an accepted turn is `running` even while its startup work is pending. When a child is restored without a live execution, persisted `pending_init` or `running` state becomes `errored`: `wait` resolves with that child in both `readyAgentIds` and `erroredAgentIds`. Existing transcript text or a previously completed report does not prove that interrupted work succeeded. Persisted `completed` and `closed` states remain terminal. Recovery does not automatically restart work; the parent must send explicit follow-up input after inspecting the interruption.

`cowork/session/agent/inspect` is a thread-scoped, root-only read for child agents. It returns the same detailed inspection payload as the root `inspectAgent` tool: the latest child summary, the full latest assistant text, a parsed structured child report when the final assistant text includes a recognized JSON footer, explicit report status/diagnostic fields, and compact session/last-turn usage snapshots for the child.

`cowork/session/workflowProgress` is a session notification emitted while a live `workflow` tool run is active. Dry runs do not emit progress. Each emission is a full snapshot for one `runId` (phases, agents, logs, spend, and optional agent diagnostics). The final emission for a failed or cancelled run includes durable `error` text alongside `outcome` (`completed` | `errored` | `cancelled`). See [workflow_progress](#workflow_progress).

Authoritative session snapshots retain every active workflow plus the 20 newest terminal runs,
ordered oldest to newest. Clients should replace a run by `runId` and apply the same retention rule.

### OpenAI Native Connector JSON-RPC Methods

OpenAI native connectors are workspace-scoped ChatGPT apps owned by `codex app-server`. They are experimental and disabled by default; set `COWORK_EXPERIMENTAL_OPENAI_NATIVE_CONNECTORS=1` to expose the desktop settings page and read the app-server-backed connector state. They also require an existing Codex app-server login. The connector controls below return an `openai_native_connectors` event inside `{ "event": ... }`.

- `cowork/connectors/openai-native/list`
  - Params: `{ "cwd"?: string }`
  - Result event: `{ "type": "openai_native_connectors", "connectors": OpenAiNativeConnector[], "enabledConnectorIds": string[], "authenticated": boolean, "message"?: string }`
  - Connector entries are derived from the Codex app-server mcpServerStatus/list `codex_apps` tool metadata (`connector_id`, `connector_name`, and `connector_description`) plus `config/read` app enablement flags.
- `cowork/connectors/openai-native/refresh`
  - Params: `{ "cwd"?: string }`
  - Result: same event shape as `list`, after re-reading Codex app-server MCP status and app config.
- `cowork/connectors/openai-native/setEnabled`
  - Params: `{ "cwd"?: string, "connectorId": string, "enabled": boolean }`
  - Result: same event shape as `list`, after writing `apps.<connectorId>.enabled` through Codex app-server config.

Cowork no longer injects a direct streamable HTTP MCP server at the ChatGPT Codex apps endpoint. Connector execution, connector discovery, and app enablement are delegated to `codex app-server`.

### Task mode JSON-RPC methods (Deprecated)

> **Deprecated.** Durable Task mode (`task/*` and the model's `createTask`, `taskUpdate`, and
> `reviewTask` tools) is deprecated and off by default. Do not build new features on top of this
> surface; it remains documented for compatibility with opt-in users and existing databases.
>
> **Feature flag.** When disabled, `task/*` methods are not registered and the router returns
> `methodNotFound` (`-32601`), and `createTask` is absent from the tool set. In the native desktop
> app, users can toggle `tasks` in **Settings → Desktop → Optional features** (in both development
> and packaged builds) unless overridden by `COWORK_ENABLE_TASKS` (`1` or `0`), which wins over the
> saved preference. The standalone server resolves `COWORK_ENABLE_TASKS` and skips local developer
> overrides when `COWORK_IS_PACKAGED=true`.

Task mode is an explicit, project-scoped work mode alongside standard chat. Creating a task creates a dedicated root session, but task-owned sessions are omitted from `thread/list` and workspace chat bootstrap results. Clients discover and open them through `task/*`; they may still use `thread/read`, `thread/resume`, and `turn/*` after obtaining a task thread's `sessionId` from the task record. Task-owned sessions must be preserved by clients outside ordinary chat-list reconciliation. Once a task reaches `completed`, `failed`, or `cancelled`, its task threads reject `turn/start` and `turn/steer` with `task_locked` until an explicit lifecycle operation (`task/reopen` or `task/retry`) moves it back into active work. That terminal rejection is server-authoritative and returned as a JSON-RPC error with code `-32600` plus `error.data: { "category": "task_locked", "source": "session", "lockKind": "terminal_task_thread", "taskId": string, "taskStatus": "completed" | "cancelled" | "failed" }`; clients should render the task read-only and offer only the matching lifecycle action. The model can create the same object with its one-shot `createTask` tool after collecting a complete brief. Successful chat promotion links the source session, locks that source chat until the task reaches `completed`, `failed`, or `cancelled`, and emits `task/created` so clients can switch to the task workspace. Active source-chat lock rejections use `error.data: { "category": "task_locked", "source": "session", "lockKind": "active_source_chat", "taskId": string, "taskStatus": TaskStatus, "taskTitle": string }`; clients should navigate to/open the active task instead of offering terminal Reopen/Retry actions.

Task terminalization is visible only after the coordinator has closed new write admissions and the
affected task-owned turns have settled. While that quiesce is pending, task-thread and source-chat
write attempts fail closed with the same structured `task_locked` data rather than racing against
the eventual terminal `task/updated` notification. A `turn/steer` request that was already accepted
for an active turn can still be dropped asynchronously if a task lock closes before the steer is
actually committed; in that case the request result stays accepted, but the conversation feed emits
one projected `error` item with `code: "task_locked"`, the original `clientMessageId`, the stable
`steerRequestId`, and the structured `data` described above. No
queued user message, referenced plugin context, history append, or provider continuation is committed
for that dropped steer batch.

Task RPCs are authorized in the harness/server. Read-only task methods require the same
conversation-history permission as `thread/list` and `thread/read`; mutating task methods require
both conversation access and turn-start access. An omitted `cwd` resolves to the canonical active
workspace, and a provided `cwd` must resolve to that same canonical active workspace or, in desktop
relay mode, an exact desktop-persisted workspace path. In all cases, the resolved task workspace
must have `workspaceKind` `project`. `oneOffChat` workspaces enter Task mode only through the
ordinary chat-to-task promotion flow, which links and locks the source chat. Task RPCs reject
outside directories, project-local chat aliases, symlink aliases, drive-relative inputs, and task or
artifact IDs whose stored workspace does not match the authorized request context. Workspace-kind
classification canonicalizes the configured home, global one-off chat root, and requested workspace
path before applying the `~/.cowork/chats` rule, so filesystem aliases such as symlinked homes do
not turn hidden one-off chat directories into generic project workspaces. Legacy desktop records
whose `project` kind was defaulted from an omitted `workspaceKind` are still classified by path;
only an explicitly persisted `workspaceKind: "project"` preserves an intentional promoted project
under the one-off chat root.

Every mutation after creation carries `expectedRevision`. A stale revision fails with a structured conflict containing the current task revision so clients can reload rather than overwrite concurrent work.

Requests:

- `task/create` — params `{ cwd?, idempotencyKey, title, objective, context, requirements, workItems, decisions?, reviewRequired?, reviewRounds?, provider?, model? }`; creates a validated full plan directly in `working` state and returns `{ task, thread }`. `reviewRounds` is the required minimum, accepts integers from 0–10, and defaults to 3. `requirements` must include an `acceptance_criterion`; work-item keys must be unique, dependencies must be acyclic, and at least one work item must declare an expected output. `cwd` must resolve to an authorized project workspace, and the request awaits startup readiness before creating anything — call `cowork/creation/preflight` with `kind: "task"` first to surface both as fixable preconditions.
- `task/list` — params `{ cwd? }`; result `{ tasks, total }`
- `task/read` — params `{ cwd?, taskId }`; result `{ task }`
- `task/updateBrief` — params `{ cwd?, taskId, expectedRevision, title?, objective?, requirements? }`; result `{ task }`
- `task/updateGraph` — params `{ cwd?, taskId, expectedRevision, workItems }`; reconciles the validated dependency graph by stable work-item IDs and returns `{ task }`; this is a trusted user/admin graph edit with no task-thread identity, so explicit `status` fields are accepted as operator overrides, compatible updates preserve ownership, evidence, artifact links, thread links, and active artifact revision rows, terminal statuses (`blocked`, `done`, `abandoned`) clear active work-item claims, status overrides do not complete the task or bypass the separate completion/review gates, and removing or rekeying active revision work rejects atomically
- `task/workItem/claim` — params `{ cwd?, taskId, expectedRevision, workItemId, taskThreadId }`; atomically claims one work item for one task thread
- `task/workItem/mark` — params `{ cwd?, taskId, expectedRevision, workItemId, status, completionEvidence? }`; result `{ task }`
- `task/decision/record` — params `{ cwd?, taskId, expectedRevision, question, resolution, source?, scope?, confidence?, supersedes? }`; result `{ task }`
- `task/questions/resolve` — params `{ cwd?, taskId, expectedRevision, answers }`, where `answers` contains 1–3 `{ questionId, optionId }` or `{ questionId, text }` entries; records the answers atomically and returns `{ task, resumeStatus }`, with `resumeStatus` equal to `queued`, `steered`, `not_needed`, or `failed`
- `task/blocker/report` — params `{ cwd?, taskId, expectedRevision, description, blocking, workItemId? }`; result `{ task }`
- `task/blocker/resolve` — params `{ cwd?, taskId, expectedRevision, blockerId }`; result `{ task }`
- `task/artifact/register` — params `{ cwd?, taskId, expectedRevision, path, title, kind, artifactId?, baseVersionId?, changeSummary?, workItemId?, provenance? }`; captures immutable bytes from a workspace-contained path as a new logical artifact or version and returns `{ task }`; completed, cancelled, and failed tasks reject registration
- `task/artifact/read` — params `{ cwd?, taskId, artifactId }`; lazily captures a baseline for legacy artifacts when necessary and returns `{ detail }`; requires both `conversations` and `turns`; completed, cancelled, and failed tasks remain readable but do not create new baselines
- `task/artifact/version/capture` — params `{ cwd?, taskId, artifactId, expectedRevision, changeSummary? }`; explicitly captures externally edited live bytes and returns `{ task, detail }`; completed, cancelled, and failed tasks reject capture
- `task/artifact/version/compare` — params `{ cwd?, taskId, artifactId, baseVersionId, targetVersionId }`; returns `{ comparison }` with bounded text, DOCX, PPTX, XLSX, or binary changes
- `task/artifact/version/preview` — params `{ cwd?, taskId, artifactId, versionId }`; returns `{ versionId, preview }` from immutable historical bytes
- `task/artifact/version/restore` — params `{ cwd?, taskId, artifactId, versionId, expectedRevision }`; verifies the live fingerprint, restores the selected bytes as a new draft version, and returns `{ task, detail }`; completed, cancelled, and failed tasks reject restore before file bytes change
- `task/artifact/version/accept` — params `{ cwd?, taskId, artifactId, expectedRevision, versionId? }`; records the accepted version and returns `{ task, detail }`; completed, cancelled, and failed tasks reject accept
- `task/artifact/revision/start` — params `{ cwd?, taskId, artifactId, baseVersionId, expectedRevision, instruction }`; creates one focused revision work item and task thread for the artifact and returns `{ task, detail, revision, thread }`; completed, cancelled, and failed tasks reject revision starts before artifact or thread state changes
- `task/thread/create` — params `{ cwd?, taskId, expectedRevision, title, workItemId?, provider?, model? }`; result `{ task, thread }`; completed, cancelled, and failed tasks reject new thread creation until `task/reopen` or `task/retry` returns them to `working`
- `task/proposeCompletion` — params `{ cwd?, taskId, expectedRevision, summary, caveats? }`; validates plan, evidence, live artifact files, required independent review rounds, and implemented feedback, then moves the task to `awaiting_review` when user review is required
- `task/accept` — params `{ cwd?, taskId, expectedRevision }`; revalidates fresh independent review fingerprints against the current live delivery state when review rounds are required, bulk-accepts eligible latest artifact drafts, and completes an `awaiting_review` task
- `task/requestChanges` — params `{ cwd?, taskId, expectedRevision, feedback }`; returns an `awaiting_review` task to working state and rejects every other lifecycle state; stale `expectedRevision` conflicts are reported before lifecycle-state validation
- `task/cancel` — params `{ cwd?, taskId, expectedRevision, reason? }`; cancels the task and interrupts its live task threads
- `task/reopen` — params `{ cwd?, taskId, expectedRevision, reason? }`; explicitly reopens a completed or cancelled task. If unresolved blocking questions or active blocking issues remain, the reopened task returns as `blocked` until those blockers are resolved.
- `task/retry` — params `{ cwd?, taskId, expectedRevision }`; retries a failed task in its existing primary thread and returns `{ task, retryStatus }`, where `retryStatus` is `queued`, `steered`, or `failed`

Task records contain the durable brief, requirements, task threads, dependency-aware work items, decisions, queued questions, logical artifacts, blockers, semantic activity, latest checkpoint, and `reviewRounds`. Summaries expose `pendingQuestionCount` and `blockingQuestionCount`; full records expose each question's urgency, options, default, provisional decision, answer, and resolution status. Artifact bytes are immutable, content-addressed objects under `~/.cowork/artifacts`; SQLite stores version lineage, independent review rows, provenance, and active revision ownership. The workspace path remains the live editable copy. The coordinator owns lifecycle transitions; an agent proposes changes through the task directive tool but cannot bypass revision, evidence, dependency, ownership, fingerprint, question, review, or artifact checks. Thread-scoped `update_plan` directives that carry status-bearing or otherwise mutated work items must come from a task member thread, cannot mutate, remove, or rekey work assigned or claimed by another thread, cannot remove incomplete dependencies from existing work, cannot advance dependency-gated statuses while prerequisites are incomplete, cannot mark work `done` without existing completion evidence, and reject atomically before writing activity or idempotency receipts. Artifact revision outcomes may close their revision row and update artifact/work-item state, but they advance the task only by reusing the ordinary coordinator completion gates for the exact current material. Late callbacks for closed or terminal revisions are inert snapshots, and a cancelled/failed/completed task stays terminal until `task/reopen` or `task/retry`. Plan updates are prevalidated and persisted atomically with compatible work items reconciled in place; invalid graphs or active-revision rekeys leave the brief, plan, revisions, activity, and task revision unchanged. Completed, cancelled, and failed tasks are read-only for fresh taskUpdate directives and server mutation routes; replaying an already-recorded directive idempotency key is accepted without mutation so in-flight retries remain safe. Fresh directives are serialized with lifecycle transitions, and automatic post-turn task checkpoints are skipped after terminal states unless they are part of the directive that finalized the task. `task/reopen` and `task/retry` are the only APIs that return terminal tasks to an active state; `task/reopen` may restore `blocked` when unresolved blocking input or issues still need user action. An error from the primary task thread moves an active task to `failed`; server startup also reconciles older `working` tasks whose persisted primary session already ended in an error. Retrying preserves the task brief, work graph, decisions, artifacts, and thread history.

New tasks require a minimum of three independent model review rounds by default. In a task thread, the task-only `reviewTask` tool first captures the current material fingerprint from the coordinator, then spawns a fresh read-only `reviewer` agent using the configured preferred child model (or an explicitly requested model). Its briefing includes the authoritative objective, acceptance criteria, work evidence, artifacts, and prior review responses. The reviewer must inspect actual deliverables, probe for correctness and edge cases, identify shallow or placeholder work, run adversarial verification, and return `PASS`, `PARTIAL`, or `FAIL`. The tool carries the captured fingerprint through the internal `record_review` directive as `expectedMaterialFingerprint`; the coordinator rejects the review if the current material differs before the verdict is recorded, forcing a fresh reviewer pass over the changed state. Each accepted result is persisted in `task_reviews` with verdict, feedback, reviewer/provider/model provenance, round, reviewed task revision, and a deterministic material fingerprint/snapshot; task directive results include the durable review rows so task tools do not depend on the pruned activity projection. A matching `review_completed` activity row is still emitted for UI/audit display but is not the completion enforcement source. After the minimum is met, the task agent may run additional rounds when material findings, risky changes, or residual uncertainty warrant more assurance, up to a 10-round safety cap.

The material review fingerprint is centralized in the coordinator policy and excludes volatile timestamps, checkpoints, and cosmetic activity. It binds completion eligibility to objective/context, active requirements and acceptance criteria, work-plan status/dependencies/evidence/expected outputs, active decisions/questions/blockers relevant to acceptance, each artifact's manifest plus current version/hash/revision state, and the current live workspace file for every registered artifact. Live artifact file evidence includes the workspace-confined canonical relative target, SHA-256, and byte size. Review recording, completion proposal, and final task acceptance all resolve artifact paths through the same workspace boundary checks and reject missing, unreadable, non-file, or symlink-escaped artifacts instead of treating old version rows as sufficient. `task/proposeCompletion` rechecks the material fingerprint before entering `awaiting_review`; `task/accept` revalidates reviewed material again before completion when independent rounds are required and returns stale reviewed tasks to `working` when possible so a fresh independent pass plus proposal can cover the new fingerprint. Legacy databases gain an empty `task_reviews` table during migration; historical `review_completed` activity is preserved for audit display but is not silently trusted as a current pass.

`PARTIAL` and `FAIL` results block the next review round. The primary agent must implement and verify the findings, refresh affected artifacts, and submit the taskUpdate `address_review` directive with the review ID and concrete implementation evidence; this records the implementation response in `task_reviews` and persists `review_addressed` activity. Addressing feedback never converts the review to PASS. A new independent reviewer agent is then required for the next round. `task/proposeCompletion` rejects tasks until all configured rounds have fresh PASS rows on the exact current material fingerprint, no non-pass review feedback is unresolved, and the latest durable review for the task is a PASS for that fingerprint. Later optional FAIL/PARTIAL results block completion even after the minimum was previously met. Material task or artifact changes after a PASS invalidate the pass until the current fingerprint is reviewed again. `reviewRequired` remains the separate final user-acceptance gate; setting it to false does not disable independent review rounds. Set `reviewRounds` to `0` explicitly to disable the model review loop.

Task-mode agents request durable input with the `taskUpdate` directive `request_input`; the synchronous chat `AskUserQuestion` tool is not exposed in task threads. One directive may bundle 1–3 related questions. A non-blocking question must include a reversible `defaultAction`; the coordinator records that default as a provisional agent decision and lets the current turn continue. A later user answer supersedes the provisional decision. If delivery is proposed before the user answers, remaining non-blocking questions resolve to their recorded defaults.

A blocking question must use urgency `now`. Persisting it moves an active task to `blocked` and stops the model loop after the directive tool result has been saved. Partial answers remain valid, but the task stays blocked while any blocking question or explicit blocking issue remains. Resolving the final blocking question moves the task to `working` and automatically continues the primary task thread: an active turn is steered, while an idle thread receives a new visible continuation turn. Cancelling a task dismisses its pending questions; unresolved blocking questions prevent completion.

If the automatic continuation fails, the answers and their decisions remain saved. The coordinator quiesces the task's live threads and transitions the task to `failed`, retaining `input_resume_failed` activity for audit. The corresponding `status_changed` activity has a JSON `detail` of `{ "kind": "input_resume_failed", "message": "..." }`. Clients can identify the current input-resume failure by reading only the most recent status change while the task is `failed`, so an earlier failure does not survive a retry or supersede a later unrelated failure. Retry through `task/retry` using the fresh revision; do not submit the resolved answers again. The retry continues the existing primary thread with the saved answers and authoritative task context. An immediate dispatch failure returns the fresh failed task with `resumeStatus: "failed"`; a failure after a `queued` response is delivered through `task/updated`.

Artifact comparisons cap detailed changes at 10,000 while preserving aggregate counts. Unsupported or corrupt Office packages return a binary comparison or preview with explicit warnings instead of discarding either version. A live-file fingerprint conflict is returned as structured JSON-RPC error data with category `artifact_conflict`; clients must offer capture/reload rather than silently overwrite external edits.

Notifications:

- `cowork/workspace/fileChanged` — params `{ cwd, kind, path, version }`; invalidates versioned file resources after workspace mutations
- `cowork/lead/updated` — params `{ lead }`; emitted after a lead is created, updated, or has a linked folder added/removed
- `cowork/lead/deleted` — params `{ leadId }`; emitted after a lead is deleted
- `task/created` — params `{ cwd, task, sourceSessionId, takeover, workspaceDisposition }`; `workspaceDisposition` is `existing_project` or `promote_one_off`
- `task/updated` — params `{ cwd, task }`
- `task/activity` — params `{ cwd, taskId, activity }`
- `task/checkpointCreated` — params `{ cwd, taskId, checkpoint }`

Task notifications are fan-out filtered by workspace subscription and task read permission. A
recipient without conversation access for that workspace receives no task existence, ID, summary,
question, approval, artifact, thread, checkpoint, or workspace metadata through task
notifications. A successful authorized request against a project task workspace subscribes that
connection to task notifications for that workspace; these task subscriptions are additive and
idempotent across multiple authorized project workspaces on the same connection, and disconnecting
removes every membership. This is separate from `cowork/control/event`, whose workspace-control
subscription remains scoped to the latest requested workspace and includes `agent_profiles_catalog` refreshes with `cwd`, `sessionId`, and `catalog`.

### Creation readiness

Clients should call `cowork/creation/preflight` before creating a chat thread or a task. The method
validates the selected workspace and the dependencies required to start work without mutating thread
or task state.

- params: `{ kind: "chat" | "task", cwd?, provider?, model? }`
- result: `{ ready, checks }`
- each check is `{ id, status: "ok" | "pending" | "blocked", message, repairAction? }`
- check ids are `project_access`, `provider_connected`, `model_available`, `credentials`, and
  `runtime_ready`
- repair actions are typed as `connectProvider`, `openProviderSettings`, `startLmStudio`, or
  `installCodexRuntime`

For chat preflight, omitted `provider` and `model` use the server configuration defaults. The
provider catalog, enabled model preferences, credentials, global startup state, and provider-specific
runtime state are evaluated together.

Task preflight runs the same checks as chat — a task turn executes through the same provider, model,
and runtime — and adds no task-only check id. It differs in one place: `project_access` applies the
same authorization `task/create` applies, so a `cwd` that is not an authorized _project_ workspace
(a one-off quick chat workspace, for example) is reported as `blocked` here instead of failing at
`task/create`. Pass the same `provider`/`model` you intend to pass to `task/create`; omit both when
you intend to let the server defaults apply.

`ready` is true when no returned check is `blocked`. A blocked result is an expected, actionable
product state and is returned as a successful JSON-RPC result rather than an error.

`pending` is reserved for work the server finishes on its own, and never gates creation. Today the
only pending check is `runtime_ready` while the server's startup bootstrap (Cowork runtime download
and install, default skills, system prompt preload) is still running; its `message` names the
current step, for example `Downloading the Cowork runtime — 62%.`. `turn/start`, `turn/steer`,
`command/execute`, and `task/create` already await startup readiness before touching a session, so a
client may start a chat or a task during this window and the server queues the work. Clients should
present pending checks as progress rather than as a failure, and re-poll until the check clears.

### Core JSON-RPC notifications currently available

- `thread/started`
- `thread/closed`
- `turn/started`
- `item/started`
- `item/reasoning/delta`
- `item/agentMessage/delta`
- `item/completed`
- `turn/completed`
- `serverRequest/resolved`
- `cowork/session/settings`
- `cowork/session/info`
- `cowork/session/configUpdated`
- `cowork/session/config`
- `cowork/session/usage`
- `cowork/session/steerAccepted`
- `cowork/session/turnUsage`
- `cowork/session/budgetWarning`
- `cowork/session/budgetExceeded`
- `cowork/session/agentList`
- `cowork/session/agentSpawned`
- `cowork/session/agentStatus`
- `cowork/session/agentWaitResult`
- `cowork/session/workflowProgress`
- `cowork/session/backupState`
- `cowork/agentProfiles/catalog`
- `cowork/control/event`
- `cowork/log`
- `cowork/todos`
- `workspace/listChanged`
- `cowork/workspace/fileChanged`
- `cowork/lead/updated`
- `cowork/lead/deleted`
- `error`
- `task/created`
- `task/updated`
- `task/activity`
- `task/checkpointCreated`

### Server-initiated JSON-RPC requests currently available

- `item/tool/requestUserInput`
- `item/commandExecution/requestApproval`
- `cowork/view/show`

### JSON-RPC replay and read model

- `thread/list` now returns `messageCount` and `lastEventSeq` on every thread summary
- `thread/read.coworkSnapshot` is the authoritative projected-feed hydration payload for UI clients and matches live `turn/*` + `item/*` ordering
- `thread/read` can return a journal-projected `turns` array when `includeTurns: true`
- `thread/hydrate` returns the same payload as `thread/read` (thread summary, turns, and snapshot) without subscribing the client to live thread events. Optional `afterSeq` skips journal events up to and including that cursor when building the `turns` array (useful for pull-based catchup); `journalTailSeq` is returned when `includeTurns: true` so callers can advance the cursor. Ideal for lightweight previews.
- `thread/resume` accepts `afterSeq` to replay journaled notifications after a known cursor, then reattaches the live thread sink so reconnecting clients do not receive the same journaled events twice. The result includes `replayHealth: { trusted, snapshotRequired, reason, tailSeq, failedWriteCount, droppedEventCount }`; when `snapshotRequired` is true, clients must treat the stream as discontinuous and call `thread/read` to refresh `coworkSnapshot`.
- Recent `serverRequest/resolved` notifications replay independently of `afterSeq` for the bounded response-receipt horizon. Their optional `response` is `{ kind: "ask", answer }` or `{ kind: "approval", approved }`; clients may use the request ID alone to settle the exact interaction.
- Resumed live streams preserve the active turn's assistant, reasoning, and tool occurrence IDs. Buffered cursorless replay and subsequent live events use their respective projection states; previous-turn answers are never used to seed a new turn.
- `thread/unsubscribe` returns an unsubscribe status and emits `thread/closed` with `{ threadId }` after the connection is detached from a live subscription
- `cowork/workspace/bootstrap` returns persisted and live threads for a workspace plus workspace control state; used by desktop/mobile clients on initial load
- `cowork/workspace/spreadsheet/workbook` returns full workbook snapshots for embedded spreadsheet editors while preserving native workbook objects in the source file.
- `cowork/workspace/spreadsheet/version` returns a cheap workbook file fingerprint so embedded editors can detect external file updates.
- `cowork/workspace/spreadsheet/patch` batches editor value and formatting saves through the same lossless XLSX patch path.
- Cowork persists canonical thread journal events in sqlite so reconnect / restart replay is no longer limited to an in-memory socket buffer

### Projected Conversation Contract

Harness-projected conversation items are now the only supported UI rendering contract for live chat and hydration:

- live updates: `turn/*` + `item/*`
- hydration: `thread/read.coworkSnapshot`

UI clients should render chat from projected items (`item/*` notifications); the server no longer emits provider-specific session event payloads for chat presentation.

`item/started` and `item/completed` carry a discriminated `item` union. `turnId` is nullable so the harness can project feed items that are not owned by a model turn.

Projected item kinds:

- `userMessage`
- `agentMessage`
- `reasoning`
- `toolCall`
- `system`
- `log`
- `todos`
- `error`

Non-turn feed items such as `system`, `log`, and `todos` are emitted with `turnId: null`. `error`
items emitted while a turn is active carry that turn's `turnId`, linking a `turn/completed` with
`status: "failed"` to its cause and keeping the error visible in journal-backed `thread/read`
reconstruction (which drops items without a `turnId`); errors raised outside any turn still use
`turnId: null`.
Projected `error` items include optional `data` when the underlying session error carried structured
data. For `task_locked`, this is the same `lockKind`/`taskId`/`taskStatus` contract returned on
direct JSON-RPC errors, so clients that render only `item/*` notifications or hydrated
`thread/read.coworkSnapshot` items can still distinguish terminal task-thread locks from active
source-chat locks.

Ask/approval prompts still arrive as server requests, but the harness also emits matching projected `system` feed items so snapshots and live feeds stay aligned.

`item/completed` is the latest snapshot for that projected item id. A `toolCall` can have several such updates. The harness groups streamed argument fragments into previews, so clients should replace the preview rather than concatenate it. Approval, completion, and error snapshots include the latest available arguments.

### JSON-RPC error codes

| Code     | Name                 | Meaning                                                                   |
| -------- | -------------------- | ------------------------------------------------------------------------- |
| `-32700` | `parseError`         | Malformed JSON frame                                                      |
| `-32600` | `invalidRequest`     | Message is not a valid JSON-RPC-lite envelope                             |
| `-32601` | `methodNotFound`     | No handler registered for the requested method                            |
| `-32602` | `invalidParams`      | Missing or invalid parameters for the method                              |
| `-32603` | `internalError`      | Unexpected server-side error while handling the request                   |
| `-32001` | `serverOverloaded`   | Bounded-queue overload; retryable with backoff (see below)                |
| `-32002` | `notInitialized`     | Request arrived before the `initialize`/`initialized` handshake completed |
| `-32003` | `alreadyInitialized` | A second `initialize` was received on an already-initialized connection   |

Terminal task-thread `turn/start` and `turn/steer` rejections use `-32600` with structured
`error.data` `{ "category": "task_locked", "source": "session", "lockKind": "terminal_task_thread",
"taskId": string, "taskStatus": "completed" | "cancelled" | "failed" }`. Clients should treat this
as a read-only task lifecycle state, not as a transient transport failure. Source chats locked by an
active promoted task use `lockKind: "active_source_chat"` plus the active `taskId`, `taskStatus`, and
`taskTitle`; clients should route users to the active task rather than rendering terminal lifecycle
actions.

`turn/start` on a thread whose provider is `lmstudio` is rejected with `-32600` before the message
reaches the session when the configured LM Studio server is not reachable. The rejection carries
structured `error.data` `{ "reason": "lmstudio_unreachable", "provider": "lmstudio", "baseUrl":
string, "installed": boolean, "canAutoStart": boolean }`. Because the message never entered the
session, the send is retry-safe: clients should keep the optimistic user message, offer to start LM
Studio via `cowork/provider/lmstudio/local/start`, and re-issue `turn/start` with the **same**
`clientMessageId` once the server is running.

### JSON-RPC overload behavior

Cowork reserves JSON-RPC error code `-32001` for bounded-queue overload handling:

```json
{ "id": 42, "error": { "code": -32001, "message": "Too many in-flight JSON-RPC requests" } }
```

Clients should treat this as retryable and use backoff with jitter.

### Structured `error.data` categories

Domain errors use the standard JSON-RPC codes plus a `category` in `error.data`:
`task_locked`, `revision_conflict`, `artifact_conflict`, `permission_denied`,
`interaction_response_not_found`, `interaction_response_conflict`,
`interaction_response_invalid`, and `interaction_response_not_pending`. Task errors may also
include `expectedRevision`/`currentRevision` or artifact digests.

Client replies to server requests must be a JSON-RPC result. File-approval and command-approval
prompts accept `{ "decision": "accept" | "decline" }`, `{ "approved": boolean }`, or a bare
boolean; user-input prompts accept `{ "answer": string, "skipped"?: boolean }`. An `{"error": ...}`
member is treated as a malformed reply and the prompt is re-issued.

## JSON-RPC method and notification reference

The remainder of this document describes the JSON-RPC method and notification payloads.

## Contents

- [Connection](#connection)
- [Protocol negotiation](#protocol-negotiation)
- [JSON-RPC-lite overview](#json-rpc-lite-overview)
- [Cowork JSON-RPC control namespace](#cowork-json-rpc-control-namespace)
- [Projected Conversation Contract](#projected-conversation-contract)
- [JSON-RPC method and notification reference](#json-rpc-method-and-notification-reference)
- [Shared Types](#shared-types)
- [Session event payload shapes](#session-event-payload-shapes)

## Protocol v7 Notes

Changes in `7.56`:

- Added the off-by-default **Leads (Alpha)** protocol methods: `cowork/lead/list`, `cowork/lead/get`, `cowork/lead/create`, `cowork/lead/update`, `cowork/lead/delete`, `cowork/lead/folder/add`, and `cowork/lead/folder/remove`, plus broadcast notifications `cowork/lead/updated` (`{ lead }`) and `cowork/lead/deleted` (`{ leadId }`). Existing `Thread`, `Workspace`, `SessionConfig`, and `ProviderId` wire structs are unchanged.

Changes in `7.55`:

- The provider `grok-build` is added, with `providerOptions["grok-build"].reasoningEffort`. Only the Blood server offers it. `cowork/provider/auth/authorize` with `methodId: "oauth_cli"` returns the page to sign in on. `cowork/provider/auth/callback` waits a few seconds and, while the user has not finished, answers `ok: false` with `mode: "oauth_pending"`; the client may ask again. The server also finishes the sign-in by itself and then broadcasts `provider_catalog`. A callback with `methodId: "oauth_glance"` answers at once, and one with `methodId: "oauth_cancel"` gives up a sign-in that still waits for the user. `cowork/provider/auth/logout` forgets the saved key on this computer.
- Mobile clients that identify as `cowork-mobile` version `0.1.0` get provider lists and `providerOptions` without `grok-build`, which their strict schemas refuse.

Changes in `7.54`:

- The server asks a desktop client with `cowork/view/show` to open a file beside the chat, at a page, cells, a slide, lines, or a passage. The client replies `shown`, `opened`, `offered`, `later`, or `failed`. The request is not a question and is never replayed.

Changes in `7.53`:

- `cowork-server` asks for its access token on loopback too. A client that starts the server reads `browserAccessToken` from `server_listening` and sends it with every connection and request.
- `cowork/workspace/office/open` accepts `includeFile` and returns the whole file in `file`. `cowork/workspace/office/save` accepts the edited file in `file`. For a presentation, `saveAs` can change between the PowerPoint types. `.doc`, `.rtf`, and `.odt` files open with `includeFile` and are saved as a new `.docx` or `.docm`.
- `cowork/workspace/office/open` and `save` take old presentations (`.ppt`, `.pps`, and `.pot`). They are saved as new files.
- `cowork/workspace/spreadsheet/patch` accepts the operations `edit`, `restore`, and `replace`, and returns the `version` of the written file.
- `cowork/workspace/spreadsheet/patch` accepts `saveAs` for a new file next to the original, and the engine operation `change_macros`.
- `cowork/workspace/spreadsheet/patch` with `saveAs` also takes `.xls`, `.xlt`, `.xla`, `.xlsb`, and `.ods` files, and `restore` or `replace` for the whole new file. `workbook` and `version` read these files too.
- Removed the LibreOffice runtime check. Cowork draws and converts Office files itself.
- A skill of an installed plugin has `replacedBy` when Cowork uses a built-in skill instead of it. A plugin in `cowork/marketplaces/detail` has `builtIn: true` when the built-in skills cover it, and `availablePlugins` leaves it out.

Changes in `7.52`:

- `turn/interrupt` accepts an optional `turnId` and ignores a request whose turn is no longer the current one.
- A turn that stops at its step limit reports it with an `error` item.

Changes in `7.51`:

- `cowork/workspace/office/open` and `cowork/workspace/office/save` add versioned DOCX and PPTX editing and non-overwriting Save As.
- `antigravity-acp` follows the latest release from the official update manifest (no repo-pinned release version), restricting official downloads to HTTPS on Google's release hosts and SHA-512 verifying archives before extraction. `cowork/provider/catalog/read` with `refresh: true` (or an expired 24-hour cache) also queries the installed `agy` runtime over ACP for its current models, reasoning levels, and image-input capability, and accepts an optional `provider` ID to limit live discovery and native-login probes to that single provider (returning cached or static entries for others).

Changes in `7.50`:

- Threads add project membership, custom sections, and a persistent manual unread marker.
  `thread/project/set`, `thread/unread/set`, `thread/section/set`, `thread/section/upsert`,
  and `thread/section/delete` are registered; project moves never change tool execution cwd.
- `thread/list` and `cowork/workspace/bootstrap` accept optional `projectId` and return the
  project's ordered `sections` and thread organization metadata.

Changes in `7.49`:

- `ping` and the legacy `cowork/mcp/list` alias are now registered methods. `ping` takes no
  params and returns `{}`.
- The `harnessContext` notification was removed from the notification list; it was declared
  but never emitted. The `get` and `set` methods still return the event.
- `cowork/control/event` now documents the `mcp_server_auth_result` broadcast.
- `cowork/provider/auth/setApiKey` requires `methodId`; the undocumented `key` alias for
  `apiKey` is gone.
- `task/create` and `task/decision/record` no longer require fields the server defaults
  (`decisions`, `reviewRequired`, `reviewRounds`, `source`, and item-level defaults).
- `cowork/skills/install` declares `selectedSkillNames`/`overwrite`, `cowork/session/agent/spawn`
  declares `systemPromptSuffix`, `thread/start` declares `creationKey`, and `turn/start` input
  parts declare the accepted `input_text`, `mention`, and path-only `file` variants.
- `turn/steer` and `turn/interrupt` validate the thread and subscribe the connection, matching
  `turn/start`.
- Frame limits are 40 MiB for WebSocket messages and 140 MiB for `POST /rpc` bodies, sized for the
  25MB inline-attachment and 100MB upload budgets after base64 encoding.

Changes in `7.48`:

- `cowork/provider/runtime/status` for `antigravity-acp` reports `source: "system"` when a
  compatible installed `agy` (>= 1.5.0) is used, and `pinnedVersion` is the latest release known
  from the official update manifest rather than a repo-side pin. `checkLatest: true` refreshes
  that manifest. Managed installs resolve version, URL (restricted to HTTPS on Google's release
  hosts for the official source), and SHA-512 from the manifest and verify the archive before
  extraction or execution. `COWORK_ANTIGRAVITY_ACP_RUNTIME=auto|system|managed` selects the
  source, `COWORK_ANTIGRAVITY_ACP_VERSION` optionally selects an exact managed release (empty or
  `latest` tracks the manifest), and `COWORK_ANTIGRAVITY_MANIFEST_BASE_URL` overrides the
  manifest base URL.
- For a Gemini API key or Google Cloud Application Default Credentials (`AGY_ADC_AUTH=true`),
  Cowork runs `agy` with an isolated `--gemini-dir`.

Changes in `7.47`:

- `turn/steer` now claims `clientMessageId` with an exact payload fingerprint and returns a stable
  `steerRequestId`; exact response-loss retries replay the original acceptance without duplicating
  guidance.
- Accepted queued steers carry both identifiers through materialization or a projected dropped-steer
  error. A drop releases the provisional claim so the exact client submission remains retryable.

Changes in `7.46`:

- Added negotiated `toolRetryLineage` support. Opted-in clients may send exact failed projected
  tool item IDs in `turn/start.retry`; confirmed replacements carry additive `retryOf` lineage
  through live notifications and persisted snapshots. Legacy clients retain the prior strict wire
  shape.

Changes in `7.45`:

- Added `thread/fork` for creating seeded thread forks, optionally in managed git worktrees under `~/.cowork/worktrees`. Forking requires both the `turns` and `conversations` permissions on the mobile H3 transport.

Changes in `7.44`:

- Added `thread/pinned/set` and `thread/archived/set` for server-persisted thread metadata. Metadata setters require both the `turns` and `conversations` permissions on the mobile H3 transport and return thread summaries with optional `pinned`, `pinnedAt`, `archived`, and `archivedAt` fields.

Changes in `7.43`:

- Added `cowork/provider/lmstudio/local/status` returning `{ status }` with `installed` (LM Studio's
  bundled `lms` CLI is present), `running` (the configured base URL answered an HTTP probe),
  `baseUrl`, `canAutoStart` (installed and the base URL is loopback), optional `cliPath`/`message`,
  and `checkedAt`.
- Added `cowork/provider/lmstudio/local/start` which runs `lms server start` headlessly against the
  loopback base URL and polls until the server is reachable (default 20s, `timeoutMs` up to 60s).
  Returns `{ status }` with `ok`, `installed`, `running`, `baseUrl`, and optional `message`;
  failures are reported as `ok: false` rather than JSON-RPC errors. Non-loopback base URLs are
  rejected with `invalidParams`.
- `turn/start` rejects with structured `error.data` (`reason: "lmstudio_unreachable"`) before the
  message reaches the session when the thread's provider is `lmstudio` and the local server is
  unreachable, so clients can offer to start LM Studio and retry with the same `clientMessageId`.
  See [JSON-RPC error codes](#json-rpc-error-codes).

Changes in `7.41`:

- Added `cowork/agentProfiles/workspaceAvailability/set` to disable or re-enable a global subagent profile for a single workspace. Catalog entries expose the per-workspace state as `workspaceDisabled`, and workspace-disabled profiles are excluded from `effectiveProfiles` and spawn resolution for that workspace.

Changes in `7.40`:

- `thread/start` accepts stable `clientThreadId` for idempotent desktop draft-thread retries, and `thread/resume` / `thread/read` / `thread/hydrate` include `replayHealth` so clients can force a snapshot refresh when journal replay is degraded or the cursor is beyond the tail.
- Added `cowork/runtime/diagnostics/read` for send-queue drops/depth, journal write health, and session DB write-lock counters.

Changes in `7.39`:

- Terminal task-owned threads now return structured `task_locked` JSON-RPC error data for
  `turn/start` and `turn/steer`, including after reconnect/restart. Active source-chat task locks
  are disambiguated from terminal task-thread locks with `lockKind`. Terminal transitions also
  interrupt live task-thread turns before late output or tool writes are projected.

Changes in `7.38`:

- Added `task/retry` to resume a failed task in its existing primary thread without discarding completed work or artifacts.
- Primary task-thread errors now transition active tasks to `failed`, and persisted errored runs are reconciled on server startup so clients can offer retry.

Changes in `7.37`:

- Added the one-shot `createTask` model tool and bundled `/task` skill for chat-to-task promotion with a complete initial plan.
- Added `command/list` and `command/execute` so thin clients invoke slash commands through the harness.
- Added `task/created` takeover notifications, source-chat locking, and promotion of one-off chat workspaces into persistent projects.

Changes in `7.36`:

- Added explicit project Task mode with `task/*` lifecycle, brief, work-graph, decision, blocker, artifact, review, and task-thread controls.
- Task-owned sessions are intentionally excluded from ordinary chat listings and workspace bootstrap thread lists. Standard chats are not auto-promoted or wrapped in task state.
- Added semantic task notifications and coordinator checkpoints so clients can resume long-running work without replaying chat history.

Changes in `7.35`:

- Added user-created subagent profile controls: `cowork/agentProfiles/catalog/read`, `cowork/agentProfiles/upsert`, `cowork/agentProfiles/delete`, and `cowork/agentProfiles/copy`. Catalog snapshots use the `agent_profiles_catalog` event payload.
- `cowork/session/agent/spawn` and the `spawnAgent` tool now accept `profileRef`. Bare refs resolve by workspace-over-global precedence; scoped refs use `workspace:<id>` or `global:<id>`. `profileRef` wins over `role` when both are present.
- Child agent session metadata now persists a resolved profile snapshot so resumed child agents keep the prompt, tool, MCP, skill, model, and reasoning policy that existed at spawn time.
- Agent profile catalogs now include the five built-in subagent templates as editable global entries. The built-in `default` profile is labeled Main Agent and marked locked so clients keep it enabled.
- `cowork/session/defaults/apply.config` now accepts global advanced-memory defaults: `advancedMemory`, `memoryGenerationModel`, and `clearMemoryGenerationModel`. `memoryGenerationModel` may be a same-provider model id or a full `provider:modelId` ref; the clear flag removes the persisted generation-model override and resumes inheritance.

Changes in `7.34`:

- `cowork/session/agent/wait` now accepts `includeFinalMessage` and `includeReport`. The corresponding `agent_wait_result` event remains compact by default and includes `inspections` only when a caller requests full assistant text and/or parsed report diagnostics.
- `cowork/session/agent/inspect` now reports structured child-report diagnostics (`reportRequired`, `reportFound`, `reportValid`, `reportBlockCount`, and `reportDiagnostic`) alongside `parsedReport`.

Changes in `7.33`:

- Added a LibreOffice runtime check that returns `{ status }` for the managed headless LibreOffice launcher and can run a real PDF conversion smoke test with `smoke: true`. A missing or failing launcher means the active unified runtime must be reinstalled or rolled back; Cowork never falls back to host `soffice`.
- Runtime subprocesses now receive the harness-prepared tool environment so managed executables such as `soffice` resolve consistently across Antigravity, Codex app-server, and local tool execution.

Changes in `7.32`:

- Added JSON-RPC controls for the runtime-managed Codex app-server payload:
  - `cowork/provider/codexAppServer/status` returns `{ status }` describing the explicit override (`COWORK_CODEX_APP_SERVER_BIN`) or discovered system `codex` CLI (launched as `codex app-server --listen stdio://`), with `source` (`"override" | "system" | "missing"`), resolved `command`, `args`, detected `version`, and `message`.
  - `cowork/provider/codexAppServer/update` closes pooled Codex app-server processes and clears cached version probes. When an explicit override is set it returns `{ status }`; otherwise it returns `INVALID_REQUEST` because Cowork uses the system `codex` CLI and does not download a managed Codex app-server.
  - `cowork/provider/runtime/status` (`{ cwd?, provider, checkLatest? }`) and `cowork/provider/runtime/update` (`{ cwd?, provider, force? }`) report runtime status across `codex-cli`, `claude-sdk`, and `antigravity-acp`, returning `{ provider, status }`. Managed downloads apply to `claude-sdk`, `antigravity-acp` and `grok-build` (verified against repo-pinned SHA-256/SHA-512 checksums); `codex-cli` always uses the system `codex` CLI (or an explicit override) without downloading.

Changes in `7.31`:

- Workspace/session backups now default to disabled and are treated as advanced opt-in APIs.
- `cowork/backups/workspace/*` methods remain registered for compatibility, but return a `backup_error` when `backupsEnabled` is false instead of initializing backup state or scanning backup directories.
- Automatic post-turn checkpoints are skipped unless backups are enabled. Git workspaces should use git-native checkpointing (`git diff`, `git stash`, `git worktree`) by default.

Changes in `7.28`:

- New client message: `apply_session_defaults`.
- Clients can now apply provider/model, editable session defaults, and MCP enablement in one composite write instead of replaying `set_model`, `set_config`, and `set_enable_mcp` separately.
- The harness now serializes session-db bootstrap and write mutations across processes so desktop and CLI instances can safely share the same per-user SQLite database.

Changes in `7.30`:

- `agent_wait` now accepts optional `mode: "any" | "all"`. Omitted mode defaults to `"any"`.
- `agent_wait_result` now includes the resolved `mode`, always returns the latest known child status snapshot for every requested id, and includes `readyAgentIds` for the terminal subset even on timeout.

Changes in `7.29`:

- `thread/list`, `thread/start`, `thread/resume`, and `thread/read` thread payloads now include `messageCount` and `lastEventSeq` directly on the wire.
- Desktop clients should treat the thread list payload as authoritative for list badges and counters instead of backfilling from renderer cache.

Changes in `7.27`:

- `skills_catalog` may now include `clearedMutationPendingKeys` so clients can clear only the mutation spinners completed by that catalog refresh.

Changes in `7.26`:

- Added installation-based skills catalog messages/events for desktop skill management:
  - client: `skills_catalog_get`, `skill_installation_get`, `skill_install_preview`, `skill_install`, `skill_installation_enable`, `skill_installation_disable`, `skill_installation_delete`, `skill_installation_copy`, `skill_installation_check_update`, `skill_installation_update`
  - server: `skills_catalog`, `skill_installation`, `skill_install_preview`, `skill_installation_update_check`
- Legacy `list_skills`, `read_skill`, `disable_skill`, `enable_skill`, and `delete_skill` remain supported for backward compatibility.
- Skill mutations are now installation-based and are blocked while any live session in the same workspace is running.

Changes in `7.25`:

- New client message: `get_session_snapshot`.
- New server event: `session_snapshot`.
- `list_sessions` now accepts optional `scope: "all" | "workspace"`; `"workspace"` filters persisted root sessions to the requester session's current `workingDirectory`.
- Harness-owned session snapshots are now the authoritative desktop/thread hydration source. Renderer-local caches are warm-start only; `.cowork` plus websocket APIs remain canonical.
- Gemini `providerOptions.google` now exposes the provider-executed Interactions API tool surface: `nativeWebSearchTypes`/`nativeImageSearch`, `nativeUrlContext`, `nativeFileSearch`, and `nativeGoogleMaps`, plus remote MCP servers (`nativeMcpServer`/`nativeMcpServers`). MCP servers carry an endpoint, headers and a credential, so they are read only from the user config file or built-in defaults: the session and workspace config RPCs never set or report them: `cowork/session/defaults/apply` rejects a patch that carries one, `cowork/session/config/set` drops it, and a workspace `.cowork/config.json` cannot add one. A configured server is declared to Gemini only when the session's MCP permissions allow it (the same `enableMcp`, read-only role and profile `allowedMcpServers` rules as Cowork's own MCP tools; an unnamed server never matches an allowlist), so child agents whose role or profile forbids MCP get none. File Search, Maps, and MCP servers are explicit opt-ins; Gemini `code_execution` remains disabled in favor of the harness shell, and `computer_use` is not auto-enabled because it requires a client-side action execution/confirmation loop. Image-search grounding is model-gated: text-oriented models such as `gemini-4-neon` use web search rather than receiving an unsupported `image_search` tool type.

Changes in `7.24`:

- `set_config.config.providerOptions.google.thinkingConfig.thinkingLevel` and `session_config.config.providerOptions.google.thinkingConfig.thinkingLevel` now support model-specific Gemini reasoning effort overrides. Omitting `thinkingLevel` keeps Gemini on its dynamic default.

Changes in `7.23`:

- `set_config.config.providerOptions.google` and `session_config.config.providerOptions.google` now support `nativeWebSearch`.
- Enabling `providerOptions.google.nativeWebSearch` switches Google/Gemini sessions to the Interactions API built-in `google_search` tool (with `url_context` by default) in place of the local `webSearch` and `webFetch` tools.

Changes in `7.22`:

- Added `lmstudio` as a first-class dynamic local provider.
- `provider_catalog` entries may now include optional provider-level `state` (`"ready" | "empty" | "unreachable"`) and `message` fields for dynamic providers such as LM Studio.
- `set_config.config.providerOptions.lmstudio` and `session_config.config.providerOptions.lmstudio` now support `baseUrl`, `contextLength`, `autoLoad`, and `reloadOnContextMismatch`.

Changes in `7.21`:

- `set_config.config.providerOptions.codex-cli` and `session_config.config.providerOptions.codex-cli` now support `webSearchBackend: "native" | "exa" | "parallel"` for legacy configuration. In current Codex app-server hybrid mode, Codex-native web search/fetch owns Codex turns; the local Exa/Parallel `webSearch` tool is only exposed to non-Codex providers.

Changes in `7.20`:

- `set_config.config.providerOptions.codex-cli` and `session_config.config.providerOptions.codex-cli` now support `textVerbosity`, `webSearchMode`, and rich `webSearch` controls. Cowork forwards these to Codex app-server as thread `model_verbosity`, `web_search`, and `tools.web_search` config overrides for Codex turns.
- `model_stream_raw` may now carry OpenAI Responses `web_search_call` items so clients can synthesize native web-search activity alongside normalized stream chunks.

Changes in `7.19`:

- New client message: `steer_message`, which targets the active turn by `expectedTurnId` and buffers steering until the next safe model-step boundary.
- New server event: `steer_accepted`, emitted when a steer is accepted for the current active turn.
- Resumed `server_hello` now includes `turnId` when the session is still busy so reconnecting clients can steer safely without waiting for a fresh `session_busy`.

Changes in `7.18`:

- `agent_wait` now completes with an explicit `agent_wait_result` event so websocket clients can distinguish timeout from terminal child completion without inferring it from `agent_status`.
- `server_hello` now includes the documented child-session metadata already exposed via `session_info`, including mode, depth, requested/effective model and reasoning fields, execution state, and the latest assistant preview when available.

Changes in `7.17`:

- Child-agent routing now supports canonical `provider:modelId` refs for explicit cross-provider child targets.
- `set_config` / `session_config` now expose `childModelRoutingMode`, `preferredChildModelRef`, and `allowedChildModelRefs` for workspace-scoped child routing policy.

Changes in `7.16`:

- Child-agent websocket control is now fully normalized around `agent_*` messages and `agent_spawned` / `agent_list` / `agent_status` events.
- Child sessions now report `sessionKind: "agent"` plus role, mode, depth, effective model, and effective reasoning metadata in `server_hello` and `session_info`.
- `preferredChildModel` remains as legacy same-provider fallback state; `preferredChildModelRef` is the canonical child target reference field, especially for cross-provider routing.

Changes in `7.15`:

- `set_config.config` now accepts `clearToolOutputOverflowChars: true` to remove a persisted workspace overflow override and resume inheriting the built-in or user-level default.
- `clearToolOutputOverflowChars` is mutually exclusive with `toolOutputOverflowChars`; use `null` to disable spill files explicitly and the clear flag to inherit again.

Changes in `7.14`:

- `session_config.config` now includes optional `defaultToolOutputOverflowChars`, the persisted workspace overflow default when one is explicitly configured.
- Clients should use `defaultToolOutputOverflowChars` as the source of truth for future sessions; `toolOutputOverflowChars` remains the live effective spill threshold and may reflect the built-in default even when no workspace override exists.

Changes in `7.13`:

- `set_config.config` now accepts `toolOutputOverflowChars` as a workspace-scoped overflow spill threshold, and `null` disables spill files. This threshold controls when spilling starts; it does not change the fixed inline preview length.
- `session_config.config` now reports the effective `toolOutputOverflowChars` value for the live session.

Changes in `7.12`:

- New client message: `provider_auth_copy_api_key`.
- Added `opencode-zen` as a first-class provider alongside `opencode-go`.

Changes in `7.11`:

- `session_config.config` now includes `defaultBackupsEnabled`, the harness-persisted workspace backup default, alongside the live effective `backupsEnabled` value.
- Desktop and other clients should treat `defaultBackupsEnabled` as the source of truth for future sessions instead of inferring workspace defaults from a live session override.

Changes in `7.10`:

- `set_config.config` now accepts `backupsEnabled`, and `session_config.config` now reports the effective live-session backup toggle.
- New client message: `workspace_backup_delete_entry`.
- `session_backup_state.backup.status` now includes `"disabled"` when session backups are turned off.
- Backup checkpoints now seed the session-start snapshot as `cp-0001` with `trigger: "initial"`.

Changes in `7.9`:

- New client message: `workspace_backup_delta_get`.
- New server event: `workspace_backup_delta`.
- Desktop/admin clients can now request on-demand changed-file previews for a selected backup checkpoint without replaying session-scoped backup events.

Changes in `7.8`:

- New client messages: `workspace_backups_get`, `workspace_backup_checkpoint`, `workspace_backup_restore`, `workspace_backup_delete_checkpoint`.
- New server event: `workspace_backups`.
- Desktop/admin clients can now inspect and manage all backups for the current workspace, including closed and orphaned sessions.

Changes in `7.7`:

- New server events: `budget_warning`, `budget_exceeded`.
- Session usage events now have dedicated budget-threshold alerts in addition to the aggregate `session_usage` snapshot.

Changes in `7.6`:

- New client message: `set_session_usage_budget`.
- Over-budget sessions can now raise or clear usage thresholds without starting another model turn.

Changes in `7.5`:

- New server event: `model_stream_raw`.
- `model_stream_chunk` now includes optional `normalizerVersion` metadata so clients can decide whether to trust persisted normalization or replay provider raw events.

Changes in `7.4`:

- New client message: `provider_auth_logout`.
- Provider auth results may now report logout completions with `methodId: "logout"`.

Changes in `7.3`:

- New client messages: `agent_spawn`, `agent_list_get`, `agent_input_send`, `agent_wait`, `agent_resume`, `agent_close`.
- New server events: `agent_spawned`, `agent_list`, `agent_status`.
- `server_hello` and `session_info` can now identify child sessions via `sessionKind`, `parentSessionId`, `role`, `mode`, `depth`, and effective model/reasoning metadata.
- `list_sessions` remains root-only; child agents are managed through the dedicated `agent_*` controls.

- Added session-level cost tracking support.
- New client message: `get_session_usage`.
- New server event: `session_usage`.

Changes in `7.2`:

- OpenAI-compatible editable `providerOptions` now also include `reasoningSummary` for `openai` and `codex-cli`.

Changes in `7.1`:

- `set_config.config` now accepts editable OpenAI-compatible `providerOptions` for `openai`, `codex-cli`, and `lmstudio`.
- `session_config.config` now includes the same normalized OpenAI-compatible `providerOptions` subset when configured.
- OpenAI API and Codex CLI provider defaults now use `gpt-5.4`.

Changes in `7.0`:

- MCP server management moved to granular control messages (`mcp_server_upsert`, `mcp_server_delete`, `mcp_server_validate`, auth flows).
- `mcp_servers` event now returns layered effective servers and file diagnostics.
- New MCP server events: `mcp_server_validation`, `mcp_server_auth_challenge`, `mcp_server_auth_result`.
- MCP config layering targets `.cowork` (`workspace`, `user`, built-in). Legacy `.agent` files are migrated only by `cowork migrate-agent-config`, not loaded as protocol fallbacks.

## Protocol v6 Notes

Changes in `6.0`:

- New client message: `session_close`.
- Session lifetime is now explicit. Disconnected sessions are not auto-disposed by timeout.
- Session/history storage is canonicalized in core SQLite (`~/.cowork/sessions.db`) with backward-compatible startup import of legacy JSON snapshots.
- `server_hello` may include `resumedFromStorage` on cold resume (rehydrated from persisted state).

## Protocol v5 Notes

Changes in `5.0`:

- `server_hello` now includes optional reconnect fields: `isResume`, `busy`, `messageCount`, `hasPendingAsk`, `hasPendingApproval`.
- `session_busy` now includes optional context: `turnId`, `cause`, `outcome`.
- `tools` event shape changed from `string[]` to `Array<{ name: string; description: string }>`.
- `session_info.titleSource` now includes `"manual"` option.
- New server events: `turn_usage`, `messages`, `sessions`, `session_deleted`, `session_config`, `file_uploaded`.
- New client messages: `get_messages`, `set_session_title`, `list_sessions`, `delete_session`, `set_config`, `upload_file`.
- Pending `ask`/`approval` prompts are replayed on reconnect.
- `session_backup_state` is pushed automatically on connect.

## Protocol v4 Notes

Breaking changes in `4.0`:

- Removed client messages: `observability_query`, `harness_slo_evaluate`
- Removed server events: `observability_query_result`, `harness_slo_result`
- `observability_status` now reports Langfuse-oriented status/config only.

## Connection Lifecycle

JSON-RPC clients connect to `ws://<host>:<port>/ws`, optionally with the `cowork.jsonrpc.v1` subprotocol. The server does not send an unsolicited hello frame.

1. Client sends `initialize`.
2. Server replies with `initialize.result`, including `protocolVersion`, `serverInfo`, capabilities, and `{ type: "websocket", protocolMode: "jsonrpc" }`.
3. Client sends the `initialized` notification.
4. Client calls `thread/start`, `thread/resume`, `thread/list`, `thread/read`, `turn/start`, `turn/steer`, `turn/interrupt`, or `cowork/*` methods.
5. Server streams canonical JSON-RPC notifications such as `thread/started`, `turn/started`, `item/started`, `item/agentMessage/delta`, `item/completed`, and `turn/completed`.
6. Ask/approval prompts are server-initiated JSON-RPC requests (`item/tool/requestUserInput`, `item/commandExecution/requestApproval`); clients answer with JSON-RPC responses using the same request id.

To resume a thread, call `thread/resume` with `threadId` and optional `afterSeq`. Cold and warm resume both use the same JSON-RPC method.

### Thread Identity Migration (Desktop UI)

The desktop UI can create draft threads with local IDs before the first JSON-RPC `thread/start` call. Once `thread/start` returns the canonical thread id, the desktop client migrates the local record to that id.

### One-Off Chat Workspaces

The server does not expose a separate one-off chat protocol in v1. Desktop clients model a one-off chat as a normal cwd-backed workspace whose directory lives under `~/.cowork/chats/<timestamp>-<slug>-<id>`, then use the existing `thread/*`, `turn/*`, and `cowork/*` methods against that cwd. Client state should mark those hidden workspace records with `workspaceKind: "oneOffChat"` and keep regular project workspaces as `workspaceKind: "project"`; legacy records without a kind are projects.

Global `New Chat` actions should create a fresh one-off chat workspace and one draft thread. Project-scoped actions, such as `New chat in project`, should reuse the chosen project workspace and then run the same JSON-RPC thread flow.

## Validation Rules

All JSON-RPC messages are validated before dispatch:

1. Must be valid JSON. Error: `"Invalid JSON"`
2. Must be a plain object. Error: `"Expected object"`
3. Requests must include an `id` and non-empty `method`; notifications must include a non-empty `method`.
4. Request params are validated by the relevant schema for that method.

**Non-empty string** means `typeof v === "string" && v.trim().length > 0`. Whitespace-only strings are rejected.

Validation failures produce JSON-RPC error responses.

JSON-RPC notifications and method results can also be validated client-side with the JSON Schema at `crates/cowork-protocol/src/ws_jsonrpc_schema.json` (generated from the types in `blood/protocol/`, also exported by `cowork-server __export-jsonrpc-schema`). If a received notification fails validation, clients should ignore/drop that notification rather than treating it as a protocol-level fatal error. Clients may optionally surface diagnostics without changing runtime behavior.

## Shared Types

Types referenced across multiple messages.

### Thread authorization

`turn/start`, `turn/steer`, and `turn/interrupt` validate that the thread exists and subscribe
the calling connection. Other thread-targeting control methods (title/model/config setters,
`thread/fork`) rely on transport-level trust: the local desktop connection, or a mobile H3 device
holding the corresponding permission grant. Devices are not yet scoped per workspace, so a grant
applies to every thread id the device can name.

### ProviderName

```
"google" | "openai" | "anthropic" | "bedrock" | "baseten" | "together" | "fireworks" | "firepass" | "nvidia" | "lmstudio" | "minimax" | "opencode-go" | "opencode-zen" | "codex-cli" | "claude-sdk" | "antigravity-acp" | "grok-build"
```

### PublicConfig

Returned in `server_hello` and `config_updated`:

```json
{
  "provider": "openai",
  "model": "opencode-zen:glm-5",
  "workingDirectory": "/path/to/project"
}
```

`outputDirectory` is optional and only present when explicitly configured.

### ProviderCatalogEntry

```json
{
  "id": "lmstudio",
  "name": "LM Studio",
  "models": [
    {
      "id": "local/qwen-2.5",
      "displayName": "Qwen 2.5 Local",
      "knowledgeCutoff": "Unknown",
      "supportsImageInput": false,
      "reasoning": {
        "defaultEffort": "dynamic",
        "availableEfforts": ["dynamic", "low", "medium", "high"]
      }
    }
  ],
  "defaultModel": "local/qwen-2.5",
  "state": "ready",
  "message": "LM Studio server reachable at http://localhost:1234."
}
```

For `codex-cli`, a connected Codex app-server account uses live model/list results for
`models` and `defaultModel`. Models known to Cowork's bundled registry are enriched with static
metadata; newly available app-server model ids may appear with conservative fallback metadata.
The bundled fallback catalog includes `gpt-5.6-sol`, `gpt-5.6-terra`, and `gpt-5.6-luna`,
with image input and reasoning efforts through `max`. Sol is the local default before live
discovery. An explicit tier remains selected when the account reports it; otherwise Cowork uses
the live app-server default and then the first reported model, preserving plan-dependent rollout
behavior without collapsing the three GPT-5.6 tiers.
When `reasoning` is present, `defaultEffort` is the model's default composer effort and
`availableEfforts` is the ordered list the UI should present. Codex app-server models use live
reasoning tiers from model/list when reported, with static metadata as the fallback. Gemini
models expose Cowork's hardcoded model-aware tiers, where `dynamic` means no explicit
`thinking_level` override.

### ProviderAuthMethod

```json
{
  "id": "api_key",
  "type": "api",
  "label": "API Key",
  "oauthMode": null,
  "fields": [
    { "id": "apiKey", "label": "API key", "kind": "password", "required": true, "secret": true }
  ]
}
```

| Field       | Type                                                            | Description                                                          |
| ----------- | --------------------------------------------------------------- | -------------------------------------------------------------------- |
| `id`        | `string`                                                        | Method identifier (e.g. `"api_key"`, `"oauth_cli"`, `"exa_api_key"`) |
| `type`      | `"api" \| "oauth"`                                              | Auth method category                                                 |
| `label`     | `string`                                                        | Human-readable label                                                 |
| `oauthMode` | `"auto" \| "code"`                                              | Optional. Only present for OAuth methods                             |
| `fields`    | `Array<{ id, label, kind, required?, secret?, placeholder? }>?` | Optional structured credential fields for non-OAuth methods          |

### ProviderAuthChallenge

```json
{
  "method": "code",
  "instructions": "Visit the URL below and paste the authorization code.",
  "url": "https://accounts.example.com/oauth/authorize?...",
  "command": null
}
```

| Field          | Type               | Description                                                 |
| -------------- | ------------------ | ----------------------------------------------------------- |
| `method`       | `"auto" \| "code"` | Whether the flow completes automatically or requires a code |
| `instructions` | `string`           | Human-readable instructions                                 |
| `url`          | `string?`          | Optional OAuth URL                                          |
| `command`      | `string?`          | Optional CLI command                                        |

### ProviderStatus

```json
{
  "provider": "openai",
  "authorized": true,
  "verified": true,
  "mode": "api_key",
  "account": { "email": "user@example.com", "name": "User" },
  "message": "Connected",
  "checkedAt": "2026-02-19T18:00:00.000Z",
  "methodId": "api_key",
  "savedApiKeyMasks": { "api_key": "sk-...xxxx" },
  "savedFieldMasks": { "region": "us-west-2" },
  "usage": {
    "planType": "pro",
    "accountId": "acct-123",
    "rateLimits": [
      {
        "limitId": "codex",
        "allowed": true,
        "limitReached": false,
        "primaryWindow": {
          "usedPercent": 4,
          "windowSeconds": 18000,
          "resetAfterSeconds": 13097,
          "resetAt": "2026-03-08T03:01:24.000Z"
        }
      }
    ]
  }
}
```

| Field              | Type                                                                                                  | Description                                                                                                                                                                                                      |
| ------------------ | ----------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `provider`         | `ProviderName`                                                                                        | Provider identifier                                                                                                                                                                                              |
| `authorized`       | `boolean`                                                                                             | Whether the provider is immediately usable. For local providers like LM Studio this can be `true` based on reachability rather than stored auth                                                                  |
| `verified`         | `boolean`                                                                                             | Whether credentials have been verified working                                                                                                                                                                   |
| `mode`             | `"missing" \| "error" \| "api_key" \| "oauth" \| "oauth_pending" \| "local" \| "credentials"`         | Current auth/connection mode                                                                                                                                                                                     |
| `account`          | `{ email?: string, name?: string } \| null`                                                           | Account info if available                                                                                                                                                                                        |
| `message`          | `string`                                                                                              | Human-readable status message                                                                                                                                                                                    |
| `checkedAt`        | `string`                                                                                              | ISO 8601 timestamp of last check                                                                                                                                                                                 |
| `methodId`         | `string?`                                                                                             | Optional active auth/config method identifier                                                                                                                                                                    |
| `savedApiKeyMasks` | `Record<string, string>?`                                                                             | Optional masked key values keyed by method id. Never includes raw secrets                                                                                                                                        |
| `savedFieldMasks`  | `Record<string, string>?`                                                                             | Optional masked saved structured credential values keyed by field id                                                                                                                                             |
| `usage`            | `{ planType?: string, accountId?: string, email?: string, rateLimits: ProviderRateLimitSnapshot[] }?` | Optional backend usage snapshot data, currently populated for Codex app-server account verification                                                                                                              |
| `tokenRecoverable` | `boolean?`                                                                                            | When `authorized` is `false`, indicates the token is expired but a refresh token exists. Clients should avoid persisting a "not connected" state when this is `true`, since the next refresh attempt may succeed |

### TodoItem

```json
{
  "content": "Fix the login bug",
  "status": "in_progress",
  "activeForm": "Fixing the login bug"
}
```

| Field        | Type                                        | Description                                          |
| ------------ | ------------------------------------------- | ---------------------------------------------------- |
| `content`    | `string`                                    | Todo text                                            |
| `status`     | `"pending" \| "in_progress" \| "completed"` | Current status                                       |
| `activeForm` | `string`                                    | Present-continuous description shown during progress |

### CommandInfo

```json
{
  "name": "review",
  "description": "Run a code review",
  "source": "skill",
  "hints": ["/review"]
}
```

| Field         | Type                            | Description                                |
| ------------- | ------------------------------- | ------------------------------------------ |
| `name`        | `string`                        | Command name                               |
| `description` | `string?`                       | Optional description                       |
| `source`      | `"command" \| "mcp" \| "skill"` | Where the command comes from               |
| `hints`       | `string[]`                      | Trigger hints (e.g. slash command aliases) |

### SkillEntry

```json
{
  "name": "commit",
  "path": "/home/user/.cowork/skills/commit/SKILL.md",
  "source": "global",
  "enabled": true,
  "triggers": ["/commit"],
  "description": "Create a git commit",
  "interface": {
    "displayName": "Commit",
    "shortDescription": "Create a git commit",
    "iconSmall": "data:image/png;base64,...",
    "iconLarge": null,
    "defaultPrompt": null,
    "agents": null
  }
}
```

| Field         | Type                                            | Description                                                                                                        |
| ------------- | ----------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| `name`        | `string`                                        | Skill name                                                                                                         |
| `path`        | `string`                                        | Filesystem path to SKILL.md                                                                                        |
| `source`      | `"project" \| "user" \| "global" \| "built-in"` | Skill source tier                                                                                                  |
| `enabled`     | `boolean`                                       | Whether the skill is active                                                                                        |
| `triggers`    | `string[]`                                      | Trigger patterns                                                                                                   |
| `description` | `string`                                        | Skill description                                                                                                  |
| `interface`   | `object?`                                       | Optional UI metadata: `displayName?`, `shortDescription?`, `iconSmall?`, `iconLarge?`, `defaultPrompt?`, `agents?` |

### SkillInstallationEntry

```json
{
  "installationId": "0ed1f33e-...",
  "name": "commit",
  "description": "Create a git commit",
  "scope": "global",
  "enabled": true,
  "writable": true,
  "managed": true,
  "effective": true,
  "state": "effective",
  "rootDir": "/home/user/.cowork/skills/commit",
  "skillPath": "/home/user/.cowork/skills/commit/SKILL.md",
  "path": "/home/user/.cowork/skills/commit/SKILL.md",
  "triggers": ["/commit"],
  "descriptionSource": "frontmatter",
  "diagnostics": [],
  "origin": {
    "kind": "github",
    "repo": "example/skills",
    "ref": "main",
    "subdir": "skills/commit",
    "sourceHash": "sha256:..."
  },
  "installedSourceHash": "sha256:...",
  "latestSourceHash": "sha256:...",
  "updateAvailable": false
}
```

Represents one concrete installed copy on disk. Unlike `SkillEntry`, this does **not** dedupe shadowed or disabled copies away.

### SkillCatalogSnapshot

```json
{
  "scopes": [
    {
      "scope": "project",
      "skillsDir": "/workspace/.cowork/skills",
      "disabledSkillsDir": "/workspace/.cowork/disabled-skills",
      "writable": true,
      "readable": true
    }
  ],
  "effectiveSkills": ["...SkillInstallationEntry"],
  "installations": ["...SkillInstallationEntry"]
}
```

Contains both:

- `effectiveSkills`: the actual enabled, precedence-resolved skill set the runtime will use
- `installations`: every discovered installation copy, including shadowed and disabled ones

### SkillInstallPreview

```json
{
  "source": {
    "kind": "github_repo",
    "raw": "example/skills",
    "displaySource": "https://github.com/example/skills",
    "repo": "example/skills"
  },
  "targetScope": "project",
  "candidates": [
    {
      "name": "commit",
      "description": "Create a git commit",
      "relativeRootPath": "skills/commit",
      "wouldBeEffective": true,
      "shadowedInstallationIds": [],
      "diagnostics": []
    }
  ],
  "warnings": []
}
```

Install preview built from a pasted source input before any mutation occurs.

### SkillUpdateCheckResult

```json
{
  "installationId": "0ed1f33e-...",
  "canUpdate": true,
  "preview": { "...": "SkillInstallPreview" },
  "installedSourceHash": "sha256:...",
  "latestSourceHash": "sha256:..."
}
```

Represents whether a managed installation can be refreshed from its recorded origin and, when possible, includes the update preview.

### PluginUpdateCheckResult

```json
{
  "pluginId": "workspace-tools",
  "scope": "user",
  "canUpdate": true,
  "preview": { "...": "PluginInstallPreview" },
  "installedSourceHash": "sha256:...",
  "latestSourceHash": "sha256:..."
}
```

Represents whether a managed plugin can be refreshed from its recorded install source and, when possible, includes the update preview.

### HarnessContextPayload

```json
{
  "runId": "run-abc-123",
  "taskId": "task-1",
  "objective": "Fix the authentication bug",
  "acceptanceCriteria": ["Login works with valid credentials", "Invalid credentials show error"],
  "constraints": ["Do not modify the database schema"],
  "metadata": { "priority": "high" }
}
```

| Field                | Type                     | Required | Description                                              |
| -------------------- | ------------------------ | -------- | -------------------------------------------------------- |
| `runId`              | `string`                 | Yes      | Non-empty run identifier                                 |
| `taskId`             | `string`                 | No       | Optional task identifier                                 |
| `objective`          | `string`                 | Yes      | Non-empty objective text                                 |
| `acceptanceCriteria` | `string[]`               | Yes      | Array of strings (can be empty)                          |
| `constraints`        | `string[]`               | Yes      | Array of strings (can be empty)                          |
| `metadata`           | `Record<string, string>` | No       | Optional key-value metadata (all values must be strings) |

### SessionBackupPublicState

Backups are opt-in. In git workspaces, clients and agents should prefer git-native checkpointing with `git diff`, `git stash`, and `git worktree`. Cowork-managed backups are an advanced fallback for manual recovery snapshots, especially in non-git workspaces.

```json
{
  "status": "ready",
  "sessionId": "abc-123",
  "workingDirectory": "/path/to/project",
  "backupDirectory": "/path/to/backup",
  "createdAt": "2026-02-19T18:00:00.000Z",
  "originalSnapshot": { "kind": "directory" },
  "checkpoints": [
    {
      "id": "cp-0001",
      "index": 1,
      "createdAt": "2026-02-19T18:00:00.000Z",
      "trigger": "initial",
      "changed": false,
      "patchBytes": 0
    }
  ],
  "failureReason": null
}
```

| Field              | Type                                                  | Description                         |
| ------------------ | ----------------------------------------------------- | ----------------------------------- |
| `status`           | `"initializing" \| "ready" \| "disabled" \| "failed"` | Backup system status                |
| `sessionId`        | `string`                                              | Session identifier                  |
| `workingDirectory` | `string`                                              | Project working directory           |
| `backupDirectory`  | `string \| null`                                      | Backup storage path                 |
| `createdAt`        | `string`                                              | ISO 8601 timestamp                  |
| `originalSnapshot` | `{ kind: "pending" \| "directory" \| "tar_gz" }`      | Original state snapshot info        |
| `checkpoints`      | `SessionBackupPublicCheckpoint[]`                     | List of checkpoints (see below)     |
| `failureReason`    | `string?`                                             | Present when `status` is `"failed"` |

**SessionBackupPublicCheckpoint:**

| Field        | Type                              | Description                                 |
| ------------ | --------------------------------- | ------------------------------------------- |
| `id`         | `string`                          | Checkpoint identifier (e.g. `"cp-0001"`)    |
| `index`      | `number`                          | Sequential index                            |
| `createdAt`  | `string`                          | ISO 8601 timestamp                          |
| `trigger`    | `"initial" \| "auto" \| "manual"` | What triggered this checkpoint              |
| `changed`    | `boolean`                         | Whether files changed since last checkpoint |
| `patchBytes` | `number`                          | Size of the patch data                      |

### WorkspaceBackupPublicEntry

```json
{
  "targetSessionId": "abc-123",
  "title": "Fix auth flow",
  "provider": "openai",
  "model": "gpt-5.2",
  "lifecycle": "closed",
  "status": "ready",
  "workingDirectory": "/path/to/project",
  "backupDirectory": "/path/to/backup",
  "originalSnapshotKind": "directory",
  "originalSnapshotBytes": 8192,
  "checkpointBytesTotal": 4096,
  "totalBytes": 12288,
  "checkpoints": [],
  "createdAt": "2026-02-19T18:00:00.000Z",
  "updatedAt": "2026-02-19T18:10:00.000Z",
  "closedAt": "2026-02-19T18:09:00.000Z"
}
```

| Field                   | Type                                                  | Description                                                            |
| ----------------------- | ----------------------------------------------------- | ---------------------------------------------------------------------- |
| `targetSessionId`       | `string`                                              | Session identifier that owns the backup directory                      |
| `title`                 | `string \| null`                                      | Session title when the session record still exists                     |
| `provider`              | `string \| null`                                      | Session provider when known                                            |
| `model`                 | `string \| null`                                      | Session model when known                                               |
| `lifecycle`             | `"active" \| "closed" \| "deleted"`                   | Session lifecycle as seen by the admin/control layer                   |
| `status`                | `"initializing" \| "ready" \| "disabled" \| "failed"` | Backup health status                                                   |
| `workingDirectory`      | `string`                                              | Workspace path this backup belongs to                                  |
| `backupDirectory`       | `string \| null`                                      | Backup storage directory                                               |
| `originalSnapshotKind`  | `"pending" \| "directory" \| "tar_gz"`                | Original snapshot storage kind                                         |
| `originalSnapshotBytes` | `number \| null`                                      | Bytes used by the original snapshot                                    |
| `checkpointBytesTotal`  | `number \| null`                                      | Bytes used by checkpoint snapshots (deduplicated by snapshot artifact) |
| `totalBytes`            | `number \| null`                                      | Total bytes used by this backup directory                              |
| `checkpoints`           | `SessionBackupPublicCheckpoint[]`                     | Checkpoint list using the same shape as `SessionBackupPublicState`     |
| `createdAt`             | `string`                                              | ISO 8601 timestamp                                                     |
| `updatedAt`             | `string`                                              | Latest relevant timestamp for sorting/display                          |
| `closedAt`              | `string?`                                             | Present when the backup metadata was closed                            |
| `failureReason`         | `string?`                                             | Present when `status` is `"failed"`                                    |

### WorkspaceBackupDeltaPreview

```json
{
  "targetSessionId": "abc-123",
  "checkpointId": "cp-0001",
  "baselineLabel": "Original snapshot",
  "currentLabel": "cp-0001",
  "counts": {
    "added": 2,
    "modified": 4,
    "deleted": 1
  },
  "files": [
    {
      "path": "src/server/protocol.ts",
      "change": "modified",
      "kind": "file"
    }
  ],
  "truncated": false
}
```

| Field             | Type                                                   | Description                                                                                 |
| ----------------- | ------------------------------------------------------ | ------------------------------------------------------------------------------------------- |
| `targetSessionId` | `string`                                               | Session identifier that owns the backup directory                                           |
| `checkpointId`    | `string`                                               | Selected checkpoint identifier                                                              |
| `baselineLabel`   | `string`                                               | Human-readable baseline for the comparison (`Original snapshot` or the prior checkpoint ID) |
| `currentLabel`    | `string`                                               | Human-readable label for the selected checkpoint                                            |
| `counts`          | `{ added: number; modified: number; deleted: number }` | Aggregate file-change counts for the full delta                                             |
| `files`           | `WorkspaceBackupDeltaFile[]`                           | Changed-file preview list                                                                   |
| `truncated`       | `boolean`                                              | Whether the file list was capped even though the counts reflect the full delta              |

### WorkspaceBackupDeltaFile

| Field    | Type                                 | Description                                   |
| -------- | ------------------------------------ | --------------------------------------------- |
| `path`   | `string`                             | Workspace-relative path for the changed entry |
| `change` | `"added" \| "modified" \| "deleted"` | Change classification                         |
| `kind`   | `"file" \| "directory" \| "symlink"` | Filesystem entry kind                         |

### ApprovalRiskCode

```
"safe_auto_approved"
| "matches_dangerous_pattern"
| "contains_shell_control_operator"
| "requires_manual_review"
| "file_read_command_requires_review"
| "outside_allowed_scope"
| "sandbox_denied_escalation"
```

Command execution is enforced by the OS sandbox (see [Sandbox](./sandbox.md)).
Dangerous commands are classified before execution and may emit
`"matches_dangerous_pattern"` or `"requires_manual_review"` approvals. A
`"sandbox_denied_escalation"` approval means a sandboxed command failed in a way
that looks like a sandbox denial and the agent is asking whether to retry with
the specific blocked capability widened.

### ServerErrorCode

```
"invalid_json" | "invalid_payload" | "missing_type" | "unknown_type"
| "unknown_session" | "busy" | "validation_failed" | "permission_denied"
| "provider_error" | "task_locked" | "backup_error" | "observability_error"
| "internal_error"
```

### ServerErrorSource

```
"protocol" | "session" | "tool" | "provider"
| "backup" | "observability" | "permissions"
```

### SessionUsageSnapshot

```json
{
  "sessionId": "abc-123",
  "totalTurns": 12,
  "totalPromptTokens": 5000,
  "totalCompletionTokens": 2000,
  "totalCachedPromptTokens": 1200,
  "totalCacheWritePromptTokens": 300,
  "totalReasoningOutputTokens": 600,
  "totalTokens": 7000,
  "estimatedTotalCostUsd": 0.45,
  "costBreakdown": {
    "inputCostUsd": 0.12,
    "cachedInputCostUsd": 0.01,
    "cacheWriteInputCostUsd": 0.03,
    "outputCostUsd": 0.29,
    "otherCostUsd": 0
  },
  "costTrackingAvailable": true,
  "byModel": [],
  "turns": [],
  "budgetStatus": { ... },
  "createdAt": "2026-03-09T18:00:00.000Z",
  "updatedAt": "2026-03-09T18:05:00.000Z"
}
```

| Field                         | Type                  | Description                                                                                                                                                            |
| ----------------------------- | --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `sessionId`                   | `string`              | Session identifier                                                                                                                                                     |
| `totalTurns`                  | `number`              | Total number of recorded turns                                                                                                                                         |
| `totalPromptTokens`           | `number`              | Cumulative prompt/input tokens, including cached input when reported by the provider                                                                                   |
| `totalCompletionTokens`       | `number`              | Cumulative completion/output tokens. For reasoning models, this is the billable output bucket and can include reasoning tokens                                         |
| `totalCachedPromptTokens`     | `number?`             | Cumulative cache-read/cached prompt tokens. Cache-read tokens are a subset of `totalPromptTokens`, not additional tokens                                               |
| `totalCacheWritePromptTokens` | `number?`             | Cumulative cache-write/cache-creation prompt tokens when the provider exposes them. Cache-write tokens are a subset of `totalPromptTokens`, not additional tokens      |
| `totalReasoningOutputTokens`  | `number?`             | Cumulative reasoning output tokens. Reasoning tokens are tracked as a subset/breakdown of output tokens unless a provider documents a separate billing bucket          |
| `totalTokens`                 | `number`              | Cumulative total tokens                                                                                                                                                |
| `estimatedTotalCostUsd`       | `number \| null`      | Cumulative estimated cost in USD                                                                                                                                       |
| `costBreakdown`               | `UsageCostBreakdown?` | Estimated cost split across input, cached input, cache-write input, output, and unattributed provider-estimate buckets. Omitted when total session cost is unavailable |
| `costTrackingAvailable`       | `boolean`             | Whether cost tracking is active for this session                                                                                                                       |
| `byModel`                     | `ModelUsageSummary[]` | Usage breakdown by model                                                                                                                                               |
| `turns`                       | `TurnCostEntry[]`     | Detailed log of turns in this session                                                                                                                                  |
| `budgetStatus`                | `BudgetStatus`        | Current budget configuration and status                                                                                                                                |
| `createdAt`                   | `string`              | ISO 8601 creation timestamp                                                                                                                                            |
| `updatedAt`                   | `string`              | ISO 8601 last update timestamp                                                                                                                                         |

### ModelUsageSummary

```json
{
  "provider": "openai",
  "model": "gpt-5.4",
  "turns": 4,
  "totalPromptTokens": 3200,
  "totalCompletionTokens": 900,
  "totalCachedPromptTokens": 700,
  "totalCacheWritePromptTokens": 150,
  "totalReasoningOutputTokens": 250,
  "totalTokens": 4100,
  "estimatedCostUsd": 0.0235,
  "costBreakdown": {
    "inputCostUsd": 0.004,
    "cachedInputCostUsd": 0.0001,
    "cacheWriteInputCostUsd": 0.0002,
    "outputCostUsd": 0.0192,
    "otherCostUsd": 0
  }
}
```

| Field                         | Type                  | Description                                                                                                                                                           |
| ----------------------------- | --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `provider`                    | `ProviderName`        | Provider identifier used for the turns in this bucket                                                                                                                 |
| `model`                       | `string`              | Model identifier used for the turns in this bucket                                                                                                                    |
| `turns`                       | `number`              | Number of recorded turns for this provider/model pair                                                                                                                 |
| `totalPromptTokens`           | `number`              | Prompt/input tokens accumulated for this provider/model pair, including cached input when reported                                                                    |
| `totalCompletionTokens`       | `number`              | Completion/output tokens accumulated for this provider/model pair                                                                                                     |
| `totalCachedPromptTokens`     | `number?`             | Cache-read/cached prompt tokens accumulated for this provider/model pair, as a subset of prompt tokens                                                                |
| `totalCacheWritePromptTokens` | `number?`             | Cache-write/cache-creation prompt tokens accumulated for this provider/model pair, as a subset of prompt tokens                                                       |
| `totalReasoningOutputTokens`  | `number?`             | Reasoning output tokens accumulated for this provider/model pair, as a subset/breakdown of output tokens                                                              |
| `totalTokens`                 | `number`              | Total tokens accumulated for this provider/model pair                                                                                                                 |
| `estimatedCostUsd`            | `number \| null`      | Estimated cumulative cost for this provider/model pair                                                                                                                |
| `costBreakdown`               | `UsageCostBreakdown?` | Estimated cost split across input, cached input, cache-write input, output, and unattributed provider-estimate buckets. Omitted when this model's cost is unavailable |

### UsageCostBreakdown

```json
{
  "inputCostUsd": 0.12,
  "cachedInputCostUsd": 0.01,
  "cacheWriteInputCostUsd": 0.03,
  "outputCostUsd": 0.29,
  "otherCostUsd": 0
}
```

| Field                    | Type     | Description                                                                                                                   |
| ------------------------ | -------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `inputCostUsd`           | `number` | Estimated spend for uncached input tokens                                                                                     |
| `cachedInputCostUsd`     | `number` | Estimated spend for cache-read/cached input tokens                                                                            |
| `cacheWriteInputCostUsd` | `number` | Estimated spend for cache-write/cache-creation input tokens                                                                   |
| `outputCostUsd`          | `number` | Estimated spend for output/completion tokens                                                                                  |
| `otherCostUsd`           | `number` | Estimated spend that could not be attributed to a local pricing bucket, usually runtime-provided cost for uncatalogued models |

### TurnCostEntry

```json
{
  "turnId": "turn-1",
  "turnIndex": 0,
  "timestamp": "2026-03-09T18:01:00.000Z",
  "provider": "openai",
  "model": "gpt-5.4",
  "usage": {
    "promptTokens": 1200,
    "completionTokens": 300,
    "totalTokens": 1500,
    "cachedPromptTokens": 200,
    "cacheWritePromptTokens": 50,
    "reasoningOutputTokens": 80,
    "estimatedCostUsd": 0.0084
  },
  "estimatedCostUsd": 0.0084,
  "costBreakdown": {
    "inputCostUsd": 0.00125,
    "cachedInputCostUsd": 0.000025,
    "cacheWriteInputCostUsd": 0.0000625,
    "outputCostUsd": 0.003,
    "otherCostUsd": 0
  },
  "pricing": {
    "inputPerMillion": 1.25,
    "outputPerMillion": 10,
    "cachedInputPerMillion": 0.125,
    "cacheWriteInputPerMillion": 1.25,
    "longContextThresholdTokens": 272000,
    "longContextInputPerMillion": 2.5,
    "longContextOutputPerMillion": 15,
    "longContextCachedInputPerMillion": 0.25
  }
}
```

| Field              | Type                          | Description                                                      |
| ------------------ | ----------------------------- | ---------------------------------------------------------------- |
| `turnId`           | `string`                      | Turn identifier                                                  |
| `turnIndex`        | `number`                      | Zero-based turn index inside the session snapshot                |
| `timestamp`        | `string`                      | ISO 8601 timestamp for when the turn usage was recorded          |
| `provider`         | `ProviderName`                | Provider used for this turn                                      |
| `model`            | `string`                      | Model used for this turn                                         |
| `usage`            | `TurnUsage`                   | Raw usage counters and optional turn-level estimate metadata     |
| `estimatedCostUsd` | `number \| null`              | Estimated cost for this turn after pricing resolution            |
| `costBreakdown`    | `UsageCostBreakdown \| null?` | Estimated turn cost split by billable bucket when available      |
| `pricing`          | `ModelPricing \| null`        | Pricing entry used for this estimate, or `null` when unavailable |

### TurnUsage

```json
{
  "promptTokens": 1200,
  "completionTokens": 300,
  "totalTokens": 1500,
  "cachedPromptTokens": 200,
  "cacheWritePromptTokens": 50,
  "reasoningOutputTokens": 80,
  "estimatedCostUsd": 0.0084
}
```

| Field                    | Type     | Description                                                                                                                                              |
| ------------------------ | -------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `promptTokens`           | `number` | Prompt/input tokens reported for the turn, including cached input when reported                                                                          |
| `completionTokens`       | `number` | Completion/output tokens reported for the turn. For OpenAI/Codex reasoning models this includes reasoning output tokens                                  |
| `totalTokens`            | `number` | Total tokens reported for the turn                                                                                                                       |
| `cachedPromptTokens`     | `number` | Cache-read/cached prompt tokens when the provider exposes them. Must be treated as a subset of `promptTokens`, not added to `totalTokens` again          |
| `cacheWritePromptTokens` | `number` | Cache-write/cache-creation prompt tokens when the provider exposes them. Must be treated as a subset of `promptTokens`, not added to `totalTokens` again |
| `reasoningOutputTokens`  | `number` | Reasoning output tokens when the provider exposes them. Treat as a subset/breakdown of `completionTokens` unless the provider documents separate billing |
| `estimatedCostUsd`       | `number` | Runtime-provided turn estimate when available                                                                                                            |

### ModelPricing

```json
{
  "inputPerMillion": 1.25,
  "outputPerMillion": 10,
  "cachedInputPerMillion": 0.125,
  "cacheWriteInputPerMillion": 1.25,
  "longContextThresholdTokens": 272000,
  "longContextInputPerMillion": 2.5,
  "longContextOutputPerMillion": 15,
  "longContextCachedInputPerMillion": 0.25
}
```

| Field                              | Type     | Description                                                                                   |
| ---------------------------------- | -------- | --------------------------------------------------------------------------------------------- |
| `inputPerMillion`                  | `number` | USD cost per 1M prompt/input tokens                                                           |
| `outputPerMillion`                 | `number` | USD cost per 1M completion/output tokens                                                      |
| `cachedInputPerMillion`            | `number` | USD cost per 1M cache-read/cached prompt/input tokens when discounted pricing exists          |
| `cacheWriteInputPerMillion`        | `number` | USD cost per 1M cache-write/cache-creation prompt/input tokens when discounted pricing exists |
| `longContextThresholdTokens`       | `number` | Prompt/input token count above which this pricing entry uses long-context rates               |
| `longContextInputPerMillion`       | `number` | USD cost per 1M prompt/input tokens when long-context pricing applies                         |
| `longContextOutputPerMillion`      | `number` | USD cost per 1M completion/output tokens when long-context pricing applies                    |
| `longContextCachedInputPerMillion` | `number` | USD cost per 1M cached prompt/input tokens when long-context pricing applies                  |

### BudgetStatus

```json
{
  "configured": true,
  "warnAtUsd": 10.0,
  "stopAtUsd": 50.0,
  "warningTriggered": false,
  "stopTriggered": false,
  "currentCostUsd": 0.45
}
```

| Field              | Type             | Description                                    |
| ------------------ | ---------------- | ---------------------------------------------- |
| `configured`       | `boolean`        | Whether any budget thresholds are set          |
| `warnAtUsd`        | `number \| null` | Warning threshold in USD                       |
| `stopAtUsd`        | `number \| null` | Hard stop threshold in USD                     |
| `warningTriggered` | `boolean`        | Whether the warning threshold has been reached |
| `stopTriggered`    | `boolean`        | Whether the stop threshold has been exceeded   |
| `currentCostUsd`   | `number \| null` | Current cumulative cost                        |

---

## Session event payload shapes

These `SessionEvent` payloads are internal server/session shapes. JSON-RPC clients may see them inside `{ "event": ... }` or `{ "events": [...] }` result envelopes for selected `cowork/*` methods, and persisted desktop/session artifacts may store the same shapes. They are not a standalone WebSocket protocol.

### server_hello

Initial handshake event sent immediately on WebSocket connection.

```json
{
  "type": "server_hello",
  "sessionId": "abc-123-def",
  "protocolVersion": "7.14",
  "capabilities": {
    "modelStreamChunk": "v1"
  },
  "config": {
    "provider": "openai",
    "model": "gpt-5.4",
    "workingDirectory": "/path/to/project"
  },
  "sessionKind": "agent",
  "parentSessionId": "root-123",
  "role": "worker",
  "mode": "collaborative",
  "depth": 1,
  "effectiveModel": "gpt-5.4",
  "executionState": "running",
  "isResume": true,
  "resumedFromStorage": true,
  "busy": true,
  "turnId": "turn-abc",
  "messageCount": 12,
  "hasPendingAsk": false,
  "hasPendingApproval": false
}
```

| Field                | Type                                                                   | Description                                                                               |
| -------------------- | ---------------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `type`               | `"server_hello"`                                                       | —                                                                                         |
| `sessionId`          | `string`                                                               | The session identifier. Use this for all subsequent messages                              |
| `protocolVersion`    | `string?`                                                              | Protocol version                                                                          |
| `capabilities`       | `object?`                                                              | Optional capabilities object. Currently: `{ modelStreamChunk: "v1" }`                     |
| `config`             | `PublicConfig`                                                         | Session config: `provider`, `model`, `workingDirectory`, and optionally `outputDirectory` |
| `sessionKind`        | `"root" \| "agent"`                                                    | Session identity. Present for both root and child sessions                                |
| `parentSessionId`    | `string?`                                                              | Present only for child sessions                                                           |
| `role`               | `"default" \| "explorer" \| "research" \| "worker" \| "reviewer"?`     | Present only for child sessions                                                           |
| `mode`               | `"collaborative" \| "delegate"?`                                       | Child-agent mode                                                                          |
| `depth`              | `number?`                                                              | Child-agent nesting depth                                                                 |
| `effectiveModel`     | `string?`                                                              | Effective child model                                                                     |
| `executionState`     | `"pending_init" \| "running" \| "completed" \| "errored" \| "closed"?` | Child-agent execution state                                                               |
| `isResume`           | `boolean?`                                                             | Present and `true` only when resuming a disconnected session                              |
| `resumedFromStorage` | `boolean?`                                                             | Present and `true` on cold resume (rehydrated from persisted store)                       |
| `busy`               | `boolean?`                                                             | Whether the session is mid-turn (only on resume)                                          |
| `turnId`             | `string?`                                                              | Active turn identifier when resuming into a busy session                                  |
| `messageCount`       | `number?`                                                              | Number of messages in history (only on resume)                                            |
| `hasPendingAsk`      | `boolean?`                                                             | Whether there's a pending `ask` prompt (only on resume)                                   |
| `hasPendingApproval` | `boolean?`                                                             | Whether there's a pending `approval` prompt (only on resume)                              |

---

### session_settings

Current runtime session settings. Sent on connection and after `set_enable_mcp`.

```json
{
  "type": "session_settings",
  "sessionId": "...",
  "enableMcp": false
}
```

| Field       | Type                 | Description                         |
| ----------- | -------------------- | ----------------------------------- |
| `type`      | `"session_settings"` | —                                   |
| `sessionId` | `string`             | Session identifier                  |
| `enableMcp` | `boolean`            | Whether MCP tool loading is enabled |

---

### session_info

Canonical session metadata snapshot. Sent on connection and whenever title, provider, or model changes.

```json
{
  "type": "session_info",
  "sessionId": "...",
  "title": "Summarize websocket title service",
  "titleSource": "model",
  "titleModel": "gpt-5.4",
  "createdAt": "2026-02-19T18:10:00.000Z",
  "updatedAt": "2026-02-19T18:10:03.000Z",
  "provider": "openai",
  "model": "gpt-5.4",
  "sessionKind": "agent",
  "parentSessionId": "root-123",
  "role": "worker",
  "mode": "collaborative",
  "depth": 1,
  "effectiveModel": "gpt-5.4",
  "executionState": "running"
}
```

| Field             | Type                                                                   | Description                                      |
| ----------------- | ---------------------------------------------------------------------- | ------------------------------------------------ |
| `type`            | `"session_info"`                                                       | —                                                |
| `sessionId`       | `string`                                                               | Session identifier                               |
| `title`           | `string`                                                               | Session title (defaults to `"New conversation"`) |
| `titleSource`     | `"default" \| "model" \| "heuristic" \| "manual"`                      | How the title was generated                      |
| `titleModel`      | `string \| null`                                                       | Model used for title generation, or `null`       |
| `createdAt`       | `string`                                                               | ISO 8601 session creation timestamp              |
| `updatedAt`       | `string`                                                               | ISO 8601 last update timestamp                   |
| `provider`        | `ProviderName`                                                         | Current provider                                 |
| `model`           | `string`                                                               | Current model                                    |
| `sessionKind`     | `"root" \| "agent"?`                                                   | Session identity                                 |
| `parentSessionId` | `string?`                                                              | Present only for child sessions                  |
| `role`            | `"default" \| "explorer" \| "research" \| "worker" \| "reviewer"?`     | Present only for child sessions                  |
| `mode`            | `"collaborative" \| "delegate"?`                                       | Child-agent mode                                 |
| `depth`           | `number?`                                                              | Child-agent nesting depth                        |
| `effectiveModel`  | `string?`                                                              | Effective child model                            |
| `executionState`  | `"pending_init" \| "running" \| "completed" \| "errored" \| "closed"?` | Child-agent execution state                      |

---

### mcp_servers

Layered MCP server snapshot with auth status, source attribution, and file diagnostics.

```json
{
  "type": "mcp_servers",
  "sessionId": "...",
  "servers": [
    {
      "name": "grep",
      "transport": { "type": "http", "url": "https://mcp.grep.app" },
      "enabled": true,
      "source": "workspace",
      "inherited": false,
      "authMode": "oauth",
      "authScope": "workspace",
      "authMessage": "OAuth token available."
    }
  ],
  "files": [
    {
      "source": "workspace",
      "path": "/workspace/.cowork/mcp-servers.json",
      "exists": true,
      "editable": true,
      "legacy": false,
      "serverCount": 1
    }
  ],
  "warnings": ["workspace: mcp-servers.json: invalid JSON: ..."]
}
```

| Field       | Type                                                                               | Description                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| ----------- | ---------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`      | `"mcp_servers"`                                                                    | —                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `sessionId` | `string`                                                                           | Session identifier                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `servers`   | `Array<MCPServerConfig & { source, inherited, authMode, authScope, authMessage }>` | Effective servers with layer/auth metadata. `enabled: false` servers remain listed but are skipped when agent turns load MCP tools. `MCPServerConfig` accepts an optional `icon` (image URL or `data:` URI) that round-trips through `cowork/mcp/server/upsert`; plugin-provided servers fall back to the owning plugin's `composerIcon`/`logo` when no explicit icon is set. Entries may also carry `serverIcons?: Array<{ src, mimeType?, sizes?, theme? }>`: the icons the server itself reported in its MCP `serverInfo` once Cowork has connected to or validated it, always as `data:image/...;base64,` URIs (the server fetches `https:` icons through its SSRF-safe fetcher, at most 128 KiB, image types only). `serverIcons` is read-only and never part of upserted config; prefer `icon` when both are present. |
| `files`     | `Array<{ source, path, exists, editable, legacy, parseError?, serverCount }>`      | File-level diagnostics per layer                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `warnings`  | `string[]`                                                                         | Optional non-fatal parse warnings                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |

MCP registry writes, validation, and authentication are accepted while model turns are running. They serialize independently of provider connection/turn state. For MCP-enabled turns, the harness exposes stable `toolSearch` and `mcpCall` tools: each operation resolves the latest effective server configuration and credentials, so existing sessions discover and call newly connected tools without a new model session. Workspace changes remain workspace-scoped; user changes follow the normal layering in every workspace. Removed/disabled servers disappear from discovery and cannot receive new calls. Replacing a server preserves outstanding calls until they finish, while unchanged connections are reused. The per-session `enableMcp` setting still changes between turns. See [the MCP guide](mcp-guide.md#deferred-tool-search-and-live-connections) for tool arguments and lifecycle details.

Server-targeting MCP requests (`cowork/mcp/server/validate` and `cowork/mcp/server/auth/*`) accept params `{ cwd?, name, source?, pluginId?, pluginScope? }`. `source` is optional for compatibility, but clients that render rows from `mcp_servers.servers` should pass the row's `source`; for plugin-sourced rows, also pass the row's `pluginId` and `pluginScope` so duplicate plugin installs resolve to the intended entry.

---

### mcp_server_validation

Result of `mcp_server_validate` (or best-effort auto-validation after save/auth operations).

```json
{
  "type": "mcp_server_validation",
  "sessionId": "...",
  "name": "grep",
  "ok": true,
  "mode": "oauth",
  "message": "MCP server validation succeeded.",
  "toolCount": 12,
  "latencyMs": 143
}
```

| Field         | Type                                                                        | Description                                                                        |
| ------------- | --------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- |
| `type`        | `"mcp_server_validation"`                                                   | —                                                                                  |
| `sessionId`   | `string`                                                                    | Session identifier                                                                 |
| `name`        | `string`                                                                    | Server name                                                                        |
| `ok`          | `boolean`                                                                   | Validation status                                                                  |
| `mode`        | `"none" \| "missing" \| "api_key" \| "oauth" \| "oauth_pending" \| "error"` | Effective auth mode                                                                |
| `message`     | `string`                                                                    | Validation detail                                                                  |
| `toolCount`   | `number?`                                                                   | Tools discovered on success                                                        |
| `latencyMs`   | `number?`                                                                   | Validation duration in milliseconds                                                |
| `serverIcons` | `Array<{ src, mimeType?, sizes?, theme? }>?`                                | Icons the server reported in its `serverInfo`, as `data:` URIs (see `mcp_servers`) |

---

### mcp_server_auth_challenge

MCP OAuth challenge payload for browser/manual code completion.

```json
{
  "type": "mcp_server_auth_challenge",
  "sessionId": "...",
  "name": "grep",
  "challenge": {
    "method": "auto",
    "instructions": "Complete sign-in in your browser.",
    "url": "https://mcp.grep.app?...",
    "expiresAt": "2026-02-20T21:10:00.000Z"
  }
}
```

| Field       | Type                                         | Description              |
| ----------- | -------------------------------------------- | ------------------------ |
| `type`      | `"mcp_server_auth_challenge"`                | —                        |
| `sessionId` | `string`                                     | Session identifier       |
| `name`      | `string`                                     | Server name              |
| `challenge` | `{ method, instructions, url?, expiresAt? }` | OAuth challenge metadata |

---

### mcp_server_auth_result

Result for MCP auth operations (`mcp_server_auth_callback` / `mcp_server_auth_set_api_key`).

```json
{
  "type": "mcp_server_auth_result",
  "sessionId": "...",
  "name": "grep",
  "ok": true,
  "mode": "api_key",
  "message": "API key saved."
}
```

| Field       | Type                                                                        | Description                  |
| ----------- | --------------------------------------------------------------------------- | ---------------------------- |
| `type`      | `"mcp_server_auth_result"`                                                  | —                            |
| `sessionId` | `string`                                                                    | Session identifier           |
| `name`      | `string`                                                                    | Server name                  |
| `ok`        | `boolean`                                                                   | Auth operation status        |
| `mode`      | `"none" \| "missing" \| "api_key" \| "oauth" \| "oauth_pending" \| "error"` | Optional resulting auth mode |
| `message`   | `string`                                                                    | Result detail                |

---

### provider_catalog

Provider catalog metadata. Sent on connection and after model changes.

```json
{
  "type": "provider_catalog",
  "sessionId": "...",
  "all": [
    {
      "id": "openai",
      "name": "OpenAI",
      "models": [
        {
          "id": "gpt-5.4",
          "displayName": "GPT-5.4",
          "knowledgeCutoff": "August 2025",
          "supportsImageInput": true
        },
        {
          "id": "gpt-5.6-experimental",
          "displayName": "GPT 5.6 Experimental",
          "knowledgeCutoff": "Unknown",
          "supportsImageInput": false,
          "enabled": false
        }
      ],
      "defaultModel": "gpt-5.4"
    },
    {
      "id": "lmstudio",
      "name": "LM Studio",
      "models": [
        {
          "id": "local/qwen-2.5",
          "displayName": "Qwen 2.5 Local",
          "knowledgeCutoff": "Unknown",
          "supportsImageInput": false
        }
      ],
      "defaultModel": "local/qwen-2.5",
      "state": "ready"
    }
  ],
  "default": {
    "openai": "gpt-5.4",
    "lmstudio": "local/qwen-2.5",
    "opencode-go": "glm-5",
    "opencode-zen": "glm-5",
    "google": "gemini-3.1-pro-preview"
  },
  "connected": ["openai", "lmstudio", "opencode-go", "opencode-zen"]
}
```

| Field       | Type                     | Description                                                                                                                          |
| ----------- | ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `type`      | `"provider_catalog"`     | —                                                                                                                                    |
| `sessionId` | `string`                 | Session identifier                                                                                                                   |
| `all`       | `ProviderCatalogEntry[]` | All available providers with their models                                                                                            |
| `default`   | `Record<string, string>` | Default model per provider (includes current session's selection)                                                                    |
| `connected` | `string[]`               | Provider IDs that are currently usable. For local providers like LM Studio this can be based on reachability rather than stored auth |

Provider discovery checks existing Codex, Claude Code, and Antigravity CLI sign-ins when no
explicit credentials are configured. A detected client is listed in `connected` and reported
by `cowork/provider/status/refresh` with `mode: "oauth"` and `methodId: "oauth_client"`.
This status identifies a sign-in managed by the client. It is never a method for starting a
Cowork login or signing out of the client. Antigravity uses its [official ACP interface](https://antigravity.google/docs/cli/acp/).

Model entries may carry an optional `enabled` flag. When absent, the model is enabled. `"enabled": false` means the model should be hidden from model pickers, but an explicit selection of a disabled model is still honored at turn time — disabling is a visibility preference, not a hard block. Defaults: open-model aggregator providers (Together AI, NVIDIA, MiniMax, Baseten, Fireworks, Fire Pass, OpenCode) enable a curated cross-provider set — Nemotron 3 Ultra, MiniMax M3, GLM 5.2, Kimi K2.6, DeepSeek V4 Pro, and DeepSeek V4 Flash (matched by model ID, including provider-specific spellings such as `kimi-k2p6`) — falling back to the model registry when a catalog carries none of them. Other providers enable their registry models; user-added custom models, Codex app-server models, and Antigravity ACP models are always enabled by default. Everything else starts disabled. Clients change preferences with `cowork/provider/model/setEnabled` (params: `cwd?`, `provider`, `models: [{ "id": string, "enabled": boolean }, ...]`) and clear a provider's overrides with `cowork/provider/model/resetEnabled` (params: `cwd?`, `provider`); both return the updated `provider_catalog` event as `{ "event": ... }`. LM Studio is excluded — its model visibility is a client-side concern.

For providers that support per-model server-side context compaction (`google`), clients can toggle a model's compaction mode with `cowork/provider/model/setCompaction` (params: `cwd?`, `provider`, `model`, `compaction: "disabled" | "auto"`), returning the updated `provider_catalog` event as `{ "event": ... }`. Compaction defaults to `"disabled"` (omitted from the catalog); models set to `"auto"` carry `runtimeOptions.compaction = "auto"` and send `context_management: { "compaction": "auto" }` on requests. `cowork/provider/model/resetEnabled` and provider logout also clear compaction overrides.

---

### provider_auth_methods

Auth method registry for all providers.

```json
{
  "type": "provider_auth_methods",
  "sessionId": "...",
  "methods": {
    "openai": [{ "id": "api_key", "type": "api", "label": "API key" }],
    "opencode-go": [{ "id": "api_key", "type": "api", "label": "API key" }],
    "opencode-zen": [{ "id": "api_key", "type": "api", "label": "API key" }],
    "codex-cli": [
      {
        "id": "oauth_cli",
        "type": "oauth",
        "label": "Sign in with ChatGPT (browser)",
        "oauthMode": "auto"
      },
      { "id": "api_key", "type": "api", "label": "API key" }
    ]
  }
}
```

| Field       | Type                                   | Description                         |
| ----------- | -------------------------------------- | ----------------------------------- |
| `type`      | `"provider_auth_methods"`              | —                                   |
| `sessionId` | `string`                               | Session identifier                  |
| `methods`   | `Record<string, ProviderAuthMethod[]>` | Auth methods keyed by provider name |

---

### provider_auth_challenge

Auth challenge payload returned after `provider_auth_authorize`.

```json
{
  "type": "provider_auth_challenge",
  "sessionId": "...",
  "provider": "codex-cli",
  "methodId": "oauth_cli",
  "challenge": {
    "method": "auto",
    "instructions": "Codex app-server owns the browser sign-in flow and local credential storage."
  }
}
```

| Field       | Type                        | Description                                                             |
| ----------- | --------------------------- | ----------------------------------------------------------------------- |
| `type`      | `"provider_auth_challenge"` | —                                                                       |
| `sessionId` | `string`                    | Session identifier                                                      |
| `provider`  | `ProviderName`              | Provider this challenge is for                                          |
| `methodId`  | `string`                    | Auth method identifier                                                  |
| `challenge` | `ProviderAuthChallenge`     | Challenge details (see [ProviderAuthChallenge](#providerauthchallenge)) |

---

### provider_auth_result

Auth completion result after `provider_auth_callback`, `provider_auth_set_api_key`, `provider_auth_copy_api_key`, or `provider_auth_logout`.

```json
{
  "type": "provider_auth_result",
  "sessionId": "...",
  "provider": "openai",
  "methodId": "api_key",
  "ok": true,
  "mode": "api_key",
  "message": "API key verified successfully."
}
```

| Field       | Type                                      | Description                   |
| ----------- | ----------------------------------------- | ----------------------------- |
| `type`      | `"provider_auth_result"`                  | —                             |
| `sessionId` | `string`                                  | Session identifier            |
| `provider`  | `ProviderName`                            | Provider                      |
| `methodId`  | `string`                                  | Auth method identifier        |
| `ok`        | `boolean`                                 | Whether auth succeeded        |
| `mode`      | `"api_key" \| "oauth" \| "oauth_pending"` | Optional. Present on success  |
| `message`   | `string`                                  | Human-readable result message |

---

### provider_status

Current provider connection/auth status list. Sent on connection, after auth changes, and on `refresh_provider_status`.

```json
{
  "type": "provider_status",
  "sessionId": "...",
  "providers": [
    {
      "provider": "openai",
      "authorized": true,
      "verified": true,
      "mode": "api_key",
      "account": { "email": "user@example.com" },
      "message": "Connected",
      "checkedAt": "2026-02-19T18:00:00.000Z",
      "savedApiKeyMasks": { "api_key": "sk-...xxxx" }
    }
  ]
}
```

| Field       | Type                | Description                                                      |
| ----------- | ------------------- | ---------------------------------------------------------------- |
| `type`      | `"provider_status"` | —                                                                |
| `sessionId` | `string`            | Session identifier                                               |
| `providers` | `ProviderStatus[]`  | Status for each provider (see [ProviderStatus](#providerstatus)) |

Notes:

- `savedApiKeyMasks` values are always masked and never include raw secret values.
- `savedFieldMasks` values are always masked or pre-redacted summaries; raw credential values are never emitted.

---

### session_busy

Busy/idle state transitions for an agent turn with context.

```json
{
  "type": "session_busy",
  "sessionId": "...",
  "busy": true,
  "turnId": "turn-abc",
  "cause": "user_message"
}
```

```json
{
  "type": "session_busy",
  "sessionId": "...",
  "busy": false,
  "turnId": "turn-abc",
  "outcome": "completed"
}
```

| Field       | Type                                     | Description                                                       |
| ----------- | ---------------------------------------- | ----------------------------------------------------------------- |
| `type`      | `"session_busy"`                         | —                                                                 |
| `sessionId` | `string`                                 | Session identifier                                                |
| `busy`      | `boolean`                                | `true` when a turn starts, `false` when it ends                   |
| `turnId`    | `string?`                                | Unique turn identifier (present on both busy=true and busy=false) |
| `cause`     | `"user_message" \| "command"?`           | What triggered the turn (present on busy=true)                    |
| `outcome`   | `"completed" \| "cancelled" \| "error"?` | How the turn ended (present on busy=false)                        |

---

### steer_accepted

Acknowledges that a `steer_message` was accepted for the active turn. The steer is not yet part of persistent history when this event is emitted; it is only committed if and when the runtime drains it at a safe step boundary.

```json
{
  "type": "steer_accepted",
  "sessionId": "...",
  "turnId": "turn-abc",
  "text": "Use a shorter answer",
  "clientMessageId": "steer-1"
}
```

| Field             | Type               | Description                                                                                                                           |
| ----------------- | ------------------ | ------------------------------------------------------------------------------------------------------------------------------------- |
| `type`            | `"steer_accepted"` | —                                                                                                                                     |
| `sessionId`       | `string`           | Session identifier                                                                                                                    |
| `turnId`          | `string`           | Active turn identifier                                                                                                                |
| `text`            | `string`           | Accepted steer text                                                                                                                   |
| `clientMessageId` | `string?`          | Echoed from the original `steer_message` if provided                                                                                  |
| `steerRequestId`  | `string?`          | Stable server-generated JSON-RPC correlation id for matching a `turn/steer` acceptance, materialization, or later dropped-queue error |

---

### log

Tool or runtime log line.

```json
{ "type": "log", "sessionId": "...", "line": "[tool:bash] Running: ls -la" }
```

| Field       | Type     | Description        |
| ----------- | -------- | ------------------ |
| `type`      | `"log"`  | —                  |
| `sessionId` | `string` | Session identifier |
| `line`      | `string` | Log line text      |

---

### todos

Current todo state list. Sent whenever the todo list changes.

```json
{
  "type": "todos",
  "sessionId": "...",
  "todos": [
    { "content": "Fix login bug", "status": "in_progress", "activeForm": "Fixing login bug" }
  ]
}
```

| Field       | Type         | Description                                |
| ----------- | ------------ | ------------------------------------------ |
| `type`      | `"todos"`    | —                                          |
| `sessionId` | `string`     | Session identifier                         |
| `todos`     | `TodoItem[]` | Full todo list (see [TodoItem](#todoitem)) |

---

### ask

Internal session event recorded when the harness asks the user for text or option input. On the JSON-RPC wire, the same prompt is sent as the server request `item/tool/requestUserInput`.

```json
{
  "type": "ask",
  "sessionId": "...",
  "requestId": "req-abc",
  "question": "Which file should I modify?",
  "options": ["src/main.ts", "src/index.ts"]
}
```

| Field       | Type        | Description                                                |
| ----------- | ----------- | ---------------------------------------------------------- |
| `type`      | `"ask"`     | —                                                          |
| `sessionId` | `string`    | Session identifier                                         |
| `requestId` | `string`    | Unique request ID, mirrored in the JSON-RPC server request |
| `question`  | `string`    | The question to present to the user                        |
| `options`   | `string[]?` | Optional list of suggested options                         |

Client guidance:

- Use `"[skipped]"` as an explicit skip response when the user dismisses/skips.
- Do not send blank answers. Blank/whitespace JSON-RPC responses are rejected and the same ask is re-sent.

---

### approval

Internal session event recorded when an action needs user approval. There are two kinds:

1. **Sandbox-denial escalation** (`dangerous: true`, `reasonCode: "sandbox_denied_escalation"`): the OS sandbox (see [Sandbox](./sandbox.md)) is the enforcement boundary, so this is emitted when a sandboxed command failed like a sandbox denial and the agent wants to retry it unsandboxed (escalate-on-failure), or when a restrictive command would fall back to unsandboxed execution because no backend is available. Approving runs the command with full access; rejecting returns the sandbox failure/refusal to the model.
2. **Ordinary approval** (`dangerous: false`, `reasonCode: "requires_manual_review"`): a provider/tool approval that is NOT a sandbox escape — e.g. the Codex app-server `item/commandExecution/requestApproval` and `item/fileChange/requestApproval` prompts, routed through `approveCommand` without a sandbox reason. Clients should render these as normal approval prompts, not as "escape the sandbox".

YOLO mode never prompts: it auto-approves ordinary approvals AND sandbox-denial escalations, and the session's own commands already run outside the OS sandbox (`danger-full-access`), so escalations rarely arise in the first place. Hard floors are unaffected — an explicit `read-only` sandbox mode, read-only roles, and scoped children (targetPaths) keep their sandbox and are never offered an escalation, so YOLO cannot widen them. On the JSON-RPC wire, the prompt is always sent as the server request `item/commandExecution/requestApproval` — upstream Codex app-server `item/fileChange/requestApproval` requests are handled internally and surface through the same `approveCommand` prompt.

For a sandbox-denial escalation the event also carries `detail` (a short, safe-to-display reason the command was blocked) and `category` (`"filesystem"` or `"network"`) so clients can render a clear, inline, sandbox-aware approval ("re-run with full disk + network access?") instead of a generic command-approval prompt. These fields are omitted for ordinary approvals. They are mirrored on the JSON-RPC server request `item/commandExecution/requestApproval` params (`detail`, `category`).

```json
{
  "type": "approval",
  "sessionId": "...",
  "requestId": "req-def",
  "command": "rm -rf /tmp/build",
  "dangerous": true,
  "reasonCode": "sandbox_denied_escalation",
  "detail": "The OS sandbox blocked a write outside the workspace for this command.",
  "category": "filesystem"
}
```

| Field        | Type                                   | Description                                                                                                                     |
| ------------ | -------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `type`       | `"approval"`                           | —                                                                                                                               |
| `sessionId`  | `string`                               | Session identifier                                                                                                              |
| `requestId`  | `string`                               | Unique request ID, mirrored in the JSON-RPC server request                                                                      |
| `command`    | `string`                               | The shell command (or action) awaiting approval                                                                                 |
| `dangerous`  | `boolean`                              | `true` for a sandbox escape (running outside the sandbox); `false` for an ordinary approval                                     |
| `reasonCode` | `ApprovalRiskCode`                     | `"sandbox_denied_escalation"` for a sandbox escape, else `"requires_manual_review"` (see [ApprovalRiskCode](#approvalriskcode)) |
| `detail`     | `string` (optional)                    | Human-readable reason the command was blocked; present for sandbox escalations only                                             |
| `category`   | `"filesystem" \| "network"` (optional) | Sandbox-denial classification; present for sandbox escalations only                                                             |

---

### config_updated

Updated session public config after a JSON-RPC model/config method or other runtime change.

```json
{
  "type": "config_updated",
  "sessionId": "...",
  "config": {
    "provider": "openai",
    "model": "gpt-5.4",
    "workingDirectory": "/path/to/project"
  }
}
```

| Field       | Type               | Description                                          |
| ----------- | ------------------ | ---------------------------------------------------- |
| `type`      | `"config_updated"` | —                                                    |
| `sessionId` | `string`           | Session identifier                                   |
| `config`    | `PublicConfig`     | Updated config (same shape as `server_hello.config`) |

---

### tools

Tool metadata list response to `list_tools`.

```json
{
  "type": "tools",
  "sessionId": "...",
  "tools": [
    { "name": "bash", "description": "Execute a shell command" },
    { "name": "read", "description": "Read a file from disk" }
  ]
}
```

| Field       | Type                                           | Description                                                                                                                                                                                                                                                                                                                                                |
| ----------- | ---------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`      | `"tools"`                                      | —                                                                                                                                                                                                                                                                                                                                                          |
| `sessionId` | `string`                                       | Session identifier                                                                                                                                                                                                                                                                                                                                         |
| `tools`     | `Array<{ name: string; description: string }>` | Sorted list of effective tools with name and first line of description. For `codex-cli`, this reports the hybrid boundary: Cowork coordination tools are listed, while Cowork local shell/file/search/web tools are omitted because Codex app-server owns them natively. Note: MCP tools are loaded dynamically during turns and not included in this list |

---

### commands

Command metadata list response to `list_commands`.

```json
{
  "type": "commands",
  "sessionId": "...",
  "commands": [
    {
      "name": "review",
      "description": "Run a code review",
      "source": "skill",
      "hints": ["/review"]
    }
  ]
}
```

| Field       | Type            | Description                                          |
| ----------- | --------------- | ---------------------------------------------------- |
| `type`      | `"commands"`    | —                                                    |
| `sessionId` | `string`        | Session identifier                                   |
| `commands`  | `CommandInfo[]` | Available commands (see [CommandInfo](#commandinfo)) |

---

### skills_list

Skill metadata list response to `list_skills`. Also sent after skill enable/disable/delete operations.

```json
{
  "type": "skills_list",
  "sessionId": "...",
  "skills": [
    {
      "name": "commit",
      "path": "...",
      "source": "global",
      "enabled": true,
      "triggers": ["/commit"],
      "description": "Create a git commit"
    }
  ]
}
```

| Field       | Type            | Description                                                        |
| ----------- | --------------- | ------------------------------------------------------------------ |
| `type`      | `"skills_list"` | —                                                                  |
| `sessionId` | `string`        | Session identifier                                                 |
| `skills`    | `SkillEntry[]`  | All skills including disabled ones (see [SkillEntry](#skillentry)) |

---

### skill_content

Skill content payload response to `read_skill`.

```json
{
  "type": "skill_content",
  "sessionId": "...",
  "skill": {
    "name": "commit",
    "path": "...",
    "source": "global",
    "enabled": true,
    "triggers": ["/commit"],
    "description": "..."
  },
  "content": "# Commit Skill\n\nCreate a git commit..."
}
```

| Field       | Type              | Description                                    |
| ----------- | ----------------- | ---------------------------------------------- |
| `type`      | `"skill_content"` | —                                              |
| `sessionId` | `string`          | Session identifier                             |
| `skill`     | `SkillEntry`      | Skill metadata (see [SkillEntry](#skillentry)) |
| `content`   | `string`          | Skill file content (front matter stripped)     |

---

### skills_catalog

Full skills catalog snapshot for the desktop skills manager.

```json
{
  "type": "skills_catalog",
  "sessionId": "...",
  "catalog": {
    "scopes": [],
    "effectiveSkills": [],
    "installations": []
  },
  "mutationBlocked": false,
  "clearedMutationPendingKeys": ["install:project"]
}
```

| Field                        | Type                   | Description                                                                           |
| ---------------------------- | ---------------------- | ------------------------------------------------------------------------------------- |
| `type`                       | `"skills_catalog"`     | —                                                                                     |
| `sessionId`                  | `string`               | Session identifier                                                                    |
| `catalog`                    | `SkillCatalogSnapshot` | Full catalog snapshot                                                                 |
| `mutationBlocked`            | `boolean`              | Whether install/update/delete/enable/disable/copy are currently blocked               |
| `clearedMutationPendingKeys` | `string[]?`            | Optional pending mutation keys completed by this refresh; omit on plain catalog reads |
| `mutationBlockedReason`      | `string?`              | Optional explanation when blocked                                                     |

Feature-owned built-in skills (`task`, `memories`) never appear in `catalog.installations` or `catalog.effectiveSkills`: they are backend services gated by their features (the `tasks` feature flag and `advancedMemory` respectively), only discoverable to agents while the owning feature is enabled, and never user-toggleable through skill management. User- or project-installed skills that share those names are unaffected.

---

### plugins_catalog

Full plugin catalog snapshot for the desktop plugin manager.

```json
{
  "type": "plugins_catalog",
  "sessionId": "...",
  "catalog": {
    "plugins": [],
    "availablePlugins": [],
    "warnings": []
  },
  "availablePluginsPartial": true,
  "clearedMutationPendingKeys": ["plugin:install:user"]
}
```

| Field                        | Type                    | Description                                                                                                                                                           |
| ---------------------------- | ----------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`                       | `"plugins_catalog"`     | —                                                                                                                                                                     |
| `sessionId`                  | `string`                | Session identifier                                                                                                                                                    |
| `catalog`                    | `PluginCatalogSnapshot` | Plugin catalog snapshot                                                                                                                                               |
| `availablePluginsPartial`    | `boolean?`              | True when `availablePlugins` only reflects a local snapshot and clients should keep stable cached marketplace-only rows until an authoritative remote refresh arrives |
| `clearedMutationPendingKeys` | `string[]?`             | Optional pending plugin mutation keys completed by this refresh; omit on plain catalog reads                                                                          |

---

### marketplaces_list

Configured marketplace registry snapshot (built-in marketplace first, then user-added marketplaces in file order). Returned by `cowork/marketplaces/read`, `cowork/marketplaces/add`, and `cowork/marketplaces/remove`.

```json
{
  "type": "marketplaces_list",
  "sessionId": "...",
  "marketplaces": [
    {
      "id": "mweinbach/cowork-skills-plugins",
      "repo": "mweinbach/cowork-skills-plugins",
      "ref": "main",
      "url": "https://github.com/mweinbach/cowork-skills-plugins/tree/main",
      "marketplacePath": ".agents/plugins/marketplace.json",
      "builtIn": true,
      "displayName": "Cowork Skills & Plugins",
      "pluginCount": 4,
      "skillCount": 12
    },
    {
      "id": "acme/team-marketplace",
      "repo": "acme/team-marketplace",
      "ref": "main",
      "url": "https://github.com/acme/team-marketplace/tree/main",
      "marketplacePath": ".agents/plugins/marketplace.json",
      "builtIn": false,
      "fetchError": "Failed to fetch remote marketplace: 404 Not Found",
      "addedAt": "2026-07-05T00:00:00.000Z"
    }
  ]
}
```

| Field                            | Type                     | Description                                                                       |
| -------------------------------- | ------------------------ | --------------------------------------------------------------------------------- |
| `type`                           | `"marketplaces_list"`    | —                                                                                 |
| `sessionId`                      | `string`                 | Session identifier                                                                |
| `marketplaces`                   | `MarketplaceListEntry[]` | Configured marketplaces, built-in first                                           |
| `marketplaces[].id`              | `string`                 | Lowercase-normalized owner/repo identity                                          |
| `marketplaces[].repo`            | `string`                 | GitHub owner/repo slug                                                            |
| `marketplaces[].ref`             | `string`                 | Git ref the manifest is read from (default `main`)                                |
| `marketplaces[].url`             | `string`                 | `https://github.com/{repo}/tree/{ref}`                                            |
| `marketplaces[].marketplacePath` | `string`                 | Manifest path inside the repo                                                     |
| `marketplaces[].builtIn`         | `boolean`                | True only for the implicit built-in marketplace (not removable)                   |
| `marketplaces[].displayName`     | `string?`                | Marketplace display name from its fetched manifest; omitted when the fetch failed |
| `marketplaces[].pluginCount`     | `number?`                | Plugin entry count from the fetched manifest; omitted when the fetch failed       |
| `marketplaces[].skillCount`      | `number?`                | Skill entry count from the fetched manifest; omitted when the fetch failed        |
| `marketplaces[].fetchError`      | `string?`                | Manifest fetch/parse error; present only when the fetch failed                    |
| `marketplaces[].addedAt`         | `string?`                | ISO timestamp when the user added the marketplace; absent for the built-in entry  |

---

### marketplace_detail

Everything one configured marketplace includes, annotated with local installed state. Returned by `cowork/marketplaces/detail`. The detail is assembled server-side: the marketplace manifest is fetched fresh, then matched against the local plugin catalog and skill installations.

```json
{
  "type": "marketplace_detail",
  "sessionId": "...",
  "detail": {
    "source": {
      "id": "mweinbach/cowork-skills-plugins",
      "repo": "mweinbach/cowork-skills-plugins",
      "ref": "main",
      "url": "https://github.com/mweinbach/cowork-skills-plugins/tree/main",
      "marketplacePath": ".agents/plugins/marketplace.json",
      "builtIn": true,
      "displayName": "Cowork Skills & Plugins",
      "pluginCount": 2,
      "skillCount": 1
    },
    "plugins": [
      {
        "name": "workspace-tools",
        "displayName": "Workspace Tools",
        "category": "Productivity",
        "installed": true,
        "enabled": true,
        "skills": ["documents", "spreadsheets"],
        "mcpServers": ["workspace-tools-server"]
      },
      {
        "name": "figma-toolkit",
        "displayName": "Figma Toolkit",
        "category": "Design",
        "installed": false,
        "installSource": "https://github.com/mweinbach/cowork-skills-plugins/tree/main/plugins/figma-toolkit",
        "skills": [],
        "mcpServers": []
      }
    ],
    "skills": [
      {
        "name": "create-skill",
        "displayName": "Create Skill",
        "category": "Authoring",
        "installed": false,
        "installSource": "https://github.com/mweinbach/cowork-skills-plugins/tree/main/skills/create-skill"
      }
    ],
    "connectors": [
      {
        "name": "workspace-tools-server",
        "pluginName": "workspace-tools",
        "pluginDisplayName": "Workspace Tools",
        "installed": true
      }
    ]
  }
}
```

| Field                                   | Type                   | Description                                                                                                                         |
| --------------------------------------- | ---------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `type`                                  | `"marketplace_detail"` | —                                                                                                                                   |
| `sessionId`                             | `string`               | Session identifier                                                                                                                  |
| `detail.source`                         | `MarketplaceListEntry` | Same entry shape as a `marketplaces_list` item for the requested id (counts always present since the manifest fetch succeeded)      |
| `detail.plugins`                        | `array`                | Every plugin entry in the manifest, manifest order                                                                                  |
| `detail.plugins[].name`                 | `string`               | Plugin id from the manifest                                                                                                         |
| `detail.plugins[].displayName`          | `string`               | Manifest `interface.displayName`, falling back to `name`                                                                            |
| `detail.plugins[].category`             | `string?`              | Manifest category                                                                                                                   |
| `detail.plugins[].icon`                 | `string?`              | Manifest icon/logo URL or `data:` URI                                                                                               |
| `detail.plugins[].installed`            | `boolean`              | True when an installed plugin with the same id records this marketplace as its provenance                                           |
| `detail.plugins[].enabled`              | `boolean?`             | Present only when installed                                                                                                         |
| `detail.plugins[].installSource`        | `string?`              | GitHub tree URL for `cowork/plugins/install`; present only when not installed                                                       |
| `detail.plugins[].skills`               | `string[]`             | Bundled skill raw names of the installed copy; empty when not installed                                                             |
| `detail.plugins[].mcpServers`           | `string[]`             | Bundled MCP server names of the installed copy; empty when not installed                                                            |
| `detail.skills`                         | `array`                | Every standalone skill entry in the manifest, manifest order                                                                        |
| `detail.skills[].installed`             | `boolean`              | True when a standalone installation matches by origin repo + name (or recorded install source)                                      |
| `detail.skills[].enabled`               | `boolean?`             | Present only when installed                                                                                                         |
| `detail.skills[].installSource`         | `string?`              | GitHub tree URL for `cowork/skills/install`; present only when not installed                                                        |
| `detail.connectors`                     | `array`                | MCP servers contributed by this marketplace's installed plugins; connectors of uninstalled plugins are unknowable from the manifest |
| `detail.connectors[].name`              | `string`               | MCP server name                                                                                                                     |
| `detail.connectors[].pluginName`        | `string`               | Owning plugin id                                                                                                                    |
| `detail.connectors[].pluginDisplayName` | `string`               | Owning plugin display name                                                                                                          |
| `detail.connectors[].installed`         | `boolean`              | Always `true` (only installed plugins contribute connectors)                                                                        |

---

### skill_installation

Detailed metadata and content payload for one installation copy.

```json
{
  "type": "skill_installation",
  "sessionId": "...",
  "installation": { "installationId": "inst-123", "name": "commit" },
  "content": "# Commit Skill"
}
```

| Field          | Type                             | Description                                                 |
| -------------- | -------------------------------- | ----------------------------------------------------------- |
| `type`         | `"skill_installation"`           | —                                                           |
| `sessionId`    | `string`                         | Session identifier                                          |
| `installation` | `SkillInstallationEntry \| null` | Detailed installation metadata or `null` when not found     |
| `content`      | `string \| null`                 | Skill file content with front matter stripped when readable |

---

### skill_install_preview

Preview payload emitted in response to `skill_install_preview` and after successful install/update operations.

`fromUserPreviewRequest` distinguishes user-initiated previews from install/update side effects so clients can keep “preview loading” state until the matching preview response arrives.

```json
{
  "type": "skill_install_preview",
  "sessionId": "...",
  "fromUserPreviewRequest": true,
  "preview": {
    "source": {
      "kind": "github_repo",
      "raw": "example/skills",
      "displaySource": "https://github.com/example/skills"
    },
    "targetScope": "project",
    "candidates": [],
    "warnings": []
  }
}
```

| Field                    | Type                      | Description                                                                                                                                                                        |
| ------------------------ | ------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`                   | `"skill_install_preview"` | —                                                                                                                                                                                  |
| `sessionId`              | `string`                  | Session identifier                                                                                                                                                                 |
| `fromUserPreviewRequest` | `boolean?`                | `true` for the direct reply to client `skill_install_preview`; `false` after successful `skill_install` / `skill_installation_update`. Omitted on older servers — treat as `true`. |
| `preview`                | `SkillInstallPreview`     | Install preview payload                                                                                                                                                            |

---

### skill_installation_update_check

Update-check result for a managed installation.

```json
{
  "type": "skill_installation_update_check",
  "sessionId": "...",
  "result": {
    "installationId": "inst-123",
    "canUpdate": true
  }
}
```

| Field       | Type                                | Description         |
| ----------- | ----------------------------------- | ------------------- |
| `type`      | `"skill_installation_update_check"` | —                   |
| `sessionId` | `string`                            | Session identifier  |
| `result`    | `SkillUpdateCheckResult`            | Update-check result |

---

### plugin_update_check

Update-check result for a managed plugin.

```json
{
  "type": "plugin_update_check",
  "sessionId": "...",
  "result": {
    "pluginId": "workspace-tools",
    "scope": "user",
    "canUpdate": true
  }
}
```

| Field       | Type                      | Description         |
| ----------- | ------------------------- | ------------------- |
| `type`      | `"plugin_update_check"`   | —                   |
| `sessionId` | `string`                  | Session identifier  |
| `result`    | `PluginUpdateCheckResult` | Update-check result |

---

### session_backup_state

Backup/checkpoint state. Sent in response to backup operations and after automatic checkpoints when `backupsEnabled` is true. When backups are disabled, explicit backup-state requests report `status: "disabled"` and automatic checkpoints are skipped.

```json
{
  "type": "session_backup_state",
  "sessionId": "...",
  "reason": "manual_checkpoint",
  "backup": {
    "status": "ready",
    "sessionId": "...",
    "workingDirectory": "/path/to/project",
    "backupDirectory": "/path/to/backup",
    "createdAt": "2026-02-19T18:00:00.000Z",
    "originalSnapshot": { "kind": "directory" },
    "checkpoints": [
      {
        "id": "cp-0001",
        "index": 1,
        "createdAt": "2026-02-19T18:00:00.000Z",
        "trigger": "initial",
        "changed": false,
        "patchBytes": 0
      }
    ]
  }
}
```

| Field       | Type                                                                               | Description                                                                   |
| ----------- | ---------------------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| `type`      | `"session_backup_state"`                                                           | —                                                                             |
| `sessionId` | `string`                                                                           | Session identifier                                                            |
| `reason`    | `"requested" \| "auto_checkpoint" \| "manual_checkpoint" \| "restore" \| "delete"` | What triggered this state emission                                            |
| `backup`    | `SessionBackupPublicState`                                                         | Full backup state (see [SessionBackupPublicState](#sessionbackuppublicstate)) |

Notes:

- New backups seed `cp-0001` immediately from the session-start snapshot with `trigger: "initial"`.
- When backups are turned off for a live session, `backup.status` is `"disabled"` and both `backupDirectory` and `checkpoints` are empty.
- Workspace backup JSON-RPC methods remain registered for compatibility. If `backupsEnabled` is false, they return a `backup_error` instead of initializing backup state or scanning backup directories.

---

### workspace_backups

Workspace-scoped backup snapshot for the control session's current `workingDirectory`. This event is only produced by the advanced backup APIs when `backupsEnabled` is true.

```json
{
  "type": "workspace_backups",
  "sessionId": "...",
  "workspacePath": "/path/to/project",
  "backups": [
    {
      "targetSessionId": "abc-123",
      "lifecycle": "deleted",
      "status": "ready",
      "workingDirectory": "/path/to/project",
      "backupDirectory": "/path/to/backup",
      "originalSnapshotKind": "directory",
      "originalSnapshotBytes": 8192,
      "checkpointBytesTotal": 4096,
      "totalBytes": 12288,
      "checkpoints": [],
      "createdAt": "2026-02-19T18:00:00.000Z",
      "updatedAt": "2026-02-19T18:10:00.000Z"
    }
  ]
}
```

| Field           | Type                           | Description                                      |
| --------------- | ------------------------------ | ------------------------------------------------ |
| `type`          | `"workspace_backups"`          | —                                                |
| `sessionId`     | `string`                       | Control-session identifier                       |
| `workspacePath` | `string`                       | Workspace path this snapshot covers              |
| `backups`       | `WorkspaceBackupPublicEntry[]` | One entry per backup directory for the workspace |

---

### workspace_backup_delta

Changed-file preview for a specific workspace backup checkpoint.

```json
{
  "type": "workspace_backup_delta",
  "sessionId": "...",
  "targetSessionId": "abc-123",
  "checkpointId": "cp-0001",
  "baselineLabel": "Original snapshot",
  "currentLabel": "cp-0001",
  "counts": {
    "added": 2,
    "modified": 4,
    "deleted": 1
  },
  "files": [
    {
      "path": "src/server/protocol.ts",
      "change": "modified",
      "kind": "file"
    }
  ],
  "truncated": false
}
```

| Field             | Type                                                   | Description                                       |
| ----------------- | ------------------------------------------------------ | ------------------------------------------------- |
| `type`            | `"workspace_backup_delta"`                             | —                                                 |
| `sessionId`       | `string`                                               | Control-session identifier                        |
| `targetSessionId` | `string`                                               | Session identifier that owns the backup directory |
| `checkpointId`    | `string`                                               | Selected checkpoint identifier                    |
| `baselineLabel`   | `string`                                               | Comparison baseline label                         |
| `currentLabel`    | `string`                                               | Selected checkpoint label                         |
| `counts`          | `{ added: number; modified: number; deleted: number }` | Aggregate file-change counts for the full delta   |
| `files`           | `WorkspaceBackupDeltaFile[]`                           | Changed-file preview list                         |
| `truncated`       | `boolean`                                              | Whether the preview file list was capped          |

---

### turn_usage

Token usage data for a completed turn. Emitted after the final assistant output when the provider returns usage data.

```json
{
  "type": "turn_usage",
  "sessionId": "...",
  "turnId": "turn-abc",
  "usage": {
    "promptTokens": 1234,
    "completionTokens": 567,
    "totalTokens": 1801,
    "cachedPromptTokens": 234,
    "cacheWritePromptTokens": 56,
    "reasoningOutputTokens": 120,
    "estimatedCostUsd": 0.0042
  }
}
```

| Field                          | Type           | Description                                                                                                                                          |
| ------------------------------ | -------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`                         | `"turn_usage"` | —                                                                                                                                                    |
| `sessionId`                    | `string`       | Session identifier                                                                                                                                   |
| `turnId`                       | `string`       | Turn this usage belongs to                                                                                                                           |
| `usage.promptTokens`           | `number`       | Total input tokens consumed, including cached prompt tokens when the provider reports them                                                           |
| `usage.completionTokens`       | `number`       | Output tokens generated. For OpenAI/Codex reasoning models this includes reasoning output tokens                                                     |
| `usage.totalTokens`            | `number`       | Total tokens                                                                                                                                         |
| `usage.cachedPromptTokens`     | `number`       | Cache-read/cached input tokens reported for the turn, when available. This is a subset of `usage.promptTokens`                                       |
| `usage.cacheWritePromptTokens` | `number`       | Cache-write/cache-creation input tokens reported for the turn, when available. This is a subset of `usage.promptTokens`                              |
| `usage.reasoningOutputTokens`  | `number`       | Reasoning output tokens reported for the turn, when available. This is a subset/breakdown of `usage.completionTokens` for current OpenAI/Codex usage |
| `usage.estimatedCostUsd`       | `number`       | Turn cost estimate in USD when the runtime can provide one                                                                                           |

---

### session_usage

Accumulated session usage and budget status. Sent in response to `get_session_usage`, `set_session_usage_budget`, and automatically when tracked usage changes. Threshold crossings also emit [budget_warning](#budget_warning) and [budget_exceeded](#budget_exceeded) immediately.

```json
{
  "type": "session_usage",
  "sessionId": "...",
  "usage": {
    "sessionId": "abc-123",
    "totalTurns": 12,
    "totalPromptTokens": 5000,
    "totalCompletionTokens": 2000,
    "totalCachedPromptTokens": 1200,
    "totalCacheWritePromptTokens": 300,
    "totalReasoningOutputTokens": 600,
    "totalTokens": 7000,
    "estimatedTotalCostUsd": 0.45,
    "costTrackingAvailable": true,
    "byModel": [],
    "turns": [],
    "budgetStatus": {
      "configured": true,
      "warnAtUsd": 10.0,
      "stopAtUsd": 50.0,
      "warningTriggered": false,
      "stopTriggered": false,
      "currentCostUsd": 0.45
    },
    "createdAt": "2026-03-09T18:00:00.000Z",
    "updatedAt": "2026-03-09T18:05:00.000Z"
  }
}
```

| Field       | Type                           | Description                                                                                                           |
| ----------- | ------------------------------ | --------------------------------------------------------------------------------------------------------------------- |
| `type`      | `"session_usage"`              | —                                                                                                                     |
| `sessionId` | `string`                       | Session identifier                                                                                                    |
| `usage`     | `SessionUsageSnapshot \| null` | Cumulative usage snapshot (see [SessionUsageSnapshot](#sessionusagesnapshot)), or `null` when tracking is unavailable |

---

### budget_warning

Structured soft-budget alert emitted when cumulative tracked cost first reaches the configured warning threshold for the current budget configuration.

```json
{
  "type": "budget_warning",
  "sessionId": "...",
  "currentCostUsd": 4.2,
  "thresholdUsd": 4.0,
  "message": "⚠️  Budget warning: session cost $4.20 has reached the warning threshold of $4.00."
}
```

| Field            | Type               | Description                                                   |
| ---------------- | ------------------ | ------------------------------------------------------------- |
| `type`           | `"budget_warning"` | —                                                             |
| `sessionId`      | `string`           | Session identifier                                            |
| `currentCostUsd` | `number`           | Current cumulative tracked cost in USD when the warning fired |
| `thresholdUsd`   | `number`           | Warning threshold that was crossed                            |
| `message`        | `string`           | Human-readable alert message                                  |

---

### budget_exceeded

Structured hard-budget alert emitted when cumulative tracked cost first reaches or exceeds the configured stop threshold for the current budget configuration.

```json
{
  "type": "budget_exceeded",
  "sessionId": "...",
  "currentCostUsd": 4.2,
  "thresholdUsd": 4.0,
  "message": "🛑 Budget exceeded: session cost $4.20 has exceeded the hard cap of $4.00. No further turns will be processed."
}
```

| Field            | Type                | Description                                                     |
| ---------------- | ------------------- | --------------------------------------------------------------- |
| `type`           | `"budget_exceeded"` | —                                                               |
| `sessionId`      | `string`            | Session identifier                                              |
| `currentCostUsd` | `number`            | Current cumulative tracked cost in USD when the hard stop fired |
| `thresholdUsd`   | `number`            | Hard-stop threshold that was crossed                            |
| `message`        | `string`            | Human-readable alert message                                    |

---

### messages

Message history response to `get_messages`.

```json
{
  "type": "messages",
  "sessionId": "...",
  "messages": [
    { "role": "user", "content": "Hello" },
    { "role": "assistant", "content": "Hi there!" }
  ],
  "total": 42,
  "offset": 0,
  "limit": 100
}
```

| Field       | Type         | Description                             |
| ----------- | ------------ | --------------------------------------- |
| `type`      | `"messages"` | —                                       |
| `sessionId` | `string`     | Session identifier                      |
| `messages`  | `unknown[]`  | Slice of runtime `ModelMessage` objects |
| `total`     | `number`     | Total number of messages in history     |
| `offset`    | `number`     | Start index of this slice               |
| `limit`     | `number`     | Requested limit                         |

**Inline Generative UI (`ui` fences) and HTML renders.** For structured layouts, interactive controls, native charts, and theme-adaptive diagrams, assistant messages emit fenced code blocks tagged `ui` directly inside Markdown:

- **Composable JSX/TSX** (default): evaluated off the UI thread inside a sandboxed JavaScript interpreter (`cowork-visualization`, built on psychoscript) with zero ambient capabilities (no DOM, filesystem, network, timers, imports, or `eval`/`Function`; 32 KiB source, 16 KiB JSON state, 12 MiB JS heap, bounded call depth, 100 ms deadline per eval, 192 KiB output cap; runs in-process without OS-level isolation). Supports bare JSX, interleaved top-level state declarations and JSX without semicolons, React hooks (`useState`, `useReducer`, `useMemo`, `useCallback`, `useRef`, `useId`), theme tokens via `theme`, shared `tooltip`/`help` prop, collapsible `<Card collapsible>` with optional `icon`, `<Accordion>` groups, `<SectionHeader>`, rich inline formatting inside `<Text>`, `<Formula>`/`<Equation>`/`<Latex>` (rendered via KaTeX without shadowing JS `Math`), `<Badge>` (`icon`, `dot`, `count`), `<StatusDot>`, named `<Icon>`, `<Kbd>`, `<Avatar>`/`<AvatarGroup>`, `<Stat>` (optional inline `sparkline` and `icon`), `<EmptyState>`, `<Spinner>`, `<Skeleton>`, `<Table>` (sortable, compact, striped, `searchable`, `pageSize` pagination, `copyCsv`, tabular numbers, cell tones/badges, row click handlers), `<CodeBlock>` (syntax-highlighted, optional `lineNumbers`, copy button, no fence collisions), `<Terminal>`/`<Command>`, `<Timeline>`, `<Steps>`, collapsible `<Tree>`, `<QrCode>`, `<Link>` (safe external URLs via `RequestExternalUrl` or workspace-relative `path` previews), multi-segment `<Progress>` with legend, `<Sparkline>` (`line|area|bar`), `<Gauge>` and multi-segment `<Donut>`, `<Select>` dropdowns (with `↑`/`↓`/`Home`/`End`/`Enter` keyboard navigation), `<RadioGroup>`, `<RangeSlider>`, `<Rating>`, `<DatePicker>` (anchored popover) and inline `<Calendar>`, `<TextArea>`, wrapping multi-select `<Chips>`/`<ChipGroup>`, declarative `<Button copy>`, `<Button prompt>` (adds its text to the composer without replacing a draft, and focuses it), `<Button prompt send>` (sends the text as the user's message when the thread is idle and the composer is empty; otherwise, and for text starting with `/`, it only fills the composer), and `<Button href>` (safe external URL), native interactive `<Chart>` (optional title; `bar`, `stacked`, `horizontal`, `line`, and `area` kinds), native `<Mermaid>`/`<Diagram>` and schema-driven `<Flow>` diagrams (rendered via `rune-mermaid`), composable `<Well>`/`<Card>` + `<Connector>` layout diagrams, `<Image>` (explicit-only `caption`, optional `fit="cover"` and `height`, multi-image lightbox navigation, and hidden-tab image preloading/retention), expandable error detail banners with copy and an **Ask to fix** button that puts a repair request in the composer (after a failed interaction, the last working view stays on screen above the banner), and sanitized inline `<svg>` rasterized via `resvg` (click-to-zoom/pan in the lightbox). Open blocks auto-close while streaming and preserve hook state across deltas, light/dark theme switches, eviction past the 24 active in-memory sessions, and desktop restarts (only for blocks the user has interacted with; up to 256 validated entries keyed by block key and source hash in `genui-state.json` under the desktop profile directory; disabled in headless runs).
- **Declarative JSON** (body starting with `{`): backward-compatible specs for `card`, `stats`, `callout`, `chart`, `image`, `gallery`, and `handoff`, with progressive partial-JSON rendering while streaming. `handoff` blocks accept optional workspace-relative `image` (`{ src, alt?, caption? }`) or inline `chart` previews.
- **Mobile fallback:** the mobile app never evaluates `ui` source. It renders `card`, `stats`, `callout`, and `handoff` JSON specs with native components once the fence closes, and shows JSX and other specs as a card with the literal title and text, a pointer to the desktop app, and a collapsed "View source" option.
- **HTML escape hatch (`html_preview` and `html_render`):** Reserved for bespoke HTML/CSS/Canvas/WebGL/Web Audio visuals that go beyond native `ui` primitives. `html_render` persists bootstrapped, self-contained HTML under `~/.cowork/html-renders/<attachmentId>.html` (served over `GET /cowork/html-render/<attachmentId>` with `Content-Security-Policy: sandbox ...` and an optional per-render `renderToken` query parameter) and returns `{ htmlRender: { attachmentId, title, height, heights? }, message }` in the tool output; clients embed the render directly from that tool result without a prose marker.

---

### sessions

Persisted session list response to `list_sessions`.

```json
{
  "type": "sessions",
  "sessionId": "...",
  "sessions": [
    {
      "sessionId": "abc-123",
      "title": "Fix login bug",
      "provider": "openai",
      "model": "gpt-5.4",
      "createdAt": "2026-02-19T18:00:00.000Z",
      "updatedAt": "2026-02-19T18:30:00.000Z",
      "messageCount": 24
    }
  ]
}
```

| Field       | Type                        | Description                           |
| ----------- | --------------------------- | ------------------------------------- |
| `type`      | `"sessions"`                | —                                     |
| `sessionId` | `string`                    | Session identifier                    |
| `sessions`  | `PersistedSessionSummary[]` | List sorted by `updatedAt` descending |

**PersistedSessionSummary:**

| Field                | Type                                              | Description                                                                                                                                                                                                                                                        |
| -------------------- | ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `sessionId`          | `string`                                          | Session identifier                                                                                                                                                                                                                                                 |
| `title`              | `string`                                          | Session title                                                                                                                                                                                                                                                      |
| `titleSource`        | `"default" \| "model" \| "heuristic" \| "manual"` | Session title provenance                                                                                                                                                                                                                                           |
| `titleModel`         | `string \| null`                                  | Model recorded when the title came from a model-generated title path                                                                                                                                                                                               |
| `provider`           | `ProviderName`                                    | Provider                                                                                                                                                                                                                                                           |
| `model`              | `string`                                          | Model                                                                                                                                                                                                                                                              |
| `createdAt`          | `string`                                          | ISO 8601 creation timestamp                                                                                                                                                                                                                                        |
| `updatedAt`          | `string`                                          | ISO 8601 last update timestamp                                                                                                                                                                                                                                     |
| `messageCount`       | `number`                                          | Number of messages in history                                                                                                                                                                                                                                      |
| `lastEventSeq`       | `number`                                          | Latest persisted server-event sequence number when the session store is SQLite-backed. Summaries produced from legacy per-session JSON files only (no session DB) use `0` here—there is no event log; use `messageCount` / `updatedAt` for ordering and staleness. |
| `hasPendingAsk`      | `boolean`                                         | Whether the session is currently waiting on an ask prompt                                                                                                                                                                                                          |
| `hasPendingApproval` | `boolean`                                         | Whether the session is currently waiting on an approval prompt                                                                                                                                                                                                     |

---

### session_snapshot

Materialized harness-owned snapshot response to `get_session_snapshot`.

```json
{
  "type": "session_snapshot",
  "sessionId": "control-session",
  "targetSessionId": "root-session-id",
  "snapshot": {
    "sessionId": "root-session-id",
    "title": "Fix login bug",
    "titleSource": "manual",
    "titleModel": null,
    "provider": "openai",
    "model": "gpt-5.4",
    "sessionKind": "root",
    "parentSessionId": null,
    "role": null,
    "mode": null,
    "depth": null,
    "nickname": null,
    "requestedModel": null,
    "effectiveModel": null,
    "requestedReasoningEffort": null,
    "effectiveReasoningEffort": null,
    "executionState": null,
    "lastMessagePreview": "Latest assistant preview",
    "createdAt": "2026-03-19T18:00:00.000Z",
    "updatedAt": "2026-03-19T18:30:00.000Z",
    "messageCount": 24,
    "lastEventSeq": 83,
    "feed": [
      {
        "id": "item-1",
        "kind": "message",
        "role": "user",
        "ts": "2026-03-19T18:00:00.000Z",
        "text": "Please investigate the login bug."
      }
    ],
    "agents": [],
    "todos": [],
    "sessionUsage": null,
    "lastTurnUsage": null,
    "hasPendingAsk": false,
    "hasPendingApproval": false
  }
}
```

| Field             | Type                 | Description                             |
| ----------------- | -------------------- | --------------------------------------- |
| `type`            | `"session_snapshot"` | —                                       |
| `sessionId`       | `string`             | Requester/control session identifier    |
| `targetSessionId` | `string`             | Hydrated persisted root session         |
| `snapshot`        | `SessionSnapshot`    | Canonical materialized session snapshot |

**SessionSnapshot:**

| Field                      | Type                                              | Description                                                  |
| -------------------------- | ------------------------------------------------- | ------------------------------------------------------------ |
| `sessionId`                | `string`                                          | Persisted session identifier                                 |
| `title`                    | `string`                                          | Session title                                                |
| `titleSource`              | `"default" \| "model" \| "heuristic" \| "manual"` | Session title provenance                                     |
| `titleModel`               | `string \| null`                                  | Model recorded when the title came from the model-title path |
| `provider`                 | `ProviderName`                                    | Provider                                                     |
| `model`                    | `string`                                          | Model                                                        |
| `sessionKind`              | `"root" \| "agent"`                               | Session kind                                                 |
| `parentSessionId`          | `string \| null`                                  | Parent session for agent sessions                            |
| `role`                     | `string \| null`                                  | Agent role when `sessionKind` is `"agent"`                   |
| `mode`                     | `string \| null`                                  | Agent mode when present                                      |
| `depth`                    | `number \| null`                                  | Agent depth when present                                     |
| `nickname`                 | `string \| null`                                  | Optional agent nickname                                      |
| `requestedModel`           | `string \| null`                                  | Requested model, if recorded                                 |
| `effectiveModel`           | `string \| null`                                  | Effective model, if recorded                                 |
| `requestedReasoningEffort` | `string \| null`                                  | Requested reasoning effort, if recorded                      |
| `effectiveReasoningEffort` | `string \| null`                                  | Effective reasoning effort, if recorded                      |
| `executionState`           | `string \| null`                                  | Agent execution state, when present                          |
| `lastMessagePreview`       | `string \| null`                                  | Latest assistant preview                                     |
| `createdAt`                | `string`                                          | ISO 8601 creation timestamp                                  |
| `updatedAt`                | `string`                                          | ISO 8601 last update timestamp                               |
| `messageCount`             | `number`                                          | Number of persisted model/user messages                      |
| `lastEventSeq`             | `number`                                          | Latest persisted server-event sequence number                |
| `feed`                     | `SessionFeedItem[]`                               | Materialized feed ready for thin-client rendering            |
| `agents`                   | `PersistentAgentSummary[]`                        | Child-agent summaries for root sessions                      |
| `todos`                    | `TodoItem[]`                                      | Latest todo state                                            |
| `sessionUsage`             | `SessionUsageSnapshot \| null`                    | Full session usage snapshot                                  |
| `lastTurnUsage`            | `{ turnId: string; usage: TurnUsage } \| null`    | Latest turn usage shortcut                                   |
| `hasPendingAsk`            | `boolean`                                         | Whether the session is awaiting ask input                    |
| `hasPendingApproval`       | `boolean`                                         | Whether the session is awaiting approval input               |

---

### agent_spawned

Confirmation that a persistent child session was created.

```json
{
  "type": "agent_spawned",
  "sessionId": "root-123",
  "agent": {
    "agentId": "child-456",
    "parentSessionId": "root-123",
    "role": "worker",
    "mode": "collaborative",
    "depth": 1,
    "effectiveModel": "gpt-5.4-mini",
    "title": "New session",
    "provider": "openai",
    "createdAt": "2026-03-08T12:00:00.000Z",
    "updatedAt": "2026-03-08T12:00:00.000Z",
    "lifecycleState": "active",
    "executionState": "running",
    "busy": true
  }
}
```

| Field       | Type                     | Description                 |
| ----------- | ------------------------ | --------------------------- |
| `type`      | `"agent_spawned"`        | —                           |
| `sessionId` | `string`                 | Parent session identifier   |
| `agent`     | `PersistentAgentSummary` | Newly created child session |

---

### agent_list

Persistent child-session list response to `agent_list_get`.

```json
{
  "type": "agent_list",
  "sessionId": "root-123",
  "agents": [
    {
      "agentId": "child-456",
      "parentSessionId": "root-123",
      "role": "research",
      "mode": "collaborative",
      "depth": 1,
      "effectiveModel": "gpt-5.4",
      "title": "Research queue",
      "provider": "openai",
      "createdAt": "2026-03-08T12:00:00.000Z",
      "updatedAt": "2026-03-08T12:05:00.000Z",
      "lifecycleState": "active",
      "executionState": "completed",
      "busy": false
    }
  ]
}
```

| Field       | Type                       | Description                                     |
| ----------- | -------------------------- | ----------------------------------------------- |
| `type`      | `"agent_list"`             | —                                               |
| `sessionId` | `string`                   | Parent session identifier                       |
| `agents`    | `PersistentAgentSummary[]` | Child sessions sorted by `updatedAt` descending |

**PersistentAgentSummary:**

| Field                      | Type                                                                  | Description                                                                     |
| -------------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| `agentId`                  | `string`                                                              | Child session identifier                                                        |
| `parentSessionId`          | `string`                                                              | Parent/root session identifier                                                  |
| `role`                     | `"default" \| "explorer" \| "research" \| "worker" \| "reviewer"`     | Child-agent role                                                                |
| `mode`                     | `"collaborative" \| "delegate"`                                       | Agent mode                                                                      |
| `depth`                    | `number`                                                              | Child-agent nesting depth                                                       |
| `requestedModel`           | `string?`                                                             | Requested child model override                                                  |
| `effectiveModel`           | `string`                                                              | Effective child model                                                           |
| `requestedReasoningEffort` | `string?`                                                             | Requested reasoning override                                                    |
| `effectiveReasoningEffort` | `string?`                                                             | Effective reasoning setting                                                     |
| `title`                    | `string`                                                              | Current child-session title                                                     |
| `provider`                 | `ProviderName`                                                        | Current provider                                                                |
| `createdAt`                | `string`                                                              | ISO 8601 creation timestamp                                                     |
| `updatedAt`                | `string`                                                              | ISO 8601 last update timestamp                                                  |
| `lifecycleState`           | `"active" \| "closed"`                                                | Persisted child-session state                                                   |
| `executionState`           | `"pending_init" \| "running" \| "completed" \| "errored" \| "closed"` | Current execution state                                                         |
| `busy`                     | `boolean`                                                             | Whether the child session is mid-turn in memory                                 |
| `lastMessagePreview`       | `string?`                                                             | Latest assistant preview text                                                   |
| `sessionUsage`             | `SessionUsageSnapshot \| null?`                                       | Compact child-session usage snapshot, when the child session has reported usage |
| `lastTurnUsage`            | `TurnUsage \| null?`                                                  | Latest child-session turn usage shortcut, when available                        |

---

### agent_status

Live child-agent status update emitted on spawn, resume, close, and state transitions.

```json
{
  "type": "agent_status",
  "sessionId": "root-123",
  "agent": {
    "agentId": "child-456",
    "parentSessionId": "root-123",
    "role": "worker",
    "mode": "collaborative",
    "depth": 1,
    "effectiveModel": "gpt-5.4-mini",
    "title": "New session",
    "provider": "openai",
    "createdAt": "2026-03-08T12:00:00.000Z",
    "updatedAt": "2026-03-08T12:05:00.000Z",
    "lifecycleState": "active",
    "executionState": "completed",
    "busy": false,
    "sessionUsage": {
      "sessionId": "child-456",
      "totalTurns": 1,
      "totalPromptTokens": 1200,
      "totalCompletionTokens": 300,
      "totalTokens": 1500,
      "estimatedTotalCostUsd": 0.0084,
      "costTrackingAvailable": true,
      "byModel": [],
      "turns": [],
      "budgetStatus": { "...": "..." },
      "createdAt": "2026-03-08T12:00:00.000Z",
      "updatedAt": "2026-03-08T12:05:00.000Z"
    },
    "lastTurnUsage": {
      "promptTokens": 1200,
      "completionTokens": 300,
      "totalTokens": 1500,
      "estimatedCostUsd": 0.0084
    }
  }
}
```

---

### agent_wait_result

Result event emitted after an `agent_wait` request resolves or times out.

```json
{
  "type": "agent_wait_result",
  "sessionId": "root-123",
  "agentIds": ["child-456"],
  "timedOut": false,
  "mode": "any",
  "agents": [
    {
      "agentId": "child-456",
      "parentSessionId": "root-123",
      "role": "worker",
      "mode": "collaborative",
      "depth": 1,
      "effectiveModel": "gpt-5.4-mini",
      "title": "Child task",
      "provider": "openai",
      "createdAt": "2026-03-08T12:00:00.000Z",
      "updatedAt": "2026-03-08T12:05:00.000Z",
      "lifecycleState": "active",
      "executionState": "completed",
      "busy": false
    }
  ],
  "readyAgentIds": ["child-456"],
  "erroredAgentIds": [],
  "inspections": [
    {
      "agentId": "child-456",
      "latestAssistantText": "Done.\n<agent_report>{\"status\":\"completed\",\"summary\":\"Updated parser\",\"filesChanged\":[],\"verification\":[]}</agent_report>",
      "parsedReport": {
        "status": "completed",
        "summary": "Updated parser",
        "filesChanged": [],
        "verification": []
      },
      "reportRequired": true,
      "reportFound": true,
      "reportValid": true,
      "reportBlockCount": 1,
      "reportDiagnostic": null
    }
  ]
}
```

| Field             | Type                       | Description                                                                                                            |
| ----------------- | -------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| `type`            | `"agent_wait_result"`      | —                                                                                                                      |
| `sessionId`       | `string`                   | Root session identifier                                                                                                |
| `agentIds`        | `string[]`                 | Requested child-agent identifiers from the matching `agent_wait` call                                                  |
| `timedOut`        | `boolean`                  | `true` when the wait window elapsed before the requested wait condition was satisfied                                  |
| `mode`            | `"any" \| "all"`           | Wait mode used for this request                                                                                        |
| `agents`          | `PersistentAgentSummary[]` | Latest known child summaries for the requested ids, returned in request order even on timeout                          |
| `readyAgentIds`   | `string[]`                 | Requested child ids currently in a terminal state (`completed`, `errored`, or `closed`)                                |
| `erroredAgentIds` | `string[]`                 | Ready child ids that failed; their partial assistant text must not be treated as a successful result                   |
| `inspections`     | `AgentWaitInspection[]`    | Optional rich results for ready child agents, present only when `includeFinalMessage` or `includeReport` was requested |

---

### workflow_progress

Live progress for a `workflow` tool run. Dry runs do not emit this event. Projected to JSON-RPC as `cowork/session/workflowProgress`. Each notification replaces the prior snapshot for the same `runId`; the final emission carries `outcome` and, on failure or cancellation, durable `error` text.

```json
{
  "type": "workflow_progress",
  "sessionId": "root-123",
  "progress": {
    "runId": "wf_a1b2c3d4e5f6",
    "name": "triage-flaky-tests",
    "phases": ["collect", "diagnose"],
    "currentPhase": "diagnose",
    "agents": [
      {
        "index": 0,
        "label": "inventory",
        "phase": "collect",
        "state": "completed",
        "agentId": "child-456",
        "usdCost": 0.02
      },
      {
        "index": 1,
        "label": "diagnose:foo.test.ts",
        "phase": "diagnose",
        "state": "running",
        "agentId": "child-789",
        "usdCost": null
      }
    ],
    "logs": ["collected 12 files"],
    "spentUsd": 0.02,
    "outcome": "completed"
  }
}
```

| Field                   | Type                                      | Description                                                                                                                                                                                                                         |
| ----------------------- | ----------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`                  | `"workflow_progress"`                     | —                                                                                                                                                                                                                                   |
| `sessionId`             | `string`                                  | Root session identifier                                                                                                                                                                                                             |
| `progress.runId`        | `string`                                  | Host-minted run id (`wf_…`)                                                                                                                                                                                                         |
| `progress.name`         | `string`                                  | From script `meta.name` (falls back to `"workflow"`)                                                                                                                                                                                |
| `progress.phases`       | `string[]`                                | Declared `meta.phases`, in order                                                                                                                                                                                                    |
| `progress.currentPhase` | `string \| null`                          | Active phase title, or `null` before the first `phase()`                                                                                                                                                                            |
| `progress.agents`       | `object[]`                                | One row per attempted `agent()` call: `index`, `label`, `phase`, `state` (`queued`/`running`/`completed`/`errored`/`cached`), `agentId`, `usdCost`, and optional `error`. Calls rejected before spawn still receive an errored row. |
| `progress.logs`         | `string[]`                                | Lines the script emitted via `log()`                                                                                                                                                                                                |
| `progress.spentUsd`     | `number`                                  | Cumulative USD spend across agents in this run                                                                                                                                                                                      |
| `progress.error`        | `string`                                  | Optional terminal diagnostic for an errored or cancelled run                                                                                                                                                                        |
| `progress.outcome`      | `"completed" \| "errored" \| "cancelled"` | Present only on the final emission for the run                                                                                                                                                                                      |

---

### session_deleted

Confirmation of session deletion response to `delete_session`.

```json
{ "type": "session_deleted", "sessionId": "...", "targetSessionId": "old-session-id" }
```

| Field             | Type                | Description               |
| ----------------- | ------------------- | ------------------------- |
| `type`            | `"session_deleted"` | —                         |
| `sessionId`       | `string`            | Session identifier        |
| `targetSessionId` | `string`            | ID of the deleted session |

---

### session_config

Current runtime config. Sent on connection and after `set_config`.

```json
{
  "type": "session_config",
  "sessionId": "...",
  "config": {
    "yolo": false,
    "observabilityEnabled": true,
    "backupsEnabled": false,
    "defaultBackupsEnabled": false,
    "toolOutputOverflowChars": 25000,
    "defaultToolOutputOverflowChars": 25000,
    "preferredChildModel": "gpt-5.4",
    "childModelRoutingMode": "cross-provider-allowlist",
    "preferredChildModelRef": "opencode-zen:glm-5",
    "allowedChildModelRefs": ["opencode-zen:glm-5", "opencode-go:glm-5"],
    "maxSteps": 100,
    "toolCalling": {
      "codeMode": true,
      "deferredToolSearch": true,
      "strategy": "auto"
    },
    "providerOptions": {
      "openai": {
        "reasoningEffort": "high",
        "reasoningSummary": "detailed",
        "textVerbosity": "medium"
      },
      "codex-cli": {
        "reasoningEffort": "high",
        "reasoningSummary": "detailed",
        "textVerbosity": "medium",
        "webSearchBackend": "native",
        "webSearchMode": "live"
      },
      "google": {
        "nativeWebSearch": true,
        "nativeWebSearchTypes": ["web_search", "image_search"],
        "nativeUrlContext": true,
        "nativeFileSearch": {
          "storeNames": ["fileSearchStores/example-store"],
          "topK": 8
        },
        "nativeGoogleMaps": {
          "enableWidget": true,
          "latitude": 37.7749,
          "longitude": -122.4194
        },
        "thinkingConfig": {
          "thinkingLevel": "low"
        }
      },
      "lmstudio": {
        "baseUrl": "http://127.0.0.1:1234",
        "contextLength": 16384,
        "autoLoad": true,
        "reloadOnContextMismatch": true
      }
    }
  }
}
```

| Field                                                                                                                                                               | Type                                                                                            | Description                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`                                                                                                                                                              | `"session_config"`                                                                              | —                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `sessionId`                                                                                                                                                         | `string`                                                                                        | Session identifier                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `config.yolo`                                                                                                                                                       | `boolean`                                                                                       | YOLO mode: all approvals are auto-approved (no prompts) and unscoped, non-read-only sessions run shell commands outside the OS sandbox with full access                                                                                                                                                                                                                                                                                                                             |
| `config.observabilityEnabled`                                                                                                                                       | `boolean`                                                                                       | Whether observability is enabled                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `config.backupsEnabled`                                                                                                                                             | `boolean`                                                                                       | Whether advanced backups are enabled for the live session after applying any session-scoped override. Defaults to `false`.                                                                                                                                                                                                                                                                                                                                                          |
| `config.defaultBackupsEnabled`                                                                                                                                      | `boolean`                                                                                       | The persisted workspace backup default from the harness/core config, before any live session override is applied. Defaults to `false`.                                                                                                                                                                                                                                                                                                                                              |
| `config.advancedMemory`                                                                                                                                             | `boolean`                                                                                       | Whether file-based advanced memory is enabled for the live session. This is a global persisted default, not a per-workspace toggle. Defaults to `false`.                                                                                                                                                                                                                                                                                                                            |
| `config.memoryGenerationModel`                                                                                                                                      | `string`                                                                                        | Explicit model id or `provider:modelId` ref used for advanced-memory generation; omitted when the session inherits the active model.                                                                                                                                                                                                                                                                                                                                                |
| `config.toolOutputOverflowChars`                                                                                                                                    | `number \| null`                                                                                | Effective character threshold for when oversized tool outputs start spilling into `.ModelScratchpad`; `null` disables spill files. Spill results still keep a fixed inline preview (currently the first 5,000 characters). The `skill` tool and all file content returned by `read` (including skill references and script source) stay inline regardless of this threshold.                                                                                                        |
| `config.defaultToolOutputOverflowChars`                                                                                                                             | `number \| null`                                                                                | Persisted workspace overflow default when explicitly configured; omitted when the session is inheriting the built-in or user-level default                                                                                                                                                                                                                                                                                                                                          |
| `config.preferredChildModel`                                                                                                                                        | `string`                                                                                        | Normalized same-provider fallback model identifier used for legacy/default suggestion state                                                                                                                                                                                                                                                                                                                                                                                         |
| `config.childModelRoutingMode`                                                                                                                                      | `"same-provider" \| "cross-provider-allowlist"`                                                 | Workspace child-routing policy                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `config.preferredChildModelRef`                                                                                                                                     | `string`                                                                                        | Canonical preferred child target ref shown in workspace/UI suggestions                                                                                                                                                                                                                                                                                                                                                                                                              |
| `config.allowedChildModelRefs`                                                                                                                                      | `string[]`                                                                                      | Exact cross-provider child target refs allowed for this workspace                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `config.maxSteps`                                                                                                                                                   | `number`                                                                                        | Maximum steps per turn                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `config.toolCalling`                                                                                                                                                | `{ codeMode: boolean, deferredToolSearch: boolean, strategy: "auto" \| "native" \| "harness" }` | Effective deferred tool-search, programmatic tool-calling (`codeMode`), and execution strategy settings                                                                                                                                                                                                                                                                                                                                                                             |
| `config.providerOptions`                                                                                                                                            | `object?`                                                                                       | Editable provider options when configured. The editable sections are `openai`, `codex-cli`, `google`, `lmstudio`, `anthropic`, `bedrock`, `together`, `fireworks`, `firepass`, `opencode-go`, `opencode-zen`, `claude-sdk` and `antigravity-acp`; the same sections are written to the workspace config when a default is saved, and `clearProviderOptions: true` deletes them. Endpoint, header and credential overrides are never editable (except a loopback `lmstudio.baseUrl`) |
| `config.userName`                                                                                                                                                   | `string`                                                                                        | Effective user name                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `config.userProfile`                                                                                                                                                | `object`                                                                                        | Effective user profile metadata used for prompt injection                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `config.userProfile.instructions`                                                                                                                                   | `string`                                                                                        | Effective profile instructions                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `config.userProfile.work`                                                                                                                                           | `string`                                                                                        | Effective profile work/job context                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `config.userProfile.details`                                                                                                                                        | `string`                                                                                        | Effective profile details                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `config.providerOptions.openai.reasoningEffort`                                                                                                                     | `"none" \| "minimal" \| "low" \| "medium" \| "high" \| "xhigh"`                                 | Current editable OpenAI reasoning effort                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `config.providerOptions.openai.reasoningSummary`                                                                                                                    | `"auto" \| "concise" \| "detailed"`                                                             | Current editable OpenAI reasoning summary                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `config.providerOptions.openai.textVerbosity`                                                                                                                       | `"low" \| "medium" \| "high"`                                                                   | Current editable OpenAI verbosity                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `config.providerOptions.codex-cli.reasoningEffort`                                                                                                                  | `"none" \| "minimal" \| "low" \| "medium" \| "high" \| "xhigh"`                                 | Current editable Codex CLI reasoning effort                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `config.providerOptions.codex-cli.reasoningSummary`                                                                                                                 | `"auto" \| "concise" \| "detailed"`                                                             | Current editable Codex CLI reasoning summary                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `config.providerOptions.codex-cli.textVerbosity`                                                                                                                    | `"low" \| "medium" \| "high"`                                                                   | Current editable Codex CLI verbosity forwarded to Codex app-server as `model_verbosity`                                                                                                                                                                                                                                                                                                                                                                                             |
| `config.providerOptions.codex-cli.webSearchBackend`                                                                                                                 | `"native" \| "exa" \| "parallel" \| "perplexity"`                                               | Codex/local web search backend preference (`native`, `exa`, `parallel`, or `perplexity`). Hybrid Codex app-server turns use Codex-native web search/fetch when `native`; local `webSearch` tools serve non-Codex providers (and `perplexity` also enables `image_search` via the Perplexity Agent API when `searchType: "image"` or `includeImages: true` is passed)                                                                                                                |
| `config.providerOptions.codex-cli.webSearchMode`                                                                                                                    | `"disabled" \| "cached" \| "live"`                                                              | Codex native web-search mode forwarded to Codex app-server as `web_search`                                                                                                                                                                                                                                                                                                                                                                                                          |
| `config.providerOptions.codex-cli.webSearch.contextSize`                                                                                                            | `"low" \| "medium" \| "high"`                                                                   | Codex native web-search context size forwarded to Codex app-server as `tools.web_search.context_size`                                                                                                                                                                                                                                                                                                                                                                               |
| `config.providerOptions.codex-cli.webSearch.allowedDomains`                                                                                                         | `string[]`                                                                                      | Codex native web-search allowed domains forwarded to Codex app-server as `tools.web_search.allowed_domains`                                                                                                                                                                                                                                                                                                                                                                         |
| `config.providerOptions.codex-cli.webSearch.location`                                                                                                               | `{ country?, region?, city?, timezone? }`                                                       | Codex native web-search approximate location forwarded to Codex app-server as `tools.web_search.location`                                                                                                                                                                                                                                                                                                                                                                           |
| `config.providerOptions.google.nativeWebSearch`                                                                                                                     | `boolean`                                                                                       | Current Gemini built-in Google Search toggle                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `config.providerOptions.google.nativeWebSearchTypes`                                                                                                                | `Array<"web_search" \| "image_search">`                                                         | Optional explicit Gemini search grounding types; web search is the default, with image search added by default only for image models that support Google image-search grounding                                                                                                                                                                                                                                                                                                     |
| `config.providerOptions.google.nativeImageSearch`                                                                                                                   | `boolean`                                                                                       | Convenience image-search opt-out when `nativeWebSearchTypes` is not explicit; ignored on models that do not support image-search grounding                                                                                                                                                                                                                                                                                                                                          |
| `config.providerOptions.google.nativeUrlContext`                                                                                                                    | `boolean`                                                                                       | Gemini built-in URL Context toggle; defaults to the native-search setting when web access is authorized                                                                                                                                                                                                                                                                                                                                                                             |
| `config.providerOptions.google.nativeFileSearch`                                                                                                                    | `string[] \| { enabled?, storeNames?, fileSearchStoreNames?, topK?, metadataFilter? }`          | Explicit Gemini File Search store configuration. At least one store name is required before the tool is sent                                                                                                                                                                                                                                                                                                                                                                        |
| `config.providerOptions.google.nativeGoogleMaps`                                                                                                                    | `boolean \| { enabled?, enableWidget?, latitude?, longitude? }`                                 | Explicit Gemini Maps tool configuration. Coordinates are optional user-location context and are only sent when configured                                                                                                                                                                                                                                                                                                                                                           |
| `config.providerOptions.google.nativeMcpServer(s)`                                                                                                                  | —                                                                                               | Not editable or reported here: a remote MCP server carries an endpoint, headers and a credential, so it is honored only from the user config or built-in defaults (never from a workspace `.cowork/config.json`); `cowork/session/defaults/apply` rejects it and `cowork/session/config/set` drops it                                                                                                                                                                               |
| `config.providerOptions.google.thinkingConfig.thinkingLevel`                                                                                                        | `"minimal" \| "low" \| "medium" \| "high" \| "xhigh"`                                           | Current explicit Gemini `thinking_level` override when set. Omitted means the workspace is using Gemini's dynamic default; unsupported levels are dropped or downgraded per model                                                                                                                                                                                                                                                                                                   |
| `config.providerOptions.google.responseFormat`                                                                                                                      | `unknown`                                                                                       | Optional Gemini Interactions `response_format` payload for structured responses                                                                                                                                                                                                                                                                                                                                                                                                     |
| `config.providerOptions.google.responseMimeType`                                                                                                                    | `string`                                                                                        | Optional Gemini Interactions `response_mime_type` such as application/json                                                                                                                                                                                                                                                                                                                                                                                                          |
| `config.providerOptions.lmstudio.baseUrl`                                                                                                                           | `string`                                                                                        | Current LM Studio base URL override                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `config.providerOptions.lmstudio.contextLength`                                                                                                                     | `number`                                                                                        | Current requested LM Studio context length override                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `config.providerOptions.lmstudio.autoLoad`                                                                                                                          | `boolean`                                                                                       | Current LM Studio eager-load toggle                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `config.providerOptions.lmstudio.reloadOnContextMismatch`                                                                                                           | `boolean`                                                                                       | Current LM Studio reload-on-context-mismatch toggle                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `config.providerOptions.lmstudio.reasoningEffort`                                                                                                                   | `"none" \| "minimal" \| "light" \| "low" \| "medium" \| "high" \| "xhigh" \| "max"`             | Current LM Studio reasoning effort                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `config.providerOptions.anthropic.effort` / `.reasoningEffort`                                                                                                      | `"none" \| "minimal" \| "light" \| "low" \| "medium" \| "high" \| "xhigh" \| "max"`             | Current Anthropic effort                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `config.providerOptions.anthropic.thinking`                                                                                                                         | `{ type?: "adaptive" \| "enabled" \| "disabled", budgetTokens?: number }`                       | Current Anthropic thinking mode and budget                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `config.providerOptions.<bedrock \| together \| fireworks \| firepass \| opencode-go \| opencode-zen \| claude-sdk \| antigravity-acp \| grok-build>.reasoningEffort` / `.effort` | `"none" \| "minimal" \| "light" \| "low" \| "medium" \| "high" \| "xhigh" \| "max"`             | Current reasoning effort for that provider                                                                                                                                                                                                                                                                                                                                                                                                                                          |

---

### memory_list

Current memory entries for workspace/user scopes.

```json
{
  "type": "memory_list",
  "sessionId": "...",
  "memories": [
    {
      "id": "coding-style",
      "scope": "workspace",
      "content": "Prefer explicit types at module boundaries.",
      "createdAt": "2026-03-13T00:00:00.000Z",
      "updatedAt": "2026-03-13T00:00:00.000Z"
    }
  ]
}
```

| Field                  | Type                    | Description            |
| ---------------------- | ----------------------- | ---------------------- |
| `type`                 | `"memory_list"`         | —                      |
| `sessionId`            | `string`                | Session identifier     |
| `memories`             | `Array<object>`         | Current memory entries |
| `memories[].id`        | `string`                | Memory identifier      |
| `memories[].scope`     | `"workspace" \| "user"` | Memory scope           |
| `memories[].content`   | `string`                | Memory text            |
| `memories[].createdAt` | `string`                | ISO timestamp          |
| `memories[].updatedAt` | `string`                | ISO timestamp          |

---

### file_uploaded

File upload confirmation response to `upload_file` or `cowork/session/file/upload`.

```json
{
  "type": "file_uploaded",
  "sessionId": "...",
  "filename": "image.png",
  "path": "/path/to/uploads/image.png"
}
```

| Field       | Type              | Description                              |
| ----------- | ----------------- | ---------------------------------------- |
| `type`      | `"file_uploaded"` | —                                        |
| `sessionId` | `string`          | Session identifier                       |
| `filename`  | `string`          | Sanitized filename                       |
| `path`      | `string`          | Absolute path where the file was written |

---

### error

Structured error event. Can be emitted in response to any client message or during a turn.

```json
{
  "type": "error",
  "sessionId": "...",
  "message": "Agent is busy",
  "code": "busy",
  "source": "session"
}
```

| Field             | Type                | Description                                                                                               |
| ----------------- | ------------------- | --------------------------------------------------------------------------------------------------------- |
| `type`            | `"error"`           | —                                                                                                         |
| `sessionId`       | `string`            | Session identifier                                                                                        |
| `message`         | `string`            | Human-readable error description                                                                          |
| `code`            | `ServerErrorCode`   | Machine-readable error code (see [ServerErrorCode](#servererrorcode))                                     |
| `source`          | `ServerErrorSource` | Error origin (see [ServerErrorSource](#servererrorsource))                                                |
| `data`            | `ServerErrorData?`  | Optional structured error payload, for example task lock data with `lockKind`, `taskId`, and `taskStatus` |
| `clientMessageId` | `string?`           | Original client id when the error drops an already accepted queued steer                                  |
| `steerRequestId`  | `string?`           | Stable correlation id when the error is a direct or asynchronous `turn/steer` outcome                     |
