//! The Blood port (`blood/antigravity_acp`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/antigravity_acp.json` holds inputs and what Rust makes of them, and
//! `blood/antigravity_acp/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/antigravity_acp/src/lib.blood` lists it.
//!
//! Turns run against a shell script that plays Antigravity, so this needs Unix.

use futures_util::{StreamExt, stream};

use super::*;
use crate::blood_interop_shared::{Dice, check_fixture, end_json, event_json, object};
use crate::codex_app_server::DynamicToolCallOutput;

#[tokio::test]
async fn blood_antigravity_acp_cases_are_up_to_date() {
    check_fixture(
        "antigravity_acp",
        &[
            ("prompts", prompts()),
            ("efforts", efforts()),
            ("logins", logins()),
            ("resumes", resumes()),
            ("permissions", permissions().await),
            ("usages", usages()),
            ("costs", costs()),
            ("setups", setups().await),
            ("streams", streams().await),
            ("models", models()),
        ],
    );
}

fn message(id: usize, role: &str, content: Value) -> Value {
    json!({"id": format!("m{id}"), "role": role, "content": content, "createdAt": "2026-01-01T00:00:00Z"})
}

fn text(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn image(data: &str) -> Value {
    json!({"type": "media", "kind": "image", "source": {"type": "base64", "mime_type": "image/png", "data": data}})
}

fn messages_of(input: &Value) -> Vec<CanonicalMessage> {
    serde_json::from_value(input["messages"].clone()).unwrap()
}

/// Conversations of one to five messages.
fn conversations(dice: &mut Dice, count: usize) -> Vec<Vec<Value>> {
    let result = |id: &str, name: Value, parts: Value, failed: bool| json!({"type": "toolResult", "tool_call_id": id, "tool_name": name, "content": parts, "is_error": failed});
    let blocks = [
        text("Hi"),
        text("  spaces around\n"),
        text(""),
        text(" "),
        text("\"é\"\\\n\u{1f600}"),
        image("AAAA"),
        image("BBBB"),
        json!({"type": "media", "kind": "image", "source": {"type": "url", "url": "https://a.example/x.png"}}),
        json!({"type": "media", "kind": "document", "source": {"type": "base64", "mime_type": "application/pdf", "data": "CC"}}),
        json!({"type": "thinking", "text": "Hm."}),
        json!({"type": "toolCall", "id": "c1", "name": "read", "arguments": {"path": "x"}}),
        result("c1", json!("read"), json!([text("a\nb")]), false),
        result("c2", Value::Null, json!([text("no"), image("DD")]), true),
        result("c3", json!("bash"), json!([]), false),
    ];
    let roles = ["user", "assistant", "tool", "system", "developer"];
    (0..count)
        .map(|_| {
            (0..1 + dice.roll(5))
                .map(|i| {
                    let content: Vec<Value> = (0..dice.roll(4))
                        .map(|_| dice.pick(&blocks).clone())
                        .collect();
                    message(i, dice.pick(&roles), json!(content))
                })
                .collect()
        })
        .collect()
}

fn prompts() -> Value {
    let mut dice = Dice(11);
    let mut out = Vec::new();
    let mut all = conversations(&mut dice, 120);
    all.push(vec![]);
    for messages in all {
        let system = *dice.pick(&["", " ", " Be kind.\n"]);
        let input = json!({"messages": messages});
        let parsed = messages_of(&input);
        out.push(json!({
            "system": system,
            "messages": messages,
            "whole": build_acp_prompt_blocks(system, &parsed, true),
            "new": build_acp_prompt_blocks(system, &parsed, false),
        }));
    }
    Value::Array(out)
}

fn efforts() -> Value {
    let mut out = Vec::new();
    for word in [
        json!("none"),
        json!("Off"),
        json!("minimal"),
        json!("light"),
        json!(" LOW "),
        json!("medium"),
        json!("high"),
        json!("xhigh"),
        json!("max"),
        json!("dynamic"),
        json!("odd"),
        json!(""),
        json!(3),
        Value::Null,
    ] {
        for options in [
            json!({"reasoningEffort": word}),
            json!({"effort": word}),
            json!({"antigravity-acp": {"reasoningEffort": word}, "reasoningEffort": "high"}),
            json!({"antigravity-acp": {"effort": word}, "effort": "high"}),
            json!({"antigravity-acp": {"reasoningEffort": word, "effort": "high"}}),
            json!({"antigravity-acp": word, "reasoningEffort": "low", "effort": "high"}),
        ] {
            out.push(json!({"options": options, "effort": antigravity_effort(&object(&options))}));
        }
    }
    Value::Array(out)
}

fn logins() -> Value {
    let words = [
        "Authentication required",
        "agent: AUTHENTICATION REQUIRED (x)",
        "User is not authenticated.",
        "Unauthorized",
        "",
    ];
    let mapped = |m: &str| map_acp_auth_error(ProviderTransportError::protocol(m)).message;
    words
        .iter()
        .map(|m| json!({"message": m, "explained": mapped(m)}))
        .collect()
}

fn request_of(input: &Value) -> ProviderStepRequest {
    ProviderStepRequest {
        model_id: input["model"].as_str().unwrap().to_owned(),
        base_url: None,
        api_key: None,
        extra_headers: HashMap::new(),
        system_prompt: input["system"].as_str().unwrap_or_default().to_owned(),
        messages: messages_of(input),
        tools: serde_json::from_value(input.get("tools").cloned().unwrap_or(json!([]))).unwrap(),
        authorized_tool_names: serde_json::from_value(input["allowed"].clone()).unwrap(),
        provider_options: object(&input["options"]),
        continuation: serde_json::from_value(input["continuation"].clone()).unwrap(),
        policy: Default::default(),
        turn_id: "t1".to_owned(),
    }
}

fn tool(name: &str) -> Value {
    json!({"name": name, "description": format!("Does {name}."), "parameters": {"type": "object", "properties": {"a": {"type": "string"}}}})
}

/// Which session a request goes on with, after one that was the same but for one thing.
fn resumes() -> Value {
    let mut dice = Dice(12);
    let mut out = Vec::new();
    for messages in conversations(&mut dice, 90) {
        let mut before = json!({
            "model": "pro", "system": "Be kind.", "messages": messages, "tools": [tool("todoWrite")], "allowed": dice.pick(&[Value::Null, json!(["todoWrite"])]),
            "options": dice.pick(&[json!({}), json!({"reasoningEffort": "high"}), json!({"effort": "none", "cwd": "/x"}), json!({"antigravity-acp": {"effort": "low"}, "__coworkToolsDisabled": true})]),
        });
        let answer = message(
            9,
            "assistant",
            json!([text("Yes."), {"type": "thinking", "text": "Hm."}]),
        );
        before["messages"].as_array_mut().unwrap().push(answer);
        let old = request_of(&before);
        let tools = bridged_tools_fingerprint_values(&old.tools);
        let fingerprint = antigravity_fingerprint(&old, &tools, &old.messages, false);
        let mut input = before.clone();
        for i in 0..dice.roll(3) {
            let more = message(
                10 + i,
                dice.pick(&["user", "tool", "assistant"]),
                json!([text("More")]),
            );
            input["messages"].as_array_mut().unwrap().push(more);
        }
        input["continuation"] = json!({
            "provider": "antigravity-acp", "model": "pro", "sessionId": "s1", "updatedAt": "2026-01-01T00:00:00Z", "requestFingerprint": fingerprint, "sessionCostUsd": 0.5,
        });
        match dice.roll(10) {
            0 => input["model"] = json!("flash"),
            1 => input["system"] = json!("Be brief."),
            2 => input["tools"] = json!([tool("skill")]),
            3 => input["allowed"] = json!(["bash"]),
            4 => input["options"]["reasoningEffort"] = json!("max"),
            5 => input["options"]["something"] = json!("else"),
            6 => input["messages"][0]["content"] = json!([text("Changed")]),
            7 => {
                let _ = input["continuation"]
                    .as_object_mut()
                    .unwrap()
                    .remove("requestFingerprint");
            }
            _ => {}
        }
        let request = request_of(&input);
        let tools = bridged_tools_fingerprint_values(&request.tools);
        let found = resolve_resume_acp_session(&request, &tools, false);
        out.push(json!({"input": input, "fingerprint": fingerprint, "session": found.map(|f| f.0), "first_new": found.map(|f| f.1)}));
    }
    Value::Array(out)
}

struct Nobody;

#[async_trait]
impl DynamicToolHandler for Nobody {
    async fn call_tool(
        &self,
        _name: &str,
        _arguments: Map<String, Value>,
    ) -> DynamicToolCallOutput {
        unreachable!("no case calls a tool")
    }
}

/// Requests for permission. Names that are only space and nulls at a name aren't in here, because Blood goes on looking.
async fn permissions() -> Value {
    let tools = vec![
        serde_json::from_value(tool("todoWrite")).unwrap(),
        serde_json::from_value(tool("webFetch")).unwrap(),
    ];
    let bridge = HarnessMcpBridge::start(tools, Arc::new(Nobody), None)
        .await
        .unwrap();
    let lookup = bridge.lookup();
    let names = [
        "bash",
        "Run_Command",
        "view_file",
        "write_to_file",
        "replace_file_content",
        "find_by_name",
        "grep_search",
        "read_url_content",
        "web_fetch",
        "search_web",
        "WebSearch",
        "ask_user",
        "todo_write",
        "skill",
        "invoke_subagent",
        "mcp__other__x",
        "mcp__cowork__todoWrite",
        "MCP__cowork__webFetch",
        "cowork/todoWrite",
        "cowork:webFetch",
        "cowork__todoWrite",
        "mcp__cowork__nothing",
        "cowork/",
        "todoWrite",
        "something",
        " read ",
        "é",
    ];
    let kinds = [
        "execute",
        "read",
        "edit",
        "delete",
        "move",
        "search",
        "fetch",
        " Fetch ",
        "think",
        "other",
        "switch_mode",
        "",
    ];
    let mut deep = json!({"url": "https://a.example"});
    for _ in 0..20 {
        deep = json!([deep]);
    }
    let inputs = [
        json!({}),
        json!({"path": "x"}),
        json!({"command": "ls"}),
        json!({"query": "x"}),
        json!({"Url": "https://a.example"}),
        json!({"a": [{"image_urls": []}]}),
        json!({"uri_list": 1}),
        json!({"href": null}),
        json!({"curl": 1, "urls_x": 2}),
        json!({"a": deep}),
        json!("text"),
        json!([1]),
        Value::Null,
    ];
    let lists = [
        Value::Null,
        Value::Null,
        json!([]),
        json!(["bash"]),
        json!(["Read", "grep"]),
        json!(["write"]),
        json!(["edit", "glob"]),
        json!(["webSearch"]),
        json!(["webFetch", "webSearch"]),
        json!(["todoWrite"]),
        json!([" BASH ", "mcpCall"]),
        json!(["something"]),
        json!(["spawnAgent", "skill", "AskUserQuestion"]),
    ];
    let options = [
        json!([{"optionId": "a", "kind": "allow_once"}, {"optionId": "r", "kind": "reject_once"}]),
        json!([{"optionId": "aa", "kind": "allow_always"}, {"optionId": "ra", "kind": "reject_always"}]),
        json!([{"optionId": "aa", "kind": "allow_always"}]),
        json!([{"optionId": "r2", "kind": "reject_always"}, {"optionId": "a", "kind": "allow_once"}, {"optionId": "r", "kind": "reject_once"}]),
        json!([]),
        Value::Null,
    ];
    let mut dice = Dice(13);
    let mut asked = Vec::new();
    for _ in 0..700 {
        let mut call = Map::new();
        let mut params = Map::new();
        params.insert("sessionId".into(), json!("s1"));
        // The fields can be in the call or around it.
        for (keys, values) in [
            (
                &["toolName", "tool_name", "name", "name", "title", "title"][..],
                names.map(|n| json!(n)).to_vec(),
            ),
            (&["kind"][..], kinds.map(|k| json!(k)).to_vec()),
            (
                &["rawInput", "rawInput", "input", "arguments"][..],
                inputs.to_vec(),
            ),
            (
                &["toolCallId", "toolCallId", "id"][..],
                vec![json!("c1"), json!(" c2 "), json!("")],
            ),
        ] {
            let key = *dice.pick(keys);
            let value = dice.pick(&values).clone();
            match dice.roll(8) {
                0 => {}
                1 if key != "title" && key != "id" => {
                    params.insert(key.into(), value);
                }
                _ => {
                    call.insert(key.into(), value);
                }
            }
        }
        if dice.roll(3) == 0 {
            call.insert("title".into(), json!(*dice.pick(&names)));
        }
        if dice.roll(12) > 0 {
            params.insert("toolCall".into(), Value::Object(call));
        }
        params.insert("options".into(), dice.pick(&options).clone());
        let params = Value::Object(params);
        let allowed: Option<Vec<String>> =
            serde_json::from_value(dice.pick(&lists).clone()).unwrap();
        let off = dice.roll(12) == 0;
        asked.push((params, allowed, off));
    }
    // The tools of all servers come through one of Antigravity's own.
    for wrapped in [
        json!({"ServerName": "cowork", "ToolName": "todoWrite", "Arguments": {"a": 1}}),
        json!({"ServerName": "cowork", "ToolName": "todoWrite"}),
        json!({"ServerName": "cowork", "ToolName": "todoWrite", "Arguments": "text"}),
        json!({"ServerName": "cowork", "ToolName": "nothing", "Arguments": {}}),
        json!({"ServerName": "other", "ToolName": "todoWrite", "Arguments": {}}),
        json!({"ServerName": " ", "ToolName": "todoWrite", "Arguments": {}}),
        json!({"ToolName": "todoWrite"}),
        json!("text"),
    ] {
        for allowed in [
            None,
            Some(vec!["bash".to_owned()]),
            Some(vec!["mcpCall".to_owned()]),
        ] {
            for key in ["name", "toolName", "tool_name"] {
                let call = json!({key: "call_mcp_tool", "kind": "execute", "title": "todoWrite", "toolCallId": "c1", "rawInput": wrapped});
                asked.push((
                    json!({"sessionId": "s1", "toolCall": call}),
                    allowed.clone(),
                    false,
                ));
            }
        }
    }
    let mut out = Vec::new();
    for (sent, allowed, off) in asked {
        let mut message = json!({"params": sent});
        unwrap_acp_mcp_tool_call(&mut message);
        let params = message["params"].take();
        let ours = acp_bridged_tool_if_authorized(&params, false, None, Some(&lookup));
        out.push(json!({
            "params": sent, "allowed": allowed, "off": off, "ours": ours, "open": acp_permission_is_authorized(&params, off, allowed.as_deref()),
            "like": acp_permission_canonical_tools(&params), "call": acp_permission_tool_call_id(&params), "yes": select_permission_option(&params, true),
            "no": select_permission_option(&params, false),
        }));
    }
    Value::Array(out)
}

fn usages() -> Value {
    let mut out = Vec::new();
    for counts in [
        json!({"inputTokens": 5, "outputTokens": 3}),
        json!({"input_tokens": 5}),
        json!({"completionTokens": 3, "promptTokens": 0}),
        json!({"output_tokens": 7}),
        json!({"inputTokens": 100, "outputTokens": 9, "cachedReadTokens": 40, "cachedWriteTokens": 5, "totalTokens": 109}),
        json!({"inputTokens": 100, "cachedInputTokens": 40, "cached_write_tokens": 1}),
        json!({"inputTokens": 100, "cached_read_tokens": 0, "thoughtTokens": 4}),
        json!({"inputTokens": 1, "cachedTokens": 1, "reasoningTokens": 2}),
        json!({"used": 900, "size": 1000}),
        json!({"used": 900, "outputTokens": 2}),
        json!({"size": 5}),
        json!({"inputTokens": "5"}),
        json!({"inputTokens": null, "input_tokens": 4}),
        json!({"inputTokens": -1, "outputTokens": 1.5}),
        json!({"cachedReadTokens": 4}),
        json!({}),
        Value::Null,
    ] {
        for cost in [
            Value::Null,
            json!({"amount": 0.25}),
            json!({"amount": 1, "currency": "usd"}),
            json!({"amount": 1, "currency": " "}),
            json!({"amount": 1, "currency": "EUR"}),
            json!({"amount": -1}),
            json!({"amount": "1"}),
            json!({}),
        ] {
            let mut flat = object(&counts);
            let mut inside = object(&counts);
            if !cost.is_null() {
                flat.insert("cost".into(), cost.clone());
                inside.insert("cost".into(), cost.clone());
            }
            for value in [
                json!(flat),
                json!({"usage": inside}),
                json!({"usage": counts, "cost": cost}),
            ] {
                out.push(json!({"value": value, "usage": parse_acp_usage(&value)}));
            }
        }
    }
    Value::Array(out)
}

fn costs() -> Value {
    let mut out = Vec::new();
    for session in [None, Some(0.0), Some(0.25), Some(1.5)] {
        for before in [None, Some(0.0), Some(0.5), Some(1.5)] {
            let (turn, all) = acp_turn_cost_usd(session, before);
            out.push(json!({"session": session, "before": before, "turn": turn, "all": all}));
        }
    }
    Value::Array(out)
}

/// Plays Antigravity: writes down what it hears, and gives the answers that are in files.
const SCRIPT: &str = r#"
cd "$0"
while IFS= read -r line; do
  printf '%s\n' "$line" >>heard
  id=${line#*\"id\":}; id=${id%%,*}
  answer() { printf '{"jsonrpc":"2.0","id":%s,"result":' "$id"; cat "$1"; printf '}\n'; }
  case "$line" in
    *'"method":"session/new"'*|*'"method":"session/resume"'*) answer session ;;
    *'"method":"session/set_config_option"'*) answer options ;;
    *'"method":"session/prompt"'*) cat frames; answer end ;;
    *'"id":'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"agentCapabilities":{"mcpCapabilities":{"http":true}}}}\n' "$id" ;;
  esac
done
"#;

struct Played {
    events: Vec<Value>,
    result: Result<ProviderStepResult, ProviderTransportError>,
    /// The lines that the script heard.
    heard: Vec<Value>,
}

/// Runs a turn in which the program answers with `session`, `options` and `end`, and sends `frames`.
async fn play(
    input: &Value,
    session: &Value,
    options: &Value,
    frames: &[Value],
    end: &Value,
) -> Played {
    let dir = tempfile::tempdir().unwrap();
    let put = |name: &str, text: String| std::fs::write(dir.path().join(name), text).unwrap();
    put("session", session.to_string());
    put("options", options.to_string());
    put("end", end.to_string());
    put("frames", frames.iter().map(|f| format!("{f}\n")).collect());
    let mut transport = AntigravityAcpTransport::with_command_override(
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            SCRIPT.to_owned(),
            dir.path().to_string_lossy().into_owned(),
        ],
    );
    let home = dir.path().to_string_lossy().into_owned();
    transport.env_override = Some(HashMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("HOME".to_owned(), home.clone()),
        ("COWORK_HOME".to_owned(), home),
    ]));
    transport.tool_handler = Some(Arc::new(Nobody));
    let mut request = request_of(input);
    request
        .provider_options
        .insert("cwd".to_owned(), json!(dir.path()));
    let mut events = Vec::new();
    let result = transport
        .stream_step(request, &StepBudget::new(60_000, None), &mut |e| {
            events.push(event_json(&e))
        })
        .await;
    let heard = std::fs::read_to_string(dir.path().join("heard")).unwrap_or_default();
    // What isn't the same on every run or in every version.
    let real = dir.path().to_string_lossy().into_owned();
    let heard = heard
        .lines()
        .map(|line| {
            let mut v: Value = serde_json::from_str(&line.replace(&real, "/work")).unwrap();
            if v["params"]["clientInfo"].is_object() {
                v["params"]["clientInfo"]["version"] = json!("1.0");
            }
            if v["params"]["mcpServers"]
                .as_array()
                .is_some_and(|s| !s.is_empty())
            {
                v["params"]["mcpServers"] = json!(["ours"]);
            }
            json!({"method": v["method"], "params": v["params"]})
        })
        .collect();
    Played {
        events,
        result,
        heard,
    }
}

/// What is asked until the prompt. The model is always one that is offered, and nothing is asked for that the session has
/// already, because Blood does that differently.
async fn setups() -> Value {
    let option = |id: &str, category: Value, now: &str, values: Value| json!({"id": id, "category": category, "type": "select", "currentValue": now, "options": values});
    let flat =
        json!([{"value": "flash", "name": "F"}, {"value": " Pro "}, {"value": ""}, {"name": "x"}]);
    let grouped = json!([{"group": "g", "options": [{"value": "flash"}]}, {"group": "h", "options": [{"value": "Pro"}]}]);
    let levels = json!([{"value": "low"}, {"value": "High"}]);
    let old = json!({"currentModelId": "flash", "availableModels": [{"modelId": "flash"}, {"id": "Pro"}]});
    let mut cases = Vec::new();
    for options in [
        json!([
            option("m", json!("model"), "flash", flat.clone()),
            option("t", json!("thought_level"), "low", levels.clone())
        ]),
        json!([
            option("other", json!("x"), "flash", flat.clone()),
            option("model", Value::Null, "flash", grouped.clone())
        ]),
        json!([
            option("", json!("model"), "flash", flat.clone()),
            option("second", json!("model"), "flash", grouped),
            option("model", json!("y"), "flash", flat.clone())
        ]),
        json!([option("thought_level", Value::Null, "low", levels)]),
        json!([]),
        Value::Null,
    ] {
        for models in [Value::Null, old.clone()] {
            for (model, effort) in [("pro", "none"), ("Pro", "high"), ("PRO", "max")] {
                // With no option for it, Rust asks for an effort all the same.
                let has_level = options.to_string().contains("thought_level");
                let effort = if has_level { effort } else { "none" };
                cases.push((
                    json!({"sessionId": "s1", "configOptions": options, "models": models}),
                    model,
                    effort,
                ));
            }
        }
    }
    cases.push((
        json!({"sessionId": "s1", "availableModels": [{"modelId": "pro"}]}),
        "pro",
        "none",
    ));
    let modes = json!([{"value": "default"}, {"value": "accept-edits"}]);
    for (now, old_now) in [
        ("accept-edits", Value::Null),
        ("default", json!("accept-edits")),
        ("", json!("accept-edits")),
        ("", json!("default")),
    ] {
        let options = if now.is_empty() {
            json!([])
        } else {
            json!([option("m", json!("mode"), now, modes.clone())])
        };
        let old = json!({"currentModeId": old_now, "availableModes": [{"id": "default"}, {"id": "accept-edits"}]});
        cases.push((
            json!({"sessionId": "s1", "configOptions": options, "modes": old}),
            "pro",
            "none",
        ));
    }
    let cases = cases.into_iter().map(|(session, model, effort)| async move {
        let tools = if effort == "high" { json!([tool("todoWrite")]) } else { json!([]) };
        let input = json!({
            "model": model, "system": if effort == "high" { "" } else { "Be kind." }, "messages": [message(0, "user", json!([text("Hi")]))], "tools": tools,
            "options": {"reasoningEffort": effort, "__coworkToolsDisabled": effort == "max"},
        });
        let played = play(&input, &session, &json!({}), &[], &json!({})).await;
        assert!(played.result.is_ok(), "{:?}", played.result);
        let mut heard = played.heard;
        // The note about tools is another package's.
        if effort == "high" { let _ = heard.pop(); }
        json!({"input": input, "session": session, "heard": heard})
    });
    let cases: Vec<Value> = stream::iter(cases).buffered(8).collect().await;
    Value::Array(cases)
}

/// Turns. These aren't in here, because Blood does them differently: a text that begins with a line break, more than one
/// message without anything in between, an empty `rawOutput` with some `content`, a call that is `cancelled`, and a title
/// that comes after the name.
async fn streams() -> Value {
    let update = |u: Value| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": u}});
    let says = |text: &str| {
        update(
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
        )
    };
    let thinks = |text: &str| {
        update(
            json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": text}}),
        )
    };
    let pieces = [
        says("Hi"),
        says(" there\n"),
        says(""),
        says("é\u{1f600}"),
        thinks("Hm."),
        thinks(" So"),
        update(json!({"sessionUpdate": "agent_message_chunk", "text": "plain"})),
        update(json!({"type": "agent_message_chunk", "delta": "piece"})),
        update(
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "image", "data": "AA"}}),
        ),
        update(json!({"sessionUpdate": "plan", "entries": []})),
        update(json!({"sessionUpdate": "user_message_chunk", "content": {"text": "me"}})),
        update(
            json!({"sessionUpdate": "usage_update", "used": 900, "size": 1000, "cost": {"amount": 0.25, "currency": "USD"}}),
        ),
        update(
            json!({"sessionUpdate": "usage_update", "usage": {"inputTokens": 9, "outputTokens": 2, "thoughtTokens": 1}}),
        ),
        json!({"method": "session/update", "params": {"update": {"sessionUpdate": "agent_message_chunk", "text": "no session"}}}),
        json!({"method": "session/update", "params": {"sessionUpdate": "agent_message_chunk", "text": "flat"}}),
        json!({"method": "session/update", "params": {"sessionId": "other", "update": {"sessionUpdate": "agent_message_chunk", "text": "not ours"}}}),
        json!({"method": "session/other", "params": {"sessionId": "s1", "update": {"sessionUpdate": "agent_message_chunk", "text": "not news"}}}),
        json!({"method": "session/update"}),
        json!("odd"),
        json!({"id": 77, "result": "nobody asked"}),
    ];
    let ends = [
        json!({"stopReason": "end_turn"}),
        json!({"stopReason": "max_tokens"}),
        json!({"stopReason": "max_turn_requests"}),
        json!({"stopReason": "refusal"}),
        json!({"stopReason": "cancelled"}),
        json!({"stopReason": "new"}),
        json!({}),
        Value::Null,
        json!({"stopReason": "end_turn", "usage": {"inputTokens": 100, "outputTokens": 20, "cachedReadTokens": 30}, "cost": {"amount": 0.75}}),
        json!({"stopReason": "end_turn", "usage": {"inputTokens": 0, "outputTokens": 0}}),
        json!({"stopReason": "end_turn", "cost": {"amount": 2, "currency": "EUR"}}),
    ];
    let mut dice = Dice(14);
    let mut cases = Vec::new();
    for n in 0..340 {
        let mut frames: Vec<Value> = Vec::new();
        for i in 0..dice.roll(6) {
            if dice.roll(2) == 0 {
                for _ in 0..1 + dice.roll(3) {
                    frames.push(dice.pick(&pieces).clone());
                }
                continue;
            }
            // A call from its first notice to its last. Others can begin before it ends.
            let at = dice.roll(frames.len() + 1);
            let id = format!("c{i}");
            let name = *dice.pick(&[
                "run_command",
                "mcp__cowork__todoWrite",
                " cowork/todoWrite ",
                "view_file",
            ]);
            let mut first = json!({"sessionUpdate": dice.pick(&["tool_call", "tool_call_update"]), "toolCallId": id});
            match dice.roll(6) {
                0 => first["title"] = json!("Look at it"),
                1 => first["kind"] = json!("read"),
                2 => {}
                _ => first[*dice.pick(&["toolName", "name"])] = json!(name),
            }
            // In Blood a title doesn't replace a name.
            let new_name = if first["toolName"].is_string() || first["name"].is_string() {
                "toolName"
            } else {
                "title"
            };
            let mut steps = vec![first];
            for _ in 0..dice.roll(3) {
                steps.push(json!({"sessionUpdate": "tool_call_update", "toolCallId": format!(" {id} "), "status": "in_progress"}));
            }
            if dice.roll(6) > 0 {
                steps.push(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": dice.pick(&["completed", "failed"])}));
            }
            for step in &mut steps {
                if dice.roll(2) == 0 {
                    step["rawInput"] = dice
                        .pick(&[
                            json!({"a": 1}),
                            json!({"a": 2, "b": [null]}),
                            json!({}),
                            json!("words"),
                            Value::Null,
                            json!([1, 2]),
                        ])
                        .clone();
                }
                match dice.roll(4) {
                    0 => {
                        step["rawOutput"] = dice
                            .pick(&[
                                json!("done"),
                                json!({"ok": true}),
                                json!(0),
                                json!(false),
                                Value::Null,
                            ])
                            .clone()
                    }
                    1 => {
                        step["content"] = dice
                            .pick(&[
                                json!([{"type": "content"}]),
                                json!([]),
                                json!({}),
                                json!(""),
                            ])
                            .clone()
                    }
                    _ => {}
                }
            }
            if dice.roll(6) == 0 {
                steps.push(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, new_name: "late", "status": "completed", "rawInput": {"z": 1}}));
            }
            if dice.roll(9) == 0 {
                steps.push(
                    json!({"sessionUpdate": "tool_call", "toolCallId": " ", "name": "nobody"}),
                );
            }
            let mut place = at;
            for step in steps {
                frames.insert(place, update(step));
                place += 1 + dice.roll(frames.len() - place);
            }
        }
        let end = dice.pick(&ends).clone();
        let goes_on = n % 4 == 0;
        cases.push((frames, end, goes_on));
    }
    let cases = cases.into_iter().map(|(frames, end, goes_on)| async move {
        let mut input = json!({"model": "pro", "system": "Be kind.", "messages": [message(0, "user", json!([text("Hi")])), message(1, "assistant", json!([text("Yes?")])), message(2, "user", json!([text("Go on")]))], "tools": [tool("todoWrite")]});
        if goes_on {
            let mut before = request_of(&input);
            before.messages.pop();
            let tools = bridged_tools_fingerprint_values(&before.tools);
            let fingerprint = antigravity_fingerprint(&before, &tools, &before.messages, false);
            input["continuation"] = json!({"provider": "antigravity-acp", "model": "pro", "sessionId": "s1", "updatedAt": "2026-01-01T00:00:00Z", "requestFingerprint": fingerprint, "sessionCostUsd": 0.125});
        }
        let played = play(&input, &json!({"sessionId": "s1"}), &json!({}), &frames, &end).await;
        let result = played.result.unwrap();
        assert_eq!(played.heard.iter().any(|h| h["method"] == "session/resume"), goes_on);
        let mut continuation = serde_json::to_value(&result.continuation).unwrap();
        // The message has another id and time on each run, which are in the fingerprint too.
        if continuation.is_object() { continuation["updatedAt"] = Value::Null; continuation["requestFingerprint"] = Value::Null; }
        let mut done = end_json(Ok((result.assistant, result.usage)), "");
        done["message"]["id"] = json!("msg-1");
        json!({"input": input, "frames": frames, "answer": end, "events": played.events, "end": done, "continuation": continuation})
    });
    let cases: Vec<Value> = stream::iter(cases).buffered(8).collect().await;
    Value::Array(cases)
}

/// The models of a session. `blood/model_catalog` goes through these.
fn models() -> Value {
    let mut dice = Dice(9);
    let model_ids = [
        "neon",
        "neon-low",
        "neon-high",
        "neon-odd",
        "gemini-4",
        "gemini-4-medium",
        " ",
    ];
    let choice = |dice: &mut Dice, key: &str, ids: &[&str]| {
        let mut c = json!({key: dice.pick(ids)});
        if dice.roll(2) > 0 {
            c["name"] = json!(dice.pick(&["Neon", " Nice "]));
        }
        if dice.roll(3) == 0 {
            c["description"] = json!(dice.pick(&["Fast", " "]));
        }
        c
    };
    (0..200)
        .map(|_| {
            let hello = dice.pick(&[
                json!({}),
                json!({"agentCapabilities": {"promptCapabilities": {"image": true}}}),
                json!({"agentCapabilities": {"promptCapabilities": {"image": false}}}),
            ]).clone();
            let mut session = json!({"sessionId": "s"});
            if dice.roll(4) > 0 {
                let listed: Vec<Value> = (0..dice.roll(5)).map(|_| choice(&mut dice, "modelId", &model_ids)).collect();
                session["models"] = json!({"availableModels": listed});
                if dice.roll(3) > 0 {
                    session["models"]["currentModelId"] = json!(dice.pick(&model_ids));
                }
            }
            let mut settings = Vec::new();
            if dice.roll(3) > 0 {
                let options: Vec<Value> = (0..dice.roll(4)).map(|_| choice(&mut dice, "value", &["neon", "gemini-4", "other"])).collect();
                let mut setting = json!({"id": "m", "category": "model", "type": "select", "options": options});
                if dice.roll(3) > 0 {
                    setting["currentValue"] = json!(dice.pick(&["neon", "gemini-4", "gone"]));
                }
                settings.push(setting);
            }
            if dice.roll(3) > 0 {
                let mut setting = json!({"id": "e", "category": "thought_level", "type": "select", "options": [{"value": "low", "name": "Low"}, {"value": "HIGH", "name": "High"}, {"value": "odd", "name": "Odd"}]});
                if dice.roll(3) > 0 {
                    setting["currentValue"] = json!(dice.pick(&["low", "High", "odd", "max"]));
                }
                settings.push(setting);
            }
            if !settings.is_empty() || dice.roll(2) > 0 {
                session["configOptions"] = json!(settings);
            }
            let found = acp_discovered_models(&hello, &session);
            json!({"hello": hello, "session": session, "models": found})
        })
        .collect()
}
