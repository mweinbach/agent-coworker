//! The Blood port (`blood/chat_completions`) must do the same as this crate with the same input.
//!
//! `fixtures/interop/chat_completions.json` holds inputs and what Rust makes of them, and
//! `blood/chat_completions/src/interop_tests.blood` goes through it. Set
//! `COWORK_WRITE_INTEROP_FIXTURE=1` to write it again.

use std::path::Path;

use cowork_config::ProviderName;
use cowork_inference::{CanonicalMessage, StreamEvent};
use cowork_providers::ToolDefinition;
use cowork_providers::chat_completions::sse_decoder::ChatCompletionsStreamAccumulator;
use cowork_providers::chat_completions::{
    ChatCompletionsPayloadOptions, ProviderQuirks, ThinkTagSplitState,
    build_chat_completions_payload_with_options, flush_think_tag_split_state,
    normalize_null_tool_arguments, sanitize_tools_for_provider, split_think_tagged_text_chunk,
};
use serde_json::{Map, Value, json};

const TIME: &str = "2026-12-01T00:00:00Z";

const PROVIDERS: [ProviderName; 9] = [
    ProviderName::Together,
    ProviderName::Fireworks,
    ProviderName::Firepass,
    ProviderName::Nvidia,
    ProviderName::Minimax,
    ProviderName::Lmstudio,
    ProviderName::OpencodeGo,
    ProviderName::OpencodeZen,
    ProviderName::Baseten,
];

#[test]
fn blood_chat_completions_cases_are_up_to_date() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop/chat_completions.json");
    // One case per line, so a change shows which ones it is about.
    let lists = [
        ("requests", requests()),
        ("tools", tools()),
        ("nullArguments", null_arguments()),
        ("thinkTags", think_tags()),
        ("streams", streams()),
    ]
    .map(|(name, cases)| {
        let lines: Vec<String> = cases
            .as_array()
            .unwrap()
            .iter()
            .map(Value::to_string)
            .collect();
        format!("\"{name}\": [\n{}\n]", lines.join(",\n"))
    });
    let text = format!("{{\n{}\n}}\n", lists.join(",\n"));
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
    }
    // Reading a number back can change its last digit, so both sides are read back.
    let cases: Value = serde_json::from_str(&text).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(
        saved == cases,
        "Rust no longer does what {} says. If that is right, write it again and run the Blood tests.",
        path.display()
    );
}

/// The same numbers on every run, for cases nobody would think of.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 33) as usize) % sides
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.roll(from.len())]
    }
}

fn object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn definitions(v: &Value) -> Vec<ToolDefinition> {
    serde_json::from_value(v.clone()).unwrap()
}

fn request(provider: ProviderName, model: &str, url: &str, rest: &Value) -> Value {
    let quirks = ProviderQuirks::for_provider(provider).unwrap();
    let messages: Vec<CanonicalMessage> =
        serde_json::from_value(rest.get("messages").cloned().unwrap_or(json!([]))).unwrap();
    let tools = definitions(&rest.get("tools").cloned().unwrap_or(json!([])));
    let body = build_chat_completions_payload_with_options(
        &quirks,
        model,
        rest["system"].as_str().unwrap_or_default(),
        &messages,
        &sanitize_tools_for_provider(provider, &tools),
        &object(&rest["options"]),
        ChatCompletionsPayloadOptions::detect(provider, model, url),
    );
    json!({"provider": provider.as_str(), "model": model, "url": url, "input": rest, "body": body})
}

fn message(role: &str, content: Value) -> Value {
    json!({"id": "m", "role": role, "content": content, "createdAt": TIME})
}

/// A conversation with everything in it. Its answers are from `provider`'s `model`.
fn conversation(provider: ProviderName, model: &str) -> Value {
    let field = |name: &str| json!({"extra": {"openaiCompletionsReasoningField": name}});
    let answer = |content: Value, meta: Value| {
        let mut m = message("assistant", content);
        m["provider"] = json!(provider.as_str());
        m["api"] = json!("openai-completions");
        m["model"] = json!(model);
        m["providerMeta"] = meta;
        m
    };
    let picture = json!({"type": "base64", "mime_type": "image/png", "data": "iVBO"});
    json!([
        message(
            "system",
            json!([{"type": "text", "text": "Rule one"}, {"type": "text", "text": "Rule two"}])
        ),
        message(
            "developer",
            json!([{"type": "text", "text": "From the developer"}])
        ),
        message("system", json!([{"type": "text", "text": "  "}])),
        message(
            "user",
            json!([{"type": "text", "text": "Hello"}, {"type": "text", "text": ""}, {"type": "text", "text": "there"}])
        ),
        message(
            "user",
            json!([
                {"type": "text", "text": "Look"}, {"type": "text", "text": ""},
                {"type": "media", "kind": "image", "source": picture},
                {"type": "media", "kind": "image", "source": {"type": "url", "url": "https://a.example/b.png"}},
                {"type": "media", "kind": "image", "source": {"type": "fileRef", "path": "/tmp/c.png"}},
                {"type": "media", "kind": "audio", "source": {"type": "url", "url": "https://a.example/b.mp3"}},
            ])
        ),
        message(
            "user",
            json!([{"type": "media", "kind": "document", "source": {"type": "url", "url": "https://a.example/b.pdf"}}])
        ),
        answer(
            json!([
                {"type": "thinking", "text": " ", "provider_meta": field("reasoning_text")},
                {"type": "thinking", "text": "First", "provider_meta": field("reasoning")},
                {"type": "thinking", "text": "hidden", "redacted": true},
                {"type": "thinking", "text": "Second", "provider_meta": field("reasoning_text")},
                {"type": "text", "text": "I'll "}, {"type": "text", "text": "look."},
                {"type": "toolCall", "id": "call_1|fc_1", "name": "read", "arguments": {"path": "a \"b\" é", "n": 1.5}},
                {"type": "toolCall", "id": "call_2", "name": "read", "arguments": {}},
            ]),
            json!({"extra": {"openaiCompletionsReasoningDetails": [{"type": "reasoning.encrypted", "data": "x"}]}})
        ),
        message(
            "tool",
            json!([
                {"type": "toolResult", "tool_call_id": "call_1|fc_1", "content": [{"type": "text", "text": "one"}, {"type": "text", "text": "two"}]},
                {"type": "toolResult", "tool_call_id": "call_2", "content": [{"type": "media", "kind": "image", "source": picture}]},
            ])
        ),
        message(
            "tool",
            json!([
                {"type": "toolResult", "tool_call_id": "call_3", "content": [
                    {"type": "text", "text": "seen"}, {"type": "media", "kind": "image", "source": {"type": "url", "url": "https://a.example/d.png"}},
                ]},
                {"type": "toolResult", "tool_call_id": "call_4", "content": [{"type": "media", "kind": "image", "source": {"type": "fileRef", "path": "/tmp/c.png"}}]},
            ])
        ),
        answer(
            json!([{"type": "thinking", "text": "Old", "signature": "reasoning_content"}, {"type": "text", "text": "Done"}]),
            json!({})
        ),
        answer(
            json!([{"type": "thinking", "text": "In the text"}, {"type": "toolCall", "id": "call_5", "name": "read", "arguments": {"a": null}}]),
            json!({"extra": {"openaiCompletionsReasoningDetails": []}})
        ),
        answer(json!([]), json!({})),
        message(
            "assistant",
            json!([
                {"type": "thinking", "text": "Someone else's", "provider_meta": field("reasoning_content")}, {"type": "text", "text": "Hi"},
            ])
        ),
        message(
            "tool",
            json!([{"type": "toolResult", "tool_call_id": "call_6", "content": [{"type": "media", "kind": "image", "source": picture}]}])
        ),
    ])
}

fn requests() -> Value {
    let url = |p: ProviderName| {
        ProviderQuirks::for_provider(p)
            .unwrap()
            .default_base_url
            .to_owned()
    };
    let read = json!([{"name": "read", "description": "Reads", "parameters": {"type": "object", "properties": {"path": {"type": "string", "minLength": 1}}}}]);
    let mut out = Vec::new();
    for p in PROVIDERS {
        out.push(request(
            p,
            "some-model",
            &url(p),
            &json!({"system": " Be brief. ", "messages": conversation(p, "some-model"), "tools": read}),
        ));
        for effort in [
            "none",
            " OFF ",
            "minimal",
            "light",
            "low",
            "Medium",
            "high",
            "xhigh",
            "max",
            "",
            "none of these",
        ] {
            out.push(request(
                p,
                "m",
                &url(p),
                &json!({"options": {p.as_str(): {"reasoningEffort": effort}}}),
            ));
        }
        out.push(request(p, "m", &url(p), &json!({"tools": read, "options": {
            p.as_str(): {
                "toolChoice": " required ", "parallelToolCalls": false, "temperature": 0.2, "topP": 0.9, "stop": ["END", "", 3],
                "seed": -4, "responseFormat": {"type": "json_object"}, "promptCacheKey": " key ", "maxTokens": 4096,
            },
            "temperature": 1, "maxTokens": 1,
        }})));
        out.push(request(p, "m", &url(p), &json!({"tools": read, "options": {
            "tool_choice": {"type": "function", "function": {"name": "read"}}, "parallel_tool_calls": true, "temperature": 1,
            "top_p": 1, "stop": "END", "seed": 7, "response_format": {"type": "text"}, "prompt_cache_key": "k", "max_tokens": 100_000,
            "effort": "low",
        }})));
        out.push(request(p, "m", &url(p), &json!({"tools": read, "options": {
            "toolChoice": " ", "parallelToolCalls": "yes", "temperature": "hot", "topP": null, "stop": "", "seed": 1.5,
            "responseFormat": "text", "promptCacheKey": " ", "maxTokens": -1, "maxOutputTokens": 5, "reasoning_effort": 3,
            p.as_str(): "not an object",
        }})));
        out.push(request(
            p,
            "m",
            &url(p),
            &json!({"tools": read, "options": {
                "__coworkToolsDisabled": true, "toolChoice": "auto", "maxOutputTokens": 0,
            }}),
        ));
        for model in [
            "deepseek-v4-flash",
            "deepseek-v4-pro",
            " deepseek-v4.1-flash ",
            "deepseek-ai/deepseek-v4.1-flash",
            "accounts/fireworks/models/kimi-k3",
            "accounts/fireworks/routers/kimi-k3-fast",
        ] {
            out.push(request(p, model, &url(p), &json!({"messages": [message("assistant", json!([{"type": "text", "text": "Hi"}]))]})));
        }
    }
    let hi = json!({"messages": [message("assistant", json!([{"type": "text", "text": "Hi"}]))]});
    out.push(request(
        ProviderName::Together,
        "m",
        "https://API.DeepSeek.com/v1",
        &hi,
    ));
    for (p, model) in [
        (
            ProviderName::Fireworks,
            "accounts/fireworks/models/GPT-OSS-120b",
        ),
        (ProviderName::Firepass, "gpt-oss-20b"),
        (ProviderName::Minimax, " MiniMax-M3.1-Flash-Lightning"),
        (ProviderName::Nvidia, "nvidia/nemotron-3-super-120b-a12b"),
    ] {
        out.push(request(
            p,
            model,
            &url(p),
            &json!({"options": {"effort": "none", "maxTokens": 100_000}}),
        ));
    }
    Value::Array(out)
}

fn tools() -> Value {
    let tool = |name: &str, parameters: Value| json!({"name": name, "description": "d", "parameters": parameters});
    let many = |count: usize, text: usize| -> Value {
        let properties: Map<String, Value> = (0..count)
            .map(|i| {
                (
                    format!("p{i}"),
                    json!({"type": "string", "description": "é".repeat(text)}),
                )
            })
            .collect();
        json!({"type": "object", "properties": properties, "required": ["p0", "p1", "missing", 3]})
    };
    let string = json!({"type": "string", "pattern": "a+", "minLength": 1, "maxLength": 3});
    let odd = json!([
        tool(
            "tuple",
            json!({"$schema": "x", "type": "array", "prefixItems": [string, {"type": "number"}]})
        ),
        tool(
            "same",
            json!({"type": "array", "prefixItems": [{"a": 1, "b": 2}, {"b": 2, "a": 1}], "items": false})
        ),
        tool(
            "open",
            json!({"type": "array", "prefixItems": [string], "items": true})
        ),
        tool(
            "rest",
            json!({"type": "array", "prefixItems": [string], "items": {"type": "array", "items": [string, string]}})
        ),
        tool(
            "max",
            json!({"type": "array", "prefixItems": [string, string], "maxItems": 9})
        ),
        tool("none", json!({"type": "array", "prefixItems": []})),
        tool(
            "old",
            json!({"type": "array", "items": [string, {"type": "null"}], "additionalItems": false})
        ),
        tool(
            "old_open",
            json!({"type": "array", "items": [string, {"type": "null"}], "additionalItems": {"type": "null"}})
        ),
        tool("old_none", json!({"type": "array", "items": []})),
        tool(
            "both",
            json!({"type": "array", "prefixItems": [string], "items": [string]})
        ),
        tool(
            "odd_prefix",
            json!({"type": "array", "prefixItems": 3, "items": [string]})
        ),
        tool("bool", json!({"type": "array", "items": true})),
        tool(
            "names",
            json!({"type": "object", "properties": {"pattern": string, "items": {"oneOf": [string, {"type": "null"}], "anyOf": [{"type": "number"}]}, "oneOf": {"oneOf": "x"}}})
        ),
        tool("not_object", json!(true)),
    ]);
    [
        odd,
        json!([tool("big", many(40, 60)), tool("small", many(2, 1)), tool("huge", many(400, 1)), tool("last", json!({}))]),
        Value::Array((0..12).map(|i| tool(&format!("t{i}"), many(10, 30))).collect()),
        Value::Array((0..180).map(|i| tool(&format!("t{i}"), many(1, 5))).collect()),
    ]
    .iter()
    .map(|tools| {
        let accepted = |p| {
            let kept = sanitize_tools_for_provider(p, &definitions(tools));
            Value::Array(kept.into_iter().map(|t| t.parameters).collect())
        };
        json!({"tools": tools, "together": accepted(ProviderName::Together), "fireworks": accepted(ProviderName::Fireworks)})
    })
    .collect()
}

fn null_arguments() -> Value {
    let schema = json!({
        "properties": {
            "needed": {"type": "string"}, "limit": {"type": "integer"}, "maybe": {"type": ["string", "null"]}, "nothing": {"type": "null"},
            "any": {"anyOf": [{"type": "string"}, {"type": "null"}]}, "one": {"oneOf": [{"type": "string"}]}, "bare": true,
            "inner": {"type": "object", "properties": {"x": {"type": "string"}, "y": {}}, "required": ["y"]},
        },
        "required": ["needed", "extra"],
    });
    let arguments = json!({
        "needed": null, "limit": null, "maybe": null, "nothing": null, "any": null, "one": null, "bare": null, "extra": null, "unknown": null,
        "inner": {"x": null, "y": null, "z": 1}, "list": [null],
    });
    [
        json!({}),
        schema,
        json!(null),
        json!({"properties": {"inner": 3}, "required": "needed"}),
    ]
    .iter()
    .map(|schema| {
        let kept = normalize_null_tool_arguments(&object(&arguments), schema);
        json!({"schema": schema, "arguments": arguments, "kept": kept})
    })
    .collect()
}

fn think_tags() -> Value {
    let parts = [
        "<",
        "<think",
        "<THINK",
        "<think>",
        "</think>",
        "</",
        "think",
        ">",
        " ",
        "\n",
        "a",
        "é",
        "<thinker>",
        "</think",
        "=",
        "\"",
        "'",
        "<think a=\"b>\">",
        "<think about it, a > b",
        "<think x='1' y = \"2\" >",
        "</think \t>",
        "</thinking>",
        "x-1.2:_",
        "<<",
    ];
    let mut cases: Vec<Vec<String>> = vec![
        vec![format!("<think{}", " ".repeat(255)), ">in</think>".into()],
        vec![format!("<think{}", " ".repeat(256)), ">in</think>".into()],
        vec![
            "<think>".into(),
            format!("</think{}", " ".repeat(256)),
            ">out".into(),
        ],
        vec![
            "<think>".into(),
            format!("</think{}", " ".repeat(257)),
            ">out".into(),
        ],
    ];
    let mut dice = Dice(1);
    for _ in 0..200 {
        let count = 1 + dice.roll(9);
        cases.push(
            (0..count)
                .map(|_| (*dice.pick(&parts)).to_owned())
                .collect(),
        );
    }
    cases
        .iter()
        .map(|pieces| {
            let mut state = ThinkTagSplitState::default();
            let mut splits: Vec<_> = pieces
                .iter()
                .map(|piece| split_think_tagged_text_chunk(&mut state, piece))
                .collect();
            splits.push(flush_think_tag_split_state(&mut state));
            let splits: Vec<_> = splits
                .iter()
                .map(|s| json!([s.thinking_text, s.visible_text]))
                .collect();
            json!({"pieces": pieces, "splits": splits})
        })
        .collect()
}

/// Leaves out what the Blood events don't have, and whatever is empty.
fn event_json(event: &StreamEvent) -> Value {
    let mut fields = object(&serde_json::to_value(event).unwrap());
    fields.remove("turn_id");
    fields.retain(|key, v| {
        key == "arguments" || !(v.is_null() || *v == json!(false) || *v == json!([]))
    });
    Value::Object(fields)
}

fn stream(provider: ProviderName, frames: &[String]) -> Value {
    let quirks = ProviderQuirks::for_provider(provider).unwrap();
    let tools = json!([{"name": "read", "description": "", "parameters": {
        "properties": {"path": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["path"],
    }}]);
    let mut acc = ChatCompletionsStreamAccumulator::new(
        provider,
        "m".into(),
        "t1".into(),
        quirks.split_inline_think_tags,
        &definitions(&tools),
    );
    let mut events = Vec::new();
    let mut emit = |e: StreamEvent| events.push(event_json(&e));
    let read = || {
        for frame in frames {
            if acc.push_data_frame(frame, &mut emit)? {
                break;
            }
        }
        acc.finalize(&mut emit)
    };
    let end = match read() {
        Ok(result) => {
            let mut message = serde_json::to_value(&result.assistant).unwrap();
            message["id"] = json!("msg-1");
            message["createdAt"] = json!(TIME);
            json!({"message": message, "usage": result.usage})
        }
        Err(e) => {
            // The parser's own words differ.
            let unreadable = "Failed to decode Chat Completions SSE chunk: ";
            let message = if e.message.starts_with(unreadable) {
                unreadable
            } else {
                &e.message
            };
            json!({"error": message, "code": e.code, "retry": e.is_retryable()})
        }
    };
    json!({"provider": provider.as_str(), "tools": tools, "frames": frames, "events": events, "end": end})
}

fn streams() -> Value {
    let delta = |d: Value| json!({"id": "c1", "choices": [{"index": 0, "delta": d}]});
    let finish = |reason: &str| json!({"choices": [{"delta": {}, "finish_reason": reason}]});
    let call = |fields: Value| delta(json!({"tool_calls": [fields]}));
    let usage = |u: Value| json!({"choices": [], "usage": u});
    let mut cases: Vec<(ProviderName, Vec<Value>)> = Vec::new();
    for reason in [
        "stop",
        "end",
        "eos",
        "length",
        "tool_calls",
        "function_call",
        "content_filter",
        "network_error",
        "rate limit",
        "STOP",
    ] {
        cases.push((
            ProviderName::Together,
            vec![
                delta(json!({"role": "assistant", "content": "Hi"})),
                finish(reason),
            ],
        ));
        cases.push((ProviderName::Together, vec![call(json!({"index": 0, "id": "a", "function": {"name": "read", "arguments": "{\"path\":\"x\"}"}})), finish(reason)]));
        cases.push((ProviderName::Together, vec![call(json!({"index": 0, "id": "a", "function": {"name": "read", "arguments": "{\"path\":\"x"}})), finish(reason)]));
    }
    for error in [
        json!({"message": "Busy", "code": "server_error", "type": "x"}),
        json!({"message": "Busy", "code": " ", "type": "overloaded_error"}),
        json!({"message": "No", "code": 429}),
        json!({"code": "invalid_request"}),
        json!("Rate limit reached"),
        json!({"message": "Late", "code": "timeout"}),
        json!({"message": "Pay", "code": "insufficient_quota"}),
        json!([1]),
    ] {
        cases.push((
            ProviderName::Together,
            vec![delta(json!({"content": "Hi"})), json!({"error": error})],
        ));
    }
    cases.push((
        ProviderName::Together,
        vec![delta(json!({"content": "Hi"}))],
    ));
    cases.push((ProviderName::Together, vec![finish("stop")]));
    cases.push((ProviderName::Together, vec![json!({"error": null, "id": null, "usage": null, "choices": [{"delta": null, "finish_reason": null}]}), finish("stop")]));
    cases.push((
        ProviderName::Together,
        vec![
            call(json!({"function": {"arguments": "{}"}})),
            finish("stop"),
        ],
    ));
    cases.push((ProviderName::Together, vec![call(json!({"index": 0, "function": {"arguments": "{\"a\":"}})), call(json!({"index": 0, "id": "late", "function": {"name": "read", "arguments": "null}"}})), finish("stop")]));
    cases.push((
        ProviderName::Together,
        vec![
            call(json!({"id": "a", "function": {"name": "other", "arguments": " "}})),
            call(json!({"index": 4, "id": "a", "function": {"arguments": "[1]"}})),
            call(json!({"index": 4, "id": "b", "function": {"name": "third"}})),
            finish("stop"),
        ],
    ));
    for u in [
        json!({"prompt_tokens": 120, "completion_tokens": 30, "total_tokens": 150, "prompt_tokens_details": {"cached_tokens": 40, "cache_write_tokens": 10}, "completion_tokens_details": {"reasoning_tokens": 12}}),
        json!({"prompt_tokens": 100, "completion_tokens": 5, "prompt_cache_hit_tokens": 64}),
        json!({"prompt_tokens": 100, "completion_tokens": 5, "cached_tokens": 32, "prompt_tokens_details": {"cached_tokens": null}}),
        json!({"prompt_tokens": 0, "completion_tokens": 0, "prompt_tokens_details": {"cached_tokens": 0}}),
    ] {
        let zero = json!({"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0, "prompt_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 0}, "completion_tokens_details": {"reasoning_tokens": 0}});
        cases.push((
            ProviderName::Together,
            vec![usage(u.clone()), finish("stop")],
        ));
        cases.push((
            ProviderName::Together,
            vec![usage(u.clone()), finish("stop"), usage(zero)],
        ));
        cases.push((
            ProviderName::Together,
            vec![
                usage(json!({"prompt_tokens": 7, "completion_tokens": 9})),
                json!({"choices": [{"delta": {}, "usage": u, "finish_reason": "stop"}]}),
            ],
        ));
    }

    let pieces = [
        delta(json!({"content": "Hello "})),
        delta(json!({"content": "<think>why"})),
        delta(json!({"content": "</think>so <"})),
        delta(json!({"content": ""})),
        delta(json!({"reasoning_content": "Hm. "})),
        delta(json!({"reasoning": "Well. ", "reasoning_content": ""})),
        delta(json!({"reasoning_text": "Ah.", "reasoning": "Oh."})),
        delta(
            json!({"reasoning_content": "Both", "content": "!", "tool_calls": [{"index": 0, "function": {"arguments": " "}}]}),
        ),
        delta(
            json!({"reasoning_details": [{"type": "reasoning.text", "text": "One ", "index": 0}, {"type": "reasoning.text", "text": "two", "index": 0, "signature": "s", "id": null}]}),
        ),
        delta(
            json!({"reasoning_details": [{"type": "reasoning.summary", "summary": "Short"}, {"type": "reasoning.text", "text": "loose"}]}),
        ),
        delta(
            json!({"reasoning_details": [{"type": "reasoning.encrypted", "data": "E", "id": "e1", "index": 1}, "odd", {"type": "reasoning.encrypted", "data": "F"}]}),
        ),
        delta(
            json!({"reasoning": "Same", "reasoning_details": [{"type": "reasoning.text", "text": "Same", "format": "f"}]}),
        ),
        call(
            json!({"index": 0, "id": "a", "type": "function", "function": {"name": "read", "arguments": ""}}),
        ),
        call(json!({"index": 0, "function": {"arguments": "{\"path\":"}})),
        call(json!({"index": 0, "function": {"arguments": "\"x\",\"limit\":null}"}})),
        call(
            json!({"index": 1, "id": "b", "function": {"name": "grep", "arguments": "{\"q\": 1"}}),
        ),
        call(json!({"id": "c", "function": {"name": "read", "arguments": "{}"}})),
        call(json!({"id": "a", "function": {"arguments": "}"}})),
        call(json!({"function": {"name": "loose"}})),
        call(json!({"function": {"arguments": "{\"z\":[1,"}})),
        call(json!({"index": 2, "id": "", "function": {"name": ""}})),
        call(json!({"index": 1})),
        usage(json!({"prompt_tokens": 10, "completion_tokens": 3})),
        json!({"id": "c2", "choices": [{"delta": {"content": "x"}}, {"index": 1, "delta": {"content": "y"}}]}),
    ];
    let mut dice = Dice(2);
    for _ in 0..150 {
        let provider = *dice.pick(&PROVIDERS);
        let count = 1 + dice.roll(12);
        let mut chunks: Vec<Value> = (0..count).map(|_| dice.pick(&pieces).clone()).collect();
        chunks.push(finish(dice.pick(&["stop", "tool_calls", "length"])));
        cases.push((provider, chunks));
    }

    let mut out: Vec<Value> = cases
        .iter()
        .map(|(provider, chunks)| {
            let frames: Vec<String> = chunks.iter().map(Value::to_string).collect();
            stream(*provider, &frames)
        })
        .collect();
    let done = finish("stop").to_string();
    for frames in [
        vec![
            " ".to_owned(),
            done.clone(),
            " [DONE] ".into(),
            "not read".into(),
        ],
        vec![done.clone(), "[DONE".into()],
        vec!["{".into()],
        vec!["3".into()],
    ] {
        out.push(stream(ProviderName::Together, &frames));
    }
    Value::Array(out)
}
