# Porting Cowork from Rust to Blood

This is the order we'll move Cowork from Rust to [Blood](https://github.com/anomalyco/blood). The Blood code lives in `blood/`, next to `crates/`. Rust keeps shipping until a Blood piece passes the same tests on every platform we release for.

It's a big bet. `crates/` holds about 658,000 lines of Rust including tests, and Blood is a pre-alpha language at 0.0.19 with no compatibility promise before 1.0. So each step below ends in something we can check, and we can stop after any of them and keep what works.

## Rules

- Rust is the reference. If the two disagree, Blood is wrong until someone shows the Rust behavior is a bug.
- Port a crate only after the crates it depends on.
- Pin the Blood version. Upgrade it in its own PR, with no other changes.
- Keep file formats, the database schema and the WebSocket protocol as they are. A user must be able to go back to the Rust build without losing data.
- Don't port durable Task mode. It's deprecated.
- Delete a Rust crate only after its Blood replacement has shipped in a release.

Until the server moves, Rust calls Blood through a C library. We build all of our Blood code into one shared library with `blood build --emit cdylib --emit-header`. After that, the desktop app and the Blood server talk over the WebSocket protocol, as they do now, so neither needs to know what the other is written in.

## The order

| Step | What moves | Rust lines today |
| --- | --- | --- |
| 1 | Nothing. Prove Blood builds and loads on every platform we ship | 0 |
| 2 | `cowork-protocol` | 7,900 |
| 3 | `cowork-js-vm`, and the compiler and runtime in `cowork-visualization`. This removes oxc | 13,100 for both crates |
| 4 | AWS credentials and request signing | 1,700 |
| 5 | `cowork-config`, `cowork-storage`, `cowork-inference` | 44,400 |
| 6 | `cowork-providers` | 76,300 |
| 7 | `cowork-sandbox`, `cowork-env`, `cowork-mcp`, `cowork-tools` | 93,900 |
| 8 | `cowork-harness`, `cowork-server` | 192,800 |
| 9 | `cowork-cli`, `cowork-release` | 7,400 |
| 10 | Decide whether `cowork-desktop` moves at all | 222,600 |

### 1. Prove it runs everywhere we ship

We release for macOS, Windows and Linux, each on arm64 and x86-64. Blood doesn't cover all six equally:

- Windows x86-64 is experimental in 0.x. Windows arm64 cross-compiles, but Blood's docs say it has never run on real hardware.
- Intel Macs are a cross-compile target only.
- x86-64 builds need AVX2, so CPUs older than Intel Haswell or AMD Zen stop working.

Build `cowork.protocol` as a shared library, load it from a Rust test, and run that test on all six. Add a CI job that installs the pinned Blood version and runs `blood check`, `blood lint` and `blood test`.

Done when all six pass. If Windows or Intel Mac can't, we either drop that platform or stop here. It's the cheapest place to find out.

### 2. Protocol

`cowork-protocol` has no internal dependencies, and we already have a test for it. The Rust `cowork-protocol-manifest` program prints the full JSON Schema and method list, and our doc and test tools accept a replacement through `COWORK_PROTOCOL_MANIFEST_BINARY`.

Port the message envelope first, then the 17 schema namespaces and the item projector, then the schema export.

Done when the Blood program's `--schema` output matches `crates/cowork-protocol/src/ws_jsonrpc_schema.json` byte for byte, its `--manifest` output matches Rust's, and `bun run docs:check` passes with it. If deriving 1.1 MB of schema in Blood turns out to be miserable, the rest of the port will be too, and we'll know early.

### 3. JavaScript engine and oxc

The engine already exists. The [psychoscript `dev` branch](https://github.com/anomalyco/psychoscript/tree/dev/blood) has a complete Blood version targeting Blood 0.0.19, with a C library and a Rust wrapper. On Linux x86-64 we built it and its C smoke test passed all 151 checks. Its benchmarks report it faster than the Rust engine on all 13 cases, measured on an Apple silicon Mac. We haven't repeated those.

First, upgrade the Rust engine. We pin psychoscript 0.4.0, and `dev` is at 0.10.3. Do that upgrade in Rust, so that when we switch languages the engine version doesn't change too.

Then replace oxc. It's in the app, in two crates. The mobile app doesn't use it.

| Where | What oxc does there | What we need in Blood |
| --- | --- | --- |
| `crates/cowork-js-vm/src/transpile.rs` | Strips TypeScript from code mode and workflow scripts, rejects imports, checks for the required exports, and reports syntax the engine can't run | Psychoscript already strips types. We write the checks |
| `crates/cowork-visualization/src/compiler.rs` | Strips TypeScript and turns JSX into function calls for inline generated UI | Psychoscript has no JSX support. We write a small JSX compiler |

The Blood type stripper only erases types. It rejects enums, parameter properties, namespaces that contain code, decorators and `<T>value` casts. oxc compiles the first three today, so a saved workflow that uses an enum would stop working, and one of our own tests would fail. Add enums, parameter properties and namespaces to our compiler, or to psychoscript, before we switch.

We don't need a general replacement for oxc. We need one parser for the JavaScript, TypeScript and JSX that models write for us, with good line numbers in errors. The code that repairs half-streamed UI is already ours and ports directly.

The Windows build is missing too. Psychoscript's build script supports only macOS and Linux, and its C library has no Windows link settings.

Done when the existing tests for both crates pass against the Blood library, a set of real workflow and UI scripts gives the same results from both compilers, and nothing in `Cargo.toml` mentions oxc.

### 4. AWS credentials

We rewrite this. The AWS SDK crates appear in one file, `crates/cowork-providers/src/bedrock/auth.rs`, and we use a small part of them. It can run in parallel with step 3.

Write it as pure Blood with no network access. It takes the config and the last response, and returns either credentials or the next HTTP request to send. Rust sends the requests for now, and Blood's own client takes over in step 6. That also lets tests cover every path without AWS.

In this order:

1. SigV4 signing, checked against AWS's published test vectors and against what `aws-sigv4` produces.
2. `~/.aws/config` and `~/.aws/credentials`, static keys and `credential_process`.
3. STS assume-role, including chains through `source_profile`, and web identity.
4. Container credentials and EC2 instance metadata.
5. SSO, including token refresh. This is the fiddly one, so it goes last.

Keep the current rule that a profile the user picked never falls back to other credentials when it fails. Keep secrets out of logs and error text.

Done when the Bedrock tests pass, each source has signed a real request at least once, and the AWS crates are gone.

### 5. Config, storage and inference

`cowork-config` comes first because almost everything depends on it. `cowork-inference` is mostly pure code: stream parsing, partial JSON and pricing.

For storage, keep the real SQLite and call its C library from Blood. Blood has its own SQLite, `bsqlite`, but it doesn't support `WITH RECURSIVE`, which `crates/cowork-storage/src/session_db.rs` uses twice. On Windows its writers also lock the database until they close it. People's chat history is in that file, so this isn't where we try a new database engine.

Done when the Blood and Rust builds can each open a database the other wrote, including one left behind by a crash.

### 6. Providers

This step depends on TLS. Blood's TLS and cryptography are unaudited, and Blood's own docs say not to use them in production. Our provider traffic carries API keys. So we call an audited TLS library through C and keep Blood's HTTP code on top.

Blood makes that possible in part. Its streaming client, `http.HttpStream`, takes TLS as a replaceable service. Its simpler client and its HTTP/2 socket call Blood's TLS directly, so we avoid both. The HTTP client also dials IPv4 only, which needs fixing for people on IPv6-only networks. Check HTTP proxy support before starting.

Port one provider and run it for real before the other fifteen.

Done when recorded streams from every provider produce the same events in both versions, and each provider has completed a live turn.

### 7. Sandbox, environment, MCP and tools

The sandbox is what stops a model's shell command from writing where it shouldn't, so it gets its own security review. On Windows we use Microsoft's `mxc-sdk`, which is a Rust crate. Keep that part as a small Rust program that Blood starts, unless Microsoft ships a C library.

Done when the sandbox tests pass on all three operating systems and the tool tests give the same output.

### 8. Harness and server

This is where Blood takes over. The harness and server are too tangled to swap piece by piece through C, so we build a complete Blood `cowork-server` and swap the program.

The tests are ready. `COWORK_TEST_SERVER_BINARY` points our TypeScript integration tests at any server binary, so the same tests can run against both.

Done when those tests pass on the Blood server, the Rust desktop app and the mobile app both work with it, and it has run as an opt-in for at least one release. Then it becomes the default, with the Rust server kept as a fallback for one more release.

### 9. CLI and release tools

These are small and depend on everything above.

### 10. Desktop

Don't assume this one happens. The desktop app is a third of the codebase. It's built on Rune, it works, and it only talks to the server through the protocol. Blood's `ui` would also have to match Rune on text editing, accessibility, embedded web views and three operating systems.

When step 8 has shipped, build one real screen in Blood and compare. If it isn't clearly better, the desktop app stays in Rust.

## What replaces what

| Today | In Blood |
| --- | --- |
| psychoscript (Rust) | psychoscript (Blood) |
| oxc | Psychoscript's type stripper plus our own JSX and workflow compiler |
| AWS SDK crates | Our own |
| serde, schemars | `std.json` derives, plus our own schema export |
| reqwest, axum, tokio-tungstenite | Blood's `http` |
| rustls, aws-lc-rs | An audited C library. Never Blood's own crypto for provider keys, pairing or release signing |
| rusqlite | SQLite's C library |
| serde-saphyr, zip, quick-xml, regex, notify | Blood's `yaml`, `zip`, `xml`, `regex` and `watch` |
| resvg | Undecided. It stays in Rust with the desktop app for now |
| mxc-sdk | A small Rust helper program on Windows |

Names in the right column exist in Blood 0.0.19. We haven't tested most of them against our own inputs, and each step has to.

## Open pull requests that affect this

- [mweinbach/agent-coworker#409](https://github.com/mweinbach/agent-coworker/pull/409) moves HTML visualizations to a web view. Its branch predates the current generated UI compiler, so merge or close it before step 3 touches `cowork-visualization`.
- [mweinbach/agent-coworker#412](https://github.com/mweinbach/agent-coworker/pull/412) adds about 312,000 lines, including native Office editors. If it merges, redo the sizes above and decide whether that code moves.

## When to stop

Stop and rethink if any of these happen:

- A platform we ship can't pass step 1.
- A Blood upgrade takes more than a week to absorb, or two in a row do.
- We hit a compiler bug that produces wrong code without an error, and it isn't fixed upstream in the next release.
- Steps 2 and 3 are done and the Blood code isn't easier to work in than the Rust it replaced. By then we'll have ported about 20,000 lines and can judge from real code.
