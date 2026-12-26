#!/usr/bin/env bash
# Writes src/bundled.blood, the JSON files from ../../config that `config_core` embeds. The files in
# ../../config/models become one array.
# Blood can't embed a file, so its text becomes a string literal. Git ignores the result, and a test
# fails when it's out of date.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")"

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
mv src/bundled.blood.tmp src/bundled.blood
