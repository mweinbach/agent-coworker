#!/usr/bin/env bash
# Runs the scoped Blood check, lint, and test commands over every first-party package in
# `workspace.blood` (excluding `vendor/` and `pkg/`).
# Usage: ./check.sh [check|lint|test|all] [extra args]
#        ./check.sh test --shard 2/6 [extra args]
#
# Tests run one package at a time. A single `blood test` over all of them needs more than 40 GB of memory. With a
# folder as its target it also runs every test that uses that folder, so we name the files that have tests. Do not
# pass `src/lib.blood`: Blood compiles every reverse-dep of that module (host_path: 209s / 10 GB for one inline
# test; `*_tests.blood` in the same package was 1.7s). `--shard I/N` runs the I-th of N parts, which CI does side
# by side. Each test is in exactly one part. Parts are packed by measured `blood test` seconds in `test_costs.txt`,
# not test-file line count (line count gave five ~73k-line parts whose wall times were 8 min and 29 min).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

mode="${1:-all}"
if [ $# -gt 0 ]; then shift; fi

pkgs=()
while IFS= read -r dir; do
  [ -n "$dir" ] && pkgs+=("$dir")
done < <(./packages.sh)

shard=1 shards=1
if [ "${1:-}" = "--shard" ]; then
  shard="${2%/*}" shards="${2#*/}"
  shift 2
  if ! [[ "$shard" =~ ^[1-9][0-9]*$ && "$shards" =~ ^[1-9][0-9]*$ ]] || [ "$shard" -gt "$shards" ]; then
    echo "usage: ./check.sh test --shard I/N, with I from 1 to N" >&2
    exit 2
  fi
fi

# Measured `blood test` seconds for `$1` (a package dir with trailing slash), or 0 if unknown.
pkg_cost() {
  awk -v d="$1" '$1 ~ /^[0-9]+$/ && $2 == d { print $1; found=1; exit } END { if (!found) print 0 }' test_costs.txt
}

run_tests() {
  local dir file lines cost weight part i load=() failed=()
  # Heavy compiles first, each to the part with the least so far. `test_costs.txt` is wall-clock on
  # GitHub ubuntu-24.04; line count is only a stand-in for packages not listed there.
  while read -r weight dir; do
    part=0
    for ((i = 1; i < shards; i++)); do
      if [ "${load[i]:-0}" -lt "${load[part]:-0}" ]; then part=$i; fi
    done
    load[part]=$((${load[part]:-0} + weight))
    [ $((part + 1)) -eq "$shard" ] || continue
    local files=()
    while IFS= read -r file; do
      # Package root as a test target compiles every importer of the package.
      case "$file" in */src/lib.blood) continue ;; esac
      files+=("$file")
    done < <(grep -rlE --include='*.blood' '^test "' "$dir" | sort)
    [ "${#files[@]}" -gt 0 ] || continue
    echo "== $dir"
    # Some tests change files thousands of times, which takes a small machine longer than the usual 30 seconds.
    blood test "${files[@]}" --timeout 120 "$@" </dev/null || failed+=("$dir")
  done < <(
    for dir in "${pkgs[@]}"; do
      lines="$(grep -rlE --include='*.blood' '^test "' "$dir" | tr '\n' '\0' | xargs -0 cat | wc -l || true)"
      [ "$lines" -gt 0 ] || continue
      cost="$(pkg_cost "$dir")"
      if [ "$cost" -gt 0 ]; then weight="$cost"; else weight=$((lines / 50 + 8)); fi
      echo "$weight $dir"
    done | sort -k1,1nr -k2
  )
  if [ "${#failed[@]}" -gt 0 ]; then
    echo "Tests failed in: ${failed[*]}" >&2
    return 1
  fi
}

# These functions of `std.path` only know paths with `/`, also on Windows.
check_paths() {
  local found
  found="$(grep -rnE --include='*.blood' --exclude='*_tests.blood' 'std\.path\.(is_abs|join|parent|file_name|extension|normalize|relative)\(' "${pkgs[@]}" | grep -vE '^(config|host_path)/' || true)"
  [ -z "$found" ] || { printf '%s\nUse host_path or config instead: std.path has no Windows paths.\n' "$found" >&2; return 1; }
}

case "$mode" in
  check)
    blood check --all-errors "$@"
    ;;
  lint)
    check_paths
    blood lint "${pkgs[@]}" "$@"
    ;;
  test)
    run_tests "$@"
    ;;
  all)
    blood check --all-errors "$@"
    check_paths
    blood lint "${pkgs[@]}" "$@"
    run_tests "$@"
    ;;
  *)
    echo "usage: ./check.sh [check|lint|test|all] [args...]" >&2
    exit 2
    ;;
esac
