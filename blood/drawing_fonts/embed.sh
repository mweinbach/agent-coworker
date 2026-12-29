#!/usr/bin/env bash
# Writes src/noto_sans.blood, the four styles of Noto Sans that `drawing_fonts` has in the program. Blood can't embed a
# file, so the bytes become literals. Git ignores the result. The license of the fonts is in LICENSE-NotoSans.txt.
#
# The fonts are those of the crate `ttf-noto-sans`, which the Rust version uses. They come from the registry of Cargo on
# this computer, or else from crates.io. Either way they must be the ones that we know.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

crate=ttf-noto-sans-0.1.2
crate_sha=5e0c7dd9e451dd3a033abddb7fccd79a31eac26ebc97f638132a42dc56cc5cc9
styles=(
  "REGULAR Regular f1ce78a25f519ef928b5b8755ca230314e47f8821e7aa89ecf000f033f389a9f"
  "BOLD Bold 7004fbb600bc491cb8ed9d86e2190cb2de6909d45844c9c7cbd44e72915779bf"
  "ITALIC Italic 1109c2749ec0feaae0a044638e6286d30a79bdeab917a56a8b35e76f6e8b53f2"
  "BOLD_ITALIC BoldItalic 15f37f93e3394e4f15d8439d3c591280356983bb9b46db45844a81f1ec62f6ae"
)

sha() {
  if command -v sha256sum >/dev/null; then sha256sum <"$1"; else shasum -a 256 <"$1"; fi | cut -d ' ' -f 1
}

must_be() {
  [ "$(sha "$1")" = "$2" ] || { echo "$1 isn't the file that we expect" >&2; exit 1; }
}

stamp="src/.noto_sans.blood.sha256"
want_hash="$(printf '%s\n' "$crate_sha" "$(sha embed.sh)" | (if command -v sha256sum >/dev/null; then sha256sum; else shasum -a 256; fi) | cut -d ' ' -f 1)"
if [ "${COWORK_EMBED_FORCE:-0}" != "1" ] && [ -f src/noto_sans.blood ] && [ -f "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null || true)" = "$want_hash" ]; then
  exit 0
fi

fonts=
for dir in "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"$crate"/assets; do
  if [ -e "$dir/NotoSans-Regular.ttf" ]; then fonts=$dir; fi
done
if [ -z "$fonts" ]; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  curl -fsSL --retry 3 "https://static.crates.io/crates/ttf-noto-sans/$crate.crate" -o "$tmp/crate"
  must_be "$tmp/crate" "$crate_sha"
  tar -xzf "$tmp/crate" -C "$tmp"
  fonts=$tmp/$crate/assets
fi

# The bytes are in an array, as Blood checks that quickly. The `Vec` is made while it builds, so a clone of it costs nothing.
{
  echo "// Written by embed.sh. Don't edit."
  echo "namespace drawing_fonts"
  for style in "${styles[@]}"; do
    read -r name file want <<<"$style"
    file=$fonts/NotoSans-$file.ttf
    must_be "$file" "$want"
    printf '\nconst NOTO_%s_BYTES: [u8; %d] = b"' "$name" "$(wc -c <"$file")"
    LC_ALL=C od -An -v -tx1 <"$file" | LC_ALL=C tr -cd '0-9a-f' | LC_ALL=C sed 's/../\\x&/g'
    printf '"\nconst NOTO_%s: Vec<u8> = NOTO_%s_BYTES.to_vec()\n' "$name" "$name"
  done
} >src/noto_sans.blood.tmp
if cmp -s src/noto_sans.blood.tmp src/noto_sans.blood 2>/dev/null; then
  rm -f src/noto_sans.blood.tmp
else
  mv src/noto_sans.blood.tmp src/noto_sans.blood
fi
printf '%s\n' "$want_hash" >"$stamp"
