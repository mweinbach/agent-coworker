use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Write;
use std::sync::LazyLock;

use cowork_config::ProviderName;
use cowork_config::sync::RwLock;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::transport::ToolDefinition;

pub const FIREWORKS_TOOL_SCHEMA_MAX_BYTES: usize = 4096;
pub const FIREWORKS_TOTAL_TOOL_SCHEMA_MAX_BYTES: usize = 12288;

const NORMALIZED_SCHEMA_CACHE_MAX_ENTRIES: usize = 512;

static NORMALIZED_SCHEMA_CACHE: LazyLock<RwLock<HashMap<[u8; 32], Value>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

fn collapse_tuple_items(items: Vec<Value>) -> Option<Value> {
    if items.is_empty() {
        return None;
    }
    if items.len() == 1 {
        return items.into_iter().next();
    }
    let first = &items[0];
    if items.iter().skip(1).all(|item| item == first) {
        return Some(first.clone());
    }
    Some(json!({ "anyOf": items }))
}

/// True when Draft-07 / 2020-12 constructs would make
/// [`normalize_tool_json_schema_uncached`] emit a different tree.
fn schema_needs_normalization(schema: &Value) -> bool {
    match schema {
        Value::Array(arr) => arr.iter().any(schema_needs_normalization),
        Value::Object(obj) => {
            if obj
                .keys()
                .any(|k| matches!(k.as_str(), "$schema" | "additionalItems" | "prefixItems"))
            {
                return true;
            }
            obj.iter().any(|(k, v)| {
                if k == "items" {
                    matches!(v, Value::Array(_) | Value::Bool(_)) || schema_needs_normalization(v)
                } else {
                    schema_needs_normalization(v)
                }
            })
        }
        _ => false,
    }
}

/// SHA-256 of compact JSON, streamed into the hasher so the cache never stores or
/// SipHashes a full schema string on every provider step.
fn schema_cache_key(schema: &Value) -> Option<[u8; 32]> {
    struct Sha256Writer(Sha256);

    impl Write for Sha256Writer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.update(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut w = Sha256Writer(Sha256::new());
    serde_json::to_writer(&mut w, schema).ok()?;
    Some(w.0.finalize().into())
}

/// Normalizes Draft-07 / Draft 2020-12 JSON Schema constructs (`$schema`, `prefixItems`, tuple
/// `items`, `additionalItems`) into broadly compatible OpenAI tool schema syntax.
pub fn normalize_tool_json_schema(schema: &Value) -> Value {
    if !schema_needs_normalization(schema) {
        return schema.clone();
    }
    let Some(cache_key) = schema_cache_key(schema) else {
        return normalize_tool_json_schema_uncached(schema);
    };
    if let Some(cached) = NORMALIZED_SCHEMA_CACHE.read().get(&cache_key) {
        return cached.clone();
    }
    let normalized = normalize_tool_json_schema_uncached(schema);
    let mut cache = NORMALIZED_SCHEMA_CACHE.write();
    if cache.len() >= NORMALIZED_SCHEMA_CACHE_MAX_ENTRIES
        && !cache.contains_key(&cache_key)
        && let Some(evict_key) = cache.keys().next().copied()
    {
        cache.remove(&evict_key);
    }
    cache.insert(cache_key, normalized.clone());
    normalized
}

fn normalize_tool_json_schema_uncached(schema: &Value) -> Value {
    match schema {
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(normalize_tool_json_schema_uncached)
                .collect(),
        ),
        Value::Object(obj) => {
            let mut out = Map::new();
            let additional_items = obj.get("additionalItems").cloned();
            let prefix_items = obj.get("prefixItems").cloned();
            let raw_items = obj.get("items").cloned();
            let has_max_items = obj.contains_key("maxItems");

            for (k, v) in obj {
                if matches!(
                    k.as_str(),
                    "$schema" | "additionalItems" | "prefixItems" | "items"
                ) {
                    continue;
                }
                out.insert(k.clone(), normalize_tool_json_schema_uncached(v));
            }

            if let Some(Value::Array(tuple)) = prefix_items {
                let normalized_tuple: Vec<Value> = tuple
                    .iter()
                    .map(normalize_tool_json_schema_uncached)
                    .collect();
                let tuple_len = normalized_tuple.len();
                let items_missing_or_bool =
                    raw_items.is_none() || matches!(raw_items, Some(Value::Bool(_)));
                if items_missing_or_bool {
                    if let Some(collapsed) = collapse_tuple_items(normalized_tuple) {
                        out.insert("items".to_string(), collapsed);
                    }
                    if !has_max_items
                        && (raw_items.is_none() || raw_items == Some(Value::Bool(false)))
                        && tuple_len > 0
                    {
                        out.insert("maxItems".to_string(), json!(tuple_len));
                    }
                } else if let Some(existing_items) = raw_items {
                    out.insert(
                        "items".to_string(),
                        normalize_tool_json_schema_uncached(&existing_items),
                    );
                }
            } else if let Some(existing_items) = raw_items {
                match existing_items {
                    Value::Array(tuple) => {
                        let normalized_tuple: Vec<Value> = tuple
                            .iter()
                            .map(normalize_tool_json_schema_uncached)
                            .collect();
                        let tuple_len = normalized_tuple.len();
                        if let Some(collapsed) = collapse_tuple_items(normalized_tuple) {
                            out.insert("items".to_string(), collapsed);
                        }
                        if !has_max_items
                            && additional_items == Some(Value::Bool(false))
                            && tuple_len > 0
                        {
                            out.insert("maxItems".to_string(), json!(tuple_len));
                        }
                    }
                    Value::Bool(_) => {}
                    other => {
                        out.insert(
                            "items".to_string(),
                            normalize_tool_json_schema_uncached(&other),
                        );
                    }
                }
            }

            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn sanitize_fireworks_recursive(schema: &Value) -> Value {
    match schema {
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_fireworks_recursive).collect()),
        Value::Object(obj) => {
            let mut out = Map::new();
            let mut one_of_variants: Option<Vec<Value>> = None;

            for (k, v) in obj {
                if matches!(
                    k.as_str(),
                    "maxItems" | "maxLength" | "minItems" | "minLength" | "pattern"
                ) {
                    continue;
                }
                if k == "oneOf" {
                    if let Value::Array(arr) = v {
                        one_of_variants =
                            Some(arr.iter().map(sanitize_fireworks_recursive).collect());
                    }
                    continue;
                }
                // Preserve property names inside `"properties"` even if a property itself is named `"pattern"` etc.
                if k == "properties"
                    && let Value::Object(props) = v
                {
                    let mut clean_props = Map::new();
                    for (prop_name, prop_val) in props {
                        clean_props
                            .insert(prop_name.clone(), sanitize_fireworks_recursive(prop_val));
                    }
                    out.insert("properties".to_string(), Value::Object(clean_props));
                    continue;
                }
                out.insert(k.clone(), sanitize_fireworks_recursive(v));
            }

            if let Some(mut converted) = one_of_variants {
                match out.remove("anyOf") {
                    Some(Value::Array(mut existing)) => {
                        existing.append(&mut converted);
                        out.insert("anyOf".to_string(), Value::Array(existing));
                    }
                    _ => {
                        out.insert("anyOf".to_string(), Value::Array(converted));
                    }
                }
            }

            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Sanitizes a tool JSON Schema for Fireworks & FirePass grammar compilers.
pub fn sanitize_fireworks_tool_json_schema(schema: &Value) -> Value {
    let normalized = normalize_tool_json_schema(schema);
    sanitize_fireworks_recursive(&normalized)
}

fn build_shallow_object_schema(original: &Value) -> Value {
    let mut props = Map::new();
    if let Some(orig_props) = original.get("properties").and_then(Value::as_object) {
        for key in orig_props.keys() {
            props.insert(key.clone(), json!({}));
        }
    }
    let required: Vec<Value> = original
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|k| props.contains_key(*k))
                .map(|k| Value::String(k.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let mut out = Map::new();
    out.insert("type".to_string(), Value::String("object".to_string()));
    out.insert("properties".to_string(), Value::Object(props));
    if !required.is_empty() {
        out.insert("required".to_string(), Value::Array(required));
    }
    out.insert("additionalProperties".to_string(), Value::Bool(true));
    Value::Object(out)
}

fn build_relaxed_object_schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    })
}

fn json_byte_len(val: &Value) -> usize {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    if serde_json::to_writer(&mut counter, val).is_ok() {
        counter.0
    } else {
        usize::MAX
    }
}

/// Sanitizes tool definitions according to provider-specific schema constraints (`4KB` per tool and
/// `12KB` total UTF-8 JSON bytes for `fireworks` and `firepass`).
///
/// Compatible OpenAI-style schemas are returned by reference so a typical step does not clone
/// every tool name, description, and parameter tree before the request body is built.
pub fn sanitize_tools_for_provider<'a>(
    provider: ProviderName,
    tools: &'a [ToolDefinition],
) -> Cow<'a, [ToolDefinition]> {
    if !matches!(provider, ProviderName::Fireworks | ProviderName::Firepass) {
        if !tools
            .iter()
            .any(|t| schema_needs_normalization(&t.parameters))
        {
            return Cow::Borrowed(tools);
        }
        return Cow::Owned(
            tools
                .iter()
                .map(|t| ToolDefinition {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: normalize_tool_json_schema(&t.parameters),
                })
                .collect(),
        );
    }

    let relaxed = build_relaxed_object_schema();
    let relaxed_len = json_byte_len(&relaxed);
    let mut cumulative_bytes = 0usize;
    let total_tools = tools.len();
    let mut out = Vec::with_capacity(total_tools);

    for (idx, tool) in tools.iter().enumerate() {
        let remaining_after = total_tools.saturating_sub(idx + 1);
        let reserved_for_rest = remaining_after.saturating_mul(relaxed_len);

        let fits = |len: usize| {
            len <= FIREWORKS_TOOL_SCHEMA_MAX_BYTES
                && cumulative_bytes
                    .saturating_add(len)
                    .saturating_add(reserved_for_rest)
                    <= FIREWORKS_TOTAL_TOOL_SCHEMA_MAX_BYTES
        };

        let full = sanitize_fireworks_tool_json_schema(&tool.parameters);
        let full_len = json_byte_len(&full);
        let (chosen, chosen_len) = if fits(full_len) {
            (full, full_len)
        } else {
            let shallow = build_shallow_object_schema(&tool.parameters);
            let shallow_len = json_byte_len(&shallow);
            if fits(shallow_len) {
                (shallow, shallow_len)
            } else {
                (relaxed.clone(), relaxed_len)
            }
        };

        cumulative_bytes = cumulative_bytes.saturating_add(chosen_len);
        out.push(ToolDefinition {
            name: tool.name.clone(),
            description: tool.description.clone(),
            parameters: chosen,
        });
    }

    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::time::Instant;

    use serde_json::json;

    use super::{
        json_byte_len, normalize_tool_json_schema, normalize_tool_json_schema_uncached,
        sanitize_tools_for_provider, schema_cache_key, schema_needs_normalization,
    };
    use crate::transport::ToolDefinition;
    use cowork_config::ProviderName;

    fn builtin_like_schema() -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "filePath": { "type": "string", "description": "Path to read" },
                "offset": { "type": "integer", "minimum": 1 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20000 },
                "nested": {
                    "type": "object",
                    "properties": {
                        "mode": { "type": "string" },
                        "nullable": { "type": ["string", "null"] }
                    }
                }
            },
            "required": ["filePath"],
            "additionalProperties": false
        })
    }

    fn tuple_schema(marker: &str) -> serde_json::Value {
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "array",
            "prefixItems": [
                { "type": "string", "description": marker },
                { "type": "number" }
            ]
        })
    }

    #[test]
    fn identity_schemas_skip_rewrite_and_match_uncached() {
        let schema = builtin_like_schema();
        assert!(!schema_needs_normalization(&schema));
        let normalized = normalize_tool_json_schema(&schema);
        assert_eq!(normalized, schema);
        assert_eq!(normalized, normalize_tool_json_schema_uncached(&schema));
    }

    #[test]
    fn tuple_schemas_are_rewritten_and_cached_by_hash() {
        let schema = tuple_schema("pair");
        assert!(schema_needs_normalization(&schema));
        let first = normalize_tool_json_schema(&schema);
        assert!(first.get("$schema").is_none());
        assert!(first.get("prefixItems").is_none());
        assert_eq!(first["items"]["anyOf"].as_array().unwrap().len(), 2);
        assert_eq!(first["maxItems"], json!(2));

        let clone = schema.clone();
        let second = normalize_tool_json_schema(&clone);
        assert_eq!(first, second);
        assert_eq!(
            schema_cache_key(&schema).unwrap(),
            schema_cache_key(&clone).unwrap()
        );
    }

    #[test]
    fn compatible_tools_are_returned_by_reference() {
        let tools = vec![ToolDefinition {
            name: "read".into(),
            description: "Read a file".into(),
            parameters: builtin_like_schema(),
        }];
        match sanitize_tools_for_provider(ProviderName::Openai, &tools) {
            Cow::Borrowed(borrowed) => assert_eq!(borrowed, tools.as_slice()),
            Cow::Owned(_) => {
                panic!("already-normalized OpenAI-compatible tools must not be cloned")
            }
        }
        assert!(
            matches!(
                sanitize_tools_for_provider(ProviderName::Fireworks, &tools),
                Cow::Owned(_)
            ),
            "Fireworks still owns a sanitized copy"
        );
    }

    #[test]
    fn json_byte_len_matches_serialized_len() {
        let schema = builtin_like_schema();
        assert_eq!(
            json_byte_len(&schema),
            serde_json::to_string(&schema).unwrap().len()
        );
    }

    #[test]
    fn identity_skip_and_borrow_beat_string_keys_and_clones() {
        let mut identity = builtin_like_schema();
        identity["properties"]["filePath"]["description"] = json!("x".repeat(2048));

        let start = Instant::now();
        for _ in 0..2_000 {
            let _ = serde_json::to_string(&identity).unwrap();
        }
        let string_key_elapsed = start.elapsed();

        let start = Instant::now();
        for _ in 0..2_000 {
            assert!(!schema_needs_normalization(&identity));
        }
        let identity_check_elapsed = start.elapsed();

        let tools: Vec<ToolDefinition> = (0..40)
            .map(|i| ToolDefinition {
                name: format!("tool_{i}"),
                description: "d".repeat(120),
                parameters: identity.clone(),
            })
            .collect();

        let start = Instant::now();
        for _ in 0..500 {
            let borrowed = sanitize_tools_for_provider(ProviderName::Openai, &tools);
            assert!(matches!(borrowed, Cow::Borrowed(_)));
        }
        let borrow_elapsed = start.elapsed();

        let start = Instant::now();
        for _ in 0..500 {
            let _owned: Vec<ToolDefinition> = tools.to_vec();
        }
        let clone_elapsed = start.elapsed();

        eprintln!(
            "schema sanitize: 2000 identity checks {:?}; 2000 string keys {:?}; 500 borrowed catalogs {:?}; 500 cloned catalogs {:?}",
            identity_check_elapsed, string_key_elapsed, borrow_elapsed, clone_elapsed
        );
        assert!(
            identity_check_elapsed < string_key_elapsed,
            "walking compatible schemas ({identity_check_elapsed:?}) should beat serializing them as HashMap keys ({string_key_elapsed:?})"
        );
        assert!(
            borrow_elapsed < clone_elapsed,
            "returning compatible tools by reference ({borrow_elapsed:?}) should beat cloning the catalog ({clone_elapsed:?})"
        );
    }
}
