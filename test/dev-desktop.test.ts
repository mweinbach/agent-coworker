import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";

import {
  classifyChanges,
  createTrackedFileListCache,
  isDioxusVersionOutput,
  isPatchableDesktopRelPath,
  listTrackedFiles,
  matchesRequiredDxVersion,
  parseDevArgs,
  parseDevRuntimeSelector,
  pruneWorkspaceCargoToml,
  REQUIRED_DX_VERSION,
  rewriteDesktopCargoTomlBinOnly,
  rewriteDesktopLibAsBinEntry,
  selectMode,
  type TrackedFileListCache,
} from "../scripts/dev_desktop";
import { scratchRoots } from "../src/platform/scratchRoots";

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

  test("parseDevRuntimeSelector defaults to Blood and strips Rust opt-in flags", () => {
    expect(parseDevRuntimeSelector(["--scene", "chat-demo"])).toEqual({
      rust: false,
      rest: ["--scene", "chat-demo"],
    });
    expect(parseDevRuntimeSelector(["--rust", "--mode", "restart"])).toEqual({
      rust: true,
      rest: ["--mode", "restart"],
    });
    expect(parseDevRuntimeSelector(["--runtime", "rust", "--no-server-watch"])).toEqual({
      rust: true,
      rest: ["--no-server-watch"],
    });
    expect(parseDevRuntimeSelector(["--runtime=blood", "--rust", "--runtime=rust"])).toEqual({
      rust: true,
      rest: [],
    });
    expect(parseDevRuntimeSelector(["--runtime", "rust", "--runtime", "blood"])).toEqual({
      rust: false,
      rest: [],
    });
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

  test("listTrackedFiles caches git output across idle polls and refreshes on index or interval changes", () => {
    const tmp = fs.mkdtempSync(path.join(scratchRoots()[0] ?? "/tmp", "cowork-dev-list-"));
    try {
      fs.mkdirSync(path.join(tmp, ".git"));
      fs.mkdirSync(path.join(tmp, "src"));
      fs.writeFileSync(path.join(tmp, "src", "a.rs"), "fn a() {}\n");
      const indexPath = path.join(tmp, ".git", "index");
      fs.writeFileSync(indexPath, "idx-v1");

      const calls: string[][] = [];
      let cachedOut = "100644 deadbeef 0\tsrc/a.rs\0";
      let othersOut = "";
      const runGit = (_root: string, args: readonly string[]) => {
        calls.push([...args]);
        if (args.includes("--cached")) return cachedOut;
        return othersOut;
      };

      const listCache: TrackedFileListCache = createTrackedFileListCache();
      expect(
        listTrackedFiles(tmp, ["src"], listCache, {
          nowMs: 1000,
          untrackedIntervalMs: 2000,
          runGit,
        }),
      ).toEqual(["src/a.rs"]);
      expect(calls).toHaveLength(2);

      // Unchanged .git/index and within untracked rescan interval: zero git calls.
      expect(
        listTrackedFiles(tmp, ["src"], listCache, {
          nowMs: 1150,
          untrackedIntervalMs: 2000,
          runGit,
        }),
      ).toEqual(["src/a.rs"]);
      expect(calls).toHaveLength(2);

      // Once untracked interval elapses, only `--others` runs.
      othersOut = "src/new.rs\0";
      expect(
        listTrackedFiles(tmp, ["src"], listCache, {
          nowMs: 3000,
          untrackedIntervalMs: 2000,
          runGit,
        }),
      ).toEqual(["src/a.rs", "src/new.rs"]);
      expect(calls).toHaveLength(3);
      expect(calls[2]).toContain("--others");

      // Changing .git/index immediately refreshes both `--cached` and `--others`.
      fs.writeFileSync(indexPath, "idx-v2-longer");
      cachedOut = ["100644 deadbeef 0\tsrc/a.rs", "100644 cafebabe 0\tsrc/new.rs", ""].join("\0");
      othersOut = "";
      expect(
        listTrackedFiles(tmp, ["src"], listCache, {
          nowMs: 3150,
          untrackedIntervalMs: 2000,
          runGit,
        }),
      ).toEqual(["src/a.rs", "src/new.rs"]);
      expect(calls).toHaveLength(5);

      // Non-git fallback caches directory walks until untrackedIntervalMs elapses.
      const fallbackCache = createTrackedFileListCache();
      const throwingGit = () => {
        throw new Error("no git");
      };
      expect(
        listTrackedFiles(tmp, ["src"], fallbackCache, {
          nowMs: 1000,
          untrackedIntervalMs: 2000,
          runGit: throwingGit,
        }),
      ).toEqual(["src/a.rs"]);
      fs.writeFileSync(path.join(tmp, "src", "b.rs"), "fn b() {}\n");
      expect(
        listTrackedFiles(tmp, ["src"], fallbackCache, {
          nowMs: 1500,
          untrackedIntervalMs: 2000,
          runGit: throwingGit,
        }),
      ).toEqual(["src/a.rs"]);
      expect(
        listTrackedFiles(tmp, ["src"], fallbackCache, {
          nowMs: 3000,
          untrackedIntervalMs: 2000,
          runGit: throwingGit,
        }),
      ).toEqual(["src/a.rs", "src/b.rs"]);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
