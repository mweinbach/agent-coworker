#!/usr/bin/env bash
# Writes src/bundled.blood, the files of ../../skills and ../../workflows that `builtin_files` embeds.
# Blood can't embed a file, so its text becomes a string literal. Git ignores the result, and a test
# fails when it's out of date.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")"

literal() {
  printf '"'
  sed -e 's/[\\"]/\\&/g' -e 's/\$/$$/g' -e $'s/\r/\\\\r/g' -e 's/$/\\n/' "$1" | tr -d '\n'
  printf '"'
}

files=()
while IFS= read -r file; do files+=("$file"); done < <(cd ../.. && find skills workflows -type f ! -name '.*' | sort)

{
  echo "// Written by embed.sh from ../../skills and ../../workflows. Don't edit."
  echo "namespace builtin_files"
  printf '\n/// A file by its path below the repository, such as `skills/pdfs/SKILL.md`.\n'
  echo "pub fn bundled(name: str) -> Option<str> {"
  echo "    match name {"
  for file in "${files[@]}"; do
    printf '        "%s" => .Some(' "$file"
    literal "../../$file"
    echo ")"
  done
  echo "        _ => .None"
  echo "    }"
  echo "}"
  printf '\npub const NAMES: [str; %s] = [\n' "${#files[@]}"
  for file in "${files[@]}"; do printf '    "%s",\n' "$file"; done
  echo "]"
} >src/bundled.blood.tmp
mv src/bundled.blood.tmp src/bundled.blood
