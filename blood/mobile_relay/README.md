# Pair a phone through a relay

Ordinary startup never registers a tunnel. A direct phone listener stays on the interface chosen at launch. Relay mode is a separate, temporary way to reach the same pairing service. The relay sees the name and connection metadata. Inner TLS runs between the phone and Cowork. The issuer receives a public signing request for the exact requested hostname. The signing key stays on this computer.

## Launch permissions

Only an owner who intends to contact OpenTunnel should enable this. For the native desktop, launch with `--allow-phone-relay NAME=HOST`. Use the service name and **exact lowercase DNS name** you expect to receive. In Settings, choose Remote Access, choose **Use OpenTunnel** and read the confirmation. Nothing registers until you confirm. Local pairing remains available separately. A reconnect, another project or a new app process needs a new confirmation. A project, preference or model cannot grant relay access.

A supervisor that starts the server directly must select all these flags together.

```text
--mobile-h3 --mobile-relay ORIGIN --mobile-relay-name NAME --mobile-relay-host HOST
```

Only `https://opentunnel.xyz` is accepted as the service origin. Supply a name of 1–63 ASCII letters, digits, underscores or hyphens. Use at most 48 bytes for the DNS name so a single-host invitation fits in the desktop QR. Do not include a port, path, address, wildcard or trailing dot. The service must return exactly that host. Local listener flags and direct certificate rotation are incompatible with relay mode. The command accepts no account password, device credential, tunnel grant or private issuer.

## What the service can reach

The authenticated desktop WebSocket stays on its own listener. The server binds a new, issued **phone** identity to an ephemeral port on IPv4 loopback. It advertises the issued DNS name and port 443 only after the relay has accepted the attachment. That certificate must match the key, expected name, trust chain and validity period. Certificate handling is independent of the direct identity and saved port. The server never reports a desktop token or a phone invitation to the relay. The phone still receives the one-time QR locally, checks the certificate pins and starts with no grants.

Close Remote Access to stop this session. The server attempts to remove its own temporary registration on exit. An interrupted cleanup might leave a remote registration. A transport failure or expiry stops that workspace server and closes its streams. Start another session and scan its new invitation. Rust can reuse a saved grant. This preview keeps no tunnel grant or issued key across launches.

The desktop and server check the registered public name against the pairing ticket before showing it. The private phone listener requires TLS. Blood TLS may select its sole identity when a client omits SNI. A client connecting to a numeric IP must still reject the DNS-only certificate. The listener rejects an unrelated SNI name. The tunnel cannot weaken device permissions or publish unrelated local ports.

## Wire compatibility and bounds

The control plane implements the Rust request shapes for creating a tunnel, binding and polling its public CSR, and retiring its grant. It uses direct model HTTP over TLS, discards response details on errors, forbids redirects and request replays, bounds replies at 1 MiB and limits polling to 30 seconds. Grant ids are a single percent-escaped segment. A response cannot select the next origin or change the expected hostname.

The bridge uses the stock HTTP WebSocket client over the same verified TLS service. It checks the upgraded subprotocol before sending the grant and waits for an authenticated attachment before exposing a session. It supports JSON heartbeats, WebSocket control frames and fragmented messages, plus open, end, reset and big-endian 32-bit binary stream ids. One task owns all stream state. Reopening an id replaces its socket. A remote end drains outstanding writes before socket half-close. The bridge offers 16 concurrent streams, caps messages at 64 KiB and pending writes at 128 KiB per phone, and resets a slow stream. A session dies with its owner scope and never changes the destination.

The only possible upstream is `127.0.0.1` at the existing listener's private `relay_port()`. This capability is missing for direct listeners. The bridge compares the issued leaf with the live listener, checks its DNS identity and clamps the session lifetime to certificate validity. Inner TLS records remain opaque. The same mobile listener, pairing service and RPC policy handle their plaintext. Arbitrary routes, requested destinations, general WebSocket upgrades and browser or desktop listeners cannot be selected.

## Verification boundary

Run `blood check --all-errors`, `./check.sh lint --pkg mobile_relay --pkg mobile_relay_fixture` and `./check.sh test --pkg mobile_relay --pkg mobile_relay_fixture` (avoids compiling `server/` reverse-deps via bare folder targets) from the prepared Blood workspace. The fixture README describes the separate binary. Live service policy, public routing, real provisioning, physical-device interoperability and automatic renewal are unverified. Keep the feature opt-in and use a disposable offline origin. The bundled TLS implementation remains pre-alpha and unaudited.

Run the [local pairing rehearsal](../mobile_relay_fixture/README.md) to exercise both TLS layers, revocation, shutdown and grant retirement. It has its own disposable issuer and no option to contact a public service. A successful local rehearsal provides no evidence about current availability of the public issuer or a physical phone.
