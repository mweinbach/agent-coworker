# Offline Blood desktop delivery

`delivery.main` packages three already built Blood programs into a **new scratch directory**. It never starts them. The directory name is mandatory, must be absolute, and must have a trusted existing parent. An empty directory, an existing app or a link at that path is an error. Supply only your own inputs. The caller chooses the target architecture. Use the Mac preview option below to produce a runnable local bundle.

## Try a macOS build

Run this from the repository root on Apple silicon after preparing the Blood workspace and adding the desktop package. The commands use a fresh home (forwarding `XDG_CACHE_HOME` so `blood` keeps its shared object cache instead of compiling cold), build each executable with `--dev` (omit `--dev` for an optimized `--release` preview), and leave the opt-in bundle in the printed scratch tree. For Intel layout fixtures the target key is `macos-x86_64`.

```sh
(
  set -eu
  cd blood
  scratch="$(mktemp -d /tmp/cowork-blood-delivery.XXXXXXXX)"
  printf 'Scratch directory %s\n' "$scratch"
  mkdir -p "$scratch/bin" "$scratch/home/.blood/bin" "$scratch/tmp"
  ln -s "$HOME/.blood/default/blood" "$scratch/home/.blood/bin/blood"
  env -i HOME="$scratch/home" XDG_CACHE_HOME="${XDG_CACHE_HOME:-$HOME/.cache}" \
    ${BLOOD_CACHE_DIR:+"BLOOD_CACHE_DIR=$BLOOD_CACHE_DIR"} \
    TMPDIR="$scratch/tmp" SCRATCH="$scratch" \
    PATH="$scratch/home/.blood/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin" \
    BLOOD_OFFLINE=1 BLOOD_TOOLCHAIN=local /bin/sh -eu -c '
      blood build desktop.main --dev -o "$SCRATCH/bin/cowork-desktop" --all-errors
      blood build server.main --dev -o "$SCRATCH/bin/cowork-server" --all-errors
      blood build cli.main --dev -o "$SCRATCH/bin/cowork" --all-errors
      blood build delivery.main --dev -o "$SCRATCH/cowork-delivery" --all-errors
      "$SCRATCH/cowork-delivery" --seal-macos macos-aarch64 1.4.0 "$SCRATCH/bin" "$SCRATCH/trial" \
        ../crates/cowork-desktop/packaging/icons/icon.icns
    '
)
```

For a workspace without `desktop.main`, run `./check.sh test --pkg delivery` in the prepared workspace. Tests supply nonempty, inert files for all three programs. They require no GUI, real installation, private signing key or account.

## Run a local Mac preview

Use `--seal-macos` on macOS with three valid Mac programs you built. Blood stages copies of the executables, metadata and icon in a new private directory. The only external program it invokes is `/usr/bin/codesign`. It uses the ad hoc identity `-` with timestamps disabled. The original files stay intact. The signed desktop copy can differ from its input.

Timing matters here. The executable was linked before there was an Info.plist or an icon to seal. Blood signs the finished preview before creating the archive and measuring its hash. A signature added afterward would leave the update archive behind. Blood verifies the private trial installation before rollback. Failure discards the new scratch tree.

Set `scratch` to the directory printed above to verify the preview and check its window offscreen.

```sh
/usr/bin/codesign --verify --deep --strict "$scratch/trial/Cowork Blood.app"
"$scratch/trial/Cowork Blood.app/Contents/MacOS/Cowork" --verify-window
```

Omit the flag to test layouts with inert binaries or on another operating system. That path preserves every input byte. Its Mac output has no resource seal.

## Publish a dev build

`.github/workflows/blood-dev-release.yml` builds Blood for Mac, Windows and Linux from main and puts the packages on the releases page as the prerelease `blood-dev-VERSION`. Copies of the Blood app on the dev channel update themselves to it. The Rust app and the stable channel aren't offered it: they read GitHub's latest release, and a prerelease is never that one. The feed is signed by `sign-feed.mjs` with the key of the Rust releases (`COWORK_UPDATER_SIGNING_KEY`), and replaced last. `sign-macos.sh` signs the Mac app with the certificate of the Rust releases and has Apple notarize it.

```sh
gh api -X POST repos/OWNER/REPO/actions/workflows/blood-dev-release.yml/dispatches -f ref=main -f 'inputs[publish]=true'
```

Leave `publish` out to build, sign, start and update the packages without publishing them. There is no workflow for Blood's stable channel yet, so nobody has been offered anything on it.

## The Windows installer

`installer.nsi` makes a `setup.exe` out of the packaged `Cowork Blood` folder, with NSIS 3. The release workflow builds it, and it also builds on a Mac or on Linux:

```sh
makensis -DVERSION=1.4.0 "-DTREE=$scratch/trial/Cowork Blood" "-DOUT=$scratch/setup.exe" delivery/installer.nsi
```

It installs for one person in `%LOCALAPPDATA%\Programs\Cowork Blood` without an administrator, which lets the app update itself there. It adds a Start menu entry, a desktop shortcut if wanted, and an entry in the installed apps of Windows, whose version the app corrects after an update. It refuses a folder with other files in it, and waits until an open Cowork is closed. `/S` installs without questions, and `/D=FOLDER` as the last option picks the folder. `try-installer.ps1` tries all of that on a Windows computer that can be thrown away.

## Inputs and layouts

The command takes the platform, a numeric `major.minor.patch` version, an input directory, a new output directory and an optional icon path. Use `aarch64` or `x86_64` for the CPU. The input names are `cowork-desktop`, `cowork-server` and `cowork`, with `.exe` on Windows. The packager checks for a local `icon.icns`, `icon.png` or `icon.ico` in the input directory when no icon argument was given. The three programs should be ordinary, nonempty files of at most 1 GiB each. Icons have a 16 MiB limit. On macOS an `Assets.car` in the folder of the icon goes along: it holds the icon that follows the light and dark icon style of macOS 26 and later, and `scripts/compile_mac_icon.sh` makes it. Reads use no-follow descriptors and bounded chunks.

| Platform | Development tree under the scratch root | Archive and update target |
| --- | --- | --- |
| `macos-aarch64`, `macos-x86_64` | `Cowork Blood.app` with its own identifier, Info.plist and Contents/Resources | `.app.tar.zst` rooted at `Cowork.app`, with `darwin-<cpu>` |
| `windows-aarch64`, `windows-x86_64` | `Cowork Blood` with all three .exe files and `vcruntime140.dll` at its root | `.tar.zst` at the install-directory root, with `windows-<cpu>` |
| `linux-aarch64`, `linux-x86_64` | `Cowork.AppDir` with `AppRun`, a desktop entry and the three programs in `usr/bin`, with `libwgpu_native.so` | A development `.AppDir.tar.zst` checked by private extraction. With an update channel its target is `linux-<cpu>-appdir`. Only prebuilt `Cowork.AppImage` and `Cowork.deb` inputs generate native `linux-<cpu>-appimage` and `linux-<cpu>-deb` targets |

Each package has a `cowork-package.json` with its version and update target, and with its channel, sequence and public key if it can update itself, beside the programs or in `Contents/Resources` on a Mac. The programs read it for `--version`, and the app shows it under **Settings → Updates**.

The Windows programs need Microsoft's `vcruntime140.dll`, which a new computer doesn't have. Put it beside them in the input directory, from `VC\Redist\MSVC\<version>\<x64 or arm64>\Microsoft.VC*.CRT` in the folder of Visual Studio. The packager refuses to work without it.

The Linux app draws with `libwgpu_native.so`, which no distribution has. Put that file beside the three programs in the input directory. The packager copies it into `usr/bin` and changes the library folder in the packaged copy of the app to its own folder. Without the file it refuses to make a package that would only start on the computer that built it. The other libraries come with any Linux desktop: Wayland, XCB, xkbcommon, HarfBuzz, Fontconfig, FreeType, D-Bus and OpenSSL 3. The app also needs a Vulkan driver. A program runs on distributions with the same or a newer glibc than the one of the build computer.

The Mac launch program is `Contents/MacOS/Cowork`. Its sibling is `cowork-server`. The CLI is `Contents/Helpers/cowork` with relative links to the same desktop and server named `cowork-desktop` and `cowork-server`. `Cowork` and `cowork` cannot share a directory on a case-insensitive volume. `delivery.discover` checks the programs, resolves bundled aliases and verifies both sibling lookups. It never executes code or consults PATH. The Linux AppRun link points into `usr/bin`. Build Mac and Linux layouts on a host with executable modes and symbolic links.

## Update and uninstall

A package made with `--channel`, `--sequence` and `--public-key` updates itself. Shortly after it opens, and then every hour (dev) or six hours (stable), the app reads the signed feed of its channel. It downloads a newer build beside itself, checks it, and takes its place when Cowork closes, or right away with **Restart to update**. Chats, settings and keys are in `~/.cowork-blood-desktop`, outside the package, and the new version opens them.

- **Channels.** `stable` reads `cowork-blood-stable.json` of the latest release, and `dev` reads `cowork-blood-dev.json` of the prerelease `blood-dev-channel`. The choice is in **Settings, Updates**. A copy starts on the channel that it came from. The signatures name the app and the channel, so a build of one never passes for one of the other, or for the Rust app.
- **Newer** means built later: the feed and `cowork-package.json` have the same `sequence`, the time of the build. Someone who goes from dev to stable keeps the newer build until the next stable release, because an older version refuses chats that a newer one has converted.
- **By hand.** `cowork-desktop --update` (close Cowork first) does the same without a window and says each step. It stays on the channel that the copy came from, unless `--channel stable` or `--channel dev` follows. `COWORK_UPDATE_FEED` names another feed, with the packages beside it, for tests. The signature still has to fit the key in the package.
- **Without those three options**, or from a folder that Cowork can't write to, the app says so and has to be replaced by hand. That includes `blood-dev-2026.12.28`, which came before all this.

`node delivery/try-update.mjs PACKAGE ARCHIVE TARGET VERSION SEQUENCE` lets an older copy of a package update itself on this computer, with a key made for it. The package `self_update` does the work, and `updater` decides what is acceptable.

On Windows, uninstall it in **Settings, Apps** there. Elsewhere, delete the package. Your data stays for the next installation. To remove that too, delete `~/.cowork-blood-desktop`. Projects keep a `.cowork` folder with their own settings. If you came from the Rust app, its `~/.cowork` isn't touched by either.

## What the check proves

The `assets` directory holds the development archive and, for supported updater payloads, a local `updater-fragment-*.json` with the platform, version, file names, sizes and SHA-256 digests. The CLI reads that fragment back with `release`, assembles a signed fixture manifest using a disposable in-memory key, and asks `updater` to verify it against the independent public key. Each target goes through check, stage, mock install and rollback in a new temporary session. Windows and Mac layouts are rediscovered after installation. Linux installers stay inert. Only their signed bytes and the format checks in `updater` are verified. The AppDir archive is never labeled as an installer.

The disposable key and fixture feed are discarded. The unsigned fragment stays local. This flow never publishes, replaces a running app, uses a developer identity or contacts a notarization service. Remove the scratch directory after testing.

Focused checks from `blood/` are `./check.sh test --pkg delivery`, `blood check --all-errors`, `./check.sh lint --pkg delivery` and `blood build delivery.main --dev -o "$scratch/cowork-delivery"`. Run tests sequentially in a private fixture home.
