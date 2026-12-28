#!/usr/bin/env bash
# Signs "Cowork Blood.app" with the Developer ID of the release environment, has Apple notarize it, and puts it in a
# disk image. Only .github/workflows/blood-dev-release.yml runs this. Without a certificate it stops: macOS refuses to
# open an app from the web that nobody signed.
#   sign-macos.sh APP DMG
# It reads the same secrets as the Rust release: APPLE_CERTIFICATE or CSC_LINK, their passwords, and an API key or
# Apple ID for the notary.
set -euo pipefail
app="$1"
dmg="$2"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
umask 077
work="$(mktemp -d)"
keychain="$work/sign.keychain-db"
trap 'security delete-keychain "$keychain" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

if [ -n "${APPLE_CERTIFICATE:-}" ]; then
  certificate="$APPLE_CERTIFICATE" password="${APPLE_CERTIFICATE_PASSWORD:-${CSC_KEY_PASSWORD:-}}"
else
  certificate="${CSC_LINK:-}" password="${CSC_KEY_PASSWORD:-${APPLE_CERTIFICATE_PASSWORD:-}}"
fi
[ -n "$certificate" ] || { echo "No signing certificate in the release environment" >&2; exit 1; }
printf '%s' "$certificate" | tr -d '[:space:]' | base64 -D > "$work/certificate.p12"

secret="$(uuidgen)"
security create-keychain -p "$secret" "$keychain"
security set-keychain-settings -lut 7200 "$keychain"
security unlock-keychain -p "$secret" "$keychain"
security import "$work/certificate.p12" -k "$keychain" -P "$password" -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k "$secret" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
identity="$(security find-identity -v -p codesigning "$keychain" | awk '/Developer ID Application/ { print $2; exit }')"
[ -n "$identity" ] || { echo "The certificate is not a valid Developer ID Application" >&2; exit 1; }

sign() { codesign --force --timestamp --sign "$identity" --keychain "$keychain" "$@"; }
runtime=(--options runtime --entitlements "$here/entitlements.mac.plist")
# From the inside out. The bundle itself comes last and seals the others.
sign "${runtime[@]}" "$app/Contents/Helpers/cowork"
sign "${runtime[@]}" "$app/Contents/MacOS/cowork-server"
sign "${runtime[@]}" "$app"
codesign --verify --deep --strict "$app"

issuer="${APPLE_API_ISSUER:-${APPLE_API_KEY_ISSUER:-}}"
if [ -n "${APPLE_API_KEY_ID:-}" ] && [ -n "$issuer" ] && [[ "${APPLE_API_KEY:-}" == *"-----BEGIN"* ]]; then
  printf '%s\n' "$APPLE_API_KEY" > "$work/key.p8"
  notary=(--key "$work/key.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$issuer")
elif [ -n "${APPLE_ID:-}" ]; then
  notary=(--apple-id "$APPLE_ID" --password "${APPLE_PASSWORD:-${APPLE_APP_SPECIFIC_PASSWORD:-}}" --team-id "${APPLE_TEAM_ID:-}")
else
  echo "No credentials for Apple's notary in the release environment" >&2
  exit 1
fi
notarize() {
  local answer id
  answer="$(xcrun notarytool submit "$1" --wait --timeout 40m --output-format json "${notary[@]}")"
  if [ "$(plutil -extract status raw -o - - <<< "$answer")" != Accepted ]; then
    id="$(plutil -extract id raw -o - - <<< "$answer")"
    xcrun notarytool log "$id" "${notary[@]}" >&2 || true
    exit 1
  fi
}

ditto -c -k --keepParent "$app" "$work/app.zip"
notarize "$work/app.zip"
xcrun stapler staple "$app"

mkdir "$work/image"
ditto "$app" "$work/image/$(basename "$app")"
ln -s /Applications "$work/image/Applications"
hdiutil create -quiet -volname "Cowork Blood" -srcfolder "$work/image" -format UDZO "$dmg"
sign "$dmg"
notarize "$dmg"
xcrun stapler staple "$dmg"
chmod 644 "$dmg"
spctl --assess --type execute --verbose "$app"
