# Check the shipping desktop and phone clients against Blood

Run from `blood/` with a native, loopback-only server built from `server.main`.
Keep the existing Rust build and JavaScript dependencies available. This test does
not run Cargo, update Blood, install packages, open windows or launch a simulator.

```sh
export PATH="$HOME/.blood/bin:$PATH"
python3 interop/clients/run.py /absolute/path/to/cowork-server
```

The default runs both clients and fails if the server does not advertise a mobile
listener. Pass `--desktop-only` to exercise the desktop without starting that listener.

The driver needs Python 3.9+, Node 22+, Bun, an installed Rust toolchain matching the
cache, and existing dependencies. It links a small executable from [desktop.rs](desktop.rs)
against the newest compiled `cowork-desktop` library in `target/release/deps`. Keep
the matching Cargo fingerprints, libraries and native build outputs together. Use a
cache built from the current client sources. Select another profile or a shared
build from another checkout of the same revision with `--target /path/to/target/release`.
Use `--modules /path/to/node_modules` if the workspace needs another installed copy of
its JavaScript dependencies. The checkout and those caches are read-only during the run.

## What runs

- Rust's `ServerManager` launches the supplied binary and probes its health. Its
  listening event goes through the real `AppState`, `spawn_ws_manager` and WebSocket
  handshake. The store requests the chat list, workspace, creation preflight,
  provider catalog and status, connectors, memory, agent profiles, extensions
  and tool access. An RPC failure during startup or reconnect fails the check.
- Desktop actions change a workspace setting, create a thread and submit a turn.
  While a file write awaits consent, the composer sends a steer. The test checks
  the pending approval in the store, resolves it through the desktop action,
  verifies the file and transcript, reconnects and waits for automatic resume.
  It forks the thread and checks that the new transcript hydrates.
- The mobile app's QR parser, `SecureTransportClient`, `CoworkJsonRpcClient`,
  workspace store, thread loader and thread store run from `apps/mobile/src`.
  The phone pairs, sees a permission denial, then receives access through the
  desktop's trusted-device manager. It reads the desktop chat and setting, changes
  that setting, sends a turn, receives server requests over SSE, approves a write,
  answers a question and verifies the streamed chat and saved transcript. It
  reconnects using its saved pairing, resumes from the event cursor and checks
  that desktop revocation takes effect.
- [mobile.ts](mobile.ts) replaces the Expo native transport bridge with Node HTTPS.
  It connects only to the advertised loopback port, checks both certificate and
  public-key pins on each TLS socket, and passes real response bodies and event
  chunks to the app. [secure-store.cjs](secure-store.cjs) replaces Expo storage
  with a process-local map. This covers the app's TypeScript transport and state,
  not a physical handset, Expo binaries, platform keychain, QUIC, or UI rendering.

Each run uses a disposable home, workspace, desktop store and model endpoint.
Only the model is scripted. [clients.ts](clients.ts) serves Responses events on
127.0.0.1 and checks that the next model input includes the steer and answer.
The sidecar gets no inherited provider, account, proxy or tunnel configuration.
Its temporary pairing data stays inside the fixture. Only the two named text
files in the temporary workspace are approved. Both listeners and the child
process close before the temporary directory is removed.

## Run the native Blood desktop against both servers

```sh
python3 interop/clients/loopback.py /absolute/path/to/cowork-desktop /absolute/path/to/cowork-server ../target/debug/cowork-server
```

The last argument is optional. This exercise uses the offscreen desktop and a one-turn Responses fixture listening only on the loopback interface. Each run starts a new workspace, project, profile and preferences store. It checks the sidecar lifecycle, workspace read, local editor and save-copy behavior, profile recovery, multiline composer, streaming and history after reloading. The disposable Unix launcher supplies a synthetic fixture value to Rust after checking the loopback endpoint. The desktop does not inherit provider secrets or an existing session. No credential is needed for Blood.
