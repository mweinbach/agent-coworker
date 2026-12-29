#!/usr/bin/env bash
# Writes src/bundled.blood, the JSON files from ../../config that `config_core` embeds. The files in
# ../../config/models become one array.
# Blood can't embed a file, so its text becomes a string literal. Git ignores the result, and a test
# fails when it's out of date.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")"

sha_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi | awk '{print $1}'
}

stamp="src/.bundled.blood.sha256"
inputs=(../../config/defaults.json ../../config/providers.json ../../config/models-dev.json ../../config/models/*/*.json)
want_hash="$({ printf '%s\n' embed.sh "${inputs[@]}"; cat embed.sh "${inputs[@]}"; } | sha_stdin)"
if [ "${COWORK_EMBED_FORCE:-0}" != "1" ] && [ -f src/bundled.blood ] && [ -f "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null || true)" = "$want_hash" ]; then
  exit 0
fi

literal() {
  printf '"'
  LC_ALL=C sed -e 's/[\\"]/\\&/g' -e 's/\$/$$/g' -e $'s/\r/\\\\r/g' -e 's/$/\\n/' "$1" | tr -d '\n'
  printf '"'
}

models="$(mktemp)"
trap 'rm -f "$models"' EXIT
separator='['
for file in ../../config/models/*/*.json; do
  printf '%s\n' "$separator"
  cat "$file"
  separator=','
done >"$models"
echo ']' >>"$models"

{
  echo "// Written by embed.sh from ../../config. Don't edit."
  echo "namespace config_core"
  for name in defaults providers models-dev; do
    printf '\n/// `config/%s.json`.\n' "$name"
    printf 'pub const %s_JSON: str = ' "$(tr 'a-z-' 'A-Z_' <<<"$name")"
    literal "../../config/$name.json"
    echo
  done
  printf '\n/// Every file in `config/models`.\npub const MODELS_JSON: str = '
  literal "$models"
  echo
} >src/bundled.blood.tmp
if cmp -s src/bundled.blood.tmp src/bundled.blood 2>/dev/null; then
  rm -f src/bundled.blood.tmp
else
  mv src/bundled.blood.tmp src/bundled.blood
fi
printf '%s\n' "$want_hash" >"$stamp"
