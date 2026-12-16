# Packaged Telemetry

Packaged releases must be safe by default. A public build may contain public project keys, but Cowork still must not initialize Sentry, PostHog, or Langfuse unless resolver policy allows it. Diagnostics upload and cloud sync are not part of this release setup.

## Modes

| Mode | Intended use | Default |
| --- | --- | --- |
| `local-dev` | Source checkout and harness development. | Env vars may opt in. Missing config remains no-op. |
| `packaged-public` | Public signed desktop release. | Network telemetry off until user toggle plus matching public config exists. |
| `self-hosted` | Internal or customer-controlled deployment. | Runtime env/config may point to self-hosted endpoints. |
| `enterprise/offline` | Locked-down or offline deployment. | `COWORK_DISABLE_NETWORK_TELEMETRY=1` forces all network telemetry off. |

## Build And Runtime Environment

Safe public values may be supplied at build time for the packaged native desktop binary:

| Variable | Safe for public build? | Notes |
| --- | --- | --- |
| `COWORK_SENTRY_DSN` | Yes | Sentry public DSN (optional build-time release var). |
| `COWORK_POSTHOG_KEY` | Yes | PostHog public project key (optional build-time release var). |
| `COWORK_POSTHOG_HOST` | Yes | Optional PostHog host (build-time or runtime). |
| `LANGFUSE_BASE_URL` | Server/runtime only | Optional Langfuse base URL; configured in server/runtime env, not injected by desktop release builds. |
| `LANGFUSE_PUBLIC_KEY` | Server/runtime only | Langfuse public key; configured in server/runtime env, not injected by desktop release builds. |
| `COWORK_DISABLE_NETWORK_TELEMETRY` | Yes | Packaged/offline kill switch. |
| `LANGFUSE_SECRET_KEY` | No | Secret key. Use only in local-dev, self-hosted, or harness/server runtime env. Never embed in packaged desktop bundles. |

The packaged desktop app receives only safe resolver output. `LANGFUSE_SECRET_KEY`, diagnostics upload endpoints (`COWORK_DIAGNOSTICS_UPLOAD_URL`), cloud sync endpoints (`COWORK_CLOUD_SYNC_ENDPOINT`), and cloud sync tokens are stripped from public build config even when present in server or runtime env.

`.github/workflows/desktop-rune-release.yml` injects these optional GitHub repository variables at build time when configured:

- `COWORK_SENTRY_DSN` (must start with `https://` when set; emits a warning if unset on signed runs)
- `COWORK_POSTHOG_KEY` (emits a warning if unset on signed runs)
- `COWORK_POSTHOG_HOST` (must start with `https://` when set)
- `COWORK_SENTRY_ENVIRONMENT` / `COWORK_POSTHOG_ENVIRONMENT` (optional environment tags)

`LANGFUSE_BASE_URL`, `LANGFUSE_PUBLIC_KEY`, and `LANGFUSE_SECRET_KEY` are server/runtime-only environment variables and are not injected by the desktop release workflow.

## Integration Defaults

| Integration | Packaged-public behavior |
| --- | --- |
| Sentry crash reports | Disabled unless Crash reports is on and `COWORK_SENTRY_DSN` exists. |
| PostHog product analytics | Disabled unless Anonymous product analytics is on, `COWORK_POSTHOG_KEY` exists, and an anonymous installation id exists. |
| Langfuse AI traces | Settings status is disabled unless AI trace diagnostics is on and public Langfuse config exists, then metadata-only unless full payload toggle is on. Runtime export still requires the server/runtime-only `LANGFUSE_SECRET_KEY`. |

SDKs and exporters must not initialize when disabled or not configured. Disabled/no-config paths must not throw. On the Rust server (`crates/cowork-server/src/observability.rs`), the native OTLP HTTP Langfuse trace exporter activates only after consent (`observabilityEnabled` / `AGENT_OBSERVABILITY_ENABLED`), credentials (`LANGFUSE_PUBLIC_KEY` and `LANGFUSE_SECRET_KEY`), and kill-switch (`COWORK_DISABLE_NETWORK_TELEMETRY`) checks pass.

## Release Notes

Telemetry release notes for packaged builds:

- Packaged public builds default all network telemetry off.
- User toggles are required before Sentry, PostHog, or Langfuse can start.
- `COWORK_DISABLE_NETWORK_TELEMETRY=1` disables Sentry, PostHog, and Langfuse globally.
- Local logs and local diagnostics bundle creation remain available while the kill switch is active.
- Self-hosted deployments can configure `COWORK_POSTHOG_HOST` and `LANGFUSE_BASE_URL`.
- `LANGFUSE_SECRET_KEY` is server/main/harness runtime-only and must not be present in public renderer, preload, or browser bundles.
