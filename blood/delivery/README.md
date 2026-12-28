# Offline Blood desktop delivery

`delivery.main` packages three already built Blood programs into a **new scratch directory**. It never starts them. The directory name is mandatory, must be absolute, and must have a trusted existing parent. An empty directory, an existing app or a link at that path is an error. Supply only your own inputs. The caller chooses the target architecture. Use the Mac preview option below to produce a runnable local bundle.

## Try a macOS build

Run this from the repository root on Apple silicon after preparing the Blood workspace and adding the desktop package. The commands use a fresh home, build each executable and leave the opt-in bundle in the printed scratch tree. For Intel layout fixtures the target key is `macos-x86_64`.

```sh
(
  set -eu
  cd blood
  scratch="$(mktemp -d /tmp/cowork-blood-delivery.XXXXXXXX)"
  printf 'Scratch directory %s\n' "$scratch"
  mkdir -p "$scratch/bin" "$scratch/home/.blood/bin" "$scratch/tmp"
  ln -s "$HOME/.blood/default/blood" "$scratch/home/.blood/bin/blood"
  env -i HOME="$scratch/home" TMPDIR="$scratch/tmp" SCRATCH="$scratch" \
    PATH="$scratch/home/.blood/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin" \
    BLOOD_OFFLINE=1 BLOOD_TOOLCHAIN=local /bin/sh -eu -c '
      blood build desktop.main -o "$SCRATCH/bin/cowork-desktop" --all-errors
      blood build server.main -o "$SCRATCH/bin/cowork-server" --all-errors
      blood build cli.main -o "$SCRATCH/bin/cowork" --all-errors
      blood build delivery.main -o "$SCRATCH/cowork-delivery" --all-errors
      "$SCRATCH/cowork-delivery" --seal-macos macos-aarch64 1.4.0 "$SCRATCH/bin" "$SCRATCH/trial" \
        ../crates/cowork-desktop/packaging/icons/icon.icns
    '
)
```

For a workspace without `desktop.main`, run `blood test delivery/` in the prepared workspace. Tests supply nonempty, inert files for all three programs. They require no GUI, real installation, private signing key or account.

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

`.github/workflows/blood-dev-release.yml` builds Blood for Mac, Windows and Linux from main and puts the packages on the releases page as the prerelease `blood-dev-VERSION`. No installed Cowork takes it for an update: apps read `latest.json` of GitHub's latest release, a prerelease is never that one, and it has no update feed of its own. `sign-macos.sh` signs the Mac app with the certificate of the Rust releases and has Apple notarize it.

```sh
gh api -X POST repos/OWNER/REPO/actions/workflows/blood-dev-release.yml/dispatches -f ref=main -f 'inputs[publish]=true'
```

Leave `publish` out to build, sign and start the packages without publishing them.

## Inputs and layouts

The command takes the platform, a numeric `major.minor.patch` version, an input directory, a new output directory and an optional icon path. Use `aarch64` or `x86_64` for the CPU. The input names are `cowork-desktop`, `cowork-server` and `cowork`, with `.exe` on Windows. The packager checks for a local `icon.icns`, `icon.png` or `icon.ico` in the input directory when no icon argument was given. The three programs should be ordinary, nonempty files of at most 1 GiB each. Icons have a 16 MiB limit. Reads use no-follow descriptors and bounded chunks.

| Platform | Development tree under the scratch root | Archive and update target |
| --- | --- | --- |
| `macos-aarch64`, `macos-x86_64` | `Cowork Blood.app` with its own identifier, Info.plist and Contents/Resources | `.app.tar.zst` rooted at `Cowork.app`, with `darwin-<cpu>` |
| `windows-aarch64`, `windows-x86_64` | `Cowork Blood` with all three .exe files and `vcruntime140.dll` at its root | `.tar.zst` at the install-directory root, with `windows-<cpu>` |
| `linux-aarch64`, `linux-x86_64` | `Cowork.AppDir` with `AppRun`, a desktop entry and the three programs in `usr/bin`, with `libwgpu_native.so` | A development `.AppDir.tar.zst` checked by private extraction. Only prebuilt `Cowork.AppImage` and `Cowork.deb` inputs generate native `linux-<cpu>-appimage` and `linux-<cpu>-deb` targets |

Each package has a `cowork-package.json` with its version and update target, beside the programs or in `Contents/Resources` on a Mac. The programs read it for `--version`, and the app shows it under **Settings → Updates**.

The Windows programs need Microsoft's `vcruntime140.dll`, which a new computer doesn't have. Put it beside them in the input directory, from `VC\Redist\MSVC\<version>\<x64 or arm64>\Microsoft.VC*.CRT` in the folder of Visual Studio. The packager refuses to work without it.

The Linux app draws with `libwgpu_native.so`, which no distribution has. Put that file beside the three programs in the input directory. The packager copies it into `usr/bin` and changes the library folder in the packaged copy of the app to its own folder. Without the file it refuses to make a package that would only start on the computer that built it. The other libraries come with any Linux desktop: Wayland, XCB, xkbcommon, HarfBuzz, Fontconfig, FreeType, D-Bus and OpenSSL 3. The app also needs a Vulkan driver. A program runs on distributions with the same or a newer glibc than the one of the build computer.

The Mac launch program is `Contents/MacOS/Cowork`. Its sibling is `cowork-server`. The CLI is `Contents/Helpers/cowork` with relative links to the same desktop and server named `cowork-desktop` and `cowork-server`. `Cowork` and `cowork` cannot share a directory on a case-insensitive volume. `delivery.discover` checks the programs, resolves bundled aliases and verifies both sibling lookups. It never executes code or consults PATH. The Linux AppRun link points into `usr/bin`. Build Mac and Linux layouts on a host with executable modes and symbolic links.

## Update and uninstall

A package can't update itself, as it has no release key. Quit Cowork and put the new version in the place of the old one. Chats, settings and keys are in `~/.cowork-blood-desktop`, outside the package, and the new version opens them. An older version refuses chats that a newer one has converted.

To uninstall, delete the package. Your data stays for the next installation. To remove that too, delete `~/.cowork-blood-desktop`. Projects keep a `.cowork` folder with their own settings. If you came from the Rust app, its `~/.cowork` isn't touched by either.

## What the check proves

The `assets` directory holds the development archive and, for supported updater payloads, a local `updater-fragment-*.json` with the platform, version, file names, sizes and SHA-256 digests. The CLI reads that fragment back with `release`, assembles a signed fixture manifest using a disposable in-memory key, and asks `updater` to verify it against the independent public key. Each target goes through check, stage, mock install and rollback in a new temporary session. Windows and Mac layouts are rediscovered after installation. Linux installers stay inert. Only their signed bytes and the format checks in `updater` are verified. The AppDir archive is never labeled as an installer.

The disposable key and fixture feed are discarded. The unsigned fragment stays local. This flow never publishes, replaces a running app, uses a developer identity or contacts a notarization service. Remove the scratch directory after testing.

Focused checks from `blood/` are `blood test delivery/`, `blood check delivery/`, `blood lint delivery/` and `blood build delivery.main -o "$scratch/cowork-delivery"`. Run tests sequentially in a private fixture home.
