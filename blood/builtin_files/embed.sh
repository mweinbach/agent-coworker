#!/usr/bin/env bash
# Writes src/bundled.blood, the files of ../../skills and ../../workflows that `builtin_files` embeds.
# Blood can't embed a file, so its text becomes a string literal, and Office and PDF files become Base64. Git ignores the
# result, and a test fails when it's out of date.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")"

# shellcheck source=../embed_lib.sh
source ../embed_lib.sh

files=()
while IFS= read -r file; do files+=("$file"); done < <(cd ../.. && find skills workflows -type f ! -name '.*' ! -path '*/__pycache__/*' | sort)

texts=() binaries=()
for file in "${files[@]}"; do
  case "$file" in
    *.docx | *.xlsx | *.pptx | *.pdf) binaries+=("$file") ;;
    *) texts+=("$file") ;;
  esac
done

stamp="src/.bundled.blood.sha256"
want_hash="$({ printf '%s\n' ../embed_lib.sh embed.sh "${files[@]}"; cat ../embed_lib.sh embed.sh; for file in "${files[@]}"; do cat "../../$file"; done; } | sha_stdin)"
if [ "${COWORK_EMBED_FORCE:-0}" != "1" ] && [ -f src/bundled.blood ] && [ -f "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null || true)" = "$want_hash" ]; then
  exit 0
fi

{
  echo "// Written by embed.sh from ../../skills and ../../workflows. Don't edit."
  echo "namespace builtin_files"
  printf '\n/// A file by its path below the repository, such as `skills/pdfs/SKILL.md`.\n'
  echo "pub fn bundled(name: str) -> Option<str> {"
  echo "    match name {"
  for file in "${texts[@]}"; do
    printf '        "%s" => .Some(' "$file"
    literal "../../$file"
    echo ")"
  done
  echo "        _ => .None"
  echo "    }"
  echo "}"
  printf '\npub const NAMES: [str; %s] = [\n' "${#texts[@]}"
  for file in "${texts[@]}"; do printf '    "%s",\n' "$file"; done
  echo "]"
  printf '\n/// An Office or PDF file as Base64, by its path below the repository.\n'
  echo "pub fn bundled_base64(name: str) -> Option<str> {"
  echo "    match name {"
  for file in "${binaries[@]}"; do
    printf '        "%s" => .Some("' "$file"
    base64 <"../../$file" | tr -d '\n'
    echo '")'
  done
  echo "        _ => .None"
  echo "    }"
  echo "}"
  printf '\npub const BINARY_NAMES: [str; %s] = [\n' "${#binaries[@]}"
  for file in "${binaries[@]}"; do printf '    "%s",\n' "$file"; done
  echo "]"
} >src/bundled.blood.tmp
if cmp -s src/bundled.blood.tmp src/bundled.blood 2>/dev/null; then
  rm -f src/bundled.blood.tmp
else
  mv src/bundled.blood.tmp src/bundled.blood
fi
printf '%s\n' "$want_hash" >"$stamp"
