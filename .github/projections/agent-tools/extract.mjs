// Extractor for the "agent-tools" projection: which built-in tools an agent
// session gets, and the conditions (role, session kind, sandbox, config) that
// gate each one, read from create_builtin_tools in cowork-tools' catalog.rs.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { request, result } from "@githubnext/projections-sdk/extractor";

const CRATE = "crates/cowork-tools/src";
const CATALOG = `${CRATE}/catalog.rs`;

// The codebase's own words for the conditions catalog.rs checks. A condition
// missing here still shows, as its Rust expression.
const GATE_LABELS = {
  "!has_target_paths": "Not path-scoped (no targetPaths)",
  "!ctx.read_only_role": "Writable role",
  "ctx.read_only_role": "Read-only role",
  "!ctx.in_task_context": "Outside a task",
  "ctx.in_task_context": "Inside a task",
  "ctx.can_ask_user": "Can ask the user",
  "ctx.session_kind==SessionKind::Root": "Root session",
  "ctx.task_bridge.is_some()": "Task bridge attached",
  "ctx.agent_control.is_some()": "Agent control attached",
  "ctx.thread_control.is_some()": "Thread control attached",
  "ctx.agent_config.as_ref().is_some_and(|c|c.tasks_enabled)": "Tasks enabled",
  "ctx.agent_config.as_ref().is_some_and(|c|c.workflows_enabled)": "Workflows enabled",
  "includes_custom_web_search(ctx)": "No native web search",
  enable_memory: "Memory enabled",
  "ctx.advanced_memory": "Advanced memory",
  "!ctx.advanced_memory": "Basic memory",
  mcp_enabled: "MCP enabled",
  "!deferred_mode": "Not deferred tool search",
  code_mode_enabled: "Code Mode enabled",
  "!(ctx.in_task_context&&ctx.task_bridge.is_some())": "Not a bridged task",
  "!matches!(ctx.sandbox_policy,cowork_sandbox::SandboxPolicy::ReadOnly{..}|cowork_sandbox::SandboxPolicy::NoProjectWrite{..})":
    "Sandbox allows project writes",
};

// Loops that register a whole family of tools, by the function they iterate.
const FAMILIES = {
  all_subagent_tools: { id: "subagents", label: "Subagent tools" },
  tools_for: { id: "threadManagement", label: "Thread management tools" },
};

const read = (path) => readFileSync(join(request.root, path), "utf8");

// Blanks comments, strings and char literals (keeping offsets), so braces and keywords inside them aren't code.
function codeOnly(text) {
  const out = text.split("");
  const blank = (from, to) => {
    for (let k = from; k < to; k++) if (out[k] !== "\n") out[k] = " ";
  };
  let i = 0;
  while (i < text.length) {
    const rest = text.slice(i, i + 3);
    if (rest.startsWith("//")) {
      const end = text.indexOf("\n", i);
      blank(i, end < 0 ? text.length : end);
      i = end < 0 ? text.length : end;
    } else if (rest.startsWith("/*")) {
      const end = text.indexOf("*/", i + 2);
      blank(i, end < 0 ? text.length : end + 2);
      i = end < 0 ? text.length : end + 2;
    } else if (/^b?r#*"/.test(text.slice(i, i + 12)) && !/\w/.test(text[i - 1] ?? "")) {
      const open = text.slice(i).match(/^b?r(#*)"/);
      const close = `"${open[1]}`;
      const end = text.indexOf(close, i + open[0].length);
      blank(i + open[0].length, end);
      i = end + close.length;
    } else if (text[i] === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === "\\" ? 2 : 1;
      blank(i + 1, j);
      i = j + 1;
    } else if (text[i] === "'" && /^'(?:[^'\\\n]|\\[^\n]{1,10}?)'/.test(text.slice(i, i + 14))) {
      const lit = text.slice(i).match(/^'(?:[^'\\\n]|\\[^\n]{1,10}?)'/)[0];
      blank(i + 1, i + lit.length - 1);
      i += lit.length;
    } else i++;
  }
  return out.join("");
}

function matchBrace(code, open) {
  let depth = 0;
  for (let i = open; i < code.length; i++) {
    if (code[i] === "{") depth++;
    else if (code[i] === "}" && --depth === 0) return i;
  }
  throw new Error(`unbalanced braces after offset ${open}`);
}

// Each `impl BuiltinTool for Type`: its name() literal and execution policy.
function toolImpls(files) {
  const impls = new Map();
  for (const file of files) {
    const text = read(file);
    const code = codeOnly(text);
    for (const match of code.matchAll(/impl\s+(?:<[^>]*>\s*)?BuiltinTool\s+for\s+(\w+)\s*\{/g)) {
      const open = match.index + match[0].length - 1;
      const body = text.slice(open, matchBrace(code, open));
      const name = body.match(
        /fn\s+name\s*\(&self\)\s*->\s*&(?:'static\s+)?str\s*\{\s*"([^"]+)"/,
      )?.[1];
      impls.set(match[1], {
        name,
        file,
        parallel: /ToolExecutionPolicy::ParallelRead/.test(body),
      });
    }
  }
  return impls;
}

// The types a helper returning a Vec of tools lists (`all_subagent_tools`).
function helperTypes(files, helper) {
  // `Type::helper` lists its tools as `tool_name: "..."` entries; a free helper as `Arc::new(Type)`.
  for (const file of files) {
    const text = read(file);
    const code = codeOnly(text);
    const match = code.match(new RegExp(`fn\\s+${helper}\\s*\\([^)]*\\)[^{]*\\{`));
    if (!match) continue;
    const open = match.index + match[0].length - 1;
    return [...text.slice(open, matchBrace(code, open)).matchAll(/Arc::new\((\w+)\)/g)].map(
      (m) => m[1],
    );
  }
  return [];
}

// Splits a condition on top-level `&&` into its atoms, without whitespace.
function atoms(condition) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < condition.length; i++) {
    const c = condition[i];
    if ("([{".includes(c)) depth++;
    else if (")]}".includes(c)) depth--;
    else if (depth === 0 && condition.startsWith("&&", i)) {
      parts.push(condition.slice(start, i));
      start = i + 2;
      i++;
    }
  }
  parts.push(condition.slice(start));
  return parts.map((part) => part.replace(/\s+/g, "")).filter(Boolean);
}

const negate = (condition) => {
  const parts = atoms(condition);
  if (parts.length === 1) return [parts[0].startsWith("!") ? parts[0].slice(1) : `!${parts[0]}`];
  return [`!(${parts.join("&&")})`];
};

if (!request.subjectExists(CATALOG)) result({ entities: {} });
else {
  const files = request
    .files()
    .filter((file) => file.startsWith(`${CRATE}/`) && file.endsWith(".rs"));
  const impls = toolImpls(files);
  const text = read(CATALOG);
  const code = codeOnly(text);
  const fn = code.match(/pub\s+fn\s+create_builtin_tools\s*\([^)]*\)[^{]*\{/);
  if (!fn) throw new Error(`create_builtin_tools not found in ${CATALOG}`);
  const bodyStart = fn.index + fn[0].length;
  const bodyEnd = matchBrace(code, bodyStart - 1);

  // Walk the body, keeping the conditions of the if/else blocks around each point.
  const registrations = [];
  const stack = [];
  let pending = null;
  let lastIf = null;
  for (let i = bodyStart; i < bodyEnd; i++) {
    const rest = code.slice(i, i + 200);
    const keyword = rest.match(/^(?:else\s+)?if\s+(?!let\b)/);
    const prev = code[i - 1];
    if (keyword && !/\w/.test(prev)) {
      const isElse = keyword[0].startsWith("else");
      let depth = 0;
      let j = i + keyword[0].length;
      for (; j < bodyEnd; j++) {
        if ("([".includes(code[j])) depth++;
        else if (")]".includes(code[j])) depth--;
        else if (code[j] === "{" && depth === 0) break;
      }
      const condition = text.slice(i + keyword[0].length, j);
      const prior = isElse && lastIf ? lastIf.prior.flatMap(negate) : [];
      pending = {
        gates: [...prior, ...atoms(condition)],
        prior: [...(isElse && lastIf ? lastIf.prior : []), condition],
      };
      i = j - 1;
      continue;
    }
    if (/^else\s*\{/.test(rest) && !/\w/.test(prev) && lastIf) {
      pending = { gates: lastIf.prior.flatMap(negate), prior: lastIf.prior };
      i += rest.indexOf("{") - 1;
      continue;
    }
    const loop = rest.match(/^for\s+\w+\s+in\s+([\w:]+)\s*\(/);
    if (loop && !/\w/.test(prev))
      pending = { gates: [], loop: loop[1].split("::").pop(), loopOwner: loop[1] };
    if (code[i] === "{") {
      stack.push(pending ?? { gates: [] });
      pending = null;
      continue;
    }
    if (code[i] === "}") {
      const closed = stack.pop();
      lastIf = closed?.prior ? closed : null;
      continue;
    }
    if (code[i] === ";") lastIf = null;
    const arc = rest.match(/^Arc::new\((\w+)/);
    const call = rest.match(/^register\((\w+)\)/);
    const gates = stack.flatMap((frame) => frame.gates);
    const loopFrame = [...stack].reverse().find((frame) => frame.loop);
    if (arc && impls.has(arc[1])) registrations.push({ type: arc[1], gates, offset: i });
    else if (call && loopFrame)
      registrations.push({ loop: loopFrame.loop, owner: loopFrame.loopOwner, gates, offset: i });
  }

  const line = (offset) => text.slice(0, offset).split("\n").length;
  const toolsOfLoop = (reg) => {
    const owner = reg.owner.includes("::") ? reg.owner.split("::")[0] : null;
    if (!owner) return helperTypes(files, reg.loop).map((type) => impls.get(type)?.name ?? type);
    const file = impls.get(owner)?.file;
    return file ? [...read(file).matchAll(/tool_name:\s*"([^"]+)"/g)].map((m) => m[1]) : [];
  };
  const entities = {};
  const relationships = [];
  const names = new Map();
  for (const reg of registrations) {
    if (reg.loop) continue;
    const name = impls.get(reg.type)?.name ?? reg.type;
    names.set(name, [...(names.get(name) ?? []), reg.type]);
  }
  const addGate = (gate, label, to) => {
    const gateId = `condition:${gate}`;
    entities[gateId] ??= {
      kind: "condition",
      label,
      data: { condition: gate },
      evidence: [{ kind: "file", source: CATALOG }],
    };
    const relId = `gates:${gate}->${to}`;
    if (!relationships.some((rel) => rel.id === relId))
      relationships.push({ id: relId, kind: "gates", from: gateId, to });
  };
  for (const reg of registrations) {
    let id;
    if (reg.loop) {
      const family = FAMILIES[reg.loop] ?? { id: reg.loop, label: reg.loop };
      id = `family:${family.id}`;
      entities[id] = {
        kind: "tool-family",
        label: family.label,
        data: { tools: [...new Set(toolsOfLoop(reg))].sort() },
        evidence: [{ kind: "file", source: CATALOG, location: { line: line(reg.offset) } }],
      };
    } else {
      const impl = impls.get(reg.type);
      const name = impl?.name ?? reg.type;
      id = names.get(name).length > 1 ? `tool:${name}@${reg.type}` : `tool:${name}`;
      entities[id] = {
        kind: "tool",
        label: name,
        data: {
          implementation: reg.type,
          ...(impl ? { module: impl.file.slice(CRATE.length + 1) } : {}),
          policy: impl?.parallel ? "parallel read" : "sequential",
        },
        evidence: [{ kind: "file", source: CATALOG, location: { line: line(reg.offset) } }],
      };
    }
    if (!reg.gates.length) addGate("always", "Every session", id);
    for (const gate of reg.gates) addGate(gate, GATE_LABELS[gate] ?? gate, id);
  }
  result({ entities, relationships });
}
