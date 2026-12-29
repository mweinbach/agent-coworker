# Shared helpers for `blood/*/embed.sh`. Source after `cd "$(dirname "${BASH_SOURCE[0]}")"`.

sha_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi | awk '{print $1}'
}

literal() {
  printf '"'
  LC_ALL=C sed -e 's/[\\"]/\\&/g' -e 's/\$/$$/g' -e $'s/\r/\\\\r/g' -e 's/$/\\n/' "$1" | tr -d '\n'
  printf '"'
}
