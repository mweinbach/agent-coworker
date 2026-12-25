// The only provider is a loopback Responses endpoint. Never inspect or forward authorization.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { createInterface } from "node:readline";
import { text } from "node:stream/consumers";
import { checkPhone } from "./mobile";

function response(index: number) {
  const owner = index <= 2 ? "desktop" : "mobile";
  const question = index === 4;
  const tool = index === 1 || index === 3 || question;
  const id = `resp_${index}`;
  const item = tool
    ? {
        id: `fc_${index}`,
        type: "function_call",
        call_id: `call_${index}`,
        name: question ? "AskUserQuestion" : "write",
        arguments: "",
      }
    : { id: `msg_${index}`, type: "message", role: "assistant", content: [] };
  const delta = tool
    ? JSON.stringify(
        question
          ? { question: "Which reply?", options: ["violet", "green"] }
          : { path: `${owner}.txt`, content: `${owner} proof` },
      )
    : `${owner} complete`;
  const events = [
    { type: "response.created", response: { id } },
    { type: "response.output_item.added", output_index: 0, item },
    {
      type: tool ? "response.function_call_arguments.delta" : "response.output_text.delta",
      output_index: 0,
      item_id: item.id,
      delta,
    },
    {
      type: "response.output_item.done",
      output_index: 0,
      item: {
        ...item,
        ...(tool ? { arguments: delta } : { content: [{ type: "output_text", text: delta }] }),
      },
    },
    {
      type: "response.completed",
      response: {
        id,
        status: "completed",
        usage: { input_tokens: 20, output_tokens: 15, total_tokens: 35 },
      },
    },
  ];
  return events.map((event) => `data: ${JSON.stringify(event)}\n\n`).join("");
}

async function main() {
  const inputs: string[] = [];
  const mobile = process.argv.includes("--mobile");
  const provider = createServer(async (req, res) => {
    if (req.url !== "/v1/responses" || req.method !== "POST") {
      res.writeHead(404).end();
      return;
    }
    const step = inputs.push(await text(req));
    res.writeHead(200, { "Content-Type": "text/event-stream" }).end(response(step));
  });
  await new Promise<void>((resolve) => provider.listen(0, "127.0.0.1", resolve));
  const addr = provider.address();
  assert(addr && typeof addr !== "string");
  const child = spawn("./desktop", mobile ? ["--mobile"] : [], {
    env: { ...process.env, OPENAI_BASE_URL: `http://127.0.0.1:${addr.port}/v1` },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const exited = new Promise<number | null>((resolve, reject) =>
    child.on("error", reject).on("exit", resolve),
  );
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  async function signal(command: "grant" | "revoke") {
    child.stdin.write(`${command}\n`);
    const { value } = await lines.next();
    assert(
      value === (command === "grant" ? "granted" : "revoked"),
      "desktop did not confirm phone permissions",
    );
  }
  try {
    if (mobile) {
      const line = await lines.next();
      assert(!line.done, "desktop exited before phone pairing");
      await checkPhone(JSON.parse(line.value), signal);
    }
    child.stdin.end();
    assert.equal(await exited, 0, "desktop test failed");
    assert.equal(inputs.length, mobile ? 5 : 2, "unexpected number of model calls");
    assert(inputs[1].includes("Include the original proof"), "missing steer in next model input");
    if (mobile) {
      // The prompt itself contains both options. Only the next tool result proves the answer.
      const reply = JSON.parse(inputs[4]).input.find(
        (entry: { type: string; call_id?: string }) =>
          entry.type === "function_call_output" && entry.call_id === "call_4",
      );
      assert(reply, "missing answer in next model input");
      assert.deepEqual(JSON.parse(reply.output), { answer: "violet", skipped: false });
    }
    if (mobile) assert.equal(readFileSync("workspace/mobile.txt", "utf8"), "mobile proof");
    console.log("PASS local provider received steer and tool results");
  } finally {
    if (!child.stdin.writableEnded) child.stdin.end();
    await exited;
    provider.close();
    provider.closeAllConnections();
  }
}
main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
