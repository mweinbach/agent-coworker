#!/usr/bin/env bash
# Moves everything the Blood port builds with to its latest version. Nothing is pinned:
#   - the Blood compiler, from its latest release, in ${BLOOD_HOME:-~/.blood}
#   - vendor/psychoscript, from the tip of its `dev` branch
#   - pkg/bsqlite, pkg/color, pkg/html, pkg/http, pkg/image, pkg/regex, pkg/schedule, pkg/svg, pkg/tar, pkg/tls, pkg/verify, pkg/xml, pkg/yaml and pkg/zip, from the compiler's own release
#   - pdf, using the release of the compiler that just got installed
# It also turns the JSON files in ../config into Blood code for `config_core`, and Noto Sans into Blood code for `drawing_fonts`.
# Git ignores all of it. Set BLOOD_VERSION=X.Y.Z to try an older compiler.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

root="${BLOOD_HOME:-$HOME/.blood}"
psychoscript=vendor/psychoscript
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The installer checks the compiler archive against the release's SHA256SUMS.txt.
# When BLOOD_VERSION is set, fetch the installer from that release tag instead of HEAD.
install_ref="${BLOOD_VERSION:+v$BLOOD_VERSION}"
install_ref="${install_ref:-HEAD}"
curl -fsSL --retry 3 -o "$tmp/install.sh" \
  "https://raw.githubusercontent.com/anomalyco/blood/$install_ref/tools/install/install.sh"
sh "$tmp/install.sh" --root "$root"
version="$("$root/default/blood" --version | awk 'NR == 1 { print $2 }')"
if ! printf '%s' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$'; then
  echo "Unexpected blood version string: $version" >&2
  exit 1
fi

# Without the .git check, git would act on the Cowork repository instead.
if [ -e "$psychoscript/.git" ]; then
  git -C "$psychoscript" fetch -q origin dev
  git -C "$psychoscript" checkout -q --detach FETCH_HEAD
else
  git clone -q --depth=1 --branch dev https://github.com/anomalyco/psychoscript.git "$psychoscript"
fi

# psychoscript's deps.sh stages regex and verify too, but for one fixed Blood version.
curl -fsSL --retry 3 -o "$tmp/blood.tar.gz" \
  "https://github.com/anomalyco/blood/archive/refs/tags/v$version.tar.gz"
mkdir -p pkg
for name in bsqlite color html http image regex schedule svg tar tls verify xml yaml zip; do
  tar -xzf "$tmp/blood.tar.gz" -C "$tmp" "blood-$version/pkg/$name"
  rm -rf "pkg/$name"
  mv "$tmp/blood-$version/pkg/$name" pkg/
done

"$root/default/blood" pkg lock

config_core/embed.sh
drawing_fonts/embed.sh
desktop/embed.sh

echo "Blood $version, psychoscript $(git -C "$psychoscript" rev-parse --short HEAD)"
