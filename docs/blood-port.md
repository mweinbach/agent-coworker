# Porting Cowork from Rust to Blood

This is the order we'll move Cowork from Rust to [Blood](https://github.com/anomalyco/blood). The Blood code lives in `blood/`, next to `crates/`. We're porting all of it, desktop app included. It's a rewrite, so we improve things as we go. Rust keeps shipping until the Blood version is ready to replace it.

It's a big bet. `crates/` holds about 658,000 lines of Rust including tests, and Blood is a pre-alpha language at 0.0.19 with no compatibility promise before 1.0. So each step below ends in something we can check.

## Rules

- Make it better as we go. If we find a bug, a simpler design or a faster way while porting something, do it in the Blood version. Don't copy the Rust code line by line, and don't save the idea for later.
- Rust is still the reference for what Cowork does. If the two behave differently, it should be because we chose to. Say what changed and why in the pull request, and update the tests to match.
- If an improvement fixes a bug that users have today, fix it in Rust too when that's cheap.
- Don't call Blood from Rust. There's no shared library and no half-and-half build. Each piece is a normal Blood package with its own tests, and nothing ships from `blood/` until the Blood server or desktop app can run on its own.
- Port a crate only after the crates it depends on.
- Pin the Blood version. Upgrade it in its own PR, with no other changes.
- Take more care with improvements to file formats, the database schema and the WebSocket protocol, because the Rust apps and the mobile app use them too. Until we retire Rust, a user must be able to go back to the Rust build without losing data.
- Don't port durable Task mode. It's deprecated.
- macOS arm64 and Linux come first. Windows comes later, but write for it now: no POSIX-only calls in shared code, and put anything that differs by platform behind a Blood service. Rust keeps shipping on every platform the port hasn't reached.
- Delete a Rust crate only after its Blood replacement has shipped in a release.

To compare the two versions, we save inputs and outputs from the Rust tests as files and run the Blood tests on the same files. The Blood server and the desktop app talk over the WebSocket protocol, so either one can run against the Rust version of the other.

## The order

| Step | What moves | Rust lines today |
| --- | --- | --- |
| 1 | Nothing. Set up CI. Done | 0 |
| 2 | `cowork-protocol`. Under way | 7,900 |
| 3 | `cowork-js-vm`, and the compiler and runtime in `cowork-visualization`. This replaces oxc. Under way | 13,100 for both crates |
| 4 | AWS credentials and request signing | 1,700 |
| 5 | `cowork-config`, `cowork-storage`, `cowork-inference` | 44,400 |
| 6 | `cowork-providers` | 76,300 |
| 7 | `cowork-sandbox`, `cowork-env`, `cowork-mcp`, `cowork-tools` | 93,900 |
| 8 | `cowork-harness`, `cowork-server` | 192,800 |
| 9 | `cowork-cli`, `cowork-release` | 7,400 |
| 10 | `cowork-desktop`. Starts after step 2 and runs alongside the rest | 222,600 |

### 1. Set up CI

The `Blood` job in `.github/workflows/ci.yml` installs the pinned version and runs `blood check`, `blood lint` and `blood test` on macOS arm64, Linux x86-64 and Linux arm64.

On Linux x86-64 it also compiles for Windows with `blood build --emit ir --target x86_64-pc-windows-msvc`. That doesn't link or run anything, but it fails when code can't compile for Windows, so we find out the day we write it.

What we know about the platforms that come later:

- Windows x86-64 is experimental in Blood 0.x. Windows arm64 cross-compiles, but Blood's docs say it has never run on real hardware.
- Intel Macs are a cross-compile target only.
- Blood's x86-64 builds need AVX2, so CPUs older than Intel Haswell or AMD Zen won't run them. That includes Linux.

### 2. Protocol

`cowork-protocol` has no internal dependencies, and we already have a test for it. The Rust `cowork-protocol-manifest` program prints the full JSON Schema and method list, and our doc and test tools accept a replacement through `COWORK_PROTOCOL_MANIFEST_BINARY`.

**The Blood types are now the source of `ws_jsonrpc_schema.json`.** People used to edit that file by hand. Until we retire Rust, change the protocol in `blood/protocol/` and [regenerate the file](../blood/README.md#change-the-protocol). CI fails if the two don't match.

Done so far: the message types and methods, the schema export, the schema round-trip test (`protocol_schema/src/roundtrip_tests.blood`), the envelope, the `initialize` checks, the turn projector, the code that hides retries from older clients, `chart`, `office`, `file_change` and `spreadsheet_csv`.

Still to port from `cowork-protocol`: `code_mode`, `genui` and `html_render`. They are about generated UI and scripts, so port them with step 3.

The round-trip test builds valid samples for every non-`task/*` message shape in `ws_jsonrpc_schema.json`, decodes them with the Blood types, encodes them back, and fails on any change other than schema defaults (or optional `const` fields) being filled in.

Done when the generated schema describes the same protocol as the hand-edited one did, apart from changes we meant to make, `bun run docs:check` passes with it, and the modules above are ported. The method list for our doc tools keeps coming from Rust until Rust retires.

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

Done so far: `psychoscript` (`dev` branch, `0.10.3`, commit `02a95454`) is pinned unmodified as a git submodule at `blood/vendor/psychoscript`, with its `pkg/regex` and `pkg/verify` dependencies staged into `blood/pkg/` via `deps.sh` (`blood pkg add` rejects it directly because `package.blood` names bare workspace member `regex` while `workspace.blood` lives under `blood/`, and `Workspace.members` forbids `../`). The pure `blood/js_compile` package (`caps: []`) replaces oxc for both `crates/cowork-js-vm/src/transpile.rs` and `crates/cowork-visualization/src/compiler.rs`: a newline-preserving pre-pass lowers `enum` / `const enum`, class constructor parameter properties, and non-ambient `namespace` / `module` declarations (leaving decorators and `<T>value` casts rejected), lowers JSX/TSX to classic `__h` / `__Frag` calls, ports streaming GenUI repair, and delegates type stripping and JS syntax checks to `psychoscript`. Because `psychoscript` 0.10.3 implements `Reflect`, `js_compile` allows `Reflect` while still refusing private fields (`#name`), `static {}` blocks, `new.target`, callable `Symbol(...)`, `Proxy`, `new f()` on plain/arrow functions, and `using` / `await using`.

Still to port in step 3: `code_mode`, `genui` and `html_render` from `cowork-protocol`, plus the runtime portions of `cowork-js-vm` and `cowork-visualization`.

Done when the tests from both crates have Blood versions that pass, and a set of real workflow and UI scripts gives the same results in Blood and Rust.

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

Done when the Bedrock auth tests have Blood versions that pass. In step 6, each source also has to sign a real request at least once.

### 5. Config, storage and inference

`cowork-config` comes first because almost everything depends on it. `cowork-inference` is mostly pure code: stream parsing, partial JSON and pricing.

For storage we use `bsqlite`, Blood's own SQLite. We tried version 0.0.19 on Linux against a database that `cowork-storage` had just created, with all 29 schema versions applied:

- It read the database and its integrity check passed.
- It wrote a row, and the Rust code then reopened the file. SQLite's own integrity check passed too.
- It created our full schema, 31 tables and 65 indexes, in a new file.

One thing we use is missing. `bsqlite` has no `WITH RECURSIVE`, and `crates/cowork-storage/src/session_db.rs` uses it twice to find a session's descendants. Replace both with a loop that looks up one level of children at a time, inside the same transaction. If we want more later, we add it on top of `bsqlite` or send it upstream.

On Windows, `bsqlite` writers lock the whole database until they close it. Sort that out before the Windows port.

Done when the Blood and Rust builds can each open a database the other wrote, including one left behind by a crash.

### 6. Providers

We use Blood's own TLS for now. Its docs call it unaudited and say not to use it in production, so treat it as a stand-in. Later we replace it with each system's TLS, through a small shim per platform: Apple's on macOS, Schannel on Windows and OpenSSL on Linux.

To make that swap easy, reach TLS only through the `http.Tls` service, which `http.HttpStream` uses. We then write a new layer for that service and nothing else changes. Blood's simpler client, `http.ClientFetch`, and its HTTP/2 socket call Blood's TLS directly, so avoid both.

Blood's HTTP client also dials IPv4 only, which needs fixing for people on IPv6-only networks. Check HTTP proxy support before starting.

Port one provider and run it for real before the other fifteen.

Done when recorded streams from every provider produce the same events in both versions, and each provider has completed a live turn.

### 7. Sandbox, environment, MCP and tools

The sandbox is what stops a model's shell command from writing where it shouldn't, so it gets its own security review. On Windows we use Microsoft's `mxc-sdk`, which is a Rust crate. When Windows comes up, keep that part as a small Rust program that Blood starts, unless Microsoft ships a C library.

Done when the sandbox tests pass on macOS and Linux and the tool tests give the same output.

### 8. Harness and server

This is where Blood takes over. We build a complete Blood `cowork-server` from the packages in steps 2 to 7 and swap the whole program.

We already have tests for this. `COWORK_TEST_SERVER_BINARY` points our TypeScript integration tests at any server binary, so the same tests can run against both.

Done when those tests pass on the Blood server, the Rust desktop app and the mobile app both work with it, and it has run as an opt-in for at least one release. Then it becomes the default, with the Rust server kept as a fallback for one more release.

Open question: does system TLS have to land before the Blood server becomes the default? From then on, everyone's API keys go through it.

### 9. CLI and release tools

These are small and depend on everything above.

### 10. Desktop

This is the biggest piece, a third of the codebase. It only talks to the server through the protocol, so it doesn't have to wait for the server. Start it once step 2 gives us the protocol types, and run it against the Rust server until step 8.

Build it in this order:

1. A window, the protocol client and starting the server.
2. The sidebar and a chat you can read, with streaming Markdown in a virtual list.
3. The composer, approvals and attachments. From here we can use it ourselves.
4. Settings, onboarding and provider sign-in.
5. File previews and Office viewers.
6. Generated UI and visualizations, using the compiler from step 3.
7. Updater, crash reports and packaging.

Blood's `ui` has text editing, accessibility, virtual lists and GPU rendering. In 0.0.19 these pieces are missing or partial:

- Linux has no file dialogs or notifications. `ui.desktop` is a stub there.
- We found no system tray and no spell checking on any platform.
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
| rustls, aws-lc-rs | Blood's `tls` and `std.crypto` for now. System TLS later |
| rusqlite | Blood's `bsqlite` |
| Rune | Blood's `ui`, plus the missing pieces listed in step 10 |
| serde-saphyr, zip, quick-xml, regex, notify | Blood's `yaml`, `zip`, `xml`, `regex` and `watch` |
| resvg | Blood's `svg`, with the desktop app |
| mxc-sdk | A small Rust helper program on Windows |

Names in the right column exist in Blood 0.0.19. We haven't tested most of them against our own inputs, and each step has to.

## Pull requests that affect this

- [mweinbach/agent-coworker#409](https://github.com/mweinbach/agent-coworker/pull/409) moves HTML visualizations to a web view. Its branch predates the current generated UI compiler, so merge or close it before step 3 touches `cowork-visualization`.
- [mweinbach/agent-coworker#412](https://github.com/mweinbach/agent-coworker/pull/412) merged and added about 312,000 lines, including native Office editors. The sizes above don't count it. Redo them, and add that code to steps 7 and 10.

## When to pause

Stop adding new Blood code and sort it out if any of these happen:

- A Blood upgrade takes more than a week to absorb, or two in a row do.
- We hit a compiler bug that produces wrong code without an error, and it isn't fixed upstream in the next release.
- The Blood build loses or damages a user's data.
