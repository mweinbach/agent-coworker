# Standalone loopback exercise

This development-only executable has no destination, account or credential options. Run it explicitly with `--loopback`. Every other invocation returns usage and exits with status 2 before opening any socket.

From a prepared `blood/` workspace, build in a disposable output directory.

```sh
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
blood build mobile_relay_fixture.main --dev -o "$scratch/relay-fixture"
"$scratch/relay-fixture" --loopback
```

A successful run prints one fixed PASS line and exits with status 0. Failure returns 1 and a fixed diagnostic. It never emits generated grants, phone sessions, pairing material, certificate bodies or paths.

The peer and the phone listener bind to IPv4 loopback on OS-selected ports. The test generates separate short-lived issuer and HTTPS roots in memory. It uses the normal model HTTP client and stock TLS with test-only trust anchors. It does not install roots, contact a service, follow a redirect, use an account, or obtain credentials from the host.

The client enrolls against the synthetic HTTPS peer, sends a public CSR, validates the DNS name and chain, starts the phone listener and waits for a WSS attach acknowledgement. A simulated phone checks the private invitation, pairs once and opens an inner TLS session through multiplexed binary frames. The listener uses the normal device policy. The proof checks missing credentials, cross-device reuse, authorized access, rejection of a non-mobile path, desktop-only revocation, denial after revocation, the stream cap and cleanup. It runs a small test handler for protected events. It does not run the entire desktop server or a real phone.

The generated private listener identity never enters the direct pairing key store. The disposable root holds port and synthetic pairing state and is removed on exit. Production packages do not depend on the fixture.
