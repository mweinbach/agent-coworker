#!/usr/bin/env bash
# Writes src/bundled.blood, the prompts from ../../prompts that `prompts` embeds.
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

files=(system.md skill-improver.md)
for file in ../../prompts/system-models/*.md ../../prompts/sub-agents/*.md; do files+=("${file#../../prompts/}"); done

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
mv src/bundled.blood.tmp src/bundled.blood
