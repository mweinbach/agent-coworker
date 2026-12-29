#!/usr/bin/env bash
# Fast, offline-first Blood bootstrap for a git worktree: copies gitignored Blood artifacts from
# the primary worktree (using APFS clonefile or reflink when available) without modifying
# ${BLOOD_HOME}/default for sibling worktrees, then refreshes any stale embedded files.
# Falls back to `./update.sh --no-toolchain` if neither the current nor primary checkout has a
# complete, version-matching `blood/pkg` and `blood/vendor/psychoscript`.
set -euo pipefail
blood_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_dir="$(cd "$blood_dir/.." && pwd)"
cd "$blood_dir"

main_repo="$(git -C "$repo_dir" worktree list --porcelain | sed -n '1s/^worktree //p')"
main_blood="$main_repo/blood"
required_pkgs=(bsqlite html http image regex schedule tar tls verify walk watch yaml zip ui_desktop)

want_version=""
root="${BLOOD_HOME:-$HOME/.blood}"
if [ -n "${BLOOD_VERSION:-}" ]; then
  want_version="$BLOOD_VERSION"
elif [ -x "$root/default/blood" ]; then
  want_version="$("$root/default/blood" --version 2>/dev/null | awk 'NR == 1 { print $2 }' || true)"
elif command -v blood >/dev/null 2>&1; then
  want_version="$(blood --version 2>/dev/null | awk 'NR == 1 { print $2 }' || true)"
fi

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
}

run_embeds() {
  local pids=() script failed=0 pid
  for script in config_core/embed.sh prompts/embed.sh builtin_files/embed.sh drawing_fonts/embed.sh desktop/embed.sh; do
    "$script" &
    pids+=("$!")
  done
  for pid in "${pids[@]}"; do
    wait "$pid" || failed=1
  done
  return "$failed"
}

if pkg_complete pkg && vendor_complete vendor; then
  run_embeds
  echo "Blood worktree already populated${want_version:+ (v$want_version)}"
elif [ -n "$main_repo" ] && [ "$main_blood" != "$blood_dir" ] && pkg_complete "$main_blood/pkg" && vendor_complete "$main_blood/vendor"; then
  if ! pkg_complete pkg; then
    copy_tree_atomic "$main_blood/pkg" pkg
    if [ -f "$main_blood/package.lock" ]; then
      copy_tree_atomic "$main_blood/package.lock" package.lock
    fi
  fi
  if ! vendor_complete vendor; then
    copy_tree_atomic "$main_blood/vendor" vendor
  fi
  for rel in \
    builtin_files/src/bundled.blood \
    config_core/src/bundled.blood \
    prompts/src/bundled.blood \
    drawing_fonts/src/noto_sans.blood \
    desktop/src/inter.blood; do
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
else
  exec ./update.sh --no-toolchain
fi
