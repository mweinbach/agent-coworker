import { execFileSync } from "node:child_process";
import fsSync from "node:fs";
import path from "node:path";

import {
  buildWorkspaceDevBinaries,
  FULL_WORKSPACE_UNIFY_PACKAGES,
} from "../../../scripts/workspaceRustBinary";
import { binaryName, which } from "../../../src/platform/exec";
import { home } from "../../../src/platform/paths";

const REPO_ROOT = path.resolve(import.meta.dir, "..", "..", "..");
const PROTOCOL_SRC_DIR = path.join(REPO_ROOT, "crates", "cowork-protocol", "src");

export type RustProtocolSchemaManifest = {
  protocolVersion: string;
  websocketProtocolVersion: string;
  subprotocol: string;
  namespaces: string[];
  methods: {
    requests: string[];
    results: string[];
    notifications: string[];
    serverRequests: string[];
  };
  schemas: Record<string, unknown>;
};

export type LoadProtocolManifestOptions = {
  /** Also populate the `schemars` `schemas` map via the Rust exporter binary. */
  includeSchemas?: boolean;
};

const manifestCache = new Map<string, RustProtocolSchemaManifest>();

function stripRustComments(source: string): string {
  let out = "";
  let i = 0;
  let inString = false;
  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];
    if (inString) {
      out += ch;
      if (ch === "\\" && next !== undefined) {
        out += next;
        i += 2;
        continue;
      }
      if (ch === '"') inString = false;
      i += 1;
      continue;
    }
    if (ch === '"') {
      inString = true;
      out += ch;
      i += 1;
      continue;
    }
    if (ch === "/" && next === "/") {
      i += 2;
      while (i < source.length && source[i] !== "\n") i += 1;
      continue;
    }
    if (ch === "/" && next === "*") {
      let depth = 1;
      i += 2;
      while (i < source.length && depth > 0) {
        if (source[i] === "/" && source[i + 1] === "*") {
          depth += 1;
          i += 2;
        } else if (source[i] === "*" && source[i + 1] === "/") {
          depth -= 1;
          i += 2;
        } else {
          i += 1;
        }
      }
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
}

function parseQuotedString(literal: string): string | null {
  try {
    const parsed: unknown = JSON.parse(literal);
    return typeof parsed === "string" ? parsed : null;
  } catch {
    return null;
  }
}

function collectStrConsts(source: string, out: Map<string, string>): void {
  const pattern =
    /\b(?:pub(?:\([^)]*\))?\s+)?const\s+([A-Z][A-Z0-9_]*)\s*:\s*&str\s*=\s*("(?:\\.|[^"\\])*")\s*;/g;
  for (const match of source.matchAll(pattern)) {
    const name = match[1];
    const raw = match[2];
    if (!name || !raw) continue;
    const value = parseQuotedString(raw);
    if (value !== null) out.set(name, value);
  }
}

function parseStrListConst(
  source: string,
  name: string,
  consts: ReadonlyMap<string, string>,
): string[] | null {
  const pattern = new RegExp(
    `\\b(?:pub(?:\\([^)]*\\))?\\s+)?const\\s+${name}\\s*:\\s*(?:\\[&str;\\s*(\\d+)\\]|&\\[&str\\])\\s*=\\s*&?\\[([\\s\\S]*?)\\]\\s*;`,
    "g",
  );
  let body: string | undefined;
  let expectedLen: number | null = null;
  for (const match of source.matchAll(pattern)) {
    body = match[2];
    expectedLen = match[1] ? Number.parseInt(match[1], 10) : null;
    break;
  }
  if (body === undefined) return null;

  const items: string[] = [];
  let i = 0;
  while (i < body.length) {
    while (i < body.length && /\s/.test(body[i] ?? "")) i += 1;
    if (i >= body.length) break;
    if (body[i] === '"') {
      let j = i + 1;
      while (j < body.length) {
        if (body[j] === "\\") {
          j += 2;
          continue;
        }
        if (body[j] === '"') {
          j += 1;
          break;
        }
        j += 1;
      }
      const value = parseQuotedString(body.slice(i, j));
      if (value === null) return null;
      items.push(value);
      i = j;
    } else {
      const identMatch = /^[A-Z][A-Z0-9_]*/.exec(body.slice(i));
      if (!identMatch) return null;
      const resolved = consts.get(identMatch[0]);
      if (resolved === undefined) return null;
      items.push(resolved);
      i += identMatch[0].length;
    }
    while (i < body.length && /\s/.test(body[i] ?? "")) i += 1;
    if (i < body.length) {
      if (body[i] !== ",") return null;
      i += 1;
    }
  }

  if (items.length === 0) return null;
  if (expectedLen !== null && items.length !== expectedLen) return null;
  return items;
}

/**
 * Reads protocol version constants, namespace names, and method lists directly from the Rust
 * source files of `cowork-protocol` so `bun run docs:check` and `test/docs.check.test.ts` do not
 * have to build or spawn Cargo on cold or lock-contended checkouts. Returns `null` if any item
 * uses syntax beyond literal strings and `const &str` aliases so callers fall back to Cargo.
 */
function loadMetadataFromRustSources(): RustProtocolSchemaManifest | null {
  let libSrc: string;
  let schemasSrc: string;
  let methodsSrc: string;
  try {
    libSrc = stripRustComments(fsSync.readFileSync(path.join(PROTOCOL_SRC_DIR, "lib.rs"), "utf-8"));
    schemasSrc = stripRustComments(
      fsSync.readFileSync(path.join(PROTOCOL_SRC_DIR, "schemas.rs"), "utf-8"),
    );
    methodsSrc = stripRustComments(
      fsSync.readFileSync(path.join(PROTOCOL_SRC_DIR, "methods.rs"), "utf-8"),
    );
  } catch {
    return null;
  }

  const consts = new Map<string, string>();
  collectStrConsts(libSrc, consts);
  collectStrConsts(methodsSrc, consts);

  const protocolVersion = consts.get("JSONRPC_PROTOCOL_VERSION");
  const websocketProtocolVersion = consts.get("WEBSOCKET_PROTOCOL_VERSION");
  const subprotocol = consts.get("WEBSOCKET_SUBPROTOCOL");
  if (!protocolVersion || !websocketProtocolVersion || !subprotocol) return null;

  const namespaces = parseStrListConst(schemasSrc, "NAMESPACE_NAMES", consts);
  const requests = parseStrListConst(methodsSrc, "REQUEST_METHODS", consts);
  const results = parseStrListConst(methodsSrc, "RESULT_METHODS", consts);
  const notifications = parseStrListConst(methodsSrc, "NOTIFICATION_METHODS", consts);
  const serverRequests = parseStrListConst(methodsSrc, "SERVER_REQUEST_METHODS", consts);
  if (!namespaces || !requests || !results || !notifications || !serverRequests) return null;

  return {
    protocolVersion,
    websocketProtocolVersion,
    subprotocol,
    namespaces,
    methods: {
      requests,
      results,
      notifications,
      serverRequests,
    },
    schemas: {},
  };
}

function buildCargoEnv(): NodeJS.ProcessEnv {
  const userHome = home();
  return {
    ...process.env,
    CARGO_HOME: process.env.CARGO_HOME ?? path.join(userHome, ".cargo"),
    RUSTUP_HOME: process.env.RUSTUP_HOME ?? path.join(userHome, ".rustup"),
  };
}

function invokeRustManifestExporter(): string {
  const env = buildCargoEnv();
  const explicitBin = process.env.COWORK_PROTOCOL_MANIFEST_BINARY?.trim();
  if (explicitBin) {
    return execFileSync(explicitBin, ["--manifest"], {
      cwd: REPO_ROOT,
      env,
      encoding: "utf-8",
      maxBuffer: 16 * 1024 * 1024,
    });
  }

  const cargoPath = which("cargo", { env });
  if (cargoPath) {
    const manifestBin = buildWorkspaceDevBinaries(REPO_ROOT, ["cowork-protocol-manifest"], env, {
      unifyPackages: FULL_WORKSPACE_UNIFY_PACKAGES,
      quiet: true,
      cargoPath,
    })["cowork-protocol-manifest"];
    return execFileSync(manifestBin, ["--manifest"], {
      cwd: REPO_ROOT,
      env,
      encoding: "utf-8",
      maxBuffer: 16 * 1024 * 1024,
      windowsHide: true,
    });
  }

  const manifestExe = binaryName("cowork-protocol-manifest");
  const serverExe = binaryName("cowork-server");
  for (const profile of ["release", "debug"]) {
    const manifestCandidate = path.join(REPO_ROOT, "target", profile, manifestExe);
    if (fsSync.existsSync(manifestCandidate)) {
      return execFileSync(manifestCandidate, ["--manifest"], {
        cwd: REPO_ROOT,
        env,
        encoding: "utf-8",
        maxBuffer: 16 * 1024 * 1024,
      });
    }
    const serverCandidate = path.join(REPO_ROOT, "target", profile, serverExe);
    if (fsSync.existsSync(serverCandidate)) {
      return execFileSync(serverCandidate, ["__export-jsonrpc-schema", "--manifest"], {
        cwd: REPO_ROOT,
        env,
        encoding: "utf-8",
        maxBuffer: 16 * 1024 * 1024,
      });
    }
  }

  throw new Error(
    "Unable to export Rust protocol manifest: neither `cargo` nor a compiled `cowork-protocol-manifest`/`cowork-server` binary is available.",
  );
}

export function loadRustProtocolSchemaManifest(
  options: LoadProtocolManifestOptions = {},
): RustProtocolSchemaManifest {
  const explicitBin = process.env.COWORK_PROTOCOL_MANIFEST_BINARY?.trim();
  const includeSchemas = options.includeSchemas === true;
  const cacheKey = explicitBin ? `bin:${explicitBin}` : includeSchemas ? ":full" : ":meta";
  const cached = manifestCache.get(cacheKey);
  if (cached) return cached;

  if (!explicitBin && !includeSchemas) {
    const fromSources = loadMetadataFromRustSources();
    if (fromSources) {
      manifestCache.set(cacheKey, fromSources);
      return fromSources;
    }
  }

  const raw = invokeRustManifestExporter();
  const parsed = JSON.parse(raw) as Partial<RustProtocolSchemaManifest> | null;
  if (
    !parsed ||
    typeof parsed.protocolVersion !== "string" ||
    typeof parsed.websocketProtocolVersion !== "string" ||
    typeof parsed.subprotocol !== "string" ||
    !Array.isArray(parsed.namespaces) ||
    !parsed.methods ||
    !Array.isArray(parsed.methods.requests) ||
    !Array.isArray(parsed.methods.results) ||
    !Array.isArray(parsed.methods.notifications) ||
    !Array.isArray(parsed.methods.serverRequests) ||
    !parsed.schemas ||
    typeof parsed.schemas !== "object"
  ) {
    throw new Error("Invalid protocol schema manifest returned by cowork-protocol.");
  }
  const validated: RustProtocolSchemaManifest = {
    protocolVersion: parsed.protocolVersion,
    websocketProtocolVersion: parsed.websocketProtocolVersion,
    subprotocol: parsed.subprotocol,
    namespaces: parsed.namespaces,
    methods: parsed.methods,
    schemas: parsed.schemas,
  };
  manifestCache.set(cacheKey, validated);
  return validated;
}
