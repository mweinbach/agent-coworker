#!/usr/bin/env bash
# Moves everything the Blood port builds with to its latest version. Nothing is pinned:
#   - the Blood compiler, from its latest release, in ${BLOOD_HOME:-~/.blood}
#   - vendor/psychoscript, from the tip of its `dev` branch
#   - pkg/bsqlite, pkg/html, pkg/http, pkg/image, pkg/regex, pkg/schedule, pkg/tar, pkg/tls, pkg/verify, pkg/walk, pkg/watch, pkg/yaml and pkg/zip, from the compiler's own release
#   - pkg/ui_desktop, the `ui.desktop` of that release
#   - pdf, svg, ui and xml, using the release of the compiler that just got installed
# It also turns the JSON files in ../config into Blood code for `config_core`, the files in ../prompts into Blood code for
# `prompts`, and Noto Sans into Blood code for `drawing_fonts`.
# Git ignores all of it. Set BLOOD_VERSION=X.Y.Z to try another compiler.
set -euo pipefail
# 0.0.26 renamed and removed things that the port uses. Held here until the port builds with it; then drop this line.
export BLOOD_VERSION="${BLOOD_VERSION:-0.0.25}"
cd "$(dirname "${BASH_SOURCE[0]}")"

root="${BLOOD_HOME:-$HOME/.blood}"
psychoscript=vendor/psychoscript
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The installer checks the compiler archive against the release's SHA256SUMS.txt.
# When BLOOD_VERSION is set, fetch the installer from that release tag instead of HEAD.
install_ref="${BLOOD_VERSION:+v$BLOOD_VERSION}"
install_ref="${install_ref:-HEAD}"
installers="https://raw.githubusercontent.com/anomalyco/blood/$install_ref/tools/install"
# In Git Bash. The Windows installer puts Blood in a folder of its own and adds that to the user's PATH.
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) windows=1 ;; *) windows= ;; esac
if [ -n "$windows" ]; then
  root="${BLOOD_HOME:-$(cygpath -u "$LOCALAPPDATA")/Programs/Blood}"
  blood="$root/bin/blood.exe"
  curl -fsSL --retry 3 -o "$tmp/install.ps1" "$installers/install.ps1"
  powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$tmp/install.ps1")" \
    -Version "${BLOOD_VERSION:-latest}" -InstallRoot "$(cygpath -w "$root")"
else
  blood="$root/default/blood"
  curl -fsSL --retry 3 -o "$tmp/install.sh" "$installers/install.sh"
  if ! sh "$tmp/install.sh" --root "$root"; then
    [ -z "${BLOOD_VERSION:-}" ] || exit 1
    # Cloud sandboxes refuse the releases API that the installer asks for the latest version. Git tags still work.
    latest="$(git ls-remote --tags --refs https://github.com/anomalyco/blood.git |
      sed -nE 's#.*refs/tags/v([0-9]+\.[0-9]+\.[0-9]+)$#\1#p' | sort -V | tail -n 1)"
    [ -n "$latest" ] || { echo "Could not find the latest Blood version" >&2; exit 1; }
    echo "Trying Blood $latest, the newest git tag" >&2
    sh "$tmp/install.sh" --version "$latest" --root "$root"
  fi
fi
version="$("$blood" --version | awk 'NR == 1 { print $2 }')"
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
# `pkg/*` are all members of the workspace, so one that is no longer staged must go.
rm -rf pkg
mkdir -p pkg
for name in bsqlite html http image regex schedule tar tls verify walk watch yaml zip; do
  tar -xzf "$tmp/blood.tar.gz" -C "$tmp" "blood-$version/pkg/$name"
  mv "$tmp/blood-$version/pkg/$name" pkg/
done
# On Windows, Blood refuses a package from outside when a system header that it includes has assembly in it, and
# this one includes wchar.h. A package of the workspace may. Names that start with `ui.` belong to `ui`.
tar -xzf "$tmp/blood.tar.gz" -C "$tmp" "blood-$version/pkg/ui/desktop"
mv "$tmp/blood-$version/pkg/ui/desktop" pkg/ui_desktop
perl -pi -e 's/\bui\.desktop/ui_desktop/g; s{pkg/ui/desktop/}{pkg/ui_desktop/}g' pkg/ui_desktop/*.blood
# `walk` reads Git's settings with this part of `git` since Blood 0.0.26.
if tar -xzf "$tmp/blood.tar.gz" -C "$tmp" "blood-$version/pkg/git/config" 2>/dev/null; then
  mv "$tmp/blood-$version/pkg/git/config" pkg/git_config
fi

"$blood" pkg lock

config_core/embed.sh
prompts/embed.sh
builtin_files/embed.sh
drawing_fonts/embed.sh
desktop/embed.sh

echo "Blood $version, psychoscript $(git -C "$psychoscript" rev-parse --short HEAD)"
