#!/usr/bin/env bash
# Prints every first-party Blood package directory (trailing slash), derived from
# `workspace.blood` so `ci.yml`, tests, and docs don't repeat the list by hand.
# Excludes vendored/staged upstream packages (`vendor/*`, `pkg/*`).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

awk '
  /"/ {
    line = $0
    sub(/^[[:space:]]*"/, "", line)
    sub(/".*$/, "", line)
    if (line != "" && line !~ /^vendor\// && line !~ /^pkg\// && line !~ /\*/) {
      printf "%s/\n", line
    }
  }
' workspace.blood
