//! The Blood port (`blood/openai_responses`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/openai_responses.json` holds inputs and what Rust makes of them, and
//! `blood/openai_responses/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/openai_responses/src/lib.blood` lists it.

use super::*;
use crate::blood_interop_shared::{Dice, TIME, check_fixture, end_json, event_json, object};

#[test]
fn blood_openai_responses_cases_are_up_to_date() {
    check_fixture(
        "openai_responses",
        &[
            ("requests", requests()),
            ("kept", kept()),
            ("refusals", refusals()),
            ("forgotten", forgotten()),
            ("streams", streams()),
        ],
    );
}

fn messages_in(input: &Value) -> Vec<CanonicalMessage> {
    serde_json::from_value(input.get("messages").cloned().unwrap_or(json!([]))).unwrap()
}

fn tools_in(input: &Value) -> Vec<ToolDefinition> {
    serde_json::from_value(input.get("tools").cloned().unwrap_or(json!([]))).unwrap()
}

/// `known` says how many of the messages OpenAI has, if it has any.
fn request_after(model: &str, input: Value, known: Option<usize>) -> Value {
    let messages = messages_in(&input);
    let body = build_openai_responses_payload(
        model,
        input["system"].as_str().unwrap_or_default(),
        &messages[known.unwrap_or(0)..],
        &messages,
        &tools_in(&input),
        &object(&input["options"]),
        known.map(|_| "resp_1"),
    );
    json!({"model": model, "input": input, "known": known, "body": body})
}

fn request(model: &str, input: Value) -> Value {
    request_after(model, input, None)
}

fn message(role: &str, content: Value) -> Value {
    json!({"id": "m", "role": role, "content": content, "createdAt": TIME})
}

fn answer_of(provider: &str, api: &str, model: &str, content: Value) -> Value {
    let mut m = message("assistant", content);
    m["provider"] = json!(provider);
    m["api"] = json!(api);
    m["model"] = json!(model);
    m
}

/// An answer of the model that the requests are for.
fn answer(content: Value) -> Value {
    answer_of("openai", "openai-responses", MODEL, content)
}

const MODEL: &str = "gpt-5.4";

fn said(text: &str) -> Value {
    json!([{"type": "text", "text": text}])
}

fn call(id: &str) -> Value {
    json!({"type": "toolCall", "id": id, "name": "read", "arguments": {"path": "a \"b\" é", "n": 1.5}})
}

fn with_meta(mut block: Value, meta: Value) -> Value {
    block["provider_meta"] = meta;
    block
}

fn result(id: &str, content: Value) -> Value {
    json!({"type": "toolResult", "tool_call_id": id, "content": content})
}

fn conversations() -> Vec<Value> {
    let picture = json!({"type": "base64", "mime_type": "image/png", "data": "iVBO"});
    let pdf = json!({"type": "base64", "mime_type": "application/pdf", "data": "JVBE"});
    let url = json!({"type": "url", "url": "https://a.example/b"});
    let file = json!({"type": "fileRef", "path": "/tmp/c.png"});
    let media =
        |kind: &str, source: &Value| json!({"type": "media", "kind": kind, "source": source});
    let everything = json!([
        {"type": "text", "text": "Look"}, {"type": "text", "text": ""}, {"type": "text", "text": " \n"},
        media("image", &picture), media("document", &pdf), media("audio", &picture), media("image", &url),
        media("document", &url), media("video", &url), media("image", &file),
    ]);
    let only_pictures = json!([media("image", &picture), media("image", &url)]);
    let program = json!({"extra": {"openaiCaller": {"type": "program", "caller_id": "p1"}}});
    let user = |text: &str| message("user", said(text));
    let long = "x".repeat(70);

    // Everything an answer can have, of this model and of others.
    let raw = json!({"type": "program", "id": "prg_1", "code": "1"});
    let blocks = json!([
        {"type": "thinking", "text": "plain"},
        {"type": "thinking", "text": " "},
        {"type": "thinking", "text": "signed", "signature": "{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[]}"},
        {"type": "thinking", "text": "odd", "signature": "{\"type\":\"other\"}"},
        {"type": "thinking", "text": "not JSON", "signature": "sig"},
        {"type": "thinking", "text": "whole", "signature": "sig", "provider_meta": {"openaiReasoningItem": {"type": "reasoning", "id": "rs_2", "encrypted_content": "e"}}},
        {"type": "text", "text": "Bare"},
        {"type": "text", "text": ""},
        {"type": "text", "text": "Aside", "phase": "commentary"},
        {"type": "text", "text": "Noted", "provider_meta": {"openaiItemId": "msg_a", "extra": {"annotations": [{"type": "url_citation", "url": "https://a.example"}]}}},
        {"type": "text", "text": "Long id", "provider_meta": {"openaiItemId": long, "extra": {"annotations": "none"}}},
        call("call_1|fc_1"),
        call("call_2|item_2"),
        with_meta(call("call_3"), program.clone()),
        call("call 4|fc 4"),
        call(&long),
        {"type": "providerNativeTool", "id": "p1", "name": "programmatic_tool_calling", "role": "call", "provider_meta": {"extra": {"openaiRawItem": raw}}},
        {"type": "providerNativeTool", "id": "p2", "name": "web_search", "role": "call"},
        media("image", &picture),
    ]);
    let results = json!([
        result("call_1|fc_1", said("1")),
        result("call_2|item_2", everything.clone()),
        result("call_3", said("3")),
        result("call 4|fc 4", json!([])),
        result(&long, only_pictures.clone()),
        {"type": "text", "text": "ignored"},
    ]);
    let mut out = vec![
        json!([
            message("system", said("Rule")),
            message(
                "developer",
                json!([{"type": "text", "text": "One"}, {"type": "text", "text": "Two"}])
            ),
            message("system", json!([])),
            user("Hi")
        ]),
        json!([message("user", everything), message("user", json!([]))]),
        json!([
            user("One"),
            user("Two"),
            message("assistant", said("No provider"))
        ]),
        // The user stopped it, or wrote before the results were there.
        json!([
            user("Go"),
            answer(json!([call("a"), call("b")])),
            user("Stop")
        ]),
        json!([
            user("Go"),
            answer(json!([call("a"), call("b")])),
            message("tool", json!([result("b", said("done"))])),
            message("system", said("Rule")),
            answer(json!([call("c")])),
            answer(said("Done")),
        ]),
        json!([message(
            "tool",
            json!([
                result("nobody|fc_1", said("x")),
                with_meta(result("coded", only_pictures.clone()), program.clone()),
                result("no body", only_pictures)
            ])
        )]),
    ];
    for reason in ["error", "aborted", "stop", "length", "toolUse"] {
        let mut m = answer(json!([{"type": "text", "text": "Half"}, call("a")]));
        m["stopReason"] = json!(reason);
        out.push(json!([user("Go"), m, user("And?")]));
    }
    for m in [
        message("assistant", blocks.clone()),
        answer(blocks.clone()),
        answer_of("openai", "openai-responses", "gpt-5.1", blocks.clone()),
        answer_of("openai", "openai-completions", MODEL, blocks.clone()),
        answer_of("anthropic", "anthropic-messages", "claude", blocks),
    ] {
        out.push(json!([
            user("Think"),
            m,
            message("tool", results.clone()),
            user("Next")
        ]));
    }
    out
}

fn requests() -> Value {
    let mut out = Vec::new();
    let efforts = [
        "none", "minimal", "light", "low", " Medium ", "HIGH", "xhigh", "max", "dynamic", "off", "",
    ];
    for model in [
        "gpt-4.1",
        "gpt-5",
        "gpt-5-mini",
        "gpt-5-pro",
        "gpt-5-codex",
        "gpt-5.1",
        "gpt-5.1-codex",
        "gpt-5.2",
        "gpt-5.2-pro",
        " GPT-5.4 ",
        "gpt-5.4-mini",
        "gpt-5.6-sol",
        "gpt-5.7",
        "gpt-5.7-pro",
        "gpt-5.x",
        "gpt-6-astra",
        "gpt-6-astra-healthcare",
        "gpt-6-astra-next",
        "GPT-6-Astra",
        "gpt-6-sol",
        "gpt-6-next",
        "o3",
        "o9",
        "some-model",
    ] {
        out.push(request(model, json!({})));
        for effort in efforts {
            // Blood sends the lowest effort instead.
            if model == "o3" && effort == "none" {
                continue;
            }
            out.push(request(
                model,
                json!({"options": {"openai": {"reasoningEffort": effort}}}),
            ));
        }
        for o in [
            json!({"reasoningSummary": "detailed"}),
            json!({"reasoning_effort": "high", "reasoningSummary": "concise", "effort": "low"}),
            json!({"effort": "dynamic", "reasoningSummary": "auto"}),
        ] {
            out.push(request(model, json!({"options": o})));
        }
    }

    let schema =
        json!({"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]});
    let hi = json!([message("user", said("Hi"))]);
    for model in ["gpt-4.1", "gpt-6-astra", "some-model"] {
        for o in [
            json!({"temperature": 1, "openai": {"temperature": 0.2, "top_p": 1}, "topP": 0.5, "topLogprobs": 3}),
            json!({"temperature": "hot", "top_p": null, "top_logprobs": -1, "maxTokens": null, "max_tokens": 5}),
            json!({"maxOutputTokens": 7, "max_output_tokens": 8}),
            json!({"include": ["message.output_text.logprobs", 3, "file_search_call.results"]}),
            json!({"include": ["reasoning.encrypted_content"], "effort": "high"}),
            json!({"include": "all"}),
            json!({"metadata": {"a": "b"}, "truncation": " disabled ", "store": false}),
            json!({"metadata": {}, "truncation": " ", "store": "no"}),
            json!({"metadata": "x", "store": null}),
            json!({"textVerbosity": "low", "responseFormat": schema}),
            json!({"responseFormat": {"type": "json_schema", "schema": schema, "name": "x"}}),
            json!({"responseFormat": {"type": "json_schema", "schema": schema, "json_schema": {}}}),
            json!({"response_format": {"type": "json_schema", "json_schema": {"name": "x", "strict": true, "schema": schema}}}),
            json!({"response_format": {"type": "json_schema", "json_schema": {"schema": schema}}}),
            json!({"response_format": {"type": "json_schema", "json_schema": 3}}),
            json!({"responseFormat": {"type": "json_object"}}),
            json!({"responseFormat": {"type": "text"}}),
            json!({"responseFormat": {}}),
            json!({"responseFormat": null}),
            json!({"responseFormat": "json"}),
            json!({"promptCacheKey": " k ", "promptCacheRetention": "none"}),
            json!({"prompt_cache_key": " "}),
            json!({"prompt_cache_options": {"ttl": "12h"}}),
            json!({"serviceTier": "priority", "dataResidency": "us"}),
            json!({"service_tier": "Fast", "data_residency": "EU"}),
            json!({"service_tier": "flex", "data_residency": "eu"}),
            json!({"openai": "not an object", "serviceTier": "default"}),
        ] {
            out.push(request(
                model,
                json!({
                    "system": " Be brief. ", "options": o, "messages": hi,
                    "tools": [{"name": "read", "description": "Reads", "parameters": schema}],
                }),
            ));
        }
    }
    for retention in ["in_memory", "24h"] {
        out.push(request(
            "gpt-4.1",
            json!({"options": {"prompt_cache_retention": retention}}),
        ));
    }
    out.push(request(
        "gpt-6-astra",
        json!({"options": {"promptCacheRetention": "30m"}}),
    ));

    for messages in conversations() {
        let count = messages.as_array().unwrap().len();
        out.push(request(MODEL, json!({"messages": messages})));
        for known in 1..=count {
            out.push(request_after(
                MODEL,
                json!({"messages": messages}),
                Some(known),
            ));
        }
    }

    let tool = |name: &str, parameters: Value| json!({"name": name, "description": "d", "parameters": parameters});
    let tools = json!([
        tool("bash", schema),
        tool("search", json!({"$ref": "#"})),
        tool("nothing", Value::Null),
    ]);
    for plan in plans() {
        for more in [json!({}), json!({"__coworkToolsDisabled": true})] {
            let mut options = object(&more);
            options.insert("__coworkNativeToolCalling".into(), plan.clone());
            out.push(request(
                MODEL,
                json!({"tools": tools, "options": options, "messages": hi}),
            ));
        }
    }
    Value::Array(out)
}

fn plans() -> Vec<Value> {
    let mut out = Vec::new();
    for search in [
        None,
        Some("openAiResponses"),
        Some("openRouterResponses"),
        Some("anthropicBm25"),
    ] {
        for code in [
            None,
            Some("openAiResponses"),
            Some("anthropicCodeExecution20260120"),
        ] {
            let mut plan = json!({"deferredToolNames": ["search", "gone"], "programmaticToolNames": ["bash", "search"]});
            if let Some(kind) = search {
                plan["toolSearch"] = json!(kind);
            }
            if let Some(kind) = code {
                plan["programmaticToolCalling"] = json!(kind);
            }
            out.push(plan);
        }
    }
    out
}

/// How much of a conversation OpenAI has, for each place where the last answer can have been. This goes through
/// the messages like `stream_step`.
fn kept() -> Value {
    let user = |text: &str| message("user", said(text));
    let results = message("tool", json!([result("a", said("1"))]));
    let called = answer(json!([call("a")]));
    let mut goes_on = answer(said(""));
    goes_on["providerMeta"] = json!({"extra": {"requiresContinuationStep": true}});
    let mut is_over = goes_on.clone();
    is_over["providerMeta"]["extra"]["requiresContinuationStep"] = json!("yes");
    let conversations = [
        json!([]),
        json!([user("Hi")]),
        json!([user("Hi"), called, results, user("And?"), user("Well?")]),
        json!([user("Hi"), called, results]),
        json!([user("Hi"), called]),
        json!([user("Hi"), goes_on]),
        json!([user("Hi"), goes_on, user("More")]),
        json!([user("Hi"), is_over]),
        json!([
            user("Hi"),
            answer(said("Yes")),
            message("system", said("Rule")),
            user("x")
        ]),
    ];
    let mut out = Vec::new();
    for messages in conversations {
        let input = json!({
            "system": "S", "messages": messages, "options": {"effort": "low", "serviceTier": "priority"},
            "tools": [{"name": "read", "description": "Reads", "parameters": {"type": "object"}}],
        });
        let all = messages_in(&input);
        let tools: Vec<Value> = tools_in(&input)
            .iter()
            .map(|t| serde_json::to_value(t).unwrap())
            .collect();
        let options = object(&input["options"]);
        let fingerprint = |prefix: &[CanonicalMessage]| {
            compute_continuation_fingerprint(&ContinuationFingerprintInput {
                provider: "openai",
                model_id: MODEL,
                system_prompt: "S",
                tools: &tools,
                authorized_tool_names: None,
                canonical_prefix: prefix,
                stream_options: &options,
            })
        };
        // There is nothing to go on from before the first message.
        for place in 1..=all.len() {
            for model in [MODEL, "gpt-5.1"] {
                let stored = ProviderContinuationState::OpenAi {
                    model: model.into(),
                    response_id: "resp_1".into(),
                    updated_at: TIME.into(),
                    request_fingerprint: fingerprint(&all[..place]),
                };
                let known = candidate_continuation_splits(&all)
                    .iter()
                    .find(|(prefix, _)| {
                        validate_continuation_state(
                            Some(&stored),
                            "openai",
                            MODEL,
                            &fingerprint(prefix),
                        )
                        .is_some()
                    })
                    .map(|(prefix, _)| prefix.len());
                out.push(json!({"model": MODEL, "input": input, "stored": stored, "known": known}));
            }
        }
    }
    Value::Array(out)
}

const STATUSES: [Option<u16>; 6] = [Some(400), Some(404), Some(422), Some(401), Some(500), None];

fn error(status: Option<u16>, text: &str) -> ProviderTransportError {
    match status {
        Some(s) => ProviderTransportError::http(s, text, HashMap::new()),
        None => ProviderTransportError::protocol(text),
    }
}

/// Whether the server's own tools are what it refused.
fn refusals() -> Value {
    let plans = [
        json!({"toolSearch": "openAiResponses", "programmaticToolCalling": "openAiResponses"}),
        json!({"toolSearch": "openAiResponses"}),
        json!({}),
    ];
    let messages = [
        "Unknown tool type: Tool_Search",
        "defer_loading isn't allowed",
        "Unsupported: programmatic_tool_calling",
        "allowed_callers and tool_search",
        "Invalid value: tools[4].type",
        "Unsupported value (param: tools)",
        "tools[0] is too long",
        "invalid model",
    ];
    let mut out = Vec::new();
    for plan in &plans {
        for text in messages {
            for status in STATUSES {
                let (search, code) = classify_rejected_openai_native_tool_error(
                    &error(status, text),
                    &serde_json::from_value(plan.clone()).unwrap(),
                );
                out.push(json!({"plan": plan, "message": text, "status": status, "search": search, "code": code}));
            }
        }
    }
    Value::Array(out)
}

/// Whether an error says that OpenAI no longer has the answer.
fn forgotten() -> Value {
    let mut out = Vec::new();
    for text in [
        "Previous response with id 'resp_1' not found.",
        "(code: previous_response_not_found)",
        "previous_response_id has EXPIRED",
        "response_id does not exist",
        "Previous response is too long",
        "Model not found",
        "",
    ] {
        for code in [
            None,
            Some(" Previous_Response_Not_Found "),
            Some("invalid_request_error"),
        ] {
            let mut e = error(Some(400), text);
            e.code = code.map(ToOwned::to_owned);
            out.push(json!({"message": text, "code": code, "forgotten": is_invalid_openai_continuation_error(&e)}));
        }
    }
    Value::Array(out)
}

fn stream(frames: &[String]) -> Value {
    let mut state = OpenAiStreamState::new("t1".into(), "m".into());
    let mut events = Vec::new();
    let mut read = || {
        for frame in frames {
            let trimmed = frame.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                continue;
            }
            let env = serde_json::from_str(trimmed).map_err(|e| {
                ProviderTransportError::protocol(format!("Malformed OpenAI Responses event: {e}"))
            })?;
            state.handle_event(env, &mut |e| events.push(event_json(&e)))?;
        }
        Ok(())
    };
    let read = read()
        .and_then(|()| state.finish(String::new()))
        .map(|mut r| {
            // An id we made up is a UUID.
            if r.assistant.id.len() == 41 {
                r.assistant.id = "msg-1".into();
            }
            (r.assistant, r.usage)
        });
    json!({"frames": frames, "events": events, "end": end_json(read, "Malformed OpenAI Responses event: ")})
}

/// An item from its start to its end, with what comes in between.
fn item(index: usize, start: &Value, pieces: &[Value], end: &Value) -> Vec<Value> {
    let mut out =
        vec![json!({"type": "response.output_item.added", "output_index": index, "item": start})];
    for p in pieces {
        let mut p = p.clone();
        p["output_index"] = json!(index);
        out.push(p);
    }
    out.push(json!({"type": "response.output_item.done", "output_index": index, "item": end}));
    out
}

fn streams() -> Value {
    let begin =
        json!({"type": "response.created", "response": {"id": "resp_a", "status": "in_progress"}});
    let usage = json!({"input_tokens": 90, "output_tokens": 42, "total_tokens": 132, "input_tokens_details": {"cached_tokens": 10}});
    let end = json!({"type": "response.completed", "response": {"id": "resp_a", "status": "completed", "usage": usage}});
    let cut = json!({"type": "response.incomplete", "response": {"id": "resp_a", "status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"}, "usage": usage}});
    let filtered = json!({"type": "response.incomplete", "response": {"id": "resp_a", "status": "incomplete", "incomplete_details": {"reason": "content_filter"}}});
    let delta =
        |kind: &str, text: &str| json!({"type": format!("response.{kind}.delta"), "delta": text});
    let text = |id: &str, text: &str, notes: Value| json!({"type": "message", "id": id, "role": "assistant", "content": [{"type": "output_text", "text": text, "annotations": notes}]});
    let fc = |arguments: &str| json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": arguments});
    let whole =
        |items: Vec<Value>, last: &Value| [vec![begin.clone()], items, vec![last.clone()]].concat();
    let hi = item(
        0,
        &json!({"type": "message", "id": "msg_1", "content": []}),
        &[delta("output_text", "Hi")],
        &text("msg_1", "Hi", json!([])),
    );

    let mut cases: Vec<Vec<Value>> = Vec::new();
    for last in [&end, &cut, &filtered] {
        cases.push(whole(hi.clone(), last));
        for arguments in [
            "",
            " ",
            "{\"path\":\"x\"}",
            "{\"path\":\"x",
            "{\"path\": x}",
            "[1]",
        ] {
            let piece = delta("function_call_arguments", arguments);
            cases.push(whole(item(0, &fc(""), &[piece], &fc(arguments)), last));
            cases.push(whole(item(0, &fc(""), &[], &fc(arguments)), last));
            cases.push(whole(
                [
                    hi.clone(),
                    item(
                        1,
                        &fc(arguments),
                        &[
                            json!({"type": "response.function_call_arguments.done", "arguments": arguments}),
                        ],
                        &fc("{}"),
                    ),
                ]
                .concat(),
                last,
            ));
        }
    }
    // Broken off.
    cases.push(vec![]);
    cases.push(vec![begin.clone()]);
    cases.push([vec![begin.clone()], hi.clone()].concat());
    cases.push(whole(hi[..2].to_vec(), &end));
    cases.push(whole(hi[..2].to_vec(), &cut));
    cases.push(vec![end.clone()]);
    cases.push(vec![json!({"type": "response.completed"})]);

    // Errors.
    for response in [
        json!({"id": "r", "status": "failed", "error": {"code": "server_error", "message": "Oops", "type": "t", "param": "p"}}),
        json!({"status": "failed", "error": {"code": "rate_limit_exceeded", "message": " "}}),
        json!({"status": "failed", "error": "In words"}),
        json!({"status": "cancelled"}),
        json!({"error": {"code": "previous_response_not_found", "message": "Previous response not found"}}),
        json!({"error": {}, "incomplete_details": {"reason": "content_filter"}}),
        json!({}),
        Value::Null,
        json!("odd"),
    ] {
        cases.push(whole(
            hi.clone(),
            &json!({"type": "response.failed", "response": response}),
        ));
        cases.push(whole(
            vec![],
            &json!({"type": "response.incomplete", "response": response, "error": {"message": "Outside", "code": "c"}, "message": "Top"}),
        ));
    }
    for status in ["failed", "cancelled", "queued", " ", "incomplete"] {
        cases.push(whole(
            hi.clone(),
            &json!({"type": "response.completed", "response": {"status": status}}),
        ));
    }
    for event in [
        json!({"type": "error", "code": "server_error", "message": "Oops"}),
        json!({"type": "error", "error": {"type": "invalid_request_error", "message": "No", "param": "input"}}),
        json!({"type": "error", "message": "Top", "code": "top", "error": {"code": "inside"}}),
        json!({"type": "error", "error": "words"}),
        json!({"type": "error"}),
    ] {
        cases.push(vec![event]);
    }
    for usage in [
        json!({"input_tokens": 5}),
        json!({"input_tokens": 5, "output_tokens": 3, "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 4}}),
        json!({"output_tokens": 3, "output_tokens_details": {"reasoning_tokens": 0}}),
        json!({"output_tokens_details": {"reasoning_tokens": 7}}),
        json!({}),
        Value::Null,
    ] {
        cases.push(vec![
            json!({"type": "response.completed", "response": {"usage": usage}}),
        ]);
    }

    // Which item a piece belongs to.
    let message = |id: &str| json!({"type": "message", "id": id});
    cases.push(vec![
        json!({"type": "response.output_item.added", "item": message("a")}),
        json!({"type": "response.output_item.added", "item": message("b")}),
        json!({"type": "response.output_text.delta", "delta": "last"}),
        json!({"type": "response.output_text.delta", "delta": "by id", "item_id": "a"}),
        json!({"type": "response.output_text.delta", "delta": "by place", "output_index": 1}),
        json!({"type": "response.output_text.delta", "delta": "id wins", "output_index": 1, "item_id": "a"}),
        json!({"type": "response.output_text.delta", "delta": "nobody's", "output_index": 7}),
        json!({"type": "response.output_text.delta", "delta": "nobody's", "item_id": "z"}),
        json!({"type": "response.function_call_arguments.delta", "delta": "wrong kind"}),
        json!({"type": "response.output_item.done", "item": message("b")}),
        json!({"type": "response.output_text.delta", "delta": "the other"}),
        json!({"type": "response.output_item.done", "item": {"type": "message"}}),
        json!({"type": "response.output_item.done", "item": message("c")}),
        json!({"type": "response.output_item.done", "output_index": 9, "item": message("d")}),
        end.clone(),
    ]);
    // The later one is done first.
    let mut mixed = [
        item(1, &fc(""), &[], &fc("{\"a\":1}")),
        item(
            0,
            &json!({"type": "reasoning", "id": "rs_1"}),
            &[],
            &json!({"type": "reasoning", "id": "rs_1", "summary": []}),
        ),
    ]
    .concat();
    mixed.swap(1, 2);
    cases.push(whole(mixed, &end));

    // Text with notes, a refusal, and a phase.
    let note = json!({"type": "url_citation", "url": "https://a.example", "title": "A", "start_index": 0, "end_index": 2});
    for notes in [
        json!([note]),
        json!([note, note]),
        json!([{"type": "file_citation", "file_id": "f"}]),
        json!({}),
    ] {
        for phase in [
            json!("commentary"),
            json!("final_answer"),
            json!("new"),
            Value::Null,
        ] {
            let mut whole_text = text("msg_1", "Hi there", notes.clone());
            whole_text["phase"] = phase.clone();
            cases.push(whole(
                item(
                    0,
                    &json!({"type": "message", "id": "msg_1", "phase": phase}),
                    &[
                        delta("output_text", "Hi"),
                        json!({"type": "response.output_text.annotation.added", "annotation": note}),
                    ],
                    &whole_text,
                ),
                &end,
            ));
        }
    }
    cases.push(whole(
        item(
            0,
            &message("msg_1"),
            &[delta("refusal", "I can't")],
            &json!({"type": "message", "id": "msg_1", "content": [{"type": "refusal", "refusal": "I can't"}, {"type": "new"}, {"type": "output_text", "text": "!"}]}),
        ),
        &end,
    ));

    // OpenAI's own tools, alone and with something after them.
    let search = json!({"type": "tool_search_call", "id": "tsc_1", "arguments": {"query": "x"}});
    let program = json!({"type": "program", "id": "prg_1", "call_id": "cp_1", "code": "run()"});
    for (start, pieces, done) in [
        (
            &search,
            vec![],
            json!([{"type": "tool_search_output", "id": "tso_1", "tools": ["a", {"name": "b"}, {"x": 1}, 3]}]),
        ),
        (
            &json!({"type": "tool_search_call", "id": "t", "call_id": "", "arguments": "{\"query\":\"y\"}"}),
            vec![],
            json!([{"type": "tool_search_output", "id": "tso_1", "status": "failed"}]),
        ),
        (
            &json!({"type": "tool_search_call", "id": "t", "call_id": "s", "arguments": "nonsense"}),
            vec![],
            json!([{"type": "tool_search_output", "call_id": "s", "id": "tso_1", "status": "error", "tools": []}]),
        ),
        (
            &program,
            vec![],
            json!([{"type": "program_output", "id": "po_1", "call_id": "cp_1", "result": "42"}]),
        ),
        (
            &program,
            vec![],
            json!([{"type": "program_output", "id": "po_1", "program_id": "prg_1", "output": {"a": 1}, "status": "completed"}]),
        ),
        (
            &json!({"type": "program", "id": "prg_1", "source": "a"}),
            vec![delta("program", "b")],
            json!([{"type": "program_output", "id": "po_1", "status": "incomplete"}]),
        ),
        (
            &json!({"type": "program", "id": "prg_1"}),
            vec![delta("program", "b"), delta("program_code", "c")],
            json!([{"type": "program_output", "id": "po_1", "error": "x", "result": null}]),
        ),
        (
            &json!({"type": "program", "id": "prg_1", "program": "a"}),
            vec![],
            json!([{"type": "program_output", "id": "po_1", "caller_id": "z", "error": null}]),
        ),
        (&program, vec![], json!([])),
        (
            &json!({"type": "web_search_call", "id": "ws_1"}),
            vec![delta("output_text", "stray")],
            json!([{"type": "new", "id": "n"}]),
        ),
    ] {
        let mut items = item(0, start, &pieces, start);
        for (i, output) in done.as_array().unwrap().iter().enumerate() {
            items.extend(item(i + 1, output, &[], output));
        }
        cases.push(whole(items.clone(), &end));
        let after = |more: Vec<Value>| whole([items.clone(), more].concat(), &end);
        cases.push(after(item(3, &fc(""), &[], &json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": "{}", "caller": {"type": "program", "caller_id": "cp_1"}}))));
        cases.push(after(item(
            3,
            &message("m"),
            &[],
            &text("m", " ", json!([])),
        )));
        let mut aside = text("m", "Aside", json!([]));
        aside["phase"] = json!("commentary");
        cases.push(after(item(3, &message("m"), &[], &aside)));
        cases.push(after(item(
            3,
            &message("m"),
            &[],
            &text("m", "Done", json!([])),
        )));
    }

    // Items one after the other, chosen by chance.
    let summary = |s: &str| delta("reasoning_summary_text", s);
    let kinds = [
        (
            json!({"type": "message", "id": "msg_7", "phase": "final_answer"}),
            vec![
                delta("output_text", "é"),
                delta("output_text", ""),
                summary("stray"),
            ],
            json!({"type": "message", "id": "msg_7", "phase": "final_answer", "content": []}),
        ),
        (
            json!({"type": "reasoning", "id": "rs_7", "summary": []}),
            vec![
                json!({"type": "response.reasoning_summary_part.added", "part": {"type": "summary_text", "text": ""}}),
                summary("Hm. "),
                json!({"type": "response.reasoning_summary_part.done"}),
                delta("output_text", "stray"),
            ],
            json!({"type": "reasoning", "id": "rs_7", "encrypted_content": "gAAA", "summary": [{"type": "summary_text", "text": "Hm."}, {"type": "summary_text", "text": "So \"é\"/\n"}, {}], "n": 1.5}),
        ),
        (
            json!({"type": "reasoning", "id": "rs_8"}),
            vec![summary("x")],
            json!({"type": "reasoning", "id": "rs_8", "encrypted_content": null}),
        ),
        (
            json!({"type": "function_call", "id": "fc_7", "call_id": "call_7", "name": "read", "arguments": ""}),
            vec![
                delta("function_call_arguments", "{\"a\":"),
                delta("function_call_arguments", "1}"),
                delta("function_call_arguments", ""),
            ],
            json!({"type": "function_call", "id": "fc_7", "call_id": "call_7", "name": "read", "arguments": "{\"b\":2}", "status": "completed"}),
        ),
        (
            json!({"type": "function_call", "id": "fc_8"}),
            vec![],
            json!({"type": "function_call", "id": "fc_8", "caller": "odd"}),
        ),
        (search.clone(), vec![], search),
        (program.clone(), vec![delta("program", "more")], program),
    ];
    let mut dice = Dice(5);
    for _ in 0..150 {
        let mut items = Vec::new();
        for index in 0..1 + dice.roll(5) {
            let (start, pieces, done) = dice.pick(&kinds);
            let some: Vec<Value> = (0..dice.roll(4))
                .filter(|_| !pieces.is_empty())
                .map(|_| dice.pick(pieces).clone())
                .collect();
            items.extend(item(index, start, &some, done));
        }
        let last = if dice.roll(3) == 0 { &cut } else { &end };
        cases.push(whole(items, last));
    }

    let mut out: Vec<Value> = cases
        .iter()
        .map(|events| stream(&events.iter().map(Value::to_string).collect::<Vec<_>>()))
        .collect();
    for frames in [
        vec![" ".to_owned(), "[DONE]".into(), end.to_string()],
        vec!["{".into()],
        vec!["3".into()],
        vec!["{\"output_index\": 0}".into()],
    ] {
        out.push(stream(&frames));
    }
    Value::Array(out)
}
