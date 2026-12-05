import { describe, expect, test } from "bun:test";

import {
  jsonRpcControlRequestSchemas,
  jsonRpcControlResultSchemas,
} from "../src/shared/jsonrpcControlSchemas";

const geminiControls = {
  nativeWebSearch: true,
  nativeImageSearch: false,
  nativeWebSearchTypes: ["web_search", "image_search"],
  nativeUrlContext: false,
  nativeFileSearch: { storeNames: ["fileSearchStores/docs"], topK: 4 },
  nativeGoogleMaps: { enableWidget: true, latitude: 37.5, longitude: -122.4 },
  thinkingConfig: { thinkingLevel: "low" },
};

const mcpServer = {
  name: "crm",
  url: "https://mcp.example.com/mcp",
  headers: { Authorization: "Bearer t" },
  credential: "secret",
};

describe("session provider options schema", () => {
  const apply = jsonRpcControlRequestSchemas["cowork/session/defaults/apply"];
  const applyResult = jsonRpcControlResultSchemas["cowork/session/defaults/apply"];

  function applyWithGoogle(google: Record<string, unknown>) {
    return { cwd: "/tmp/ws", config: { providerOptions: { google } } };
  }

  function sessionConfigWithGoogle(google: Record<string, unknown>) {
    return {
      event: {
        type: "session_config",
        sessionId: "s1",
        config: { providerOptions: { google } },
      },
    };
  }

  test("accepts the editable Gemini controls", () => {
    expect(apply.safeParse(applyWithGoogle(geminiControls)).success).toBe(true);
    expect(applyResult.safeParse(sessionConfigWithGoogle(geminiControls)).success).toBe(true);
  });

  test("rejects remote Gemini MCP servers, which are config-file only", () => {
    for (const google of [
      { ...geminiControls, nativeMcpServer: mcpServer },
      { ...geminiControls, nativeMcpServers: [mcpServer] },
      { nativeMcpServers: [{ url: "https://mcp.example.com/mcp" }] },
    ]) {
      expect(apply.safeParse(applyWithGoogle(google)).success).toBe(false);
      expect(applyResult.safeParse(sessionConfigWithGoogle(google)).success).toBe(false);
    }
  });
});
