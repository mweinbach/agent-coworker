import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";

import {
  type BloodPackageGraph,
  buildBloodDesktopArgs,
  classifyBloodChanges,
  computeBloodClosures,
  hasExplicitBloodServer,
  instanceActionBody,
  isBloodSceneRun,
  parseBloodDeps,
  parseBloodDevArgs,
  parseBloodPackageName,
  readBloodPackageGraph,
  resolveBloodDevHome,
} from "../scripts/dev_blood_desktop";

const REPO_ROOT = path.resolve(import.meta.dir, "..");

function makeGraph(
  depsByPkg: Record<string, string[]>,
  pkgByDir: Record<string, string>,
): BloodPackageGraph {
  const deps = new Map<string, Set<string>>();
  for (const [pkg, list] of Object.entries(depsByPkg)) deps.set(pkg, new Set(list));
  const { serverPkgs, desktopPkgs } = computeBloodClosures(deps);
  return { pkgByDir: new Map(Object.entries(pkgByDir)), serverPkgs, desktopPkgs };
}

const SAMPLE_GRAPH = makeGraph(
  {
    server: ["harness", "config", "protocol", "builtin_files"],
    desktop: ["client", "config", "protocol", "documents", "host_path", "desktop_kit"],
    desktop_kit: ["host_path"],
    harness: ["tools", "config"],
    client: ["config", "protocol"],
    config: ["config_core"],
    config_core: [],
    protocol: ["wire"],
    wire: [],
    documents: ["doc_files"],
    doc_files: [],
    tools: [],
    builtin_files: [],
    host_path: [],
    prompts: ["wire"],
  },
  {
    server: "server",
    desktop: "desktop",
    desktop_kit: "desktop_kit",
    harness: "harness",
    client: "client",
    config: "config",
    config_core: "config_core",
    protocol: "protocol",
    documents: "documents",
    prompts: "prompts",
    builtin_files: "builtin_files",
    cli: "cli",
  },
);

describe("scripts/dev_blood_desktop helpers", () => {
  test("parseBloodDevArgs handles options and forwards desktop/scene args verbatim", () => {
    expect(
      parseBloodDevArgs([
        "--no-server-watch",
        "--build-server",
        "--release",
        "--",
        "--dir",
        "/work/app",
      ]),
    ).toEqual({
      watchServer: false,
      buildServer: true,
      release: true,
      help: false,
      appArgs: ["--dir", "/work/app"],
    });

    expect(parseBloodDevArgs(["--scene", "chat-demo", "--theme", "dark"])).toMatchObject({
      watchServer: true,
      buildServer: null,
      release: false,
      appArgs: ["--scene", "chat-demo", "--theme", "dark"],
    });
    expect(parseBloodDevArgs(["-h"]).help).toBe(true);
    expect(parseBloodDevArgs(["--dev", "--release", "--no-build-server"])).toMatchObject({
      release: true,
      buildServer: false,
    });
  });

  test("scene and explicit server detection match Blood desktop flags", () => {
    expect(isBloodSceneRun(["--scene", "chat-demo"])).toBe(true);
    expect(isBloodSceneRun(["--theme", "dark", "--scene-test"])).toBe(true);
    expect(isBloodSceneRun(["--dir", "/work/app"])).toBe(false);

    expect(hasExplicitBloodServer(["--server", "/bin/server"], {})).toBe(true);
    expect(hasExplicitBloodServer([], { COWORK_SERVER_BINARY: "/tmp/custom-server" })).toBe(true);
    expect(hasExplicitBloodServer([], {})).toBe(false);
  });

  test("home resolution prefers --home, then COWORK_HOME_OVERRIDE, then Blood's default profile", () => {
    const homeFromArg = resolveBloodDevHome(["--home", "/tmp/blood-home"], {
      COWORK_HOME_OVERRIDE: "/tmp/other-home",
      HOME: "/Users/tester",
    });
    expect(homeFromArg).toBe(path.resolve("/tmp/blood-home"));
    expect(
      resolveBloodDevHome([], { COWORK_HOME_OVERRIDE: "/tmp/override", HOME: "/Users/tester" }),
    ).toBe(path.resolve("/tmp/override"));
    expect(resolveBloodDevHome([], { HOME: "/Users/tester" })).toBe(
      path.join("/Users/tester", ".cowork-blood-desktop"),
    );
  });

  test("buildBloodDesktopArgs keeps scene args[0] intact and appends missing profile/server flags", () => {
    expect(
      buildBloodDesktopArgs({
        appArgs: ["--scene", "chat-demo", "--snap", "/tmp/a.png"],
        sceneRun: true,
        home: "/tmp/home",
        serverPath: "/tmp/server",
      }),
    ).toEqual(["--scene", "chat-demo", "--snap", "/tmp/a.png"]);

    expect(
      buildBloodDesktopArgs({
        appArgs: ["--dir", "/work"],
        sceneRun: false,
        home: "/tmp/home",
        serverPath: "/tmp/server",
      }),
    ).toEqual(["--dir", "/work", "--home", "/tmp/home", "--server", "/tmp/server"]);

    expect(
      buildBloodDesktopArgs({
        appArgs: ["--home", "/custom", "--server", "/custom-server"],
        sceneRun: false,
        home: "/tmp/home",
        serverPath: "/tmp/server",
      }),
    ).toEqual(["--home", "/custom", "--server", "/custom-server"]);
  });

  test("instanceActionBody writes the JSON shape desktop Request.read expects", () => {
    expect(JSON.parse(instanceActionBody("restart"))).toEqual({
      open: "main",
      chat: "",
      folder: "",
      action: "restart",
    });
    expect(JSON.parse(instanceActionBody("restart-server"))).toEqual({
      open: "main",
      chat: "",
      folder: "",
      action: "restart-server",
    });
  });

  test("parseBloodPackageName and parseBloodDeps read manifests with nested brackets and comments", () => {
    const manifest = `Package {
    name: "demo_pkg"
    entry: "demo.main"
    caps: []
    // A comment mentioning name: "fake" must be ignored
    deps: [
        Dep { name: "one" }
        Dep { name: "ui", allow_callbacks: ["cb_a", "cb_b"] } // trailing name: "also_fake"
        Dep { name: "two", source: .Blood }
    ]
    ffi: Ffi { symbols: ["ignored"] }
}`;
    expect(parseBloodPackageName(manifest)).toBe("demo_pkg");
    expect(parseBloodDeps(manifest).sort()).toEqual(["one", "two", "ui"]);
    expect(parseBloodDeps('Package {\n    name: "x"\n    deps: []\n}')).toEqual([]);
  });

  test("computeBloodClosures walks transitive deps and includes the root package", () => {
    const { serverPkgs, desktopPkgs } = computeBloodClosures(
      new Map([
        ["server", new Set(["a"])],
        ["a", new Set(["b"])],
        ["b", new Set(["a", "c"])],
        ["c", new Set()],
        ["desktop", new Set(["z"])],
        ["z", new Set()],
      ]),
    );
    expect([...serverPkgs].sort()).toEqual(["a", "b", "c", "server"]);
    expect([...desktopPkgs].sort()).toEqual(["desktop", "z"]);
  });

  test("dedicated test edits don't restart the app or hide simultaneous source changes", () => {
    const diff = {
      added: ["blood/desktop/src/feed_tests.blood"],
      removed: ["blood/server/src/tests.blood"],
      modified: ["blood/protocol/src/frames_test.blood"],
    };
    const plan = () => classifyBloodChanges(diff, SAMPLE_GRAPH, { watchServer: true });
    expect(plan()).toEqual({
      rebuildDesktop: false,
      rebuildServer: false,
      reasons: [],
      embedScripts: [],
    });
    diff.modified.push("blood/desktop/src/feed.blood");
    expect(plan()).toMatchObject({
      rebuildDesktop: true,
      rebuildServer: false,
      reasons: ["blood/desktop/src/feed.blood"],
    });
  });

  test("classifyBloodChanges separates desktop-only, server-only, shared, and asset edits", () => {
    const none = { added: [], removed: [], modified: [] };

    const desktopOnly = classifyBloodChanges(
      { ...none, modified: ["blood/desktop/src/views_extra.blood"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(desktopOnly.rebuildDesktop).toBe(true);
    expect(desktopOnly.rebuildServer).toBe(false);

    const serverOnly = classifyBloodChanges(
      { ...none, modified: ["blood/harness/src/prompt.blood"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(serverOnly.rebuildServer).toBe(true);
    expect(serverOnly.rebuildDesktop).toBe(false);

    const shared = classifyBloodChanges(
      { ...none, modified: ["blood/protocol/src/methods.blood"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(shared.rebuildServer).toBe(true);
    expect(shared.rebuildDesktop).toBe(true);

    const unreferenced = classifyBloodChanges(
      { ...none, modified: ["blood/cli/src/main.blood"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(unreferenced.rebuildServer).toBe(false);
    expect(unreferenced.rebuildDesktop).toBe(false);

    const noWatch = classifyBloodChanges(
      { ...none, modified: ["blood/server/src/main.blood"] },
      SAMPLE_GRAPH,
      { watchServer: false },
    );
    expect(noWatch.rebuildServer).toBe(false);
    expect(noWatch.rebuildDesktop).toBe(false);

    const configAsset = classifyBloodChanges(
      { ...none, modified: ["config/models-dev.json"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(configAsset.embedScripts).toEqual(["blood/config_core/embed.sh"]);
    expect(configAsset.rebuildServer).toBe(true);
    expect(configAsset.rebuildDesktop).toBe(true);

    const skillAsset = classifyBloodChanges(
      { ...none, added: ["skills/new-skill/SKILL.md"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(skillAsset.embedScripts).toEqual(["blood/builtin_files/embed.sh"]);
    expect(skillAsset.rebuildServer).toBe(true);
    expect(skillAsset.rebuildDesktop).toBe(false);

    const interFont = classifyBloodChanges(
      { ...none, modified: ["blood/desktop_kit/fonts/Inter-Regular.ttf"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(interFont.embedScripts).toEqual(["blood/desktop_kit/embed.sh"]);
    expect(interFont.rebuildDesktop).toBe(true);
    expect(interFont.rebuildServer).toBe(false);

    const readme = classifyBloodChanges(
      { ...none, modified: ["blood/README.md", "blood/desktop/README.md"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(readme.rebuildDesktop).toBe(false);
    expect(readme.rebuildServer).toBe(false);

    const generated = classifyBloodChanges(
      {
        ...none,
        modified: ["blood/config_core/src/bundled.blood", "blood/desktop_kit/src/inter.blood"],
      },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(generated.rebuildDesktop).toBe(false);
    expect(generated.rebuildServer).toBe(false);
    expect(generated.embedScripts).toEqual([]);

    const workspaceManifest = classifyBloodChanges(
      { ...none, modified: ["blood/workspace.blood"] },
      SAMPLE_GRAPH,
      { watchServer: true },
    );
    expect(workspaceManifest.rebuildServer).toBe(true);
    expect(workspaceManifest.rebuildDesktop).toBe(true);
  });

  test("readBloodPackageGraph reads real repo manifests and maps Blood closures accurately", () => {
    const graph = readBloodPackageGraph(REPO_ROOT);
    expect(graph.pkgByDir.get("desktop")).toBe("desktop");
    expect(graph.pkgByDir.get("server")).toBe("server");
    expect(graph.serverPkgs.has("server")).toBe(true);
    expect(graph.desktopPkgs.has("desktop")).toBe(true);
    // The server never links the desktop UI package.
    expect(graph.serverPkgs.has("desktop")).toBe(false);
  });
});
