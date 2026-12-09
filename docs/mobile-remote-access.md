# Mobile remote access

Cowork Mobile connects to the Rust workspace server over pinned HTTPS. The desktop displays
a `cowork-pair://` QR code containing the endpoint, certificate and public-key fingerprints,
and a one-time nonce. The companion app verifies the server before pairing and stores the
returned session token in the phone's secure storage.

## Pair a phone

1. In Cowork Desktop, select your workspace.
2. Go to **Settings → Desktop → Optional features** and turn on **Remote access**. This makes
   the settings page available. You can also launch with `COWORK_ENABLE_REMOTE_ACCESS=1`.
3. Open **Settings → Remote access** and choose **Enable remote access** to start the workspace
   listener and display the pairing QR code.
4. In the Cowork mobile app, scan the QR code or paste the ticket.
5. Under **Settings → Remote access**, select the paired phone and grant **Conversations** to
   read chats and **Turns** to send messages. Grant other permissions as needed.

Remote access starts disabled. A phone has no elevated permissions when first paired. The
desktop owner can change permissions per phone, forget one phone, or revoke every device.
**Rotate QR / certificate** replaces the old pins. Scan the new ticket to reconnect.

The phone needs a route to the desktop. The listener can advertise an OpenTunnel endpoint
and direct LAN addresses. Launch with `COWORK_OPENTUNNEL_DISABLE=1` to use LAN addresses only.
See [the pairing protocol](quic-pairing.md) for the endpoint and permission rules.

## Run from source

Install both dependency trees from the repository root.

```bash
bun install --frozen-lockfile
bun install --cwd apps/mobile --frozen-lockfile
```

Start the desktop with `bun run start`. To launch directly with the Remote access page visible
and limit pairing to the local network, use the following command in a POSIX shell.

```bash
COWORK_ENABLE_REMOTE_ACCESS=1 COWORK_OPENTUNNEL_DISABLE=1 bun run start
```

The app requires the native `CoworkPinnedHttps` module, which Expo Go does not include. Build
the development client for your platform with `bun run app:mobile:ios` (macOS with Xcode)
or `bun run app:mobile:android` (Android SDK). For later JavaScript changes, start Metro
with `bun run app:mobile:dev`. You can also open the iOS workspace with `bun run app:mobile:xcode`.

Simulator builds use the same QR/pasted ticket as the trust root, then try simulator host aliases
after the advertised desktop addresses. This lets an iOS Simulator reach the Mac through
`127.0.0.1` / `localhost`, and lets the Android emulator try `10.0.2.2`, without exposing an
unauthenticated LAN discovery endpoint.

## Security notes

- The server validates the complete ticket, including the scheme, ordered hosts, port,
  certificate pin, SPKI pin, identity public key, nonce, and expiry. Simulator host aliases
  use the original ticket and pins.
- Pairing nonces are one-time use, including concurrent `/pair` attempts.
- Session tokens are returned once to the mobile client and persisted on desktop only as hashes.
- `/rpc` and `/events` require both `Authorization: Bearer <sessionToken>` and the matching
  `x-cowork-mobile-device-id` header.
- Permission updates are per trusted device and happen through the desktop-managed sidecar path.
- The desktop stores trusted devices under `~/.cowork/mobile-pairing/`.

## Native permissions

Define native permissions in `apps/mobile/app.json` and
`apps/mobile/plugins/with-minimal-native-permissions.js` so Expo can reproduce them.

- Android source config requests camera for QR scanning. The generated manifest keeps camera and
  internet only, and disables app backup.
- iOS keeps camera and the Cowork local-network usage description. Generated microphone, Face ID,
  and Expo dev Bonjour entries are removed by the config plugin.

## Validation

Run the Metro exports to catch resolution and Babel configuration errors in both platform bundles.
For screen and navigation changes, follow the [mobile accessibility checks](mobile-accessibility.md)
and [list performance checks](mobile-list-performance.md). Use the checked-in iOS and Android
component snapshots alongside device checks with VoiceOver and TalkBack.

```bash
cargo test -p cowork-server -p cowork-desktop
bun run test -- test/rust-server.mobile-h3.integration.test.ts
bun run test -- test/mobile.native-permissions.test.ts test/mobile.native-module-autolinking.test.ts
bun run test -- test/mobile.secure-transport-client.test.ts test/mobile.jsonrpc-client.test.ts test/mobile.control-store.test.ts
bun run test -- test/mobile.pairing-qrcode.test.ts test/mobile.pairing-scan-handler.test.ts
bun run typecheck
bun run app:mobile:typecheck
cd apps/mobile
bunx expo export --platform ios --output-dir dist/ios
bunx expo export --platform android --output-dir dist/android
```
