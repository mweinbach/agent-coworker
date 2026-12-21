import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";

import {
  classifyChanges,
  isDioxusVersionOutput,
  isPatchableDesktopRelPath,
  matchesRequiredDxVersion,
  parseDevArgs,
  pruneWorkspaceCargoToml,
  REQUIRED_DX_VERSION,
  rewriteDesktopCargoTomlBinOnly,
  rewriteDesktopLibAsBinEntry,
  selectMode,
} from "../scripts/dev_desktop";

const REPO_ROOT = path.resolve(import.meta.dir, "..");

describe("scripts/dev_desktop helpers", () => {
  test("parseDevArgs handles flags and forwards remaining args to the app", () => {
    const parsed = parseDevArgs([
      "--mode",
      "hot",
      "--port=19001",
      "--no-server-watch",
      "--",
      "--scene",
      "chat-demo",
      "--theme",
      "dark",
    ]);
    expect(parsed.mode).toBe("hot");
    expect(parsed.port).toBe(19001);
    expect(parsed.watchServer).toBe(false);
    expect(parsed.appArgs).toEqual(["--scene", "chat-demo", "--theme", "dark"]);

    const implicitForward = parseDevArgs(["--scene", "settings"]);
    expect(implicitForward.mode).toBe("auto");
    expect(implicitForward.appArgs).toEqual(["--scene", "settings"]);

    expect(() => parseDevArgs(["--mode", "invalid"])).toThrow();
    expect(() => parseDevArgs(["--port", "0"])).toThrow();
  });

  test("dx version matching accepts pinned dioxus-cli and rejects unrelated binaries", () => {
    expect(isDioxusVersionOutput(`dioxus ${REQUIRED_DX_VERSION} (57d6794)`)).toBe(true);
    expect(matchesRequiredDxVersion(`dioxus ${REQUIRED_DX_VERSION} (57d6794)`)).toBe(true);
    expect(matchesRequiredDxVersion(`dioxus-cli v${REQUIRED_DX_VERSION}`)).toBe(true);
    expect(matchesRequiredDxVersion("dioxus 0.7.100")).toBe(false);
    expect(matchesRequiredDxVersion("deno 2.0.0")).toBe(false);
    expect(isDioxusVersionOutput("deno 2.0.0")).toBe(false);
  });

  test("selectMode respects explicit mode, platform defaults, whitespace args, and dx presence", () => {
    const ready = {
      kind: "ready" as const,
      path: "/bin/dx",
      version: `dioxus ${REQUIRED_DX_VERSION}`,
    };
    const missing = { kind: "missing" as const };

    expect(selectMode("auto", "darwin", ready, ["--scene", "chat-demo"])).toEqual({
      kind: "hot",
      dxPath: "/bin/dx",
    });
    expect(selectMode("auto", "linux", ready, [])).toEqual({ kind: "hot", dxPath: "/bin/dx" });
    expect(selectMode("auto", "win32", ready, []).kind).toBe("restart");
    expect(selectMode("auto", "darwin", missing, []).kind).toBe("restart");
    expect(selectMode("auto", "darwin", ready, ["has space"]).kind).toBe("restart");
    expect(() => selectMode("hot", "darwin", missing, [])).toThrow();
    expect(() => selectMode("hot", "darwin", ready, ["has space"])).toThrow();
    expect(selectMode("restart", "darwin", ready, [])).toEqual({ kind: "restart", reason: null });
  });

  test("isPatchableDesktopRelPath matches guarded Rust UI/state files only", () => {
    expect(isPatchableDesktopRelPath("src/views/shell/sidebar.rs")).toBe(true);
    expect(isPatchableDesktopRelPath("src/views/mod.rs")).toBe(true);
    expect(isPatchableDesktopRelPath("src/theme.rs")).toBe(true);
    expect(isPatchableDesktopRelPath("src/state/mod.rs")).toBe(true);
    expect(isPatchableDesktopRelPath("src/state/reduce_settings.rs")).toBe(true);
    expect(isPatchableDesktopRelPath("src/views/base/activity/beam.wgsl")).toBe(false);
    expect(isPatchableDesktopRelPath("src/native/server_manager.rs")).toBe(false);
    expect(isPatchableDesktopRelPath("src/lib.rs")).toBe(false);
    expect(isPatchableDesktopRelPath("Cargo.toml")).toBe(false);
  });

  test("classifyChanges distinguishes live patches, desktop restarts, and server rebuilds", () => {
    const viewEdit = classifyChanges(
      { added: [], removed: [], modified: ["crates/cowork-desktop/src/views/shell/sidebar.rs"] },
      true,
    );
    expect(viewEdit.desktopAction).toBe("patch");
    expect(viewEdit.desktopPatchFiles).toEqual([
      "crates/cowork-desktop/src/views/shell/sidebar.rs",
    ]);
    expect(viewEdit.rebuildServer).toBe(false);

    const addedView = classifyChanges(
      { added: ["crates/cowork-desktop/src/views/new_view.rs"], removed: [], modified: [] },
      true,
    );
    expect(addedView.desktopAction).toBe("restart");
    expect(addedView.rebuildServer).toBe(false);

    const backendEdit = classifyChanges(
      { added: [], removed: [], modified: ["crates/cowork-harness/src/lib.rs"] },
      true,
    );
    expect(backendEdit.desktopAction).toBe("none");
    expect(backendEdit.rebuildServer).toBe(true);

    const backendNoWatch = classifyChanges(
      { added: [], removed: [], modified: ["crates/cowork-server/src/main.rs"] },
      false,
    );
    expect(backendNoWatch.desktopAction).toBe("none");
    expect(backendNoWatch.rebuildServer).toBe(false);

    const sharedEdit = classifyChanges(
      { added: [], removed: [], modified: ["crates/cowork-protocol/src/methods.rs"] },
      true,
    );
    expect(sharedEdit.desktopAction).toBe("restart");
    expect(sharedEdit.rebuildServer).toBe(true);

    const vizEdit = classifyChanges(
      { added: [], removed: [], modified: ["crates/cowork-visualization/src/lib.rs"] },
      true,
    );
    expect(vizEdit.desktopAction).toBe("restart");
    expect(vizEdit.rebuildServer).toBe(false);
  });

  test("mirror transforms rewrite workspace, bin-only desktop manifest, and lib.rs preserving lines", () => {
    const rootToml = fs.readFileSync(path.join(REPO_ROOT, "Cargo.toml"), "utf8");
    const pruned = pruneWorkspaceCargoToml(rootToml);
    expect(pruned).toContain('"crates/cowork-desktop"');
    expect(pruned).not.toMatch(/members\s*=\s*\[[^\]]*"crates\/cowork-server"/);
    expect(pruned).toContain("[profile.rune-hot]");

    const desktopToml = fs.readFileSync(
      path.join(REPO_ROOT, "crates/cowork-desktop/Cargo.toml"),
      "utf8",
    );
    const binOnly = rewriteDesktopCargoTomlBinOnly(desktopToml);
    expect(binOnly).toContain("autolib = false");
    expect(binOnly).toContain('path = "src/lib.rs"');
    expect(binOnly).not.toContain('path = "src/main.rs"');
    expect(binOnly).not.toContain("[lib]");
    expect(binOnly).not.toContain("[[bench]]");

    const libSrc = fs.readFileSync(
      path.join(REPO_ROOT, "crates/cowork-desktop/src/lib.rs"),
      "utf8",
    );
    const rewrittenLib = rewriteDesktopLibAsBinEntry(libSrc);
    const origLines = libSrc.split("\n");
    const newLines = rewrittenLib.split("\n");
    const pubModIdx = origLines.indexOf("pub mod actions;");
    expect(pubModIdx).toBeGreaterThan(0);
    expect(newLines[pubModIdx]).toBe("pub mod actions;");
    expect(rewrittenLib).toContain("#![allow(dead_code, unused_imports)]");
    expect(rewrittenLib).toContain("fn main() {");
  });
});
