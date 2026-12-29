#!/usr/bin/env bash
# Writes src/bundled.blood, the files of ../../skills and ../../workflows that `builtin_files` embeds.
# Blood can't embed a file, so its text becomes a string literal. Git ignores the result, and a test
# fails when it's out of date.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")"

sha_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi | awk '{print $1}'
}

literal() {
  printf '"'
  sed -e 's/[\\"]/\\&/g' -e 's/\$/$$/g' -e $'s/\r/\\\\r/g' -e 's/$/\\n/' "$1" | tr -d '\n'
  printf '"'
}

files=()
while IFS= read -r file; do files+=("$file"); done < <(cd ../.. && find skills workflows -type f ! -name '.*' | sort)

stamp="src/.bundled.blood.sha256"
want_hash="$({ printf '%s\n' embed.sh "${files[@]}"; cat embed.sh; for file in "${files[@]}"; do cat "../../$file"; done; } | sha_stdin)"
if [ "${COWORK_EMBED_FORCE:-0}" != "1" ] && [ -f src/bundled.blood ] && [ -f "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null || true)" = "$want_hash" ]; then
  exit 0
fi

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
if cmp -s src/bundled.blood.tmp src/bundled.blood 2>/dev/null; then
  rm -f src/bundled.blood.tmp
else
  mv src/bundled.blood.tmp src/bundled.blood
fi
printf '%s\n' "$want_hash" >"$stamp"
