#!/usr/bin/env bash
# Runs the scoped Blood check, lint, and test commands over every first-party package in
# `workspace.blood` (excluding `vendor/` and `pkg/`).
# Usage: ./check.sh [check|lint|test|all] [-- extra args]
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

mode="${1:-all}"
if [ $# -gt 0 ]; then shift; fi

pkgs=()
while IFS= read -r dir; do
  [ -n "$dir" ] && pkgs+=("$dir")
done < <(./packages.sh)

case "$mode" in
  check)
    blood check --all-errors "$@"
    ;;
  lint)
    blood lint "${pkgs[@]}" "$@"
    ;;
  test)
    blood test "${pkgs[@]}" "$@"
    ;;
  all)
    blood check --all-errors "$@"
    blood lint "${pkgs[@]}" "$@"
    blood test "${pkgs[@]}" "$@"
    ;;
  *)
    echo "usage: ./check.sh [check|lint|test|all] [args...]" >&2
    exit 2
    ;;
esac
