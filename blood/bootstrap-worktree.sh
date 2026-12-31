#!/usr/bin/env bash
# Fast, offline-first Blood bootstrap for a git worktree: copies gitignored Blood artifacts from
# the primary worktree (using APFS clonefile or reflink when available) without modifying
# ${BLOOD_HOME}/default for sibling worktrees, then refreshes any stale embedded files.
# Falls back to `./update.sh --no-toolchain` (or `./update.sh` when no matching compiler is
# installed yet) if neither the current nor primary checkout has a complete, version-matching
# `blood/pkg`, `blood/vendor/psychoscript`, and `blood/package.lock`.
set -euo pipefail
blood_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_dir="$(cd "$blood_dir/.." && pwd)"
cd "$blood_dir"

active_tmp=""
cleanup_tmp() {
  [ -n "${active_tmp:-}" ] && rm -rf "$active_tmp" || true
}
trap cleanup_tmp EXIT
trap 'cleanup_tmp; trap - INT; kill -INT $$' INT
trap 'cleanup_tmp; trap - TERM; kill -TERM $$' TERM

main_repo="$(git -C "$repo_dir" worktree list --porcelain | sed -n '1s/^worktree //p')"
main_blood="$main_repo/blood"
required_pkgs=(bsqlite html http image regex schedule tar tls verify walk watch yaml zip ui_desktop)

read_version() {
  "$1" --version 2>/dev/null | awk 'NR == 1 { print $2 }'
}

is_semver() {
  printf '%s' "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$'
}

want_version=""
has_installed_blood=0
case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*)
    root="${BLOOD_HOME:-$(cygpath -u "$LOCALAPPDATA")/Programs/Blood}"
    blood_bin="$root/bin/blood.exe"
    cur_ver=""
    [ -x "$blood_bin" ] && cur_ver="$(read_version "$blood_bin" || true)"
    if [ -n "${BLOOD_VERSION:-}" ]; then
      want_version="$BLOOD_VERSION"
      [ -x "$blood_bin" ] && [ "$cur_ver" = "$BLOOD_VERSION" ] && has_installed_blood=1
    elif [ -x "$blood_bin" ] && is_semver "$cur_ver"; then
      want_version="$cur_ver"
      has_installed_blood=1
    fi
    ;;
  *)
    root="${BLOOD_HOME:-$HOME/.blood}"
    blood_bin="$root/default/blood"
    if [ -n "${BLOOD_VERSION:-}" ]; then
      want_version="$BLOOD_VERSION"
      if [ -x "$root/toolchains/v$BLOOD_VERSION/blood" ]; then
        has_installed_blood=1
      elif [ -x "$blood_bin" ] && [ "$(read_version "$blood_bin" || true)" = "$BLOOD_VERSION" ]; then
        has_installed_blood=1
      fi
    elif [ -x "$blood_bin" ]; then
      cur_ver="$(read_version "$blood_bin" || true)"
      if is_semver "$cur_ver"; then
        want_version="$cur_ver"
        has_installed_blood=1
      fi
    elif command -v blood >/dev/null 2>&1; then
      cur_ver="$(read_version "$(command -v blood)" || true)"
      is_semver "$cur_ver" && want_version="$cur_ver"
    fi
    ;;
esac

pkg_complete() {
  local dir="$1"
  [ -f "$dir/.blood-version" ] || return 1
  if [ -n "$want_version" ] && [ "$(cat "$dir/.blood-version" 2>/dev/null || true)" != "$want_version" ]; then
    return 1
  fi
  local name
  for name in "${required_pkgs[@]}"; do
    [ -d "$dir/$name" ] || return 1
  done
  if [ -f "$dir/.blood-manifest" ]; then
    while IFS= read -r name; do
      [ -z "$name" ] || [ -d "$dir/$name" ] || return 1
    done < "$dir/.blood-manifest"
  fi
  return 0
}

vendor_complete() {
  [ -e "$1/psychoscript/.git" ]
}

copy_tree_atomic() {
  local src="$1" dst="$2"
  local parent base tmp
  parent="$(dirname "$dst")"
  base="$(basename "$dst")"
  mkdir -p "$parent"
  tmp="$parent/.${base}.tmp.$$"
  active_tmp="$tmp"
  rm -rf "$tmp"
  if ! cp -cR "$src" "$tmp" 2>/dev/null; then
    rm -rf "$tmp"
    if ! cp -a --reflink=auto "$src" "$tmp" 2>/dev/null; then
      rm -rf "$tmp"
      cp -R "$src" "$tmp"
    fi
  fi
  rm -rf "$dst"
  mv "$tmp" "$dst"
  active_tmp=""
}

run_embeds() {
  local pids=() script failed=0 pid
  for script in config_core/embed.sh prompts/embed.sh builtin_files/embed.sh drawing_fonts/embed.sh desktop_kit/embed.sh; do
    "$script" &
    pids+=("$!")
  done
  for pid in "${pids[@]}"; do
    wait "$pid" || failed=1
  done
  return "$failed"
}

if pkg_complete pkg && vendor_complete vendor && [ -f package.lock ]; then
  run_embeds
  echo "Blood worktree already populated${want_version:+ (v$want_version)}"
elif [ -n "$main_repo" ] && [ "$main_blood" != "$blood_dir" ] &&
  pkg_complete "$main_blood/pkg" && vendor_complete "$main_blood/vendor" &&
  { [ -f "$main_blood/package.lock" ] || { pkg_complete pkg && [ -f package.lock ]; }; }; then
  copied_pkg=0
  if ! pkg_complete pkg; then
    copy_tree_atomic "$main_blood/pkg" pkg
    copied_pkg=1
  fi
  if [ -f "$main_blood/package.lock" ] && { [ ! -f package.lock ] || [ "$copied_pkg" -eq 1 ]; }; then
    copy_tree_atomic "$main_blood/package.lock" package.lock
  fi
  if ! vendor_complete vendor; then
    copy_tree_atomic "$main_blood/vendor" vendor
  fi
  for rel in \
    builtin_files/src/bundled.blood \
    config_core/src/bundled.blood \
    prompts/src/bundled.blood \
    drawing_fonts/src/noto_sans.blood \
    desktop_kit/src/inter.blood; do
    if [ ! -e "$rel" ] && [ -e "$main_blood/$rel" ]; then
      copy_tree_atomic "$main_blood/$rel" "$rel"
      stamp="$(dirname "$rel")/.$(basename "$rel").sha256"
      if [ -f "$main_blood/$stamp" ] && [ ! -e "$stamp" ]; then
        cp -p "$main_blood/$stamp" "$stamp"
      fi
    fi
  done
  run_embeds
  echo "Bootstrapped Blood worktree from $main_blood"
elif [ "$has_installed_blood" -eq 1 ]; then
  exec ./update.sh --no-toolchain
else
  exec ./update.sh
fi
