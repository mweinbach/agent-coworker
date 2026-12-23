//! The Blood port (`blood/claude_sdk`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/claude_sdk.json` holds inputs and what Rust makes of them, and
//! `blood/claude_sdk/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/claude_sdk/src/lib.blood` lists it.

use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::StreamExt as _;

use super::*;
use crate::blood_interop_shared::{Dice, TIME, check_fixture, end_json, event_json, object};
use crate::codex_app_server::DynamicToolCallOutput;

const MODEL: &str = "claude-opus-4-8";
const TOOLS_OFF: &str = "__coworkToolsDisabled";

#[tokio::test(flavor = "multi_thread")]
async fn blood_claude_sdk_cases_are_up_to_date() {
    check_fixture(
        "claude_sdk",
        &[
            ("starts", starts()),
            ("contents", contents()),
            ("sessions", sessions()),
            ("questions", questions().await),
            ("streams", streams().await),
        ],
    );
}

fn request(input: &Value) -> ProviderStepRequest {
    let read = |key: &str| input.get(key).cloned().unwrap_or(json!([]));
    ProviderStepRequest {
        model_id: input["model"].as_str().unwrap_or(MODEL).to_owned(),
        base_url: None,
        api_key: input["key"].as_str().map(ToOwned::to_owned),
        extra_headers: HashMap::new(),
        system_prompt: input["system"].as_str().unwrap_or_default().to_owned(),
        messages: serde_json::from_value(read("messages")).unwrap(),
        tools: serde_json::from_value(read("tools")).unwrap(),
        authorized_tool_names: serde_json::from_value(input["allowed"].clone()).unwrap(),
        provider_options: object(&input["options"]),
        continuation: serde_json::from_value(input["stored"].clone()).unwrap(),
        policy: Default::default(),
        turn_id: "t1".to_owned(),
    }
}

fn message(role: &str, content: Value) -> Value {
    json!({"id": "m", "role": role, "content": content, "createdAt": TIME})
}

fn said(text: &str) -> Value {
    json!([{"type": "text", "text": text}])
}

fn tool(name: &str) -> Value {
    json!({"name": name, "description": format!("Does {name}"), "parameters": {"type": "object"}})
}

fn allowlists() -> Vec<Value> {
    vec![
        Value::Null,
        json!([]),
        json!(["read"]),
        json!(["bash", " Edit ", "webFetch", "nope"]),
        json!(["WRITE", "Glob", "grep", "webSearch"]),
        json!(["todoWrite", "skill", "AskUserQuestion", "spawnAgent"]),
        json!(["LS", "MultiEdit", "Task", "mcp__other__x"]),
        json!(["codeMode", "todoWrite", "mcpCall"]),
    ]
}

fn starts() -> Value {
    let mut inputs = Vec::new();
    for effort in [
        "minimal", "light", " Low ", "medium", "high", "XHIGH", "max", "none", "off", "dynamic",
        "odd", "",
    ] {
        inputs.push(json!({"own": true, "options": {"claude-sdk": {"reasoningEffort": effort}}}));
        inputs.push(json!({"own": true, "options": {"effort": effort}}));
    }
    inputs
        .push(json!({"own": true, "options": {"claude-sdk": {"effort": "low"}, "effort": "high"}}));
    inputs.push(json!({"own": true, "options": {"claude-sdk": {"reasoningEffort": 3}}}));
    for key in [
        json!("sk-ant-api03-x"),
        json!(" sk-ant-oat01-x "),
        json!(" "),
        json!("other"),
    ] {
        for own in [false, true] {
            // An own sign-in is only looked for without a key.
            if !own || key == json!(" ") {
                inputs.push(json!({"key": key, "own": own, "session": "s-1", "prompt": "/p/prompt.md", "servers": "/p/mcp.json"}));
            }
        }
    }
    for allowed in allowlists() {
        for off in [false, true] {
            inputs.push(
                json!({"own": true, "allowed": allowed, "options": {TOOLS_OFF: off}, "servers": "/p/mcp.json"}),
            );
        }
    }
    inputs
        .into_iter()
        .map(|input| {
            let r = request(&input);
            let own = input["own"] == json!(true);
            let args = build_claude_sdk_args(
                Vec::new(),
                &r,
                input["session"].as_str(),
                request_disables_all_tools(&r.provider_options),
                input["prompt"].as_str().map(Path::new),
                input["servers"].as_str().map(Path::new),
                own,
            );
            let has_key = r.api_key.as_deref().is_some_and(|k| !k.trim().is_empty());
            let proxy = has_key.then(|| ClaudeSdkProxyAuth {
                base_url: "http://127.0.0.1:1".to_owned(),
                proxy_token: "stand-in".to_owned(),
                uses_oauth: claude_sdk_uses_oauth_token(r.api_key.as_deref()),
            });
            let mut env =
                build_claude_sdk_spawn_env(Path::new("/c"), &HashMap::new(), proxy.as_ref());
            if claude_sdk_thinking_disabled(&r.provider_options) {
                env.insert("MAX_THINKING_TOKENS".to_owned(), "0".to_owned());
            }
            // `agent_program` has cases for the others.
            env.retain(|name, _| {
                ["CLAUDE_", "ANTHROPIC_", "DISABLE_", "MAX_"]
                    .iter()
                    .any(|front| name.starts_with(front))
            });
            json!({"input": input, "args": args, "env": env})
        })
        .collect()
}

fn blocks() -> Vec<Value> {
    let picture = json!({"type": "base64", "mime_type": "image/png", "data": "iVBO"});
    vec![
        json!({"type": "text", "text": "One"}),
        json!({"type": "text", "text": " two\n"}),
        json!({"type": "text", "text": " \n"}),
        json!({"type": "text", "text": ""}),
        json!({"type": "media", "kind": "image", "source": picture}),
        json!({"type": "media", "kind": "document", "source": picture}),
        json!({"type": "media", "kind": "image", "source": {"type": "url", "url": "https://a.example/b"}}),
        json!({"type": "thinking", "text": "hm"}),
        json!({"type": "toolCall", "id": "c1", "name": "read", "arguments": {"path": "a"}}),
        json!({"type": "toolResult", "tool_call_id": "c1", "tool_name": "read", "content": said("é \"x\"")}),
        json!({"type": "toolResult", "tool_call_id": "c2", "content": [{"type": "media", "kind": "image", "source": picture}], "is_error": true}),
    ]
}

fn contents() -> Value {
    let mut conversations: Vec<Value> = vec![json!([]), json!([message("user", json!([]))])];
    for b in blocks() {
        conversations.push(json!([message("user", json!([b]))]));
        conversations.push(json!([
            message("user", json!([b])),
            message("user", said("Go"))
        ]));
        conversations.push(json!([
            message("user", said("Hi")),
            message("assistant", json!([b])),
            message("user", said("Go"))
        ]));
    }
    let mut dice = Dice(7);
    for _ in 0..200 {
        let messages: Vec<Value> = (0..1 + dice.roll(5))
            .map(|_| {
                let role = *dice.pick(&["user", "assistant", "tool", "system", "developer"]);
                let content: Vec<Value> = (0..dice.roll(4))
                    .map(|_| dice.pick(&blocks()).clone())
                    .collect();
                message(role, json!(content))
            })
            .collect();
        conversations.push(json!(messages));
    }
    conversations
        .into_iter()
        .map(|messages| {
            let read: Vec<CanonicalMessage> = serde_json::from_value(messages.clone()).unwrap();
            json!({
                "messages": messages, "whole": build_claude_user_content(&read, true),
                "new": build_claude_user_content(&read, false),
            })
        })
        .collect()
}

/// `stored` was made from the first `known` messages of a request, which may have been another one.
fn sessions() -> Value {
    let conversations = [
        json!([
            message("user", said("Hi")),
            message("assistant", said("Hello")),
            message("user", said("Go"))
        ]),
        json!([
            message("user", said("Hi")),
            message("assistant", said("Hello"))
        ]),
        json!([
            message("user", said("Hi")),
            message("assistant", said("One")),
            message("tool", said("r")),
            message("user", said("a")),
            message("user", said("b"))
        ]),
        json!([message("user", said("Hi"))]),
    ];
    let base =
        json!({"system": "Be brief", "tools": [tool("todoWrite"), tool("bash"), tool("codeMode")]});
    let with = |key: &str, value: Value| {
        let mut input = base.clone();
        input[key] = value;
        input
    };
    let inputs = [
        base.clone(),
        with("system", json!("Be long")),
        with("tools", json!([])),
        with("allowed", json!(["codeMode", "Read"])),
        with("allowed", json!(["Read", "codeMode"])),
        with("allowed", json!([])),
        with("options", json!({TOOLS_OFF: true})),
        with(
            "options",
            json!({"claude-sdk": {"reasoningEffort": "high"}}),
        ),
        with("options", json!({"claude-sdk": {"reasoningEffort": "off"}})),
        with("options", json!({"cwd": "/tmp"})),
        with("model", json!("claude-haiku-4-5")),
    ];
    let mut cases = Vec::new();
    for messages in &conversations {
        for (i, input) in inputs.iter().enumerate() {
            for (made_from, known) in [
                (input, 1),
                (input, 2),
                (input, 3),
                (&inputs[(i + 1) % inputs.len()], 2),
                (&base, 2),
            ] {
                let Some(prefix) = messages.as_array().unwrap().get(..known) else {
                    continue;
                };
                let fingerprint_of = |input: &Value| {
                    let r = request(input);
                    let off = request_disables_all_tools(&r.provider_options);
                    let offered = filter_bridged_harness_tools(
                        &r.tools,
                        r.authorized_tool_names.as_deref(),
                        off,
                    );
                    let prefix: Vec<CanonicalMessage> =
                        serde_json::from_value(json!(prefix)).unwrap();
                    let offered = bridged_tools_fingerprint_values(&offered);
                    (claude_fingerprint(&r, &offered, &prefix, off), offered, off)
                };
                let mut input = input.clone();
                input["messages"] = messages.clone();
                input["stored"] = json!({
                    "provider": "claude-sdk", "model": made_from["model"].as_str().unwrap_or(MODEL), "sessionId": "s-1", "updatedAt": TIME,
                    "requestFingerprint": fingerprint_of(made_from).0,
                });
                let r = request(&input);
                let (_, offered, off) = fingerprint_of(&input);
                let known = resolve_resume_session(&r, &offered, off).map(|(_, known)| known);
                cases.push(json!({"input": input, "known": known}));
            }
        }
    }
    json!(cases)
}

/// Approves everything, and remembers whether it was asked.
#[derive(Default)]
struct Yes(AtomicBool);

#[async_trait]
impl DynamicToolHandler for Yes {
    async fn call_tool(&self, _: &str, _: Map<String, Value>) -> DynamicToolCallOutput {
        DynamicToolCallOutput::text("ok", false)
    }

    async fn request_approval(&self, _: &str, _: &Value) -> bool {
        self.0.store(true, Ordering::SeqCst);
        true
    }
}

async fn questions() -> Value {
    let tools = json!([
        tool("todoWrite"),
        tool("codeMode"),
        tool("webFetch"),
        tool("bash")
    ]);
    let mut bodies = vec![
        json!({"subtype": "can_use_tool"}),
        json!({"tool_name": " ", "input": {}}),
        json!({"tool_name": 3}),
    ];
    for name in [
        "Bash",
        " read ",
        "Write",
        "edit",
        "MultiEdit",
        "NotebookEdit",
        "NotebookRead",
        "LS",
        "Glob",
        "Grep",
        "WebFetch",
        "WEBSEARCH",
        "TodoWrite",
        "TodoRead",
        "Skill",
        "Task",
        "Agent",
        "Workflow",
        "mcp__other__run",
        "mcp_x",
        "mcp__cowork__codeMode",
        "MCP__COWORK__todoWrite",
        "mcp__cowork__webFetch",
        "mcp__cowork__bash",
        "mcp__cowork__",
        "cowork/codeMode",
        "codeMode",
    ] {
        bodies.push(json!({"tool_name": name, "tool_use_id": "tu_1", "input": {"path": "é"}}));
        bodies.push(json!({"tool_name": name, "tool_use_id": " "}));
        bodies.push(json!({"tool_name": name, "tool_use_id": "tu_1", "input": [1]}));
    }
    let mut cases = Vec::new();
    for allowed in allowlists() {
        for off in [false, true] {
            let input = json!({"tools": tools, "allowed": allowed, "options": {TOOLS_OFF: off}});
            let r = request(&input);
            let offered =
                filter_bridged_harness_tools(&r.tools, r.authorized_tool_names.as_deref(), off);
            let bridge = HarnessMcpBridge::start(offered, Arc::<Yes>::default(), None)
                .await
                .unwrap();
            for body in &bodies {
                let handler = Arc::<Yes>::default();
                let decision = ClaudeCanUseToolDecision {
                    tool_handler: Some(handler.clone()),
                    tools_disabled: off,
                    authorized_tool_names: Arc::new(r.authorized_tool_names.clone()),
                    mcp_lookup: Some(bridge.lookup()),
                    coordinator: Arc::default(),
                };
                let (approved, why) = decision.decide(body).await;
                let canonical =
                    claude_request_tool_name(body).and_then(claude_native_tool_canonical_name);
                let asked = handler.0.load(Ordering::SeqCst);
                cases.push(json!({
                    "allowed": allowed, "off": off, "body": body, "approved": approved, "asked": asked,
                    "touches": asked && canonical.is_some_and(canonical_tool_accesses_filesystem),
                    "reply": claude_can_use_tool_reply("q1", body, approved, &why),
                }));
            }
        }
    }
    // Most are the same with every list, so only some of them stay.
    let mut dice = Dice(3);
    cases.retain(|c| c["off"] == json!(false) || dice.roll(8) == 0);
    json!(cases)
}

fn piece(event: Value) -> Value {
    json!({"type": "stream_event", "session_id": "s-1", "event": event})
}

fn begin(id: &str) -> Value {
    piece(json!({"type": "message_start", "message": {"id": id}}))
}

fn block(index: usize, start: Value, deltas: &[Value]) -> Vec<Value> {
    let mut out = vec![piece(
        json!({"type": "content_block_start", "index": index, "content_block": start}),
    )];
    out.extend(
        deltas
            .iter()
            .map(|d| piece(json!({"type": "content_block_delta", "index": index, "delta": d}))),
    );
    out.push(piece(json!({"type": "content_block_stop", "index": index})));
    out
}

fn text_block(index: usize, parts: &[&str]) -> Vec<Value> {
    let deltas: Vec<Value> = parts
        .iter()
        .map(|p| json!({"type": "text_delta", "text": p}))
        .collect();
    block(index, json!({"type": "text", "text": ""}), &deltas)
}

fn call_block(index: usize, id: &str, name: &str, parts: &[&str]) -> Vec<Value> {
    let deltas: Vec<Value> = parts
        .iter()
        .map(|p| json!({"type": "input_json_delta", "partial_json": p}))
        .collect();
    block(
        index,
        json!({"type": "tool_use", "id": id, "name": name, "input": {}}),
        &deltas,
    )
}

fn thought_block(index: usize, parts: &[&str]) -> Vec<Value> {
    let mut deltas: Vec<Value> = parts
        .iter()
        .map(|p| json!({"type": "thinking_delta", "thinking": p}))
        .collect();
    deltas.push(json!({"type": "signature_delta", "signature": "sig"}));
    block(index, json!({"type": "thinking", "thinking": ""}), &deltas)
}

fn whole(id: &str, content: Value) -> Value {
    json!({"type": "assistant", "session_id": "s-1", "message": {"id": id, "content": content}})
}

fn returned(id: &str, content: Value) -> Value {
    json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": content}]}})
}

fn end(more: Value) -> Value {
    let mut out = json!({"type": "result", "subtype": "success", "is_error": false, "session_id": "s-1", "usage": {"input_tokens": 5, "output_tokens": 2}});
    for (key, value) in object(&more) {
        out[key] = value;
    }
    out
}

fn counts(input: u64, output: u64, read: u64, wrote: u64) -> Value {
    json!({"inputTokens": input, "outputTokens": output, "cacheReadInputTokens": read, "cacheCreationInputTokens": wrote, "costUSD": 0.1})
}

fn totals(input: u64, output: u64, read: u64, wrote: u64) -> Value {
    json!({"inputTokens": input, "outputTokens": output, "cacheReadInputTokens": read, "cacheCreationInputTokens": wrote})
}

/// The lines of each turn, and what Claude Code had counted before if the turn goes on with a session.
fn turns() -> Vec<(Vec<Value>, Option<Value>)> {
    let mut out: Vec<Vec<Value>> = Vec::new();
    let done = end(json!({"result": "Hi"}));
    let started = json!({"type": "system", "subtype": "init", "session_id": " s-0 "});

    out.push(vec![]);
    out.push(vec![started.clone()]);
    out.push(vec![started.clone(), done.clone()]);
    out.push(vec![
        json!("not an object"),
        json!({"type": 3}),
        json!({}),
        json!({"type": "stream_event"}),
        json!({"type": "stream_event", "event": {"type": "ping"}}),
        json!({"type": "rate_limit_event"}),
        end(json!({})),
    ]);
    let text = [vec![begin("m1")], text_block(0, &["He", "", "llo"])].concat();
    out.push([text.clone(), vec![whole("m1", said("Hello")), done.clone()]].concat());
    // Broken off.
    out.push(text.clone());
    out.push(text[..3].to_vec());
    // Only whole messages, and both kinds after each other.
    out.push(vec![
        whole("m1", said("One")),
        whole("m1", said("Two")),
        whole("m2", said("")),
        whole("m2", json!("odd")),
        done.clone(),
    ]);
    out.push(
        [
            text.clone(),
            vec![
                whole("m1", said("Hello")),
                whole("m2", said("Later")),
                done.clone(),
            ],
        ]
        .concat(),
    );
    for name in [
        "Read",
        "mcp__cowork__todoWrite",
        "cowork/todoWrite",
        "mcp__cowork__other",
        "mcp__other__todoWrite",
    ] {
        for parts in [&["{\"a\":", "1}"][..], &[], &[" "], &["{\"a\":"], &["[1]"]] {
            out.push(
                [
                    vec![begin("m1")],
                    thought_block(0, &["Hm", "m"]),
                    text_block(1, &["Look"]),
                    call_block(2, "c1", name, parts),
                    vec![
                        whole("m1", json!([{"type": "tool_use", "id": "c1", "name": name, "input": {"a": 1}}])),
                        returned("c1", json!("ok")),
                        begin("m2"),
                    ],
                    text_block(0, &["Done"]),
                    vec![done.clone()],
                ]
                .concat(),
            );
        }
        out.push(vec![
            whole("m1", json!([
                {"type": "text", "text": "Look"}, {"type": "tool_use", "id": "c1", "name": name, "input": {"a": 1}},
                {"type": "tool_use", "id": "c2", "name": name, "input": {}}, {"type": "tool_use", "id": "c3"}, {"type": "tool_use", "name": name},
            ])),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "c2", "content": [{"type": "text", "text": "no"}], "is_error": true},
                {"type": "tool_result", "tool_use_id": "c1"}, {"type": "tool_result", "tool_use_id": "c9", "content": "?"},
                {"type": "tool_result", "content": "nobody's"}, {"type": "text", "text": "x"},
            ]}}),
            done.clone(),
        ]);
    }
    // Pieces of blocks that aren't open, and a call without an ID.
    out.push(
        [
            vec![piece(json!({"type": "content_block_delta", "index": 4, "delta": {"type": "text_delta", "text": "x"}})), piece(json!({"type": "content_block_stop", "index": 4}))],
            call_block(0, "", "Read", &["{}"]),
            block(1, json!({"type": "text"}), &[json!({"type": "text_delta", "text": 3})]),
            block(2, json!({"type": "server_tool_use", "id": "x"}), &[]),
            vec![done.clone()],
        ]
        .concat(),
    );
    // How it ended.
    for more in [
        json!({"stop_reason": "max_tokens"}),
        json!({"stop_reason": "model_context_window_exceeded"}),
        json!({"stop_reason": "refusal"}),
        json!({"stop_reason": "end_turn", "result": ""}),
        json!({"subtype": "error_max_turns", "is_error": true, "result": "Cut"}),
        json!({"subtype": "error_max_turns", "errors": ["Reached"]}),
        json!({"is_error": true, "result": "Credit balance is too low"}),
        json!({"is_error": true, "errors": ["First", "Second"]}),
        json!({"subtype": "error_during_execution", "errors": [3]}),
        json!({"subtype": "error_during_execution"}),
        json!({"subtype": "success", "is_error": "yes", "result": "Text"}),
        json!({"session_id": " "}),
    ] {
        out.push(vec![started.clone(), end(more.clone())]);
        out.push([text.clone(), vec![end(more)]].concat());
    }
    let mut out: Vec<(Vec<Value>, Option<Value>)> = out.into_iter().map(|t| (t, None)).collect();

    // What each model used.
    let haiku = "claude-haiku-4-5";
    let usage = json!({"input_tokens": 10, "output_tokens": 4, "cache_read_input_tokens": 3, "cache_creation_input_tokens": 1});
    let befores = [
        None,
        Some(Value::Null),
        Some(json!({MODEL: totals(90, 36, 27, 0)})),
        Some(json!({MODEL: totals(100, 40, 30, 1), haiku: totals(7, 3, 0, 0)})),
        Some(json!({MODEL: totals(100, 41, 30, 1)})),
        Some(json!({"gone": totals(1, 1, 0, 0)})),
        Some(json!({"claude-opus-4-8-20260101": totals(1, 1, 0, 0)})),
    ];
    for now in [
        json!({}),
        Value::Null,
        json!({MODEL: counts(100, 40, 30, 1)}),
        json!({MODEL: counts(100, 40, 30, 1), haiku: counts(7, 3, 0, 0)}),
        json!({haiku: counts(7, 3, 0, 0)}),
        json!({haiku: counts(0, 0, 0, 0), "other": counts(0, 0, 0, 0)}),
        json!({"claude-opus-4-8-20260101": counts(50, 5, 0, 0), haiku: counts(7, 3, 0, 0)}),
        json!({"claude-opus-4-8[1m]": counts(50, 5, 0, 0), "claude-opus-4-80": counts(7, 3, 0, 0)}),
        json!({"claude-opus-4-8[1m]": counts(50, 5, 0, 0), "claude-opus-4-8-x": counts(7, 3, 0, 0)}),
        json!({MODEL: {"inputTokens": 5, "outputTokens": -1}}),
    ] {
        for before in &befores {
            out.push((
                vec![end(
                    json!({"result": "Hi", "usage": usage, "modelUsage": now}),
                )],
                before.clone(),
            ));
        }
    }

    let mut dice = Dice(11);
    for _ in 0..150 {
        let mut lines = Vec::new();
        for m in 0..1 + dice.roll(3) {
            let id = format!("m{m}");
            let streamed = dice.roll(3) > 0;
            if streamed {
                lines.push(begin(&id));
            }
            let mut thought = false;
            for b in 0..dice.roll(4) {
                let call = format!("c{}", dice.roll(6));
                let name = *dice.pick(&["Bash", "mcp__cowork__codeMode", "Edit"]);
                match dice.roll(3) {
                    // More than one thought is where Blood differs.
                    0 if streamed && m == 0 && !thought => {
                        thought = true;
                        lines.extend(thought_block(b, &["a", "b"]));
                    }
                    1 if streamed => {
                        lines.extend(call_block(b, &call, name, &["{\"n\":", "2}"]));
                        lines.push(whole(
                            &id,
                            json!([{"type": "tool_use", "id": call, "name": name, "input": {"n": 2}}]),
                        ));
                    }
                    1 => lines.push(whole(
                        &id,
                        json!([{"type": "tool_use", "id": call, "name": name, "input": {"n": 2}}]),
                    )),
                    _ if streamed => {
                        lines.extend(text_block(b, &["x", " y"]));
                        lines.push(whole(&id, said("x y")));
                    }
                    _ => lines.push(whole(&id, said("z"))),
                }
            }
            if dice.roll(2) == 0 {
                lines.push(returned(&format!("c{}", dice.roll(6)), json!("r")));
            }
        }
        if dice.roll(8) > 0 {
            lines.push(end(json!({"result": "All", "usage": usage, "modelUsage": {
                MODEL: counts(dice.roll(200) as u64, dice.roll(50) as u64, dice.roll(50) as u64, dice.roll(3) as u64),
                haiku: counts(dice.roll(10) as u64, dice.roll(5) as u64, 0, 0),
            }})));
        }
        let before = (dice.roll(2) == 0)
            .then(|| dice.pick(&befores).clone())
            .flatten();
        out.push((lines, before));
    }
    out
}

/// Runs each turn with a program that prints its lines.
async fn streams() -> Value {
    let home = tempfile::tempdir().unwrap();
    let cases = turns().into_iter().enumerate().map(|(i, (frames, before))| {
        let home = home.path().to_owned();
        async move {
            let lines: Vec<String> = frames.iter().map(Value::to_string).collect();
            let file = home.join(format!("turn-{i}"));
            std::fs::write(&file, lines.join("\n") + "\n").unwrap();
            let env = HashMap::from([
                ("HOME".to_owned(), home.to_string_lossy().into_owned()),
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ]);
            let mut transport = ClaudeSdkTransport::with_env_and_handler(env, Some(Arc::<Yes>::default()));
            transport.command_override = Some((
                "/bin/sh".to_owned(),
                vec!["-c".to_owned(), "cat \"$0\"".to_owned(), file.to_string_lossy().into_owned()],
            ));
            let mut input = json!({
                "messages": [message("user", said("Hi"))], "tools": [tool("todoWrite"), tool("codeMode")], "options": {"cwd": home},
            });
            if let Some(before) = &before {
                let known = json!([message("user", said("Hi")), message("assistant", said("Hello"))]);
                let mut r = request(&input);
                r.messages = serde_json::from_value(known.clone()).unwrap();
                let offered = bridged_tools_fingerprint_values(&r.tools);
                input["stored"] = json!({
                    "provider": "claude-sdk", "model": MODEL, "sessionId": "s-1", "updatedAt": TIME, "modelUsageTotals": before,
                    "requestFingerprint": claude_fingerprint(&r, &offered, &r.messages, false),
                });
                input["messages"] = json!([known[0], known[1], message("user", said("Go"))]);
            }
            let mut events = Vec::new();
            // One attempt, so that a turn without a result isn't repeated.
            let read = transport
                .stream_step_attempt(&request(&input), &StepBudget::unbounded(None), &mut |e| events.push(event_json(&e)), true)
                .await;
            let mut extra = Map::new();
            let read = read.map_err(|e| {
                extra.insert("lost_session".to_owned(), json!(e.stale_resume));
                e.error
            });
            let read = read.map(|mut done| {
                done.assistant.id = "msg-1".to_owned();
                let shares: Map<String, Value> =
                    done.model_usages.iter().map(|m| (m.model.clone(), json!(m.usage))).collect();
                extra.insert("shares".to_owned(), Value::Object(shares));
                let mut kept = json!(done.continuation);
                // They have the time and the ID of the message in them.
                for key in ["updatedAt", "requestFingerprint"] {
                    kept.as_object_mut().unwrap().remove(key);
                }
                extra.insert("kept".to_owned(), kept);
                (done.assistant, done.usage)
            });
            let end = end_json(read, "Claude SDK exited");
            let frames: Vec<Value> = lines.into_iter().map(Value::String).collect();
            json!({"frames": frames, "before": before, "goes_on": before.is_some(), "events": events, "end": end, "more": extra})
        }
    });
    let cases: Vec<Value> = futures_util::stream::iter(cases)
        .buffered(8)
        .collect()
        .await;
    json!(cases)
}
