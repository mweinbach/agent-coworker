# Telemetry Release Checklist

Use this before publishing a packaged build.

- [ ] Verify no secrets in bundle. Search the packaged desktop binary, sidecar, and bundled assets for `LANGFUSE_SECRET_KEY`, API keys, bearer tokens, and private DSNs.
- [ ] Verify the optional GitHub repository variables injected by `.github/workflows/desktop-rune-release.yml` for release builds: `COWORK_SENTRY_DSN`, `COWORK_POSTHOG_KEY`, and `COWORK_POSTHOG_HOST` (plus optional `COWORK_SENTRY_ENVIRONMENT` and `COWORK_POSTHOG_ENVIRONMENT`). `LANGFUSE_BASE_URL`, `LANGFUSE_PUBLIC_KEY`, and `LANGFUSE_SECRET_KEY` are server/runtime-only environment variables and are not injected at desktop build time.
- [ ] Verify packaged defaults off. Fresh packaged state should show Crash reports, Product analytics, and AI traces as disabled or not configured.
- [ ] Verify kill switch. Launch with `COWORK_DISABLE_NETWORK_TELEMETRY=1` and confirm Sentry, PostHog, and Langfuse are disabled while local logs still write.
- [ ] Verify disabled mode produces no network calls. With every telemetry toggle off and with the kill switch active, inspect app/server logs and network tooling for Sentry, PostHog, and Langfuse requests.
- [ ] Verify Sentry/PostHog/Langfuse status display. Privacy & Telemetry should show Crash reports, Product analytics, AI traces, and the global kill switch badge when active.
- [ ] Verify self-host endpoints. Test `COWORK_POSTHOG_HOST` (build or runtime) and `LANGFUSE_BASE_URL` (server/runtime-only) in a self-hosted environment.
- [ ] Verify public env values only. `COWORK_SENTRY_DSN`, `COWORK_POSTHOG_KEY`, `COWORK_POSTHOG_HOST`, and `COWORK_DISABLE_NETWORK_TELEMETRY` may be present in public build/runtime config (`LANGFUSE_BASE_URL` and `LANGFUSE_PUBLIC_KEY` are server/runtime-only); `LANGFUSE_SECRET_KEY`, `COWORK_DIAGNOSTICS_UPLOAD_URL`, and `COWORK_CLOUD_SYNC_ENDPOINT` must not be embedded in packaged release builds.
