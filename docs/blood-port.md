# Porting Cowork from Rust to Blood

> **Status:** Active development is now on Blood (`blood/`); Rust in `crates/` is legacy and is no longer maintained or checked in CI.

This is the order we'll move Cowork from Rust to [Blood](https://github.com/anomalyco/blood). The Blood code lives in `blood/`, next to `crates/`. We're porting all of it, desktop app included. It's a rewrite, so we improve things as we go. Rust keeps shipping until the Blood version is ready to replace it.

It's a big bet. `crates/` holds about 958,000 lines of Rust including tests, and Blood is a pre-alpha language with no compatibility promise before 1.0. So each step below ends in something we can check.

## Rules

- Make it better as we go. If we find a bug, a simpler design or a faster way while porting something, do it in the Blood version. Don't copy the Rust code line by line, and don't save the idea for later.
- Rust is still the reference for what Cowork does. If the two behave differently, it should be because we chose to. Say what changed and why in the pull request, and update the tests to match.
- If an improvement fixes a bug that users have today, fix it in Rust too when that's cheap.
- Don't call Blood from Rust. There's no shared library and no half-and-half build. Each piece is a normal Blood package with its own tests, and nothing ships from `blood/` until the Blood server or desktop app can run on its own.
- Port a crate only after the crates it depends on.
- Don't pin Blood or psychoscript. `blood/update.sh` gets the latest of both, in CI too. If a new version breaks the port, fix the port.
- Take more care with improvements to file formats, the database schema and the WebSocket protocol, because the Rust apps and the mobile app use them too. Until we retire Rust, a user must be able to go back to the Rust build without losing data.
- Don't port durable Task mode. It's deprecated.
- macOS arm64 and Linux come first. Windows comes later, but write for it now: no POSIX-only calls in shared code, and put anything that differs by platform behind a Blood service. Rust keeps shipping on every platform the port hasn't reached.
- Delete a Rust crate only after its Blood replacement has shipped in a release.

To compare the two versions, we save inputs and outputs from the Rust tests as files and run the Blood tests on the same files. The Blood server and the desktop app talk over the WebSocket protocol, so either one can run against the Rust version of the other.

## The order

The sizes include tests. We counted them on 23 December 2026.

| Step | What moves | Rust lines |
| --- | --- | --- |
| 1 | Nothing. Set up CI. Done | 0 |
| 2 | `cowork-protocol`. Done | 7,900 |
| 3 | `cowork-js-vm`, and the compiler and runtime in `cowork-visualization`. This replaces oxc. Done (standalone packages) | 13,100 for both crates |
| 4 | AWS credentials and request signing. Done | 1,700 |
| 5 | `cowork-config`, `cowork-storage`, `cowork-inference`. Done | 46,600 |
| 6 | The rest of `cowork-providers` | 83,400 |
| 7a | `cowork-sandbox`, `cowork-env`, `cowork-mcp`. Done | 50,800 |
| 7b | `cowork-office`. Done | 258,800 |
| 7c | `cowork-tools`. Done. Live sessions follow in step 8 | 48,000 |
| 8 | `cowork-harness`, `cowork-server`. 8e adds direct pairing and 8f adds the optional relay | 183,400 |
| 9 | `cowork-cli`, `cowork-release`. CLI, release tools and [offline delivery rehearsal](../blood/delivery/README.md) | 7,500 |
| 10 | `cowork-desktop`. [Native preview](../blood/desktop/README.md) runs as a separate app | 257,100 |

### 1. Set up CI

The `Blood` job in `.github/workflows/ci.yml` installs the latest version and runs `blood check` and `blood lint` on Linux x86-64 and Linux arm64. The `Blood tests` jobs run `blood test` there, in parts. `.github/workflows/ci-macos.yml` does the same on macOS arm64. Both run on `main` every four hours, and skip a run when there are no new commits and the last one passed. Pull requests and single pushes start neither, so check a change locally before merging it. On `main` a run of either always finishes, and only the newest waiting run follows it. On any other branch both start only by hand.

On Linux x86-64 it also compiles the `windows_check` umbrella entry (which references the first-party Blood packages), and each program (`server.main`, `desktop.main`, `cli.main` and so on) for Windows, each with `blood build … --emit ir --target x86_64-pc-windows-msvc`. They are separate builds because all at once needs more memory than the runner has, and because Blood only lets a package have a `main` when no other package lists it in `deps`. That doesn't link or run anything, but it fails when reachable code can't compile for Windows, so we find out the day we write it.

What we know about the platforms that come later:

- Windows x86-64 is experimental in Blood 0.x. Windows arm64 cross-compiles, but Blood's docs say it has never run on real hardware.
- Intel Macs are a cross-compile target only.
- Blood's x86-64 builds need AVX2, so CPUs older than Intel Haswell or AMD Zen won't run them. That includes Linux.

### 2. Protocol

`cowork-protocol` has no internal dependencies, and we already have a test for it. The Rust `cowork-protocol-manifest` program prints the full JSON Schema and method list, and our doc and test tools accept a replacement through `COWORK_PROTOCOL_MANIFEST_BINARY`.

**The Blood types are now the source of `ws_jsonrpc_schema.json`.** People used to edit that file by hand. Until we retire Rust, change the protocol in `blood/protocol/` and [regenerate the file](../blood/README.md#change-the-protocol). CI fails if the two don't match.

Done. `blood/protocol` (`caps: []`) covers the message types and methods, the schema export, the schema round-trip test (`protocol_schema/src/roundtrip_tests.blood`), the envelope, the `initialize` checks, the turn projector, the code that hides retries from older clients, `chart`, `office`, `file_change`, `spreadsheet_csv`, `code_mode`, `genui`, and `html_render`. Deprecated `task/*` methods stay out (copied unchanged from `ws_jsonrpc_schema.json` by `protocol_schema`).

The round-trip test builds valid samples for every non-`task/*` message shape in `ws_jsonrpc_schema.json`, decodes them with the Blood types, encodes them back, and fails on any change other than schema defaults (or optional `const` fields) being filled in.

Notable choices in the tail modules: `protocol.code_mode` uses no-stutter names (`ParsedCall`, `extract_calls`, etc.), direct UTF-8 byte scanning, and `std.BTreeMap` for duplicate-key deduplication (plus streaming fixes for spread operators, unclosed template interpolations, and `tools.call("read" + ...)`). `protocol.genui` reports `fails { wire.Invalid }` paths from `validate_tree` / `validate_state`, wraps `UiStateSnapshot` in a transparent newtype with sorted-key encoding, implements `wire.Json` manually on recursive `UiNode` (with `$id: "urn:cowork:genui:UiNode"` and a decode depth cap of 128), rejects unknown fields (matching `blood/protocol/`'s closed `wire.Json` convention), and hardens `repair_partial_json` against escaped-backslash `\u`, split surrogates, and already-closed roots. `protocol.html_render` wraps `[u32; 2]` heights in `MeasuredHeight` (keeping the `[width, height]` wire format), ignores non-finite values in `HeightFollower.record`, and bounds/hardens tag and entity scanning.

`ws_jsonrpc_schema.json` matches the Blood types and is checked in CI (`protocol_schema.main --check`), and `bun run docs:check` passes with it. The method list for our doc tools keeps coming from Rust until Rust retires.

### 3. JavaScript engine and oxc

The engine already exists. The [psychoscript `dev` branch](https://github.com/anomalyco/psychoscript/tree/dev/blood) has a complete Blood version targeting Blood 0.0.19. We use it directly as a Blood package. On Linux x86-64 we built it, and its smoke test passed all 151 checks. Its benchmarks report it faster than the Rust engine on all 13 cases, measured on an Apple silicon Mac. We haven't repeated those.

The Rust app pins psychoscript 0.4.0, and `dev` is at 0.10.3. So some differences in results will come from the newer engine and not from our code.

Our work here is replacing oxc. It's in the app, in two crates. The mobile app doesn't use it.

| Where | What oxc does there | What we need in Blood |
| --- | --- | --- |
| `crates/cowork-js-vm/src/transpile.rs` | Strips TypeScript from code mode and workflow scripts, rejects imports, checks for the required exports, and reports syntax the engine can't run | Psychoscript already strips types. We write the checks |
| `crates/cowork-visualization/src/compiler.rs` | Strips TypeScript and turns JSX into function calls for inline generated UI | Psychoscript has no JSX support. We write a small JSX compiler |

The Blood type stripper only erases types. It rejects enums, parameter properties, namespaces that contain code, decorators and `<T>value` casts. oxc compiles the first three today, so a saved workflow that uses an enum would stop working, and one of our own tests would fail. Add enums, parameter properties and namespaces to our compiler or to psychoscript.

We don't need a general replacement for oxc. We need one parser for the JavaScript, TypeScript and JSX that models write for us, with good line numbers in errors. The code that repairs half-streamed UI is already ours and ports directly.

Done for the standalone packages:

- `psychoscript` is used unmodified from the tip of its `dev` branch. `blood/update.sh` checks it out at `blood/vendor/psychoscript` and stages its `pkg/regex` and `pkg/verify` dependencies into `blood/pkg/`, next to our own `pkg/bsqlite` (`blood pkg add` rejects it directly because `package.blood` names bare workspace member `regex` while `workspace.blood` lives under `blood/`, and `Workspace.members` forbids `../`).
- `blood/js_compile` (`caps: []`) replaces oxc for both `crates/cowork-js-vm/src/transpile.rs` and `crates/cowork-visualization/src/compiler.rs`: a newline-preserving pre-pass lowers `enum` / `const enum`, class constructor parameter properties, and non-ambient `namespace` / `module` declarations (leaving decorators and `<T>value` casts rejected), lowers JSX/TSX to classic `__h` / `__Frag` calls, ports streaming GenUI repair, delegates type stripping and JS syntax checks to `psychoscript`, and reuses `protocol.genui.CompiledUiProgram` and `protocol.genui.MAX_GENUI_SOURCE_BYTES` directly. Because `psychoscript` 0.10.3 implements `Reflect`, `js_compile` allows `Reflect` while still refusing private fields (`#name`), `static {}` blocks, `new.target`, callable `Symbol(...)`, `Proxy`, `new f()` on plain/arrow functions, and `using` / `await using`.
- `blood/js_vm` (`caps: [.Fs, .Clock]`, giving `psychoscript` `caps: []`) ports `journal`, `realm`, `code_mode` (reusing `protocol.code_mode`), and `workflow_vm` behind `CodeModeCatalog`, `CodeModeCallEventSink`, and `WorkflowVmBridge` services, with Windows-safe `std.sys.Fs` / `std.path` (no POSIX `libc` calls) and a self-contained JSON Schema validator over `pkg/regex`. Execution runs synchronously on the caller's thread via `ps.run_pure` with `HOST_FLAG_SYNC` (no `.Scheduler` or detached-thread preemption): `timeout_ms` and `max_steps` interrupt bytecode loops at VM fuel checks, cancellation is checked before start and cooperatively between host calls, unsettled promises fail fast, and `Promise.all` invokes host calls sequentially in call order. `psychoscript` 0.10.3 exposes `Reflect` (including `Reflect.setPrototypeOf`, not `Object.setPrototypeOf`; frozen when `freeze_intrinsics` is enabled) and `__ps_module` (stripped/shadowed), omits `compile_stack_bytes` and `translate` on `ps.RunSpec` (so console arguments and bridge payloads are formatted/serialized in JS with captured intrinsics and pre-checked against the 8 MiB `LBL_COPY_BYTES` copy-out limit), sets `PROP_WRIT | PROP_FIXED` (`configurable: false`) on native methods (so `code_mode` updates `Object.keys` via `{ value }` without `configurable: true` to cover the `tools` namespace, since `host_ns_keys` returns `[]` for Blood namespaces), and provides no built-in RNG/clock hook (`Seeded` mode wraps `std.sys.Clock.wall()` and patches `Math.random` to host-backed `Xorshift64Star`).
- `blood/visualization` (`caps: []`) ports `svg` (pure-Blood XML 1.0 parser, `svgtypes`-compatible scanners, `std.SecureMap` keyed from a SHA-256 hash of the markup, conservative static paint-budget pre-check, `svg_markup_hash`, and the `SvgRasterizer` service with fail-closed `SvgRasterizer.Unavailable`) and `runtime` (GenUI harness plus explicit `RunawayGuard`, `evaluate*` needing `std.sys.Clock` and `SvgRasterizer`, synchronous `ps.run_pure`, stripping `__ps_module`, freezing `Reflect`, and deterministic FIFO SVG cache eviction). Two targeted `RUNTIME_JS` adjustments handle `psychoscript` 0.10.3: `__defineMethod` updates writable non-configurable (`PROP_WRIT | PROP_FIXED`) native methods in place with `{ value }` without `configurable: true`, and `__h(type, props, ...raw)` uses a rest parameter instead of `arguments` (which dropped trailing JSX child arguments in 0.10.3).

Left for later steps: concurrent, preemptible resumable host calls (via `.Scheduler` and `psychoscript`'s resumable batch runtime) wait for steps 7 and 8; `pkg/svg` rasterization, bundled `Noto Sans` font loading, full layout-time paint budgeting, PNG encoding, and deterministic pixel tests stay behind `SvgRasterizer` until step 10.

### 4. AWS credentials

We rewrite this. The AWS SDK crates appear in one file, `crates/cowork-providers/src/bedrock/auth.rs`, and we use a small part of them. It can run in parallel with step 3.

Write it as pure Blood with no network access. It takes the config and the last response, and returns either credentials or the next HTTP request to send. Blood's HTTP client starts sending them in step 6. This also lets tests cover every path without AWS.

In this order:

1. SigV4 signing, checked against AWS's published test vectors and against what `aws-sigv4` produces.
2. `~/.aws/config` and `~/.aws/credentials`, static keys and `credential_process`.
3. STS assume-role, including chains through `source_profile`, and web identity.
4. Container credentials and EC2 instance metadata.
5. SSO, including token refresh. This is the fiddly one, so it goes last.

Keep the current rule that a profile the user picked never falls back to other credentials when it fails. Keep secrets out of logs and error text.

Done for the pure package. `blood/aws_auth` (`caps: []`, `deps: []`, no `test_caps`) covers all five areas as a request/response state machine (`ResolveSession` with payload-free `StepKind` and explicit `CredentialCache` using deterministic SHA-256 keys): SigV4 signing (checked against AWS's published SigV4 test vectors and `aws-sigv4` 1.6.6), `~/.aws/config` and `~/.aws/credentials` INI parsing (including `[sso-session]`) plus static keys and `credential_process`, STS `AssumeRole` chains (with cycle detection) and `AssumeRoleWithWebIdentity` (with strict XML parsing rejecting `DOCTYPE`/`ENTITY`), container credentials (ECS relative and full URIs) and strict IMDSv2 (no IMDSv1 fallback), and SSO (legacy and `sso_session`, including OIDC `CreateToken` refresh with `NeedsWriteFile` mode `0o600`). Explicitly selected profiles never fall back on failure. Secrets live in flat non-`Copy` structs wrapped in `std.Redacted<str>` with redacted `Show` and `.wipe()`, and intermediate SigV4 signing keys are wiped via `std.crypto.Secret`; timestamps use `i64` UTC epoch milliseconds (avoiding `std.time.Timestamp`'s year-2262 overflow on test dates like `2999-01-01T00:00:00Z`), and `region` is named `aws_region` (a reserved keyword in Blood 0.0.19). Live HTTP, subprocess execution, filesystem I/O, and signing a real request from each source start in step 6.

### 5. Config, storage and inference

`cowork-config` came first because almost everything depends on it. `cowork-inference` is mostly pure code: stream parsing, partial JSON and pricing.

For storage we use `bsqlite`, Blood's own SQLite. We tried version 0.0.19 on Linux against a database that `cowork-storage` had just created, with all 29 schema versions applied:

- It read the database and its integrity check passed.
- It wrote a row, and the Rust code then reopened the file. SQLite's own integrity check passed too.
- It created our full schema, 31 tables and 65 indexes, in a new file.

One thing we use is missing. `bsqlite` has no `WITH RECURSIVE`, and `crates/cowork-storage/src/session_db.rs` uses it twice to find a session's descendants. `blood/storage` uses a loop instead, inside the same transaction. If we want more later, we add it on top of `bsqlite` or send it upstream.

On Windows, `bsqlite` writers lock the whole database until they close it. Sort that out before the Windows port.

Done when the Blood and Rust builds can each open a database the other wrote, including one left behind by a crash.

`blood/storage` is done except for tasks, which have tables but no code. It opens and migrates `sessions.db`, imports the old JSON sessions, takes the same locks as Rust and moves a damaged database aside. It saves and lists chats, their snapshots, sections and journals, closes what a crashed process left running, and keeps the memories in `memory.sqlite`. Tests on both sides open the other build's databases, closed and crashed, and compare every field of a session, its snapshot, its journal and its memories.

What works differently from Rust, on purpose:

- Each migration commits together with its version number. In Rust most don't, so a crash between the two repeats the migration.
- The import of old JSON sessions never overwrites a session that is already in the database and doesn't bring back a deleted one. If the folder can't be read, it's tried again the next time.
- Journal events aren't queued. If some can't be saved, clients of that chat load the whole chat instead of missing them.
- A database has to look damaged twice, 200 ms apart, before Blood moves it aside.
- The write lock has no heartbeat. Rust writes one, but neither build uses it to decide that an owner is gone.

`blood/config_core` (`caps: []`) holds the pure provider specs, models.dev catalog, JSON/time helpers, and generated `bundled.blood` snapshot (written by `blood/config_core/embed.sh`), so `blood/inference` (`caps: [.Clock, .Random]`) and pure provider codecs don't pull in `.Fs`, `.Stdio`, or `bsqlite`. `blood/config` holds paths, settings, model overlays, file locks, JSON stores, the models.dev disk cache, and the move from `.agent` to `.cowork`. `blood/storage` uses its locks and file helpers. `blood/prompts` (`caps: []`) holds the system prompts from `prompts/` and fills them in. `blood/harness` puts a turn's prompt together in `prompt.blood`.

It has no globals. Provider specs, the models.dev catalog, the model registry and the environment are values that the server loads once and passes in. `blood/config/src/lib.blood` lists what else works differently from Rust.

`blood/storage/src/lib.blood` has the full list for storage. While porting it we fixed one bug in both builds: a memory's name lost every letter outside a to z, so all Japanese names were the same memory and saving one replaced the last.

`blood/inference` is done, and with it step 5: messages, stream events, partial JSON, prices, session costs, the turn projector, continuations and retries. Reading the providers' streams is part of step 6.

A Rust test saves about 250 inputs and what Rust makes of them, along with every built-in price, and Blood tests go through the same files. If someone changes a price or a rule in Rust, that test fails until Blood has it too. Request fingerprints come out the same, so a chat can go on in the other build without sending its whole history again.

What works differently from Rust, on purpose:

- A step's time limit cancels the call from outside, so providers don't have to carry a budget around and check it.
- Stream events don't repeat the turn's id, and the projector is for one turn.
- User messages without an id from the app, and errors, get numbered ids and not random ones.

`blood/inference/src/lib.blood` has the full list.

Blood 0.0.19 can't compile `with_timeout` where the type of the result is generic. `blood/inference/src/retry.blood` does the same with two forks. Try it again after an update.

### 6. Providers

For provider requests, `model_http` selects Network.framework on macOS, Schannel on Windows and the system OpenSSL on Linux. The files in [src/c](../blood/model_http/src/c/) adapt the native ABIs. The Blood code owns the request, the proxy policy, the connection pool and its deadlines. On Linux build with OpenSSL 1.1.1 or later and its development headers. On Windows build with a recent 64-bit Windows SDK and link against Secur32.

Programs use one `SystemTls` through `model_http.Tls`. The `AppleTlsSys` binding kept its original name so existing callers still build. The bridge is chosen when compiling the program. A certificate failure ends that request without trying another verifier. Other targets are refused. `BloodTls` is for connections whose addresses Blood has to check itself, such as those of `web_tools`. Since Blood 0.0.28 it needs a `tls.Tls`. Programs provide `tls.Unaudited`, the same engine as before, which the upstream library describes as unaudited. The phone listener uses it too, and a listener must be opened, served and closed under one provider.

Don't use Blood's HTTP clients for requests to providers. `http.HttpStream` closes the connection after each answer, `http.ClientFetch` and the HTTP/2 socket call Blood's TLS directly, and none of them knows proxies. Since Blood 0.0.29 the first two also dial IPv6. `blood/model_http` uses only their parts that read and write HTTP.

Started. OpenAI is ported, and so are Google, Amazon Bedrock, Anthropic with an API key and the nine providers that speak OpenAI's Chat Completions: Together, Fireworks, Firepass, NVIDIA, MiniMax, LM Studio, OpenCode Go, OpenCode Zen and Baseten.

- `blood/chat_completions`, `blood/openai_responses`, `blood/anthropic_messages`, `blood/bedrock_converse` and `blood/google_interactions` make the requests and read the answers, without the network. They give the same requests, events and messages as Rust for the sample inputs and answers in `crates/cowork-providers/tests/fixtures/interop`.
- Three things differ from Rust in a tool turn, because Rust breaks there. A model that uses the same call id again, as many local ones do, gets a new id in the transcript, where Rust ends the turn. Chat Completions gets "No result provided" for a call that never got a result, where Rust sends a conversation that every provider refuses from then on. And a call whose arguments end in the middle of a text doesn't run, where Rust runs half of a command.
- `blood/model_http` sends them. It dials IPv4 and IPv6, follows `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` through `http://` proxies, and says so when a proxy is of another kind. All steps share their connections, which stay open for 90 seconds as in Rust. A program provides `std.os.Libc`, `AppleTlsSys`, `SystemTls` and `KeptConnections` once, in `main`.
- `blood/providers` joins them with the retries from step 5. [`live_turn`](../blood/README.md#try-a-provider-for-real) runs a turn with it.

Blood never takes, stores or passes on the token of a Claude subscription (`sk-ant-oat…`), and Rust does. [Anthropic doesn't let other products have these tokens](https://code.claude.com/docs/en/legal-and-compliance), but people may sign in to the unmodified Claude Code with their own subscription. So the Claude SDK runs the Claude Code on the user's computer, with the sign-in that they made there. For such a token as the API key, `anthropic` and `claude-sdk` end the step with an error that says so.

For Bedrock, `providers` also does what `aws_auth` asks for when it looks for credentials. Its caller keeps one `AwsLogin` for the whole program and calls `wipe` at the end. Tests that could reach AWS by mistake use `no_internet()`.

Google's answers tell which thinking levels a model takes and what else it refuses. A step gets what is known as `StepRequest.notes` and gives back `StepResult.notes`. `ModelSources.notes` and `keep_notes` read and save them. `providers.probe_google` asks Google for the levels. Model discovery stores what is learned in `cache/models/google-reasoning.json`, which Rust uses too: levels for a week, and "no such model" for an hour.

[Code mode and tool search in Blood](blood-tool-calling.md) is the plan for how each provider's models reach our tools.

Some servers look for tools themselves, or let the model's code call ours. `inference.KnownEndpoints` knows which. The caller keeps one for the whole program:

- Before a turn, if `needs_check` says so, give the answer of `providers.check_endpoint` to `learn_check`. It takes at most 2.5 seconds. Never pass it a saved key with an address that a client chose.
- Make an `inference.ToolPlan` for each model call with `ToolPlan.of`, from `known.tools(…)` and the user's settings. Put `plan.native` into
  the request with `set_native_tools`, send `plan.in_request(tools)`, and add the tools that `plan.helpers()` names. See
  [`blood-tool-calling.md`](blood-tool-calling.md).
- After a step, give `StepResult.refused_tools` to `learn_refused`.
- When the user changes the key or asks to look again, call `forget`. `report` says what to show them.

`providers.refresh_models_dev` downloads the models.dev catalog if the last one is over a day old. Call it a little after the start and every few hours, and use the catalog that it returns. We've seen it work with the real models.dev.

Codex, Claude Code and Antigravity are programs that we start:

- `blood/agent_program` starts one without our keys in its environment, talks to it, offers it Cowork's tools, and keeps the provider's key in a small server of ours.
- `blood/agent_runtimes` downloads or finds the program and gives it a home of its own. The caller keeps one `KnownVersions`, and starts a new one when the user asks to look for updates.
- `providers.Programs.ready` does that for a provider and gives the `Programs` that `step` takes. A download can take long, so call it before `step`.
- Each of these programs runs a whole turn as one step. Set `RequestPolicy.step_timeout_ms` to `.None` for them, as Rust does, or a long turn ends after 5 minutes.
- They run Cowork's tools and ask for permission through `agent_program.HostTools`. Provide `agent_program.NoHostTools` where there are none.
- `harness/src/native_approval.blood` answers their permission requests with the policy that Cowork's own tools have. Where the policy restricts commands, Claude Code gets Cowork's `bash` in place of its own.
- Antigravity is ported. We ran a step with the real `agy` 1.6.3 against a made-up Gemini server: it used one of Cowork's tools, asked for permission, and went on with the session in the next step.
- `agy` on its own writes files in the project without asking, and a project's settings can switch off more of its questions. So we give it a hook that makes it ask before every tool, also in its subagents. We saw the real `agy` stop for a command and for a file. Reading inside the project gets a yes without asking the user. On Windows nobody has run the hook yet.
- `agy` runs unmodified, and Cowork only talks to it over the Agent Client Protocol. We read [Google's terms](https://antigravity.google/terms/) on 2026-12-25, and these rules come from them:
  - Without an API key, `agy` uses the sign-in that the user made in Antigravity itself. We never read, copy or pass on its tokens, and only ask `agy models` whether somebody is signed in.
  - That sign-in isn't used for calls without tools, such as chat titles or a summary of a long chat.
  - Each permission is for one call. We never pass `--dangerously-skip-permissions`.
  - We don't pass `--disable-telemetry` with the user's own sign-in. The user's setting in Antigravity counts.
  - Cowork's instructions go into `_meta.antigravity.systemPrompt.append` if `agy` says that it takes them. The session then goes on after they or the tools have changed. If a session is gone, the new one gets the earlier conversation as text. The terms don't mention that.
- When somebody can answer, `agy` asks its questions with a form (`elicitation/create`), and the user gets Cowork's own question card. Nobody has tried the form or the instructions with the real `agy` yet.
- A project can bring its own hooks, MCP servers and plugins for `agy`, which start as soon as the session does and without asking. We found no way to switch them off. So a step asks through `HostTools.approves` before it starts `agy` in such a project. A caller that has already asked sets `trusts_project`.
- `agy` writes an error from Google's API as if it were the answer. The step ends with an error instead.
- Pictures, PDFs and other attachments go to Antigravity and Claude Code as far as each takes them. For the rest the model gets a note, so it can say that it didn't see the file.
- The Claude SDK is ported. We ran steps with the real Claude Code 2.1.330 against a made-up Anthropic server: it used one of Cowork's tools, was refused another, reported a wrong key, got over a broken answer, and went on with the session in the next step.
- When Claude has questions for the user, `HostTools.ask_user` gets `claude/can_use_tool` with Claude Code's request. It has to return `{"answers": {"<question>": "<answer>"}}`.
- Without an API key, Claude Code uses the user's own profile: `~/.claude`, or `CLAUDE_CONFIG_DIR` in our own environment. We never look into it, and hooks and servers from its settings stay off. Claude Code keeps the sessions of Cowork's turns there. If nobody has signed in, the step's error says how. Nobody has tried it with a real sign-in yet. With an API key, it gets a profile of Cowork's.
- For the Claude SDK, only pass a key that the user saved for it. `ANTHROPIC_API_KEY` in our environment would be billed in place of the subscription, and `CLAUDE_CODE_OAUTH_TOKEN` ends the step with an error.
- Cowork runs the Claude Code that the user installed if it's at least the release that Cowork would download.
- Codex is ported. We ran turns with the real Codex 0.180.0 and a made-up model: an answer, one of Cowork's tools, a message during the turn, stopping, and going on with the thread. Nobody has tried it with a real login yet.
- Codex's app server stays for the next turn. Provide `providers.KeptCodexServers` once and `providers.ChatCodex` for each turn, and call `CodexPool.end_all()` when the login or the settings change. `agent_program.RunningTurn` gives Codex what the user says during a turn.
- Codex can only read until the caller puts the user's rights into `programs.codex.setup.rights`.
- On macOS, Claude Code 2.1.330 and Antigravity 1.6.3 were really downloaded, checked, installed and asked for their version. On Windows and Linux this only compiles.
- Grok Build (`grok-build`) exists only in Blood. `blood/grok_build` calls its Node.js SDK, `@cursor/sdk`, through a small embedded bridge, `bridge.mjs`, that turns newline-delimited JSON-RPC on standard input and output into SDK calls. The official `cursor-sdk-bridge` binary has no browser sign-in and no way to keep the SDK off the local disk. Blood decides everything else. `agent_runtimes` downloads the pinned release 1.7.0 and its dependencies from npm, checks each SHA-512, and runs it with Node.js 22.13 or newer from Cowork's runtime or this computer. The server downloads it when the user first signs in or needs it. Behind `HTTPS_PROXY` or `ALL_PROXY`, the SDK uses HTTP/1.1 through that proxy, which takes Node.js 22.21 or 24.5 or newer. Other kinds of proxy, such as SOCKS, are refused.
- `providers.GrokLogin` uses the SDK's browser sign-in with `store: null`. Only sign-in pages on Grok Build's own hosts are accepted. The key it returns goes into `auth/connections.json` as an `oauth` connection, next to the account's email and the key's expiry. The server waits for the user in the background, so the key is saved even if the client stops asking, and an unfinished sign-in expires by itself. A key that the user pastes works too. `CURSOR_API_KEY` in our environment is ignored. Signing out deletes the key and the SDK's state in `auth/grok-build`. The SDK can't revoke a key, so the user does that at <https://grok.com/dashboard/api-keys>.
- A Grok Build turn runs a local agent. Cowork asks Grok Build's servers to leave out the SDK's built-in tools, loads none of its settings, hooks or MCP servers, and gives it an empty file system. Cowork's tools reach it as custom tools, so Cowork's approvals and sandbox apply to them. The next turn resumes the same agent, also after rate limits, outages and turns that never reached it. If that agent is gone, the history changed or Grok Build refused the turn itself, a new one gets the earlier conversation as text with its last eight pictures. Each chat has its own folder for the SDK's state and transcripts, which goes away when the chat is deleted.
- Where the SDK marks a Max Mode or Fast variant of a model as the default, Cowork picks the closest variant without them. If the list of models can't be fetched, a turn uses the last one for the same key. Closing the bridge's input cancels the run. Messages during a turn wait for the next step, and Grok Build isn't used for titles, memory or skill improvement.
- Tests run Grok Build against a scripted bridge and against the real bridge with a stand-in SDK. Nobody has finished a sign-in or a turn with a real account yet.

With OpenAI, a step sends only what is new since the last answer, as in Rust. If the server doesn't have that answer, the step sends the whole conversation.

What we've seen work for real:

- Whole turns with a tool call against a local `llama-server`, in all three formats. With Chat Completions and Anthropic's format we also saw the second request go over the connection of the first.
- An answer of 5,600 pieces over 42 seconds, from the same server.
- Over HTTPS, only errors: from OpenAI, Anthropic, Google, Together, Fireworks, NVIDIA and OpenCode Zen, for requests with a wrong key or none.
- With Bedrock, only a refused request with a made-up key. No AWS login has been tried for real.

**No provider has completed a turn with its own service yet**, because that needs a key for each. So going on from an answer that OpenAI kept has only run against our own test server: `llama-server` keeps none.

Known gaps in `model_http`:

- On this Mac the OpenSSL tests used a private issuer and loopback sockets. Schannel tests used scripted responses. Both targets emitted IR here. Native Linux and Windows runtime coverage is still required.
- Looking up a host name can't be cancelled, except by Apple's TLS.
- Nobody has run the keepalive settings on Windows or Linux. They compile, and the tests check them on macOS.

Signing in:

- `blood/sign_in` knows the ways to sign in to each provider, checks what the user typed, masks what is saved and words every provider's status. `providers` does the rest.
- `providers.read_logins` asks the user's own Codex, Claude Code and Antigravity whether somebody is signed in, all at once and for at most 8 seconds. It never reads their token files. Keep one `KnownLogins` behind a lock for the whole program.
- Signing in to ChatGPT and out again only changes Cowork's own Codex folder, `~/.cowork/auth/codex-cli`. If nobody signed in there, a turn uses the user's own Codex, without their MCP servers, hooks, plugins and notification program.
- `PkceOAuthManager` from `oauth.rs` isn't ported. It only runs with hidden `COWORK_OAUTH_…` variables, and no provider needs it.
- The local server does the same. It asks the installed Claude Code and Codex with the user's own `HOME`, and remembers what they said for the lists of models. The user's own Codex only counts with a ChatGPT account, and a turn doesn't start if it uses an API key.
- After disconnecting Codex, a user who is signed in to their own Codex still shows as connected through that.
- With empty homes, the real Codex 0.180.0, Claude Code 2.1.357 and Antigravity 1.6.3 all said that nobody is signed in, and Codex gave its real login page. Nobody has finished a login yet.

Finding models:

- `blood/model_catalog` reads the lists of models that providers have and builds the catalog that the user sees. `providers.read_models` asks all of them side by side and keeps their lists in `cache/models`, which Rust uses too. If a provider fails, its last list is shown.
- `providers.saved_models` builds the catalog without asking anyone. Call it after changes to custom models, to which models are on, or to preferences.
- Claude Code says which models the user's account has in its answer to `initialize`, before any question. Only the user's own sign-in is asked, never with a key. Without telemetry it lists just the newest models, so for this question alone we leave that to the user's own `DISABLE_TELEMETRY`. The token of a Claude subscription is refused before anything is sent.
- LM Studio's lists are only read. That loads no model.
- With `--allow-downloads`, the server asks Claude Code, Codex and Antigravity for their models after each start and every four hours, and sends everyone the new catalog as a `provider_catalog` in `cowork/control/event`. We've seen it work with real accounts of all three.
- The tests for the lists of Claude Code, Codex and Antigravity don't run on Windows.

What the server (step 8) calls for each request:

| Request | Call |
|---|---|
| `authMethods/read` | `sign_in.all_methods` |
| `status/refresh` | `read_logins`, `AwsLogin.use_saved`, `find_bedrock_login`, then `provider_statuses`. `KnownLogins.recent` answers without waiting |
| `auth/authorize` | `CodexLogin.start`, then `event`. Keep the login, and close it before another one starts |
| `auth/callback` | `CodexLogin.finish_in_browser` |
| `setApiKey`, `setConfig`, `copyApiKey` | `save_api_key`, `save_credentials`, `copy_api_key` |
| `auth/logout` | `disconnect`, and log its `left_over` |
| `catalog/read` | `programs_to_ask`, and make those ready that are installed. Then `read_models` with `Logins.connected()` as `own_logins`, and `model_catalog.prefer_model` for the workspace's model. Set the event's `session_id` |
| After `catalog/read`, in the background | `google_models_to_probe`, then `probe_google_models`. If that is true, send everyone the catalog of `saved_models`. Don't ask about a model twice at a time |
| A step | `request.notes = from.notes(…)` before it and `from.keep_notes(…)` after it. Before one with Bedrock also `AwsLogin.use_saved` |

Keep one `AwsLogin` for the whole program. `from` is a `providers.ModelSources`.

After a login or logout, call `CodexPool.end_all()`, then `read_logins` with `since` set to now.

Claude Code has completed two live turns with the user's own sign-in, one of them with a tool that it had to search for. Still to do: a live turn with each of the others.

Done when recorded streams from every provider produce the same events in both versions, and each provider has completed a live turn.

### 7. Sandbox, environment, MCP, Office and tools

The sandbox is what stops a model's shell command from writing where it shouldn't, so it gets its own security review. On Windows the Rust app uses Microsoft's `mxc-sdk`, a Rust crate. Blood calls the part of Windows below it directly, so it needs no Rust program.

`cowork-office` reads, edits, draws and writes Word, Excel and PowerPoint files. It's the biggest crate we have, and more than half of it (146,000 lines) is spreadsheets. `cowork-tools`, `cowork-harness`, `cowork-server` and the desktop's editors all use it. Port it format by format, each with the same sample files in both versions, and start with what the tools need. The formats are the user's own documents, so what we don't understand in a file has to survive an edit. Blood also opens OpenDocument presentations (`.odp`) and files with a password, which Rust doesn't. The packages, the rules and the order are in [blood-office.md](blood-office.md).

The sandbox is ported, in `blood/sandbox_core` and `blood/sandbox`:

- The server calls `sandbox.guard_server` at the very start, right after its snapshot of the environment. Otherwise any command can read the keys that the server was started with, also in Rust.
- Save the real path of a workspace when the user opens it, and pass that. If a link is on the way later, nothing is writable.
- Give each request the chat's id, and call `sandbox.end_commands` when the chat closes or its commands may do less than before.
- Wherever Cowork itself runs Git in a workspace, pass `-c safe.bareRepository=explicit -c core.fsmonitor=false`. A command can't change a `.git`, but it can move in a folder that has one.
- The server provides one `sandbox.KeptSandboxState` for as long as it runs. For each turn, make a `sandbox.Scope` and keep the `policy()` that it gives, so that a command can't change what the next one may do. `sandbox.run` runs a command, and `sandbox.check` says before that if the user has to be asked.
- Pass `sandbox.credential_paths` as what to hide, and add any other place where Cowork keeps keys.
- Trying to break out of the Rust sandbox showed ways that work on macOS: a command can replace the workspace or the output folder with a link, and the next command writes to wherever that points. It can also reach every Unix socket on the Mac, such as Docker's, and some passwords in the keychain. Blood blocks all of these, and `live_tests.blood` tries them. The Rust version still has them. A separate security review found more, in both versions. `review_tests.blood` has those that are fixed, and `lib.blood` lists what is left.
- So `git push` over HTTPS and `gh` can't use a login from the keychain in the sandbox. They need a run that the user approved.
- Nobody has run it on Linux yet. CI will, and fails there if `bwrap` is missing.
- Windows 11 has a sandbox of its own since 24H2 (`processmodel.dll`), and `sandbox/src/c/windows.c` starts commands in it. Older Windows has none, so there commands need approval, or are refused. The unit tests can't run in it: the program `sandbox_live` tries it for real, and CI runs that on a Windows 11 machine. `windows-latest` is a Windows Server that lacks it.

The managed runtime is ported, in `blood/runtime_core` and `blood/runtimes`:

- Provide a `runtimes.ProgressOutput` and call `runtimes.ready` before the first command. Print each `Progress.line()` to stdout, where the desktop app reads it. Log `Ready.warning`, and keep the `Ready` as long as anything may use the runtime. While it's kept, no other process removes that version.
- If `ready` fails with `.Disabled` or `.NetworkDisabled`, go on without a runtime. Its variables, such as `COWORK_RUNTIME_DIR`, are the same as in Rust and are listed there.
- For a command, build a `runtime_core.ShellEnv`, make a `runtimes.Shell` with it, give that to `sandbox.run`, and close the shell. `runtimes/src/lib.blood` shows how.
- `runtimes.make_python` makes a Python environment for one use, and the caller removes it. Put it in `ShellEnv.python`. It installs only packages that are already built, because building one runs its code without a sandbox. Commands can use the environment, but not install more into it.
- Rust and Blood use the same folders, locks and `current.json`, so either can use what the other installed.
- The signatures and hashes are Blood's own code, which nobody has audited. Have that done before users get their runtimes this way.
- Blood can't make links on Windows yet, so a runtime with links can't be installed there.

The MCP client is ported, in `blood/mcp_core` (the rules), `blood/mcp_files` (config, credentials, plugins) and `blood/mcp` (connections). What each does differently from Rust is at the top of its `lib.blood`.

- The server provides one `mcp.KeptServers` for as long as it runs. It holds the connections, and ends them with their programs when it closes. Call `mcp.close_session` when a session ends.
- Each session provides its own `mcp.Host`. A server's questions, its progress and the approval of its skills come in there, from several tasks at once. Show which server asks, and show the whole address before you open a page for it.
- For each turn, `mcp.load_tools` connects to the servers and returns the tools, the errors for the user and the notes for the log. Keep the `NamedTool`s and give one to `mcp.call_tool`. Whether a call needs approval depends on `NamedTool.tool.annotations`, which are only the server's word. Give `code_mode` the `qualified` name, description and schema.
- To cancel a call, cancel its scope. The server hears of it, and a task that it runs is ended.
- Set `Setup.trusts_workspace` only from the user's own config. A server in the project's `.cowork` is a program that whoever wrote the project chose. It runs without a sandbox, and the model's commands can change it if its code is in the project.
- A server that isn't the project's starts in `~/.cowork/cache/mcp`, not in the workspace. One that needs the workspace gets it from `roots/list`, or has `"cwd": "."` in its config.
- `mcp_files` answers the settings page, from `servers_event` to `set_api_key`. The server's `freshen_mcp` runs after each request that changes servers. It calls `mcp.forget_server`, so that a server that was changed, switched off or removed ends at once, and `mcp.end_unwanted` after a change of plugins. `mcp.retry_server` lets the next turn try a server that failed. Otherwise the pause between tries grows from 30 seconds to 30 minutes, because a turn waits for each try. A chat keeps its connections between messages, a subagent's turn doesn't.
- To sign in, call `mcp.SignIn.start`, open its `page()` with `providers.open_in_browser`, send `event(…)` with what that returned, and wait in `finish`. The task that started it has to do all of this. If the browser can't reach us, `mcp.finish_pasted` takes what the user pastes, also after a restart.
- `McpServersEvent` in `blood/protocol` has no icons and no state of the login, which Rust's own snapshot has. `mcp.known_icons` has the icons of the servers that are connected.
- It works with real servers on macOS: Claude Code's (`claude mcp serve`), and the examples of the official TypeScript SDK 1.32.3 over HTTP and SSE, with a login in the browser, a question to the user and a task. Not tried: a real server of the 2026-07-28 generation, a login from a real provider, and `npx` on Windows.

Done when the sandbox tests pass on macOS and Linux, the tool tests give the same output, and Office files come out of an edit the same in both versions.

### 7c. The tools

The packages for `cowork-tools` build in this order. A turn has one catalog and one policy. The same checks apply to a direct call, a call from a program, a call from an MCP client and a call from a provider's own code.

| Package | What moves here |
| --- | --- |
| `tool_core` | Arguments and schemas, the turn's policy, approvals, cancellation, answers and media |
| `tool_files` | Who may read or change a path, checked opens and changes, file versions, locks and long results in the scratchpad |
| `pdf_tools` | PDF text, pictures, search, changes and export. Rust uses Darkline |
| `office_tools`, `macro_tools` | Word documents, workbooks, macros, slides and PDF from Office. Use the built-in editors. Only the user can grant an exception for a protected file |
| `file_tools` | Text and image reads, text encodings, document text, write, edit, glob and grep |
| `shell_tools` | Bash, with the runtime prepared by `runtimes` and the turn's policy from `sandbox` |
| `web_tools` | Reading pages, downloads and web search |
| `mcp_tools` | MCP server tools, their names, permissions and answers. Keep the connections from step 7a |
| `program_tools` | `codeMode`, `codeModeWait`, `toolSearch`, `toolCall` and the bridge from `js_vm` to the catalog |
| `interactive_tools`, `html_tools` | Questions, todos, skills, HTML artifacts and previews. Use `visualization` to check drawings |
| `agent_tools`, `workflow_tools` | Threads, agents, Git worktrees, saved workflows, calls from programs and the replay journal |
| `memory_tools` | Memories and past conversations with the permissions of the current workspace, using `storage` |
| `tool_catalog` | Session and role filters, names, parallel read scheduling and the instructions and settings for the step's actual tool plan |
| `tools` | Combine definitions, perform the checks and route direct and nested calls through the same registry |

The 61 built-in entries include separate thread operations and both memory configurations. Each session sees only the ones it may call. The plan adds its own helpers. There is no durable Task mode. See the Rust comparisons in [the Blood README](../blood/README.md#compare-the-tools-with-rust) and the decisions at the top of each package's main module. These are package tests. No model account, live browser or desktop session is needed to run them.

#### What the harness supplies

1. Start with `tool_core.Context` from trusted paths, the profile's limits, the workspace sandbox, the role and the current session. Supply the environment prepared by `runtimes`. The host owns any provider and tool API credentials. Keep model arguments separate. It also supplies the read/write roots, file versions, output directory, skills and memory settings. Pass `Features` for the services this turn can reach.
2. Provide `tools.Effects`. Use the sandbox state for this turn and the shared MCP servers from 7a. Keep the setup with the workspace and the user's trust decision. Close the session's connections at shutdown. Supply approvals, events, interruption and questions through `tool_core.Host`. Send artifacts and previews through `html_tools`. A search session gets only the user's configured search keys. Attach `mcp_tools.Session` to this turn's confirmations, model and cost tracker.
3. Call `tools.with_turn` once for the lifetime of the tools. The turn exposes the model's offer, the description for settings, connected servers and notes. Treat server instructions and file contents as untrusted. Use `Turn.attach` once on each fresh request. It supplies a single tools section and filters the provider's own MCP options. Rebuild the plan after a refusal or change of model or policy. See [tool calling](blood-tool-calling.md).
4. Supply unique call IDs and bounded parsed inputs. Pass ordinary calls to `Turn.replies` in request order. Use `Turn.provider_call` only for nested calls the provider identified outside the model's arguments. Forward invocation events and the status of every reply. Honor a stopped turn, including a dismissed question from a program. `Turn.activated`, `pending` and `cancel` belong to that same turn. Returning joins the worker, including a program with an uncollected result.
5. Install `office_tools.Access` at the user interface. Ask privately for each password or restricted operation, specific to the source the user saw. Keep passwords out of arguments, events, VM state and model replies. A save or export can need a second decision. See [the Office caller's responsibilities](blood-office.md). Keep `NoAccess` when nobody can answer.
6. Step 8 owns delivery of thread commands and agent events, resolution of the actual workspace and Git roots, children and their cancellation, routing, budget and charging through `agent_tools` and `workflow_tools.Control`. Omit unavailable definitions. Use the memory store and the filtered skill index of the same session when building prompts and saving history. Client event delivery, the inference loop and persistence are still harness work. Settings and the native preview window are app work.

### 8. Harness and server

**8a. Local development server.** [Build and test it](../blood/README.md#try-the-local-server). The desktop and mobile builds still start Rust.

- `server` owns the loopback socket, browser token, HTTP and WebSocket framing, initialization and per-client notification preferences. Turns run apart from the connection that starts them. HTTP clients have a sticky client id and can do all but answer questions and wait for subagents.
- `harness` owns the workspace and the session store. It can start, list, read, resume, rename, pin and archive threads. It reserves a text turn and its client message id in SQLite before calling a tool. Saving the conversation, projected items and final status uses that revision. A repeat can read the result after a restart. Reusing the id with different arguments fails. Step 8b handles claims left open by a crash.
- The first inference loop streams local Responses events and uses one `tools.with_turn` across the model steps. The development profile exposes workspace file tools and questions. A turn can disable tools even if the developer enabled writes at startup. The session store lives in a separate test home while we check compatibility.
- The development server limits a thread list page to 200 and returns the full count. Request subsequent pages with `offset`. The Rust default has no limit. Browser Origins, external binds and sidecars are disabled for this milestone. Model calls require an explicit numeric loopback endpoint. Unsupported requests return protocol faults.

**8b. Live decisions, interruption and restart.**

- The socket owner reads RPC requests, replies and control frames while a worker runs the model and tools. The worker sends tool requests to the initiating socket. Only a matching response on that socket resolves them. Normal file changes need an explicit affirmative decision for each call. A question can have several parts. The server refuses secret questions until there is a private client control.
- An initialized peer can send `turn/interrupt` with a thread id and an optional turn id. A stale, repeated or idle interrupt returns `interrupted: false`. The owner cancels the worker and any open question before saving the terminal state. Disconnect has the same effect. The initiating socket owns the pending request. Step 8c also sends turn events to subscribers.
- Each development home admits a single writer process. Before listening it closes interrupted Blood claims in the current workspace, retaining their ids and receipts. A retry reads the resulting turn. It never repeats a tool for recovery. A previous external effect can survive a crash. The server cannot undo that effect or reconstruct model output that never committed. A normal tool completion updates the same item in saved history as in the live event stream.
- Authenticated workspace HTTP calls support list, read, preview and create-directory. The development server accepts one workspace. The browser cannot use a path argument or an arbitrary parent component to select another root. See the [local server instructions](../blood/README.md#try-the-local-server) for the supported integration cases.

**8c. Reconnect, read history and configure a local session.**

- `storage` saves each turn claim and its start notice in one SQLite transaction. Completion and crash recovery save the final status and notice together. Streamed item changes and resolved decisions go into the per-thread journal before delivery. A retry uses the stored receipt and adds no duplicate notices.
- `harness` reads the thread, its projected feed, journal tail and replay health. `thread/hydrate` can project only the turns affected after a cursor. The snapshot comes from committed history. `thread/resume` accepts a cursor for replay. If the cursor is ahead of the tail, or the journal cannot supply a contiguous suffix, reload a snapshot. The development build bounds each replay at 16 MiB. For a thread from the earlier build with no journal, the stored turns are still readable.
- `harness/src/provider_problem.blood` turns a failed model request into what happened and what to do about it, followed by the provider's own words. Rust shows those words alone. A `log` item says why a request waits for its next try, and the desktop shows it beside the working dots.
- The desktop starts its server again after a lost connection, up to ten times with longer waits. A server that can't start prints one plain line on stderr, and `client` hands it to the user.
- `server` keeps an independent cursor per socket and thread. Starting or resuming a thread follows it. Unsubscribing and muting affect only that socket. A reconnect can receive a decision receipt even if the cursor has passed that event. A turn isn't tied to a socket: it goes on after a disconnect, and every client that follows the thread is offered its pending question. HTTP has no live subscriptions.
- `cowork/workspace/bootstrap`, `cowork/session/state/read`, the offline provider catalog, authentication methods and status routes work without a profile, SDK process or network probe. Session harness context, a loopback OpenAI model and `maxSteps` persist and affect subsequent runs. Changing them mid-turn fails. Credentials stay outside this server. The [development instructions](../blood/README.md#try-the-local-server) cover local verification.

**8d. Run the rest of the session on the same store.** The protocol already has the wire types. Keep the turn owner, the workspace and the client that answers a decision separate.

- The harness reserves all typed user inputs and client message ids once. The journal and the saved turn use the same prompt item. Replay shows it even after a crash. The model history holds accepted media. Uploads, mentions, references and saved prompts are limited to the owning workspace. A message sent during a turn brings the skills and plugins that it names to the model too, from the same catalog. What doesn't fit stays out, so that the turn goes on. The harness also manages usage limits, defaults, child roles, memory, exports, imports, local forks and agent profiles.
- The server creates a tool host and cost ledger for each job. All turns run in one bounded pool per listener, up to eight of them started by people, with workers kept free for subagents. A pending decision may also be answered by a client that has subscribed and received it. The first valid decision wins. A socket that disconnects cannot answer approvals for background work.
- `server/src/decisions.blood` lets file tools change the project without a question, as Rust does, and asks for everything else. Only the user's own `requireFileChangeApproval` makes it ask for project files too. If the settings can't be read, it asks. A root turn's file tools can name any place (`Context.asks_outside`), and the question is about the real path. Logins, `.git`, `.cowork`, child agents and read-only sessions stay refused. Reading outside is still refused, as in Rust.
- `server/src/extensions.blood` (`with_sandbox`) reads the user's `sandbox` settings for each turn, and `harness/src/access.blood` makes the policy from them. A `Home` that nobody gave settings has no network.
- A socket owns its subscriptions, Office edits, request ids and agent notices. The listener owns the workspace grants. Runtime, provider and MCP calls run outside the live turn registry lock. No project can enable a provider, choose an arbitrary address for a stored key, enable a runtime download or trust its own MCP servers.
- Authenticated control routes cover workspace files and Office, skills, plugins, marketplaces, MCP, sign-in, provider settings and additional workspaces named by the launcher. A second workspace has its own loopback listener and browser token. Cold startup claims the development home once, recovers orphaned jobs and reopens the journal.
- `server/src/downloads.blood` gets the managed runtime, the agent programs and newer facts about models, if the launcher passes `--allow-downloads`. Prices of sampling by MCP servers and the workflow's check of model names still go by the bundled catalog.
- `html_preview` draws a page with WebKit in a process of its own, on macOS only. The page has no network at all, also for public hosts. `server/src/unlock.blood` asks for the password of an Office file, once per file and turn. The password goes to no phone, journal, transcript or model. Going past an author's restrictions needs an approval each time.
- Keep the deprecated Task routes out of this milestone. Use the Rust tests and real clients for all other routes. A branch in a dispatcher is not evidence that the client can use it. Track mobile and native distribution separately until the release tests below pass.

[Workspace history](../blood/desktop/README.md#chats-backups-and-usage) is off by default. A chat preference takes precedence over the project setting. Only the owner of an active root turn may save the initial tree before execution. A completed turn can advance that history only after its revision is durable. Desktop, terminal and phone share this rule. A restore must wait for an idle project. If the project is busy or the capture cannot safely finish, it leaves the turn outcome alone.

Blood keeps changes from consecutive turns even within 30 seconds. Rust throttles automatic checkpoints for that interval. Blood also skips identical automatic images, rejects protected trees as a whole and leaves manual history available. Explicit manual checkpoints remain distinct even when they share the same snapshot.

The launcher can [grant memory](../blood/README.md#process-permissions) in review or automatic mode. A session patch cannot loosen that choice. An OpenAI Responses or Anthropic Messages model with document or vision input can receive a PDF directly. Rust currently reserves PDF blocks for Google. Attachments can reach a compatible model even on a turn without tools. Messages sent during a turn can carry 6 MiB of media in all, and less when the turn has little room left. Further files go along as their path, so that they do not end the turn.

Tool retry is opt-in on each connection. Blood resolves the requested failed items against the saved thread. A retry starts a new turn and must pass current policy and approvals. A successful replacement or an interrupted call with an unknown outcome closes that chain. Clients without `toolRetryLineage` receive ordinary tool events and no synthetic retry prompt. As in Rust, the desktop's retry of a failed turn targets all failed steps since the last message, and otherwise resends that message with its attachments and references, which it reads from the annotations of the saved item. It also keeps commands and the choice to go without tools. Beyond Rust, a bar above the composer continues or restarts a turn that was interrupted or failed without an error item.

**8e. Mobile and native clients.** The desktop and phone use the same initialized thread peer. The Rust desktop serializes some absent query and creation options as JSON null. The server accepts that representation on those calls. Partial settings updates, approval decisions, tool arguments and required values retain their own schema rules.

- `mobile_pair` owns single-use tickets, trusted devices, revocation and the mobile grant checks. Only the local supervisor receives the administration token. Adding a grant preserves the initialized phone session. Reducing access drops unread events and cancels outstanding work for that device.
- `mobile_tls` owns the certificate, pins and the optional listener. `server` routes authenticated calls through the same harness as the WebSocket transport. It bounds the per-device event queues and joins the listener on shutdown.
- A phone that opens a chat while the agent works gets the text and tool steps so far with it. If it missed more than its queue takes, it reads the chat again instead of a replay. Removing a phone also ends what it started before it last lost its connection. A phone is only offered the project of the server it is on. The listener speaks TLS 1.3 only, so Android 7 to 9 can't connect.
- Run [the pairing fixture](../blood/README.md#pair-a-phone) against both binaries and the [desktop and phone clients](../blood/interop/clients/README.md) against the Blood listener before trying a real phone. It uses the mobile wire protocol over loopback. It does not exercise a physical device or a release update.

**8f. Public phone pairing by explicit request.** The [relay client](../blood/mobile_relay/README.md) owns one phone listener, the registration and the multiplexed session. The supervisor must grant the service, tunnel name and expected hostname. A public certificate must bind the in-memory key to that name. A successful attach publishes one phone destination on port 443. Disconnect, timeout and shutdown stop forwarding and close the active phone streams.

The [offline rehearsal](../blood/mobile_relay_fixture/README.md) signs a fresh public request with a temporary issuer and exercises the pinned phone through the attached relay on loopback. It covers pairing, grants, revocation, shutdown and cleanup. Live registration still requires the owner's permission. It has not been exercised in this port.

This is where Blood takes over. We build a complete Blood `cowork-server` from the packages in steps 2 to 7 and swap the whole program.

We already have tests for this. `COWORK_TEST_SERVER_BINARY` points our TypeScript integration tests at any server binary, so the same tests can run against both.

Done when those tests pass on the Blood server, the Rust desktop app and the mobile app both work with it, and it has run as an opt-in for at least one release. Then it becomes the default, with the Rust server kept as a fallback for one more release.

Before changing the default, verify the native TLS clients on each shipping system with a local test issuer, including the proxy and connection reuse cases. IR compilation alone cannot link a platform library or check a trust store.

### 9. CLI and release tools

Build [the terminal and release commands](../blood/README.md#try-the-blood-cli). The desktop, the interactive CLI and the one-shot path use the same client.

- `client` launches a sibling server or attaches to an explicit loopback address. It owns the handshake, messages, local HTTP access and shutdown. A project cannot pick a program by putting one on the working path. Queues are bounded by count and total bytes.
- `cli` maintains the current chat and editable terminal input, prints streaming output and replies to questions and decisions. It escapes model output and keeps secret replies out of command history. The CLI uses the WebSocket protocol even when it starts the server.
- `release` assembles archives, platform fragments and signed update metadata. `updater` verifies that metadata and the selected target before processing an update. Verification uses a caller-supplied public key. The development build has no signing material. Test fixtures used disposable keys and Rust and Blood checked each other's files. No builds were uploaded or published.
- `delivery` builds a new local app directory and tests installation and rollback against a temporary development feed. On macOS, the GUI and server share `Contents/MacOS`. The CLI lives in `Contents/Helpers` to keep its name distinct on a case-insensitive volume. This has run on Apple silicon. The Linux package brings `libwgpu_native.so` along. Windows still needs a real install. This flow never replaces a shipping program.
- `bring_over` copies the chats, settings and saved keys of the Rust app into the home of the Blood app when the user asks for it. The server does it with `--bring-from` and `--bring-chats` before it serves. It never writes into the other home, apart from the shared write lock.

For a [local Mac preview](../blood/delivery/README.md#run-a-local-mac-preview), use `--seal-macos`. The linker signs the executable before any app resources exist. Blood seals the completed bundle with an ad hoc identity before packing and hashing. It checks the installed copy with `codesign --verify --deep --strict` before rolling back. This flow needs no developer certificate. Distribution still requires a publisher's signature, notarization and a real opt-in release.

### 10. Desktop

This is as big as `cowork-office`, and each is more than a quarter of the codebase. It only talks to the server through the protocol, so it doesn't have to wait for the server. Start it once step 2 gives us the protocol types, and run it against the Rust server until step 8.

**10a. Native development preview.** Launch the Blood desktop from the [build instructions](../blood/desktop/README.md#build-and-launch). It uses `client` to start a private workspace server. [Guided setup](../blood/desktop/README.md#first-launch) opens over New chat. Pick a workspace, connect a provider, review workspace defaults and choose an editable starter or blank chat. You can skip this guide before any server starts. The desktop can enable a chosen provider for the current window after confirmation. Desktop preferences do not store launch grants. The terminal reads its grants at launch. The desktop can request mobile access for one connection. It drops the invitation on disconnect, timeout or navigation.

- The offscreen runner shares the active event handlers and views. Run its window check, scene suite and performance cases inside an empty home. [Run the desktop check](../blood/interop/clients/README.md) against each sidecar. The reverse test links the Rust desktop client and loads the phone app's stores against the Blood binary.
- Every active Rust screen has a Blood version, and we compared their pictures in dark, light and narrow windows. The top of `blood/desktop/src/lib.blood` lists the differences.
- A shipping test still has to cover window management, accessible input, actual provider sessions, a signed update and rollback, and a release with the preview available to users. Continue shipping Rust during that trial.

The sidebar and search can page through saved conversations. The composer sends selected project files through the authenticated sidecar and preserves pending attachments for a retry. Messages that steer a running turn carry attachments, mentions and references too. As in Rust, `@` offers skills and plugins anywhere in the message, and a click on a mention in a sent message shows its details. Word, PowerPoint and Excel have a native page view of the current edits alongside the document editors. [Desktop checks and limits](../blood/desktop/README.md#scope-of-the-preview) describe the remaining platform and format tests.

The [speed comparison](../blood/desktop/README.md#compare-the-ui-with-the-reference) plays all 18 `ui_perf` cases in both programs. By CPU time, Blood is at least as fast in 17 of them. In the other, a quiet chat while another one works, it needs 0.09 ms instead of 0.01 ms for a frame.

The [project sidebar](../blood/desktop/README.md#chats-projects-and-files) remembers recent folders. Each folder has its own chat list. A launch reopens the last chat, as in Rust, together with the tabs, files and unfolded folders of the right column. Project Files can stay beside the chat in a wide window, and files dropped there are copied into the folder below the pointer. A quick chat runs in its own private folder, which stays off the recent projects list. Picking a project folder or requesting a quick chat starts the worker. An old chat keeps its own model, separate from any model chosen for new chats. Project defaults update the sidecar's workspace settings. The budget page limits its totals to recently opened root chats and preserves unknown costs.

The desktop uses the [server's backup, chat import and usage APIs](../blood/desktop/README.md#chats-backups-and-usage). Backup operations and import previews belong to one project. The client asks for confirmation before a restore, deletion or import. A changed selection or connection invalidates the review. Native transport tests work in disposable homes. They create checkpoints and inspect changes. Restore and deletion are exercised with synthetic replies.

The desktop work is organized in this order:

1. A window, the protocol client and starting the server.
2. The sidebar and a chat you can read, with streaming Markdown in a virtual list.
3. The composer, approvals and attachments. From here we can use it ourselves.
4. Settings, onboarding and provider sign-in.
5. File previews, and the Office viewers and editors, on top of the Office package from step 7.
6. Generated UI and visualizations, using the compiler from step 3.
7. Updater, crash reports and packaging.

Blood's `ui` has text editing, accessibility, virtual lists and GPU rendering. In 0.0.19 these pieces are missing or partial:

- Linux has no file dialogs or notifications in `ui.desktop`; it is a stub there. The Blood desktop
  opens zenity, kdialog or yad instead, and `notify-send` for alerts.
- We found no spell checking on any platform. `ui` also has no system tray, no menu bar of its own on macOS, no file drops and no window position. `blood/native_shell` adds those.
- `ui` doesn't build on Linux when added with `blood pkg add`, because Blood blocks inline assembly in fetched packages. Copying the package into our workspace works.

We build these ourselves or send them upstream.

Use the Rust app's `--scene` snapshots as the starting point for each screen, and improve the ones that need it.

Done when every screen in the Rust app has a Blood version, it's at least as fast on the `ui_perf` cases, and it has shipped as an opt-in for one release.

## What replaces what

| Today | In Blood |
| --- | --- |
| psychoscript (Rust) | psychoscript (Blood) |
| oxc | Psychoscript's type stripper plus our own JSX and workflow compiler |
| AWS SDK crates | Our own |
| serde, schemars | Our own `wire` package, which derives the JSON code, the checks and the schema from one type |
| reqwest, axum, tokio-tungstenite | Blood's `http` |
| rustls, aws-lc-rs | System TLS with Network.framework on macOS, Schannel on Windows and OpenSSL on Linux |
| rusqlite | Blood's `bsqlite` |
| Rune | Blood's `ui`, plus the missing pieces listed in step 10 |
| serde-saphyr, zip, quick-xml, regex, notify | Blood's `yaml`, `zip`, `xml`, `regex` and `watch` |
| resvg | Blood's `svg`, with the desktop app |
| mxc-sdk | Windows' own `processmodel.dll`, called from C |

Names in the right column exist in Blood 0.0.19. We haven't tested most of them against our own inputs, and each step has to.

## Pull requests that affect this

- [mweinbach/agent-coworker#409](https://github.com/mweinbach/agent-coworker/pull/409) moves HTML visualizations to a web view. Its branch predates the current generated UI compiler, so merge or close it before step 3 touches `cowork-visualization`.
- [mweinbach/agent-coworker#412](https://github.com/mweinbach/agent-coworker/pull/412) merged and added about 312,000 lines, including native Office editors. The sizes above count it: the formats in step 7 and the editors in step 10.

## When to pause

Stop adding new Blood code and sort it out if any of these happen:

- A Blood upgrade takes more than a week to absorb, or two in a row do.
- We hit a compiler bug that produces wrong code without an error, and it isn't fixed upstream in the next release.
- The Blood build loses or damages a user's data.
