#!/usr/bin/env python3
"""Link just the test driver against an existing desktop build. No Cargo or installs."""
import argparse
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def link_desktop(target: Path, scratch: Path, env: dict):
    # Cargo has no mode to link a small external driver read-only against a warm target.
    # Pick the exact dependencies of the rlib, including their feature sets.
    deps = target / "deps"
    library = max(
        deps.glob("libcowork_desktop-*.rlib"), key=lambda p: p.stat().st_mtime, default=None
    )
    if not library:
        raise SystemExit("Missing compiled cowork-desktop library. See clients/README.md.")
    stamps = target / ".fingerprint"
    name = library.stem[3:].replace("cowork_", "cowork-")
    metadata = json.loads((stamps / name / "lib-cowork_desktop.json").read_bytes())
    args = [
        "--edition=2024", HERE / "desktop.rs", "-L", f"dependency={deps}",
        "--extern", f"cowork_desktop={library}", "-o", scratch / "desktop",
    ]
    for _, crate, _, fingerprint in metadata["deps"]:
        if crate in ("tokio", "cowork_protocol", "serde_json"):
            # Cargo saves a little-endian hex digest in each dependency stamp.
            digest = fingerprint.to_bytes(8, "little").hex()
            stamp = next(
                (p for p in stamps.glob(f"*/lib-{crate}") if p.read_text() == digest), None
            )
            if not stamp:
                raise SystemExit(f"Missing matching {crate} in {target}. Use a current desktop cache.")
            artifact = stamp.parent.name.split("-")[-1]
            args.extend(["--extern", f"{crate}={deps}/lib{crate}-{artifact}.rlib"])
    for directory in (target / "build").glob("*/out"):
        args.extend(["-L", f"native={directory}"])
    rustc = shutil.which("rustc")
    if not rustc:
        raise SystemExit("Missing installed rustc for the cached library.")
    compiler_env = {
        **env,
        "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
        "RUSTUP_AUTO_INSTALL": "0",
        "RUSTUP_NO_UPDATE_CHECK": "1",
    }
    toolchain = subprocess.check_output(
        [rustc, "--print", "sysroot"], text=True, env=compiler_env, cwd=ROOT,
    ).strip()
    subprocess.run([Path(toolchain) / "bin/rustc", *args], env=env, cwd=scratch, check=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("server", type=Path, help="absolute or relative path to the native server")
    parser.add_argument("--desktop-only", action="store_true", help="skip the phone and its listener")
    parser.add_argument("--target", type=Path, default=ROOT / "target/release")
    parser.add_argument("--modules", type=Path, default=ROOT / "node_modules")
    args = parser.parse_args()
    server = args.server.resolve(strict=True)
    if not server.is_file() or not os.access(server, os.X_OK):
        parser.error("expected a native cowork-server executable")
    node, bun = shutil.which("node"), shutil.which("bun")
    if not node or not bun:
        parser.error("expected installed node and bun executables")
    with tempfile.TemporaryDirectory(prefix="cowork-clients-") as tmp:
        scratch = Path(tmp).resolve()
        for directory in ("home", "workspace", "tmp", "user"):
            (scratch / directory).mkdir()
        # Allow-list the environment, including the one ServerManager passes to its child.
        env = {
            "HOME": str(scratch / "home"),
            "XDG_CONFIG_HOME": str(scratch / "home/config"),
            "XDG_CACHE_HOME": str(scratch / "home/cache"),
            "TMPDIR": str(scratch / "tmp"),
            "PATH": "/usr/bin:/bin",
            "COWORK_HOME_OVERRIDE": str(scratch / "home"),
            "COWORK_DESKTOP_USER_DATA_DIR": str(scratch / "user"),
            "COWORK_DESKTOP_SIDECAR_PATH": str(server),
            "COWORK_RUNTIME_ALLOW_NETWORK": "0",
            "AGENT_ENABLE_MCP": "0",
            "COWORK_DISABLE_RUNTIME": "1",
            "COWORK_OPENTUNNEL_DISABLE": "1",
            "COWORK_MODELS_DEV_REFRESH": "0",
            "COWORK_DISABLE_NETWORK_TELEMETRY": "1",
        }
        link_desktop(args.target.resolve(), scratch, env)
        # Both dynamic Expo imports must resolve to the same run-local, in-memory store.
        fake_store = scratch / "node_modules" / "expo-secure-store"
        fake_store.mkdir(parents=True)
        shutil.copyfile(HERE / "secure-store.cjs", fake_store / "index.js")
        subprocess.run(
            [bun, "--no-install", "--no-env-file", "build", HERE / "clients.ts",
             "--target=node", "--format=cjs", "--external=expo-secure-store",
             "--external=expo-modules-core", f"--outfile={scratch}/clients.cjs"],
            cwd=scratch, env={**env, "NODE_PATH": str(args.modules.resolve())}, check=True,
        )
        cmd = [node, "clients.cjs"]
        if not args.desktop_only:
            cmd.append("--mobile")
        raise SystemExit(subprocess.run(cmd, env=env, cwd=scratch, timeout=90).returncode)


if __name__ == "__main__":
    main()
