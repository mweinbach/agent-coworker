import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { existsSync } from "node:fs";
import type { IncomingMessage } from "node:http";
import { request as httpsRequest } from "node:https";
import { setTimeout as delay } from "node:timers/promises";
import { connect } from "node:tls";
import {
  CoworkJsonRpcClient,
  type JsonRpcServerRequest,
} from "../../../apps/mobile/src/features/cowork/jsonRpcClient";
import { loadBoundedRemoteThreads } from "../../../apps/mobile/src/features/cowork/remoteThreadBootstrap";
import { setActiveCoworkJsonRpcClient } from "../../../apps/mobile/src/features/cowork/runtimeClient";
import { useThreadStore } from "../../../apps/mobile/src/features/cowork/threadStore";
import { useWorkspaceStore } from "../../../apps/mobile/src/features/cowork/workspaceStore";
import { parsePairingQrPayload } from "../../../apps/mobile/src/features/pairing/qrValidation";
import { isWorkspaceConnectionReady } from "../../../apps/mobile/src/features/relay/connectionState";
import {
  __internal,
  SecureTransportClient,
} from "../../../apps/mobile/src/features/relay/secureTransportClient";

type NativeRequest = Parameters<
  NonNullable<Parameters<typeof __internal.setPinnedHttpsFetchForTesting>[0]>
>[0];

// Stand in for the Expo platform bridge only. Check both QR pins before writing any HTTP bytes.
async function pinned(req: NativeRequest, port: number): Promise<IncomingMessage> {
  const url = new URL(req.url);
  if (url.origin !== `https://127.0.0.1:${port}`) throw new Error("Refusing non-test endpoint");
  // The desktop issues a per-launch self-signed certificate, so the ticket is the trust anchor.
  const socket = connect({ host: "127.0.0.1", port, rejectUnauthorized: false, timeout: 8000 });
  socket.on("timeout", () => socket.destroy(new Error("TLS timeout")));
  try {
    await once(socket, "secureConnect");
    const cert = socket.getPeerX509Certificate();
    assert(cert);
    const spki = cert.publicKey.export({ format: "der", type: "spki" });
    assert.equal(createHash("sha256").update(cert.raw).digest("hex"), req.certSha256);
    assert.equal(createHash("sha256").update(spki).digest("base64url"), req.spkiSha256);
    const request = httpsRequest(url, {
      createConnection: () => socket,
      method: req.method,
      headers: req.headers,
    });
    request.end(req.body);
    const [res] = await once(request, "response");
    socket.setTimeout(0);
    res.setEncoding("utf8");
    return res;
  } catch (error) {
    socket.destroy();
    throw error;
  }
}

function installBridge(port: number) {
  __internal.setPinnedHttpsFetchForTesting(async (req) => {
    const res = await pinned(req, port);
    let body = "";
    for await (const chunk of res) body += chunk;
    const status = res.statusCode ?? 0;
    return {
      ok: status >= 200 && status < 300,
      status,
      json: async () => JSON.parse(body),
      text: async () => body,
    };
  });
  __internal.setPinnedHttpsStreamForTesting(async (req, handlers) => {
    const res = await pinned(req, port);
    assert.equal(res.statusCode, 200, "mobile event stream");
    res
      .on("data", handlers.onChunk)
      .on("end", () => handlers.onClose(null))
      .on("error", (error) => handlers.onError(error.message));
    return () => {
      res.destroy();
    };
  });
}

async function waitFor(label: string, ready: () => boolean) {
  for (let tries = 0; tries < 500; tries++) {
    if (ready()) return;
    await delay(20);
  }
  throw new Error(`Timed out waiting for ${label}`);
}

export async function checkPhone(
  { ticket, threadId }: { ticket: string; threadId: string },
  signal: (command: "grant" | "revoke") => Promise<void>,
) {
  const qr = parsePairingQrPayload(ticket);
  assert(qr.hosts.includes("127.0.0.1"));
  installBridge(qr.port);
  const phone = new SecureTransportClient();
  const notices: string[] = [];
  const resolved: string[] = [];
  const chat = useThreadStore.getState;
  function checkTranscript(id: string, owner: string) {
    assert(
      chat()
        .currentFeed(id)
        .some(
          (item) =>
            item.kind === "message" &&
            item.role === "assistant" &&
            item.text === `${owner} complete`,
        ),
      `mobile store did not restore ${owner} answer`,
    );
  }
  let connected = false;
  const prompts: JsonRpcServerRequest[] = [];
  const client = new CoworkJsonRpcClient({
    clientInfo: { name: "cowork-mobile", version: "0.1.0" },
    send: (text) => phone.sendPlaintext(text),
    onNotification(notification) {
      notices.push(notification.method);
      const ts = new Date().toISOString();
      switch (notification.method) {
        case "turn/started":
          chat().markTurnStarted(notification.params.threadId, ts);
          break;
        case "item/started":
          chat().appendStarted(notification.params.threadId, notification.params.item, ts);
          break;
        case "item/agentMessage/delta":
          chat().appendAgentDelta(
            notification.params.threadId,
            notification.params.itemId,
            notification.params.delta,
            ts,
          );
          break;
        case "item/completed":
          chat().appendCompleted(notification.params.threadId, notification.params.item, ts);
          break;
        case "turn/completed":
          chat().markTurnCompleted(notification.params.threadId);
          break;
        case "serverRequest/resolved":
          resolved.push(notification.params.requestId);
          break;
      }
    },
    onServerRequest: (request) => {
      prompts.push(request);
    },
  });
  setActiveCoworkJsonRpcClient(client);
  const off = phone.subscribe({
    onPlaintextMessage: (text) => void client.handleIncoming(text),
    onStateChanged: (state) => {
      connected = isWorkspaceConnectionReady(state);
    },
    onSecureError: (message) => console.error("mobile transport:", message),
  });
  try {
    await phone.connectFromQrPayload(qr);
    await waitFor("mobile SSE connect", () => connected);
    await client.initialize();
    await assert.rejects(client.requestThreadList(), /Conversations/);
    await signal("grant");
    console.log("PASS mobile QR, pinned pairing, event stream and permissions");
    const store = useWorkspaceStore.getState;
    await store().fetchWorkspaces();
    assert(!store().error, store().error ?? "workspace/list failed");
    const cwd = store().activeWorkspaceCwd;
    assert(cwd && cwd === `${process.cwd()}/workspace`, "mobile workspace selection");
    const { threads } = await loadBoundedRemoteThreads(client, store().workspaces);
    assert(
      threads.some((t) => t.id === threadId),
      "mobile could not find desktop transcript",
    );
    const desktop = await client.readThread(threadId, { includeTurns: true });
    assert(desktop.coworkSnapshot, "missing desktop snapshot");
    chat().hydrate(desktop.coworkSnapshot);
    checkTranscript(threadId, "desktop");
    await store().fetchControlState();
    assert(!store().error, store().error ?? "settings read failed");
    assert.equal(
      store().controlSnapshot?.sessionConfig?.backupsEnabled,
      true,
      "desktop settings did not reach the phone",
    );
    assert(
      await store().applyWorkspaceDefaults({ config: { backupsEnabled: false } }),
      store().error ?? "settings apply failed",
    );
    assert.equal(store().controlSnapshot?.sessionConfig?.backupsEnabled, false);
    console.log("PASS mobile initialize, workspace, thread bootstrap and settings");
    const { thread } = await client.startThread({ cwd, clientThreadId: crypto.randomUUID() });
    await client.startTurn(thread.id, "Write mobile.txt", crypto.randomUUID());
    await waitFor("mobile file approval", () => prompts.length > 0);
    const approval = prompts[0];
    assert(approval.method === "item/commandExecution/requestApproval");
    assert.equal(approval.params.threadId, thread.id);
    assert.equal(approval.params.command, `apply_patch ${cwd}/mobile.txt`);
    assert.equal(approval.params.category, "filesystem");
    assert(!existsSync("workspace/mobile.txt"));
    await client.respondServerRequest(approval.id, { decision: "accept" });
    await waitFor("mobile question", () => prompts.length > 1);
    const ask = prompts[1];
    assert(ask.method === "item/tool/requestUserInput");
    assert.equal(ask.params.threadId, thread.id);
    assert.equal(ask.params.question, "Which reply?");
    assert.deepEqual(ask.params.options, ["violet", "green"]);
    await client.respondServerRequest(ask.id, { answer: "violet" });
    await waitFor("mobile turn/completed", () => notices.includes("turn/completed"));
    assert.deepEqual(resolved, [approval.params.requestId, ask.params.requestId]);
    checkTranscript(thread.id, "mobile");
    for (const method of [
      "turn/started",
      "item/started",
      "item/completed",
      "serverRequest/resolved",
      "item/agentMessage/delta",
    ])
      assert(notices.includes(method), `missing mobile ${method}`);
    console.log("PASS mobile turn, approval, question, streamed events and thread store");
    await phone.disconnect();
    assert(!connected, "mobile disconnect did not invalidate readiness");
    client.resetTransportSession();
    await phone.reconnectTrustedDesktop(qr.identityPub);
    await waitFor("mobile reconnect", () => connected);
    await client.initialize();
    const cursor = chat().snapshots[thread.id].lastEventSeq;
    assert(cursor > 0, "thread reducer did not record the stream");
    const resumed = await client.resumeThread(thread.id, { afterSeq: cursor });
    assert.equal(resumed.thread.id, thread.id);
    assert(
      resumed.replayHealth?.trusted && !resumed.replayHealth.snapshotRequired,
      "resume required a full snapshot",
    );
    const read = await client.readThread(thread.id, { includeTurns: true });
    assert(read.coworkSnapshot, "missing mobile transcript after reconnect");
    chat().hydrate(read.coworkSnapshot);
    checkTranscript(thread.id, "mobile");
    await signal("revoke");
    await assert.rejects(client.requestThreadList(), /401|No active desktop connection/);
    console.log("PASS mobile reconnect, resume, transcript and desktop revocation");
  } finally {
    off();
    await phone.disconnect();
    setActiveCoworkJsonRpcClient(null);
  }
}
