import { describe, expect, test } from "bun:test";
import fs from "node:fs/promises";
import path from "node:path";

import { connectRustJsonRpc, startRustTestServer } from "./helpers/rustServerHarness";

describe("Rust cowork-server skills and MCP routes", () => {
  test("discovers workspace skills and manages MCP server configs over JSON-RPC", async () => {
    const srv = await startRustTestServer();
    try {
      const skillDir = path.join(srv.workspaceDir, ".cowork", "skills", "custom-wire-skill");
      await fs.mkdir(skillDir, { recursive: true });
      await fs.writeFile(
        path.join(skillDir, "SKILL.md"),
        [
          "---",
          'name: "custom-wire-skill"',
          'description: "Verifies Rust skill discovery over JSON-RPC"',
          "---",
          "",
          "# Custom Wire Skill",
          "Use this skill in integration tests.",
        ].join("\n"),
        "utf8",
      );

      const rpc = await connectRustJsonRpc(srv.wsUrl);
      const listSkillsRes = await rpc.request("cowork/skills/list", { cwd: srv.workspaceDir });
      expect(JSON.stringify(listSkillsRes)).toContain("custom-wire-skill");

      const singleSkill = await rpc.request("cowork/skills/read", {
        cwd: srv.workspaceDir,
        skillName: "custom-wire-skill",
      });
      expect(JSON.stringify(singleSkill)).toContain("Custom Wire Skill");

      await rpc.request("cowork/mcp/server/upsert", {
        cwd: srv.workspaceDir,
        source: "workspace",
        server: {
          name: "echo-stdio",
          transport: {
            type: "stdio",
            command: "echo",
            args: ["hello"],
          },
          enabled: false,
        },
      });

      const mcpRead = await rpc.request("cowork/mcp/servers/read", { cwd: srv.workspaceDir });
      expect(JSON.stringify(mcpRead)).toContain("echo-stdio");

      await rpc.request("cowork/mcp/server/delete", {
        cwd: srv.workspaceDir,
        source: "workspace",
        name: "echo-stdio",
      });
      rpc.close();
    } finally {
      await srv.stop();
    }
  }, 30_000);
});
