//! The Blood port (`blood/codex_app_server`) must do the same as this file with the same input.
//!
//! `tests/fixtures/interop/codex_app_server.json` holds inputs and what Rust makes of them, and
//! `blood/codex_app_server/src/interop_tests.blood` goes through it. `shared.rs` says how to write it again.
//! What Blood does differently on purpose isn't in here. `blood/codex_app_server/src/lib.blood` lists it.
//!
//! The steps run whole, with a shell script in the place of Codex. It writes down what it is sent.

use super::*;
use crate::blood_interop_shared::{Dice, TIME, check_fixture, end_json, event_json, object};
use cowork_inference::StepBudget;
use serde_json::Map;

#[tokio::test(flavor = "multi_thread")]
async fn blood_codex_app_server_cases_are_up_to_date() {
    // They are all sent the same.
    let mut turns = run_all(turns()).await;
    for t in turns.as_array_mut().unwrap() {
        t.as_object_mut().unwrap().remove("sent");
    }
    check_fixture(
        "codex_app_server",
        &[
            ("sandboxes", sandboxes()),
            ("steps", run_all(steps()).await),
            ("resumed", run_all(resumed().await).await),
            ("turns", turns),
            ("steers", steers()),
            ("forgotten", forgotten()),
            ("asks", asks().await),
            ("connectors", connectors().await),
            ("connector_ids", connector_ids().await),
        ],
    );
}

const MODEL: &str = "gpt-5.4";
/// It has to exist, because Codex starts there.
const CWD: &str = "/usr";

/// Answers like Codex. `$1` gets what it is sent, `$2` has the notifications of the turn, and `$3` the error for
/// `thread/resume`, if there is one.
const FAKE_CODEX: &str = r#"
while read -r line; do
  id=${line#\{\"id\":}; id=${id%%,*}
  case $line in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id"; continue ;;
    *'"method":"initialized"'*) continue ;;
  esac
  printf '%s\n' "$line" >> "$1"
  case $line in
    *'"method":"thread/start"'*) printf '{"id":%s,"result":{"thread":{"id":"new"}}}\n' "$id" ;;
    *'"method":"thread/resume"'*)
      if [ -s "$3" ]; then printf '{"id":%s,"error":%s}\n' "$id" "$(cat "$3")"
      else printf '{"id":%s,"result":{"thread":{"id":"new"}}}\n' "$id"; fi ;;
    *'"method":"turn/start"'*) printf '{"id":%s,"result":{"turn":{"id":"turn"}}}\n' "$id"; cat "$2" ;;
  esac
done
"#;

struct Tools {
    context: CodexNativeToolContext,
}

#[async_trait]
impl DynamicToolHandler for Tools {
    fn native_tool_context(&self) -> CodexNativeToolContext {
        self.context.clone()
    }

    async fn call_tool(&self, name: &str, arguments: Map<String, Value>) -> DynamicToolCallOutput {
        DynamicToolCallOutput {
            parts: vec![
                cowork_inference::ToolResultPart::Text {
                    text: format!("{name} {}", Value::Object(arguments)),
                },
                cowork_inference::ToolResultPart::Media {
                    kind: MediaKind::Image,
                    source: MediaSource::Base64 {
                        mime_type: "image/png".into(),
                        data: "aGk=".into(),
                    },
                },
            ],
            is_error: name == "fails",
        }
    }

    async fn request_approval(&self, _method: &str, params: &Value) -> bool {
        params["yes"] == json!(true)
    }

    async fn request_user_input(&self, _method: &str, _params: &Value) -> Value {
        json!({"answers": {"q": {"answers": ["a"]}}})
    }
}

fn mode_of(word: &str) -> SandboxMode {
    match word {
        "ReadOnly" => SandboxMode::ReadOnly,
        "WorkspaceWrite" => SandboxMode::WorkspaceWrite,
        "DangerFullAccess" => SandboxMode::DangerFullAccess,
        other => panic!("{other}"),
    }
}

fn paths(v: &Value) -> Vec<PathBuf> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|p| PathBuf::from(p.as_str().unwrap()))
        .collect()
}

fn strings(v: &Value) -> Option<Vec<String>> {
    serde_json::from_value(v.clone()).unwrap()
}

/// Linux has no `/private/tmp`, and the file has to be the same everywhere.
fn without_private_tmp(v: &mut Value) {
    if let Some(roots) = v.get_mut("writableRoots").and_then(Value::as_array_mut) {
        roots.retain(|r| r != "/private/tmp");
    }
}

fn built_in_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Runs a step against the script, and adds to `case` what came of it: what Codex was sent, the events, the plan,
/// the end and what is stored.
async fn run(mut case: Value) -> Value {
    let input = case["input"].clone();
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    let says: String = case["says"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(file("sent"), "").unwrap();
    std::fs::write(file("says"), says).unwrap();
    let refusal = case.get("refusal").map(Value::to_string);
    std::fs::write(file("refusal"), refusal.unwrap_or_default()).unwrap();

    let mut env = HashMap::from([
        (
            "HOME".to_string(),
            dir.path().to_string_lossy().into_owned(),
        ),
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
    ]);
    if let Some(runtime) = input.get("runtime") {
        env.insert("COWORK_RUNTIME_NODE_MODULES".into(), "/r/modules".into());
        for (key, name) in [("node", "NODE"), ("python", "PYTHON")] {
            if let Some(path) = runtime[key].as_str() {
                env.insert(format!("COWORK_RUNTIME_{name}"), path.into());
            }
        }
    }
    let todos: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&todos);
    let args = ["-c", FAKE_CODEX, "codex"].map(String::from).to_vec();
    let args = args
        .into_iter()
        .chain(["sent", "says", "refusal"].map(|name| file(name).to_string_lossy().into_owned()));
    let mut transport = CodexAppServerTransport::with_env_and_bridges(
        env,
        Some(Arc::new(Tools {
            context: CodexNativeToolContext {
                has_mutation_guard: input["guarded"] == json!(true),
                writable_roots: paths(&input["roots"]),
            },
        })),
        None,
    )
    .with_built_in_dir(Some(built_in_dir()))
    .with_todos_handler(Some(Arc::new(move |list| {
        seen.lock().unwrap().push(Value::Array(list));
    })));
    transport.command_override = Some(("/bin/sh".into(), args.collect()));
    if let Some(r) = input.get("rights") {
        transport = transport.with_sandbox_restrictions(CodexSandboxRestrictions {
            mode: Some(mode_of(r["reach"].as_str().unwrap())),
            network: Some(r["network"] == json!(true)),
            yolo: Some(r["yolo"] == json!(true)),
            read_only_role: r["readOnlyRole"] == json!(true),
            target_paths: paths(&r["targetPaths"]),
        });
    }

    let model = input["model"].as_str().unwrap_or(MODEL).to_string();
    if let Some(known) = codex_model_declares_reasoning_summary(Some(&built_in_dir()), &model) {
        case["takesSummary"] = json!(known);
    }
    let mut options = object(&input["options"]);
    options.insert("cwd".into(), json!(CWD));
    let request = ProviderStepRequest {
        model_id: model,
        base_url: None,
        api_key: None,
        extra_headers: HashMap::new(),
        system_prompt: input["system"].as_str().unwrap_or("").into(),
        messages: serde_json::from_value(input["messages"].clone()).unwrap(),
        tools: serde_json::from_value(input.get("tools").cloned().unwrap_or(json!([]))).unwrap(),
        authorized_tool_names: strings(&input["allowed"]),
        provider_options: options,
        continuation: serde_json::from_value(input["stored"].clone()).unwrap(),
        policy: Default::default(),
        turn_id: "t1".into(),
    };
    let mut events = Vec::new();
    let result = transport
        .stream_step(request, &StepBudget::new(20_000, None), &mut |event| {
            events.push(event_json(&event));
        })
        .await;

    let sent: Vec<Value> = std::fs::read_to_string(file("sent"))
        .unwrap()
        .lines()
        .map(|line| {
            let mut message: Value = serde_json::from_str(line).unwrap();
            if let Some(policy) = message["params"].get_mut("sandboxPolicy") {
                without_private_tmp(policy);
            }
            json!([message["method"], message["params"]])
        })
        .collect();
    let mut stored = Value::Null;
    let read = result.map(|r| {
        stored = serde_json::to_value(&r.continuation).unwrap();
        stored["updatedAt"] = json!(TIME);
        let mut message = r.assistant;
        message.id = "msg-1".into();
        (message, r.usage)
    });
    case["sent"] = Value::Array(sent);
    case["events"] = Value::Array(events);
    case["todos"] = Value::Array(todos.lock().unwrap().clone());
    case["end"] = end_json(read, "\0");
    case["stored"] = stored;
    case
}

async fn run_all(cases: Vec<Value>) -> Value {
    let mut out = Vec::new();
    for some in cases.chunks(16) {
        let running: Vec<_> = some.iter().map(|c| tokio::spawn(run(c.clone()))).collect();
        for one in running {
            out.push(one.await.unwrap());
        }
    }
    Value::Array(out)
}

/// The policies for folders that needn't exist.
fn sandboxes() -> Value {
    let mut out = Vec::new();
    for reach in ["ReadOnly", "WorkspaceWrite", "DangerFullAccess"] {
        for bits in 0..16 {
            for (cwd, targets, roots) in [
                ("/w", json!([]), json!([])),
                (
                    "/w",
                    json!([]),
                    json!(["/out", "", "/w", "/tmp", "/out", "/tmp/x", "/tmp/"]),
                ),
                ("/tmp/w", json!([]), json!(["/up"])),
                ("/private/tmp/w", json!([]), json!([])),
                ("/tmp", json!([]), json!(["/a"])),
                ("/w", json!(["/w/a", "/w/b"]), json!(["/out"])),
                ("/w", json!(["/tmp/a/../b"]), json!([])),
                ("/w", json!(["/tmpfoo"]), json!([])),
            ] {
                let is = |bit: i32| bits & bit != 0;
                let made = resolve_codex_sandbox_and_approval_policy(&CodexSandboxNarrowingInput {
                    mode: mode_of(reach),
                    network: is(1),
                    yolo: is(2),
                    workspace_dir: cwd.into(),
                    agent_target_paths: paths(&targets),
                    read_only_role: is(4),
                    has_mutation_guard_with_dynamic_tools: is(8),
                    extra_writable_roots: paths(&roots),
                });
                let mut policy = made.turn_sandbox_policy;
                without_private_tmp(&mut policy);
                out.push(json!({
                    "cwd": cwd, "roots": roots, "guarded": is(8),
                    "rights": {"reach": reach, "network": is(1), "yolo": is(2), "readOnlyRole": is(4), "targetPaths": targets},
                    "made": {
                        "mode": made.thread_sandbox, "policy": policy, "approvals": made.approval_policy,
                        "webSearch": !made.force_disable_web_search,
                    },
                }));
            }
        }
    }
    Value::Array(out)
}

fn message(role: &str, content: Value) -> Value {
    json!({"id": format!("{role}-1"), "role": role, "content": content, "createdAt": TIME})
}

fn said(text: &str) -> Value {
    json!([{"type": "text", "text": text}])
}

fn user(text: &str) -> Value {
    message("user", said(text))
}

fn tool(name: &str) -> Value {
    json!({"name": name, "description": format!("Does {name}"), "parameters": {"type": "object"}})
}

fn all_tools() -> Value {
    Value::Array(
        [
            "bash",
            "write",
            "edit",
            "webFetch",
            "web_fetch",
            "read",
            "glob",
            "grep",
            "webSearch",
            "AskUserQuestion",
            "mcp__srv__find",
            "todoWrite",
        ]
        .map(tool)
        .to_vec(),
    )
}

fn done() -> Value {
    json!({"method": "turn/completed", "params": {"threadId": "new", "turn": {"id": "turn", "status": "completed", "items": []}}})
}

fn step(input: Value) -> Value {
    let mut input = input;
    if input.get("messages").is_none() {
        input["messages"] = json!([user("Hi")]);
    }
    json!({"input": input, "says": [done()]})
}

/// The kinds of messages there are.
fn conversations() -> Vec<Value> {
    let image = |source: Value| json!({"type": "media", "kind": "image", "source": source});
    let base64 = |mime: &str| image(json!({"type": "base64", "mime_type": mime, "data": "aGk="}));
    let url = |mime: Value| json!({"type": "url", "url": "https://a.dev/x", "mime_type": mime});
    let file = |mime: Value| json!({"type": "fileRef", "path": "/w/x y", "mime_type": mime});
    let call =
        json!({"type": "toolCall", "id": "a", "name": "read", "arguments": {"path": "/é", "n": 1}});
    let result = |content: Value| json!({"type": "toolResult", "tool_call_id": "a", "tool_name": "read", "content": content, "is_error": true});
    vec![
        json!([user(" Hi \n")]),
        json!([user("One"), user("Two")]),
        json!([user(" "), user("Two")]),
        json!([
            message("system", said("Rule")),
            user("Hi"),
            message("developer", said("More"))
        ]),
        json!([user("Hi"), message("assistant", said("Yes")), user("And?")]),
        json!([message(
            "user",
            json!([
                {"type": "text", "text": "a"}, {"type": "text", "text": "  "}, {"type": "text", "text": " b "},
                base64("image/jpeg"), base64("IMAGE/GIF"), base64("application/octet-stream"),
            ])
        )]),
        json!([message(
            "user",
            json!([image(url(Value::Null)), image(file(json!("image/png")))])
        )]),
        json!([message(
            "user",
            json!([
                {"type": "media", "kind": "document", "source": url(json!("image/webp"))},
                {"type": "media", "kind": "document", "source": url(json!("application/pdf"))},
                {"type": "media", "kind": "document", "source": file(json!("application/pdf"))},
                {"type": "media", "kind": "audio", "source": file(Value::Null)},
                {"type": "media", "kind": "video", "source": {"type": "base64", "mime_type": "video/mp4", "data": "aGk="}},
            ])
        )]),
        json!([
            user("Hi"),
            message(
                "assistant",
                json!([{"type": "thinking", "text": "Hm"}, {"type": "text", "text": "Yes"}, call])
            ),
            message(
                "tool",
                json!([result(
                    json!([{"type": "text", "text": "ok"}, {"type": "media", "kind": "image", "source": url(Value::Null)}])
                )])
            ),
            message("user", json!([base64("image/png")])),
        ]),
        json!([
            user("Hi"),
            message(
                "assistant",
                json!([
                    {"type": "providerNativeTool", "id": "n", "name": "web", "role": "call", "arguments": {"q": "x"}},
                    {"type": "providerNativeTool", "id": "n", "name": "web", "role": "result", "arguments": {}, "result": {"b": 1, "a": [2]}, "is_error": true},
                ])
            ),
            user("And?"),
        ]),
    ]
}

fn steps() -> Vec<Value> {
    let mut out: Vec<Value> = conversations()
        .into_iter()
        .map(|messages| step(json!({"messages": messages, "system": "Be brief."})))
        .collect();

    for system in [
        "",
        "One",
        "One\n\n## Shell Execution Policy\nUse sh.\n\n## Next\nTwo\n",
        "## Shell Execution Policy\nUse sh.",
        "A\r\n\r\n## Shell Execution Policy\r\nx\r\n### Sub\r\n## Next\r\n",
        "A\n## Shell Execution Policy\n## Shell Execution Policy\nB",
        "A\n ## Shell Execution Policy\nB\n## Shell Execution Policy \n",
        "A\n## Cowork Runtime\nMine",
    ] {
        for runtime in [
            json!({}),
            json!({"node": "/r/node"}),
            json!({"node": "/r/node", "python": "/r/python"}),
        ] {
            out.push(step(
                json!({"system": system, "runtime": runtime, "tools": [tool("webSearch")]}),
            ));
        }
    }

    let wide = json!({"reach": "DangerFullAccess", "network": true, "yolo": true});
    let scoped =
        json!({"reach": "WorkspaceWrite", "network": true, "targetPaths": ["/usr/a", "/usr/b"]});
    for allowed in [
        Value::Null,
        json!([]),
        json!(["read"]),
        json!([" BASH ", "Edit"]),
        json!(["write", "webSearch"]),
        json!([
            "shell",
            "write",
            "web_search",
            "read_file",
            "code_mode",
            "ask_user_question"
        ]),
        json!(["mcp__srv__find", "codeMode", "AskUserQuestion"]),
        json!(["mcpCall", "todoWrite", "view"]),
    ] {
        for rights in [None, Some(&wide), Some(&scoped)] {
            let mut input = json!({"tools": all_tools(), "allowed": allowed, "guarded": true});
            if let Some(r) = rights {
                input["rights"] = r.clone();
            }
            out.push(step(input));
        }
    }

    for options in [
        json!({"sandboxMode": "read-only"}),
        json!({"sandboxMode": "danger-full-access"}),
        json!({"sandboxNetwork": false}),
        json!({"sandboxNetwork": true, "yolo": false}),
        json!({"readOnlyRole": true}),
        json!({"readOnlyRole": "true", "yolo": "false"}),
        json!({"__coworkToolsDisabled": true, "textVerbosity": "low"}),
        json!({"codex-cli": {"codeMode": true, "webSearchMode": "live"}, "webSearchMode": "cached"}),
        json!({"codeMode": true, "webSearchMode": "cached", "textVerbosity": "high"}),
        json!({"codex-cli": {"codeMode": "yes", "webSearchMode": "always", "textVerbosity": "LOW"}}),
        json!({"codex-cli": {"codeMode": true}, "__coworkNativeToolCalling": {"codexCodeMode": false}}),
        json!({"webSearch": {"contextSize": "high", "allowedDomains": ["a.dev", "", 3], "location": {"country": "US", "region": "", "city": "X", "timezone": "Europe/Oslo", "more": 1}}}),
        json!({"webSearch": {"contextSize": "huge", "allowedDomains": [""], "location": {}}}),
        json!({"codex-cli": {"webSearch": {"location": "US"}}, "webSearch": {"contextSize": "low"}}),
        json!({"codex-cli": "x", "reasoningEffort": " High ", "reasoningSummary": "auto"}),
        json!({"reasoningEffort": "ultra", "reasoningSummary": "detailed"}),
        json!({"reasoningEffort": "none", "reasoningSummary": "concise"}),
        json!({"codex-cli": {"reasoningEffort": "xhigh", "reasoningSummary": "none"}, "reasoningEffort": "low"}),
        json!({"reasoningEffort": 3, "reasoningSummary": "Auto"}),
    ] {
        for model in [MODEL, "gpt-5.3-codex-spark", "some-model"] {
            out.push(step(json!({
                "model": model, "options": options, "rights": wide, "tools": [tool("webSearch")],
            })));
        }
    }

    let mut dice = Dice(7);
    let names = [
        "bash",
        "shell",
        "write",
        "edit",
        "read",
        "webSearch",
        "codeMode",
        "mcp__srv__find",
        "AskUserQuestion",
        "x",
    ];
    for _ in 0..120 {
        let allowed: Vec<&str> = (0..dice.roll(7)).map(|_| *dice.pick(&names)).collect();
        let targets: &[&str] =
            dice.pick(&[&[][..], &[][..], &["/usr/b", "/usr/a"][..], &["/tmp/x"][..]]);
        let coin = [true, false];
        let mut input = json!({
            "tools": all_tools(), "guarded": dice.pick(&coin), "roots": ["/var/x", "/out"],
            "rights": {
                "reach": dice.pick(&["ReadOnly", "WorkspaceWrite", "DangerFullAccess", "DangerFullAccess"]),
                "network": dice.pick(&coin), "yolo": dice.pick(&coin),
                "readOnlyRole": dice.roll(4) == 0, "targetPaths": targets,
            },
            "options": {
                "reasoningEffort": dice.pick(&["none", "low", "max", "ultra"]),
                "reasoningSummary": dice.pick(&["auto", "concise", "x"]),
                "webSearchMode": dice.pick(&["disabled", "live", "x"]),
                "codex-cli": {"codeMode": dice.pick(&coin)},
            },
            "messages": dice.pick(&conversations()),
        });
        if dice.roll(3) > 0 {
            input["allowed"] = json!(allowed);
        }
        out.push(step(input));
    }
    out
}

/// Steps after one that Rust has done, so that the fingerprint is Rust's.
async fn resumed() -> Vec<Value> {
    let rights =
        json!({"reach": "WorkspaceWrite", "network": true, "targetPaths": ["/usr/b", "/usr/a"]});
    let first = json!({
        "system": "S", "tools": all_tools(), "rights": rights, "options": {"reasoningEffort": "low"},
        "messages": [user("One")],
    });
    let mut asked = step(first.clone());
    asked["says"] = json!([
        {"method": "item/completed", "params": {"item": {"type": "agentMessage", "id": "m", "text": "Two"}}},
        done(),
    ]);
    let ran = run(asked).await;
    let answer = ran["end"]["message"].clone();
    assert_eq!(ran["stored"]["threadId"], json!("new"));

    let mut next = first;
    next["stored"] = ran["stored"].clone();
    next["messages"] = json!([
        user("One"),
        answer,
        user("Three"),
        message(
            "user",
            json!([
                {"type": "media", "kind": "image", "source": {"type": "url", "url": "https://a.dev/x"}},
            ])
        )
    ]);
    let with = |changes: Value| {
        let mut input = next.clone();
        for (key, value) in object(&changes) {
            input[key] = value;
        }
        step(input)
    };
    let mut other_id = next["messages"].clone();
    other_id[0]["id"] = json!("other");
    other_id[1]["id"] = json!("other");
    let mut out = vec![
        with(json!({})),
        with(json!({"messages": other_id})),
        // From here on something has changed.
        with(json!({"messages": [user("Zero"), answer, user("Three")]})),
        with(json!({"messages": [user("One"), message("assistant", said("Two")), user("Three")]})),
        with(json!({"messages": [user("One"), answer]})),
        with(json!({"model": "gpt-5.5"})),
        with(json!({"system": "T"})),
        with(json!({"allowed": ["bash", "write"]})),
        with(json!({"tools": [tool("webSearch")]})),
        with(json!({"options": {"reasoningEffort": "high"}})),
        with(json!({"options": {"reasoningEffort": "low", "yolo": false}})),
        with(
            json!({"rights": {"reach": "WorkspaceWrite", "network": false, "targetPaths": ["/usr/a", "/usr/b"]}}),
        ),
        with(
            json!({"rights": {"reach": "WorkspaceWrite", "network": true, "targetPaths": ["/usr/a", "/usr/b"]}}),
        ),
        with(
            json!({"rights": {"reach": "DangerFullAccess", "network": true, "targetPaths": ["/usr/a", "/usr/b"]}}),
        ),
        with(
            json!({"stored": {"provider": "codex-cli", "model": MODEL, "threadId": "new", "updatedAt": TIME}}),
        ),
        with(
            json!({"stored": {"provider": "openai", "model": MODEL, "responseId": "r", "updatedAt": TIME, "requestFingerprint": "x"}}),
        ),
    ];
    for refusal in [
        json!({"code": -32600, "message": "no rollout found for thread id new"}),
        json!({"code": -32600, "message": "It is gone", "data": {"type": "thread_not_found"}}),
        json!({"code": -32603, "message": "The disk is full"}),
    ] {
        let mut case = with(json!({}));
        case["refusal"] = refusal;
        out.push(case);
    }
    out
}

fn note(method: &str, params: Value) -> Value {
    let mut all = json!({"threadId": "new", "turnId": "turn"});
    for (key, value) in object(&params) {
        all[key] = value;
    }
    json!({"method": method, "params": all})
}

fn ended(turn: Value) -> Value {
    let mut whole = json!({"id": "turn", "items": []});
    for (key, value) in object(&turn) {
        whole[key] = value;
    }
    json!({"method": "turn/completed", "params": {"threadId": "new", "turn": whole}})
}

fn turn(mut says: Vec<Value>) -> Value {
    if says
        .last()
        .is_none_or(|last| last["method"] != "turn/completed")
    {
        says.push(done());
    }
    json!({"input": {"messages": [user("Hi")]}, "says": says})
}

fn started(item: Value) -> Value {
    note("item/started", json!({"item": item}))
}

fn finished(item: Value) -> Value {
    note("item/completed", json!({"item": item}))
}

fn raw(item: Value) -> Value {
    note("rawResponseItem/completed", json!({"item": item}))
}

fn exec(id: &str, code: &str) -> Value {
    raw(json!({"type": "custom_tool_call", "call_id": id, "name": "exec", "input": code}))
}

fn exec_output(id: &str, output: Value) -> Value {
    raw(json!({"type": "custom_tool_call_output", "call_id": id, "output": output}))
}

fn wait(id: &str, cell: &str) -> Value {
    raw(
        json!({"type": "function_call", "call_id": id, "name": "wait", "arguments": json!({"cell_id": cell}).to_string()}),
    )
}

fn wait_output(id: &str, output: Value) -> Value {
    raw(json!({"type": "function_call_output", "call_id": id, "output": output}))
}

fn counts(all: u64) -> Value {
    json!({
        "totalTokens": all * 11, "inputTokens": all * 10, "cachedInputTokens": all * 4, "cacheWriteInputTokens": all,
        "outputTokens": all, "reasoningOutputTokens": all / 2,
    })
}

fn usage(total: u64, last: u64) -> Value {
    note(
        "thread/tokenUsage/updated",
        json!({"tokenUsage": {"total": counts(total), "last": counts(last), "modelContextWindow": 9}}),
    )
}

const SCRIPTS: [&str; 24] = [
    "",
    "text('hi')",
    "await tools.webSearch({q: 'x'})",
    "tools.a(); tools.b()",
    "tools.a(); tools.b(); tools.c(); tools.a()",
    "tools['web-search'](1); tools [ \"b\" ] (2); tools['a\\'b'](3); tools[x](4)",
    "tools?.a(); tools /* c */ . // d\n b (1); tools . c",
    "// tools.a()\n/* tools.b() */ 'tools.c()' + \"tools.d()\"",
    "`${tools.a(`${tools.b({c: '}'})}`)} tools.c()`; tools.d()",
    "`\\${tools.a()} ${ {a: {b: `}`}} } ${tools.b()}`",
    "mytools.a(); tools2.b(); $tools.c(); x.tools.d(); 1tools.e()",
    "tools.a; tools.b ; tools.(); tools['']() ; tools.$x_1()",
    "'unfinished tools.a()",
    "/* unfinished tools.a()",
    "tools.exec_command({cmd: 'ls'})",
    "tools.execCommand({cmd: 'ls'}); tools.exec_command({})",
    "tools.shell_command({}); tools.webSearch({})",
    "tools.cowork_mcp__srv__find({})",
    "é = tools.é(); tools.a('é')",
    "{\"code\": \"tools.a()\"}",
    "[1]",
    "tools\n.a\n()",
    "tools.a(tools.b())",
    "`a`+`b`; tools.a(`$`, `$ {tools.b()}`)",
];

const OUTPUTS: [&str; 18] = [
    "",
    "plain",
    "cite results:\n[Rust Blog](https://blog.rust-lang.org/x.html) turn0search0\nalso turn0search0, turn0search1\nhttps://example.com/a, turn1fetch2",
    "cite https://a.dev turn0search0\r\nTitle - https://b.dev/x. TURN1Fetch2\r\n",
    "cite turn0search0 before https://a.dev",
    "cite Title: (HTTPS://a.dev/x) (http://b.dev) turn0a1turn2b3",
    "cite (http://) http:// <http://a.dev/é>x turn0a1",
    "cite [](https://a.dev) turn0a1\n[ T ](https://b.dev) turn0a2\nx] (https://c.dev turn0a3",
    "cite A – https://a.dev/a turn0a1\nB — | https://a.dev/b turn0a2",
    "cite http://a b turn0a1\nhttp://[ turn0a2\nhttps://a.dev:99999/ turn0a3",
    "no marker https://a.dev turn0search0",
    "cite https://a.dev turnsearch0 turn0search turn0 turn12search34x turnturn0a1",
    "Script running with cell ID 7",
    "Script running with cell ID 7. More",
    "script RUNNING with cell id\n  ab-c .",
    "Script running with cell ID .7 Script running with cell ID 8",
    "Script running with cell ID7",
    "cite [A [B]](https://a.dev/x) turn0a1",
];

fn text_items(text: &str) -> Value {
    json!([{"type": "inputText", "text": text}])
}

fn turns() -> Vec<Value> {
    let words = |id: &str, text: &str, phase: Value| json!({"type": "agentMessage", "id": id, "text": text, "phase": phase});
    let delta = |id: &str, text: &str| {
        note(
            "item/agentMessage/delta",
            json!({"itemId": id, "delta": text}),
        )
    };
    let thought = |text: &str| {
        note(
            "item/reasoning/summaryTextDelta",
            json!({"itemId": "r", "delta": text, "summaryIndex": 0}),
        )
    };
    let part = || {
        note(
            "item/reasoning/summaryPartAdded",
            json!({"itemId": "r", "summaryIndex": 1}),
        )
    };
    let command = |more: Value| {
        let mut item = json!({"type": "commandExecution", "id": "c", "command": "ls", "cwd": "/w", "status": "inProgress", "aggregatedOutput": null});
        for (key, value) in object(&more) {
            item[key] = value;
        }
        item
    };
    let change = json!([{"path": "/w/a", "kind": {"type": "update"}, "diff": "+x"}, {"path": "/w/b", "kind": {"type": "add"}, "diff": "y"}]);
    let mut out = vec![
        turn(vec![]),
        turn(vec![
            started(words("a", "", json!("commentary"))),
            delta("a", "I'll "),
            delta("a", "look."),
            finished(words("a", "I'll look.", json!("commentary"))),
            started(words("b", "", json!("final_answer"))),
            delta("b", "Done"),
            delta("b", ""),
            delta("b", "."),
            finished(words("b", "Done!", json!("final_answer"))),
            finished(words("b", "Again", json!(null))),
            delta("c", " more "),
            delta("d", " "),
        ]),
        turn(vec![
            finished(words("a", "Whole", json!(null))),
            finished(words("b", "", json!(null))),
            started(words("c", "", json!("odd"))),
        ]),
        turn(vec![
            thought("A"),
            part(),
            thought("B\n"),
            part(),
            thought("C\n\n"),
            part(),
            thought("D"),
            thought(""),
            delta("a", "x"),
            part(),
            thought("E"),
            note("item/reasoning/textDelta", json!({"delta": "F"})),
        ]),
        turn(vec![
            started(words("a", "", json!(null))),
            delta("a", "seen"),
            ended(
                json!({"status": "completed", "items": [words("a", "one", json!("commentary")), words("b", "two", json!(null)), words("c", "", json!(null)), words("d", " three ", json!("final_answer")), {"type": "reasoning", "id": "r"}]}),
            ),
        ]),
        turn(vec![usage(100, 100), usage(100, 100), usage(250, 150)]),
        turn(vec![usage(1000, 100), usage(1200, 200)]),
        turn(vec![
            note(
                "item/agentMessage/delta",
                json!({"itemId": "a", "delta": "no", "turnId": "other"}),
            ),
            note(
                "item/agentMessage/delta",
                json!({"itemId": "a", "delta": "no", "threadId": "other"}),
            ),
            note(
                "thread/tokenUsage/updated",
                json!({"turnId": "other", "tokenUsage": {"total": counts(9), "last": counts(9)}}),
            ),
            json!({"method": "turn/completed", "params": {"threadId": "other", "turn": {"id": "turn", "status": "failed"}}}),
            json!({"method": "turn/completed", "params": {"threadId": "new", "turn": {"id": "other", "status": "failed"}}}),
            json!({"method": "warning", "params": {"message": "x"}}),
            delta("a", "yes"),
        ]),
        turn(vec![
            note(
                "turn/plan/updated",
                json!({"explanation": null, "plan": [
                    {"step": "One", "status": "completed"}, {"step": "Two", "status": "inProgress"}, {"step": "Three", "status": "pending"}, {"step": "", "status": "pending"},
                ]}),
            ),
            note("turn/plan/updated", json!({"plan": []})),
        ]),
        turn(vec![
            thought("x"),
            started(command(json!({}))),
            started(command(json!({}))),
            note(
                "item/commandExecution/outputDelta",
                json!({"itemId": "c", "delta": "a\n"}),
            ),
            note(
                "item/commandExecution/outputDelta",
                json!({"itemId": "c", "delta": "b"}),
            ),
            finished(command(
                json!({"status": "completed", "aggregatedOutput": "a\nb"}),
            )),
        ]),
        turn(vec![
            note(
                "item/commandExecution/outputDelta",
                json!({"itemId": "c", "delta": "early"}),
            ),
            started(command(json!({}))),
            finished(command(
                json!({"status": "failed", "aggregatedOutput": "bad"}),
            )),
        ]),
        turn(vec![finished(command(json!({"status": "failed"})))]),
        turn(vec![finished(command(json!({"status": "declined"})))]),
        turn(vec![finished(command(json!({"status": "completed"})))]),
        turn(vec![
            started(
                json!({"type": "fileChange", "id": "f", "changes": [], "status": "inProgress"}),
            ),
            note(
                "item/fileChange/patchUpdated",
                json!({"itemId": "f", "changes": change}),
            ),
            finished(
                json!({"type": "fileChange", "id": "f", "changes": change, "status": "completed"}),
            ),
        ]),
        turn(vec![finished(
            json!({"type": "fileChange", "id": "f", "changes": change, "status": "declined"}),
        )]),
        turn(vec![finished(
            json!({"type": "fileChange", "id": "f", "changes": change, "status": "failed"}),
        )]),
        turn(vec![
            started(command(json!({}))),
            note(
                "error",
                json!({"error": {"message": "again"}, "willRetry": true}),
            ),
            note(
                "error",
                json!({"error": {"message": "Broken", "codexErrorInfo": "other"}, "willRetry": false}),
            ),
            ended(
                json!({"status": "failed", "error": {"message": "Broken", "codexErrorInfo": "other"}}),
            ),
        ]),
        turn(vec![
            started(command(json!({}))),
            note(
                "error",
                json!({"error": {"message": " "}, "willRetry": false}),
            ),
        ]),
    ];
    for more in [
        json!({"status": "completed", "result": {"content": [{"type": "text", "text": "ok"}]}, "error": null}),
        json!({"status": "failed", "result": null, "error": {"message": "boom"}}),
        json!({"status": "failed", "result": null, "error": null}),
    ] {
        for arguments in [json!({"q": 1}), Value::Null] {
            let mut item = json!({"type": "mcpToolCall", "id": "m", "server": "docs", "tool": "search", "arguments": arguments});
            for (key, value) in object(&more) {
                item[key] = value;
            }
            out.push(turn(vec![started(item.clone()), finished(item)]));
        }
    }
    let ours = |id: &str, tool: &str, more: Value| {
        let mut item = json!({"type": "dynamicToolCall", "id": id, "tool": tool, "arguments": {"q": "x"}, "status": "inProgress", "contentItems": null, "success": null});
        for (key, value) in object(&more) {
            item[key] = value;
        }
        item
    };
    for (success, items) in [
        (json!(true), text_items("fine")),
        (
            json!(false),
            json!([{"type": "inputText", "text": " "}, {"type": "inputText", "text": "denied"}]),
        ),
        (json!(false), json!([])),
        (json!(null), json!(null)),
    ] {
        out.push(turn(vec![
            started(ours("d", "cowork_mcp__srv__find", json!({}))),
            finished(ours(
                "d",
                "cowork_mcp__srv__find",
                json!({"status": "completed", "success": success, "contentItems": items}),
            )),
        ]));
    }
    for text in OUTPUTS {
        out.push(turn(vec![
            finished(ours(
                "d",
                "webSearch",
                json!({"success": true, "contentItems": text_items(text)}),
            )),
            exec("e", "x"),
            exec_output("e", json!(text)),
            wait("w", "7"),
            wait_output("w", json!([{"type": "input_text", "text": "over"}])),
        ]));
    }
    for listed in [
        json!([{"type": "inputText", "text": "x", "citationSources": []}]),
        json!({"citationSources": [
            {"url": "https://a.dev/", "referenceId": " turn0search3 ", "title": " A "}, {"url": "ftp://b.dev/", "referenceId": "turn0search4"},
            {"url": " https://c.dev/). ", "referenceId": "turn0search5", "title": " "}, {"url": "https://d.dev/", "referenceId": "bogus"}, 3,
        ]}),
        json!({"content": {"output": "cite https://a.dev turn0a1", "text": 4}, "result": ""}),
        json!({"value": "cite https://a.dev turn0a1", "text": "cite https://b.dev turn0a1"}),
        json!({"result": {"citationSources": [{"url": "https://a.dev", "referenceId": "turn1a1"}]}}),
        json!({"text": "", "output": "cite https://a.dev turn0a1"}),
    ] {
        out.push(turn(vec![exec("e", "x"), exec_output("e", listed)]));
    }
    for code in SCRIPTS {
        out.push(turn(vec![exec("e", code), exec_output("e", json!("ok"))]));
    }
    // A command shows on its own. Its script then doesn't, if it's clear which one that is and it does nothing else.
    for scripts in [
        vec!["tools.exec_command({})"],
        vec!["tools.exec_command({}); tools.webSearch({})"],
        vec!["tools.exec_command({})", "tools.shell_command({})"],
        vec!["tools.exec_command({})", "tools.webSearch({})"],
    ] {
        let mut says: Vec<Value> = Vec::new();
        for (i, code) in scripts.iter().enumerate() {
            says.push(exec(&format!("e{i}"), code));
        }
        let command = json!({"type": "commandExecution", "id": "c", "command": "ls", "status": "completed", "aggregatedOutput": "x"});
        says.push(started(command.clone()));
        says.push(finished(command));
        for i in 0..scripts.len() {
            says.push(exec_output(&format!("e{i}"), json!("ok")));
        }
        out.push(turn(says));
    }

    for info in [
        json!("unauthorized"),
        json!("usageLimitExceeded"),
        json!("serverOverloaded"),
        json!("rateLimitExceeded"),
        json!("internalServerError"),
        json!("contextWindowExceeded"),
        json!("other"),
        json!(null),
        json!({}),
        json!({"a": {}, "b": {}}),
        json!({"httpConnectionFailed": {"httpStatusCode": 503}}),
        json!({"httpConnectionFailed": {"httpStatusCode": null}}),
        json!({"responseStreamConnectionFailed": {"httpStatusCode": 401}}),
        json!({"responseStreamDisconnected": {"httpStatusCode": null}}),
        json!({"responseTooManyFailedAttempts": {"httpStatusCode": 429}}),
        json!({"responseTooManyFailedAttempts": {"httpStatusCode": null}}),
        json!({"activeTurnNotSteerable": {"turnKind": "review"}}),
        json!({"unauthorized": {"httpStatusCode": 403}}),
    ] {
        for text in [json!("Too bad"), json!(" "), Value::Null] {
            out.push(turn(vec![ended(
                json!({"status": "failed", "error": {"message": text, "codexErrorInfo": info}}),
            )]));
        }
    }
    out.push(turn(vec![ended(
        json!({"status": "failed", "error": null}),
    )]));
    out.push(turn(vec![
        delta("a", "x"),
        ended(json!({"status": "interrupted", "error": null})),
    ]));
    out.push(turn(vec![ended(
        json!({"status": "interrupted", "error": {"message": "Stopped"}}),
    )]));

    // Longer than the previews, with letters of two bytes.
    let long = |text: &str, count: usize| {
        note(
            "item/commandExecution/outputDelta",
            json!({"itemId": "c", "delta": text.repeat(count)}),
        )
    };
    out.push(turn(vec![
        long("x", 32_767),
        long("é", 1),
        long("é", 17_000),
        long("y", 3),
    ]));
    out.push(turn(vec![
        long("aé", 11_000),
        started(command(json!({}))),
        long("b", 9),
    ]));

    let mut dice = Dice(11);
    for _ in 0..180 {
        let mut says = Vec::new();
        for _ in 0..3 + dice.roll(16) {
            let id = *dice.pick(&["a", "b", "c"]);
            let tool = *dice.pick(&["webSearch", "cowork_mcp__srv__find", "x"]);
            let output = *dice.pick(&OUTPUTS);
            // Only commands and changes to files can be declined.
            let status = *dice.pick(&["completed", "completed", "failed", "declined"]);
            let end = if status == "declined" {
                "failed"
            } else {
                status
            };
            says.push(match dice.roll(20) {
                0 | 1 => delta(id, dice.pick(&["Hi", " ", "\n", "é"])),
                2 => started(words(id, "", json!(dice.pick(&["commentary", "final_answer"])))),
                3 => finished(words(id, dice.pick(&["", "All", " of it "]), Value::Null)),
                4 | 5 => thought(dice.pick(&["Hm", "\n", "so\n\n"])),
                6 => part(),
                7 => started(command(json!({"id": id}))),
                8 => finished(command(json!({"id": id, "status": status, "aggregatedOutput": output}))),
                9 => note("item/commandExecution/outputDelta", json!({"itemId": id, "delta": output})),
                10 => started(ours(id, tool, json!({}))),
                11 | 12 => finished(ours(id, tool, json!({"status": end, "success": end == "completed", "contentItems": text_items(output)}))),
                13 | 14 => exec(id, dice.pick(&SCRIPTS)),
                15 | 16 => exec_output(id, if dice.roll(2) == 0 { json!(output) } else { text_items(output) }),
                17 => wait(id, dice.pick(&["7", "ab-c"])),
                18 => wait_output(id, json!(output)),
                _ => note("error", json!({"error": {"message": "Oh"}, "willRetry": dice.roll(2) == 0})),
            });
        }
        out.push(turn(says));
    }
    out
}

/// What a message to a running turn becomes, or null if it has to wait.
fn steers() -> Value {
    let mut out = Vec::new();
    let mut contents: Vec<Value> = conversations()
        .iter()
        .flat_map(|c| c.as_array().unwrap().clone())
        .map(|m| m["content"].clone())
        .collect();
    contents.push(json!([]));
    for content in contents {
        let blocks: Vec<ContentBlock> = serde_json::from_value(content.clone()).unwrap();
        out.push(json!({"content": content, "input": codex_steer_input("Go", &blocks)}));
    }
    Value::Array(out)
}

fn forgotten() -> Value {
    let cases = [
        "No rollout found",
        "invalid session id",
        "thread not found: x",
        "Thread_not_found",
        "The thread has expired",
        "unknown thread",
        "thread does not exist",
        "thread does_not_exist",
        "Invalid thread",
        "thread is busy",
        "not found",
        "session expired",
        "",
    ];
    json!(
        cases
            .map(|text| json!({"message": text, "forgotten": is_invalid_codex_thread_error(text)}))
    )
}

/// Asks what is in `$1`, and writes the answers to `$2`.
const FAKE_ASKER: &str = r#"
while read -r line; do
  case $line in
    *'"method":"initialize"'*) printf '{"id":1,"result":{}}\n' ;;
    *'"method":"initialized"'*) cat "$1" ;;
    *) printf '%s\n' "$line" >> "$2" ;;
  esac
done
"#;

async fn asks() -> Value {
    let mut out = Vec::new();
    for allowed in [
        Value::Null,
        json!(["Find", "fails", "bash", "ask_user_question"]),
        json!(["edit", "mcp__srv__find"]),
        json!(["webSearch"]),
        json!([]),
    ] {
        let asked = [
            (
                "item/tool/call",
                json!({"tool": "find", "arguments": {"q": 1}}),
            ),
            ("item/tool/call", json!({"tool": "find", "arguments": 3})),
            (
                "item/tool/call",
                json!({"tool": "cowork_mcp__srv__find", "arguments": {}}),
            ),
            ("item/tool/call", json!({"tool": "fails", "arguments": {}})),
            (
                "item/commandExecution/requestApproval",
                json!({"yes": true}),
            ),
            (
                "item/commandExecution/requestApproval",
                json!({"yes": false}),
            ),
            ("item/fileChange/requestApproval", json!({"yes": true})),
            ("item/permissions/requestApproval", json!({"yes": true})),
            ("mcpServer/elicitation/request", json!({"serverName": "x"})),
            ("item/tool/requestUserInput", json!({"questions": []})),
            ("account/chatgptAuthTokens/refresh", json!({})),
        ];
        let lines: String = asked
            .iter()
            .enumerate()
            .map(|(id, (method, params))| {
                format!(
                    "{}\n",
                    json!({"id": id, "method": method, "params": params})
                )
            })
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        std::fs::write(file("asks"), lines).unwrap();
        std::fs::write(file("answers"), "").unwrap();
        let client = CodexAppServerClient::spawn_stdio_with_authorized_tools(
            "/bin/sh",
            &["-c", FAKE_ASKER, "codex", &file("asks"), &file("answers")].map(String::from),
            Path::new(CWD),
            dir.path(),
            &HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]),
            Some(Arc::new(Tools {
                context: CodexNativeToolContext::default(),
            })),
            strings(&allowed),
        )
        .await
        .unwrap();
        let mut answers: Vec<Value> = Vec::new();
        for _ in 0..500 {
            answers = std::fs::read_to_string(file("answers"))
                .unwrap()
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect();
            if answers.len() == asked.len() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        client.close().await;
        for (id, (method, params)) in asked.iter().enumerate() {
            let answer = answers.iter().find(|a| a["id"] == json!(id)).unwrap();
            out.push(json!({
                "allowed": allowed, "method": method, "params": params,
                "answer": answer["result"], "refusal": answer["error"],
            }));
        }
    }
    Value::Array(out)
}

/// Answers every request with the next line of `$1`.
const FAKE_LISTS: &str = r#"
exec 3< "$1"
while read -r line; do
  id=${line#\{\"id\":}; id=${id%%,*}
  case $line in *'"method":"initialized"'*) continue ;; *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id"; continue ;; esac
  read -r answer <&3
  printf '%s\n' "$line" >> "$2"
  printf '{"id":%s,"result":%s}\n' "$id" "$answer"
done
"#;

async fn lister(dir: &Path, answers: &[Value]) -> Arc<CodexAppServerClient> {
    let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let lines: String = answers.iter().map(|a| format!("{a}\n")).collect();
    std::fs::write(file("answers"), lines).unwrap();
    std::fs::write(file("sent"), "").unwrap();
    let args = ["-c", FAKE_LISTS, "codex", &file("answers"), &file("sent")].map(String::from);
    let env = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    CodexAppServerClient::spawn_stdio("/bin/sh", &args, Path::new(CWD), dir, &env, None)
        .await
        .unwrap()
}

fn sent_by(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("sent"))
        .unwrap()
        .lines()
        .map(|line| {
            let m: Value = serde_json::from_str(line).unwrap();
            json!([m["method"], m["params"]])
        })
        .collect()
}

async fn connectors() -> Value {
    let account = json!({"account": {"type": "chatgpt", "email": "a@b.c"}});
    let settings = json!({"config": {"apps": {"mail": {"enabled": false}, "cal": {"enabled": true}, "odd": 3}}});
    let about = |id: &str| json!({"_meta": {"connector_id": id, "connector_name": " Name ", "connector_description": "Does"}});
    let servers = |tools: Value, next: Value| json!({"data": [{"name": "s", "tools": tools, "authStatus": "oAuth"}, {"name": "empty"}], "nextCursor": next});
    let mut out = Vec::new();
    for answers in [
        json!([{"account": null, "requiresOpenaiAuth": true}]),
        json!([
            account,
            settings,
            servers(
                json!({"b": about("mail"), "a": {"_meta": {"connectorId": " cal "}}, "c": {"_meta": {}}, "d": {}}),
                Value::Null
            )
        ]),
        json!([account, {"config": {}}, servers(json!({}), json!("2")), servers(json!({"a": about("x"), "b": about("x")}), json!(" "))]),
        json!([account, settings, servers(json!({}), Value::Null), {"data": [
            {"id": "mail", "name": "Mail", "description": "D", "logoUrl": "l", "logoUrlDark": "k", "distributionChannel": "c", "installUrl": "i", "isAccessible": false, "isEnabled": true},
            {"id": " cal ", "name": " ", "isEnabled": false}, {"id": ""}, {"id": "z", "isEnabled": false},
        ], "nextCursor": "2"}, {"data": [{"id": "a", "name": "A"}], "nextCursor": null}]),
        json!([account, {"config": {}}, servers(json!({}), Value::Null), {"data": [], "nextCursor": null}]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let client = lister(dir.path(), answers.as_array().unwrap()).await;
        let event = read_openai_native_connectors("s1", dir.path(), Some(&client), true)
            .await
            .unwrap();
        client.close().await;
        let mut event = serde_json::to_value(&event).unwrap();
        // The app doesn't get this.
        for c in event["connectors"].as_array_mut().unwrap() {
            c.as_object_mut().unwrap().remove("authStatus");
        }
        out.push(json!({"answers": answers, "sent": sent_by(dir.path()), "event": event}));
    }
    Value::Array(out)
}

/// How the setting of a connector is written, or that its id can't be.
async fn connector_ids() -> Value {
    let mut out = Vec::new();
    for id in [
        "mail", " mail ", "a_b-1", "é", "", "  ", "a.b", "a b", "a\"", "a'", "[a", "a]", "a\\",
        "a\u{7f}", "a\u{85}b", "a\u{a0}b", "a\nb",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let answers = [json!({}), json!({"account": null})];
        let client = lister(dir.path(), &answers).await;
        let made = set_openai_native_connector_enabled("s1", dir.path(), &client, id, false).await;
        client.close().await;
        let sent = sent_by(dir.path());
        assert_eq!(made.is_ok(), !sent.is_empty());
        out.push(json!({"id": id, "sent": sent.first()}));
    }
    Value::Array(out)
}
