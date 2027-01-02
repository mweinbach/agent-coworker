import fsSync from "node:fs";
import path from "node:path";

const REPO_ROOT = path.resolve(import.meta.dir, "..", "..", "..");
const SCHEMA_REL_PATH = "crates/cowork-protocol/src/ws_jsonrpc_schema.json";
const VERSIONS_REL_PATH = "blood/protocol/src/versions.blood";

export type ProtocolSchemaManifest = {
  protocolVersion: string;
  websocketProtocolVersion: string;
  subprotocol: string;
  methods: {
    requests: string[];
    results: string[];
    notifications: string[];
    serverRequests: string[];
  };
};

let cachedManifest: ProtocolSchemaManifest | null = null;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readBloodStringConst(source: string, name: string): string {
  const pattern = new RegExp(
    `^\\s*pub\\s+const\\s+${name}\\s*:\\s*str\\s*=\\s*("(?:\\\\.|[^"\\\\])*")`,
    "m",
  );
  const match = source.match(pattern);
  const raw = match ? match[1] : undefined;
  if (!raw) {
    throw new Error(`Missing required protocol constant \`${name}\` in ${VERSIONS_REL_PATH}.`);
  }
  const value = JSON.parse(raw) as string;
  if (value.length === 0) {
    throw new Error(`Protocol constant \`${name}\` in ${VERSIONS_REL_PATH} must not be empty.`);
  }
  return value;
}

function readMethodKeys(
  schema: unknown,
  section: keyof ProtocolSchemaManifest["methods"],
): string[] {
  const properties = isRecord(schema) ? schema.properties : undefined;
  const sectionSchema = isRecord(properties) ? properties[section] : undefined;
  const methodProps = isRecord(sectionSchema) ? sectionSchema.properties : undefined;
  if (!isRecord(methodProps)) {
    throw new Error(`Missing \`properties.${section}.properties\` in ${SCHEMA_REL_PATH}.`);
  }
  return Object.keys(methodProps);
}

/**
 * Loads protocol version constants from `blood/protocol/src/versions.blood` and registered
 * method names from the Blood-generated `ws_jsonrpc_schema.json`, cached in memory.
 */
export function loadProtocolSchemaManifest(): ProtocolSchemaManifest {
  if (cachedManifest) return cachedManifest;

  const versionsSource = fsSync.readFileSync(path.join(REPO_ROOT, VERSIONS_REL_PATH), "utf-8");
  const schema: unknown = JSON.parse(
    fsSync.readFileSync(path.join(REPO_ROOT, SCHEMA_REL_PATH), "utf-8"),
  );

  cachedManifest = {
    protocolVersion: readBloodStringConst(versionsSource, "JSONRPC_PROTOCOL_VERSION"),
    websocketProtocolVersion: readBloodStringConst(versionsSource, "WEBSOCKET_PROTOCOL_VERSION"),
    subprotocol: readBloodStringConst(versionsSource, "WEBSOCKET_SUBPROTOCOL"),
    methods: {
      requests: readMethodKeys(schema, "requests"),
      results: readMethodKeys(schema, "results"),
      notifications: readMethodKeys(schema, "notifications"),
      serverRequests: readMethodKeys(schema, "serverRequests"),
    },
  };
  return cachedManifest;
}
