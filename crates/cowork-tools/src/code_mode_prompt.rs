//! Model-facing `codeMode` instructions: how to call tools from a program, and the catalog of
//! callable tools rendered as TypeScript-style signatures (`tools.read({ filePath: string })`),
//! following opencode's Code Mode catalog (`packages/core/src/codemode/instructions.ts`).

use cowork_js_vm::{CodeModeLimits, code_mode_tool_expression};
use serde_json::Value;

/// Nesting rendered in full before a nested object collapses to `object`.
const MAX_SCHEMA_DEPTH: usize = 3;
/// Characters of a tool's first description line shown after its signature.
const MAX_DESCRIPTION_CHARS: usize = 160;
/// Characters of signatures listed in the description before the rest are named only.
const CATALOG_BUDGET_CHARS: usize = 16_000;

/// A JSON Schema as a compact TypeScript type.
pub fn schema_to_typescript(schema: &Value) -> String {
    render_schema(schema, 0)
}

fn render_schema(schema: &Value, depth: usize) -> String {
    let Some(obj) = schema.as_object() else {
        return if schema == &Value::Bool(false) {
            "never".to_owned()
        } else {
            "unknown".to_owned()
        };
    };
    if let Some(constant) = obj.get("const") {
        return literal(constant);
    }
    if let Some(Value::Array(options)) = obj.get("enum") {
        return union(options.iter().map(literal).collect());
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(options)) = obj.get(key) {
            return union(
                options
                    .iter()
                    .map(|option| render_schema(option, depth))
                    .collect(),
            );
        }
    }
    if let Some(Value::Array(all)) = obj.get("allOf")
        && let [only] = all.as_slice()
    {
        return render_schema(only, depth);
    }
    match obj.get("type") {
        Some(Value::Array(types)) => union(
            types
                .iter()
                .filter_map(Value::as_str)
                .map(|ty| render_type(ty, obj, depth))
                .collect(),
        ),
        Some(Value::String(ty)) => render_type(ty, obj, depth),
        _ if obj.contains_key("properties") => render_type("object", obj, depth),
        _ if obj.contains_key("items") => render_type("array", obj, depth),
        _ => "unknown".to_owned(),
    }
}

fn render_type(ty: &str, obj: &serde_json::Map<String, Value>, depth: usize) -> String {
    match ty {
        "string" => "string".to_owned(),
        "integer" | "number" => "number".to_owned(),
        "boolean" => "boolean".to_owned(),
        "null" => "null".to_owned(),
        "array" => {
            let item = obj.get("items").map_or_else(
                || "unknown".to_owned(),
                |items| render_schema(items, depth + 1),
            );
            if item.contains(' ') && !item.starts_with('{') {
                format!("({item})[]")
            } else {
                format!("{item}[]")
            }
        }
        "object" => render_object(obj, depth),
        _ => "unknown".to_owned(),
    }
}

fn render_object(obj: &serde_json::Map<String, Value>, depth: usize) -> String {
    let properties = obj.get("properties").and_then(Value::as_object);
    if depth >= MAX_SCHEMA_DEPTH {
        return "object".to_owned();
    }
    match properties {
        Some(properties) if !properties.is_empty() => {
            let required: Vec<&str> = obj
                .get("required")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let fields: Vec<String> = properties
                .iter()
                .map(|(name, property)| {
                    let optional = if required.contains(&name.as_str()) {
                        ""
                    } else {
                        "?"
                    };
                    format!(
                        "{}{optional}: {}",
                        property_key(name),
                        render_schema(property, depth + 1)
                    )
                })
                .collect();
            format!("{{ {} }}", fields.join("; "))
        }
        _ => match obj.get("additionalProperties") {
            Some(Value::Bool(false)) => "{}".to_owned(),
            Some(extra @ Value::Object(_)) => {
                format!("Record<string, {}>", render_schema(extra, depth + 1))
            }
            _ => "Record<string, unknown>".to_owned(),
        },
    }
}

fn property_key(name: &str) -> String {
    let is_identifier = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if is_identifier {
        name.to_owned()
    } else {
        serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
    }
}

fn literal(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "unknown".to_owned())
}

fn union(mut members: Vec<String>) -> String {
    members.dedup();
    match members.len() {
        0 => "never".to_owned(),
        1 => members.remove(0),
        _ => members.join(" | "),
    }
}

/// Whether a tool takes no input at all, so its signature is `tools.name()`.
fn takes_no_input(schema: &Value) -> bool {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .is_none_or(serde_json::Map::is_empty)
        && !schema
            .get("additionalProperties")
            .is_some_and(Value::is_object)
}

/// The callable signature of a tool: `tools.read({ filePath: string; limit?: number })`.
pub fn tool_signature(name: &str, input_schema: &Value) -> String {
    let expression = code_mode_tool_expression(name);
    if takes_no_input(input_schema) {
        format!("{expression}()")
    } else {
        format!("{expression}({})", schema_to_typescript(input_schema))
    }
}

/// One catalog line: the signature, then the first line of the description as a comment.
pub fn tool_listing(name: &str, description: &str, input_schema: &Value) -> String {
    let signature = tool_signature(name, input_schema);
    let first_line = description.lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        return format!("- {signature}");
    }
    let summary: String = if first_line.chars().count() > MAX_DESCRIPTION_CHARS {
        let cut: String = first_line.chars().take(MAX_DESCRIPTION_CHARS - 3).collect();
        format!("{cut}...")
    } else {
        first_line.to_owned()
    };
    format!("- {signature} // {summary}")
}

/// Core workspace tools rendered in full inside `codeMode`'s description when `deferredToolSearch`
/// is also enabled; everything else stays compact/grouped by name or MCP namespace until searched.
pub const CODE_MODE_CORE_EAGER_TOOLS: &[&str] = &[
    "bash",
    "read",
    "write",
    "edit",
    "glob",
    "grep",
    "html_render",
    "html_preview",
];

fn code_mode_preamble(limits: &CodeModeLimits, deferred: bool, has_mcp: bool) -> String {
    let timeout_s = limits.timeout_ms.div_ceil(1000);
    let search_line = if deferred {
        "- The list below shows ready core tools and compact names/namespaces for deferred tools. Before calling a deferred tool or MCP tool whose exact input shape is not shown, call `await tools.search({ query, namespace?, limit?, offset?, includeSchema? })` (or `await tools.search(\"keyword\")`) to inspect its `call` signature and `inputSchema`."
    } else {
        "- Do not guess or rename tools: `await tools.search(query)` or `await tools.search({ query?, namespace?, limit?, offset? })` finds tools and returns each one's `call` signature and full `inputSchema`."
    };
    let mcp_line = if has_mcp {
        "\n- MCP tools use their exact qualified names (`await tools.mcp__server__tool({ ... })`, or `tools[\"mcp__server__odd-name\"]({ ... })` when not an identifier). If an MCP server itself exposes a nested `execute` tool, pass its code as a plain string argument — its inner `tools` object is that server's own sandbox, separate from Cowork's `tools`."
    } else {
        ""
    };
    format!(
        "Run a JavaScript or TypeScript async function body that calls tools and combines their results in one step. Send only the code: no code fence and no JSON or other wrapper around it.
- Call tools directly as `await tools.<name>(input)` with one input object matching the signature listed below, e.g. `await tools.read({{ filePath: \"src/main.rs\" }})`. Use the exact names shown, including bracket notation for names that are not identifiers (`tools[\"server.tool\"]({{ ... }})`).
{search_line}{mcp_line}
- Run independent calls concurrently with `Promise.all([...])`, or `Promise.allSettled([...])` when some may fail (then check each result's `status`). Await calls that depend on earlier results in sequence. Tools marked read-only run concurrently (up to {concurrency} at once); unannotated or mutating tools serialize automatically.
- Await every call whose result or effect matters. Un-awaited calls still finish before the run ends, but their failures are not reported.
- A tool resolves with its output (JSON data; text tools resolve with a string) and rejects with an Error explaining the failure: use try/catch to recover, or let it fail the run.
- `return` JSON-serializable data; that is the tool result. Return only what you need, not whole raw outputs. `console.log` lines come back as logs.
- Each run is a fresh program; nothing carries over between runs. There is no filesystem, network, `process`, timers (no `setTimeout` or sleep), `import`, or `eval`: everything outside goes through `tools`. Limits per run: {timeout_s}s, {max_calls} tool calls.",
        concurrency = limits.max_concurrency,
        max_calls = limits.max_calls,
    )
}

fn mcp_server_namespace(tool_name: &str) -> Option<&str> {
    let rest = tool_name.strip_prefix("mcp__")?;
    let (server, _) = rest.split_once("__")?;
    (!server.is_empty()).then_some(server)
}

/// The `codeMode` tool description: calling conventions, limits, and the tool catalog.
pub fn render_code_mode_description<'a>(
    tools: impl IntoIterator<Item = (&'a str, &'a str, Value)>,
    limits: &CodeModeLimits,
) -> String {
    let entries: Vec<(&'a str, &'a str, Value)> = tools.into_iter().collect();
    let has_mcp = entries.iter().any(|(name, _, _)| name.starts_with("mcp__"));
    let mut out = code_mode_preamble(limits, false, has_mcp);

    let mut listed = Vec::new();
    let mut unlisted = Vec::new();
    let mut used = 0usize;
    for (name, description, schema) in entries {
        let line = tool_listing(name, description, &schema);
        if used + line.len() <= CATALOG_BUDGET_CHARS {
            used += line.len() + 1;
            listed.push(line);
        } else {
            unlisted.push(code_mode_tool_expression(name));
        }
    }

    if listed.is_empty() && unlisted.is_empty() {
        out.push_str("\n\nNo tools are currently available to programs.");
        return out;
    }
    out.push_str("\n\nTools available to programs:\n");
    out.push_str(&listed.join("\n"));
    if !unlisted.is_empty() {
        out.push_str(&format!(
            "\n- {} more, not shown in full (use tools.search(name) for their inputs): {}",
            unlisted.len(),
            unlisted.join(", ")
        ));
    }
    out
}

/// Compact, prompt-cache-stable `codeMode` description used when `deferredToolSearch` is active:
/// renders full signatures only for core eager tools, lists other non-MCP tools by name, and
/// summarizes MCP tools by server namespace so step 1 does not dump the whole catalog.
pub fn render_deferred_code_mode_description<'a>(
    tools: impl IntoIterator<Item = (&'a str, &'a str, Value)>,
    limits: &CodeModeLimits,
) -> String {
    let entries: Vec<(&'a str, &'a str, Value)> = tools.into_iter().collect();
    let has_mcp = entries.iter().any(|(name, _, _)| name.starts_with("mcp__"));
    let mut out = code_mode_preamble(limits, true, has_mcp);

    let mut eager = Vec::new();
    let mut other_deferred = Vec::new();
    let mut mcp_namespaces: std::collections::BTreeMap<&str, usize> =
        std::collections::BTreeMap::new();
    let mut used = 0usize;

    for (name, description, schema) in entries {
        let is_core = CODE_MODE_CORE_EAGER_TOOLS
            .iter()
            .any(|core| core.eq_ignore_ascii_case(name));
        if is_core {
            let line = tool_listing(name, description, &schema);
            if used + line.len() <= CATALOG_BUDGET_CHARS {
                used += line.len() + 1;
                eager.push(line);
                continue;
            }
        }
        if let Some(ns) = mcp_server_namespace(name) {
            *mcp_namespaces.entry(ns).or_insert(0) += 1;
        } else {
            other_deferred.push(code_mode_tool_expression(name));
        }
    }

    if eager.is_empty() && other_deferred.is_empty() && mcp_namespaces.is_empty() {
        out.push_str("\n\nNo tools are currently available to programs.");
        return out;
    }

    if !eager.is_empty() {
        out.push_str("\n\nReady tools:\n");
        out.push_str(&eager.join("\n"));
    }
    if !other_deferred.is_empty() {
        out.push_str(&format!(
            "\n\nOther tools (call tools.search(name) for signatures): {}",
            other_deferred.join(", ")
        ));
    }
    if !mcp_namespaces.is_empty() {
        let ns_list: Vec<String> = mcp_namespaces
            .into_iter()
            .map(|(ns, count)| {
                if count == 1 {
                    format!("{ns} (1 tool)")
                } else {
                    format!("{ns} ({count} tools)")
                }
            })
            .collect();
        out.push_str(&format!(
            "\n\nMCP namespaces (see the Connected MCP Servers section in the system prompt or call tools.search({{ namespace }}) for signatures): {}",
            ns_list.join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_json_schema_as_compact_typescript() {
        let schema = json!({
            "type": "object",
            "properties": {
                "filePath": { "type": "string", "description": "Path" },
                "limit": { "type": "integer" },
                "mode": { "enum": ["fast", "full"] },
                "tags": { "type": "array", "items": { "type": ["string", "null"] } },
                "env": { "type": "object", "additionalProperties": { "type": "string" } },
                "x-y": { "anyOf": [{ "type": "number" }, { "const": "auto" }] }
            },
            "required": ["filePath"]
        });
        assert_eq!(
            tool_signature("read", &schema),
            r#"tools.read({ filePath: string; limit?: number; mode?: "fast" | "full"; tags?: (string | null)[]; env?: Record<string, string>; "x-y"?: number | "auto" })"#
        );
        assert_eq!(
            tool_signature(
                "mcp.server-tool",
                &json!({ "type": "object", "properties": {} })
            ),
            r#"tools["mcp.server-tool"]()"#
        );
    }

    #[test]
    fn collapses_deep_objects_and_budgets_the_catalog() {
        let deep = json!({
            "type": "object",
            "properties": { "a": { "type": "object", "properties": { "b": { "type": "object", "properties": { "c": { "type": "object", "properties": { "d": { "type": "string" } } } } } } } }
        });
        assert_eq!(
            schema_to_typescript(&deep),
            "{ a?: { b?: { c?: object } } }"
        );

        let long = "x".repeat(400);
        let line = tool_listing("t", &format!("{long}\nsecond line"), &json!({}));
        assert!(line.ends_with("...") && !line.contains("second line"));

        let schema = json!({ "type": "object", "properties": { "q": { "type": "string" } } });
        let names: Vec<String> = (0..2_000).map(|i| format!("tool_{i}")).collect();
        let description = render_code_mode_description(
            names
                .iter()
                .map(|n| (n.as_str(), "Does a thing.", schema.clone())),
            &CodeModeLimits::default(),
        );
        assert!(description.contains("- tools.tool_0({ q?: string }) // Does a thing."));
        assert!(description.contains("more, not shown in full"));
        assert!(description.contains("tools.tool_1999"));
    }

    #[test]
    fn deferred_code_mode_description_keeps_core_tools_and_groups_mcp_namespaces() {
        let schema = json!({ "type": "object", "properties": { "filePath": { "type": "string" } }, "required": ["filePath"] });
        let desc = render_deferred_code_mode_description(
            [
                ("read", "Read a file.", schema.clone()),
                (
                    "todoWrite",
                    "Update todos.",
                    json!({ "type": "object", "properties": { "x": { "type": "string" } } }),
                ),
                (
                    "mcp__executor__google",
                    "Google app.",
                    json!({ "type": "object", "properties": { "operation": { "type": "string" } } }),
                ),
                (
                    "mcp__executor__github",
                    "GitHub app.",
                    json!({ "type": "object", "properties": { "operation": { "type": "string" } } }),
                ),
            ],
            &CodeModeLimits::default(),
        );
        assert!(
            desc.contains("- tools.read({ filePath: string })"),
            "{desc}"
        );
        assert!(desc.contains("tools.todoWrite"), "{desc}");
        assert!(!desc.contains("- tools.todoWrite("), "{desc}");
        assert!(desc.contains("executor (2 tools)"), "{desc}");
        assert!(!desc.contains("- tools.mcp__executor__google("), "{desc}");
    }
}
