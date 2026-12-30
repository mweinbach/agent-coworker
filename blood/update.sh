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
# Usage: ./update.sh [--no-toolchain] [--force]
#   --no-toolchain  Reuse the installed compiler (or BLOOD_VERSION) without updating ${BLOOD_HOME}/default
#                   (useful in parallel worktrees so sibling checkouts keep their compiler version).
#   --force         Re-download/re-extract pkg/ and regenerate all embedded files even when stamps match.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

no_toolchain=0
force=0
for arg in "$@"; do
  case "$arg" in
    --no-toolchain) no_toolchain=1 ;;
    --force) force=1 ;;
    -h|--help)
      sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "usage: ./update.sh [--no-toolchain] [--force]" >&2
      exit 2
      ;;
  esac
done

root="${BLOOD_HOME:-$HOME/.blood}"
cache_root="${XDG_CACHE_HOME:-$HOME/.cache}/cowork-blood"
psychoscript=vendor/psychoscript
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Copy a directory tree using APFS clonefile (macOS) or reflink (Linux) when available.
copy_tree() {
  local src="$1" dst="$2"
  if cp -cR "$src" "$dst" 2>/dev/null; then
    return 0
  fi
  rm -rf "$dst"
  if cp -a --reflink=auto "$src" "$dst" 2>/dev/null; then
    return 0
  fi
  rm -rf "$dst"
  cp -R "$src" "$dst"
}

read_version() {
  "$1" --version 2>/dev/null | awk 'NR == 1 { print $2 }'
}

is_semver() {
  printf '%s' "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$'
}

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
  cur_ver=""
  [ -x "$blood" ] && cur_ver="$(read_version "$blood" || true)"
  if [ "$no_toolchain" -eq 1 ]; then
    if [ ! -x "$blood" ]; then
      echo "--no-toolchain was passed, but $blood is not installed" >&2
      exit 1
    fi
    if [ -n "${BLOOD_VERSION:-}" ] && [ "$cur_ver" != "$BLOOD_VERSION" ]; then
      echo "--no-toolchain was passed with BLOOD_VERSION=$BLOOD_VERSION, but $blood is $cur_ver" >&2
      exit 1
    fi
  elif [ "$force" -eq 1 ] || [ -z "$cur_ver" ] || { [ -n "${BLOOD_VERSION:-}" ] && [ "$cur_ver" != "$BLOOD_VERSION" ]; } || [ -z "${BLOOD_VERSION:-}" ]; then
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o "$tmp/install.ps1" "$installers/install.ps1"
    powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$tmp/install.ps1")" \
      -Version "${BLOOD_VERSION:-latest}" -InstallRoot "$(cygpath -w "$root")"
  fi
else
  blood="$root/default/blood"
  need_install=1
  if [ "$no_toolchain" -eq 1 ]; then
    if [ -n "${BLOOD_VERSION:-}" ]; then
      if [ -x "$root/toolchains/v$BLOOD_VERSION/blood" ]; then
        blood="$root/toolchains/v$BLOOD_VERSION/blood"
        need_install=0
      elif [ -x "$blood" ] && [ "$(read_version "$blood" || true)" = "$BLOOD_VERSION" ]; then
        need_install=0
      else
        echo "--no-toolchain was passed with BLOOD_VERSION=$BLOOD_VERSION, but that toolchain is not installed under $root" >&2
        exit 1
      fi
    elif [ -x "$blood" ] && is_semver "$(read_version "$blood" || true)"; then
      need_install=0
    else
      echo "--no-toolchain was passed, but no valid Blood toolchain is installed at $blood" >&2
      exit 1
    fi
  elif [ "$force" -eq 0 ] && [ -x "$blood" ]; then
    cur_ver="$(read_version "$blood" || true)"
    if [ -n "${BLOOD_VERSION:-}" ] && [ "$cur_ver" = "$BLOOD_VERSION" ]; then
      need_install=0
    elif [ -z "${BLOOD_VERSION:-}" ] && is_semver "$cur_ver"; then
      latest_url="$(curl -fsS --max-time 5 -o /dev/null -w '%{redirect_url}' https://github.com/anomalyco/blood/releases/latest 2>/dev/null || true)"
      if [ "${latest_url##*/}" = "v$cur_ver" ] && BLOOD_HOME="$root" "$blood" update --check >/dev/null 2>&1; then
        need_install=0
      fi
    fi
  fi
  if [ "$need_install" -eq 1 ]; then
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o "$tmp/install.sh" "$installers/install.sh"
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
fi
version="$(read_version "$blood")"
if ! is_semver "$version"; then
  echo "Unexpected blood version string: $version" >&2
  exit 1
fi

# Without the .git check, git would act on the Cowork repository instead.
update_psychoscript() {
  if [ -e "$psychoscript/.git" ]; then
    git -C "$psychoscript" fetch -q origin dev
    git -C "$psychoscript" checkout -q --detach FETCH_HEAD
  else
    git clone -q --depth=1 --branch dev https://github.com/anomalyco/psychoscript.git "$psychoscript"
  fi
}

required_pkgs=(bsqlite html http image regex schedule tar tls verify walk watch yaml zip ui_desktop)

pkg_dir_complete() {
  local dir="$1"
  [ -f "$dir/.blood-version" ] || return 1
  [ "$(cat "$dir/.blood-version" 2>/dev/null || true)" = "$version" ] || return 1
  local name
  for name in "${required_pkgs[@]}"; do
    [ -d "$dir/$name" ] || return 1
  done
  if [ -f "$dir/.blood-manifest" ]; then
    while IFS= read -r name; do
      [ -z "$name" ] || [ -d "$dir/$name" ] || return 1
    done < "$dir/.blood-manifest"
  fi
  return 0
}

stage_pkgs() {
  if [ "$force" -eq 0 ] && pkg_dir_complete pkg; then
    return 0
  fi

  local cached="$cache_root/pkg-v$version"
  if [ "$force" -eq 0 ] && pkg_dir_complete "$cached"; then
    rm -rf pkg
    copy_tree "$cached" pkg
    return 0
  fi

  # psychoscript's deps.sh stages regex and verify too, but for one fixed Blood version.
  curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o "$tmp/blood.tar.gz" \
    "https://github.com/anomalyco/blood/archive/refs/tags/v$version.tar.gz"

  # Extract every required package in a single gzip pass instead of decompressing the archive 15 times.
  local members=()
  local name
  for name in bsqlite html http image regex schedule tar tls verify walk watch yaml zip; do
    members+=("blood-$version/pkg/$name")
  done
  members+=("blood-$version/pkg/ui/desktop")
  # `walk` reads Git's settings with this part of `git` since Blood 0.0.26.
  local has_git_config=0
  if tar -xzf "$tmp/blood.tar.gz" -C "$tmp" "${members[@]}" "blood-$version/pkg/git/config" 2>/dev/null; then
    has_git_config=1
  else
    tar -xzf "$tmp/blood.tar.gz" -C "$tmp" "${members[@]}"
  fi

  # `pkg/*` are all members of the workspace, so one that is no longer staged must go.
  local staged="$tmp/pkg"
  mkdir -p "$staged"
  for name in bsqlite html http image regex schedule tar tls verify walk watch yaml zip; do
    mv "$tmp/blood-$version/pkg/$name" "$staged/"
  done
  # On Windows, Blood refuses a package from outside when a system header that it includes has assembly in it, and
  # this one includes wchar.h. A package of the workspace may. Names that start with `ui.` belong to `ui`.
  mv "$tmp/blood-$version/pkg/ui/desktop" "$staged/ui_desktop"
  perl -pi -e 's/\bui\.desktop/ui_desktop/g; s{pkg/ui/desktop/}{pkg/ui_desktop/}g' "$staged/ui_desktop"/*.blood
  printf '%s\n' "${required_pkgs[@]}" > "$staged/.blood-manifest"
  if [ "$has_git_config" -eq 1 ] && [ -d "$tmp/blood-$version/pkg/git/config" ]; then
    mv "$tmp/blood-$version/pkg/git/config" "$staged/git_config"
    printf 'git_config\n' >> "$staged/.blood-manifest"
  fi
  printf '%s\n' "$version" > "$staged/.blood-version"

  rm -rf pkg
  mv "$staged" pkg

  # Populate a shared versioned cache (best-effort; kernel-managed flock + atomic rename avoids
  # both stale lock directories after SIGKILL and `mv` nesting a temp dir inside an existing dir).
  if mkdir -p "$cache_root" 2>/dev/null; then
    (
      cache_lock="$cache_root/.pkg-v$version.lock"
      cache_tmp="$cache_root/.pkg-v$version.${BASHPID:-$$}"
      trap 'rm -rf "$cache_tmp" 2>/dev/null || true' EXIT
      if [ ! -e "$cached" ]; then
        rm -rf "$cache_tmp"
        if copy_tree pkg "$cache_tmp" 2>/dev/null; then
          perl -MFcntl=:flock -e '
            my ($lock, $src, $dst) = @ARGV;
            open my $fh, ">", $lock or exit 0;
            flock($fh, LOCK_EX | LOCK_NB) or exit 0;
            exit 0 if -e $dst;
            rename($src, $dst);
          ' "$cache_lock" "$cache_tmp" "$cached" 2>/dev/null || true
          rm -rf "$cache_tmp" 2>/dev/null || true
        else
          rm -rf "$cache_tmp"
        fi
      fi
    )
  fi
}

# Fetch psychoscript, stage upstream pkg/, and regenerate the five embedded files in parallel.
update_psychoscript &
pid_ps=$!
stage_pkgs &
pid_pkg=$!
embed_pids=()
for script in config_core/embed.sh prompts/embed.sh builtin_files/embed.sh drawing_fonts/embed.sh desktop_kit/embed.sh; do
  if [ "$force" -eq 1 ]; then
    COWORK_EMBED_FORCE=1 "$script" &
  else
    "$script" &
  fi
  embed_pids+=("$!")
done

failed=0
wait "$pid_ps" || failed=1
wait "$pid_pkg" || failed=1
for pid in "${embed_pids[@]}"; do
  wait "$pid" || failed=1
done
[ "$failed" -eq 0 ] || exit 1

"$blood" pkg lock

echo "Blood $version, psychoscript $(git -C "$psychoscript" rev-parse --short HEAD)"
