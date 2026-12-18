# Tool Calling: Native Rust Transports, Codex, and Optional Envelopes

## Runtime Ownership

`crates/cowork-inference/` and `crates/cowork-providers/` own provider wire streaming directly in Rust (`reqwest` + `rustls` + `eventsource-stream` / `aws-smithy-eventstream` / stdio JSON-RPC) with zero external JavaScript LLM SDKs. `crates/cowork-harness/` (`TurnStepRunner`) owns the multi-step turn loop, tool validation, execution, cancellation, and retry policy.

Prompt cache retention is optional and provider-specific:

```json
{
  "providerOptions": {
    "anthropic": { "cacheRetention": "long" }
  }
}
```

Accepted values are `none`, `short`, and `long`. Omission preserves the provider transport's default; support and pricing remain provider-dependent.

### Request Budgets and Execution Policy

Each model step enforces a `300,000 ms` overall step budget across attempts, stream consumption, and pre-output backoff, with a `120,000 ms` per-HTTP-attempt timeout (`crates/cowork-inference/src/reliability.rs`). Transient `429`, `408`, `5xx`, and transport errors are retried with exponential backoff + jitter (honoring `Retry-After`) strictly **before** any visible assistant output delta or tool call has streamed; once visible output begins, mid-stream failures surface truthfully without duplicate replay.

The selected provider's `providerOptions` section can override `timeoutMs` (`1–600,000`), `stepTimeoutMs` (`1–1,800,000`), and `maxRetryDelayMs` (`0–60,000`). Cancellation and deadlines suppress late provider output and tear down active streams immediately.

Direct tool execution in `crates/cowork-tools/src/catalog.rs` stays sequential (`ToolExecutionPolicy::Sequential`) unless a tool explicitly declares `ToolExecutionPolicy::ParallelRead` (read-only built-in tools such as `read`, `glob`, `grep`, `webFetch`, `webSearch`, memory recall/read tools, MCP read/discovery tools, and read-only session/agent inspection tools). Consecutive `ParallelRead` calls execute in batches of at most `4` (`MAX_PARALLEL_READ_BATCH`) and commit results in deterministic call order; other calls act as ordering barriers.

Codex app-server (`crates/cowork-providers/src/codex_app_server/`) owns its own agent loop and native local execution tools using the Codex client profile when its sign-in is detected. Browser sign-in through Cowork uses an isolated `~/.cowork/auth/codex-cli` home. Cowork supplies sandbox policy and bridges approval and `dynamicTools` requests. Native delegation is disabled so child agents run through Cowork's `AgentControl` lifecycle, scope, and budget controls. Because the Codex app-server wire protocol does not support `networkAccess: false` on `dangerFullAccess`, Cowork narrows network-disabled full-access/YOLO turns to `workspaceWrite` with explicit filtered scratch roots.

## Tool Search and Programmatic Tool Calling (`toolCalling`)

`codeMode` and `deferredToolSearch` default to `true` with `strategy: "auto"`, and can be disabled or overridden manually in `~/.cowork/config/config.json`, `.cowork/config.json`, Workspace settings, session overrides (`cowork/session/config/set` / `cowork/session/defaults/apply`), or environment variables (`COWORK_CODE_MODE=0`, `COWORK_DEFERRED_TOOL_SEARCH=0`, `COWORK_TOOL_CALLING_STRATEGY`):

```json
{
  "toolCalling": {
    "codeMode": true,
    "deferredToolSearch": true,
    "strategy": "auto"
  }
}
```

### Strategy Modes (`"auto" | "native" | "harness"`)

- **`"auto"`** _(default)_: Uses provider-native wire primitives when the resolved `(provider, model, base_url)` supports them, and transparently falls back to Cowork's local harness implementation when unsupported or rejected.
- **`"native"`**: Prefers provider-native wire envelopes even on custom/proxy base URLs unless the endpoint explicitly rejects the payload at runtime.
- **`"harness"`**: Forces Cowork's provider-agnostic harness envelopes (`toolSearch` + `toolCall` and psychoscript `codeMode`) even on providers that offer native server tools.

### 3-Layer Endpoint Capability Resolution & Fallback (`crates/cowork-providers/src/endpoint_capabilities.rs`)

1. **Static Host + Model Classifier**: Recognizes official endpoints and model families (`api.openai.com` with `gpt-5.4+`, `openrouter.ai`, `api.anthropic.com` with Claude Sonnet/Opus 4+, and `codex-cli`). Loopback and unrecognized OpenAI-compatible hosts default to `"harness"` under `strategy: "auto"` unless probed or forced via `strategy: "native"`.
2. **Active Endpoint Probe (`cowork/provider/capabilities/check` & Preflight)**: Probes `GET {base_url}/v1/models/{model_id}` (Anthropic, inspecting `capabilities.code_execution.supported` and `tool_search`) or `GET {base_url}/models/{model_id}` (OpenAI/OpenRouter/compatible endpoints, inspecting `capabilities`, `owned_by`, response headers, and status), caching results in-process for 15 minutes. When a client supplies an unconfigured `baseUrl` override to `cowork/provider/capabilities/check`, saved API keys are withheld to prevent credential exfiltration.
3. **Pre-Output Runtime Fallback**: If an endpoint returns HTTP `400`, `404`, or `422` rejecting native tool-search or code-execution fields before any visible assistant delta or tool call is emitted, the transport records the rejection in the capability cache and immediately retries the request with standard eager function tools.

### Native Provider Wire Formats

- **OpenAI Responses & OpenRouter (`crates/cowork-providers/src/openai_responses.rs`)**:
  - Native tool search emits `{"type": "tool_search"}` (or `{"type": "openrouter:tool_search"}` on OpenRouter) alongside `"defer_loading": true` on deferred function schemas, replaying `tool_search_call` and `tool_search_output` items across multi-step turns.
  - Native programmatic tool calling emits `{"type": "programmatic_tool_calling"}` and marks eligible function tools with `"allowed_callers": ["direct", "programmatic"]`, echoing `caller` on `function_call_output` items and continuing empty-input `program_output` steps automatically.
- **Anthropic Messages (`crates/cowork-providers/src/anthropic_messages.rs`)**:
  - Native tool search emits `tool_search_tool_bm25_20251119` (or `tool_search_tool_regex_20251119`) with `"defer_loading": true` on deferred tools while keeping core tools non-deferred first and placing prompt-cache `cache_control` on the last non-deferred tool.
  - Native programmatic tool calling emits `code_execution_20260120` and `"allowed_callers": ["direct", "code_execution_20260120"]` on eligible tools (interactive `askUserQuestion` and `$ref` schemas stay direct-only), preserves `server_tool_use`, `tool_search_tool_result`, `code_execution_tool_result`, and `tool_use.caller` metadata, reuses active `container` IDs across steps, and automatically continues `stop_reason: "pause_turn"` steps.
- **Codex App-Server (`crates/cowork-providers/src/codex_app_server/mod.rs`)**:
  - Forwards explicit `features.code_mode` when `codeMode` resolves to native execution on `codex-cli`.
- **Per-Turn Tool Suppression (`turn/start` `tools: "none"`)**:
  - When a turn sets `tools: "none"`, all built-in tools, MCP tools, harness meta-tools, native server tools, and `container` continuations are suppressed for that turn.

### Local Harness Primitives

- **`deferredToolSearch`** (`crates/cowork-tools/src/catalog.rs`) replaces eager built-in tool schemas with compact `toolSearch({ query?, namespace?, limit?, offset?, includeSchema? })` and `toolCall({ name, arguments })` envelopes across non-Codex providers when using the harness path. Search returns complete JSON Schemas by default (set `includeSchema: false` for compact browsing), defaults to 5 matches (max 50), and supports MCP server `namespace` filtering, pagination, and `*` browsing.
- **`codeMode`** (`crates/cowork-js-vm/src/code_mode.rs` + `crates/cowork-tools/src/code_mode_tool.rs`) exposes `codeMode({ code })` on the harness path. It strips TypeScript syntax via `oxc` (`SemanticBuilder` + `Transformer`) and runs the body on [psychoscript](https://github.com/anomalyco/psychoscript), a confined pure-Rust JavaScript bytecode VM with no ambient I/O, timers, `eval`, or module loader, on macOS, Linux, and Windows. Programs call each permitted tool directly as `await tools.<name>(input)` (bracket notation, `tools["server.tool"](input)`, for names that are not identifiers); `tools.call(name, input)` and `tools.search(query)` remain available. A tool whose only required input is one string also accepts that string (`tools.bash("ls")`), and an unknown name fails with a "Did you mean tools.x?" suggestion.
- The `codeMode` tool description (`crates/cowork-tools/src/code_mode_prompt.rs`) lists every callable tool as a TypeScript-style signature rendered from its JSON Schema, e.g. `- tools.read({ filePath: string; offset?: number; limit?: number }) // Read a concrete file...`, followed by calling, concurrency, and await rules modelled on opencode's Code Mode instructions. Catalogs beyond a 16k-character budget list the remaining tools by name only. `tools.search` results add each match's `call` signature.

Example `codeMode` body:

```ts
const patterns: string[] = ["src/**/*.ts", "test/**/*.test.ts"];
const results = await Promise.allSettled(
  patterns.map((pattern) => tools.glob({ pattern, maxResults: 20 })),
);
return patterns.map((pattern, i) =>
  results[i].status === "fulfilled"
    ? { pattern, files: results[i].value }
    : { pattern, error: String(results[i].reason.message) },
);
```

Keep dependent writes ordered with separate `await` expressions; completed side effects are not rolled back if a later call fails. Tool calls the body starts but never awaits still finish before the run returns.

### Authority and VM Isolation

The tool catalog (both native and harness) is assembled **after** provider ownership, agent-role, task-context, and profile filtering. Neither native server tools nor harness `codeMode`/`toolSearch` can recover tools withheld from a Codex turn, grant root-only thread tools to a child/task session, or activate an untrusted workspace MCP server before `trustWorkspaceMcp` approval.

`crates/cowork-js-vm/` enforces:

- **Zero external imports**: `import` / `export` / dynamic `import()` statements are rejected at compile time; in `codeMode`, psychoscript has no module loader (`require`/`import` only bind host globals, of which there are none beyond `tools` and `console`), and workflows install a rejecting QuickJS module loader.
- **Hard per-run heap cap**: psychoscript's `max_heap_bytes` (`codeMode`, `64 MiB` default, `MemoryLimitExceeded`) and `rquickjs::Runtime::set_memory_limit` (workflows) halt runaway allocations without crashing `cowork-server`. Each `codeMode` run gets a fresh VM, so nothing (prototype changes included) carries over between runs.
- **Wall-clock deadline & call budgets**: a `30s` deadline (halting `while (true) {}` loops), bounded concurrency (`4`), call/search count caps (`64`), and transport/output byte caps, all enforced host-side. The `codeMode` VM runs on its own thread, so the deadline and Stop return on time even if psychoscript is between its clock checks.
- **Cascading cancellation**: `turn/interrupt` or `codeMode` timeout cancels nested in-flight tool calls via a derived cancellation channel.

`toolCall` preserves underlying tool results and citation metadata. `read` and `skill` results remain exempt from `.cowork/.cowork-scratchpad` overflow spilling (`crates/cowork-tools/src/overflow.rs`) so full skill instructions and requested file slices stay inline. The same holds for an MCP server's `mcp_skill_load` and `mcp_skill_read_file` tools, called directly or through `mcpCall` / `toolCall`: neither takes an offset, so a cut-off result could not be read further.

## Verification

- Rust VM, provider, & tool-calling suites:
  - `cargo test -p cowork-js-vm`
  - `cargo test -p cowork-providers`
  - `cargo test -p cowork-tools`
  - `cargo test -p cowork-harness`
- Black-box server integration suites:
  - `bun run test -- test/rust-server.jsonrpc-turns-and-tools.integration.test.ts`
