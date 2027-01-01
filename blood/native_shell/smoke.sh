#!/usr/bin/env bash
# Shows a page in a real window, moves the buttons of a window, and reads a photo of a phone, which `blood test` can't do: WebKit needs the main thread of its process.
# Usage: ./smoke.sh, on a Mac with someone logged in or on a CI runner. It moves the mouse for a few seconds, so leave it alone.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

out="$(mktemp -d)"
server=
trap '[ -z "$server" ] || kill "$server" 2>/dev/null; rm -rf "$out"' EXIT
clang -std=c11 -fobjc-arc -Wall -Wextra -Werror src/c/mac.m src/c/pages_mac.m smoke/pages.m \
  -framework AppKit -framework CoreGraphics -framework Foundation -framework ImageIO -framework QuartzCore -framework UserNotifications -framework WebKit -o "$out/pages"
python3 smoke/server.py >"$out/port" &
server=$!
for _ in $(seq 50); do [ -s "$out/port" ] && break; sleep 0.1; done
"$out/pages" "$(cat "$out/port")" smoke/photo.heic
