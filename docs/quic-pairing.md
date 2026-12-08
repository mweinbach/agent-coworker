# Direct mobile pairing over pinned TLS (`h3` scheme)

Cowork Mobile pairs to the desktop app directly over a local self-signed TLS (`tokio-rustls` + `rcgen`) HTTPS gateway served by the workspace sidecar (`cowork-server --mobile-h3` in `crates/cowork-server/src/mobile_h3/`). Pairing tickets and initialize metadata retain `"scheme": "h3"` and `transport.type: "h3"` for mobile client compatibility while serving the pinned HTTPS/SSE route contract directly from Rust.

## Pairing ticket

The desktop encodes the pairing ticket as a QR code.

```text
cowork-pair://<base32-json>
```

The decoded JSON follows this format.

```json
{
  "v": 1,
  "scheme": "h3",
  "hosts": ["192.168.1.10"],
  "port": 49152,
  "certSha256": "<sha256 of leaf cert DER>",
  "spkiSha256": "<base64url sha256 of SPKI>",
  "identityPub": "<base64url SPKI>",
  "nonce": "<one-time pairing nonce>",
  "expiresAt": 1777329000000
}
```

The native transport accepts a matching leaf certificate hash (`certSha256`) or a matching
public key hash (`spkiSha256`). During `/pair` the server checks the complete ticket against
the live scheme, ordered hosts, port, certificate pin, SPKI pin, identity public key, nonce,
and expiry.

## Routes

All routes are served from the direct endpoint advertised in the ticket.

- `POST /pair` accepts `{ ticket, nonce, deviceId, identityPub, displayName }`, validates the
  full ticket and one-time nonce, persists the trusted device under `~/.cowork/mobile-pairing`,
  and returns `{ sessionToken, trustedDevice }`.
- `POST /rpc` accepts one JSON-RPC-lite message and returns one JSON-RPC-lite response. The request
  must include `Authorization: Bearer <sessionToken>` and
  `x-cowork-mobile-device-id: <deviceId>`.
- `GET /events` is an SSE stream of JSON-RPC-lite notifications and server requests. It requires
  the same bearer token and mobile device id header. The server emits SSE comment keepalive frames
  every 15 seconds so idle streams are not dropped by NATs or mobile network stacks.
- `GET /health` returns endpoint status for diagnostics.
- `GET /ticket` requires the desktop supervisor’s bearer admin token and returns the active pairing ticket. A phone’s session token cannot read this route.

## JSON-RPC contract

Mobile follows the same JSON-RPC-lite sequence as the WebSocket transport.

1. `initialize`
2. `initialized`
3. `thread/*`, `turn/*`, and `cowork/*` requests

`POST /rpc` carries request/response traffic. `GET /events` carries pushed notifications and server requests.

The mobile JSON-RPC client coalesces concurrent `initialize` calls into one handshake. If the
transport resets while initialization is in flight, that stale handshake is rejected and the next
active transport must initialize again.

## Device permissions

All seven permissions start disabled for a new phone. Initialization, workspace listing and
switching, and selected provider, skills, plugins and connector reads work immediately. The
desktop owner grants access to each phone separately in **Settings → Remote access**.

| Permission | Examples |
| --- | --- |
| Conversations | Read threads, inspect tasks and agents, and hydrate or resume threads. |
| Turns | Start a thread or send a turn. Changing persisted chat state or writing tasks also needs Conversations. |
| Approvals | Answer requests that the server sends to the client. |
| Provider auth | Authorize or sign out of a provider. |
| MCP auth | Authorize an MCP server. Saving credentials also requires Workspace settings and Turns. |
| Workspace settings | Read session configuration, manage workspace files and MCP settings. Workspace bootstrap also needs Conversations. |
| Backups | Use the `cowork/backups/*` methods. |

Some operations require several grants or are desktop-only. See
[`permissions.rs`](../crates/cowork-server/src/mobile_h3/permissions.rs) for the full method rules.
A structured HTTP 403 permission denial tells the phone which grant to request and leaves the
connection available for other operations.

## Trust model

The QR supplies the certificate and public-key pins. Before sending `/pair`, iOS checks the
TLS server challenge in its `URLSession` delegate. Android uses `HttpsURLConnection` with
a pinning trust manager. Both platforms check the leaf certificate and its public key.

The listener can advertise an OpenTunnel address followed by LAN fallback addresses.
With `COWORK_OPENTUNNEL_DISABLE=1`, use a direct network route to the desktop. Both paths
use the pins from the same ticket.

The mobile client keeps the active session on transient stream loss, emits a reconnecting state,
and reopens `/events` with bounded exponential backoff. Fatal authorization errors clear the active
session instead of retrying, so revoked or mismatched devices do not loop forever. If the desktop
certificate or listener address changes, scan the QR again to refresh pins.

The desktop persists its mobile H3 TLS certificate and listener port under
`~/.cowork/mobile-pairing/` so trusted phones can reconnect after a desktop restart without
re-pairing. Manual QR rotation intentionally invalidates the old pins.

For simulator development, the mobile client tries the advertised `hosts` first, then local host
aliases (`127.0.0.1`, `localhost`, and Android emulator `10.0.2.2`) using the same ticket and pins.
The desktop validates the original ticket during `/pair`, so these fallbacks only help a simulator
reach the same trusted endpoint from the Mac host.
