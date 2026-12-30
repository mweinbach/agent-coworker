#!/bin/bash
# Compiles the Mac icon, AppIcon.icon, into the Assets.car that the packages of the app carry. It needs a Mac with Xcode 26
# or later. The workflow "Mac app icon" runs it on every branch that changes the icon, and keeps the result as an artifact.
set -euo pipefail
icons="$(cd "$(dirname "$0")/../crates/cowork-desktop/packaging/icons" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
xcrun actool "$icons/AppIcon.icon" --compile "$work" --app-icon AppIcon --include-all-app-icons \
  --output-partial-info-plist "$work/info.plist" --output-format human-readable-text --notices --warnings --errors \
  --platform macosx --target-device mac --minimum-deployment-target 26.0 --development-region en \
  --enable-on-demand-resources NO
[ -s "$work/Assets.car" ] || { echo "actool made no Assets.car" >&2; exit 1; }
cp "$work/Assets.car" "$icons/Assets.car"
# The repository tests compare this with the icon, so that nobody forgets to compile it again.
(cd "$icons" && find AppIcon.icon -type f | LC_ALL=C sort | xargs shasum -a 256) > "$icons/Assets.car.sources"
xcrun assetutil --info "$icons/Assets.car"
