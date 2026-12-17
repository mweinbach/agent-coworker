// Extractor for the "jsonrpc-protocol" projection: every method of Cowork's
// JSON-RPC-lite wire protocol (client requests, server notifications and
// server-initiated requests) with the shape of its params and result, read from
// the canonical schema cowork-protocol embeds (ws_jsonrpc_schema.json).
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { request, result } from "@githubnext/projections-sdk/extractor";

const SCHEMA = "crates/cowork-protocol/src/ws_jsonrpc_schema.json";

const DIRECTIONS = {
  requests: { kind: "request", direction: "client → server" },
  notifications: { kind: "notification", direction: "server → client" },
  serverRequests: { kind: "server-request", direction: "server → client" },
};

// The namespace a method belongs to: `cowork/<area>` for the control namespace, else its first segment;
// the bare handshake methods (initialize, ping, error) are the connection's own.
function namespaceOf(method) {
  const parts = method.split("/");
  if (parts.length === 1) return "connection";
  if (parts[0] === "cowork" && parts.length > 2) return `cowork/${parts[1]}`;
  return parts[0];
}

// A one-line type for a JSON Schema, shallow enough that only a field's own shape shows.
function typeOf(schema, depth = 0) {
  if (!schema || typeof schema !== "object") return "any";
  if ("const" in schema) return JSON.stringify(schema.const);
  if (Array.isArray(schema.enum)) {
    const values = schema.enum.map((value) => JSON.stringify(value));
    return values.length > 6 ? `${values.slice(0, 6).join(" | ")} | …` : values.join(" | ");
  }
  const union = schema.anyOf ?? schema.oneOf;
  if (Array.isArray(union)) {
    const options = [...new Set(union.map((option) => typeOf(option, depth + 1)))];
    return depth > 1 && options.length > 1 ? "union" : options.join(" | ");
  }
  if (Array.isArray(schema.type)) return schema.type.join(" | ");
  if (schema.type === "array") return `${typeOf(schema.items, depth + 1)}[]`;
  if (schema.type === "object" || schema.properties) return "object";
  return schema.type ?? "any";
}

// `name: type` for each top-level field, `name?: type` when optional.
function fieldsOf(schema) {
  const properties = schema?.properties ?? {};
  const required = new Set(schema?.required ?? []);
  return Object.keys(properties)
    .sort()
    .map((name) => `${name}${required.has(name) ? "" : "?"}: ${typeOf(properties[name])}`);
}

if (!request.subjectExists(SCHEMA)) result({ entities: {} });
else {
  const schema = JSON.parse(readFileSync(join(request.root, SCHEMA), "utf8"));
  const categories = schema.properties ?? {};
  const results = categories.results?.properties ?? {};
  const entities = {};
  for (const [category, { kind, direction }] of Object.entries(DIRECTIONS)) {
    for (const [method, params] of Object.entries(categories[category]?.properties ?? {})) {
      const data = { namespace: namespaceOf(method), direction, params: fieldsOf(params) };
      if (kind !== "notification" && results[method]) data.result = fieldsOf(results[method]);
      entities[`${kind}:${method}`] = {
        kind,
        label: method,
        data,
        evidence: [{ kind: "file", source: SCHEMA }],
      };
    }
  }
  result({ entities });
}
