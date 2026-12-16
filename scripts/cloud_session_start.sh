#!/usr/bin/env bash
# Cloud-only SessionStart hook. The full test suite needs both the root workspace
# and the independently locked mobile SDK (apps/mobile is not a root workspace),
# plus the pinned Rust toolchain that builds cowork-server/cowork-cli.
# The versioned Cowork runtime is activated separately by the harness.

set -uo pipefail

# Only run in Claude Code on the web. Local/CLI sessions exit immediately.
if [ "${CLAUDE_CODE_REMOTE:-}" != "true" ]; then
  exit 0
fi

cd "${CLAUDE_PROJECT_DIR:-$(pwd)}" || exit 0

# Help Bun's installer validate TLS through the proxy's MITM by trusting the
# system CA bundle. Skip silently if no bundle is found.
for ca in /etc/ssl/certs/ca-certificates.crt /etc/ssl/cert.pem; do
  if [ -f "$ca" ]; then
    export NODE_EXTRA_CA_CERTS="$ca"
    break
  fi
done

dependency_hash() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum bun.lock package.json 2>/dev/null
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 bun.lock package.json 2>/dev/null
  else
    return 1
  fi
}

install_dependencies() (
  # A subshell keeps each root's cwd and cache state independent.
  cd "$1" || exit 1
  stamp="node_modules/.cloud-install-stamp"
  wanted_hash="$(dependency_hash)" || wanted_hash=""
  if [ -d node_modules ] && [ -n "$wanted_hash" ] && [ -f "$stamp" ] && \
     [ "$(cat "$stamp" 2>/dev/null)" = "$wanted_hash" ]; then
    echo "[cloud-setup] $1 dependencies match the lockfile; skipping install"
    exit 0
  fi

  for attempt in 1 2; do
    echo "[cloud-setup] installing $1 dependencies (frozen lockfile, attempt $attempt)…"
    if bun install --frozen-lockfile; then
      if [ -n "$wanted_hash" ]; then
        mkdir -p node_modules
        printf '%s\n' "$wanted_hash" > "$stamp"
      fi
      echo "[cloud-setup] $1 dependencies installed"
      exit 0
    fi
  done

  echo "[cloud-setup] WARNING: $1 dependencies are missing; resolve the frozen install failure before tests." >&2
  exit 1
)

ensure_rust_toolchain() {
  # The backend is Rust; `rust-toolchain.toml` pins the channel and rustup
  # resolves it on first use. Only bootstrap rustup when cargo is missing.
  export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
  if command -v cargo >/dev/null 2>&1; then
    echo "[cloud-setup] cargo found; skipping Rust toolchain install"
    return 0
  fi
  echo "[cloud-setup] installing rustup (toolchain pinned by rust-toolchain.toml)…"
  if ! curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
    sh -s -- -y --profile minimal --default-toolchain none --no-modify-path; then
    echo "[cloud-setup] WARNING: rustup install failed; Rust builds and tests will be unavailable." >&2
    return 1
  fi
  rustup toolchain install || rustup show active-toolchain || true
}

# Don't hard-fail the session: a non-zero SessionStart hook shouldn't block
# startup. Retry transient failures without rewriting either committed lockfile.
pids=()
install_dependencies "." &
pids+=("$!")
install_dependencies "apps/mobile" &
pids+=("$!")
(ensure_rust_toolchain) &
pids+=("$!")

failed=0
for pid in "${pids[@]}"; do
  if ! wait "$pid"; then
    failed=1
  fi
done
if [ "$failed" -ne 0 ]; then
  echo "[cloud-setup] WARNING: one or more setup tasks failed; see warnings above." >&2
fi
exit 0
