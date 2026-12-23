//! The Blood port (`blood/google_interactions`) must do the same as this file and `google_reasoning.rs` with
//! the same input.
//!
//! `tests/fixtures/interop/google_interactions.json` holds inputs and what Rust makes of them, and
//! `blood/google_interactions/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/google_interactions/src/lib.blood` lists it.

use super::*;
use crate::blood_interop_shared::{Dice, TIME, check_fixture, end_json, event_json, object};
use crate::google_reasoning::{
    GoogleApiThinkingHint, classify_google_thinking_error, default_google_thinking_level,
    extract_google_api_model_thinking, google_thinking_levels_for_model,
};

const BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
const URL: &str = "https://generativelanguage.googleapis.com/v1beta/interactions";

/// A model that takes new rules in the middle of a conversation, and one that doesn't.
const NEW: &str = "gemini-4-neon";
const OLD: &str = "gemini-3.6-flash";

#[test]
fn blood_google_interactions_cases_are_up_to_date() {
    check_fixture(
        "google_interactions",
        &[
            ("requests", requests()),
            ("kept", kept()),
            ("steps", steps()),
            ("streams", streams()),
            ("errors", errors()),
            ("levels", levels()),
            ("listed", listed()),
            ("prompts", prompts()),
            ("replays", replays()),
            ("servers", servers()),
        ],
    );
}

/// `v` with the JSON inside its texts as JSON. The order of its keys isn't always the same, because it depends
/// on what else Cargo builds.
fn opened(v: &Value) -> Value {
    match v {
        Value::Array(items) => items.iter().map(opened).collect(),
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), opened(v))).collect(),
        Value::String(s) => {
            let lines = s.split('\n').map(|line| match serde_json::from_str(line) {
                Ok(Value::Object(o)) => opened(&Value::Object(o)),
                _ => json!(line),
            });
            let lines: Vec<Value> = lines.collect();
            if lines.iter().any(Value::is_object) {
                json!(lines)
            } else {
                v.clone()
            }
        }
        _ => v.clone(),
    }
}

fn message(role: &str, content: Value) -> Value {
    json!({"id": "m", "role": role, "content": content, "createdAt": TIME})
}

fn answer_of(provider: Option<&str>, model: &str, content: Value) -> Value {
    let mut m = message("assistant", content);
    if let Some(name) = provider {
        m["provider"] = json!(name);
        m["model"] = json!(model);
    }
    m
}

fn text(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn said(words: &str) -> Value {
    json!([text(words)])
}

fn user(words: &str) -> Value {
    message("user", said(words))
}

fn answer(words: &str) -> Value {
    answer_of(Some("google"), NEW, said(words))
}

fn with_meta(mut block: Value, meta: Value) -> Value {
    block["provider_meta"] = meta;
    block
}

fn signed(block: Value, signature: &str) -> Value {
    with_meta(block, json!({"googleThoughtSignature": signature}))
}

fn call(id: &str) -> Value {
    json!({"type": "toolCall", "id": id, "name": "read", "arguments": {"path": "a \"b\" é", "n": 1.5}})
}

fn result(id: &str, content: Value) -> Value {
    json!({"type": "toolResult", "tool_call_id": id, "content": content})
}

fn native(name: &str, role: &str, more: Value) -> Value {
    let mut out = json!({"type": "providerNativeTool", "id": "n1", "name": name, "role": role});
    for (key, value) in object(&more) {
        out[key] = value;
    }
    out
}

fn summary(signature: &str) -> Value {
    with_meta(
        json!({"type": "thinking", "text": "", "redacted": true}),
        json!({"extra": {"googleCompactionStep": {"type": "compaction", "signature": signature, "content": "e"}}}),
    )
}

fn media(kind: &str, source: &Value) -> Value {
    json!({"type": "media", "kind": kind, "source": source})
}

fn picture() -> Value {
    json!({"type": "base64", "mime_type": "image/png", "data": "iVBO"})
}

/// Everything that an answer can have.
fn answer_blocks() -> Vec<Value> {
    vec![
        text("Hi"),
        text(" \n"),
        text("a\nb"),
        json!({"type": "thinking", "text": "plain"}),
        json!({"type": "thinking", "text": "own", "signature": "sig"}),
        signed(
            json!({"type": "thinking", "text": "long", "summary": " short ", "signature": "sig"}),
            " gsig ",
        ),
        signed(
            json!({"type": "thinking", "text": " ", "summary": "only that"}),
            " ",
        ),
        json!({"type": "thinking", "text": "hidden", "redacted": true}),
        summary("cs"),
        summary(" "),
        call("c1"),
        call("c2|fc_2"),
        signed(call("c3"), "tsig"),
        native(
            "nativeWebSearch",
            "call",
            json!({"arguments": {"queries": ["x"], "search_type": "web_search"}, "provider_meta": {"googleThoughtSignature": "nsig"}}),
        ),
        native(
            "nativeWebSearch",
            "result",
            json!({"result": [{"title": "T"}], "provider_meta": {"googleThoughtSignature": "nsig"}}),
        ),
        native(
            "nativeUrlContext",
            "result",
            json!({"is_error": true, "result": {"url": "data:image/png;base64,AAAA", "status": "error"}}),
        ),
        native(
            "nativeMcpServerTool",
            "call",
            json!({"arguments": {"name": "t", "server_name": "s", "q": "data:;base64,AA", "deep": ["data:text/plain,x", 1]}}),
        ),
        native(
            "nativeMcpServerTool",
            "call",
            json!({"arguments": {"name": 3}}),
        ),
        native("nativeGoogleMaps", "result", json!({})),
        native(
            "nativeFileSearch",
            "call",
            json!({"arguments": {"name": "stays"}}),
        ),
        native("web_search", "call", json!({"arguments": {"q": 1}})),
        media("image", &picture()),
    ]
}

/// Everything that a result can have. Blood adds a note for a picture on this computer, and Rust doesn't.
fn result_parts() -> Vec<Value> {
    vec![
        text("one"),
        text(" "),
        media("image", &picture()),
        media(
            "audio",
            &json!({"type": "url", "url": "https://a.example/b"}),
        ),
        media(
            "document",
            &json!({"type": "fileRef", "path": "/tmp/c.pdf", "mime_type": "application/pdf"}),
        ),
        media("video", &json!({"type": "fileRef", "path": "/tmp/c"})),
    ]
}

fn user_parts() -> Vec<Value> {
    vec![
        text("Look"),
        text("  "),
        media("image", &picture()),
        media(
            "document",
            &json!({"type": "url", "url": "https://a.example/b", "mime_type": "application/pdf"}),
        ),
        media("image", &json!({"type": "fileRef", "path": "/tmp/c.png"})),
    ]
}

fn some(dice: &mut Dice, from: &[Value], most: usize) -> Value {
    (0..dice.roll(most + 1))
        .map(|_| dice.pick(from).clone())
        .collect()
}

/// A conversation nobody would think of.
fn any_conversation(dice: &mut Dice, model: &str) -> Value {
    let other = "gemini-3-flash-preview";
    let mut out = Vec::new();
    for _ in 0..1 + dice.roll(7) {
        out.push(match dice.roll(6) {
            0 | 1 => message("user", some(dice, &user_parts(), 2)),
            2 => message(
                dice.pick(&["system", "developer"]),
                some(dice, &user_parts()[..3], 2),
            ),
            3 | 4 => {
                let from = [
                    None,
                    Some("google"),
                    Some("google"),
                    Some("Vertex"),
                    Some("google-x"),
                    Some("anthropic"),
                ];
                let provider = *dice.pick(&from);
                let model = if dice.roll(4) == 0 { other } else { model };
                answer_of(provider, model, some(dice, &answer_blocks(), 5))
            }
            _ => {
                let content = some(dice, &result_parts(), 3);
                let mut b = result(dice.pick(&["c1", "c2|fc_2", "gone"]), content);
                b["is_error"] = json!(dice.roll(2) == 0);
                if dice.roll(2) == 0 {
                    b["tool_name"] = json!("read");
                }
                message("tool", json!([b, text("ignored")]))
            }
        });
    }
    Value::Array(out)
}

/// The parts of a request that Rust's functions take, from the form in the fixture.
struct Asked {
    model: String,
    system: String,
    messages: Vec<CanonicalMessage>,
    tools: Vec<ToolDefinition>,
    allowed: Option<Vec<String>>,
    options: Map<String, Value>,
}

impl Asked {
    fn of(model: &str, input: &Value) -> Self {
        let list = |key: &str| input.get(key).cloned().unwrap_or(json!([]));
        Self {
            model: model.into(),
            system: input["system"].as_str().unwrap_or_default().into(),
            messages: serde_json::from_value(list("messages")).unwrap(),
            tools: serde_json::from_value(list("tools")).unwrap(),
            allowed: serde_json::from_value(input.get("allowed").cloned().unwrap_or(Value::Null))
                .unwrap(),
            options: object(&input["options"]),
        }
    }

    fn function_tools(&self) -> Vec<ToolDefinition> {
        if crate::transport::request_disables_all_tools(&self.options) {
            Vec::new()
        } else {
            self.tools.clone()
        }
    }

    fn native_tools(&self) -> Vec<Value> {
        build_google_native_tools(
            &self.model,
            &self.tools,
            self.allowed.as_deref(),
            &self.options,
            crate::transport::request_disables_all_tools(&self.options),
        )
    }

    fn tool_values(&self) -> Vec<Value> {
        self.tools
            .iter()
            .map(|t| serde_json::to_value(t).unwrap())
            .collect()
    }

    fn whole_body(&self, url: &str) -> Value {
        build_google_interactions_payload_with_options(
            Some(BASE),
            &self.model,
            &self.system,
            &self.messages,
            &self.function_tools(),
            &self.native_tools(),
            &self.options,
            None,
            GooglePayloadOptions {
                step_ctx: GoogleStepContext::FullReplay,
                allow_system_input: google_model_supports_system_input(url, &self.model),
                leading_delta: None,
            },
        )
    }

    fn step(
        &self,
        base_url: String,
        stored: Option<ProviderContinuationState>,
    ) -> ProviderStepRequest {
        ProviderStepRequest {
            model_id: self.model.clone(),
            base_url: Some(base_url),
            api_key: Some("k".into()),
            extra_headers: HashMap::new(),
            system_prompt: self.system.clone(),
            messages: self.messages.clone(),
            tools: self.tools.clone(),
            authorized_tool_names: self.allowed.clone(),
            provider_options: self.options.clone(),
            continuation: stored,
            policy: cowork_inference::RequestPolicy {
                timeout_ms: 5_000,
                step_timeout_ms: 10_000,
                max_attempts: 1,
                base_delay_ms: 1,
                max_retry_delay_ms: 1,
            },
            turn_id: "t1".into(),
        }
    }
}

fn request(model: &str, input: Value) -> Value {
    request_at(URL, model, input)
}

fn request_at(url: &str, model: &str, input: Value) -> Value {
    let body = Asked::of(model, &input).whole_body(url);
    json!({"url": url, "model": model, "input": input, "body": opened(&body)})
}

fn tool(name: &str, parameters: Value) -> Value {
    json!({"name": name, "description": format!("{name}s"), "parameters": parameters})
}

fn web_tools() -> Value {
    json!([
        tool("webSearch", json!({"type": "object"})),
        tool("bash", json!({"type": "object"}))
    ])
}

fn schemas() -> Vec<Value> {
    vec![
        json!({"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]}),
        json!({"$schema": "x", "$ref": "#/$defs/a", "$defs": {"a": {"type": "object", "properties": {"b": {"const": 1}}}}}),
        json!({"type": ["string", "null"], "description": "d"}),
        json!({"type": ["string"], "enum": ["a"]}),
        json!({"type": ["string", "number", "boolean", "object", "array", "null"], "title": "any"}),
        json!({"type": ["object", "array", "null"], "properties": {"const": {"type": "string"}}, "required": ["const"], "additionalProperties": false, "items": {"const": 2}, "anyOf": [{"type": "null"}]}),
        json!({"oneOf": [{"type": "string"}, {"const": null}], "anyOf": [{"type": "integer"}]}),
        json!({"type": "object", "properties": {"x": true, "y": false, "type": {"type": "string"}}, "additionalProperties": {"type": ["integer", "null"]}}),
        json!({"type": "object", "additionalProperties": true, "not": false, "patternProperties": {"^a": {"oneOf": [{"const": 1}]}}}),
        json!({"type": "array", "prefixItems": [{"const": "a"}, true], "default": {"const": 1}, "examples": [{"type": ["a"]}]}),
        json!({"allOf": [{"if": {"const": 1}}, {"type": "object"}]}),
        json!({}),
        json!(null),
        json!(true),
    ]
}

fn native_options() -> Vec<Value> {
    vec![
        json!({"nativeUrlContext": false}),
        json!({"nativeUrlContext": "yes"}),
        json!({"nativeWebSearch": false}),
        json!({"nativeWebSearch": false, "nativeUrlContext": true}),
        json!({"nativeWebSearchTypes": ["image", "web", "odd", 3]}),
        json!({"searchTypes": ["imageSearch"], "nativeSearchTypes": []}),
        json!({"nativeImageSearch": "off"}),
        json!({"nativeFileSearch": ["a", " ", "b "]}),
        json!({"nativeFileSearch": {"storeNames": ["a"], "topK": 3, "metadataFilter": " x "}}),
        json!({"native_file_search": {"file_search_store_names": ["a"], "top_k": 0, "metadata_filter": "y"}}),
        json!({"nativeFileSearch": {"storeNames": ["a"], "enabled": false}}),
        json!({"nativeFileSearch": {"storeNames": []}}),
        json!({"nativeGoogleMaps": true}),
        json!({"nativeGoogleMaps": false}),
        json!({"nativeGoogleMaps": {"enableWidget": true, "latitude": 1.5, "longitude": -2}}),
        json!({"native_google_maps": {"enabled": false}}),
        json!({"nativeMcpServers": [{"url": " https://a.example ", "name": "a", "headers": {"X": "1", "Y": "", "Z": 3}}, {"name": "no url"}, 3]}),
        json!({"nativeMcpServer": {"url": "https://a.example", "allowedTools": ["x", " "], "deferLoading": true, "credential": "c"}}),
        json!({"native_mcp_server": {"url": "https://a.example", "allowed_tools": [{"mode": "any", "tools": ["x"]}, {"mode": "odd"}], "defer_loading": "yes"}}),
    ]
}

fn requests() -> Value {
    let mut out = Vec::new();
    let hi = json!([user("Hi")]);
    let words = [
        "none", "minimal", "light", "low", " Medium ", "HIGH", "xhigh", "max", "dynamic", "off", "",
    ];
    for model in [
        NEW,
        OLD,
        "gemini-4-carbon",
        "models/Gemini-3.8-Flash",
        "gemini-3-pro-image",
        "gemini-1.5-pro",
        "gemini-omni-1",
        "gemini-5-new",
        "my-model",
    ] {
        for word in words {
            out.push(request(
                model,
                json!({"options": {"google": {"reasoningEffort": word}}}),
            ));
        }
        for o in [
            json!({}),
            json!({"thinkingConfig": {}}),
            json!({"thinkingConfig": {"includeThoughts": false}}),
            json!({"thinking_config": {"thinking_level": "low", "include_thoughts": true}, "effort": "high"}),
            json!({"google": {"thinkingConfig": {"thinkingLevel": 3}}, "reasoning_effort": "high"}),
            json!({"thinkingConfig": {"thinkingLevel": "none"}, "effort": "high"}),
        ] {
            out.push(request(model, json!({"options": o, "messages": hi})));
        }
    }

    let schema = json!({"type": "object", "properties": {"a": {"type": "string"}}});
    for o in [
        json!({"maxOutputTokens": 7, "max_tokens": 8}),
        json!({"maxTokens": 9, "google": {"maxOutputTokens": 1}}),
        json!({"vertex": {"max_tokens": 5}, "google": {}, "max_tokens": 6}),
        json!({"max_tokens": "many"}),
        json!({"toolChoice": "any"}),
        json!({"google": {"toolChoice": "none"}, "toolChoice": "auto"}),
        json!({"toolChoice": "required"}),
        json!({"contextManagement": {"compaction": " AUTO "}}),
        json!({"google": {"context_management": {"compaction": "off"}}}),
        json!({"context_management": {"compaction": 3}}),
        json!({"google": {"responseFormat": schema}}),
        json!({"google": {"responseFormat": schema, "responseMimeType": " text/x "}}),
        json!({"google": {"responseMimeType": "application/json"}}),
        json!({"google": {"responseMimeType": " "}}),
        json!({"google": {"responseFormat": {"type": "text", "schema": schema}, "responseMimeType": "a/b"}}),
        json!({"google": {"responseFormat": {"type": "image"}, "responseMimeType": "a/b"}}),
        json!({"google": {"responseFormat": {"type": "text", "mime_type": "c/d"}, "responseMimeType": "a/b"}}),
        json!({"google": {"responseFormat": [{"type": "audio"}, {"type": "text"}, {"type": "text"}], "responseMimeType": "a/b"}}),
        json!({"google": {"responseFormat": [{"type": "audio"}]}}),
        json!({"vertex": {"responseFormat": schema}}),
        json!({"google": {"responseFormat": null}}),
        json!({"responseFormat": schema, "responseMimeType": "a/b"}),
        json!({"__coworkToolsDisabled": true, "toolChoice": "any"}),
        json!({"google": "odd", "vertex": [1]}),
    ] {
        for tools in [json!([]), web_tools()] {
            out.push(request(
                NEW,
                json!({"system": " Be brief. ", "options": o, "messages": hi, "tools": tools}),
            ));
        }
    }

    for model in [
        NEW,
        "gemini-3.1-flash-image",
        "models/gemini-nano-banana-2.1",
    ] {
        for o in native_options() {
            for (tools, allowed) in [
                (web_tools(), Value::Null),
                (web_tools(), json!(["bash"])),
                (json!([]), json!(["webFetch"])),
            ] {
                let mut input = json!({"options": {"google": o}, "tools": tools});
                if !allowed.is_null() {
                    input["allowed"] = allowed;
                }
                out.push(request(model, input));
            }
            out.push(request(model, json!({"options": o})));
        }
    }
    for schema in schemas() {
        out.push(request(
            OLD,
            json!({"tools": [tool("t", schema.clone()), tool("u", json!({"type": "object", "properties": {"in": schema}}))]}),
        ));
    }

    let mut dice = Dice(11);
    for _ in 0..120 {
        let model = *dice.pick(&[NEW, NEW, OLD]);
        let url = *dice.pick(&[
            URL,
            URL,
            "https://generativelanguage.googleapis.com/v1alpha/interactions",
        ]);
        let messages = any_conversation(&mut dice, model);
        out.push(request_at(url, model, json!({"messages": messages})));
    }
    // Rules next to everything they can be next to.
    for _ in 0..100 {
        let mut messages = Vec::new();
        for _ in 0..1 + dice.roll(3) {
            for _ in 0..dice.roll(3) {
                messages.push(match dice.roll(5) {
                    0 => message("system", json!([text("One"), text("Two")])),
                    1 => message("system", json!([text("Look"), media("image", &picture())])),
                    2 if dice.roll(3) == 0 => message("tool", json!([result("c1", said("1"))])),
                    _ => message("developer", said("Rule")),
                });
            }
            messages.push(user(dice.pick(&["Hi", "Go", "And?", " "])));
            if dice.roll(5) > 0 {
                messages.push(answer("Yes"));
            }
        }
        out.push(request(NEW, json!({"messages": messages})));
    }
    Value::Array(out)
}

/// What Rust stores after an answer, as in `run_single_tier`. `begin` is what the conversation began with, if
/// the model takes new rules.
fn stored_after(
    asked: &Asked,
    known: usize,
    url: &str,
    begin: Option<&Asked>,
    stripped: bool,
) -> ProviderContinuationState {
    let prefix = &asked.messages[..known];
    let state = begin.map(|b| GoogleSystemInputState {
        context_fingerprint: compute_google_context_fingerprint(
            url,
            &asked.model,
            prefix,
            &asked.native_tools(),
            &asked.options,
        ),
        base_system_instruction: b.system.clone(),
        active_system_prompt: (asked.system != b.system).then(|| asked.system.clone()),
        base_function_tools: b.function_tools(),
        active_function_tools: (!function_tools_equivalent(
            &b.function_tools(),
            &asked.function_tools(),
        ))
        .then(|| asked.function_tools()),
        native_tools_stripped: stripped,
    });
    ProviderContinuationState::Google {
        model: asked.model.clone(),
        interaction_id: "int_1".into(),
        updated_at: TIME.into(),
        request_fingerprint: compute_continuation_fingerprint(&ContinuationFingerprintInput {
            provider: "google",
            model_id: &asked.model,
            system_prompt: &asked.system,
            tools: &asked.tool_values(),
            authorized_tool_names: asked.allowed.as_deref(),
            canonical_prefix: prefix,
            stream_options: &asked.options,
        }),
        system_input_state: state,
    }
}

/// The body with what Google has already left out, or the whole one if that can't be.
fn body_after(asked: &Asked, stored: &ProviderContinuationState) -> Value {
    let step = asked.step(BASE.into(), Some(stored.clone()));
    let allow = google_model_supports_system_input(URL, &asked.model);
    let (tools, native) = (asked.function_tools(), asked.native_tools());
    let Some(plan) = resolve_google_tier1_plan(
        URL,
        &step,
        &asked.tool_values(),
        &tools,
        &native,
        google_tool_choice(&asked.options),
        allow,
    ) else {
        return asked.whole_body(URL);
    };
    build_google_interactions_payload_with_options(
        Some(BASE),
        &asked.model,
        &plan.base_system_instruction,
        &plan.delta_messages,
        &plan.base_function_tools,
        if plan.native_tools_stripped {
            &[]
        } else {
            &native
        },
        &asked.options,
        Some(&plan.previous_interaction_id),
        GooglePayloadOptions {
            step_ctx: plan.step_ctx,
            allow_system_input: allow,
            leading_delta: plan.leading_delta,
        },
    )
}

/// Prompts and tools that a conversation can have one after the other.
fn setups() -> Vec<Value> {
    let read = tool("read", json!({"type": "object"}));
    let mut read_new = read.clone();
    read_new["description"] = json!("Reads better");
    let bash = tool("bash", json!({"type": "object"}));
    let prompt = "# Role\nHelp.\n\n# Style\nBrief.";
    vec![
        json!({"system": prompt, "tools": [read, bash]}),
        json!({"system": prompt, "tools": [bash, read]}),
        json!({"system": format!("{prompt}\n\n# More\nNew."), "tools": [read, bash]}),
        json!({"system": prompt, "tools": [read_new]}),
        json!({"system": "Other", "tools": []}),
        json!({"system": prompt, "tools": [read, bash], "options": {"toolChoice": "none"}}),
        json!({"system": prompt, "tools": [read, bash], "options": {"__coworkToolsDisabled": true}}),
        json!({"system": prompt, "tools": [read, bash], "allowed": ["read"]}),
        json!({"system": prompt, "tools": [read, bash, read]}),
        json!({"system": prompt, "tools": web_tools()}),
        json!({"system": prompt, "tools": web_tools(), "options": {"google": {"nativeWebSearch": false}}}),
        json!({"tools": [bash]}),
    ]
}

fn kept() -> Value {
    let results = message("tool", json!([result("c1", said("1"))]));
    let called = answer_of(Some("google"), NEW, json!([call("c1")]));
    let conversations = [
        json!([user("Hi")]),
        json!([user("Hi"), answer("Yes"), user("And?")]),
        json!([
            user("Hi"),
            answer("Yes"),
            message("system", said("Rule")),
            user("And?")
        ]),
        json!([user("Hi"), called, results]),
        json!([user("Hi"), called, results, user("Stop")]),
        json!([
            user("Hi"),
            answer_of(Some("google"), NEW, json!([text("Yes"), summary("cs")])),
            user("And?")
        ]),
        json!([user("Hi"), answer("Yes")]),
        json!([
            user("Hi"),
            answer("Yes"),
            user(" "),
            message("tool", json!([]))
        ]),
        json!([
            user("Hi"),
            answer("Yes"),
            user("And?"),
            answer("No"),
            user("x")
        ]),
    ];
    let setups = setups();
    let case = |model: &str,
                messages: &Value,
                known: usize,
                begin: &Value,
                before: &Value,
                now: &Value,
                stripped: bool| {
        let with = |setup: &Value| {
            let mut input = setup.clone();
            input["messages"] = messages.clone();
            input
        };
        let begin = (model == NEW).then(|| Asked::of(model, &with(begin)));
        let stored = stored_after(
            &Asked::of(model, &with(before)),
            known,
            URL,
            begin.as_ref(),
            stripped,
        );
        let input = with(now);
        let body = body_after(&Asked::of(model, &input), &stored);
        json!({"url": URL, "model": model, "input": input, "stored": stored, "body": opened(&body)})
    };
    let mut out = Vec::new();
    for messages in &conversations {
        for known in 1..=messages.as_array().unwrap().len() {
            for (begin, before, now) in [(0, 0, 0), (0, 0, 2), (0, 2, 2), (3, 0, 0), (0, 0, 3)] {
                out.push(case(
                    NEW,
                    messages,
                    known,
                    &setups[begin],
                    &setups[before],
                    &setups[now],
                    false,
                ));
            }
            for now in [0, 2] {
                out.push(case(
                    OLD,
                    messages,
                    known,
                    &setups[0],
                    &setups[0],
                    &setups[now],
                    false,
                ));
            }
        }
    }
    for before in &setups {
        for now in &setups {
            out.push(case(
                NEW,
                &conversations[1],
                2,
                &setups[0],
                before,
                now,
                false,
            ));
        }
    }
    let mut dice = Dice(3);
    for _ in 0..90 {
        let messages = if dice.roll(3) == 0 {
            any_conversation(&mut dice, NEW)
        } else {
            dice.pick(&conversations).clone()
        };
        let known = 1 + dice.roll(messages.as_array().unwrap().len());
        let (begin, before) = (dice.pick(&setups), dice.pick(&setups));
        let now = if dice.roll(2) == 0 {
            before
        } else {
            dice.pick(&setups)
        };
        let stripped = dice.roll(4) == 0;
        out.push(case(NEW, &messages, known, begin, before, now, stripped));
    }
    Value::Array(out)
}

/// Whole steps with the real transport and a server that gives `answers`, one after the other.
fn steps() -> Value {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut out = Vec::new();
    let refused = |status: u16, words: &str| json!({"status": status, "message": words});
    let coded = |status: u16, code: &str, words: &str| json!({"status": status, "code": code, "message": words});
    let stream = |events: Vec<Value>| json!({"stream": events});
    let last = json!({"event_type": "interaction.completed", "interaction": {"id": "int_2", "status": "completed"}});
    let start = json!({"event_type": "step.start", "index": 0, "step": {"type": "model_output"}});
    let hi =
        json!({"event_type": "step.delta", "index": 0, "delta": {"type": "text", "text": "Hi"}});
    let stop = json!({"event_type": "step.stop", "index": 0});
    let good = stream(vec![start.clone(), hi.clone(), stop, last]);
    let broken = |code: &str, words: &str| json!({"event_type": "error", "error": {"code": code, "message": words}});

    let forgotten = coded(404, "not_found", "Interaction not found");
    let expired = refused(400, "previous_interaction_id has expired");
    let mismatch = refused(
        400,
        "Tool type of tool_call part x does not match with tool call context",
    );
    let unimplemented = coded(501, "unimplemented", "No");
    let no_rules = refused(400, "Step type system_input is not supported");
    let bad_rules = refused(400, "system_input must come before user_input");
    let active = refused(400, "Tool read is already active");
    let no_search = refused(400, "google_search is not supported for this model");
    let busy = refused(503, "Busy");
    let no_model = coded(404, "model_not_found", "models/x is not found");
    let shown = stream(vec![
        start,
        hi,
        broken("not_found", "Interaction not found"),
    ]);
    let early = stream(vec![broken("not_found", "Interaction not found")]);
    let cut = stream(vec![]);

    let setups = setups();
    let history = json!([
        user("Hi"),
        answer_of(
            Some("google"),
            NEW,
            json!([
                signed(json!({"type": "thinking", "text": "Hm"}), "s"),
                call("c1")
            ])
        ),
        message("tool", json!([result("c1", said("1"))])),
        answer("Yes"),
        message("system", said("Rule")),
        user("And?"),
    ]);
    let plain = json!([user("Hi"), answer("Yes"), user("And?")]);
    let short = json!([user("Hi")]);
    let sequences: Vec<Vec<&Value>> = vec![
        vec![&good],
        vec![&forgotten, &good],
        vec![&expired, &good],
        vec![&early, &good],
        vec![&shown],
        vec![&cut],
        vec![&busy],
        vec![&no_model],
        vec![&mismatch, &good],
        vec![&mismatch, &mismatch, &good],
        vec![&mismatch, &mismatch, &mismatch],
        vec![&unimplemented, &good],
        vec![&unimplemented, &unimplemented, &good],
        vec![&forgotten, &unimplemented, &good],
        vec![&no_rules, &good],
        vec![&no_rules, &no_rules],
        vec![&bad_rules, &good],
        vec![&bad_rules, &unimplemented, &good],
        vec![&forgotten, &bad_rules, &good],
        vec![&forgotten, &no_rules, &unimplemented, &good],
        vec![&active, &good],
        vec![&no_search, &good],
        vec![&no_search, &busy],
    ];
    for (messages, known) in [(&history, 4), (&plain, 2), (&short, 1)] {
        // The model, how the conversation began, and what it has now.
        for (model, begin, before, now) in [
            (NEW, 0, 0, 0),
            (NEW, 0, 0, 2),
            (NEW, 0, 3, 3),
            (NEW, 9, 9, 9),
            (OLD, 0, 0, 0),
        ] {
            for has_stored in [true, false] {
                // Without anything stored it doesn't matter how the conversation began.
                if !has_stored && begin == 0 && now != 2 {
                    continue;
                }
                for answers in &sequences {
                    // Blood doesn't take this for a complaint about Google's own tools.
                    if now == 9 && std::ptr::eq(answers[0], &raw const mismatch) {
                        continue;
                    }
                    let with = |setup: &Value| {
                        let mut input = setup.clone();
                        input["messages"] = messages.clone();
                        input
                    };
                    let start = Asked::of(model, &with(&setups[begin]));
                    let last = Asked::of(model, &with(&setups[before]));
                    let stored = |url: &str| {
                        has_stored.then(|| {
                            stored_after(&last, known, url, (model == NEW).then_some(&start), false)
                        })
                    };
                    let input = with(&setups[now]);
                    let asked = Asked::of(model, &input);
                    let (sent, end) = runtime.block_on(run_step(&asked, &stored, answers));
                    // Every later answer is for nothing.
                    let used: Vec<&Value> = answers.iter().take(sent.len()).copied().collect();
                    out.push(json!({
                        "url": LOCAL, "model": model, "input": input, "stored": stored(LOCAL), "answers": used, "sent": opened(&json!(sent)), "end": end,
                    }));
                }
            }
        }
    }
    let mut seen = HashSet::new();
    out.retain(|c: &Value| seen.insert(c.to_string()));
    Value::Array(out)
}

/// The address in the fixture. The real one has another port each time.
const LOCAL: &str = "http://127.0.0.1/v1beta/interactions";

async fn run_step(
    asked: &Asked,
    stored: &dyn Fn(&str) -> Option<ProviderContinuationState>,
    answers: &[&Value],
) -> (Vec<Value>, Value) {
    use axum::response::IntoResponse;

    let sent = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let left: Vec<Value> = answers.iter().map(|a| (*a).clone()).collect();
    let log = Arc::clone(&sent);
    let app = axum::Router::new().route(
        "/v1beta/interactions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let mut log = log.lock().unwrap();
            let answer = left
                .get(log.len())
                .cloned()
                .unwrap_or(json!({"status": 500, "message": "Nothing left"}));
            log.push(body);
            async move {
                if let Some(events) = answer["stream"].as_array() {
                    let text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
                    return ([("content-type", "text/event-stream")], text).into_response();
                }
                let status =
                    axum::http::StatusCode::from_u16(answer["status"].as_u64().unwrap() as u16);
                let error =
                    json!({"error": {"code": answer["code"], "message": answer["message"]}});
                (status.unwrap(), axum::Json(error)).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1beta", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let transport = GoogleInteractionsTransport {
        client: reqwest::Client::builder().no_proxy().build().unwrap(),
    };
    let request = asked.step(base.clone(), stored(&format!("{base}/interactions")));
    let read = transport
        .stream_step(request, &StepBudget::new(10_000, None), &mut |_| {})
        .await;
    server.abort();
    let end = match read {
        Ok(result) => {
            let mut next = serde_json::to_value(result.continuation).unwrap();
            next["updatedAt"] = json!(TIME);
            // It has the time of the answer in it.
            next["requestFingerprint"] = json!("");
            // And this one the port of the server.
            if let Some(state) = next.get_mut("systemInputState") {
                state["contextFingerprint"] = json!("");
            }
            json!({"next": next})
        }
        Err(e) => json!({"error": e.message}),
    };
    let sent = sent.lock().unwrap().clone();
    (sent, end)
}

fn stream(frames: &[String]) -> Value {
    let mut state = GoogleStreamState::new("t1".into(), "m".into());
    let mut events = Vec::new();
    let mut read = || {
        for frame in frames {
            let trimmed = frame.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                continue;
            }
            let event = serde_json::from_str(trimmed).map_err(|e| {
                ProviderTransportError::protocol(format!(
                    "Malformed Google Interactions SSE event: {e}"
                ))
            })?;
            state.handle_event(event, &mut |e| events.push(event_json(&e)))?;
        }
        Ok(())
    };
    let read = read()
        .and_then(|()| state.finish(String::new()))
        .map(|mut r| {
            // An id we made up is a UUID.
            if r.assistant.id.starts_with("inter_") {
                r.assistant.id = "msg-1".into();
            }
            (r.assistant, r.usage)
        });
    let frames = frames.iter().map(|f| match serde_json::from_str(f) {
        Ok(Value::Object(o)) => Value::Object(o),
        _ => json!(f),
    });
    json!({"frames": frames.collect::<Vec<_>>(), "events": opened(&json!(events)), "end": end_json(read, "Malformed Google Interactions SSE event: ")})
}

/// A step from its start to its end, with what comes in between.
fn step(index: usize, start: &Value, pieces: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    if !start.is_null() {
        out.push(json!({"event_type": "step.start", "index": index, "step": start}));
    }
    for p in pieces {
        out.push(json!({"event_type": "step.delta", "index": index, "delta": p}));
    }
    out.push(json!({"event_type": "step.stop", "index": index}));
    out
}

/// Results of Google's own tools.
fn native_results() -> Vec<(&'static str, Value)> {
    let image = json!({"type": "image", "data": "iVBO", "mime_type": "image/png", "title": "T", "source_url": "https://a.example"});
    let long = json!({"mimeType": "IMAGE/png", "data": "A".repeat(300), "deep": [image]});
    let place = json!({"place_id": "p1", "name": "Cafe", "review_snippets": [{"text": "Good"}]});
    vec![
        (
            "google_search",
            json!([{"title": "A", "url": "https://a.example"}, 3]),
        ),
        (
            "google_search",
            json!({"results": [image, long], "sources": [{"url": "https://a.example"}, "x"]}),
        ),
        (
            "google_search",
            json!({"action": {"sources": [{"url": "https://b.example"}]}}),
        ),
        ("google_search", json!("words")),
        ("google_search", Value::Null),
        (
            "url_context",
            json!([{"url": "https://a.example", "status": "success"}, {"url": "https://b.example", "status": "error"}, {"status": "error"}, {}]),
        ),
        (
            "url_context",
            json!({"url": "https://a.example", "status": "paywall"}),
        ),
        ("url_context", json!([])),
        ("file_search", json!([{"text": "x"}, {"text": "y"}])),
        ("file_search", json!({"results": []})),
        (
            "google_maps",
            json!([{"places": [place, place, {"name": "No id"}], "review_snippets": [{"text": "Nice"}], "widget_context_token": "tok"}]),
        ),
        (
            "google_maps",
            json!([{"name": "Bar", "rating": 4.5}, {"placeId": "p2"}, {"deep": {"widget_context_token": "far"}}]),
        ),
        ("google_maps", json!({"places": [place]})),
        (
            "mcp_server_tool",
            json!({"content": [{"type": "text", "text": " a "}, image, {"type": "text", "text": "b"}]}),
        ),
        ("mcp_server_tool", json!([" x ", {"items": ["y"]}, 3])),
        (
            "mcp_server_tool",
            json!({"image": {"type": "image", "imageUri": "https://a.example/i"}}),
        ),
        ("mcp_server_tool", json!(" ")),
    ]
}

fn streams() -> Value {
    let begin = json!({"event_type": "interaction.created", "interaction": {"id": "int_1", "status": "in_progress"}});
    let usage = json!({"total_input_tokens": 90, "total_output_tokens": 42, "total_thought_tokens": 7, "total_tool_use_tokens": 3, "total_cached_tokens": 10, "total_tokens": 142});
    let done = |status: &str| json!({"event_type": "interaction.completed", "interaction": {"id": "int_1", "status": status, "usage": usage}});
    let end = done("completed");
    let whole =
        |steps: Vec<Value>, last: &Value| [vec![begin.clone()], steps, vec![last.clone()]].concat();
    let output = json!({"type": "model_output"});
    let piece = |words: &str| json!({"type": "text", "text": words});
    let hi = step(0, &output, &[piece("Hi")]);
    let fc = json!({"type": "function_call", "id": "c1", "name": "read", "arguments": {}});
    let more = |words: &str| json!({"type": "arguments_delta", "arguments": words});

    let mut cases: Vec<Vec<Value>> = Vec::new();
    for status in [
        "completed",
        "requires_action",
        "incomplete",
        "budget_exceeded",
        "max_tokens",
        "failed",
        "cancelled",
        "in_progress",
        "",
    ] {
        let last = done(status);
        cases.push(whole(hi.clone(), &last));
        for words in ["", "{\"path\":\"x\"}", "{\"path\":\"x", "[1]", "{}"] {
            cases.push(whole(step(0, &fc, &[more(words)]), &last));
            cases.push(whole(
                [hi.clone(), step(1, &fc, &[more(words)]), step(2, &fc, &[])].concat(),
                &last,
            ));
        }
        cases.push(whole(
            step(0, &json!({"type": "google_search_call", "id": "n1"}), &[]),
            &last,
        ));
    }
    // Broken off.
    cases.push(vec![]);
    cases.push(vec![begin.clone()]);
    cases.push([vec![begin.clone()], hi.clone()].concat());
    cases.push(whole(hi[..2].to_vec(), &end));
    cases.push(whole(hi[..2].to_vec(), &done("incomplete")));
    cases.push(vec![end.clone()]);
    cases.push(vec![json!({"event_type": "interaction.completed"})]);
    for status in ["failed", "cancelled", "in_progress"] {
        let update = json!({"event_type": "interaction.status_update", "interaction_id": "int_9", "status": status});
        cases.push(whole([hi.clone(), vec![update.clone()]].concat(), &end));
        cases.push(vec![update.clone()]);
        cases.push(vec![
            update,
            json!({"event_type": "error", "error": {"code": "internal", "message": "Why"}}),
        ]);
    }
    for error in [
        json!({"code": "gateway_timeout", "message": "Slow"}),
        json!({"code": 14, "message": "Down"}),
        json!({"code": 3, "message": "Bad"}),
        json!({"code": "unavailable"}),
        json!({"message": "Only words"}),
        json!({}),
        Value::Null,
    ] {
        cases.push(
            [
                hi.clone(),
                vec![json!({"event_type": "error", "error": error})],
            ]
            .concat(),
        );
    }
    for usage in [
        json!({"total_input_tokens": 5}),
        json!({"total_output_tokens": 5, "total_cached_tokens": 0, "total_cache_write_tokens": 4}),
        json!({"total_input_tokens": 5, "total_output_tokens": 2, "total_thought_tokens": 0}),
        json!({"total_input_tokens": 5, "total_tokens": 6, "compaction_usage_metadata": {"input_token_count": 100, "output_token_count": 10, "precompaction_token_count": 90, "precompaction_step_count": 3}}),
        json!({"compaction_usage_metadata": {}}),
        json!({}),
    ] {
        cases.push(vec![json!({"event_type": "interaction.completed", "interaction": {"status": "completed", "usage": usage}})]);
    }

    // What comes without a beginning, and what belongs to nothing.
    let note = json!({"type": "url_citation", "url": "https://a.example", "title": "A", "start_index": 0, "end_index": 2});
    let image = json!({"type": "image", "mime_type": "image/png", "data": "iVBO"});
    let call = |more: Value| {
        let mut out =
            json!({"type": "google_search_call", "id": "n1", "arguments": {"queries": ["x"]}});
        for (key, value) in object(&more) {
            out[key] = value;
        }
        out
    };
    let pieces = [
        piece("é"),
        piece(""),
        json!({"type": "text", "text": "a", "annotations": [note]}),
        json!({"type": "text_annotation_delta", "annotations": [note, {"type": "file_citation", "file_name": "f"}]}),
        json!({"type": "thought_summary", "content": {"type": "text", "text": "Hm "}}),
        json!({"type": "thought_summary", "text": "so"}),
        json!({"type": "thought_signature", "signature": "sig"}),
        json!({"type": "compaction_signature", "signature": "cs"}),
        more("{\"a\":"),
        more("1}"),
        json!({"type": "function_call", "id": "c7", "name": "write", "signature": "fs", "arguments": {"b": 2}}),
        json!({"type": "function_call"}),
        call(json!({"search_type": "web_search", "signature": "ns"})),
        call(json!({"id": "n2", "arguments": {"queries": ["y"]}})),
        json!({"type": "google_search_result", "call_id": "n1", "result": [{"title": "T"}], "signature": "rs"}),
        json!({"type": "google_search_result", "call_id": "n2", "is_error": true, "result": "no"}),
        json!({"type": "mcp_server_tool_call", "id": "n3", "name": "t", "server_name": "s", "arguments": {"q": 1}}),
        image.clone(),
        json!({"type": "audio", "uri": "https://a.example/s", "mime_type": "audio/wav"}),
        json!({"type": "image"}),
        json!({"type": "new"}),
    ];
    let starts = [
        output.clone(),
        json!({"type": "model_output", "content": [{"type": "text", "text": "Be", "annotations": [note]}, image]}),
        json!({"type": "thought", "signature": "s0", "summary": [{"type": "text", "text": "A"}, {"type": "text", "text": "B"}]}),
        json!({"type": "thought"}),
        fc.clone(),
        json!({"type": "function_call", "arguments": {"z": 1}, "signature": "f0"}),
        call(json!({})),
        json!({"type": "url_context_call", "id": "u1", "arguments": {"urls": ["https://a.example"]}}),
        json!({"type": "google_search_result", "call_id": "n1", "result": [{"title": "R"}]}),
        json!({"type": "google_search_result", "result": {}}),
        json!({"type": "compaction", "content": "e"}),
        json!({"type": "compaction", "signature": "c0"}),
        json!({"type": "user_input", "content": []}),
        json!({"type": "system_input"}),
        json!({"type": "function_result", "call_id": "x"}),
        json!({"type": "new"}),
    ];
    // Two things that Blood does on purpose otherwise. What comes without a beginning gets one, where Rust only
    // gives an end. And a native call keeps its arguments when the JSON that follows is cut.
    let differs = |start: &Value, p: &Value| match p["type"].as_str().unwrap_or("") {
        "text_annotation_delta" | "thought_signature" => start.is_null() || start["type"] == "new",
        "arguments_delta" => start["type"] != "function_call",
        _ => false,
    };
    for p in &pieces {
        for start in starts.iter().chain([&Value::Null]) {
            if !differs(start, p) {
                cases.push(whole(step(0, start, std::slice::from_ref(p)), &end));
            }
        }
    }
    for kind in ["code_execution_call", "code_execution_result"] {
        cases.push(whole(step(0, &json!({"type": kind}), &[]), &end));
        cases.push(whole(step(0, &Value::Null, &[json!({"type": kind})]), &end));
    }

    // Google's own tools and what came of them.
    let args = json!({"queries": ["x", " ", 3], "urls": ["https://a.example"], "name": "t", "server_name": "s", "search_type": "image_search"});
    for (kind, value) in native_results() {
        for is_error in [false, true] {
            let call = json!({"type": format!("{kind}_call"), "id": "n1", "arguments": args});
            let mut result =
                json!({"type": format!("{kind}_result"), "call_id": "n1", "is_error": is_error});
            if !value.is_null() {
                result["result"] = value.clone();
            }
            cases.push(whole(
                [step(0, &call, &[]), step(1, &result, &[])].concat(),
                &end,
            ));
        }
    }
    // Arguments in pieces. The result comes before the call is over.
    let open = json!({"type": "google_search_call", "id": "n1"});
    let query = more("{\"queries\":[\"late\"]}");
    let found = json!({"type": "google_search_result", "call_id": "n1", "result": []});
    let mut mixed = step(0, &open, std::slice::from_ref(&query));
    let stop = mixed.pop().unwrap();
    mixed.extend(step(1, &found, &[]));
    mixed.push(stop);
    cases.push(whole(mixed, &end));

    // Google's own summary, in its place, elsewhere, and only in the last event.
    let shrunk = json!({"type": "compaction", "signature": "whole", "content": "f"});
    for steps in [
        json!([shrunk]),
        json!([output, shrunk]),
        json!([output, output, shrunk]),
        json!([{"type": "compaction"}]),
    ] {
        for before in [
            vec![],
            hi.clone(),
            step(0, &json!({"type": "compaction", "signature": "cs"}), &[]),
            [
                step(0, &output, &[piece("a")]),
                step(1, &json!({"type": "compaction", "signature": "cs"}), &[]),
            ]
            .concat(),
        ] {
            cases.push(whole(before, &json!({"event_type": "interaction.completed", "interaction": {"id": "int_1", "status": "completed", "steps": steps}})));
        }
    }

    let mut dice = Dice(7);
    for _ in 0..120 {
        let mut all: Vec<Vec<Value>> = (0..1 + dice.roll(4))
            .map(|index| {
                let start = if dice.roll(6) == 0 {
                    Value::Null
                } else {
                    dice.pick(&starts).clone()
                };
                let some: Vec<Value> = (0..dice.roll(5))
                    .map(|_| dice.pick(&pieces).clone())
                    .filter(|p| !differs(&start, p))
                    .collect();
                step(index, &start, &some)
            })
            .collect();
        // Steps may come at the same time, but each in its own order.
        let mut mixed = Vec::new();
        let together = dice.roll(2) == 0;
        while !all.is_empty() {
            let at = if together { dice.roll(all.len()) } else { 0 };
            mixed.push(all[at].remove(0));
            if all[at].is_empty() {
                all.remove(at);
            }
        }
        let last = done(dice.pick(&["completed", "completed", "requires_action", "incomplete"]));
        cases.push(whole(mixed, &last));
    }

    let mut out: Vec<Value> = cases
        .iter()
        .map(|events| stream(&events.iter().map(Value::to_string).collect::<Vec<_>>()))
        .collect();
    for frames in [
        vec![" ".to_owned(), "[DONE]".into(), end.to_string()],
        vec!["{".into()],
        vec!["3".into()],
    ] {
        out.push(stream(&frames));
    }
    Value::Array(out)
}

/// What each error says about the request.
fn errors() -> Value {
    let mut out = Vec::new();
    for words in [
        "Interaction not found",
        "previous_interaction_id is invalid",
        "Previous interaction EXPIRED",
        "interaction id is too long",
        "Model 'x' not found",
        "models/x is not found for API version v1beta",
        "unknown model",
        "Not Implemented",
        "Tool type of tool_call part function_call does not match with tool call context",
        "system_input is not supported",
        "Unknown name \"system_input\"",
        "added_tools has a mistake",
        "Developer role is not enabled for this model",
        "Please use a valid role: user, model. Got developer",
        "developer instruction is long",
        "Tool read is already active",
        "tool x was not declared",
        "x is not currently active",
        "google_search is not supported",
        "url_context failed",
        "Tool is not supported",
        "Unsupported tool: mcp_server and removed_tools",
        "thinking_level is not supported for this model",
        "Thinking level low is not supported",
        "This model does not support thinking.",
        "thinking_level must be one of: LOW, HIGH",
        "Invalid value for thinking_level: xhigh",
        "thinking went wrong",
        "invalid level",
        "",
    ] {
        for status in [None, Some(400), Some(404), Some(422), Some(501), Some(500)] {
            for code in [
                None,
                Some("not_found"),
                Some("model_not_found"),
                Some("invalid_request"),
                Some("invalid_argument"),
                Some("unimplemented"),
            ] {
                let mut e = match status {
                    Some(s) => ProviderTransportError::http(s, words, HashMap::new()),
                    None => ProviderTransportError::protocol(words),
                };
                e.code = code.map(ToOwned::to_owned);
                let level = match classify_google_thinking_error(status, code, words, "") {
                    crate::google_reasoning::GoogleThinkingErrorKind::UnsupportedLevel => "level",
                    crate::google_reasoning::GoogleThinkingErrorKind::ModelUnsupported => "model",
                    crate::google_reasoning::GoogleThinkingErrorKind::Unrelated => "",
                };
                out.push(json!({
                    "message": words, "status": status, "code": code,
                    "forgotten": is_invalid_google_continuation_error(&e),
                    "incompatible": is_google_replay_compatibility_error(&e),
                    "rules": is_google_system_input_unsupported_error(&e),
                    "change": is_google_system_input_request_error(&e, false),
                    "changed": is_google_system_input_request_error(&e, true),
                    // Blood doesn't take this one for a tool of Google's.
                    "native": is_google_native_tool_rejection(&e) && !words.starts_with("Tool type of tool_call"),
                    "level": level,
                }));
            }
        }
    }
    Value::Array(out)
}

fn levels() -> Value {
    let mut models: Vec<String> = Vec::new();
    for name in [
        "gemini-4-neon",
        "gemini-4-hydrogen",
        "gemini-4-carbon",
        "gemini-4-argon",
        "gemini-3.8-flash",
        "gemini-3.7-flash",
        "gemini-3.6-flash",
        "gemini-3.5-flash",
        "gemini-3.5-flash-lite",
        "gemini-3.1-flash-lite",
        "gemini-3-flash-preview",
        "gemini-3.1-pro-preview",
        "gemini-3-pro-preview",
        "gemini-nano-banana-3",
        "gemini-nano-banana-2.1",
        "gemini-3.1-flash-lite-image",
        "gemini-3.1-flash-image",
        "gemini-3-pro-image",
        "gemini-robotics-er-2",
        "gemini-pro-latest",
        "gemini-flash-latest",
        "gemini-flash-lite-latest",
        "gemini-omni",
        "gemini-1.5-flash",
        "gemini-2.0-flash",
        "gemini-2.5-pro",
        "gemini-pro",
        "gemini-pro-vision",
        "gemini-4",
        "gemini-4.5-flash",
        "gemini-5-pro",
        "gemini-9-flash",
        "gemini-9-pro",
        "gemma-4",
        "other",
    ] {
        for end in ["", "-preview", "-001", "-cyber", "-flash-image", "x"] {
            // Rust takes that for a longer name of ER 2.
            if name != "gemini-robotics-er-2" || end != "x" {
                models.push(format!("{name}{end}"));
            }
        }
    }
    models.push(" Models/GEMINI-4-Neon ".into());
    let given = ["minimal", "high"].map(str::to_owned);
    models
        .iter()
        .map(|model| {
            let levels = google_thinking_levels_for_model(Some(BASE), model);
            let usual = (!levels.is_empty()).then(|| default_google_thinking_level(model, &levels));
            json!({"model": model, "levels": levels, "usual": usual, "of": given, "usual_of": default_google_thinking_level(model, &given)})
        })
        .collect()
}

/// What Google's own list of models says about thinking.
fn listed() -> Value {
    [
        json!({"supportedThinkingLevels": ["HIGH", " low ", "THINKING_LEVEL_MINIMAL", "odd", 3]}),
        json!({"thinking_levels": [], "capabilities": {"thinkingLevels": ["medium"]}}),
        json!({"capabilities": {"supported_thinking_levels": ["xhigh", "xhigh"]}, "thinking": false}),
        json!({"thinking": false}),
        json!({"thinking": true, "capabilities": {"thinking": false}}),
        json!({"capabilities": {"thinking": false}}),
        json!({"thinkingLevels": ["odd"], "thinking": "no"}),
        json!({"capabilities": 3}),
        json!([]),
    ]
    .iter()
    .map(|entry| {
        let levels = match extract_google_api_model_thinking(entry) {
            GoogleApiThinkingHint::ExplicitLevels(levels) => json!(levels),
            GoogleApiThinkingHint::NoThinking => json!([]),
            GoogleApiThinkingHint::Unknown { .. } => Value::Null,
        };
        json!({"entry": entry, "levels": levels})
    })
    .collect()
}

/// What a model is told when the prompt changes.
fn prompts() -> Value {
    let case = |old: &str, next: &str| json!({"old": old, "next": next, "change": format_system_prompt_delta(old, next)});
    let whole = [
        "",
        " \n",
        "Be brief.",
        "Be brief.\nAnd kind.",
        "Be brief. And kind.",
        "Be brief.\r\nAnd kind.\r\n",
        "Be brief.\n\n",
        "# A\none",
        "# A\none\n\n# B\ntwo",
        "# B\ntwo\n\n# A\none",
        "Intro\n# A\none",
        "# A\none\n# A\nagain",
        "# A\n```\n# not a heading\n```\none",
        "# A\n~~~\n# B\ntwo",
    ];
    let mut out = Vec::new();
    for old in whole {
        for next in whole {
            out.push(case(old, next));
        }
    }
    let lines = [
        "# A",
        "## B",
        "  ## B  ",
        "    # code",
        "### C",
        "#hash",
        "# ",
        "words",
        "more",
        "",
        "```",
        "````rust",
        "~~~",
        "``` a`b",
        "   ```",
    ];
    let mut dice = Dice(13);
    for _ in 0..120 {
        let old: Vec<&str> = (0..dice.roll(12)).map(|_| *dice.pick(&lines)).collect();
        let mut next = old.clone();
        for _ in 0..1 + dice.roll(3) {
            let at = dice.roll(next.len() + 1);
            if at < next.len() && dice.roll(2) == 0 {
                next.remove(at);
            } else {
                next.insert(at, dice.pick(&lines));
            }
        }
        out.push(case(&old.join("\n"), &next.join("\n")));
    }
    Value::Array(out)
}

/// History from elsewhere, with signatures for Google's older API and as plain text.
fn replays() -> Value {
    let mut dice = Dice(17);
    (0..150)
        .map(|_| {
            let input = json!({"messages": any_conversation(&mut dice, NEW)});
            let messages = Asked::of(NEW, &input).messages;
            let repaired = repair_google_tool_call_signatures(&messages);
            json!({
                "input": input, "repaired": repaired.messages, "count": repaired.repaired_tool_calls,
                "unsigned": repaired.unresolved_tool_calls, "text": opened(&json!(sanitize_google_replay_messages(&messages))),
            })
        })
        .collect()
}

/// The user's MCP servers after a session that only allows `a`, and those without a name.
fn servers() -> Value {
    let (a, b, bare) = (
        json!({"name": " a ", "url": "u"}),
        json!({"name": "b", "url": "u"}),
        json!({"url": "u"}),
    );
    [
        json!({"nativeMcpServers": [a, b, bare, 3], "x": 1}),
        json!({"native_mcp_servers": [b], "nativeMcpServer": b, "native_mcp_server": a}),
        json!({"google": {"nativeMcpServers": [b]}, "vertex": {"nativeMcpServer": bare, "native_mcp_server": 3}}),
        json!({"google": 3}),
        json!({}),
    ]
    .iter()
    .map(|options| {
        let mut left = object(options);
        retain_google_native_mcp_servers(&mut left, |name| name.is_none_or(|n| n == "a"));
        json!({"options": options, "left": left})
    })
    .collect()
}
