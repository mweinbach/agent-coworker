#!/usr/bin/env bash
# Writes src/inter.blood, the cuts of Inter that the interface uses. Blood can't embed a file, so the bytes
# become literals. Git ignores the result. The fonts are the ones the Rust desktop ships, under fonts/LICENSE-Inter.txt.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")"

sha_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi | awk '{print $1}'
}

stamp="src/.inter.blood.sha256"
fonts=(fonts/Inter-Regular.ttf fonts/Inter-Medium.ttf fonts/Inter-SemiBold.ttf fonts/Inter-Italic.ttf fonts/Inter-SemiBoldItalic.ttf)
want_hash="$({ printf '%s\n' embed.sh "${fonts[@]}"; cat embed.sh "${fonts[@]}"; } | sha_stdin)"
if [ "${COWORK_EMBED_FORCE:-0}" != "1" ] && [ -f src/inter.blood ] && [ -f "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null || true)" = "$want_hash" ]; then
  exit 0
fi

{
  echo "// Written by embed.sh. Don't edit."
  echo "namespace desktop"
  for style in "REGULAR Regular" "MEDIUM Medium" "SEMIBOLD SemiBold" "ITALIC Italic" "SEMIBOLD_ITALIC SemiBoldItalic"; do
    read -r name file <<<"$style"
    file=fonts/Inter-$file.ttf
    printf '\nconst INTER_%s: [u8; %d] = b"' "$name" "$(wc -c <"$file")"
    od -An -v -tx1 <"$file" | tr -cd '0-9a-f' | sed 's/../\\x&/g'
    printf '"\n'
  done
} >src/inter.blood.tmp
if cmp -s src/inter.blood.tmp src/inter.blood 2>/dev/null; then
  rm -f src/inter.blood.tmp
else
  mv src/inter.blood.tmp src/inter.blood
fi
printf '%s\n' "$want_hash" >"$stamp"
