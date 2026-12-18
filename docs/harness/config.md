# Harness Config Reference

This document describes how the harness resolves configuration in [`crates/cowork-config/src/lib.rs`](../../crates/cowork-config/src/lib.rs).

## Precedence

Configuration resolves in this order:

1. Environment variables
2. Project config: `.cowork/config.json`
3. User config: `~/.cowork/config/config.json`
4. Built-in defaults: `config/defaults.json`

Notes:

- `AGENT_WORKING_DIR` is environment-only.
- `outputDirectory` and `uploadsDirectory` are resolved relative to the repo `cwd`, not relative to `workingDirectory`.
- `runtime` is normalized per provider. Unsupported saved runtime values are coerced back to the provider-supported runtime.

## Core Selection

- `AGENT_PROVIDER` or `provider`
- `AGENT_RUNTIME` or `runtime`
- `AGENT_MODEL` or `model`
- `AGENT_WORKING_DIR`
- `AGENT_OUTPUT_DIR` or `outputDirectory`
- `AGENT_UPLOADS_DIR` or `uploadsDirectory`

## Session And Runtime Behavior

- `AGENT_USER_NAME` or `userName`
- `userProfile.instructions`
- `userProfile.work`
- `userProfile.details`
- `AGENT_ENABLE_MCP` or `enableMcp`
- `AGENT_ENABLE_MEMORY` or `enableMemory`
- `AGENT_MEMORY_REQUIRE_APPROVAL` or `memoryRequireApproval`
- `AGENT_INCLUDE_RAW_CHUNKS` or `includeRawChunks`
- `AGENT_BACKUPS_ENABLED` or `backupsEnabled` (defaults to `false`; enables advanced backup APIs)
- `AGENT_MODEL_MAX_RETRIES` or `modelSettings.maxRetries`
- `toolOutputOverflowChars`
- `COWORK_CODE_MODE` or `toolCalling.codeMode` (defaults to `true`; enables programmatic tool calling; set to `false` to disable)
- `COWORK_DEFERRED_TOOL_SEARCH` or `toolCalling.deferredToolSearch` (defaults to `true`; enables deferred tool discovery; set to `false` to disable)
- `COWORK_COMPACTION_THRESHOLD_TOKENS` (server process environment, optional): enable [background compaction](tool-calling.md#background-compaction) in eligible local tool loops. Use a prompt-token threshold below your model's context limit, leaving headroom for tool results and output. Unset, invalid, or below 8192 disables it. This can make an additional billable request to the same model.
- `COWORK_TOOL_CALLING_STRATEGY` or `toolCalling.strategy` (`"auto"` | `"native"` | `"harness"`, defaults to `"auto"`; see [`tool-calling.md`](./tool-calling.md))
- `providerOptions`: configure custom inference endpoints in user config as `providerOptions.<provider>.baseUrl`. A legacy top-level `providerOptions.baseUrl` belongs to the provider selected in user config (otherwise `AGENT_PROVIDER` or the built-in default); changing providers for a project, thread, or capability check does not redirect that provider’s credentials.
- `command`

Backups are opt-in and are not part of the default chat hot path. For git workspaces, prefer git-native checkpointing with `git diff`, `git stash`, and `git worktree`. Enable `backupsEnabled` only when a workspace needs Cowork-managed manual recovery snapshots, such as non-git projects.

## Child-Agent Routing

These settings are config-file driven today:

- `childModelRoutingMode`
- `preferredChildModel`
- `preferredChildModelRef`
- `allowedChildModelRefs`

Invalid child-routing config is ignored with a warning and the harness falls back to the current provider/model defaults.

## Observability

- `AGENT_OBSERVABILITY_ENABLED`
- top-level `observabilityEnabled`
- `AGENT_OBSERVABILITY_RECORD_INPUTS` or `observability.recordInputs`
- `AGENT_OBSERVABILITY_RECORD_OUTPUTS` or `observability.recordOutputs`
- `AGENT_OBSERVABILITY_RECORD_PAYLOADS` as shorthand for both payload flags
- `LANGFUSE_PUBLIC_KEY` or `observability.publicKey`
- `LANGFUSE_SECRET_KEY` or `observability.secretKey`
- `LANGFUSE_BASE_URL` or `observability.baseUrl`
- `LANGFUSE_TRACING_ENVIRONMENT` or `observability.tracingEnvironment`
- `LANGFUSE_RELEASE` or `observability.release`

Observability enablement, payload opt-in, endpoints, and credentials resolve only from environment variables, user config, and built-in defaults. A project may disable inherited observability or payload recording with `false`, but cannot grant access or redirect exports. Explicit environment values take precedence over project restrictions. The non-secret `tracingEnvironment` and `release` labels retain normal project-over-user precedence. Move existing project-only opt-ins and Langfuse connection settings into user config or the environment.

`otelEndpoint` is derived from the resolved base URL as:

- `<baseUrl>/api/public/otel/v1/traces`

See [`observability.md`](./observability.md) for runtime behavior and health reporting.

## Harness Flags

- `AGENT_HARNESS_REPORT_ONLY` or `harness.reportOnly`
- `AGENT_HARNESS_STRICT_MODE` or `harness.strictMode`

These values are parsed into `config.harness` and are primarily used by raw-loop workflows.

- `reportOnly` marks the run as harness/report mode in emitted metadata and artifacts.
- `strictMode` enables strict raw-loop outcome validation:
  - the final response must satisfy the scenario contract
  - required artifacts must validate
  - missing/malformed final contracts fail without a repair pass

The session runtime path does not currently enforce raw-loop strict validation semantics directly, but raw-loop runs now respect the resolved config/env value unless a CLI override is supplied.

## Built-In Resource Resolution

- `COWORK_BUILTIN_DIR`
  - Overrides the built-in resource root used to find prompts, config, and bundled skills
- `COWORK_DISABLE_BUILTIN_SKILLS`
  - Removes the built-in `skills/` directory from the resolved skill search path

## Feature Flags

The native desktop app resolves the switches in **Settings → Desktop → Optional features** in `crates/cowork-desktop/src/state.rs`. The UI and native worker use the same resolver. For each of these three switches, an explicit environment value wins over the saved desktop preference, followed by the default of off. This applies to packaged and development builds. Use `1` to enable a feature or `0` to disable it.

| Switch             | Environment variable          | Effect                                                                                                                                                                                                                                                                    |
| ------------------ | ----------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Tasks (Deprecated) | `COWORK_ENABLE_TASKS`         | Deprecated and off by default. Enables the Tasks sidebar and workspace server support for the task coordinator, `task/*` routes, and `createTask`. The desktop passes the setting when starting a workspace server. Restart Cowork after changing it for open workspaces. |
| Canvas             | `COWORK_ENABLE_CANVAS`        | Opens supported Markdown, text, and source files in an editable pane beside chat.                                                                                                                                                                                         |
| Remote access      | `COWORK_ENABLE_REMOTE_ACCESS` | Makes the [phone pairing page](../mobile-remote-access.md) available. A separate action on that page starts the listener.                                                                                                                                                 |

Other saved developer flag overrides apply only in development. The standalone server resolves its own flags in `crates/cowork-config/src/feature_flags.rs`. It reads environment overrides and skips local developer overrides when `COWORK_IS_PACKAGED=true`.

## Advanced memory and skill improvement

Configure these separately for a workspace in **Settings → Profile & Memory**. The `advancedMemory` switch enables memory generation and `memoryGenerationModel` selects an optional model. Choose **Generate memory from conversation** in a saved chat’s menu to request a run for that conversation.

Set `skillImprovementEnabled` to queue maintenance after skill use. The optional `skillImprovementModel` selects a model, `skillImprovementScope` accepts `user` (default) or `all`, and `skillImprovementExcludedSkills` lists skills to skip. The settings page shows the queue, run history, and restore points created before skills change. Skill restore points are separate from workspace backup checkpoints.
