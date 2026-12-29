#!/usr/bin/env bash
# Draws a page with the real helper, which `blood test` can't do: WebKit needs the main thread of its process.
# Usage: ./smoke.sh, on a Mac with someone logged in or on a CI runner
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
blood build html_preview_alone.main -o "$out/preview" --dev

# A color, a script, an image inside the page, and some that would need the network or a file.
page='<!doctype html><html><body style=\"margin:0;background:#ff0000\"><div style=\"height:600px\"></div><img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==\"><img src=\"https://example.com/a.png\"><img src=\"file:///etc/hosts\"><iframe srcdoc=\"<script>parent.console.log(typeof RTCPeerConnection)</script>\"></iframe><script>console.log(\"half \\ud83d\", typeof RTCPeerConnection);fetch(\"https://example.com/\").then(function(){console.log(\"ONLINE\")},function(){console.log(\"offline\")})</script></body></html>'
printf '{"html":"%s","width":400,"captureScreenshot":true,"measureWidths":[320,728],"timeoutMs":20000}\n' "$page" \
  | "$out/preview" >"$out/answer.json"

python3 - "$out/answer.json" <<'PY'
import base64, json, struct, sys

a = json.load(open(sys.argv[1]))
shown = {k: v for k, v in a.items() if k != "screenshotBase64"}
print(json.dumps(shown, ensure_ascii=False))
assert "error" not in a, a
assert a["width"] == 400 and 600 <= a["contentHeight"] <= 1000 and a["capturedHeight"] == a["contentHeight"]
assert [w for w, _ in a["heights"]] == [320, 728] and all(h >= 600 for _, h in a["heights"])
assert a["missingImages"] == ["https://example.com/a.png", "file:///etc/hosts"]
said = [m["text"] for m in a["consoleMessages"]]
assert "offline" in said and "ONLINE" not in said, said
assert "undefined" in said and any(t.startswith("half") and t.endswith("undefined") for t in said), said
png = base64.b64decode(a["screenshotBase64"])
assert png[:4] == b"\x89PNG"
assert struct.unpack(">II", png[16:24]) == (a["screenshotWidth"], a["screenshotHeight"])
assert a["screenshotWidth"] % 400 == 0
PY
