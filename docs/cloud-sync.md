# Cloud Sync

Cloud sync is a hidden v1 architecture layer. It is opt-in, disabled by default, and separate from Sentry, PostHog, Langfuse, diagnostics uploads, and product analytics.

Set `COWORK_DISABLE_NETWORK_TELEMETRY=1` to disable cloud sync in every process. The local queue remains non-fatal, but the network provider is not created and no sync fetch runs.

## V1 Scope

V1 may emit only one payload type: a sanitized settings snapshot.

Allowed fields:

| Area | Synced data |
| --- | --- |
| Privacy telemetry settings | Boolean toggle states only. Legacy `cloudSyncEnabled` is always serialized as false and is not effective sync consent. |
| Desktop settings | Quick chat icon/shortcut settings, archived chat auto-delete days, and sidebar section order. |
| Feature flags | Explicit desktop feature flag overrides from the known feature flag allowlist. |
| App preferences | `developerMode`, `showHiddenFiles`, and `perWorkspaceSettings`. |
| Provider UI preferences | Safe allowlisted LM Studio UI state, currently only the `enabled` boolean. |

V1 must not sync workspace records, threads, transcripts, session DB rows, prompts, completions, shell commands, shell output, repo contents, file contents, provider auth, MCP credentials, API keys, tokens, local filenames, repo names, product analytics identity, diagnostics bundles, or absolute local paths.

`syncWorkspaceMetadata` and `syncThreads` are disabled-by-default future settings. They must not cause payload emission in v1.

## Configuration

Persisted desktop state contains top-level cloud sync settings:

```json
{
  "cloudSync": {
    "enabled": false,
    "provider": "none",
    "syncSettings": true,
    "syncWorkspaceMetadata": false,
    "syncThreads": false
  }
}
```

Supported environment variables:

| Variable | Purpose |
| --- | --- |
| `COWORK_CLOUD_SYNC_ENABLED` | Enables the hidden sync layer when set to `1`, `true`, `yes`, or `on`. |
| `COWORK_CLOUD_SYNC_ENDPOINT` | Custom/self-hosted HTTP endpoint. Must be `http` or `https`. |
| `COWORK_CLOUD_SYNC_TOKEN` | Optional bearer token read from env only. It is never persisted to desktop state or exposed to the renderer. |
| `COWORK_DISABLE_NETWORK_TELEMETRY` | Disables cloud sync and ignores endpoint/token config when truthy. |

Effective sync is a no-op unless cloud sync is enabled and a custom endpoint is configured.

## Self-Hosted Backend Contract

The v1 custom HTTP uploader in `crates/cowork-desktop/src/native/cloud_sync.rs` submits versioned preference patches to:

| Route | Purpose |
| --- | --- |
| `POST /v1/patch` | Accepts a versioned, allowlisted settings snapshot patch (with optional Bearer auth). |

Payloads are versioned with `version: 1` and validated against a strict allowlist so paths, secrets, tokens, and transcripts are never included.

## Queue Behavior

Cloud sync runs on a bounded asynchronous in-memory queue (`CLOUD_SYNC_QUEUE_CAPACITY = 32`) with a 15-second HTTP timeout.

The queue is best-effort and never blocks app usage or local state persistence. Identical settings snapshots are deduplicated by digest under the `settings:v1` key. Queue and provider errors are logged locally only. They are not sent through product analytics, Sentry, PostHog, or Langfuse.

## Future Thread Sync

Full thread/content sync is out of scope for v1. Future thread sync must be explicitly designed as end-to-end encrypted sync and must not reuse the current settings snapshot payload for prompts, completions, transcripts, shell output, file contents, or local paths.
