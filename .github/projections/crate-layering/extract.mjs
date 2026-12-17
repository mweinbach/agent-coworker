// Extractor for the "crate-layering" projection: the Rust workspace's internal
// crates and how they depend on one another, read from Cargo.toml manifests.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { request, result } from "@githubnext/projections-sdk/extractor";

const read = (path) => readFileSync(join(request.root, path), "utf8");

// Splits a manifest into its [section] bodies; a key's value may span lines (arrays, inline tables).
function sections(text) {
  const out = new Map();
  let current = "";
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.replace(/\s+#.*$/, "");
    const header = line.match(/^\s*\[\[?([^\]]+)\]\]?\s*$/);
    if (header) {
      current = header[1].trim();
      if (!out.has(current)) out.set(current, []);
      if (line.trim().startsWith("[[")) out.get(current).push("--entry--");
      continue;
    }
    if (!out.has(current)) out.set(current, []);
    out.get(current).push(line);
  }
  return out;
}

const stringValue = (lines, key) => {
  for (const line of lines ?? []) {
    const match = line.match(new RegExp(`^\\s*${key}\\s*=\\s*"([^"]*)"`));
    if (match) return match[1];
  }
  return undefined;
};

if (!request.subjectExists("Cargo.toml")) result({ entities: {} });
else {
  const files = new Set(request.files());
  const root = sections(read("Cargo.toml"));
  const membersText =
    (root.get("workspace") ?? []).join("\n").match(/members\s*=\s*\[([^\]]*)\]/s)?.[1] ?? "";
  const members = [...membersText.matchAll(/"([^"]+)"/g)]
    .map((match) => match[1])
    .filter((dir) => files.has(`${dir}/Cargo.toml`));

  const crates = new Map();
  for (const dir of members) {
    const manifest = sections(read(`${dir}/Cargo.toml`));
    const name = stringValue(manifest.get("package"), "name") ?? dir.split("/").pop();
    crates.set(name, { dir, manifest });
  }

  const entities = {};
  const relationships = [];
  for (const [name, { dir, manifest }] of crates) {
    // An application ships its own entry point (src/main.rs, or a [[bin]] outside src/bin/); a library's
    // src/bin/ helpers (codegen, manifests) don't make it one.
    const bins = new Set();
    let application = files.has(`${dir}/src/main.rs`);
    if (application) bins.add(name);
    const entries = (manifest.get("bin") ?? []).join("\n").split("--entry--").slice(1);
    for (const entry of entries) {
      const binName = entry.match(/^\s*name\s*=\s*"([^"]+)"/m)?.[1];
      const binPath = entry.match(/^\s*path\s*=\s*"([^"]+)"/m)?.[1];
      if (binName) bins.add(binName);
      if (binPath && !binPath.startsWith("src/bin/")) application = true;
    }
    const description = stringValue(manifest.get("package"), "description");
    entities[`crate:${name}`] = {
      kind: application ? "application" : "library",
      label: name,
      data: {
        name,
        path: dir,
        ...(description ? { description } : {}),
        ...(bins.size ? { binaries: [...bins].sort() } : {}),
      },
      evidence: [{ kind: "file", source: `${dir}/Cargo.toml` }],
    };

    for (const [section, lines] of manifest) {
      const target = section.match(
        /^target\.(.+)\.(dependencies|dev-dependencies|build-dependencies)$/,
      );
      const plain = section.match(/^(dependencies|dev-dependencies|build-dependencies)$/);
      const table = target?.[2] ?? plain?.[1];
      if (!table) continue;
      const kind = {
        dependencies: "depends-on",
        "dev-dependencies": "dev-depends-on",
        "build-dependencies": "build-depends-on",
      }[table];
      for (const line of lines) {
        const match = line.match(/^\s*([A-Za-z0-9_-]+)\s*(=|\.)/);
        if (!match || !crates.has(match[1]) || match[1] === name) continue;
        const id = `${kind}:${name}->${match[1]}${target ? `@${target[1]}` : ""}`;
        if (relationships.some((rel) => rel.id === id)) continue;
        relationships.push({
          id,
          kind,
          from: `crate:${name}`,
          to: `crate:${match[1]}`,
          data: {
            ...(/optional\s*=\s*true/.test(line) ? { optional: true } : {}),
            ...(target ? { target: target[1] } : {}),
          },
        });
      }
    }
  }
  result({ entities, relationships });
}
