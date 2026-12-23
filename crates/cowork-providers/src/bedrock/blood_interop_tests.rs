//! The Blood port (`blood/bedrock_converse`) must do the same as this folder with the same input.
//!
//! `tests/fixtures/interop/bedrock_converse.json` holds inputs and what Rust makes of them. Blood's
//! `bedrock_converse/src/interop_tests.blood` goes through it, and `providers/src/bedrock_step_tests.blood`
//! through its `logins`. `shared.rs` says how to write it again. What Blood does otherwise on purpose isn't in
//! here. `bedrock_converse/src/lib.blood` lists that, and Blood has its own tests for it.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use super::*;
use crate::blood_interop_shared::{Dice, TIME, check_fixture, end_json, event_json, object};

/// Stands for every message about a stream that can't be read, because both have their own words.
const UNREADABLE: &str = "Malformed Bedrock event stream: ";

#[tokio::test(flavor = "multi_thread")]
async fn blood_bedrock_converse_cases_are_up_to_date() {
    let server = Server::start();
    let streams = streams(&server).await;
    let frames = frames(&server).await;
    check_fixture(
        "bedrock_converse",
        &[
            ("requests", requests()),
            ("streams", streams),
            ("frames", frames),
            ("logins", logins()),
        ],
    );
}

fn request(model: &str, input: Value) -> Value {
    let messages: Vec<CanonicalMessage> =
        serde_json::from_value(input.get("messages").cloned().unwrap_or(json!([]))).unwrap();
    let tools: Vec<ToolDefinition> =
        serde_json::from_value(input.get("tools").cloned().unwrap_or(json!([]))).unwrap();
    let body = build_converse_request_body(
        model,
        input["system"].as_str().unwrap_or_default(),
        &messages,
        &tools,
        &object(&input["options"]),
    );
    json!({"model": model, "input": input, "body": body})
}

fn message(role: &str, content: Value) -> Value {
    json!({"id": "m", "role": role, "content": content, "createdAt": TIME})
}

fn answer(model: &str, content: Value) -> Value {
    let mut m = message("assistant", content);
    m["provider"] = json!("bedrock");
    m["api"] = json!("bedrock-converse-stream");
    m["model"] = json!(model);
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

fn tools() -> Value {
    json!([
        {"name": "read", "description": "Reads", "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}},
        {"name": "list", "description": "Lists", "parameters": {"type": "object"}},
    ])
}

/// Thinking of every kind.
fn thoughts() -> Value {
    json!([
        {"type": "thinking", "text": "plain"},
        {"type": "thinking", "text": " "},
        {"type": "thinking", "text": "signed", "signature": " sig "},
        {"type": "thinking", "text": "", "signature": "alone"},
        {"type": "thinking", "text": "meta", "provider_meta": {"anthropicThinkingSignature": "yes"}},
        {"type": "thinking", "text": "both", "signature": "first", "provider_meta": {"anthropicThinkingSignature": "second"}},
        {"type": "thinking", "text": "blank", "signature": " "},
        {"type": "thinking", "text": "", "redacted": true, "signature": "hidden"},
        {"type": "thinking", "text": "seen", "redacted": true},
        {"type": "thinking", "text": "", "redacted": true, "provider_meta": {"anthropicRedactedThinking": "data"}},
        {"type": "text", "text": "Done"},
    ])
}

/// Conversations with `model`. Those with tool calls need tools in the request.
fn conversations(model: &str) -> Vec<Value> {
    let base64 = |mime: &str| json!({"type": "base64", "mime_type": mime, "data": "aGk="});
    let media =
        |kind: &str, source: Value| json!({"type": "media", "kind": kind, "source": source});
    let mut everything = vec![
        json!({"type": "text", "text": "Look"}),
        json!({"type": "text", "text": ""}),
        media("audio", base64("audio/mp3")),
        media("video", base64("video/mp4")),
        media("document", base64("application/zip")),
        media(
            "image",
            json!({"type": "url", "url": "https://a.example/b"}),
        ),
        media(
            "image",
            json!({"type": "url", "url": "https://a.example/b", "mime_type": "image/webp"}),
        ),
        media("document", json!({"type": "fileRef", "path": "/tmp/c.pdf"})),
    ];
    for mime in [
        "image/png",
        "image/jpeg",
        "image/jpg",
        "image/gif",
        "image/webp",
        "image/bmp",
    ] {
        everything.push(media("image", base64(mime)));
    }
    for mime in [
        "application/pdf",
        "Text/CSV; charset=utf-8",
        "application/msword",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "application/vnd.ms-excel",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "text/html",
        "text/plain",
        "text/markdown",
        "text/x-markdown",
    ] {
        everything.push(media("document", base64(mime)));
    }
    let everything = Value::Array(everything);
    let mut failed = result("c3", said("no"));
    failed["is_error"] = json!(true);
    let stopped = |reason: &str| {
        let mut m = answer(model, json!([{"type": "text", "text": "Half"}, call("x")]));
        m["stopReason"] = json!(reason);
        m
    };
    let user = |text: &str| message("user", said(text));
    let long = "x".repeat(70);
    let mut out = vec![
        json!([
            message("system", said("Rule")),
            message("developer", said("Rule")),
            user("Hi")
        ]),
        json!([message("user", everything.clone())]),
        json!([message("user", json!([])), user("")]),
        json!([user("One"), user("Two")]),
        // The user stopped it, or wrote before the results were there.
        json!([
            user("Go"),
            answer(model, json!([call("a"), call("b")])),
            user("Stop")
        ]),
        json!([
            user("Go"),
            answer(model, json!([call("a"), call("b")])),
            message("tool", json!([result("b", said("done"))])),
            user("And?")
        ]),
        json!([user("Go"), answer(model, json!([call("a")]))]),
        json!([
            user("Go"),
            answer(model, json!([call("a")])),
            answer(model, said("Done"))
        ]),
        // An answer that failed is left out.
        json!([
            user("Go"),
            answer(model, json!([call("a")])),
            stopped("aborted"),
            message("tool", json!([result("a", said("done"))])),
            stopped("error"),
            stopped("length"),
        ]),
        json!([
            user("Go"),
            answer(model, json!([call("c1"), call("c2"), call("c3")])),
            message(
                "tool",
                json!([result("c1", everything), {"type": "text", "text": "ignored"}, result("c2", json!([]))])
            ),
            message("tool", json!([failed])),
            message("tool", json!([])),
        ]),
        json!([message(
            "tool",
            json!([
                result("first", said("")),
                result(
                    "second",
                    json!([
                        {"type": "text", "text": "x"},
                        {"type": "text", "text": "y"},
                    ])
                )
            ])
        )]),
        // Ids of other providers.
        json!([
            user("Go"),
            message(
                "assistant",
                json!([call("call_1|fc_2"), call("call 1"), call("é"), call(&long)])
            ),
            message(
                "tool",
                json!([
                    result("call_1|fc_2", said("1")),
                    result("call 1", said("2")),
                    result("é", said("3")),
                    result(&long, said("4"))
                ])
            ),
        ]),
    ];
    let mut old = answer(model, thoughts());
    old["provider"] = json!("amazon-bedrock");
    old.as_object_mut().unwrap().remove("api");
    let mut other_api = answer(model, thoughts());
    other_api["api"] = json!("anthropic-messages");
    let mut other_provider = answer(model, thoughts());
    other_provider["provider"] = json!("anthropic");
    for m in [
        message("assistant", thoughts()),
        answer(model, thoughts()),
        answer("other", thoughts()),
        old,
        other_api,
        other_provider,
    ] {
        out.push(json!([user("Think"), m, user("And?")]));
    }
    out
}

/// Whether Blood asks for less thinking than Rust when it's off. See `OffSwitch` there.
fn always_thinks(model: &str) -> bool {
    claude_thinks_by_default(model) && !claude_can_disable_thinking(model)
}

const MODELS: [&str; 24] = [
    "anthropic.claude-3-haiku-20240307-v1:0",
    "anthropic.claude-3-5-haiku-20241022-v1:0",
    "us.anthropic.claude-3-7-sonnet-20250219-v1:0",
    "anthropic.claude-sonnet-4-20250514-v1:0",
    "us.anthropic.claude-opus-4-1-20250805-v1:0",
    "global.anthropic.claude-sonnet-4-5-20250929-v1:0",
    "us.anthropic.claude-haiku-4-5-20251001-v1:0",
    "anthropic.claude-opus-4-5-20251101-v1:0",
    "arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.anthropic.claude-sonnet-4-5-20250929-v1:0",
    "anthropic.claude-sonnet-4-6",
    "anthropic.claude-opus-4-6-v1",
    "anthropic.claude-opus-4-8",
    "Anthropic.Claude-Opus-5",
    "anthropic.claude-sonnet-5",
    "anthropic.claude-haiku-5-5",
    "anthropic.claude-opus-5-5",
    "anthropic.claude-sonnet-5-6",
    "anthropic.claude-mythos-5",
    "anthropic.claude-opus-6",
    "claude-sonnet-4-5",
    "anthropic.claude-next",
    "amazon.nova-pro-v1:0",
    "us.amazon.nova-2-lite-v1:0",
    "openai.gpt-oss-120b-1:0",
];

fn requests() -> Value {
    let mut out = Vec::new();
    for model in MODELS {
        for effort in [
            "minimal", "light", "low", "medium", " High ", "xhigh", "max", "none", "off", "", "odd",
        ] {
            if (effort == "none" || effort == "off") && always_thinks(model) {
                continue;
            }
            out.push(request(
                model,
                json!({"options": {"bedrock": {"reasoningEffort": effort}}}),
            ));
        }
        out.push(request(model, json!({"system": " Be brief. ", "tools": tools(), "messages": [message("user", said("Hi"))]})));
        for o in [
            json!({"maxTokens": 500, "effort": "high"}),
            json!({"max_tokens": 1024, "effort": "medium"}),
            json!({"maxOutputTokens": 200_000, "effort": "low"}),
            json!({"maxTokens": 20_000}),
            json!({"thinkingBudgets": {"low": 512, "high": 40_000}, "effort": "low"}),
            json!({"thinkingBudgets": {"low": 512, "high": 90_000}, "effort": "max"}),
            json!({"toolChoice": "any", "effort": "high"}),
            json!({"toolChoice": {"type": "tool", "name": "read"}, "reasoning": "low"}),
        ] {
            out.push(request(
                model,
                json!({"options": {"bedrock": o}, "tools": tools()}),
            ));
        }
    }

    for o in [
        json!({"reasoningEffort": "low", "bedrock": {"effort": "high"}}),
        json!({"reasoning_effort": "low"}),
        json!({"reasoning": "low", "effort": 3}),
        json!({"bedrock": {"reasoningEffort": null}, "effort": "low"}),
        json!({"temperature": 1, "bedrock": {"temperature": 0.25}}),
        json!({"temperature": 1}),
        json!({"temperature": "hot"}),
        json!({"temperature": 0.5, "effort": "low"}),
        json!({"temperature": 0.5, "effort": "none"}),
        json!({"maxTokens": null, "max_tokens": 5}),
        json!({"maxTokens": -1}),
        json!({"cacheRetention": "none"}),
        json!({"cache_retention": "short"}),
        json!({"cacheRetention": 3, "cache_retention": "none"}),
        json!({"bedrock": {"cacheRetention": "long"}}),
        json!({"toolChoice": "any"}),
        json!({"bedrock": {"toolChoice": "auto"}}),
        json!({"bedrock": {"toolChoice": "any"}}),
        json!({"bedrock": {"toolChoice": "none"}}),
        json!({"bedrock": {"toolChoice": "required"}}),
        json!({"bedrock": {"toolChoice": {"type": "tool", "name": " read"}}}),
        json!({"bedrock": {"toolChoice": {"type": "tool", "name": " "}}}),
        json!({"bedrock": {"toolChoice": {"type": "function", "name": "read"}}}),
        json!({"bedrock": {"toolChoice": 3}}),
        json!({"bedrock": "not an object", "effort": "low"}),
        json!({"__coworkToolsDisabled": true}),
        json!({"thinkingBudgets": "no", "effort": "low"}),
    ] {
        for model in [
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
            "anthropic.claude-sonnet-4-6",
            "amazon.nova-lite-v1:0",
            "meta.llama4-scout-17b-instruct-v1:0",
        ] {
            out.push(request(model, json!({"system": "Be brief.", "options": o, "messages": [message("user", said("Hi"))], "tools": tools()})));
        }
    }
    out.push(request(MODELS[9], json!({"system": " \n"})));

    for model in [MODELS[9], MODELS[21], MODELS[23], "claude-sonnet-4-5"] {
        for messages in conversations(model) {
            out.push(request(
                model,
                json!({"messages": messages, "tools": tools()}),
            ));
        }
    }
    Value::Array(out)
}

/// Answers each connection with the bytes it was last told, and then closes it.
struct Server {
    url: String,
    reply: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let reply = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = reply.clone();
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                read_request(&mut stream);
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.amazon.eventstream\r\nConnection: close\r\n\r\n";
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&shared.lock().unwrap()).unwrap();
            }
        });
        Self { url, reply }
    }

    /// What a whole step makes of a stream of `bytes`: its events, and how it ended.
    async fn step(&self, bytes: Vec<u8>) -> (Vec<Value>, Value) {
        *self.reply.lock().unwrap() = bytes;
        let transport = BedrockConverseTransport::with_auth(BedrockAuthConfig {
            method_id: "aws_keys".into(),
            source: "test".into(),
            region: "us-east-1".into(),
            has_configured_region: false,
            has_configured_profile: false,
            auth: BedrockAuthMethod::SigV4 {
                access_key_id: "AKIDEXAMPLE".into(),
                secret_access_key: "made-up".into(),
                session_token: None,
            },
        });
        let mut events = Vec::new();
        let read = transport
            .stream_step(
                step_request(json!({}), None, Some(self.url.clone())),
                &StepBudget::new(20_000, None),
                &mut |e| events.push(event_json(&e)),
            )
            .await
            .map(|mut r| {
                // The id is a UUID.
                r.assistant.id = "msg-1".into();
                (r.assistant, r.usage)
            })
            .map_err(|mut e| {
                if e.message.starts_with("Bedrock EventStream")
                    || e.message.starts_with("Invalid JSON in Bedrock")
                {
                    e.message = UNREADABLE.into();
                }
                e
            });
        (events, end_json(read, UNREADABLE))
    }
}

fn read_request(stream: &mut TcpStream) {
    let mut got = Vec::new();
    let mut piece = [0; 4096];
    loop {
        let text = String::from_utf8_lossy(&got).to_ascii_lowercase();
        if let Some(head) = text.find("\r\n\r\n") {
            let length: usize = text
                .split("content-length: ")
                .nth(1)
                .and_then(|s| s.split("\r\n").next())
                .map_or(0, |s| s.parse().unwrap());
            if got.len() >= head + 4 + length {
                return;
            }
        }
        match stream.read(&mut piece) {
            Ok(n) if n > 0 => got.extend_from_slice(&piece[..n]),
            _ => return,
        }
    }
}

fn step_request(
    options: Value,
    api_key: Option<String>,
    base_url: Option<String>,
) -> ProviderStepRequest {
    ProviderStepRequest {
        model_id: "m".into(),
        base_url,
        api_key,
        extra_headers: HashMap::new(),
        system_prompt: String::new(),
        messages: Vec::new(),
        tools: Vec::new(),
        authorized_tool_names: None,
        provider_options: object(&options),
        continuation: None,
        policy: cowork_inference::RequestPolicy {
            max_attempts: 1,
            ..Default::default()
        },
        turn_id: "t1".into(),
    }
}

type Event = (&'static str, Value);

fn piece(index: usize, delta: &Value) -> Event {
    (
        "contentBlockDelta",
        json!({"contentBlockIndex": index, "delta": delta}),
    )
}

fn block_end(index: usize) -> Event {
    ("contentBlockStop", json!({"contentBlockIndex": index}))
}

/// The pieces of a block: its start if it has one, what follows, and its end.
fn block(index: usize, start: &Value, deltas: &[Value]) -> Vec<Event> {
    let mut out = Vec::new();
    if !start.is_null() {
        out.push((
            "contentBlockStart",
            json!({"contentBlockIndex": index, "start": start}),
        ));
    }
    out.extend(deltas.iter().map(|d| piece(index, d)));
    out.push(block_end(index));
    out
}

async fn stream(server: &Server, events: &[Event]) -> Value {
    let bytes = events
        .iter()
        .flat_map(|(name, payload)| encode_eventstream_json_frame(name, payload).unwrap())
        .collect();
    let (sent, end) = server.step(bytes).await;
    let frames: Vec<String> = events
        .iter()
        .map(|(name, payload)| json!({*name: payload}).to_string())
        .collect();
    json!({"frames": frames, "events": sent, "end": end})
}

async fn streams(server: &Server) -> Value {
    let begin: Event = ("messageStart", json!({"role": "assistant"}));
    let stop = |reason: &str| -> Event { ("messageStop", json!({"stopReason": reason})) };
    let end: Event = (
        "metadata",
        json!({"usage": {"inputTokens": 90, "outputTokens": 42, "totalTokens": 132}, "metrics": {"latencyMs": 5}}),
    );
    let hi = json!({"text": "Hi"});
    let think = |text: &str| json!({"reasoningContent": {"text": text}});
    let signature = json!({"reasoningContent": {"signature": "sig"}});
    let hidden = json!({"reasoningContent": {"redactedContent": "aGk="}});
    let tool = json!({"toolUse": {"toolUseId": "tooluse_1", "name": "read"}});
    let input = |s: &str| json!({"toolUse": {"input": s}});
    let whole = |blocks: Vec<Event>, reason: &str| {
        [vec![begin.clone()], blocks, vec![stop(reason), end.clone()]].concat()
    };

    let mut cases: Vec<Vec<Event>> = Vec::new();
    for reason in [
        "end_turn",
        "stop_sequence",
        "tool_use",
        "max_tokens",
        "model_context_window_exceeded",
        "guardrail_intervened",
        "content_filtered",
        "malformed_tool_use",
        "something_new",
    ] {
        cases.push(whole(
            block(0, &Value::Null, std::slice::from_ref(&hi)),
            reason,
        ));
        for arguments in [
            "",
            " ",
            "{\"path\":\"x\"}",
            "{\"path\":\"x",
            "{\"path\": x}",
            "[1]",
        ] {
            cases.push(whole(block(0, &tool, &[input(arguments)]), reason));
        }
    }
    // Broken off.
    cases.push(vec![]);
    cases.push(vec![begin.clone()]);
    cases.push(whole(
        block(0, &Value::Null, std::slice::from_ref(&hi)),
        "end_turn",
    ));
    for keep in 1..5 {
        let all = whole(block(0, &tool, &[input("{\"a\":1}")]), "tool_use");
        cases.push(all[..keep].to_vec());
    }
    let unfinished = block(0, &Value::Null, std::slice::from_ref(&hi))[..1].to_vec();
    cases.push(whole(unfinished, "end_turn"));
    // No reason, no usage, and a block that ends after the reason.
    cases.push(vec![("messageStop", json!({})), end.clone()]);
    cases.push(vec![stop("end_turn")]);
    cases.push(vec![
        piece(0, &hi),
        stop("end_turn"),
        block_end(0),
        end.clone(),
    ]);
    for usage in [
        json!({"inputTokens": 5, "outputTokens": 2, "totalTokens": 7, "cacheReadInputTokens": 0, "cacheWriteInputTokens": 9}),
        json!({"inputTokens": 5, "cacheReadInputTokens": 3}),
        json!({"inputTokens": "5", "totalTokens": 100}),
        json!({}),
    ] {
        cases.push(vec![
            stop("end_turn"),
            ("metadata", json!({"usage": usage})),
        ]);
    }
    cases.push(vec![stop("end_turn"), ("metadata", json!({}))]);
    // The usage first.
    cases.push(vec![end.clone(), stop("end_turn")]);
    // Several at once, the later one first, and a start that says nothing.
    let other = json!({"toolUse": {"toolUseId": "tooluse_0", "name": "list"}});
    cases.push(whole(
        [
            block(1, &tool, &[input("{\"b\":")])[..2].to_vec(),
            block(0, &other, &[input("{\"a\":")])[..2].to_vec(),
            vec![
                piece(1, &input("1")),
                block_end(1),
                block_end(0),
                block_end(7),
            ],
        ]
        .concat(),
        "tool_use",
    ));
    cases.push(whole(block(0, &json!({"toolUse": {}}), &[]), "tool_use"));
    cases.push(whole(
        block(
            0,
            &json!({"image": {"format": "png"}}),
            std::slice::from_ref(&hi),
        ),
        "end_turn",
    ));
    cases.push(whole(
        vec![
            ("later", json!({"x": 1})),
            ("contentBlockDelta", json!({"contentBlockIndex": 0})),
        ],
        "end_turn",
    ));

    // Blocks one after the other, chosen by chance.
    let kinds = [
        (
            Value::Null,
            json!({"text": ""}),
            vec![
                hi.clone(),
                json!({"text": " there é"}),
                json!({"text": ""}),
                think("stray"),
                input("stray"),
            ],
        ),
        (
            Value::Null,
            hi.clone(),
            vec![hi.clone(), json!({"text": 3})],
        ),
        (
            Value::Null,
            think("Hm. "),
            vec![think("So"), think(""), hi.clone()],
        ),
        (Value::Null, think(""), vec![signature.clone()]),
        (Value::Null, hidden, vec![]),
        (
            tool.clone(),
            input(""),
            vec![input("{\"a\":"), input("1}"), hi.clone(), think("stray")],
        ),
        (tool, input("{\"a\":[1,"), vec![input("2]}")]),
    ];
    let mut dice = Dice(5);
    for _ in 0..250 {
        let mut blocks = Vec::new();
        for index in 0..1 + dice.roll(5) {
            let (start, first, more) = dice.pick(&kinds);
            let mut deltas = vec![first.clone()];
            deltas.extend(
                (0..dice.roll(4))
                    .filter(|_| !more.is_empty())
                    .map(|_| dice.pick(more).clone()),
            );
            // Rust keeps the last of several signatures. There is only one in practice.
            let mut signed = false;
            deltas.retain(|d| *d != signature || !std::mem::replace(&mut signed, true));
            blocks.extend(block(index, start, &deltas));
        }
        cases.push(whole(
            blocks,
            dice.pick(&["end_turn", "tool_use", "max_tokens", "stop_sequence"]),
        ));
    }

    let mut out = Vec::new();
    for events in &cases {
        out.push(stream(server, events).await);
    }
    Value::Array(out)
}

/// A frame with any headers and right checksums. The headers are in their binary form.
fn frame(headers: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&((16 + headers.len() + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(&(headers.len() as u32).to_be_bytes());
    out.extend_from_slice(&crc32fast::hash(&out).to_be_bytes());
    out.extend_from_slice(headers);
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc32fast::hash(&out).to_be_bytes());
    out
}

fn header(name: &str, value: &str) -> Vec<u8> {
    let mut out = vec![name.len() as u8];
    out.extend_from_slice(name.as_bytes());
    out.push(7);
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value.as_bytes());
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The events in `pieces`, whether the stream may end after them, and how a step ends with them.
async fn framed(server: &Server, pieces: &[Vec<u8>]) -> Value {
    let mut decoder = BedrockStreamFrameDecoder::new();
    let mut events = Vec::new();
    let mut open = false;
    for bytes in pieces {
        match decoder.push_bytes(bytes) {
            Ok(found) => {
                for e in found {
                    match e {
                        BedrockDecodedEvent::Event {
                            event_type,
                            payload,
                        } => events.push(json!({event_type: payload})),
                        BedrockDecodedEvent::Exception { .. } => {}
                    }
                }
                open = !decoder.is_empty();
            }
            Err(_) => break,
        }
    }
    let (_, end) = server.step(pieces.concat()).await;
    let pieces: Vec<String> = pieces.iter().map(|p| hex(p)).collect();
    // Only errors of the frames themselves are for this list.
    let is_ours = |e: &str| {
        e == UNREADABLE || (e.starts_with("Bedrock ") && !e.starts_with("Bedrock stream ended"))
    };
    let error = match end["error"].as_str() {
        Some(e) if is_ours(e) => end,
        _ => Value::Null,
    };
    json!({"pieces": pieces, "events": events, "open": open, "error": error})
}

async fn frames(server: &Server) -> Value {
    let text = encode_eventstream_json_frame(
        "contentBlockDelta",
        &json!({"contentBlockIndex": 0, "delta": {"text": "Grüße"}}),
    )
    .unwrap();
    let stop =
        encode_eventstream_json_frame("messageStop", &json!({"stopReason": "end_turn"})).unwrap();
    let both = [text.clone(), stop.clone()].concat();
    let one_by_one = |bytes: &[u8]| bytes.iter().map(|b| vec![*b]).collect::<Vec<_>>();
    let mut cases = vec![
        vec![],
        vec![text.clone(), stop.clone()],
        vec![both.clone()],
        one_by_one(&both),
        vec![text[..20].to_vec()],
        vec![text[..5].to_vec()],
        vec![both[..text.len() + 12].to_vec()],
    ];

    let mut kinds = Vec::new();
    for (name, tag, body) in [
        ("t", 0, vec![]),
        ("f", 1, vec![]),
        ("byte", 2, vec![0x7f]),
        ("short", 3, vec![1, 2]),
        ("int", 4, vec![0; 4]),
        ("long", 5, vec![0; 8]),
        ("bytes", 6, vec![0, 3, 1, 2, 3]),
        ("time", 8, vec![0; 8]),
        ("uuid", 9, vec![0; 16]),
    ] {
        kinds.push(name.len() as u8);
        kinds.extend_from_slice(name.as_bytes());
        kinds.push(tag);
        kinds.extend(body);
    }
    kinds.extend(header(":event-type", "metadata"));
    cases.push(vec![frame(&kinds, b"{\"usage\": {}}")]);
    cases.push(vec![frame(&header(":event-type", "ping"), b"")]);
    cases.push(vec![frame(&[], b"{}")]);
    // Damaged.
    for bad in [
        frame(&[1, b'x', 10], b"{}"),
        frame(&[1, 0xff, 0], b"{}"),
        frame(&[1, b'x', 7, 0, 1, 0xff], b"{}"),
        frame(&[1, b'x', 7, 0], b"{}"),
        frame(&[1, b'x', 9, 0, 0], b"{}"),
        frame(&[1], b"{}"),
        frame(&[5, b'x'], b"{}"),
        frame(&header(":event-type", "ping"), b"{"),
    ] {
        cases.push(vec![text.clone(), bad]);
    }
    for (size, headers) in [
        (15u32, 0u32),
        (16, 1),
        (20, 5),
        (0, 0),
        (24 * 1024 * 1024 + 1, 0),
        (u32::MAX, 0),
        (300_000, 128 * 1024 + 1),
    ] {
        let mut prelude = [size.to_be_bytes(), headers.to_be_bytes()].concat();
        prelude.extend_from_slice(&crc32fast::hash(&prelude).to_be_bytes());
        cases.push(vec![text.clone(), prelude]);
    }

    for (kind, message) in [
        ("throttlingException", "Too many requests"),
        ("serviceUnavailableException", "Try later"),
        ("internalServerException", "Oops"),
        ("modelStreamErrorException", "The model broke"),
        ("validationException", "Bad input"),
        ("somethingNew", "New"),
    ] {
        cases.push(vec![
            text.clone(),
            encode_eventstream_exception_frame(kind, message).unwrap(),
        ]);
    }
    let failed = |headers: &[(&str, &str)], payload: &str| {
        let headers: Vec<u8> = headers.iter().flat_map(|(n, v)| header(n, v)).collect();
        vec![frame(&headers, payload.as_bytes())]
    };
    let exception = [
        (":message-type", "exception"),
        (":exception-type", "validationException"),
    ];
    cases.push(failed(&exception, "{\"Message\":\"Capital\"}"));
    cases.push(failed(&exception, "{\"other\":1}"));
    cases.push(failed(&exception, "plain words"));
    cases.push(failed(&exception, ""));
    cases.push(failed(
        &[
            (":message-type", "error"),
            (":error-code", "InternalError"),
            (":error-message", "Broke"),
        ],
        "",
    ));
    cases.push(failed(&[(":message-type", "error")], ""));

    // Pieces of any size, some with a wrong byte.
    let mut dice = Dice(11);
    for _ in 0..120 {
        let mut bytes = Vec::new();
        for _ in 0..1 + dice.roll(4) {
            bytes.extend(dice.pick(&[&text, &stop]).iter());
        }
        if dice.roll(3) == 0 {
            // The last frame, because Rust forgets what came before a damaged one in the same piece.
            let last = bytes.len();
            bytes.extend(&text);
            let at = last + dice.roll(text.len());
            bytes[at] ^= 1 << dice.roll(8);
            cases.push(vec![bytes[..last].to_vec(), bytes[last..].to_vec()]);
            continue;
        }
        let mut pieces = Vec::new();
        while !bytes.is_empty() {
            let rest = bytes.split_off((1 + dice.roll(90)).min(bytes.len()));
            pieces.push(bytes);
            bytes = rest;
        }
        cases.push(pieces);
    }

    let mut out = Vec::new();
    for pieces in &cases {
        out.push(framed(server, pieces).await);
    }
    Value::Array(out)
}

/// Whose credentials a step uses and for which region. None of these asks anybody.
fn logins() -> Value {
    let config = "[default]\nregion = eu-west-1\n\n[profile work]\nregion = eu-central-1\n\n[profile bare]\n";
    let credentials = "[work]\naws_access_key_id = AKIDWORK\naws_secret_access_key = made-up\n\n[bare]\naws_access_key_id = AKIDBARE\naws_secret_access_key = made-up\naws_session_token = token\n";
    let keys = json!({"AWS_ACCESS_KEY_ID": "AKIDENV", "AWS_SECRET_ACCESS_KEY": "made-up"});
    let saved_keys = json!({"methodId": "aws_keys", "values": {"accessKeyId": "AKIDSAVED", "secretAccessKey": "made-up", "region": "sa-east-1"}});
    let cases = [
        json!({}),
        json!({"key": " k "}),
        json!({"key": " "}),
        json!({"key": "k", "options": {"region": " us-west-2 "}}),
        json!({"key": "k", "options": {"bedrock": {"region": "us-west-2"}, "region": "us-west-1"}}),
        json!({"key": "k", "env": {"AWS_DEFAULT_REGION": "ap-south-1"}}),
        json!({"key": "k", "env": {"AWS_REGION": "ap-east-1", "AWS_DEFAULT_REGION": "ap-south-1"}}),
        json!({"key": "k", "env": {"AWS_REGION": "ap-east-1"}, "saved": saved_keys}),
        json!({"key": "k", "options": {"bedrock": {"profile": "work"}}}),
        json!({"key": "k", "options": {"bedrock": {"profile": "nobody"}}}),
        json!({"key": "k", "options": {"region": "us-west-2", "profile": "work"}}),
        json!({"saved": saved_keys}),
        json!({"saved": saved_keys, "options": {"region": "us-west-2"}}),
        json!({"saved": saved_keys, "options": {"profile": "work"}}),
        json!({"env": keys}),
        json!({"env": keys, "options": {"profile": "work"}}),
        json!({"env": {"AWS_BEARER_TOKEN_BEDROCK": "token"}}),
        json!({"env": {"AWS_BEARER_TOKEN_BEDROCK": "token"}, "options": {"profile": " work "}}),
        json!({"env": {"AWS_PROFILE": "bare"}}),
        json!({"env": {"AWS_PROFILE": "nobody"}}),
        json!({"options": {"bedrock": {"profile": "work"}}}),
        json!({"options": {"bedrock": {"profile": "bare", "region": "us-west-2"}}}),
        json!({"options": {"bedrock": {"profile": "nobody"}}}),
        json!({"options": {"bedrock": {"profile": " "}}}),
        json!({"saved": {"methodId": "aws_default", "values": {"region": "sa-east-1"}}, "options": {"profile": "work"}}),
        json!({"saved": {"methodId": "aws_default", "values": {"region": "sa-east-1"}}, "env": keys}),
        json!({"saved": {"methodId": "aws_profile", "values": {"profile": "work"}}, "options": {"profile": "bare"}}),
    ];
    cases
        .iter()
        .map(|c| {
            let home = tempfile::tempdir().unwrap();
            let aws = home.path().join(".aws");
            std::fs::create_dir(&aws).unwrap();
            std::fs::write(aws.join("config"), config).unwrap();
            std::fs::write(aws.join("credentials"), credentials).unwrap();
            // Nothing may ask the metadata server.
            let mut env = HashMap::from([
                ("AWS_EC2_METADATA_DISABLED".to_string(), "true".to_string()),
                ("HOME".into(), home.path().to_string_lossy().into_owned()),
            ]);
            for (k, v) in object(&c["env"]) {
                env.insert(k, v.as_str().unwrap().into());
            }
            if let Some(saved) = c.get("saved") {
                let mut saved = saved.clone();
                saved["service"] = json!("bedrock");
                saved["mode"] = json!("credentials");
                saved["updatedAt"] = json!(TIME);
                let path = get_ai_coworker_paths(Some(home.path()), &env).connections_file;
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let store = json!({"version": 1, "updatedAt": TIME, "services": {"bedrock": saved}});
                std::fs::write(path, store.to_string()).unwrap();
            }
            let transport = BedrockConverseTransport::with_isolated_env(home.path().into(), env);
            let key = c["key"].as_str().map(str::to_owned);
            let found = match transport.resolve_auth(&step_request(c["options"].clone(), key, None)) {
                Ok(auth) => json!({
                    "method": auth.method_id, "source": auth.source, "region": auth.region,
                    "hasRegion": auth.has_configured_region, "hasProfile": auth.has_configured_profile,
                    "id": match auth.auth {
                        BedrockAuthMethod::BearerToken { .. } => Value::Null,
                        BedrockAuthMethod::SigV4 { access_key_id, .. } => json!(access_key_id),
                    },
                }),
                Err(e) => json!({"error": e.message}),
            };
            json!({"input": c, "config": config, "credentials": credentials, "found": found})
        })
        .collect()
}
