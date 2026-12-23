#!/usr/bin/env bash
# agent-coworker — Remote cloud environment setup (Antigravity / DevBox).
#
# Idempotently installs:
#   - Bun (matching .bun-version)
#   - Blood toolchain + std + bundled skill (for the Rust -> Blood port in blood/)
#   - Linux system dependencies for Blood UI (Clang 20 + matching lld 20,
#     windowing/text/Vulkan) and Cowork desktop/sandbox (GTK3, bubblewrap)
#   - wgpu-native (for Blood native UI)
#   - Pinned Rust toolchain (from rust-toolchain.toml)
#   - Frozen JS dependencies (root workspace + apps/mobile)

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

BLOOD_ROOT="${BLOOD_HOME:-$HOME/.blood}"
WGPU_VER="v29.0.1.1"
WGPU_SHA="95a4d90c071005a98d03eab348beaa6b07e16eb00d1dcdb9f8348f75eb97ec5a"
WGPU_STAMP="/usr/local/lib/.wgpu-native-version"

run_privileged() {
  if [ "$(id -u)" -eq 0 ]; then
    "$@"
  elif command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
    sudo -n "$@"
  else
    return 1
  fi
}

persist_shell_env() {
  local bashrc="$HOME/.bashrc"
  touch "$bashrc"
  # Strip Ubuntu's non-interactive early-return guard so BASH_ENV sources exports.
  sed -i '/case \$- in/,/esac/d' "$bashrc" 2>/dev/null || true

  local bun_export='export BUN_INSTALL="$HOME/.bun"'
  local path_export="export PATH=\"\$HOME/.bun/bin:$BLOOD_ROOT/bin:\$PATH\""
  grep -qxF "$bun_export" "$bashrc" || printf '%s\n' "$bun_export" >> "$bashrc"
  grep -qxF "$path_export" "$bashrc" || printf '%s\n' "$path_export" >> "$bashrc"

  export BUN_INSTALL="$HOME/.bun"
  export PATH="$HOME/.bun/bin:$BLOOD_ROOT/bin:$PATH"
}

install_bun() {
  local wanted_ver=""
  if [ -f "$REPO_ROOT/.bun-version" ]; then
    wanted_ver="$(tr -d '[:space:]' < "$REPO_ROOT/.bun-version")"
  fi

  local current_ver=""
  if command -v bun >/dev/null 2>&1; then
    current_ver="$(bun --version 2>/dev/null || true)"
  fi

  if [ -n "$wanted_ver" ] && [ "$current_ver" = "$wanted_ver" ]; then
    echo "[remote-setup] bun $current_ver already installed; skipping"
    return 0
  fi
  if [ -z "$wanted_ver" ] && [ -n "$current_ver" ]; then
    echo "[remote-setup] bun $current_ver already installed; skipping"
    return 0
  fi

  echo "[remote-setup] installing bun${wanted_ver:+ $wanted_ver}..."
  if [ -n "$wanted_ver" ]; then
    curl -fsSL https://bun.com/install | BUN_INSTALL="$HOME/.bun" bash -s -- "bun-v$wanted_ver"
  else
    curl -fsSL https://bun.com/install | BUN_INSTALL="$HOME/.bun" bash
  fi
  export PATH="$HOME/.bun/bin:$PATH"
  bun --version
}

sync_blood_skill() {
  local src="$BLOOD_ROOT/default/share/skill"
  if [ ! -d "$src" ]; then
    return 0
  fi

  local src_ver=""
  if [ -f "$src/.version" ]; then
    src_ver="$(tr -d '[:space:]' < "$src/.version")"
  fi

  # Copy real directories (not symlinks) for Antigravity's skill discovery paths
  # so skill walkers always discover SKILL.md and bundled references before Turn 1.
  local dst dst_ver
  for dst in \
    "$HOME/.agents/skills/blood" \
    "$HOME/.gemini/config/skills/blood" \
    "$REPO_ROOT/.agents/skills/blood"; do
    dst_ver=""
    if [ -f "$dst/.version" ] && [ ! -L "$dst" ]; then
      dst_ver="$(tr -d '[:space:]' < "$dst/.version")"
    fi
    if [ -n "$src_ver" ] && [ "$dst_ver" = "$src_ver" ] && [ -f "$dst/SKILL.md" ]; then
      continue
    fi
    mkdir -p "$(dirname "$dst")"
    rm -rf "$dst"
    cp -rL "$src" "$dst"
  done

  mkdir -p "$HOME/.claude/skills"
  ln -sfn "$src" "$HOME/.claude/skills/blood"
}

install_blood() {
  # The version the port is pinned to. .github/actions/setup-blood has it too.
  local target_ver="${BLOOD_VERSION:-0.0.19}"
  echo "[remote-setup] ensuring Blood ($target_ver) in $BLOOD_ROOT..."
  local tmp
  tmp="$(mktemp -d)"
  curl -fsSL "https://github.com/anomalyco/blood/raw/HEAD/tools/install/install.sh" -o "$tmp/install.sh"
  sh "$tmp/install.sh" --version "$target_ver" --root "$BLOOD_ROOT"
  rm -rf "$tmp"

  run_privileged ln -sfn "$BLOOD_ROOT/bin/blood" /usr/local/bin/blood || true
  if [ -e "$BLOOD_ROOT/bin/blood-dev" ]; then
    run_privileged ln -sfn "$BLOOD_ROOT/bin/blood-dev" /usr/local/bin/blood-dev || true
  fi

  sync_blood_skill

  if [ -e "$REPO_ROOT/.git" ] && [ -f "$REPO_ROOT/.gitmodules" ] && \
     [ ! -f "$REPO_ROOT/blood/vendor/psychoscript/blood/psychoscript/deps.sh" ]; then
    git -C "$REPO_ROOT" submodule update --init blood/vendor/psychoscript
  fi
  if [ -f "$REPO_ROOT/blood/vendor/psychoscript/blood/psychoscript/deps.sh" ]; then
    (cd "$REPO_ROOT/blood" && bash vendor/psychoscript/blood/psychoscript/deps.sh)
  fi

  "$BLOOD_ROOT/bin/blood" --version
}

# Blood's native `ui` needs Clang 19+, matching lld major version (or optimized
# builds fail to link), windowing/text headers, and software Vulkan.
# Also includes Linux desktop/sandbox packages needed for cowork-desktop tests.
install_linux_system_deps() {
  case "$(uname -s 2>/dev/null || echo "${OSTYPE:-}")" in
    Linux*|linux*) ;;
    *) return 0 ;;
  esac
  if ! command -v apt-get >/dev/null 2>&1 || ! command -v dpkg-query >/dev/null 2>&1; then
    return 0
  fi

  local packages=(
    clang-20
    lld-20
    pkg-config
    unzip
    fonts-dejavu-core
    libwayland-dev
    libxkbcommon-dev
    libxkbcommon-x11-dev
    libxcb1-dev
    libxcb-randr0-dev
    libfreetype-dev
    libharfbuzz-dev
    libfontconfig-dev
    libgtk-3-dev
    libayatana-appindicator3-dev
    libvulkan1
    mesa-vulkan-drivers
    bubblewrap
    python3
  )

  local missing=()
  local pkg status
  for pkg in "${packages[@]}"; do
    status="$(dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null || true)"
    if [ "$status" != "install ok installed" ]; then
      missing+=("$pkg")
    fi
  done

  if [ "${#missing[@]}" -eq 0 ]; then
    echo "[remote-setup] Linux Blood UI and desktop packages already installed; skipping apt-get"
    return 0
  fi

  echo "[remote-setup] installing missing Linux packages: ${missing[*]}..."
  run_privileged apt-get update -qq
  run_privileged env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "${missing[@]}" >/dev/null
  echo "[remote-setup] Linux packages installed"
}

# The packages above only add names like clang-20. Blood runs clang, which runs ld.lld. Link them
# together or not at all, because two different versions fail at link time.
link_default_clang() {
  if command -v clang >/dev/null 2>&1 && command -v ld.lld >/dev/null 2>&1; then return 0; fi
  if ! command -v clang-20 >/dev/null 2>&1 || ! command -v ld.lld-20 >/dev/null 2>&1; then return 0; fi
  local name
  for name in clang clang++ ld.lld; do
    run_privileged ln -sfn "$(command -v "$name-20")" "/usr/local/bin/$name"
  done
}

install_wgpu_native() {
  if [ "$(uname -sm 2>/dev/null || true)" != "Linux x86_64" ]; then
    return 0
  fi

  if [ -f /usr/local/lib/libwgpu_native.so ] &&
     [ -f /usr/local/include/webgpu/wgpu.h ] &&
     [ "$(cat "$WGPU_STAMP" 2>/dev/null || true)" = "$WGPU_VER" ]; then
    echo "[remote-setup] wgpu-native $WGPU_VER already installed; skipping"
    return 0
  fi

  echo "[remote-setup] installing wgpu-native $WGPU_VER..."
  local tmp
  tmp="$(mktemp -d)"
  curl -fsSL "https://github.com/gfx-rs/wgpu-native/releases/download/$WGPU_VER/wgpu-linux-x86_64-release.zip" -o "$tmp/w.zip"
  echo "$WGPU_SHA  $tmp/w.zip" | sha256sum -c -
  run_privileged unzip -qo "$tmp/w.zip" 'include/*' 'lib/*.so' -d /usr/local
  run_privileged ldconfig
  printf '%s\n' "$WGPU_VER" | run_privileged tee "$WGPU_STAMP" >/dev/null
  rm -rf "$tmp"
}

ensure_rust_toolchain() {
  export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
  if ! command -v cargo >/dev/null 2>&1; then
    echo "[remote-setup] installing rustup (toolchain pinned by rust-toolchain.toml)..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
      sh -s -- -y --profile minimal --default-toolchain none --no-modify-path
  fi
  if command -v rustup >/dev/null 2>&1 && [ -f "$REPO_ROOT/rust-toolchain.toml" ]; then
    rustup show active-toolchain >/dev/null 2>&1 || rustup toolchain install
  fi
}

dependency_hash() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum bun.lock package.json 2>/dev/null
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 bun.lock package.json 2>/dev/null
  else
    return 1
  fi
}

install_js_deps() (
  local dir="$1"
  if [ ! -f "$dir/package.json" ] || [ ! -f "$dir/bun.lock" ]; then
    return 0
  fi
  cd "$dir"
  local stamp="node_modules/.remote-install-stamp"
  local wanted_hash
  wanted_hash="$(dependency_hash)" || wanted_hash=""
  if [ -d node_modules ] && [ -n "$wanted_hash" ] && [ -f "$stamp" ] &&
     [ "$(cat "$stamp" 2>/dev/null)" = "$wanted_hash" ]; then
    echo "[remote-setup] $dir dependencies match lockfile; skipping bun install"
    return 0
  fi

  echo "[remote-setup] installing $dir dependencies..."
  bun install --frozen-lockfile
  if [ -n "$wanted_hash" ]; then
    mkdir -p node_modules
    printf '%s\n' "$wanted_hash" > "$stamp"
  fi
)

persist_shell_env
install_bun
install_blood
install_linux_system_deps
link_default_clang
install_wgpu_native
ensure_rust_toolchain
install_js_deps "$REPO_ROOT"
install_js_deps "$REPO_ROOT/apps/mobile"
