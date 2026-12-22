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
/// Longest signature in a catalog, where nested objects can shrink to `object` to keep to it.
const MAX_LISTED_SIGNATURE_CHARS: usize = 700;

/// A JSON Schema as a compact TypeScript type.
pub fn schema_to_typescript(schema: &Value) -> String {
    render_schema(schema, MAX_SCHEMA_DEPTH)
}

fn render_schema(schema: &Value, levels: usize) -> String {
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
                    .map(|option| render_schema(option, levels))
                    .collect(),
            );
        }
    }
    if let Some(Value::Array(all)) = obj.get("allOf")
        && let [only] = all.as_slice()
    {
        return render_schema(only, levels);
    }
    match obj.get("type") {
        Some(Value::Array(types)) => union(
            types
                .iter()
                .filter_map(Value::as_str)
                .map(|ty| render_type(ty, obj, levels))
                .collect(),
        ),
        Some(Value::String(ty)) => render_type(ty, obj, levels),
        _ if obj.contains_key("properties") => render_type("object", obj, levels),
        _ if obj.contains_key("items") => render_type("array", obj, levels),
        _ => "unknown".to_owned(),
    }
}

fn render_type(ty: &str, obj: &serde_json::Map<String, Value>, levels: usize) -> String {
    match ty {
        "string" => "string".to_owned(),
        "integer" | "number" => "number".to_owned(),
        "boolean" => "boolean".to_owned(),
        "null" => "null".to_owned(),
        "array" => {
            let item = obj.get("items").map_or_else(
                || "unknown".to_owned(),
                |items| render_schema(items, levels.saturating_sub(1)),
            );
            if item.contains(' ') && !item.starts_with('{') {
                format!("({item})[]")
            } else {
                format!("{item}[]")
            }
        }
        "object" => render_object(obj, levels),
        _ => "unknown".to_owned(),
    }
}

fn render_object(obj: &serde_json::Map<String, Value>, levels: usize) -> String {
    let properties = obj.get("properties").and_then(Value::as_object);
    if levels == 0 {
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
                        render_schema(property, levels.saturating_sub(1))
                    )
                })
                .collect();
            format!("{{ {} }}", fields.join("; "))
        }
        _ => match obj.get("additionalProperties") {
            Some(Value::Bool(false)) => "{}".to_owned(),
            Some(extra @ Value::Object(_)) => {
                format!(
                    "Record<string, {}>",
                    render_schema(extra, levels.saturating_sub(1))
                )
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
    signature_with_levels(name, input_schema, MAX_SCHEMA_DEPTH)
}

fn signature_with_levels(name: &str, input_schema: &Value, levels: usize) -> String {
    let expression = code_mode_tool_expression(name);
    if takes_no_input(input_schema) {
        format!("{expression}()")
    } else {
        format!("{expression}({})", render_schema(input_schema, levels))
    }
}

/// The signature for a catalog. A long one shows fewer levels of nested objects.
fn listed_signature(name: &str, input_schema: &Value) -> String {
    let mut signature = tool_signature(name, input_schema);
    for levels in (1..MAX_SCHEMA_DEPTH).rev() {
        if signature.len() <= MAX_LISTED_SIGNATURE_CHARS {
            break;
        }
        signature = signature_with_levels(name, input_schema, levels);
    }
    signature
}

/// One catalog line: the signature, then the first line of the description as a comment.
pub fn tool_listing(name: &str, description: &str, input_schema: &Value) -> String {
    let signature = listed_signature(name, input_schema);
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
pub const CODE_MODE_CORE_EAGER_TOOLS: &[&str] =
    &["bash", "read", "write", "edit", "glob", "grep", "skill"];

fn code_mode_preamble(limits: &CodeModeLimits, deferred: bool, has_mcp: bool) -> String {
    let timeout_s = limits.timeout_ms.div_ceil(1000);
    let search_line = if deferred {
        "Use `await tools.search({ query?, namespace?, limit?, offset?, includeSchema: false })` for compact signatures. Omit includeSchema for full inputSchema."
    } else {
        "Use `await tools.search(query)` for full signatures and inputSchema, also where a signature below only says `object`."
    };
    let mcp_line = if has_mcp {
        " Call exact MCP names, e.g. `tools.mcp__server__tool(input)`. A nested MCP execute tool takes code as a string and has its own tools."
    } else {
        ""
    };
    format!(
        "Run one async JS/TS function body (no fences). Use `await tools.<name>(input)` or `tools[\"odd-name\"](input)` with one matching object. Tools resolve to JSON or text and reject on error.
- {search_line}{mcp_line}
- Await every call. Batch independent reads with Promise.all or Promise.allSettled (check status); up to {concurrency} run at once. Mutations serialize. Use loops, branches and early returns instead of relaying results through the model.
- Filter and join here. Only `return` the JSON needed for the next decision; console logs are diagnostic only.
- Fresh VM; no ambient I/O, timers, import or eval. Default: {timeout_s}s, {max_calls} calls.",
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

    let lines: Vec<String> = entries
        .iter()
        .map(|(name, description, schema)| tool_listing(name, description, schema))
        .collect();
    // The core tools get their room first, wherever they come in the list.
    let is_core = |i: &usize| CODE_MODE_CORE_EAGER_TOOLS.contains(&entries[*i].0);
    let (core, rest): (Vec<usize>, Vec<usize>) = (0..entries.len()).partition(is_core);
    let mut fits = vec![false; entries.len()];
    let mut used = 0usize;
    for i in core.into_iter().chain(rest) {
        if used + lines[i].len() <= CATALOG_BUDGET_CHARS {
            used += lines[i].len() + 1;
            fits[i] = true;
        }
    }
    let mut listed = Vec::new();
    let mut unlisted = Vec::new();
    for (i, line) in lines.into_iter().enumerate() {
        if fits[i] {
            listed.push(line);
        } else {
            unlisted.push(code_mode_tool_expression(entries[i].0));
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
        let is_core = CODE_MODE_CORE_EAGER_TOOLS.contains(&name);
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
    fn long_signatures_shrink_and_core_tools_are_always_listed() {
        let fields: serde_json::Map<String, Value> = (0..40)
            .map(|i| {
                (
                    format!("a_long_field_name_{i}"),
                    json!({ "type": "string" }),
                )
            })
            .collect();
        let big = json!({
            "type": "object",
            "properties": {
                "file": { "type": "string" },
                "operations": { "type": "array", "items": { "type": "object", "properties": fields.clone() } }
            }
        });
        assert_eq!(
            tool_listing("doc_edit", "", &big),
            "- tools.doc_edit({ file?: string; operations?: object[] })"
        );
        assert!(tool_signature("doc_edit", &big).contains("a_long_field_name_39"));

        // These cannot shrink, and alone they take more than the whole budget.
        let flat = json!({ "type": "object", "properties": fields });
        let mut names: Vec<String> = (0..30).map(|i| format!("a_tool_{i}")).collect();
        names.extend(CODE_MODE_CORE_EAGER_TOOLS.iter().map(|n| (*n).to_owned()));
        let description = render_code_mode_description(
            names.iter().map(|n| (n.as_str(), "", flat.clone())),
            &CodeModeLimits::default(),
        );
        for core in CODE_MODE_CORE_EAGER_TOOLS {
            assert!(
                description.contains(&format!("- tools.{core}({{")),
                "{core}"
            );
        }
        assert!(description.contains("more, not shown in full"));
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
