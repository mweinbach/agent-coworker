import { describe, expect, test } from "bun:test";
import { createHash, X509Certificate } from "node:crypto";
import { once } from "node:events";
import https from "node:https";
import { connect as connectTls } from "node:tls";

import {
  coworkThreadListResultSchema,
  coworkThreadStartResultSchema,
} from "../apps/mobile/src/features/cowork/protocolTypes";
import { parsePairingQrPayload } from "../apps/mobile/src/features/pairing/qrValidation";
import { startRustTestServer } from "./helpers/rustServerHarness";

function httpsJsonRequest(
  urlStr: string,
  opts: {
    method: string;
    headers?: Record<string, string>;
    body?: unknown;
  },
): Promise<{ status: number; body: any }> {
  const url = new URL(urlStr);
  const payload = opts.body !== undefined ? JSON.stringify(opts.body) : undefined;
  return new Promise((resolve, reject) => {
    const req = https.request(
      {
        hostname: url.hostname,
        port: Number(url.port),
        path: `${url.pathname}${url.search}`,
        method: opts.method,
        rejectUnauthorized: false,
        headers: {
          ...(payload !== undefined ? { "Content-Type": "application/json" } : {}),
          ...opts.headers,
        },
      },
      (res) => {
        const chunks: Buffer[] = [];
        res.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
        res.on("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          let parsed: any = text;
          try {
            parsed = text ? JSON.parse(text) : null;
          } catch {
            // keep text
          }
          resolve({ status: res.statusCode ?? 0, body: parsed });
        });
      },
    );
    req.on("error", reject);
    if (payload !== undefined) req.write(payload);
    req.end();
  });
}

describe("Rust cowork-server --mobile-h3 TLS pairing, permissions, and revocation", () => {
  test("pairs mobile device once, enforces zero-trust permissions on /rpc, grants permissions, and revokes", async () => {
    const srv = await startRustTestServer({
      mobileH3: true,
      env: { COWORK_OPENTUNNEL_DISABLE: "1" },
    });
    try {
      const mobileInfo = srv.listening.mobileH3;
      if (!mobileInfo) throw new Error("Missing mobile listener on server startup.");
      const qr = parsePairingQrPayload(mobileInfo.ticket);
      expect(qr.hosts).toContain("127.0.0.1");
      expect(qr.port).toBe(mobileInfo.port);
      const baseTlsUrl = `https://127.0.0.1:${qr.port}`;

      // The desktop issues a self-signed certificate. Check both native pins in the
      // phone's decoded ticket against the actual TLS peer before attempting pairing.
      const tls = connectTls({ host: "127.0.0.1", port: qr.port, rejectUnauthorized: false });
      try {
        await once(tls, "secureConnect");
        const cert = new X509Certificate(tls.getPeerCertificate().raw);
        const spki = cert.publicKey.export({ format: "der", type: "spki" });
        expect(createHash("sha256").update(cert.raw).digest("hex")).toBe(qr.certSha256);
        expect(createHash("sha256").update(spki).digest("base64url")).toBe(qr.spkiSha256);
      } finally {
        tls.destroy();
      }

      const health = await httpsJsonRequest(`${baseTlsUrl}/health`, { method: "GET" });
      expect(health.status).toBe(200);
      expect(health.body.ok).toBe(true);

      const deviceId = "ios-test-device-1";
      const pairPayload = {
        ticket: qr.rawTicket,
        nonce: qr.nonce,
        deviceId,
        identityPub: "MCowBQYDK2VwAyEA0123456789abcdef0123456789abcdef",
        displayName: "Test iPhone",
      };

      const paired = await httpsJsonRequest(`${baseTlsUrl}/pair`, {
        method: "POST",
        body: pairPayload,
      });
      expect(paired.status).toBe(200);
      expect(typeof paired.body.sessionToken).toBe("string");
      const sessionToken = paired.body.sessionToken as string;

      // Single-use pairing nonce: replay must fail with 401
      const replayed = await httpsJsonRequest(`${baseTlsUrl}/pair`, {
        method: "POST",
        body: pairPayload,
      });
      expect(replayed.status).toBe(401);

      const mobileHeaders = {
        Authorization: `Bearer ${sessionToken}`,
        "x-cowork-mobile-device-id": deviceId,
      };

      // Initialize mobile JSON-RPC session
      const initRes = await httpsJsonRequest(`${baseTlsUrl}/rpc`, {
        method: "POST",
        headers: mobileHeaders,
        body: {
          id: 1,
          method: "initialize",
          params: { clientInfo: { name: "cowork-mobile-test", version: "1.0.0" } },
        },
      });
      expect(initRes.status).toBe(200);
      expect(initRes.body.result.protocolVersion).toBe("0.1");

      const initedRes = await httpsJsonRequest(`${baseTlsUrl}/rpc`, {
        method: "POST",
        headers: mobileHeaders,
        body: { method: "initialized", params: {} },
      });
      expect(initedRes.status).toBe(202);

      // Newly paired devices default to zero permissions -> thread/list returns 403
      const initialDenied = await httpsJsonRequest(`${baseTlsUrl}/rpc`, {
        method: "POST",
        headers: mobileHeaders,
        body: { id: 2, method: "thread/list", params: { cwd: srv.workspaceDir } },
      });
      expect(initialDenied.status).toBe(403);
      expect(initialDenied.body.permission).toBe("conversations");

      // Grant ordinary chat access, leaving administration disabled.
      const grantRes = await fetch(
        `${srv.httpBaseUrl}/mobile-h3/trusted/${encodeURIComponent(deviceId)}/permissions`,
        {
          method: "PATCH",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${mobileInfo.adminToken}`,
          },
          body: JSON.stringify({ permissions: { conversations: true, turns: true } }),
        },
      );
      expect(grantRes.status).toBe(200);

      const started = await httpsJsonRequest(`${baseTlsUrl}/rpc`, {
        method: "POST",
        headers: mobileHeaders,
        body: { id: "start", method: "thread/start", params: { cwd: srv.workspaceDir } },
      });
      expect(started.status).toBe(200);
      const { thread } = coworkThreadStartResultSchema.parse(started.body.result);
      // Untouched draft threads do not appear in thread/list.
      const titled = await httpsJsonRequest(`${baseTlsUrl}/rpc`, {
        method: "POST",
        headers: mobileHeaders,
        body: {
          id: "title",
          method: "cowork/session/title/set",
          params: { threadId: thread.id, title: "Mobile chat" },
        },
      });
      expect(titled.body.error).toBeUndefined();

      const listRes = await httpsJsonRequest(`${baseTlsUrl}/rpc`, {
        method: "POST",
        headers: mobileHeaders,
        body: { id: 3, method: "thread/list", params: { cwd: srv.workspaceDir } },
      });
      expect(listRes.status).toBe(200);
      const { threads } = coworkThreadListResultSchema.parse(listRes.body.result);
      expect(threads.some((listed) => listed.id === thread.id)).toBe(true);

      // Provider auth mutation still requires providerAuth permission -> 403
      const forbiddenRes = await httpsJsonRequest(`${baseTlsUrl}/rpc`, {
        method: "POST",
        headers: mobileHeaders,
        body: {
          id: 4,
          method: "cowork/provider/auth/logout",
          params: { cwd: srv.workspaceDir, provider: "openai" },
        },
      });
      expect(forbiddenRes.status).toBe(403);
      expect(forbiddenRes.body.permission).toBe("providerAuth");

      // Revoke device -> subsequent /rpc returns 401
      const revokeRes = await fetch(
        `${srv.httpBaseUrl}/mobile-h3/trusted/${encodeURIComponent(deviceId)}`,
        {
          method: "DELETE",
          headers: { Authorization: `Bearer ${mobileInfo.adminToken}` },
        },
      );
      expect(revokeRes.status).toBe(200);

      const afterRevoke = await httpsJsonRequest(`${baseTlsUrl}/rpc`, {
        method: "POST",
        headers: mobileHeaders,
        body: { id: 5, method: "initialize", params: {} },
      });
      expect(afterRevoke.status).toBe(401);
    } finally {
      await srv.stop();
    }
  }, 30_000);
});
