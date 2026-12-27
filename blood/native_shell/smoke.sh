#!/usr/bin/env bash
# Shows a page in a real window, which `blood test` can't do: WebKit needs the main thread of its process.
# Usage: ./smoke.sh, on a Mac with someone logged in or on a CI runner
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

out="$(mktemp -d)"
server=
trap '[ -z "$server" ] || kill "$server" 2>/dev/null; rm -rf "$out"' EXIT
clang -std=c11 -fobjc-arc -Wall -Wextra -Werror src/c/mac.m src/c/pages_mac.m smoke/pages.m \
  -framework AppKit -framework Foundation -framework QuartzCore -framework WebKit -o "$out/pages"
python3 smoke/server.py >"$out/port" &
server=$!
for _ in $(seq 50); do [ -s "$out/port" ] && break; sleep 0.1; done
"$out/pages" "$(cat "$out/port")"
