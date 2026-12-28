#!/usr/bin/env bash
# Writes src/inter.blood, the cuts of Inter that the interface uses. Blood can't embed a file, so the bytes
# become literals. Git ignores the result. The fonts are the ones the Rust desktop ships, under fonts/LICENSE-Inter.txt.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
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
mv src/inter.blood.tmp src/inter.blood
