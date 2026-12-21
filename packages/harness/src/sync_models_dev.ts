#!/usr/bin/env bun

/**
 * Refreshes the bundled models.dev snapshot (`config/models-dev.json`).
 *
 *   bun run models:sync                     # fetch https://models.dev/api.json
 *   bun run models:sync -- --from api.json  # trim a previously downloaded copy
 *   bun run models:sync -- --check          # fail when the snapshot is not in canonical form
 *
 * Only the models.dev providers named by `modelsDev.provider` in `config/providers.json` are
 * kept, and each model keeps only the fields the Rust catalog layer reads
 * (`crates/cowork-config/src/models_dev.rs`), so the snapshot stays small enough to embed. The
 * server refreshes the same trimmed shape at runtime into `~/.cowork/cache/models-dev.json`.
 */

import fs from "node:fs/promises";
import path from "node:path";

const REPO_ROOT = path.resolve(import.meta.dir, "..", "..", "..");
const PROVIDERS_REL = "config/providers.json";
export const MODELS_DEV_SNAPSHOT_REL = "config/models-dev.json";
const MODELS_DEV_URL = "https://models.dev/api.json";

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
type JsonObject = { [key: string]: Json };

const MAX_TEXT = 300;
const EFFORTS = new Set(["none", "minimal", "light", "low", "medium", "high", "xhigh", "max"]);
const MODALITIES = new Set(["text", "image", "audio", "video", "pdf"]);

function isObject(value: unknown): value is JsonObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function text(value: unknown, max = MAX_TEXT): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  return trimmed.length > max ? trimmed.slice(0, max) : trimmed;
}

function bool(value: unknown): boolean | undefined {
  return typeof value === "boolean" ? value : undefined;
}

function count(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value > 0 && value < 1e9
    ? Math.floor(value)
    : undefined;
}

function price(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 && value < 10_000
    ? value
    : undefined;
}

function date(value: unknown): string | undefined {
  const s = text(value, 10);
  return s && /^\d{4}-\d{2}(-\d{2})?$/.test(s) ? s : undefined;
}

function compact(obj: Record<string, Json | undefined>): JsonObject | undefined {
  const out: JsonObject = {};
  for (const [key, value] of Object.entries(obj)) {
    if (value !== undefined) out[key] = value;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

function trimCost(raw: unknown): JsonObject | undefined {
  if (!isObject(raw)) return undefined;
  const base = {
    input: price(raw.input),
    output: price(raw.output),
    cache_read: price(raw.cache_read),
    cache_write: price(raw.cache_write),
  };
  const over = isObject(raw.context_over_200k)
    ? compact({
        input: price(raw.context_over_200k.input),
        output: price(raw.context_over_200k.output),
        cache_read: price(raw.context_over_200k.cache_read),
      })
    : undefined;
  if (base.input === undefined || base.output === undefined) return undefined;
  return compact({ ...base, context_over_200k: over });
}

function trimReasoningOptions(raw: unknown): Json[] | undefined {
  if (!Array.isArray(raw)) return undefined;
  const out: Json[] = [];
  for (const option of raw) {
    if (!isObject(option) || typeof option.type !== "string") continue;
    if (option.type === "toggle") out.push({ type: "toggle" });
    if (option.type === "effort" && Array.isArray(option.values)) {
      const values = option.values.filter(
        (v): v is string => typeof v === "string" && EFFORTS.has(v),
      );
      if (values.length > 0) out.push({ type: "effort", values });
    }
  }
  return out.length > 0 ? out : undefined;
}

function trimModalities(raw: unknown): JsonObject | undefined {
  if (!isObject(raw)) return undefined;
  const list = (v: unknown) =>
    Array.isArray(v)
      ? v.filter((m): m is string => typeof m === "string" && MODALITIES.has(m))
      : undefined;
  return compact({ input: list(raw.input), output: list(raw.output) });
}

/** One models.dev model trimmed to the fields the catalog layer reads, or null when unusable. */
export function trimModel(raw: unknown): JsonObject | null {
  if (!isObject(raw)) return null;
  const id = text(raw.id, 200);
  const name = text(raw.name, 120);
  if (!id || !name) return null;
  const limit = isObject(raw.limit)
    ? compact({ context: count(raw.limit.context), output: count(raw.limit.output) })
    : undefined;
  return (
    compact({
      id,
      name,
      description: text(raw.description),
      family: text(raw.family, 80),
      attachment: bool(raw.attachment),
      reasoning: bool(raw.reasoning),
      reasoning_options: trimReasoningOptions(raw.reasoning_options),
      tool_call: bool(raw.tool_call),
      temperature: bool(raw.temperature),
      knowledge: date(raw.knowledge),
      release_date: date(raw.release_date),
      status: text(raw.status, 40),
      modalities: trimModalities(raw.modalities),
      limit,
      cost: trimCost(raw.cost),
    }) ?? null
  );
}

async function mappedModelsDevProviders(): Promise<string[]> {
  const raw = JSON.parse(await fs.readFile(path.join(REPO_ROOT, PROVIDERS_REL), "utf-8")) as {
    providers: { modelsDev?: { provider?: string } }[];
  };
  const ids = raw.providers
    .map((p) => p.modelsDev?.provider)
    .filter((id): id is string => typeof id === "string" && id.length > 0);
  return [...new Set(ids)].sort();
}

export function renderSnapshot(
  api: unknown,
  providerIds: readonly string[],
  fetchedAt: string,
): string {
  if (!isObject(api)) throw new Error("models.dev payload is not a JSON object");
  const lines: string[] = [];
  lines.push("{");
  lines.push(`  "source": ${JSON.stringify(MODELS_DEV_URL)},`);
  lines.push(`  "fetchedAt": ${JSON.stringify(fetchedAt)},`);
  lines.push('  "providers": {');
  const providerBlocks: string[] = [];
  for (const providerId of providerIds) {
    const provider = api[providerId];
    if (!isObject(provider) || !isObject(provider.models)) {
      throw new Error(`models.dev has no provider "${providerId}"`);
    }
    const models = Object.values(provider.models)
      .map(trimModel)
      .filter((m): m is JsonObject => m !== null)
      .sort((a, b) => String(a.id).localeCompare(String(b.id)));
    const modelLines = models.map(
      (m) => `        ${JSON.stringify(String(m.id))}: ${JSON.stringify(m)}`,
    );
    providerBlocks.push(
      `    ${JSON.stringify(providerId)}: {\n      "models": {\n${modelLines.join(",\n")}\n      }\n    }`,
    );
  }
  lines.push(providerBlocks.join(",\n"));
  lines.push("  }");
  lines.push("}");
  return `${lines.join("\n")}\n`;
}

/** Problems with the committed snapshot (also run by `bun run docs:check`). */
export async function checkModelsDevSnapshot(): Promise<string[]> {
  const providerIds = await mappedModelsDevProviders();
  const current = await fs.readFile(path.join(REPO_ROOT, MODELS_DEV_SNAPSHOT_REL), "utf-8");
  const parsed = JSON.parse(current) as { fetchedAt?: string; providers?: JsonObject };
  const api: JsonObject = { ...(parsed.providers ?? {}) };
  const missing = providerIds.filter((id) => !(id in api));
  if (missing.length > 0) {
    return [
      `${MODELS_DEV_SNAPSHOT_REL} lacks models.dev providers ${missing.join(", ")}; run bun run models:sync`,
    ];
  }
  if (renderSnapshot(api, providerIds, parsed.fetchedAt ?? "") !== current) {
    return [`${MODELS_DEV_SNAPSHOT_REL} is not canonical; run bun run models:sync`];
  }
  return [];
}

async function main() {
  const args = process.argv.slice(2);
  const snapshotPath = path.join(REPO_ROOT, MODELS_DEV_SNAPSHOT_REL);
  const providerIds = await mappedModelsDevProviders();

  if (args.includes("--check")) {
    const problems = await checkModelsDevSnapshot();
    if (problems.length > 0) throw new Error(problems.join("\n"));
    console.log(`${MODELS_DEV_SNAPSHOT_REL} is canonical (${providerIds.length} providers).`);
    return;
  }

  const fromIndex = args.indexOf("--from");
  let api: unknown;
  let fetchedAt = new Date().toISOString();
  if (fromIndex >= 0 && args[fromIndex + 1]) {
    const from = path.resolve(args[fromIndex + 1] as string);
    api = JSON.parse(await fs.readFile(from, "utf-8"));
    fetchedAt = (await fs.stat(from)).mtime.toISOString();
  } else {
    const response = await fetch(MODELS_DEV_URL, {
      headers: { accept: "application/json", "user-agent": "cowork-models-sync" },
    });
    if (!response.ok) throw new Error(`GET ${MODELS_DEV_URL} failed: ${response.status}`);
    api = await response.json();
  }
  const rendered = renderSnapshot(api, providerIds, fetchedAt);
  const existing = await fs.readFile(snapshotPath, "utf-8").catch(() => null);
  if (existing === rendered) {
    console.log(
      `${MODELS_DEV_SNAPSHOT_REL} unchanged (${providerIds.length} providers, ${rendered.length} bytes).`,
    );
    return;
  }
  await fs.writeFile(snapshotPath, rendered);
  console.log(
    `Wrote ${MODELS_DEV_SNAPSHOT_REL} (${providerIds.length} providers, ${rendered.length} bytes).`,
  );
}

if (import.meta.main) {
  await main();
}
