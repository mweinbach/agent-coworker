//! The Blood port (`blood/anthropic_messages`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/anthropic_messages.json` holds inputs and what Rust makes of them, and
//! `blood/anthropic_messages/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! Tokens of a Claude subscription aren't in here, because Blood doesn't take them.

#[path = "../../tests/integration/blood_interop/shared.rs"]
mod shared;

use super::*;
use shared::{Dice, TIME, check_fixture, end_json, event_json, object};

#[test]
fn blood_anthropic_messages_cases_are_up_to_date() {
    check_fixture(
        "anthropic_messages",
        &[
            ("endpoints", endpoints()),
            ("headers", headers()),
            ("requests", requests()),
            ("refusals", refusals()),
            ("streams", streams()),
        ],
    );
}

fn endpoints() -> Value {
    [
        None,
        Some(" "),
        Some(" https://a.example/ "),
        Some("https://a.example/v1"),
        Some("https://a.example/v1/"),
        Some("https://a.example/v1/messages//"),
        Some("https://a.example/anthropic/messages"),
        Some("https://a.example/v2"),
    ]
    .iter()
    .map(|own| json!({"own": own, "url": resolve_anthropic_endpoint(*own)}))
    .collect()
}

fn headers() -> Value {
    [
        (json!([]), json!({})),
        (json!(["a-1", "b-2"]), json!({"X-Other": "yes"})),
        (
            json!(["a-1"]),
            json!({"Anthropic-Beta": " c-3, A-1,, d-4 ,c-3", "anthropic-version": "2024-01-01", "X-Api-Key": "own"}),
        ),
        (json!([]), json!({"anthropic-beta": " , "})),
    ]
    .iter()
    .map(|(betas, extra)| {
        let made = build_anthropic_headers(
            "key",
            false,
            &serde_json::from_value::<Vec<String>>(betas.clone()).unwrap(),
            &serde_json::from_value(extra.clone()).unwrap(),
        )
        .unwrap();
        // `model_http` adds these two for every provider.
        let made: Map<String, Value> = made
            .iter()
            .filter(|(name, _)| **name != CONTENT_TYPE && **name != ACCEPT)
            .map(|(name, value)| (name.to_string(), json!(value.to_str().unwrap())))
            .collect();
        json!({"betas": betas, "extra": extra, "headers": made})
    })
    .collect()
}

fn request(model: &str, input: Value) -> Value {
    let messages: Vec<CanonicalMessage> =
        serde_json::from_value(input.get("messages").cloned().unwrap_or(json!([]))).unwrap();
    let tools: Vec<ToolDefinition> =
        serde_json::from_value(input.get("tools").cloned().unwrap_or(json!([]))).unwrap();
    let (body, betas, effort) = build_anthropic_messages_payload(
        model,
        input["system"].as_str().unwrap_or_default(),
        &messages,
        &tools,
        &object(&input["options"]),
        false,
    );
    json!({"model": model, "input": input, "body": body, "betas": betas, "effort": effort})
}

fn message(role: &str, content: Value) -> Value {
    json!({"id": "m", "role": role, "content": content, "createdAt": TIME})
}

fn answer(provider: &str, content: Value) -> Value {
    let mut m = message("assistant", content);
    m["provider"] = json!(provider);
    m
}

fn said(text: &str) -> Value {
    json!([{"type": "text", "text": text}])
}

fn call(id: &str) -> Value {
    json!({"type": "toolCall", "id": id, "name": "read", "arguments": {"path": "a \"b\" é", "n": 1.5}})
}

fn result(id: &str, content: Value) -> Value {
    json!({"type": "toolResult", "tool_call_id": id, "content": content})
}

/// Thinking of every kind, with and without marks of where it came from.
fn thoughts() -> Value {
    json!([
        {"type": "thinking", "text": "plain"},
        {"type": "thinking", "text": " "},
        {"type": "thinking", "text": "signed", "signature": " sig "},
        {"type": "thinking", "text": "", "signature": "alone"},
        {"type": "thinking", "text": "meta", "signature": "no", "provider_meta": {"anthropicThinkingSignature": "yes"}},
        {"type": "thinking", "text": "blank", "provider_meta": {"anthropicThinkingSignature": " "}},
        {"type": "thinking", "text": "", "redacted": true, "signature": "hidden"},
        {"type": "thinking", "text": "seen", "redacted": true},
        {"type": "thinking", "text": "", "provider_meta": {"anthropicRedactedThinking": "data"}},
    ])
}

fn conversations() -> Vec<Value> {
    let picture = json!({"type": "base64", "mime_type": "image/png", "data": "iVBO"});
    let pdf = json!({"type": "base64", "mime_type": "application/pdf", "data": "JVBE"});
    let url = |mime: Value| json!({"type": "url", "url": "https://a.example/b", "mime_type": mime});
    let media =
        |kind: &str, source: &Value| json!({"type": "media", "kind": kind, "source": source});
    let everything = json!([
        {"type": "text", "text": "Look"}, {"type": "text", "text": " \n"},
        media("image", &picture), media("document", &pdf), media("audio", &picture),
        media("image", &url(Value::Null)), media("image", &url(json!("image/webp"))), media("document", &url(Value::Null)),
        media("document", &url(json!("Application/PDF"))), media("document", &url(json!("text/plain"))), media("video", &url(Value::Null)),
        media("image", &json!({"type": "fileRef", "path": "/tmp/c.png"})),
    ]);
    let code_caller =
        json!({"extra": {"anthropicCaller": {"type": "code_execution_20260120", "tool_id": "s1"}}});
    let mut from_code = result("c1", everything.clone());
    from_code["provider_meta"] = code_caller.clone();
    let mut direct = result("c2", everything.clone());
    direct["provider_meta"] = json!({"extra": {"anthropicCaller": {"type": "direct"}}});
    let mut failed = result("c3", said("no"));
    failed["is_error"] = json!(true);
    let mut called_by_code = call("c1");
    called_by_code["provider_meta"] = code_caller;
    let mut called_by_nobody = call("c2");
    called_by_nobody["provider_meta"] = json!({"extra": {"anthropicCaller": null}});
    let native = json!({"type": "providerNativeTool", "id": "s1", "name": "web_search", "role": "call", "provider_meta": {"extra": {"anthropicRawBlock": {"type": "server_tool_use", "id": "s1"}}}});
    let bare =
        json!({"type": "providerNativeTool", "id": "s1", "name": "web_search", "role": "call"});
    let user = |text: &str| message("user", said(text));
    let mut out = vec![
        json!([
            message("system", said("Rule")),
            message("developer", said("Rule")),
            user("Hi")
        ]),
        json!([message("user", everything)]),
        json!([message("user", json!([])), user(" ")]),
        json!([user("One"), user("Two")]),
        // The user stopped it, or wrote before the results were there.
        json!([
            user("Go"),
            answer("anthropic", json!([call("a"), call("b")])),
            user("Stop")
        ]),
        json!([
            user("Go"),
            answer("anthropic", json!([call("a"), call("b")])),
            message("tool", json!([result("b", said("done"))])),
            user("And?")
        ]),
        json!([user("Go"), answer("anthropic", json!([call("a")]))]),
        json!([
            user("Go"),
            answer("anthropic", json!([call("a")])),
            answer("anthropic", said("Done"))
        ]),
        json!([
            user("Go"),
            answer(
                "anthropic",
                json!([called_by_code, called_by_nobody, call("c3"), native, bare])
            ),
            message(
                "tool",
                json!([from_code, direct, {"type": "text", "text": "ignored"}])
            ),
            message("tool", json!([failed, result("nobody", json!([]))])),
            message("tool", json!([])),
        ]),
        json!([message(
            "tool",
            json!([result("first", said(" ")), result("second", said("x"))])
        )]),
        // Ids of other providers.
        json!([
            user("Go"),
            answer(
                "openai",
                json!([
                    call("call_1|fc_2"),
                    call("call 1"),
                    call("é"),
                    call(&"x".repeat(70)),
                    called_by_code,
                    native
                ])
            ),
            message(
                "tool",
                json!([
                    result("call_1|fc_2", said("1")),
                    result("call 1", said("2")),
                    result("é", said("3")),
                    result(&"x".repeat(70), said("4"))
                ])
            ),
        ]),
        json!([
            message("assistant", said("First")),
            message("assistant", json!([{"type": "text", "text": " "}])),
            user("x")
        ]),
        json!([message("assistant", json!([called_by_code, native]))]),
    ];
    for m in [
        message("assistant", thoughts()),
        answer("anthropic", thoughts()),
        answer("openai", thoughts()),
    ] {
        out.push(json!([user("Think"), m]));
    }
    out
}

fn requests() -> Value {
    let mut out = Vec::new();
    let models = [
        "claude-haiku-4-5",
        "claude-opus-4-5-20251101",
        "claude-sonnet-4-6",
        " claude-opus-4-7 ",
        "claude-opus-5-5",
        "claude-mythos-preview",
        "claude-opus-9",
        "Claude-Opus-9.1",
        "anthropic/claude-opus-4.7",
        "claude-3-5-sonnet-20241022",
        "claude-3-haiku-20240307",
        "claude-next",
        "claude-opus-4-6@20260101",
        "claude-opus-4:7",
        "claude-opus-4[7]",
        "some-model",
    ];
    let options = [
        json!({}),
        json!({"thinking": {"type": "adaptive"}}),
        json!({"thinking": {"type": "enabled", "budgetTokens": 5000}}),
        json!({"thinking": {"type": "enabled", "budget_tokens": 500}, "effort": "high", "interleavedThinking": false}),
        json!({"thinking": {"type": "enabled", "budgetTokens": 0}, "effort": "max"}),
        json!({"thinking": {"type": "disabled"}, "effort": "high", "temperature": 0.5}),
        json!({"thinking": {"type": "enabled"}, "effort": "none"}),
        json!({"thinking": "yes", "reasoningEffort": " XHIGH "}),
        json!({"effort": "medium", "maxTokens": 1000}),
        json!({"effort": "low", "max_tokens": 3000}),
        json!({"effort": "high", "maxOutputTokens": 20_000}),
        json!({"temperature": 1, "topP": 0.9, "topK": 40}),
    ];
    for model in models {
        for o in &options {
            out.push(request(model, json!({"options": {"anthropic": o}})));
        }
    }
    for effort in [
        "minimal", "light", "low", "medium", "high", "xhigh", "max", "off", "", "odd",
    ] {
        for model in ["claude-haiku-4-5", "claude-sonnet-4-6", "claude-opus-5"] {
            out.push(request(
                model,
                json!({"options": {"reasoning_effort": effort}}),
            ));
        }
    }

    let schema =
        json!({"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]});
    for o in [
        json!({"temperature": 1, "anthropic": {"temperature": 0.2, "top_p": 1, "top_k": 3}, "topP": 0.5}),
        json!({"temperature": "hot", "top_p": null, "top_k": -1, "maxTokens": null, "max_tokens": 5}),
        json!({"stopSequences": ["END", "", 3], "serviceTier": " auto "}),
        json!({"stop_sequences": [""], "service_tier": " "}),
        json!({"anthropic": {"stopSequences": "END"}, "stop_sequences": ["never"]}),
        json!({"cacheRetention": "none"}),
        json!({"cache_retention": "long"}),
        json!({"cacheRetention": 3, "cache_retention": "none"}),
        json!({"responseFormat": schema, "effort": "high"}),
        json!({"responseFormat": {"type": "json_schema", "schema": schema, "name": "x"}}),
        json!({"response_format": {"type": "json_schema", "json_schema": {"name": "x", "schema": schema}}}),
        json!({"response_format": {"type": "json_schema", "schema": 3}}),
        json!({"responseFormat": {}}),
        json!({"responseFormat": null}),
        json!({"responseFormat": "json"}),
        json!({"anthropic": "not an object", "topK": 7}),
        json!({"disableParallelToolUse": true}),
        json!({"container": "c1"}),
    ] {
        out.push(request(
            "claude-sonnet-4-5",
            json!({
                "system": " Be brief. ", "options": o, "messages": [message("user", said("Hi"))],
                "tools": [{"name": "read", "description": "Reads", "parameters": schema}],
            }),
        ));
    }
    out.push(request("claude-sonnet-4-6", json!({"system": " \n"})));

    for messages in conversations() {
        out.push(request("claude-sonnet-4-6", json!({"messages": messages})));
        out.push(request(
            "claude-sonnet-4-6",
            json!({"messages": messages, "options": {"cacheRetention": "none"}}),
        ));
    }

    let tool = |name: &str, parameters: Value| json!({"name": name, "description": "d", "parameters": parameters});
    out.push(request("claude-sonnet-4-6", json!({"tools": [
        tool("refs", json!({"$defs": {"x": {"oneOf": [{"type": "string"}]}}, "properties": {"x": {"$ref": "#/$defs/x"}}, "additionalProperties": false})),
        tool("choices", json!({"type": "string", "oneOf": [1], "anyOf": [2], "allOf": [3], "properties": {"oneOf": {"type": "null"}}})),
        tool("no_properties", json!({"type": "object", "properties": []})),
        tool("nothing", Value::Null),
    ]})));

    let tools = json!([
        tool("bash", schema.clone()),
        tool("askUserQuestion", schema.clone()),
        tool("refs", json!({"properties": {"x": [{"$ref": "#"}]}})),
        tool("search", schema),
    ]);
    let all = ["bash", "askUserQuestion", "refs", "search"];
    for (search, code, deferred, programmatic) in [
        (json!("anthropicBm25"), Value::Null, &all[3..], &all[..0]),
        (json!("anthropicRegex"), Value::Null, &all[..], &all[..]),
        (
            json!("anthropicBm25"),
            json!("anthropicCodeExecution20260120"),
            &all[2..],
            &all[..],
        ),
        (
            json!("anthropicBm25"),
            json!("anthropicCodeExecution20260120"),
            &all[..],
            &all[..],
        ),
        (
            Value::Null,
            json!("anthropicCodeExecution20260120"),
            &all[..],
            &all[..1],
        ),
        (
            json!("openAiResponses"),
            json!("codexCodeMode"),
            &all[..1],
            &all[..],
        ),
        (json!("unknown"), Value::Null, &all[..], &all[..]),
    ] {
        let mut plan =
            json!({"deferredToolNames": deferred, "programmaticToolNames": programmatic});
        if !search.is_null() {
            plan["toolSearch"] = search;
        }
        if !code.is_null() {
            plan["programmaticToolCalling"] = code;
        }
        for more in [
            json!({}),
            json!({"toolSearchVariant": "REGEX", "container": " own ", "disableParallelToolUse": true}),
            json!({"__coworkToolsDisabled": true}),
        ] {
            let mut options = object(&more);
            options.insert("__coworkNativeToolCalling".into(), plan.clone());
            let with_container = |c: Value| {
                let mut m = answer("anthropic", said("Hi"));
                m["providerMeta"] = json!({"extra": {"anthropicContainer": c}});
                m
            };
            for history in [
                json!([]),
                json!([
                    with_container(json!("old")),
                    with_container(json!({"id": " new ", "expires_at": "2999-01-01T00:00:00Z"})),
                    answer("anthropic", said("x")),
                    message("user", said("x"))
                ]),
                json!([
                    with_container(json!({"id": "live"})),
                    with_container(json!({"id": "gone", "expires_at": "2020-01-01T00:00:00Z"}))
                ]),
                json!([
                    with_container(json!({"id": "live", "expires_at": "soon"})),
                    with_container(json!({"id": " "})),
                    with_container(json!(3))
                ]),
            ] {
                out.push(request(
                    "claude-sonnet-4-6",
                    json!({"tools": tools, "options": options, "messages": history}),
                ));
            }
        }
    }
    Value::Array(out)
}

/// Whether the server's own tools are what it refused.
fn refusals() -> Value {
    let plans = [
        json!({"toolSearch": "anthropicBm25", "programmaticToolCalling": "anthropicCodeExecution20260120"}),
        json!({"toolSearch": "anthropicBm25"}),
        json!({}),
    ];
    let messages = [
        "tools.4.code_execution_20260120: unsupported tool type",
        "tools.0.tool_search_tool_bm25_20251119: unknown",
        "Defer_Loading: Extra inputs are not permitted",
        "container: Extra inputs are not permitted",
        "tools.0.type: Input is invalid",
        "tools[0] is not supported",
        "tools.0 is too long",
        "invalid model",
    ];
    let mut out = Vec::new();
    for plan in &plans {
        for text in messages {
            for status in [Some(400), Some(404), Some(422), Some(401), Some(500), None] {
                let e = match status {
                    Some(s) => ProviderTransportError::http(s, text, HashMap::new()),
                    None => ProviderTransportError::protocol(text),
                };
                let (search, code) = classify_rejected_anthropic_native_tool_error(
                    &e,
                    &serde_json::from_value(plan.clone()).unwrap(),
                );
                out.push(json!({"plan": plan, "message": text, "status": status, "search": search, "code": code}));
            }
        }
    }
    Value::Array(out)
}

fn stream(frames: &[String]) -> Value {
    let mut state = AnthropicStreamState::new("t1".into(), "m".into(), false, None);
    let mut events = Vec::new();
    let mut read = || {
        for frame in frames {
            let trimmed = frame.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                continue;
            }
            let ev = serde_json::from_str(trimmed).map_err(|e| {
                ProviderTransportError::protocol(format!("Malformed Anthropic SSE event: {e}"))
            })?;
            state.handle_event(ev, &mut |e| events.push(event_json(&e)))?;
        }
        Ok(())
    };
    let read = read()
        .and_then(|()| state.finish(Some("high".into())))
        .map(|mut r| {
            // An id we made up is a UUID.
            if r.assistant.id.len() == 40 {
                r.assistant.id = "msg-1".into();
            }
            (r.assistant, r.usage)
        });
    json!({"frames": frames, "events": events, "end": end_json(read, "Malformed Anthropic SSE event: ")})
}

/// The pieces of a block: its start, what follows, and its end.
fn block(index: usize, start: &Value, deltas: &[Value]) -> Vec<Value> {
    let mut out =
        vec![json!({"type": "content_block_start", "index": index, "content_block": start})];
    for d in deltas {
        out.push(json!({"type": "content_block_delta", "index": index, "delta": d}));
    }
    out.push(json!({"type": "content_block_stop", "index": index}));
    out
}

fn streams() -> Value {
    let begin = json!({"type": "message_start", "message": {"id": "msg_a", "usage": {"input_tokens": 90, "cache_read_input_tokens": 10, "output_tokens": 1}}});
    let stop = |reason: &str| json!({"type": "message_delta", "delta": {"stop_reason": reason}, "usage": {"output_tokens": 42}});
    let end = json!({"type": "message_stop"});
    let text = json!({"type": "text", "text": ""});
    let hi = json!({"type": "text_delta", "text": "Hi"});
    let tool = json!({"type": "tool_use", "id": "toolu_1", "name": "read", "input": {}});
    let json_piece = |s: &str| json!({"type": "input_json_delta", "partial_json": s});
    let whole = |blocks: Vec<Value>, reason: &str| {
        [vec![begin.clone()], blocks, vec![stop(reason), end.clone()]].concat()
    };

    let mut cases: Vec<Vec<Value>> = Vec::new();
    for reason in [
        "end_turn",
        "stop_sequence",
        "tool_use",
        "max_tokens",
        "model_context_window_exceeded",
        "pause_turn",
        "refusal",
        "sensitive",
        "something_new",
    ] {
        cases.push(whole(block(0, &text, std::slice::from_ref(&hi)), reason));
        for arguments in [
            "",
            " ",
            "{\"path\":\"x\"}",
            "{\"path\":\"x",
            "{\"path\": x}",
            "[1]",
        ] {
            cases.push(whole(block(0, &tool, &[json_piece(arguments)]), reason));
        }
    }
    cases.push(vec![
        json!({"type": "message_delta", "delta": {"stop_reason": "refusal", "stop_details": {"explanation": "I won't."}}}),
        end.clone(),
    ]);
    cases.push(vec![
        json!({"type": "message_delta", "delta": {"stop_reason": "refusal", "stop_details": {"explanation": ""}}}),
        end.clone(),
    ]);
    // Broken off.
    cases.push(vec![]);
    cases.push(vec![begin.clone()]);
    cases.push(
        [
            vec![begin.clone()],
            block(0, &text, std::slice::from_ref(&hi)),
        ]
        .concat(),
    );
    let unfinished = block(0, &text, std::slice::from_ref(&hi))[..2].to_vec();
    cases.push(whole(unfinished, "end_turn"));
    cases.push(vec![end.clone()]);
    // The end of a call after the reason, and no reason at all.
    let doubtful = block(0, &tool, &[json_piece("{\"path\":\"x")]);
    for reason in ["tool_use", "max_tokens", "refusal"] {
        cases.push(
            [
                doubtful[..2].to_vec(),
                vec![stop(reason), doubtful[2].clone(), end.clone()],
            ]
            .concat(),
        );
    }
    cases.push([doubtful, vec![end.clone()]].concat());
    // Several at once, the later one first.
    cases.push(whole(
        vec![
            json!({"type": "content_block_start", "index": 1, "content_block": tool}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_0", "name": "grep"}}),
            json!({"type": "content_block_delta", "index": 1, "delta": json_piece("{\"b\":")}),
            json!({"type": "content_block_delta", "index": 0, "delta": json_piece("{\"a\":")}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "content_block_stop", "index": 0}),
        ],
        "tool_use",
    ));
    for error in [
        json!({"type": "overloaded_error", "message": "Overloaded"}),
        json!({"type": "invalid_request_error", "message": "No"}),
        json!({"type": "rate_limit_error"}),
        json!({"message": "Something"}),
        json!({}),
    ] {
        cases.push(
            [
                vec![begin.clone()],
                block(0, &text, std::slice::from_ref(&hi)),
                vec![json!({"type": "error", "error": error})],
            ]
            .concat(),
        );
    }
    cases.push(vec![json!({"type": "error"})]);
    for usage in [
        json!({"input_tokens": 5, "cache_creation_input_tokens": 7, "cache_read_input_tokens": 0}),
        json!({"input_tokens": 5, "output_tokens_details": {"thinking_tokens": 3}}),
        json!({"output_tokens_details": {"thinking_tokens": 0}}),
        json!({}),
    ] {
        cases.push(vec![
            json!({"type": "message_start", "message": {"usage": usage, "container": {"id": "c1"}}}),
            json!({"type": "ping"}),
            json!({"type": "later"}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "container": {"id": "c2"}}, "usage": {"output_tokens": 9, "cache_read_input_tokens": 4}}),
            end.clone(),
        ]);
    }
    cases.push(vec![
        json!({"type": "message_start", "message": {"id": "msg_b", "container": null}}),
        json!({"type": "message_delta", "container": "c3", "delta": {"stop_reason": null}}),
        end.clone(),
    ]);

    // Results of Anthropic's own tools.
    let server_call = |id: &str, name: &str| json!({"type": "server_tool_use", "id": id, "name": name, "input": {}, "extra": 1});
    for (kind, content) in [
        (
            "tool_search_tool_result",
            json!({"type": "tool_search_tool_search_result", "tool_references": [{"tool_name": "a"}, {"tool_name": "b"}, {"x": 1}]}),
        ),
        (
            "tool_search_tool_result",
            json!({"type": "tool_search_tool_search_result", "tool_references": []}),
        ),
        (
            "tool_search_tool_result",
            json!({"type": "tool_search_tool_result_error", "error_code": "too_many_requests"}),
        ),
        (
            "web_search_tool_result",
            json!({"type": "web_search_tool_result_error"}),
        ),
        (
            "web_search_tool_result",
            json!([{"title": "A", "type": "web_search_result", "url": "https://a.example"}]),
        ),
        (
            "web_fetch_tool_result",
            json!({"type": "web_fetch_result", "url": "https://a.example"}),
        ),
        (
            "code_execution_tool_result",
            json!({"type": "code_execution_result", "return_code": 0, "stdout": "42\n", "stderr": ""}),
        ),
        (
            "bash_code_execution_tool_result",
            json!({"type": "bash_code_execution_result", "return_code": 1, "stdout": "a", "stderr": "b"}),
        ),
        (
            "code_execution_tool_result",
            json!({"type": "encrypted_code_execution_result", "return_code": 2}),
        ),
        (
            "text_editor_code_execution_tool_result",
            json!({"type": "text_editor_code_execution_view_result"}),
        ),
        ("web_search_tool_result", Value::Null),
        ("new_tool_result", json!({})),
    ] {
        let result = json!({"type": kind, "tool_use_id": "s1", "content": content});
        cases.push(whole(block(0, &result, &[]), "end_turn"));
        cases.push(whole(
            [
                block(
                    0,
                    &server_call("s1", "own_name"),
                    &[json_piece("{\"q\":\"x\"}")],
                ),
                block(1, &result, &[]),
            ]
            .concat(),
            "end_turn",
        ));
    }

    // Blocks one after the other, chosen by chance.
    let kinds = [
        (
            text.clone(),
            vec![
                hi.clone(),
                json!({"type": "text_delta", "text": ""}),
                json!({"type": "citations_delta", "citation": {"type": "web_search_result_location", "url": "https://a.example", "title": "A", "cited_text": "c"}}),
                json!({"type": "citations_delta", "citation": {"type": "char_location"}}),
                json!({"type": "thinking_delta", "thinking": "stray"}),
            ],
        ),
        (json!({"type": "text", "text": "Begun"}), vec![hi]),
        (
            json!({"type": "thinking", "thinking": "", "signature": ""}),
            vec![
                json!({"type": "thinking_delta", "thinking": "Hm. "}),
                json!({"type": "signature_delta", "signature": "s"}),
                json!({"type": "text_delta", "text": "stray"}),
            ],
        ),
        (
            json!({"type": "thinking", "thinking": "Begun", "signature": "a"}),
            vec![json!({"type": "signature_delta", "signature": "b"})],
        ),
        (json!({"type": "redacted_thinking", "data": "xyz"}), vec![]),
        (
            json!({"type": "tool_use", "id": "toolu_2", "name": "read", "input": {"path": "given"}, "caller": {"type": "direct"}}),
            vec![json_piece(""), json_piece("{\"a\":"), json_piece("1}")],
        ),
        (tool, vec![json_piece("{\"a\":[1,"), json_piece("2]}")]),
        (json!({"type": "tool_use"}), vec![]),
        (
            server_call("s2", "web_search"),
            vec![json_piece("{\"q\":"), json_piece("\"é\"}"), json_piece("")],
        ),
        (json!({"type": "server_tool_use"}), vec![json_piece("{")]),
        (json!({"type": "something_new"}), vec![json_piece("{}")]),
    ];
    let mut dice = Dice(3);
    for _ in 0..150 {
        let mut blocks = Vec::new();
        for index in 0..1 + dice.roll(5) {
            let (start, deltas) = dice.pick(&kinds);
            let some: Vec<Value> = (0..dice.roll(4))
                .filter(|_| !deltas.is_empty())
                .map(|_| dice.pick(deltas).clone())
                .collect();
            blocks.extend(block(index, start, &some));
        }
        cases.push(whole(
            blocks,
            dice.pick(&["end_turn", "tool_use", "max_tokens", "pause_turn"]),
        ));
    }

    let mut out: Vec<Value> = cases
        .iter()
        .map(|events| stream(&events.iter().map(Value::to_string).collect::<Vec<_>>()))
        .collect();
    for frames in [
        vec![" ".to_owned(), "[DONE]".into(), end.to_string()],
        vec!["{".into()],
        vec!["3".into()],
        vec!["{\"index\": 0}".into()],
    ] {
        out.push(stream(&frames));
    }
    Value::Array(out)
}
