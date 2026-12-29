#!/usr/bin/env bash
# Fast, offline-first Blood bootstrap for a git worktree: copies gitignored Blood artifacts from
# the primary worktree (using APFS clonefile or reflink when available) without modifying
# ${BLOOD_HOME}/default for sibling worktrees, then refreshes any stale embedded files.
# Falls back to `./update.sh --no-toolchain` if the primary checkout does not have `blood/pkg` or
# `blood/vendor` yet.
set -euo pipefail
blood_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_dir="$(cd "$blood_dir/.." && pwd)"
cd "$blood_dir"

main_repo="$(git -C "$repo_dir" worktree list --porcelain | sed -n '1s/^worktree //p')"
main_blood="$main_repo/blood"

copy_tree() {
  local src="$1" dst="$2"
  mkdir -p "$(dirname "$dst")"
  if cp -cR "$src" "$dst" 2>/dev/null; then
    return 0
  fi
  rm -rf "$dst"
  if cp -a --reflink=auto "$src" "$dst" 2>/dev/null; then
    return 0
  fi
  rm -rf "$dst"
  cp -R "$src" "$dst"
}

if [ -n "$main_repo" ] && [ "$main_blood" != "$blood_dir" ] && [ -d "$main_blood/pkg" ] && [ -d "$main_blood/vendor/psychoscript" ]; then
  for rel in pkg vendor package.lock \
    builtin_files/src/bundled.blood \
    config_core/src/bundled.blood \
    prompts/src/bundled.blood \
    drawing_fonts/src/noto_sans.blood \
    desktop/src/inter.blood; do
    if [ ! -e "$rel" ] && [ -e "$main_blood/$rel" ]; then
      copy_tree "$main_blood/$rel" "$rel"
      stamp="$(dirname "$rel")/.$(basename "$rel").sha256"
      if [ -f "$main_blood/$stamp" ] && [ ! -e "$stamp" ]; then
        cp -p "$main_blood/$stamp" "$stamp"
      fi
    fi
  done
  # Regenerate any embedded file whose inputs changed relative to the copied artifact (parallel;
  # each embed.sh is incremental and avoids rewriting unchanged outputs).
  pids=()
  for script in config_core/embed.sh prompts/embed.sh builtin_files/embed.sh drawing_fonts/embed.sh desktop/embed.sh; do
    "$script" &
    pids+=("$!")
  done
  failed=0
  for pid in "${pids[@]}"; do
    wait "$pid" || failed=1
  done
  [ "$failed" -eq 0 ] || exit 1
  echo "Bootstrapped Blood worktree from $main_blood"
else
  exec ./update.sh --no-toolchain
fi
