#!/usr/bin/env bash
# Moves everything the Blood port builds with to its latest version. Nothing is pinned:
#   - the Blood compiler, from its latest release, in ${BLOOD_HOME:-~/.blood}
#   - vendor/psychoscript, from the tip of its `dev` branch
#   - pkg/bsqlite, pkg/regex and pkg/verify, from the compiler's own release
# It also turns the JSON files in ../config into Blood code for the `config` package.
# Git ignores all of it. Set BLOOD_VERSION=X.Y.Z to try an older compiler.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

root="${BLOOD_HOME:-$HOME/.blood}"
psychoscript=vendor/psychoscript
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The installer checks the archive against the release's SHA256SUMS.txt.
curl -fsSL --retry 3 -o "$tmp/install.sh" \
  https://raw.githubusercontent.com/anomalyco/blood/HEAD/tools/install/install.sh
sh "$tmp/install.sh" --root "$root"
version="$("$root/default/blood" --version | awk 'NR == 1 { print $2 }')"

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
for name in bsqlite regex verify; do
  tar -xzf "$tmp/blood.tar.gz" -C "$tmp" "blood-$version/pkg/$name"
  rm -rf "pkg/$name"
  mv "$tmp/blood-$version/pkg/$name" pkg/
done

config/embed.sh

echo "Blood $version, psychoscript $(git -C "$psychoscript" rev-parse --short HEAD)"
