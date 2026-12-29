#!/usr/bin/env bash
# Writes src/bundled.blood, the prompts from ../../prompts that `prompts` embeds.
# Blood can't embed a file, so its text becomes a string literal. Git ignores the result, and a test
# fails when it's out of date.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")"

# shellcheck source=../embed_lib.sh
source ../embed_lib.sh

files=(system.md skill-improver.md)
for file in ../../prompts/system-models/*.md ../../prompts/sub-agents/*.md; do files+=("${file#../../prompts/}"); done

stamp="src/.bundled.blood.sha256"
want_hash="$({ printf '%s\n' ../embed_lib.sh embed.sh "${files[@]}"; cat ../embed_lib.sh embed.sh; for file in "${files[@]}"; do cat "../../prompts/$file"; done; } | sha_stdin)"
if [ "${COWORK_EMBED_FORCE:-0}" != "1" ] && [ -f src/bundled.blood ] && [ -f "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null || true)" = "$want_hash" ]; then
  exit 0
fi

{
  echo "// Written by embed.sh from ../../prompts. Don't edit."
  echo "namespace prompts"
  printf '\n/// A file by its path below `prompts/`.\n'
  echo "pub fn bundled(name: str) -> Option<str> {"
  echo "    match name {"
  for file in "${files[@]}"; do
    printf '        "%s" => .Some(' "$file"
    literal "../../prompts/$file"
    echo ")"
  done
  echo "        _ => .None"
  echo "    }"
  echo "}"
  printf '\nconst NAMES: [str; %s] = [\n' "${#files[@]}"
  for file in "${files[@]}"; do printf '    "%s",\n' "$file"; done
  echo "]"
} >src/bundled.blood.tmp
if cmp -s src/bundled.blood.tmp src/bundled.blood 2>/dev/null; then
  rm -f src/bundled.blood.tmp
else
  mv src/bundled.blood.tmp src/bundled.blood
fi
printf '%s\n' "$want_hash" >"$stamp"
