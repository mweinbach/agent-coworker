//! The Blood port (`blood/inference`) must do the same as this crate with the same input.
//!
//! `fixtures/interop/cases.json` holds inputs and what Rust makes of them, and `prices.json` next to it
//! (kept by a test in `src/pricing.rs`) every built-in price.
//! `blood/inference/src/interop_tests.blood` goes through both. Set `COWORK_WRITE_INTEROP_FIXTURE=1`
//! to write them again.

use std::collections::HashMap;
use std::path::Path;

use cowork_config::ProviderName;
use cowork_inference::*;
use serde_json::{Map, Value, json};

const TIME: &str = "2026-12-01T00:00:00Z";
const OWN_PRICES: &str = "COWORK_MODEL_PRICING_OVERRIDES";

#[test]
fn blood_cases_are_up_to_date() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop/cases.json");
    let cases = json!({
        "toolIds": tool_ids(),
        "partialJson": partial_json(),
        "storedMessages": stored_messages(),
        "citations": citations(),
        "prices": prices(),
        "costs": costs(),
        "trackers": trackers(),
        "continuations": continuations(),
        "fingerprints": fingerprints(),
        "turns": turns(),
        "callErrors": call_errors(),
        "policies": policies(),
        "retryDelays": retry_delays(),
    });
    let text = serde_json::to_string_pretty(&cases).unwrap() + "\n";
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

fn object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// `v` with every time and random id replaced.
fn steady(mut v: Value) -> Value {
    match &mut v {
        Value::Array(items) => {
            for item in items {
                *item = steady(item.take());
            }
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                if matches!(key.as_str(), "timestamp" | "createdAt" | "updatedAt") {
                    *value = json!(TIME);
                } else if key == "id" && value.as_str().is_some_and(|s| s.starts_with("error:t1:"))
                {
                    *value = json!("error:t1:new");
                } else {
                    *value = steady(value.take());
                }
            }
        }
        _ => {}
    }
    v
}

fn tool_ids() -> Value {
    let long = format!("call_{}", "a".repeat(80));
    [
        "call_1",
        "call_1|fc_1",
        "call_1|",
        "call_1|item_9",
        "",
        "|",
        "|fc_1",
        "...|fc_1",
        "___|___",
        "a|b|c",
        "call:foo/bar",
        "call.1|fc.1",
        "naïve|fc_é",
        "call_1|x__",
        "call_1|f",
        &long,
        &format!("{long}|fc_{long}"),
        &format!("{}|{}", "b".repeat(64), "_".repeat(70)),
    ]
    .iter()
    .map(|id| {
        let (call, item) = split_openai_tool_call_id(id);
        json!({
            "id": id,
            "call": call,
            "item": item,
            "openai": sanitize_openai_composite_tool_id(id),
            "short": sanitize_tool_call_id_segment(id, id, "tool", None, 40),
            "prefixed": sanitize_tool_call_id_segment(id, id, "x", Some("toolu_"), 64),
        })
    })
    .collect()
}

fn partial_json() -> Value {
    [
        r#"{"a":1"#,
        r#"{"command": "cargo te"#,
        r#"{"a":"x\"#,
        r#"{"a":"x\u00"#,
        r#"{"a":"\ud83e"#,
        r#"{"a":"\ud83e\udd80"#,
        r#"{"a":[1,2,"#,
        r#"{"a":[1,{"b":tr"#,
        r#"{"a":nul"#,
        r#"{"a":-"#,
        r#"{"a":1."#,
        r#"{"a":1e"#,
        r#"{"a":1.50,"b""#,
        r#"{"a":1,"b":"#,
        r#"{"a":"line\nbreak","b":{}}"#,
        "",
        " ",
        "[1,2",
        "\"text",
        "tru",
        "{",
        "}",
        "{\"a\":\"raw\nline",
        r#"{"a":1} trailing"#,
        r#"{"a":1,"a":2"#,
        r#"{a:1"#,
        r#"{"a" 1"#,
        r#"{"é":"ü"#,
        r#"{"a":12345678901234567890"#,
        r#"{"a":1.0,"b":1e3"#,
        r#"{"a":01"#,
        r#"{"a":"\q"#,
    ]
    .iter()
    .map(|text| {
        json!({
            "text": text,
            "value": parse_partial_json(text),
            "object": parse_partial_json_object(text),
        })
    })
    .collect()
}

fn canonical_messages() -> Vec<Value> {
    vec![
        json!({"id": "m1", "role": "user", "content": [{"type": "text", "text": "Hi é 🦀 \u{7f} \u{1} </a>"}], "createdAt": TIME}),
        json!({
            "id": "m2", "role": "assistant", "phase": "commentary", "provider": "openai", "api": "openai-responses", "model": "gpt-5.4",
            "stopReason": "toolUse", "createdAt": TIME,
            "providerMeta": {"openaiResponseId": "resp_1", "extra": {"b": 1.0, "a": [1, 2.5, null]}},
            "content": [
                {"type": "text", "text": "Looking", "phase": "commentary"},
                {"type": "thinking", "text": "Hm", "summary": "s", "redacted": false, "signature": "sig",
                 "provider_meta": {"openaiReasoningItem": {"type": "reasoning", "id": "rs_1"}}},
                {"type": "text", "text": "Found", "phase": "final_answer", "citations": [{"url": "https://a.example", "title": "A", "startIndex": 0, "endIndex": 5}]},
                {"type": "toolCall", "id": "call_1|fc_1", "name": "bash", "arguments": {"command": "ls", "n": 1.0}},
                {"type": "providerNativeTool", "id": "ws_1", "name": "web_search", "role": "result", "result": {"ok": true}},
            ],
        }),
        json!({"id": "m3", "role": "tool", "createdAt": TIME, "content": [
            {"type": "toolResult", "tool_call_id": "call_1|fc_1", "tool_name": "bash", "content": [{"type": "text", "text": "out"},
                {"type": "media", "kind": "image", "source": {"type": "base64", "mime_type": "image/png", "data": "AA=="}}], "is_error": true},
        ]}),
        json!({"id": "m4", "role": "assistant", "content": [{"type": "text", "text": "only talk", "phase": "commentary"}], "createdAt": TIME}),
        json!({"id": "m5", "role": "assistant", "content": [
            {"type": "media", "kind": "document", "source": {"type": "fileRef", "path": "/tmp/a.pdf"}},
            {"type": "media", "kind": "audio", "source": {"type": "url", "url": "https://a.example/b.mp3", "mime_type": "audio/mpeg"}},
        ], "createdAt": TIME}),
    ]
}

fn stored_messages() -> Value {
    let mut raw = canonical_messages();
    raw.extend([
        json!({"role": "user", "content": "plain text"}),
        json!({"role": "user", "content": "timed", "timestamp": 1_790_000_000_000_u64}),
        json!({"role": "system", "content": [{"type": "text", "text": "Be kind"}]}),
        json!({"role": "developer", "content": "dev"}),
        json!({"role": "user", "content": [{"type": "text", "text": "see"}, {"type": "image", "image": "data:image/png;base64,AAAA"},
            {"type": "input_image", "image_url": "https://a.example/c.png"}, {"type": "odd", "x": 1}]}),
        json!({"role": "user", "content": [{"type": "file", "data": "AAAA", "mimeType": "application/pdf"}]}),
        json!({"role": "user", "content": [{"type": "odd"}]}),
        json!({"role": "user", "content": ""}),
        json!({"role": "assistant", "content": "answer"}),
        json!({"role": "assistant", "content": [
            {"type": "reasoning", "text": "think"},
            {"type": "text", "text": "Now", "providerOptions": {"openai": {"phase": "final_answer"}}},
            {"type": "tool-call", "toolCallId": "c1", "toolName": "read", "input": {"path": "a"}},
            {"type": "tool-call", "toolCallId": "c2", "toolName": "read", "args": {"path": "b"}},
        ]}),
        json!({"role": "assistant", "provider": "openai", "model": "gpt-5.4", "stopReason": "toolUse", "content": [
            {"type": "thinking", "thinking": "deep", "thinkingSignature": "sig"},
            {"type": "toolCall", "id": "call_9|fc_9", "name": "bash", "arguments": {"command": "pwd"}},
        ], "timestamp": 1_790_000_000_123_u64}),
        json!({"role": "tool", "content": [{"type": "tool-result", "toolCallId": "c1", "toolName": "read", "output": {"type": "text", "value": "body"}}]}),
        json!({"role": "tool", "content": [{"type": "tool-result", "toolCallId": "c1", "toolName": "read", "output": {"type": "json", "value": {"b": 1.0, "a": 2}}}]}),
        json!({"role": "tool", "content": [{"type": "tool-result", "toolCallId": "c1", "toolName": "read", "output": {"type": "error-text", "value": "no"}}]}),
        json!({"role": "tool", "content": [{"type": "tool-result", "toolCallId": "c1", "output": {"type": "content", "value": [
            {"type": "text", "text": "t"}, {"type": "image", "data": "AA==", "mimeType": "image/png"}]}}]}),
        json!({"role": "tool", "content": [{"type": "tool-result", "toolCallId": "c1", "output": {"z": 1, "a": "x"}}]}),
        json!({"role": "tool", "content": [{"type": "mystery"}]}),
        json!({"role": "tool", "toolCallId": "c3", "toolName": "bash", "content": "done"}),
        json!({"role": "toolResult", "toolCallId": "c4", "toolName": "bash", "content": [{"type": "text", "text": "ok"}], "isError": true}),
        json!({"role": "narrator", "content": "?"}),
        json!({"content": "no role"}),
        json!("text"),
        json!(null),
    ]);
    raw.iter()
        .enumerate()
        .map(|(index, raw)| {
            let message = migrate_stored_message(raw, index, Some(TIME));
            json!({
                "raw": raw,
                "message": message,
                "undated": migrate_stored_message(raw, index, None).is_some(),
                "replayed": message.as_ref().and_then(filter_persisted_assistant_history),
            })
        })
        .collect()
}

fn citations() -> Value {
    [
        json!({"sources": [{"url": " https://a.example ", "title": " A "}, {"uri": "https://b.example", "snippet": "b"}, {"url": "https://a.example", "title": "A"}]}),
        json!({"type": "out", "exec": {"results": [{"url": "https://c.example", "startIndex": 1, "endIndex": 9}]}}),
        json!([{"type": "url_citation", "url": "https://d.example", "start_index": 0, "end_index": 3, "cited_text": "d", "more": {"url": "https://e.example"}}]),
        json!({"url": "", "x": {"url": 5}}),
        json!("https://f.example"),
    ]
    .iter()
    .map(|v| json!({"value": v, "citations": extract_nested_citations(v)}))
    .collect()
}

fn prices() -> Value {
    let own = json!({
        "openai:gpt-5.4": {"inputPerMillion": 1, "outputPerMillion": 2},
        "openai:house-": {"inputPerMillion": 0.5, "outputPerMillion": 2.5, "cachedInputPerMillion": 0.05, "cacheWriteInputPerMillion": 0,
            "longContextThresholdTokens": 1000, "longContextInputPerMillion": 5, "longContextOutputPerMillion": 6, "longContextCachedInputPerMillion": 0.5},
        "openai:house-big": {"inputPerMillion": 9, "outputPerMillion": 9},
        "openai:": {"inputPerMillion": 9, "outputPerMillion": 9},
        "anthropic:claude-x": {"inputPerMillion": -1, "outputPerMillion": 2},
        "anthropic:claude-y": {"inputPerMillion": 1, "outputPerMillion": "2"},
        "anthropic:claude-z": {"inputPerMillion": 1, "outputPerMillion": 2, "cachedInputPerMillion": null},
        "bedrock:mine": {"inputPerMillion": 1, "outputPerMillion": 2},
        "opencode-go:mine": {"inputPerMillion": 1, "outputPerMillion": 2},
        "OpenAI:upper": {"inputPerMillion": 1, "outputPerMillion": 2},
        "nobody:mine": {"inputPerMillion": 1, "outputPerMillion": 2},
    })
    .to_string();
    let engine = PricingEngine::from_env(&HashMap::from([(OWN_PRICES.to_owned(), own.clone())]));
    let models: Value = [
        ("openai", "gpt-5.4"),
        ("openai", "gpt-5.4-mini"),
        ("openai", "gpt-5.4-mini-2026"),
        ("openai", "gpt-5.5-2026"),
        ("openai", "house-1"),
        ("openai", "house-big-1"),
        ("openai", "none"),
        ("openai", ""),
        ("anthropic", "claude-x"),
        ("anthropic", "claude-y"),
        ("anthropic", "claude-z"),
        ("anthropic", "claude-opus-4-8-20270101"),
        ("anthropic", "claude-3-5-haiku-20241022"),
        ("bedrock", "mine"),
        ("bedrock", "amazon.nova-lite-v1:0"),
        ("opencode-go", "mine"),
        ("opencode-go", "glm-5"),
        ("codex-cli", "gpt-5.4-x"),
        ("claude-sdk", "claude-opus-4-8[1m]"),
        ("google", "gemini-2.5-pro"),
        ("google", "gemini-3.1-pro-preview"),
        ("firepass", "accounts/fireworks/routers/kimi-k2p6-turbo-x"),
        ("lmstudio", "any"),
        ("nvidia", "any"),
    ]
    .iter()
    .map(|(provider, model)| {
        let price = engine.resolve(ProviderName::parse(provider).unwrap(), model);
        json!({"provider": provider, "model": model, "price": price})
    })
    .collect();
    json!({"own": own, "models": models})
}

fn costs() -> Value {
    let long = json!({"inputPerMillion": 2.5, "outputPerMillion": 15.0, "cachedInputPerMillion": 0.25, "longContextThresholdTokens": 1000,
        "longContextInputPerMillion": 5.0, "longContextOutputPerMillion": 22.5, "longContextCachedInputPerMillion": 0.5});
    let plain = json!({"inputPerMillion": 3.0, "outputPerMillion": 15.0});
    let bare_long = json!({"inputPerMillion": 3.0, "outputPerMillion": 15.0, "cachedInputPerMillion": 0.3, "cacheWriteInputPerMillion": 3.75,
        "longContextThresholdTokens": 10, "longContextInputPerMillion": 6.0});
    let breakdowns: Value = [
        (&long, [1000, 10, 0, 0]), (&long, [1001, 10, 500, 100]), (&plain, [100, 7, 30, 20]), (&plain, [100, 0, 300, 20]),
        (&plain, [100, 0, 90, 20]), (&bare_long, [11, 3, 5, 5]), (&bare_long, [0, 0, 0, 0]),
    ]
    .iter()
    .map(|(price, tokens)| {
        let pricing: ModelPricing = serde_json::from_value((*price).clone()).unwrap();
        let b = calculate_token_cost_breakdown(tokens[0], tokens[1], &pricing, tokens[2], tokens[3]);
        json!({"price": price, "tokens": tokens,
            "parts": [b.input_cost_usd, b.cached_input_cost_usd, b.cache_write_input_cost_usd, b.output_cost_usd]})
    })
    .collect();
    let texts: Value = [
        0.0, 0.00004, 0.00005, 0.00015, 0.0042, 0.0099999, 0.01, 0.125, 0.135, 1.005, 1.25, 2.675,
        12.345, 1234.5,
    ]
    .iter()
    .map(|usd| json!({"usd": usd, "text": format_cost(*usd)}))
    .collect();
    json!({"breakdowns": breakdowns, "texts": texts})
}

fn usage(v: &Value) -> TurnUsage {
    serde_json::from_value(v.clone()).unwrap()
}

/// Goes through `ops` and keeps the snapshot after each.
fn track(start: &Value, ops: &[Value]) -> Value {
    let engine = PricingEngine::from_env(&HashMap::new());
    let limit = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64);
    let mut tracker = match start.get("stored") {
        Some(stored) => {
            SessionCostTracker::from_snapshot(serde_json::from_value(stored.clone()).unwrap())
        }
        None => SessionCostTracker::new(
            "s1",
            Some(BudgetThresholds {
                warn_at_usd: limit(start, "warnAtUsd"),
                stop_at_usd: limit(start, "stopAtUsd"),
            }),
        ),
    };
    let alerts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let heard = alerts.clone();
    tracker.add_listener(move |event| match event {
        CostTrackerEvent::BudgetWarning { current_cost_usd, threshold_usd, message } => {
            heard.lock().unwrap().push(json!({"stops": false, "cost": current_cost_usd, "limit": threshold_usd, "message": message}));
        }
        CostTrackerEvent::BudgetExceeded { current_cost_usd, threshold_usd, message } => {
            heard.lock().unwrap().push(json!({"stops": true, "cost": current_cost_usd, "limit": threshold_usd, "message": message}));
        }
        _ => {}
    });
    let before = steady(json!(tracker.get_snapshot()));
    let after: Value = ops
        .iter()
        .map(|op| {
            let mut error = None;
            if let Some(cost) = op.get("other") {
                error = tracker
                    .record_unattributed_cost(cost.as_f64().unwrap())
                    .err();
            } else if let Some(change) = op.get("budget") {
                let field = |key: &str| change.get(key).map(Value::as_f64);
                error = tracker
                    .update_budget(BudgetThresholdUpdate {
                        warn_at_usd: field("warnAtUsd"),
                        stop_at_usd: field("stopAtUsd"),
                    })
                    .err();
            } else {
                let split: Vec<ModelTurnUsage> = op["byModel"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|m| ModelTurnUsage {
                        model: m["model"].as_str().unwrap().to_owned(),
                        usage: usage(&m["usage"]),
                    })
                    .collect();
                tracker.record_turn_by_model_with_engine(
                    op["turn"].as_str().unwrap(),
                    ProviderName::parse(op["provider"].as_str().unwrap()).unwrap(),
                    op["model"].as_str().unwrap(),
                    usage(&op["usage"]),
                    &split,
                    &engine,
                );
            }
            json!({
                "op": op,
                "error": error.map(|e| e.to_string()),
                "alerts": std::mem::take(&mut *alerts.lock().unwrap()),
                "usage": steady(json!(tracker.get_snapshot())),
            })
        })
        .collect();
    json!({"start": start, "before": before, "after": after})
}

fn trackers() -> Value {
    let tokens = |prompt: u64, completion: u64| json!({"promptTokens": prompt, "completionTokens": completion, "totalTokens": prompt + completion});
    let cached = json!({"promptTokens": 1000, "completionTokens": 100, "totalTokens": 1100, "cachedPromptTokens": 800,
        "cacheWritePromptTokens": 100, "reasoningOutputTokens": 40});
    let said = |usd: f64| json!({"promptTokens": 10, "completionTokens": 1, "totalTokens": 11, "estimatedCostUsd": usd});
    let step = |turn: &str, provider: &str, model: &str, usage: &Value| json!({"turn": turn, "provider": provider, "model": model, "usage": usage});
    let split = |parts: Value| json!({"turn": "a1", "provider": "claude-sdk", "model": "claude-opus-4-8", "usage": tokens(3000, 300), "byModel": parts});
    let steps = track(
        &json!({"warnAtUsd": 0.01, "stopAtUsd": 0.05}),
        &[
            step("t1", "openai", "gpt-5.4", &cached),
            step("t1", "openai", "gpt-5.4", &tokens(2000, 10)),
            step("t1", "openai", "gpt-5.5", &tokens(300_000, 10)),
            step("t2", "openai", "gpt-5.4", &cached),
            json!({"other": 0.25}),
            json!({"other": 0.0}),
            json!({"other": -1.0}),
            json!({"budget": {"stopAtUsd": 100.0}}),
            json!({"budget": {"warnAtUsd": 200.0}}),
            json!({"budget": {"warnAtUsd": null}}),
            json!({"budget": {"warnAtUsd": -1.0}}),
            json!({"budget": {"stopAtUsd": -1.0}}),
            json!({"budget": {"warnAtUsd": 1.0, "stopAtUsd": 1.0}}),
        ],
    );
    let unknown = track(
        &json!({}),
        &[
            step("t1", "lmstudio", "local", &said(0.5)),
            step("t1", "openai", "gpt-5.4", &tokens(10, 1)),
            step("t2", "lmstudio", "local", &tokens(10, 1)),
            json!({"other": 1.0}),
            step("t3", "openai", "gpt-5.4", &tokens(10, 1)),
        ],
    );
    let negative = track(&json!({}), &[step("t1", "lmstudio", "local", &said(-0.5))]);
    let shares = track(
        &json!({}),
        &[
            split(
                json!([{"model": "claude-opus-4-8", "usage": tokens(1000, 100)}, {"model": "claude-haiku-4-5", "usage": tokens(2000, 200)}]),
            ),
            split(
                json!([{"model": "claude-haiku-4-5", "usage": tokens(1500, 150)}, {"model": "claude-haiku-4-5", "usage": tokens(1500, 150)}]),
            ),
            split(
                json!([{"model": "mystery", "usage": tokens(1000, 100)}, {"model": "claude-haiku-4-5", "usage": tokens(2000, 200)}]),
            ),
            split(json!([{"model": "claude-haiku-4-5", "usage": tokens(1, 1)}])),
            split(json!([{"model": "mystery", "usage": tokens(3000, 300)}])),
            split(json!([])),
        ],
    );
    let last = steps["after"].as_array().unwrap()[3]["usage"].clone();
    let mut old = last.clone();
    for key in [
        "totalCachedPromptTokens",
        "totalCacheWritePromptTokens",
        "totalReasoningOutputTokens",
        "costBreakdown",
    ] {
        old.as_object_mut().unwrap().remove(key);
    }
    let more = [
        step("t2", "openai", "gpt-5.4", &cached),
        step("t3", "openai", "gpt-5.4", &tokens(5, 5)),
    ];
    let lost = unknown["after"].as_array().unwrap()[4]["usage"].clone();
    json!([
        steps,
        unknown,
        negative,
        shares,
        track(&json!({"stored": last}), &more),
        track(&json!({"stored": old}), &more),
        track(&json!({"stored": lost}), &more),
    ])
}

fn continuations() -> Value {
    [
        json!({"provider": "openai", "model": "gpt-5.4", "responseId": "resp_1", "updatedAt": TIME, "requestFingerprint": "f"}),
        json!({"provider": "google", "model": "gemini-3.5-flash", "interactionId": "i1", "updatedAt": TIME, "requestFingerprint": "f"}),
        json!({"provider": "google", "model": "gemini-3.5-flash", "interactionId": "i1", "updatedAt": TIME, "requestFingerprint": "f", "systemInputState": {
            "contextFingerprint": "c", "baseSystemInstruction": "Be kind", "activeSystemPrompt": "Be brief",
            "baseFunctionTools": [{"name": "read", "description": "Reads", "parameters": {"type": "object"}}], "activeFunctionTools": [], "nativeToolsStripped": true}}),
        json!({"provider": "codex-cli", "model": "gpt-5.5", "threadId": "th1", "updatedAt": TIME}),
        json!({"provider": "codex-cli", "model": "gpt-5.5", "threadId": "th1", "updatedAt": TIME, "requestFingerprint": ""}),
        json!({"provider": "claude-sdk", "model": "claude-opus-4-8", "sessionId": "s1", "updatedAt": TIME, "requestFingerprint": "f",
            "modelUsageTotals": {"claude-haiku-4-5": {"inputTokens": 1, "outputTokens": 2, "cacheReadInputTokens": 3, "cacheCreationInputTokens": 4}, "b": {}}}),
        json!({"provider": "antigravity-acp", "model": "gemini", "sessionId": "s1", "updatedAt": TIME, "requestFingerprint": "f", "sessionCostUsd": 1.0}),
        json!({"provider": "nobody", "model": "m", "updatedAt": TIME}),
        json!({"provider": "openai", "model": "gpt-5.4"}),
    ]
    .iter()
    .map(|stored| {
        let state: Option<ProviderContinuationState> = serde_json::from_value(stored.clone()).ok();
        let usable = |provider: &str, model: &str, fingerprint: &str| {
            validate_continuation_state(state.as_ref(), provider, model, fingerprint).is_some()
        };
        let (provider, model) = (stored["provider"].as_str().unwrap(), stored["model"].as_str().unwrap());
        json!({
            "stored": stored,
            "written": state,
            "usable": [usable(provider, model, "f"), usable(provider, model, ""), usable(provider, "other", "f"), usable("anthropic", model, "f")],
        })
    })
    .collect()
}

fn fingerprints() -> Value {
    let tools = json!([{"name": "bash", "parameters": {"type": "object", "properties": {"b": {"minimum": 1.0}, "a": {"maximum": 1e21, "default": -0.5}}}}]);
    [
        json!({"provider": "openai", "model": "gpt-5.4", "system": "You are Cowork.", "tools": [], "allowed": null, "messages": [], "options": {}}),
        json!({"provider": "openai", "model": "gpt-5.4", "system": "Tab\t \"q\" \\ / \u{8}\u{c}\r\n\u{1b}\u{7f}\u{2028} é 🦀", "tools": tools,
            "allowed": ["read", "bash", "Z"], "messages": canonical_messages(),
            "options": {"apiKey": "k", "api_key": "k", "authorization": "k", "headers": {"x": 1}, "signal": 1, "abortSignal": 1,
                "reasoningEffort": "high", "nested": {"apiKey": "kept", "z": [], "a": {}}, "temperature": 0.7, "big": 12345678901234567890_u64, "small": 1e-7}}),
        json!({"provider": "google", "model": "g", "system": "", "tools": [], "allowed": [], "messages": [], "options": {"é": 1, "z": 2, "Z": 3}}),
    ]
    .iter()
    .map(|request| {
        let messages: Vec<CanonicalMessage> = serde_json::from_value(request["messages"].clone()).unwrap();
        let allowed: Option<Vec<String>> = serde_json::from_value(request["allowed"].clone()).unwrap();
        let fingerprint = compute_continuation_fingerprint(&ContinuationFingerprintInput {
            provider: request["provider"].as_str().unwrap(),
            model_id: request["model"].as_str().unwrap(),
            system_prompt: request["system"].as_str().unwrap(),
            tools: request["tools"].as_array().unwrap(),
            authorized_tool_names: allowed.as_deref(),
            canonical_prefix: &messages,
            stream_options: &object(&request["options"]),
        });
        json!({"request": request, "fingerprint": fingerprint})
    })
    .collect()
}

fn turns() -> Value {
    let long = "x".repeat(5000);
    let digest = json!({"algorithm": "sha256", "value": "ab".repeat(32), "canonicalBytes": 2});
    [
        json!([
            {"type": "turn_started"},
            {"type": "user_message", "text": "Run it", "client_message_id": "c1", "annotations": [{"type": "cowork.toolRetryMetadata", "attempt": 2}]},
            {"type": "user_message", "text": "Retry", "client_message_id": "c2", "steer_request_id": "s2", "annotations": [{"type": "cowork.toolRetryTurn", "toolCallId": "tc"}]},
            {"type": "text_delta", "block_index": 0, "delta": "Looking"},
            {"type": "thinking_delta", "stream_id": "rs_1", "mode": "summary", "delta": "Plan"},
            {"type": "tool_call_start", "key": "k1", "name": "bash"},
            {"type": "tool_call_delta", "key": "k1", "name": "bash", "delta": "{\"cmd\":\"pwd"},
            {"type": "tool_call_delta", "key": "k1", "name": "bash", "delta": "\"}"},
            {"type": "tool_call_end", "key": "k1", "name": "bash", "arguments": {"cmd": "pwd"}, "retry_of": "toolCall:t0:k0", "input_digest": digest},
            {"type": "tool_result", "key": "k1", "name": "bash", "result": {"stdout": "/"}},
            {"type": "tool_call_delta", "key": "k1", "name": "bash", "delta": "late"},
            {"type": "text_delta", "block_index": 1, "delta": "Done."},
            {"type": "turn_completed", "status": "completed"},
        ]),
        json!([
            {"type": "text_start", "block_index": 0},
            {"type": "text_delta", "block_index": 0, "delta": "\n"},
            {"type": "text_end", "block_index": 0, "text": "\n"},
            {"type": "text_delta", "block_index": 1, "delta": " "},
            {"type": "text_delta", "block_index": 1, "delta": "Hi"},
            {"type": "text_delta", "block_index": 1, "delta": " you"},
            {"type": "text_end", "block_index": 1, "text": " Hi you", "citations": [{"url": "https://a.example", "title": "A", "citedText": "c", "startIndex": 1, "endIndex": 2}]},
            {"type": "text_end", "block_index": 2, "text": "never opened"},
            {"type": "text_delta", "block_index": 3, "delta": "x"},
            {"type": "text_end", "block_index": 3, "text": "x", "citations": [{"url": "https://b.example"}], "annotations": [{"type": "url_citation", "url": "https://c.example"}]},
        ]),
        json!([
            {"type": "thinking_start", "stream_id": "a", "mode": "reasoning"},
            {"type": "thinking_delta", "stream_id": "a", "mode": "reasoning", "delta": ""},
            {"type": "thinking_delta", "stream_id": "b", "mode": "summary", "delta": "B"},
            {"type": "thinking_delta", "stream_id": "a", "mode": "reasoning", "delta": "A"},
            {"type": "thinking_end", "stream_id": "a", "mode": "reasoning", "text": ""},
            {"type": "thinking_end", "stream_id": "c", "mode": "reasoning", "text": "all at once"},
            {"type": "thinking_end", "stream_id": "d", "mode": "reasoning", "text": " "},
            {"type": "thinking_end", "stream_id": "b", "mode": "summary", "text": "B all"},
            {"type": "thinking_start", "stream_id": "a", "mode": "reasoning"},
            {"type": "turn_completed", "status": "completed"},
        ]),
        json!([
            {"type": "tool_call_delta", "key": "k", "name": "", "delta": "{\"text\":\"start"},
            {"type": "tool_call_delta", "key": "k", "name": "write", "delta": long},
            {"type": "tool_call_delta", "key": "k", "name": "write", "delta": "!"},
            {"type": "tool_approval_requested", "key": "k", "name": "write", "approval": {"approvalId": "a1", "reason": "Writes a file", "toolCall": {"toolName": "write"}}},
            {"type": "tool_call_end", "key": "k", "name": "write"},
            {"type": "tool_result", "key": "n", "name": "native", "result": "no", "denied": true},
            {"type": "tool_result", "key": "e", "name": "native", "result": null, "is_error": true},
            {"type": "tool_call_start", "key": "k", "name": "write", "initial_args": {"text": "again"}},
            {"type": "tool_call_delta", "key": "k", "name": "write", "delta": ""},
            {"type": "turn_completed", "status": "interrupted"},
        ]),
        json!([
            {"type": "tool_call_start", "key": "k", "name": "bash"},
            {"type": "thinking_delta", "stream_id": "a", "mode": "reasoning", "delta": "hm"},
            {"type": "error", "message": "Too much", "code": "budget_exceeded", "steer_request_id": "s1", "client_message_id": "c1"},
            {"type": "turn_completed", "status": "failed"},
        ]),
        json!([{"type": "error", "message": "Broke"}]),
        json!([{"type": "error", "message": "Broke", "code": "permission_denied"}]),
        json!([{"type": "error", "message": "Broke", "code": "invalid_json"}]),
    ]
    .iter()
    .map(|events| {
        let mut full = StreamEventProjector::new("th1", ClientCapabilities { tool_retry_lineage: true });
        let mut old = StreamEventProjector::new("th1", ClientCapabilities { tool_retry_lineage: false });
        let (mut notices, mut old_notices) = (Vec::new(), Vec::new());
        let mut visible = Vec::new();
        for event in events.as_array().unwrap() {
            let mut event = event.clone();
            event["turn_id"] = json!("t1");
            let event: StreamEvent = serde_json::from_value(event).unwrap();
            visible.push(event.is_visible_output());
            notices.extend(full.project(&event));
            old_notices.extend(old.project(&event));
        }
        notices.extend(full.finish_partial_step("t1"));
        old_notices.extend(old.finish_partial_step("t1"));
        json!({"events": events, "visible": visible, "notices": steady(json!(notices)), "withoutRetries": steady(json!(old_notices))})
    })
    .collect()
}

fn call_errors() -> Value {
    let kind = |e: &ProviderTransportError| {
        if e.is_abort {
            "aborted"
        } else if e.is_timeout {
            "timedOut"
        } else if e.is_network_transient {
            "passing"
        } else {
            "refused"
        }
    };
    let mut out = Vec::new();
    for (status, headers) in [
        (400, json!({})),
        (408, json!({})),
        (409, json!({})),
        (429, json!({})),
        (500, json!({})),
        (501, json!({})),
        (504, json!({})),
        (529, json!({})),
        (400, json!({"X-Should-Retry": "TRUE"})),
        (500, json!({"x-should-retry": "false"})),
        (429, json!({"x-should-retry": "maybe"})),
    ] {
        let e = ProviderTransportError::http(
            status,
            "rate limit",
            serde_json::from_value(headers.clone()).unwrap(),
        );
        out.push(json!({"status": status, "headers": headers, "message": "rate limit", "kind": kind(&e), "retry": e.is_retryable()}));
    }
    for code in [
        "overloaded_error",
        "OVERLOADED",
        "api_error",
        "rate-limit-exceeded",
        "gateway_timeout",
        "deadlineExceeded",
        "4",
        "8",
        "10",
        "13",
        "14",
        "5",
        "aborted",
        "internal",
        "modelStreamErrorException",
        "throttlingException",
        "invalid_request_error",
        "refusal",
        "",
        " server_error ",
        "insufficient_quota",
        "billing_not_active",
        "enforced_spend_limit_reached",
        "billing_hard_limit_reached",
    ] {
        let e = ProviderTransportError::stream_error(Some(code), "Bad");
        out.push(json!({"code": code, "message": "Bad", "kind": kind(&e), "keptCode": e.code, "retry": e.is_retryable()}));
    }
    for message in [
        "Resource exhausted",
        "RESOURCE_EXHAUSTED",
        "resourceexhausted",
        "Rate-Limit hit",
        "rate  limit",
        "too many requests",
        "socket hang up",
        "HTTP 503:",
        "code 5031",
        "x503",
        "503_a",
        "(429)",
        "ETIMEDOUT",
        "bad schema",
        "",
        "Temporarily unavailable",
        "network error",
        "request limit",
    ] {
        let e = ProviderTransportError::protocol(message);
        out.push(json!({"code": "", "message": message, "kind": kind(&e), "keptCode": e.code, "retry": e.is_retryable()}));
    }
    Value::Array(out)
}

fn policies() -> Value {
    [
        ("openai", json!({})),
        ("openai", json!({"openai": {"timeoutMs": 30_000, "stepTimeoutMs": 600_000}})),
        ("anthropic", json!({"anthropic": {"stepTimeoutMs": 90_000, "maxRetryDelayMs": 0}})),
        ("google", json!({"vertex": {"stepTimeoutMs": 45_000}})),
        ("google", json!({"google": {}, "vertex": {"stepTimeoutMs": 45_000}})),
        ("google", json!({"google": 5, "vertex": {"stepTimeoutMs": 45_000}})),
        ("openai", json!({"openai": {"maxRetries": 0}})),
        ("openai", json!({"openai": {"maxRetries": 2}})),
        ("openai", json!({"openai": {"timeoutMs": 0}})),
        ("openai", json!({"openai": {"timeoutMs": 600_001}})),
        ("openai", json!({"openai": {"timeoutMs": "120000"}})),
        ("openai", json!({"openai": {"timeoutMs": null}})),
        ("openai", json!({"openai": {"timeoutMs": 1.0}})),
        ("openai", json!({"openai": {"stepTimeoutMs": 1_800_001}})),
        ("openai", json!({"openai": {"maxRetryDelayMs": 60_001}})),
        ("openai", json!({"openai": {"maxRetryDelayMs": -1}})),
    ]
    .iter()
    .map(|(provider, options)| {
        let policy = RequestPolicy::for_provider(ProviderName::parse(provider).unwrap(), &object(options), &RequestPolicy::default());
        json!({
            "provider": provider,
            "options": options,
            "policy": policy.as_ref().ok().map(|p| json!([p.timeout_ms, p.step_timeout_ms, p.max_retry_delay_ms])),
            "error": policy.as_ref().err().map(ToString::to_string),
        })
    })
    .collect()
}

fn retry_delays() -> Value {
    let asked: Value = [
        json!({"retry-after-ms": "1500.2"}), json!({"retry-after": "2"}), json!({"retry-after": "0.0001"}), json!({"retry-after": "-5"}),
        json!({"retry-after": " 7 "}), json!({"retry-after-ms": "x", "retry-after": "3"}), json!({"retry-after-ms": "10", "retry-after": "3"}),
        json!({"retry-after": "61"}), json!({"retry-after-ms": "60001"}), json!({"retry-after": "soon"}), json!({"retry-after": ""}), json!({}),
        json!({"retry-after": "Wed, 21 Oct 2015 07:28:00 GMT"}), json!({"retry-after": "Mon, 21 Oct 2199 07:28:00 GMT"}),
        json!({"retry-after": "Wed, 41 Oct 2015 07:28:00 GMT"}), json!({"retry-after": "inf"}), json!({"retry-after": "1e1"}),
    ]
    .iter()
    .map(|headers| {
        let names: HashMap<String, String> = serde_json::from_value(headers.clone()).unwrap();
        let delay = parse_retry_after_ms(&names, 60_000);
        json!({"headers": headers, "ms": delay.as_ref().ok().copied().flatten(), "tooLong": delay.is_err()})
    })
    .collect();
    let backoff: Value = [
        (1, 2_000, 60_000, 0.0), (1, 2_000, 60_000, 0.5), (2, 2_000, 60_000, 0.999), (4, 2_000, 60_000, 0.25), (6, 2_000, 60_000, 0.0),
        (30, 2_000, 60_000, 0.5), (3, 2_000, 0, 0.0), (1, 0, 60_000, 0.9), (2, 101, 60_000, 0.3), (1, 90_000, 60_000, 0.0),
    ]
    .iter()
    .map(|(n, base, max, random)| {
        json!({"n": n, "base": base, "max": max, "random": random, "ms": compute_backoff_delay_ms(*n, None, *base, *max, *random)})
    })
    .collect();
    json!({"asked": asked, "backoff": backoff})
}
