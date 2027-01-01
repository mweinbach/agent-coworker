#!/usr/bin/env bash
# Runs the scoped Blood check, lint, and test commands over first-party packages in
# `workspace.blood` (excluding `vendor/` and `pkg/`).
# Usage: ./check.sh [check|lint|test|all] [options] [--] [extra blood args]
# Options:
#   --pkg, -p NAME    Limit `lint` / `test` to NAME (repeatable; trailing `/` and `blood/` allowed).
#   --changed [BASE]  Limit `lint` / `test` to packages changed since BASE (default: HEAD, including
#                     uncommitted and untracked files) plus their transitive reverse-deps. Falls
#                     back to all first-party packages when workspace-wide files change.
#   --direct          With --changed, skip transitive reverse-deps (fast inner loop).
#   --shard I/N       Run the I-th of N LPT-packed test parts (1 <= I <= N).
#   --no-batch        Keep each package in its own test invocation.
#   --dry-run         Print the selected commands without running `blood`.
#
# Tests run sequentially in small batches. A single `blood test` over all of them needs more than 40 GB of
# memory, and running multiple `blood test` processes concurrently is slower on Blood 0.0.26 because
# `blood test` already uses `BLOOD_JOBS` internally and contends on `~/.cache/blood/v1` (measured on
# a 32-core M3 Ultra across four ~32s-CI packages: 53.4s sequential vs 71.0s with 4 `--slot`s and
# 106.4s sharing the default store).
#
# With a folder as its target `blood test` also runs every test that uses that folder, so we name the
# files that have tests. Do not pass `src/lib.blood`: Blood compiles every reverse-dep of that module
# (host_path: 209s / 10 GB for one inline test; `*_tests.blood` in the same package was 1.7s).
# `--shard I/N` packs by measured `blood test` seconds in `test_costs.txt`, not test-file line count.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

mode="all"
if [ $# -gt 0 ]; then
  case "$1" in
    check|lint|test|all)
      mode="$1"
      shift
      ;;
  esac
fi

pkgs=()
while IFS= read -r dir; do
  [ -n "$dir" ] && pkgs+=("$dir")
done < <(./packages.sh)

is_first_party() {
  local want="$1" d
  for d in "${pkgs[@]}"; do
    [ "$d" = "$want" ] && return 0
  done
  return 1
}

normalize_pkg() {
  local raw="$1"
  raw="${raw#./}"
  raw="${raw#blood/}"
  raw="${raw%/}"
  printf '%s/\n' "$raw"
}

shard=1
shards=1
use_changed=0
changed_base="HEAD"
direct_only=0
dry_run=0
batch_size=4
selected_pkgs=()
extra_args=()

while [ $# -gt 0 ]; do
  case "$1" in
    --shard)
      [ $# -ge 2 ] || { echo "usage: ./check.sh test --shard I/N, with I from 1 to N" >&2; exit 2; }
      shard="${2%/*}"
      shards="${2#*/}"
      shift 2
      if ! [[ "$shard" =~ ^[1-9][0-9]*$ && "$shards" =~ ^[1-9][0-9]*$ ]] || [ "$shard" -gt "$shards" ]; then
        echo "usage: ./check.sh test --shard I/N, with I from 1 to N" >&2
        exit 2
      fi
      ;;
    --pkg|-p)
      [ $# -ge 2 ] || { echo "usage: --pkg NAME" >&2; exit 2; }
      norm="$(normalize_pkg "$2")"
      if ! is_first_party "$norm"; then
        echo "unknown first-party Blood package: $2" >&2
        exit 2
      fi
      selected_pkgs+=("$norm")
      shift 2
      ;;
    --pkg=*)
      norm="$(normalize_pkg "${1#--pkg=}")"
      if ! is_first_party "$norm"; then
        echo "unknown first-party Blood package: ${1#--pkg=}" >&2
        exit 2
      fi
      selected_pkgs+=("$norm")
      shift
      ;;
    --changed)
      use_changed=1
      if [ $# -ge 2 ] && [[ "$2" != -* ]]; then
        changed_base="$2"
        shift 2
      else
        shift
      fi
      ;;
    --changed=*)
      use_changed=1
      changed_base="${1#--changed=}"
      shift
      ;;
    --direct)
      direct_only=1
      shift
      ;;
    --no-batch)
      batch_size=1
      shift
      ;;
    --dry-run)
      dry_run=1
      shift
      ;;
    -h|--help)
      sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    --)
      shift
      while [ $# -gt 0 ]; do extra_args+=("$1"); shift; done
      ;;
    *)
      extra_args+=("$1")
      shift
      ;;
  esac
done

# Computes transitive reverse-deps over first-party `*/package.blood` files without Python or bash 4.
expand_rdeps() {
  local seeds_file="$1"
  awk '
    FNR == NR {
      sub(/\/$/, "", $0)
      if ($0 != "") {
        seen[$0] = 1
        q[++qt] = $0
      }
      next
    }
    FNR == 1 {
      pkg = FILENAME
      sub(/\/package\.blood$/, "", pkg)
      first_party[pkg] = 1
    }
    /Dep[[:space:]]*\{/ {
      line = $0
      if (line ~ /source:[[:space:]]*\.(Blood|Git)([^A-Za-z0-9_]|$)/) next
      if (match(line, /name:[[:space:]]*"[^"]+"/)) {
        dep = substr(line, RSTART, RLENGTH)
        sub(/^name:[[:space:]]*"/, "", dep)
        sub(/"$/, "", dep)
        if (dep != "" && dep != pkg) {
          k = dep SUBSEP pkg
          if (!(k in edge)) {
            edge[k] = 1
            rcnt[dep]++
            rdep[dep, rcnt[dep]] = pkg
          }
        }
      }
    }
    END {
      qh = 1
      while (qh <= qt) {
        cur = q[qh++]
        n = rcnt[cur] + 0
        for (i = 1; i <= n; i++) {
          nxt = rdep[cur, i]
          if ((nxt in first_party) && !(nxt in seen)) {
            seen[nxt] = 1
            q[++qt] = nxt
          }
        }
      }
      for (p in seen) {
        printf "%s/\n", p
      }
    }
  ' "$seeds_file" "${pkgs[@]/%/package.blood}" | sort
}

resolve_changed_pkgs() {
  local repo_root changed_all=0 file pkg crate_name reader
  repo_root="$(git rev-parse --show-toplevel)"
  local tmp_seeds
  tmp_seeds="$(mktemp)"
  trap 'rm -f "${tmp_seeds:-}"' RETURN

  while IFS= read -r file; do
    [ -n "$file" ] || continue
    case "$file" in
      blood/workspace.blood|blood/package.lock|blood/packages.sh|blood/check.sh|blood/update.sh|blood/pkg/*|blood/vendor/*)
        changed_all=1
        break
        ;;
      blood/*/*)
        pkg="${file#blood/}"
        pkg="${pkg%%/*}/"
        if is_first_party "$pkg"; then
          printf '%s\n' "$pkg" >>"$tmp_seeds"
        fi
        ;;
      config/*)
        printf 'config_core/\n' >>"$tmp_seeds"
        ;;
      prompts/*)
        printf 'prompts/\n' >>"$tmp_seeds"
        ;;
      skills/*|workflows/*)
        printf 'builtin_files/\n' >>"$tmp_seeds"
        ;;
      crates/cowork-protocol/src/ws_jsonrpc_schema.json)
        printf 'protocol_schema/\n' >>"$tmp_seeds"
        ;;
      crates/cowork-office/tests/fixtures/*)
        printf 'office_fixtures/\n' >>"$tmp_seeds"
        ;;
      crates/*/tests/fixtures/interop/*)
        printf 'interop/\n' >>"$tmp_seeds"
        local crate_name="${file#crates/}"
        crate_name="${crate_name%%/*}"
        (grep -rlF --include='*.blood' "../crates/$crate_name/tests/fixtures/interop" . 2>/dev/null || true) \
          | sed -n 's|^\./\([^/]*\)/.*|\1/|p' | sort -u | while IFS= read -r reader; do
            is_first_party "$reader" && printf '%s\n' "$reader" >>"$tmp_seeds"
          done
        ;;
    esac
  done < <(
    {
      git -C "$repo_root" -c core.quotepath=false diff --name-only --no-renames "$changed_base" --
      git -C "$repo_root" -c core.quotepath=false ls-files --others --exclude-standard
    } | sort -u
  )

  if [ "$changed_all" -eq 1 ]; then
    printf '%s\n' "${pkgs[@]}"
    return 0
  fi
  if [ ! -s "$tmp_seeds" ]; then
    return 0
  fi
  sort -u "$tmp_seeds" -o "$tmp_seeds"
  if [ "$direct_only" -eq 1 ]; then
    cat "$tmp_seeds"
  else
    expand_rdeps "$tmp_seeds"
  fi
}

target_pkgs=()
if [ "$use_changed" -eq 1 ] || [ "${#selected_pkgs[@]}" -gt 0 ]; then
  tmp_sel="$(mktemp)"
  if [ "${#selected_pkgs[@]}" -gt 0 ]; then
    printf '%s\n' "${selected_pkgs[@]}" >>"$tmp_sel"
  fi
  if [ "$use_changed" -eq 1 ]; then
    if ! git rev-parse --verify "${changed_base}^{commit}" >/dev/null 2>&1; then
      rm -f "$tmp_sel"
      echo "unknown git ref for --changed: $changed_base" >&2
      exit 2
    fi
    resolve_changed_pkgs >>"$tmp_sel"
  fi
  while IFS= read -r dir; do
    [ -n "$dir" ] && target_pkgs+=("$dir")
  done < <(sort -u "$tmp_sel")
  rm -f "$tmp_sel"
  if [ "${#target_pkgs[@]}" -eq 0 ] && { [ "$mode" = "lint" ] || [ "$mode" = "test" ]; }; then
    echo "No Blood packages affected (base: $changed_base)."
    exit 0
  fi
else
  target_pkgs=("${pkgs[@]}")
fi

# run_tests owns the current batch and failure list. Keep a single compiler alive
# for several small suites, without changing shard assignment or file order.
flush_tests() {
  [ "${#files[@]}" -gt 0 ] || return 0
  echo "== ${batch[*]}"
  if [ "$dry_run" -eq 1 ]; then
    printf 'blood test'
    printf ' %s' "${files[@]}" --timeout 120 ${extra_args[@]+"${extra_args[@]}"}
    printf '\n'
  else
    # Some tests change files thousands of times, which takes longer than the default 30 seconds.
    blood test "${files[@]}" --timeout 120 ${extra_args[@]+"${extra_args[@]}"} </dev/null || failed+=("${batch[*]}")
  fi
  files=()
  batch=()
}

run_tests() {
  if [ "${#target_pkgs[@]}" -eq 0 ]; then
    echo "No Blood packages selected for test."
    return 0
  fi

  local tmp_dir tmp_files tmp_list
  tmp_dir="$(mktemp -d)"
  trap 'rm -rf "${tmp_dir:-}"' RETURN
  tmp_files="$tmp_dir/test_files.txt"
  tmp_list="$tmp_dir/weighted.txt"

  # Single-pass test-file discovery across selected packages; exclude `*/src/lib.blood` because
  # targeting a package root compiles every importer of the package.
  ((grep -rlE --include='*.blood' '^test "' "${target_pkgs[@]}" || true) \
    | grep -v '/src/lib\.blood$' || true) \
    | sort >"$tmp_files"

  if [ ! -s "$tmp_files" ]; then
    echo "No Blood test files found in selected packages."
    return 0
  fi

  # Compute package weights in a single awk pass over `test_costs.txt` + discovered files, only
  # counting lines for packages absent from `test_costs.txt`.
  awk '
    FNR == NR {
      if ($1 ~ /^[0-9]+$/ && $2 != "") cost[$2] = $1 + 0
      next
    }
    {
      d = $0
      sub(/\/.*/, "/", d)
      has_tests[d] = 1
      files[d] = (d in files) ? (files[d] "\n" $0) : $0
    }
    END {
      for (d in has_tests) {
        if (cost[d] > 0) {
          printf "%d %s %d\n", cost[d], d, (cost[d] <= 15)
        } else {
          n = split(files[d], arr, "\n")
          lines = 0
          for (i = 1; i <= n; i++) {
            while ((getline _ < arr[i]) > 0) lines++
            close(arr[i])
          }
          printf "%d %s 0\n", int(lines / 50) + 8, d
        }
      }
    }
  ' test_costs.txt "$tmp_files" | sort -k1,1nr -k2 >"$tmp_list"

  # Split sorted discovered files into per-package lists once so we do not re-run grep per package;
  # close each handle as the package prefix changes so BSD awk never hits its open-file limit.
  awk -v out="$tmp_dir" '
    {
      d = $0
      sub(/\/.*/, "", d)
      if (d != prev) {
        if (prev != "") close(f)
        prev = d
        f = out "/pkg_" d ".txt"
      }
      print $0 > f
    }
    END {
      if (prev != "") close(f)
    }
  ' "$tmp_files"

  local weight dir small part i key file load=() failed=() files=() batch=()
  # Preserve per-package semantics for filters, --failed, -x and other custom runs.
  if [ "${#extra_args[@]}" -gt 0 ]; then batch_size=1; fi
  # Heavy compiles first, each to the part with the least so far. `test_costs.txt` is wall-clock on
  # GitHub ubuntu-24.04; line count is only a stand-in for packages not listed there.
  while read -r weight dir small; do
    part=0
    for ((i = 1; i < shards; i++)); do
      if [ "${load[i]:-0}" -lt "${load[part]:-0}" ]; then part=$i; fi
    done
    load[part]=$((${load[part]:-0} + weight))
    [ $((part + 1)) -eq "$shard" ] || continue
    key="${dir%/}"
    if [ "$small" -eq 0 ]; then flush_tests; fi
    batch+=("$dir")
    while IFS= read -r file; do
      [ -n "$file" ] && files+=("$file")
    done <"$tmp_dir/pkg_${key}.txt"
    if [ "$small" -eq 0 ] || [ "${#batch[@]}" -ge "$batch_size" ]; then flush_tests; fi
  done <"$tmp_list"
  flush_tests

  if [ "${#failed[@]}" -gt 0 ]; then
    echo "Failed test batches (use --no-batch to isolate): ${failed[*]}" >&2
    return 1
  fi
}

# These functions of `std.path` only know paths with `/`, also on Windows.
check_paths() {
  [ "${#target_pkgs[@]}" -gt 0 ] || return 0
  local found
  found="$(grep -rnE --include='*.blood' --exclude='*_tests.blood' 'std\.path\.(is_abs|join|parent|file_name|extension|normalize|relative)\(' "${target_pkgs[@]}" | grep -vE '^(config|host_path)/' || true)"
  [ -z "$found" ] || { printf '%s\nUse host_path or config instead: std.path has no Windows paths.\n' "$found" >&2; return 1; }
}

run_check() {
  if [ "$dry_run" -eq 1 ]; then
    printf 'blood check --all-errors'
    printf ' %s' ${extra_args[@]+"${extra_args[@]}"}
    printf '\n'
  else
    blood check --all-errors ${extra_args[@]+"${extra_args[@]}"}
  fi
}

run_lint() {
  if [ "${#target_pkgs[@]}" -eq 0 ]; then
    echo "No Blood packages selected for lint."
    return 0
  fi
  if [ "$dry_run" -eq 1 ]; then
    printf 'blood lint'
    printf ' %s' "${target_pkgs[@]}" ${extra_args[@]+"${extra_args[@]}"}
    printf '\n'
  else
    check_paths
    blood lint "${target_pkgs[@]}" ${extra_args[@]+"${extra_args[@]}"}
  fi
}

case "$mode" in
  check)
    run_check
    ;;
  lint)
    run_lint
    ;;
  test)
    run_tests
    ;;
  all)
    run_check
    run_lint
    run_tests
    ;;
  *)
    echo "usage: ./check.sh [check|lint|test|all] [args...]" >&2
    exit 2
    ;;
esac
