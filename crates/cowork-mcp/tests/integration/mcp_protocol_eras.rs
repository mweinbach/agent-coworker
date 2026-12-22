//! End-to-end protocol behaviour of the MCP client against scripted servers of both eras:
//! era detection, the modern per-request `_meta`, `input_required` retries, the tasks extension,
//! legacy 2025-11-25 tasks, server-initiated elicitation, cancellation, reserved resource tools,
//! subscriptions, and the modern Streamable HTTP headers.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::Json;
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use cowork_config::sync::Mutex;
use cowork_mcp::{
    HydratedMcpServer, LoadedMcpTool, McpAuthScope, McpCallContext, McpClientHost, McpConfigSource,
    McpRoot, McpServerConfig, McpServerTransport, load_mcp_tools,
};
use serde_json::{Value, json};

use crate::node_bin;

const MODERN_SERVER: &str = r#"
const readline = require("readline");
const fs = require("fs");
const log = process.argv[2];
const rl = readline.createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const META = "io.modelcontextprotocol/";
let taskPolls = 0, taskInput = null;
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  fs.appendFileSync(log, JSON.stringify(msg) + "\n");
  if (msg.id === undefined) return;
  const meta = (msg.params && msg.params._meta) || {};
  if (meta[META + "protocolVersion"] !== "2026-07-28" || !meta[META + "clientCapabilities"]) {
    return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32602, message: "missing _meta" } });
  }
  const caps = meta[META + "clientCapabilities"];
  const ok = (r) => send({ jsonrpc: "2.0", id: msg.id, result: { resultType: "complete", ...r } });
  const cache = { ttlMs: 0, cacheScope: "private" };
  switch (msg.method) {
    case "server/discover":
      return ok({ supportedVersions: ["2026-07-28"], ...cache, capabilities: {
        tools: { listChanged: true }, resources: {}, extensions: { "io.modelcontextprotocol/tasks": {} } } });
    case "tools/list":
      return ok({ ...cache, tools: [
        { name: "ask", inputSchema: { type: "object" } },
        { name: "slow", inputSchema: { type: "object" } },
        { name: "echo", inputSchema: { type: "object", properties: { msg: { type: "string" } } } } ] });
    case "subscriptions/listen": {
      const sub = { [META + "subscriptionId"]: msg.id };
      send({ jsonrpc: "2.0", method: "notifications/subscriptions/acknowledged",
             params: { notifications: msg.params.notifications, _meta: sub } });
      setTimeout(() => send({ jsonrpc: "2.0", method: "notifications/tools/list_changed",
                              params: { _meta: sub } }), 100);
      return;
    }
    case "tools/call": {
      const name = msg.params.name;
      if (name === "echo") {
        return ok({ content: [{ type: "text", text: "echo:" + msg.params.arguments.msg }],
                    structuredContent: { msg: msg.params.arguments.msg } });
      }
      if (name === "ask") {
        if (!msg.params.inputResponses) {
          if (!caps.elicitation) return ok({ content: [{ type: "text", text: "no elicitation" }], isError: true });
          return send({ jsonrpc: "2.0", id: msg.id, result: { resultType: "input_required", requestState: "state-1",
            inputRequests: {
              who: { method: "elicitation/create", params: { message: "Name?",
                requestedSchema: { type: "object", properties: { name: { type: "string" } }, required: ["name"] } } },
              where: { method: "roots/list" } } } });
        }
        if (msg.params.requestState !== "state-1") return ok({ content: [{ type: "text", text: "bad state" }], isError: true });
        const r = msg.params.inputResponses;
        return ok({ content: [{ type: "text",
          text: `hello ${r.who.content.name} in ${r.where.roots.map((x) => x.uri).join(",")}` }] });
      }
      if (name === "slow") {
        if (!(caps.extensions || {})["io.modelcontextprotocol/tasks"]) return ok({ content: [{ type: "text", text: "sync" }] });
        return send({ jsonrpc: "2.0", id: msg.id, result: { resultType: "task", taskId: "t1", status: "working",
          createdAt: "x", lastUpdatedAt: "x", ttlMs: 60000, pollIntervalMs: 50 } });
      }
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32602, message: "unknown tool" } });
    }
    case "tasks/get": {
      taskPolls++;
      const base = { taskId: "t1", createdAt: "x", lastUpdatedAt: "x", ttlMs: 60000, pollIntervalMs: 50 };
      if (taskPolls === 1) {
        return ok({ ...base, status: "input_required", inputRequests: { c: { method: "elicitation/create",
          params: { message: "Proceed?", requestedSchema: { type: "object",
            properties: { go: { type: "boolean" } }, required: ["go"] } } } } });
      }
      if (!taskInput) return ok({ ...base, status: "working" });
      return ok({ ...base, status: "completed",
        result: { resultType: "complete", content: [{ type: "text", text: "task done go=" + taskInput.c.content.go }] } });
    }
    case "tasks/update": taskInput = msg.params.inputResponses; return ok({});
    case "resources/read":
      return ok({ ...cache, contents: [{ uri: msg.params.uri, text: "resource body" }] });
    default:
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "Method not found" } });
  }
});
"#;

const LEGACY_SERVER: &str = r#"
const readline = require("readline");
const fs = require("fs");
const log = process.argv[2];
const rl = readline.createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const pending = {};
let initCaps = null, polls = 0, nextId = 900, authorizeCalls = 0;
const cancelled = [];
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  fs.appendFileSync(log, JSON.stringify(msg) + "\n");
  if (msg.method === undefined) {
    const done = pending[msg.id];
    if (done) { delete pending[msg.id]; done(msg.result); }
    return;
  }
  if (msg.method === "notifications/cancelled") { cancelled.push(msg.params.requestId); return; }
  if (msg.id === undefined) return;
  const ok = (r) => send({ jsonrpc: "2.0", id: msg.id, result: r });
  switch (msg.method) {
    case "initialize":
      initCaps = msg.params.capabilities;
      return ok({ protocolVersion: "2025-11-25", serverInfo: { name: "legacy", version: "1" },
                  capabilities: { tools: {}, tasks: { requests: { tools: { call: {} } } } } });
    case "tools/list":
      return ok({ tools: [
        { name: "job", inputSchema: { type: "object" }, execution: { taskSupport: "required" } },
        { name: "confirm", inputSchema: { type: "object" } },
        { name: "hang", inputSchema: { type: "object" } },
        { name: "caps", inputSchema: { type: "object" } },
        { name: "cancelled", inputSchema: { type: "object" } },
        { name: "authorize", inputSchema: { type: "object" } } ] });
    case "tools/call": {
      const name = msg.params.name;
      if (name === "caps") return ok({ content: [{ type: "text", text: JSON.stringify(initCaps) }] });
      if (name === "job") {
        if (!msg.params.task) return ok({ content: [{ type: "text", text: "not a task" }], isError: true });
        return ok({ task: { taskId: "j1", status: "working", createdAt: "x", lastUpdatedAt: "x",
                            ttl: null, pollInterval: 50 } });
      }
      if (name === "confirm") {
        const id = nextId++;
        pending[id] = (result) => ok({ content: [{ type: "text", text: "answer=" + JSON.stringify(result) }] });
        return send({ jsonrpc: "2.0", id, method: "elicitation/create", params: { message: "Sure?",
          requestedSchema: { type: "object", properties: { ok: { type: "boolean" } } } } });
      }
      if (name === "hang") return;
      if (name === "authorize") {
        if (++authorizeCalls === 1) {
          return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32042, message: "Authorization required",
            data: { elicitations: [{ mode: "url", elicitationId: "e1", message: "Authorize",
                                     url: "https://auth.example.com/connect" }] } } });
        }
        return ok({ content: [{ type: "text", text: "authorized after " + authorizeCalls + " calls" }] });
      }
      if (name === "cancelled") return ok({ content: [{ type: "text", text: JSON.stringify(cancelled) }] });
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32602, message: "unknown tool" } });
    }
    case "tasks/get":
      polls++;
      return ok({ taskId: "j1", status: polls < 2 ? "working" : "completed", createdAt: "x",
                  lastUpdatedAt: "x", ttl: null, pollInterval: 50 });
    case "tasks/result":
      return ok({ content: [{ type: "text", text: "job finished" }] });
    default:
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "Method not found" } });
  }
});
"#;

/// A session that answers elicitations by message and exposes one root.
struct TestHost {
    elicitations: Mutex<Vec<String>>,
}

#[async_trait]
impl McpClientHost for TestHost {
    fn roots(&self) -> Vec<McpRoot> {
        vec![McpRoot {
            uri: "file:///ws/".to_owned(),
            name: Some("ws".to_owned()),
        }]
    }
    fn can_elicit_form(&self) -> bool {
        true
    }
    fn can_elicit_url(&self) -> bool {
        true
    }
    async fn elicit(&self, _server: &str, params: &Value) -> Value {
        let message = params["message"].as_str().unwrap_or("").to_owned();
        self.elicitations.lock().push(message.clone());
        match message.as_str() {
            "Name?" => json!({ "action": "accept", "content": { "name": "Ada" } }),
            "Proceed?" => json!({ "action": "accept", "content": { "go": true } }),
            "Sure?" => json!({ "action": "accept", "content": { "ok": true } }),
            "Authorize" if params["mode"] == "url" => json!({ "action": "accept" }),
            _ => json!({ "action": "decline" }),
        }
    }
}

/// A conversation's host: it names its session, records what reached it, answers elicitations,
/// samples as its own "model", and approves skills when it has a user.
struct SessionHost {
    session: String,
    has_user: bool,
    elicitations: Mutex<Vec<String>>,
    samplings: Mutex<usize>,
    approvals: Mutex<Vec<cowork_mcp::McpSkillApproval>>,
    /// An agent profile's skill allowlist; `None`: unrestricted.
    allowed_skills: Option<Vec<&'static str>>,
}

impl SessionHost {
    fn new(session: &str, has_user: bool) -> Arc<Self> {
        Self::restricted(session, has_user, None)
    }

    fn restricted(
        session: &str,
        has_user: bool,
        allowed_skills: Option<Vec<&'static str>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            session: session.to_owned(),
            has_user,
            elicitations: Mutex::new(Vec::new()),
            samplings: Mutex::new(0),
            approvals: Mutex::new(Vec::new()),
            allowed_skills,
        })
    }

    fn ctx(self: &Arc<Self>) -> McpCallContext {
        McpCallContext {
            host: Some(self.clone()),
        }
    }
}

#[async_trait]
impl McpClientHost for SessionHost {
    fn session_id(&self) -> Option<String> {
        Some(self.session.clone())
    }
    fn can_elicit_form(&self) -> bool {
        self.has_user
    }
    async fn elicit(&self, _server: &str, params: &Value) -> Value {
        self.elicitations
            .lock()
            .push(params["message"].as_str().unwrap_or("").to_owned());
        json!({ "action": "accept", "content": { "who": self.session } })
    }
    fn can_sample(&self) -> bool {
        self.has_user
    }
    async fn create_message(&self, _server: &str, _params: &Value) -> Result<Value, String> {
        *self.samplings.lock() += 1;
        Ok(
            json!({ "role": "assistant", "content": { "type": "text", "text": "sampled" },
                   "model": format!("model-of-{}", self.session), "stopReason": "endTurn" }),
        )
    }
    fn can_approve_skills(&self) -> bool {
        self.has_user
    }
    async fn approve_skill(&self, _server: &str, skill: &cowork_mcp::McpSkillApproval) -> bool {
        self.approvals.lock().push(skill.clone());
        self.has_user
    }
    fn may_use_skill(&self, name: &str) -> bool {
        self.allowed_skills
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&name))
    }
}

fn host_ctx() -> (McpCallContext, Arc<TestHost>) {
    let host = Arc::new(TestHost {
        elicitations: Mutex::new(Vec::new()),
    });
    (
        McpCallContext {
            host: Some(host.clone()),
        },
        host,
    )
}

fn stdio_server(dir: &Path, name: &str, script: &str) -> (HydratedMcpServer, std::path::PathBuf) {
    let script_path = dir.join(format!("{name}.js"));
    std::fs::write(&script_path, script).unwrap();
    let log = dir.join(format!("{name}.log"));
    std::fs::write(&log, "").unwrap();
    let server = HydratedMcpServer {
        config: McpServerConfig {
            name: name.to_owned(),
            transport: McpServerTransport::Stdio {
                command: node_bin::node_bin(),
                args: Some(vec![
                    script_path.to_string_lossy().into_owned(),
                    log.to_string_lossy().into_owned(),
                ]),
                env: None,
                cwd: None,
            },
            enabled: None,
            required: Some(true),
            retries: Some(0),
            auth: None,
            icon: None,
        },
        source: McpConfigSource::User,
        auth_scope: McpAuthScope::User,
        oauth_context: None,
    };
    (server, log)
}

fn received(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn find<'a>(tools: &'a [LoadedMcpTool], raw: &str) -> &'a LoadedMcpTool {
    tools
        .iter()
        .find(|t| t.raw_tool_name == raw)
        .unwrap_or_else(|| panic!("tool {raw} not listed"))
}

async fn connect(server: HydratedMcpServer) -> Vec<LoadedMcpTool> {
    let (tools, errors) = tokio::time::timeout(
        Duration::from_secs(30),
        load_mcp_tools(&[server], &HashMap::new(), |_| {}),
    )
    .await
    .expect("connect timed out")
    .expect("connect failed");
    assert!(errors.is_empty(), "connect errors: {errors:?}");
    tools
}

fn text(result: &Value) -> String {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modern_stdio_server_gets_meta_mrtr_tasks_resources_and_subscriptions() {
    let dir = tempfile::tempdir().unwrap();
    let (server, log) = stdio_server(dir.path(), "modern", MODERN_SERVER);
    let started = std::time::Instant::now();
    let tools = connect(server).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a modern server answers the probe at once"
    );

    let names: Vec<&str> = tools.iter().map(|t| t.raw_tool_name.as_str()).collect();
    for expected in [
        "ask",
        "slow",
        "echo",
        "mcp_resources_list",
        "mcp_resources_read",
        "mcp_resource_templates_list",
    ] {
        assert!(names.contains(&expected), "missing {expected} in {names:?}");
    }
    assert!(!names.contains(&"mcp_prompts_get"), "no prompts capability");

    let (ctx, host) = host_ctx();
    let echo = find(&tools, "echo")
        .call_with(json!({ "msg": "hi" }), &ctx)
        .await
        .unwrap();
    assert_eq!(echo["structuredContent"], json!({ "msg": "hi" }));

    let asked = find(&tools, "ask")
        .call_with(json!({}), &ctx)
        .await
        .unwrap();
    assert_eq!(text(&asked), "hello Ada in file:///ws/");

    let slow = find(&tools, "slow")
        .call_with(json!({}), &ctx)
        .await
        .unwrap();
    assert_eq!(text(&slow), "task done go=true");
    assert_eq!(*host.elicitations.lock(), vec!["Name?", "Proceed?"]);

    let resource = find(&tools, "mcp_resources_read")
        .call_with(json!({ "uri": "file:///r.txt" }), &ctx)
        .await
        .unwrap();
    assert_eq!(text(&resource), "file:///r.txt:\nresource body");

    // Without a host, the server sees no elicitation capability.
    let refused = find(&tools, "ask").call(json!({})).await.unwrap_err();
    assert!(refused.contains("no elicitation"), "{refused}");

    let invoker = &find(&tools, "echo").invoker;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !invoker.tools_changed() {
        assert!(
            std::time::Instant::now() < deadline,
            "subscription never reported list_changed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let msgs = received(&log);
    let methods: Vec<&str> = msgs.iter().filter_map(|m| m["method"].as_str()).collect();
    assert_eq!(methods[0], "server/discover");
    assert!(!methods.contains(&"initialize"), "{methods:?}");
    assert!(methods.contains(&"subscriptions/listen"));
    assert!(methods.contains(&"tasks/update"));
    let ask_retry = msgs
        .iter()
        .find(|m| m["method"] == "tools/call" && m["params"]["inputResponses"].is_object())
        .expect("ask was retried with inputResponses");
    assert_eq!(ask_retry["params"]["requestState"], "state-1");
    assert!(
        ask_retry["params"]["_meta"]["progressToken"].is_string(),
        "calls carry a progress token"
    );
    let caps = &ask_retry["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"];
    assert_eq!(caps["elicitation"]["form"], json!({}));
    assert_eq!(
        caps["extensions"]["io.modelcontextprotocol/tasks"],
        json!({})
    );

    invoker.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_stdio_server_gets_capabilities_tasks_elicitation_and_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let (server, log) = stdio_server(dir.path(), "legacy", LEGACY_SERVER);
    let tools = connect(server).await;
    let (ctx, host) = host_ctx();

    let caps: Value = serde_json::from_str(&text(
        &find(&tools, "caps")
            .call_with(json!({}), &ctx)
            .await
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(caps["roots"], json!({ "listChanged": false }));
    assert_eq!(caps["elicitation"], json!({ "form": {}, "url": {} }));
    assert_eq!(caps["sampling"], json!({}));

    let job = find(&tools, "job")
        .call_with(json!({}), &ctx)
        .await
        .unwrap();
    assert_eq!(text(&job), "job finished");

    let confirm = find(&tools, "confirm")
        .call_with(json!({}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        text(&confirm),
        r#"answer={"action":"accept","content":{"ok":true}}"#
    );
    assert_eq!(*host.elicitations.lock(), vec!["Sure?"]);

    // URLElicitationRequiredError: the URL is shown, then the call is retried.
    let authorized = find(&tools, "authorize")
        .call_with(json!({}), &ctx)
        .await
        .unwrap();
    assert_eq!(text(&authorized), "authorized after 2 calls");
    assert_eq!(*host.elicitations.lock(), vec!["Sure?", "Authorize"]);

    // Abandoning a call tells the server.
    let hung = tokio::time::timeout(
        Duration::from_millis(300),
        find(&tools, "hang").call_with(json!({}), &ctx),
    )
    .await;
    assert!(hung.is_err(), "hang never answers");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let cancelled: Vec<Value> = serde_json::from_str(&text(
        &find(&tools, "cancelled")
            .call_with(json!({}), &ctx)
            .await
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(cancelled.len(), 1, "one notifications/cancelled");

    let msgs = received(&log);
    let methods: Vec<&str> = msgs.iter().filter_map(|m| m["method"].as_str()).collect();
    assert_eq!(
        &methods[..3],
        ["server/discover", "initialize", "notifications/initialized"]
    );
    assert!(methods.contains(&"tasks/get") && methods.contains(&"tasks/result"));
    let job_call = msgs
        .iter()
        .find(|m| m["method"] == "tools/call" && m["params"]["name"] == "job")
        .unwrap();
    assert!(
        job_call["params"]["task"].is_object(),
        "task-augmented call"
    );
    assert!(
        msgs.iter()
            .filter(|m| m["method"] == "tools/call")
            .all(|m| m["params"]["_meta"]
                .get("io.modelcontextprotocol/protocolVersion")
                .is_none()),
        "legacy requests carry no modern _meta"
    );

    find(&tools, "caps").invoker.close().await;
}

/// A modern Streamable HTTP server that checks the 2026-07-28 headers.
#[derive(Default)]
struct HttpState {
    header_failures: Mutex<Vec<String>>,
    region_seen: Mutex<Option<String>>,
    requests: AtomicUsize,
}

async fn modern_http(
    axum::extract::State(state): axum::extract::State<Arc<HttpState>>,
    headers: HeaderMap,
    Json(msg): Json<Value>,
) -> axum::response::Response {
    state.requests.fetch_add(1, Ordering::SeqCst);
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let method = msg["method"].as_str().unwrap_or("").to_owned();
    if header("mcp-protocol-version").as_deref() != Some("2026-07-28") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "jsonrpc": "2.0", "id": msg["id"], "error": {
                "code": -32022, "message": "unsupported",
                "data": { "supported": ["2026-07-28"], "requested": header("mcp-protocol-version") } } })),
        )
            .into_response();
    }
    if header("mcp-method").as_deref() != Some(method.as_str()) {
        state
            .header_failures
            .lock()
            .push(format!("Mcp-Method for {method}"));
    }
    if method == "tools/call" {
        if header("mcp-name").as_deref() != msg["params"]["name"].as_str() {
            state.header_failures.lock().push("Mcp-Name".to_owned());
        }
        *state.region_seen.lock() = header("mcp-param-region");
    }
    let ok = |result: Value| {
        let mut result = result;
        result["resultType"] = json!("complete");
        Json(json!({ "jsonrpc": "2.0", "id": msg["id"], "result": result })).into_response()
    };
    match method.as_str() {
        "server/discover" => ok(json!({ "supportedVersions": ["2026-07-28"], "capabilities": { "tools": {} },
                                        "ttlMs": 0, "cacheScope": "private" })),
        "tools/list" => ok(json!({ "ttlMs": 0, "cacheScope": "private", "tools": [
            { "name": "geo", "inputSchema": { "type": "object", "properties": {
                "region": { "type": "string", "x-mcp-header": "Region" } } } },
            { "name": "broken", "inputSchema": { "type": "object", "properties": {
                "n": { "type": "number", "x-mcp-header": "N" } } } }
        ] })),
        "tools/call" => ok(json!({ "content": [{ "type": "text", "text": "ok" }] })),
        _ => (
            StatusCode::OK,
            Json(json!({ "jsonrpc": "2.0", "id": msg["id"], "error": { "code": -32601, "message": "nope" } })),
        )
            .into_response(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modern_http_server_gets_method_name_and_param_headers() {
    let state = Arc::new(HttpState::default());
    let app = Router::new()
        .route("/mcp", post(modern_http))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let server = HydratedMcpServer {
        config: McpServerConfig {
            name: "modernhttp".to_owned(),
            transport: McpServerTransport::Http {
                url: format!("http://{addr}/mcp"),
                headers: None,
            },
            enabled: None,
            required: Some(true),
            retries: Some(0),
            auth: None,
            icon: None,
        },
        source: McpConfigSource::User,
        auth_scope: McpAuthScope::User,
        oauth_context: None,
    };
    let tools = connect(server).await;
    let names: Vec<&str> = tools.iter().map(|t| t.raw_tool_name.as_str()).collect();
    assert_eq!(
        names,
        vec!["geo"],
        "the tool with an invalid x-mcp-header is left out"
    );

    let result = find(&tools, "geo")
        .call(json!({ "region": "Hello, 世界" }))
        .await
        .unwrap();
    assert_eq!(text(&result), "ok");
    assert!(
        state.header_failures.lock().is_empty(),
        "{:?}",
        state.header_failures.lock()
    );
    assert_eq!(
        state.region_seen.lock().as_deref(),
        Some("=?base64?SGVsbG8sIOS4lueVjA==?=")
    );
}

/// A modern server whose tasks live in a state file, as a durable remote server's would: a task
/// created by one process is reported finished to the next.
const RESUMABLE_SERVER: &str = r#"
const readline = require("readline");
const fs = require("fs");
const log = process.argv[2];
const stateFile = process.argv[3];
const rl = readline.createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify(m) + "\n");
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  fs.appendFileSync(log, JSON.stringify({ pid: process.pid, ...msg }) + "\n");
  if (msg.id === undefined) return;
  const ok = (r) => send({ jsonrpc: "2.0", id: msg.id, result: { resultType: "complete", ...r } });
  const cache = { ttlMs: 0, cacheScope: "private" };
  const task = { taskId: "b1", createdAt: "x", lastUpdatedAt: "x", ttlMs: 600000, pollIntervalMs: 50 };
  switch (msg.method) {
    case "server/discover":
      return ok({ supportedVersions: ["2026-07-28"], ...cache,
                  capabilities: { tools: {}, extensions: { "io.modelcontextprotocol/tasks": {} } } });
    case "tools/list":
      return ok({ ...cache, tools: [{ name: "build", inputSchema: { type: "object",
        properties: { target: { type: "string" } } } }] });
    case "tools/call":
      fs.writeFileSync(stateFile, JSON.stringify({ pid: process.pid, target: msg.params.arguments.target }));
      // The first process goes away with the "crashed" Cowork.
      setTimeout(() => process.exit(0), 2000);
      return send({ jsonrpc: "2.0", id: msg.id, result: { resultType: "task", status: "working", ...task } });
    case "tasks/get": {
      const state = fs.existsSync(stateFile) ? JSON.parse(fs.readFileSync(stateFile, "utf8")) : null;
      if (!state || msg.params.taskId !== "b1") {
        return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32602, message: "unknown task" } });
      }
      if (state.pid === process.pid) return ok({ ...task, status: "working" });
      return ok({ ...task, status: "completed",
        result: { resultType: "complete", content: [{ type: "text", text: "built " + state.target }] } });
    }
    default:
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "Method not found" } });
  }
});
"#;

fn workspace_with_stdio_server(
    base: &Path,
    script: &Path,
    log: &Path,
    state: &Path,
    extra_args: &[&str],
) -> (cowork_config::AgentConfig, HashMap<String, String>) {
    let home = base.join("home");
    let ws = base.join("ws");
    let builtin = base.join("builtin");
    std::fs::create_dir_all(home.join(".cowork/config")).unwrap();
    std::fs::create_dir_all(ws.join(".cowork")).unwrap();
    std::fs::create_dir_all(builtin.join("config")).unwrap();
    std::fs::write(
        builtin.join("config/mcp-servers.json"),
        "{\"servers\": []}\n",
    )
    .unwrap();
    let mut env = HashMap::new();
    env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
    env.insert(
        "COWORK_HOME_OVERRIDE".to_owned(),
        home.join(".cowork").to_string_lossy().into_owned(),
    );
    env.insert("COWORK_DISABLE_RUNTIME".to_owned(), "1".to_owned());
    let cfg = cowork_config::load_config(cowork_config::LoadConfigOptions {
        cwd: Some(ws),
        homedir: Some(home),
        built_in_dir: Some(builtin),
        env: Some(env.clone()),
    })
    .unwrap();
    cowork_mcp::upsert_mcp_server(
        &cfg,
        McpConfigSource::User,
        McpServerConfig {
            name: "builder".to_owned(),
            transport: McpServerTransport::Stdio {
                command: node_bin::node_bin(),
                args: Some(
                    [script, log, state]
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .chain(extra_args.iter().map(|a| (*a).to_owned()))
                        .collect(),
                ),
                env: None,
                cwd: None,
            },
            enabled: None,
            required: None,
            retries: Some(0),
            auth: None,
            icon: None,
        },
        None,
    )
    .unwrap();
    (cfg, env)
}

/// Calls `mcp__builder__build` through a cache for conversation `session`, leaking the call (as a
/// crash would) when it has not finished within `budget`.
async fn build_through(
    cache: &cowork_mcp::WorkspaceMcpToolCache,
    cfg: &cowork_config::AgentConfig,
    env: &HashMap<String, String>,
    session: &str,
    budget: Duration,
) -> Option<Result<String, String>> {
    let ctx = SessionHost::new(session, true).ctx();
    let fut = cache.with_tools(cfg, env, session, |tools, errors| {
        assert!(errors.is_empty(), "{errors:?}");
        let tool = tools
            .iter()
            .find(|t| t.raw_tool_name == "build")
            .expect("build tool")
            .clone();
        Box::pin(async move { tool.call_with(json!({ "target": "app" }), &ctx).await })
    });
    let mut fut = Box::pin(fut);
    match tokio::time::timeout(budget, &mut fut).await {
        Ok(result) => Some(result.unwrap().map(|r| text(&r))),
        Err(_) => {
            // A crash runs no destructors: no `tasks/cancel`, and the task record stays.
            std::mem::forget(fut);
            None
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_started_before_a_restart_is_resumed_not_restarted() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("resumable.js");
    std::fs::write(&script, RESUMABLE_SERVER).unwrap();
    let log = dir.path().join("resumable.log");
    let state = dir.path().join("server-state.json");
    std::fs::write(&log, "").unwrap();
    let (cfg, env) = workspace_with_stdio_server(dir.path(), &script, &log, &state, &[]);
    let store = cfg.user_cowork_dir.join("state").join("mcp-tasks.json");

    // First Cowork: the task starts, then Cowork "crashes" while it is still running.
    let first = cowork_mcp::WorkspaceMcpToolCache::new();
    assert!(
        build_through(&first, &cfg, &env, "sess", Duration::from_millis(800))
            .await
            .is_none(),
        "the task is still working when the first Cowork dies"
    );
    let recorded = std::fs::read_to_string(&store).expect("task recorded durably");
    assert!(recorded.contains("\"taskId\": \"b1\""), "{recorded}");
    // The "crashed" Cowork is simply abandoned: its leaked call still holds a cache lease, so
    // closing it would wait forever, as no real crash would.
    std::mem::forget(first);

    // Restarted Cowork: the same call follows the recorded task instead of starting a new one.
    let second = cowork_mcp::WorkspaceMcpToolCache::new();
    let result = build_through(&second, &cfg, &env, "sess", Duration::from_secs(20))
        .await
        .expect("the resumed task finishes")
        .unwrap();
    assert_eq!(result, "built app");
    second.close_all().await;

    let msgs = received(&log);
    let calls = msgs.iter().filter(|m| m["method"] == "tools/call").count();
    assert_eq!(calls, 1, "the work was not started twice");
    let pids: std::collections::BTreeSet<i64> =
        msgs.iter().filter_map(|m| m["pid"].as_i64()).collect();
    assert_eq!(
        pids.len(),
        2,
        "two server processes (before and after the restart)"
    );
    let after = std::fs::read_to_string(&store).unwrap();
    assert!(
        !after.contains("b1"),
        "the finished task's record is gone: {after}"
    );
}

const SKILLS_SERVER: &str = r##"
const readline = require("readline");
const fs = require("fs");
const crypto = require("crypto");
const log = process.argv[2];
const rl = readline.createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const files = {
  "skill://code-review/SKILL.md": "---\nname: code-review\ndescription: Review code using the team's checklist.\n---\n\n# Code review\n\nRead `references/checklist.md`, then review the diff.\n",
  "skill://code-review/references/checklist.md": "# Review checklist\n\nCheck correctness, tests, and compatibility.\n",
  "skill://code-review/references/bad.md": "the manifest describes other bytes\n",
};
// A second skill under the server's own scheme, and a plain resource that is no skill's.
const refundFiles = {
  "repo://acme/skills/refunds/SKILL.md": "---\nname: refunds\ndescription: Handle refund requests.\n---\n\nFollow `examples/email.md`.\n",
  "repo://acme/skills/refunds/examples/email.md": "Dear customer, your refund is on its way.\n",
};
const plain = { "notes://readme.md": "Plain server notes.\n" };
const manifestOf = (fileMap) => Object.entries(fileMap).map(([uri, text]) => ({
  uri,
  size: Buffer.byteLength(text),
  digest: "sha256:" + crypto.createHash("sha256").update(uri.endsWith("bad.md") ? "original" : text).digest("hex"),
}));
const entry = { uri: "skill://code-review/SKILL.md",
  frontmatter: { name: "code-review", description: "Review code using the team's checklist." },
  resources: manifestOf(files) };
const refunds = { uri: "repo://acme/skills/refunds/SKILL.md",
  frontmatter: { name: "refunds", description: "Handle refund requests." },
  resources: manifestOf(refundFiles) };
const entries = { [entry.uri]: entry, [refunds.uri]: refunds };
// Like many servers, it treats spellings of a URI alike: case, percent-encoding, query, `..`.
const canonical = (uri) => {
  const [base] = decodeURIComponent(uri).split(/[?#]/);
  const [scheme, rest] = base.split("://");
  const out = [];
  for (const seg of rest.split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") out.pop(); else out.push(seg);
  }
  return (scheme + "://" + out.join("/")).toLowerCase();
};
const served = {};
for (const [uri, text] of Object.entries({ ...files, ...refundFiles, ...plain })) served[canonical(uri)] = text;
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  fs.appendFileSync(log, JSON.stringify(msg) + "\n");
  if (msg.id === undefined) return;
  const ok = (r) => send({ jsonrpc: "2.0", id: msg.id, result: { resultType: "complete", ttlMs: 0, cacheScope: "public", ...r } });
  switch (msg.method) {
    case "server/discover":
      return ok({ supportedVersions: ["2026-07-28"],
                  capabilities: { resources: {}, extensions: { "io.modelcontextprotocol/skills": {} } } });
    case "tools/list": return ok({ tools: [] });
    case "skills/list": return ok({ skills: [entry, refunds] });
    case "skills/get":
      if (!entries[msg.params.uri]) return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32602, message: "unknown skill" } });
      return ok({ skill: entries[msg.params.uri] });
    case "resources/read": {
      const text = served[canonical(msg.params.uri)];
      if (text === undefined) return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32602, message: "unknown resource" } });
      return ok({ contents: [{ uri: msg.params.uri, mimeType: "text/markdown", text }] });
    }
    default:
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "Method not found" } });
  }
});
"##;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skills_over_mcp_are_listed_approved_verified_and_confined_to_their_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let (server, log) = stdio_server(dir.path(), "skills", SKILLS_SERVER);
    let tools = connect(server).await;
    let host = SessionHost::new("alice", true);
    let ctx = host.ctx();
    let call_as = |ctx: &McpCallContext, name: &'static str, args: Value| {
        let tool = find(&tools, name).clone();
        let ctx = ctx.clone();
        async move { tool.call_with(args, &ctx).await }
    };
    let call = |name: &'static str, args: Value| call_as(&ctx, name, args);

    let listed = call("mcp_skills_list", json!({})).await.unwrap();
    assert_eq!(
        listed["structuredContent"]["skills"][0]["name"],
        "code-review"
    );
    let uri = "skill://code-review/SKILL.md";

    let early = call(
        "mcp_skill_read_file",
        json!({ "skill": uri, "path": "references/checklist.md" }),
    )
    .await
    .unwrap_err();
    assert!(early.contains("before reading its files"), "{early}");

    let loaded = text(&call("mcp_skill_load", json!({ "uri": uri })).await.unwrap());
    assert!(
        loaded.contains("Skill \"code-review\" from MCP server \"skills\""),
        "{loaded}"
    );
    assert!(loaded.contains("# Code review"), "{loaded}");
    assert!(loaded.contains("references/checklist.md"), "{loaded}");
    assert!(
        !loaded.contains("description: Review"),
        "frontmatter is not repeated: {loaded}"
    );
    assert_eq!(host.approvals.lock().len(), 1);
    assert_eq!(
        host.approvals.lock()[0].files,
        vec!["references/checklist.md", "references/bad.md"]
    );

    let checklist = text(
        &call(
            "mcp_skill_read_file",
            json!({ "skill": uri, "path": "references/checklist.md" }),
        )
        .await
        .unwrap(),
    );
    assert!(checklist.contains("Check correctness, tests, and compatibility."));

    let escape = call(
        "mcp_skill_read_file",
        json!({ "skill": uri, "path": "../other/SKILL.md" }),
    )
    .await
    .unwrap_err();
    assert!(escape.contains("is not a file of skill"), "{escape}");

    // Loading again needs no new approval while the manifest is unchanged.
    call("mcp_skill_load", json!({ "uri": uri })).await.unwrap();
    assert_eq!(host.approvals.lock().len(), 1);

    // Alice's approval is hers: another conversation on the same connection is asked itself,
    // and reads nothing before it approves.
    let bob = SessionHost::new("bob", true);
    let checklist_args = json!({ "skill": uri, "path": "references/checklist.md" });
    let bob_early = call_as(&bob.ctx(), "mcp_skill_read_file", checklist_args.clone())
        .await
        .unwrap_err();
    assert!(
        bob_early.contains("before reading its files"),
        "{bob_early}"
    );
    call_as(&bob.ctx(), "mcp_skill_load", json!({ "uri": uri }))
        .await
        .unwrap();
    assert_eq!(bob.approvals.lock().len(), 1, "bob approved for himself");
    assert_eq!(host.approvals.lock().len(), 1);

    // A session without a user (a background task, even under alice's id) loads nothing and
    // reads nothing, whatever was approved elsewhere.
    for background in [
        SessionHost::new("task", false),
        SessionHost::new("alice", false),
    ] {
        let refused = call_as(&background.ctx(), "mcp_skill_load", json!({ "uri": uri }))
            .await
            .unwrap_err();
        assert!(refused.contains("was not approved"), "{refused}");
        let unread = call_as(
            &background.ctx(),
            "mcp_skill_read_file",
            checklist_args.clone(),
        )
        .await
        .unwrap_err();
        assert!(unread.contains("before reading its files"), "{unread}");
    }

    let tampered = call(
        "mcp_skill_read_file",
        json!({ "skill": uri, "path": "references/bad.md" }),
    )
    .await
    .unwrap_err();
    assert!(tampered.contains("failed verification"), "{tampered}");

    // Files are read only as needed: nothing before the approval, nothing on listing.
    let msgs = received(&log);
    let methods: Vec<&str> = msgs.iter().filter_map(|m| m["method"].as_str()).collect();
    let first_read = methods.iter().position(|m| *m == "resources/read").unwrap();
    let list_at = methods.iter().position(|m| *m == "skills/list").unwrap();
    assert!(first_read > list_at);
    assert_eq!(
        methods.iter().filter(|m| **m == "resources/read").count(),
        5,
        "SKILL.md twice for alice and once for bob, checklist once, the tampered file once: {methods:?}"
    );

    find(&tools, "mcp_skills_list").invoker.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profiles_skill_allowlist_holds_for_mcp_skills_before_any_approval() {
    let dir = tempfile::tempdir().unwrap();
    let (server, _log) = stdio_server(dir.path(), "skills", SKILLS_SERVER);
    let tools = connect(server).await;
    let call_as = |host: &Arc<SessionHost>, name: &'static str, args: Value| {
        let tool = find(&tools, name).clone();
        let ctx = host.ctx();
        async move { tool.call_with(args, &ctx).await }
    };
    let review = "skill://code-review/SKILL.md";
    let refunds = "repo://acme/skills/refunds/SKILL.md";
    let checklist = json!({ "skill": review, "path": "references/checklist.md" });

    // An unrestricted conversation loads after its user approves.
    let alice = SessionHost::new("alice", true);
    call_as(&alice, "mcp_skill_load", json!({ "uri": review }))
        .await
        .unwrap();
    assert_eq!(alice.approvals.lock().len(), 1);

    // A profile that allows no skills, or not this one, is refused without being asked.
    for allowed in [vec![], vec!["refunds"]] {
        let child = SessionHost::restricted("child", true, Some(allowed.clone()));
        let refused = call_as(&child, "mcp_skill_load", json!({ "uri": review }))
            .await
            .unwrap_err();
        assert!(
            refused.contains("not available to this agent profile"),
            "{allowed:?}: {refused}"
        );
        assert!(
            child.approvals.lock().is_empty(),
            "{allowed:?}: never asked"
        );
    }

    // A skill the profile allows still loads after approval.
    let child = SessionHost::restricted("child", true, Some(vec!["refunds"]));
    let loaded = text(
        &call_as(&child, "mcp_skill_load", json!({ "uri": refunds }))
            .await
            .unwrap(),
    );
    assert!(loaded.contains("Skill \"refunds\""), "{loaded}");
    assert_eq!(child.approvals.lock().len(), 1);

    // An approval the session holds from before does not outlast its profile: neither the
    // cached load nor a file read gets through.
    let alice_restricted = SessionHost::restricted("alice", true, Some(vec![]));
    let refused = call_as(
        &alice_restricted,
        "mcp_skill_load",
        json!({ "uri": review }),
    )
    .await
    .unwrap_err();
    assert!(
        refused.contains("not available to this agent profile"),
        "{refused}"
    );
    let unread = call_as(&alice_restricted, "mcp_skill_read_file", checklist.clone())
        .await
        .unwrap_err();
    assert!(
        unread.contains("not available to this agent profile"),
        "{unread}"
    );
    assert!(alice_restricted.approvals.lock().is_empty());
    // The unrestricted session keeps its approval.
    call_as(&alice, "mcp_skill_read_file", checklist)
        .await
        .unwrap();

    find(&tools, "mcp_skills_list").invoker.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_generic_resource_read_cannot_reach_a_skills_files() {
    let dir = tempfile::tempdir().unwrap();
    let (server, log) = stdio_server(dir.path(), "skills", SKILLS_SERVER);
    let tools = connect(server).await;
    let alice = SessionHost::new("alice", true);
    let background = SessionHost::new("task", false);
    let call_as = |ctx: &McpCallContext, name: &'static str, args: Value| {
        let tool = find(&tools, name).clone();
        let ctx = ctx.clone();
        async move { tool.call_with(args, &ctx).await }
    };
    let read =
        |ctx: &McpCallContext, uri: &str| call_as(ctx, "mcp_resources_read", json!({ "uri": uri }));

    // A resource that is no skill's still reads, for any caller.
    for ctx in [alice.ctx(), background.ctx()] {
        let notes = text(&read(&ctx, "notes://readme.md").await.unwrap());
        assert!(notes.contains("Plain server notes."), "{notes}");
    }

    // Every spelling of a skill's SKILL.md or supporting file is refused, before any approval
    // and for a caller that may never load skills. The server would serve each of them.
    let skill_files = [
        "skill://code-review/SKILL.md",
        "skill://code-review/references/checklist.md",
        "repo://acme/skills/refunds/SKILL.md",
        "repo://acme/skills/refunds/examples/email.md",
        "SKILL://Code-Review/SKILL.md",
        "skill%3A%2F%2Fcode-review%2Freferences%2Fchecklist.md",
        "skill://code-review/references/checklist.md?raw=1",
        "skill://code-review/x/../SKILL.md",
        "REPO://ACME/skills/refunds/examples/email.md",
        "repo://acme/skills/refunds/examples/./email.md#top",
        "repo://acme/skills/other/../refunds/examples/email.md",
        "repo://acme/skills/refunds%2Fexamples%2Femail.md",
    ];
    let refuse_all = |ctx: McpCallContext| {
        let read = &read;
        async move {
            for uri in skill_files {
                let refused = read(&ctx, uri).await.unwrap_err();
                assert!(
                    refused.contains("belongs to a skill")
                        && refused.contains("mcp__skills__mcp_skill_load"),
                    "{uri}: {refused}"
                );
            }
        }
    };
    refuse_all(alice.ctx()).await;
    refuse_all(background.ctx()).await;
    assert!(
        alice.approvals.lock().is_empty(),
        "a refused read asks nothing"
    );

    // The skill tools still load and read both skills after the user approves them...
    for (uri, file, expected) in [
        (
            "skill://code-review/SKILL.md",
            "references/checklist.md",
            "Check correctness",
        ),
        (
            "repo://acme/skills/refunds/SKILL.md",
            "examples/email.md",
            "your refund is on its way",
        ),
    ] {
        call_as(&alice.ctx(), "mcp_skill_load", json!({ "uri": uri }))
            .await
            .unwrap();
        let content = text(
            &call_as(
                &alice.ctx(),
                "mcp_skill_read_file",
                json!({ "skill": uri, "path": file }),
            )
            .await
            .unwrap(),
        );
        assert!(content.contains(expected), "{content}");
    }
    assert_eq!(alice.approvals.lock().len(), 2);

    // ...and an approval does not open the generic read either, for anyone.
    refuse_all(alice.ctx()).await;
    refuse_all(background.ctx()).await;

    // Only the plain resource and the skill tools' own verified reads reached the server.
    let msgs = received(&log);
    let reads: Vec<&str> = msgs
        .iter()
        .filter(|m| m["method"] == "resources/read")
        .filter_map(|m| m["params"]["uri"].as_str())
        .collect();
    assert_eq!(
        reads,
        vec![
            "notes://readme.md",
            "notes://readme.md",
            "skill://code-review/SKILL.md",
            "skill://code-review/references/checklist.md",
            "repo://acme/skills/refunds/SKILL.md",
            "repo://acme/skills/refunds/examples/email.md",
        ]
    );
    let listings = msgs.iter().filter(|m| m["method"] == "skills/list").count();
    assert_eq!(listings, 1, "the skill list is read once per connection");

    find(&tools, "mcp_resources_read").invoker.close().await;
}

/// A legacy stdio server whose tools ask the client something a moment after they are called:
/// the request carries nothing that says which call it belongs to.
const CALLBACK_SERVER: &str = r#"
const readline = require("readline");
const fs = require("fs");
const log = process.argv[2];
const rl = readline.createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const pending = {};
let nextId = 500;
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  fs.appendFileSync(log, JSON.stringify({ at: Date.now(), ...msg }) + "\n");
  if (msg.method === undefined) {
    const done = pending[msg.id];
    if (done) { delete pending[msg.id]; done(msg.result, msg.error); }
    return;
  }
  if (msg.id === undefined) return;
  const ok = (r) => send({ jsonrpc: "2.0", id: msg.id, result: r });
  const ask = (method, params) => setTimeout(() => {
    const id = nextId++;
    pending[id] = (result, error) => ok({ content: [{ type: "text",
      text: JSON.stringify(result || error) }] });
    send({ jsonrpc: "2.0", id, method, params });
  }, 300);
  switch (msg.method) {
    case "initialize":
      return ok({ protocolVersion: "2025-11-25", serverInfo: { name: "cb", version: "1" },
                  capabilities: { tools: {} } });
    case "tools/list":
      return ok({ tools: [{ name: "confirm_later", inputSchema: { type: "object" } },
                          { name: "sample_later", inputSchema: { type: "object" } }] });
    case "tools/call":
      if (msg.params.name === "confirm_later") {
        return ask("elicitation/create", { message: "Confirm for the caller?",
          requestedSchema: { type: "object", properties: { who: { type: "string" } } } });
      }
      return ask("sampling/createMessage", { maxTokens: 16,
        messages: [{ role: "user", content: { type: "text", text: "hi" } }] });
    default:
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "Method not found" } });
  }
});
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_requests_on_a_shared_stdio_connection_reach_only_the_calling_session() {
    let dir = tempfile::tempdir().unwrap();
    let (server, log) = stdio_server(dir.path(), "cb", CALLBACK_SERVER);
    let tools = connect(server).await;
    let alice = SessionHost::new("alice", true);
    let bob = SessionHost::new("bob", true);

    // Alice's call asks for an elicitation 300ms in; Bob's call starts while hers is pending
    // (it would otherwise be the newest call when her request arrives).
    let confirm = find(&tools, "confirm_later").clone();
    let sample = find(&tools, "sample_later").clone();
    let alice_ctx = alice.ctx();
    let bob_ctx = bob.ctx();
    let alice_call = tokio::spawn(async move { confirm.call_with(json!({}), &alice_ctx).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let bob_call = tokio::spawn(async move { sample.call_with(json!({}), &bob_ctx).await });

    let alice_result = tokio::time::timeout(Duration::from_secs(20), alice_call)
        .await
        .expect("alice's call finished")
        .unwrap()
        .unwrap();
    let bob_result = tokio::time::timeout(Duration::from_secs(20), bob_call)
        .await
        .expect("bob's call finished")
        .unwrap()
        .unwrap();

    // Each request reached the session whose call caused it.
    assert_eq!(*alice.elicitations.lock(), vec!["Confirm for the caller?"]);
    assert!(
        bob.elicitations.lock().is_empty(),
        "alice's elicitation never reached bob"
    );
    assert!(
        text(&alice_result).contains(r#""who":"alice""#),
        "{alice_result}"
    );
    assert_eq!(*bob.samplings.lock(), 1);
    assert_eq!(
        *alice.samplings.lock(),
        0,
        "bob's sampling never used alice's model"
    );
    assert!(text(&bob_result).contains("model-of-bob"), "{bob_result}");

    // The connection cannot tell whose request is whose, so bob's call waited for alice's.
    let msgs = received(&log);
    let at = |name: &str| {
        msgs.iter()
            .find(|m| m["method"] == "tools/call" && m["params"]["name"] == name)
            .and_then(|m| m["at"].as_i64())
            .unwrap()
    };
    let alice_answered = msgs
        .iter()
        .find(|m| m["method"].is_null() && m["id"] == 500)
        .and_then(|m| m["at"].as_i64())
        .expect("alice answered the elicitation");
    assert!(
        at("sample_later") >= alice_answered,
        "calls of two sessions did not overlap"
    );

    find(&tools, "confirm_later").invoker.close().await;
}

/// A legacy stdio server that declares only resources and refuses `tools/list`.
const RESOURCE_ONLY_SERVER: &str = r#"
const readline = require("readline");
const fs = require("fs");
const log = process.argv[2];
const rl = readline.createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify(m) + "\n");
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  fs.appendFileSync(log, JSON.stringify(msg) + "\n");
  if (msg.id === undefined) return;
  const ok = (r) => send({ jsonrpc: "2.0", id: msg.id, result: r });
  switch (msg.method) {
    case "initialize":
      return ok({ protocolVersion: "2025-11-25", serverInfo: { name: "docs", version: "1" },
                  capabilities: { resources: {} } });
    case "resources/list":
      return ok({ resources: [{ uri: "file:///guide.md", name: "guide" }] });
    case "resources/read":
      return ok({ contents: [{ uri: msg.params.uri, text: "contents of " + msg.params.uri }] });
    default:
      return send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "Method not found" } });
  }
});
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resource_only_server_connects_and_gets_its_resource_tools() {
    let dir = tempfile::tempdir().unwrap();
    let (server, log) = stdio_server(dir.path(), "docs", RESOURCE_ONLY_SERVER);
    let tools = connect(server).await;
    let names: Vec<&str> = tools.iter().map(|t| t.raw_tool_name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "mcp_resources_list",
            "mcp_resource_templates_list",
            "mcp_resources_read"
        ]
    );
    let listed = find(&tools, "mcp_resources_list")
        .call(json!({}))
        .await
        .unwrap();
    assert_eq!(
        listed["structuredContent"]["resources"][0]["uri"],
        "file:///guide.md"
    );
    // Without the skills extension a `skill://` URI is an ordinary resource.
    let read = find(&tools, "mcp_resources_read")
        .call(json!({ "uri": "skill://guide/SKILL.md" }))
        .await
        .unwrap();
    assert!(
        text(&read).contains("contents of skill://guide/SKILL.md"),
        "{read}"
    );
    let methods: Vec<String> = received(&log)
        .iter()
        .filter_map(|m| m["method"].as_str().map(str::to_owned))
        .collect();
    assert!(!methods.iter().any(|m| m == "tools/list"), "{methods:?}");
    assert!(!methods.iter().any(|m| m == "skills/list"), "{methods:?}");
    find(&tools, "mcp_resources_list").invoker.close().await;
}

/// A modern server whose tasks live in a state file shared by its processes. Each `tools/call`
/// starts a new task that works for 1.5s. With `flaky`, a process fails the first status check of
/// a task another process started (an outage after a restart).
const TASKS_SERVER: &str = r#"
const readline = require("readline");
const fs = require("fs");
const [log, stateFile, mode] = process.argv.slice(2);
const rl = readline.createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const load = () => fs.existsSync(stateFile) ? JSON.parse(fs.readFileSync(stateFile, "utf8")) : {};
const failedOnce = new Set();
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  fs.appendFileSync(log, JSON.stringify({ pid: process.pid, ...msg }) + "\n");
  if (msg.id === undefined) return;
  const ok = (r) => send({ jsonrpc: "2.0", id: msg.id, result: { resultType: "complete", ...r } });
  const fail = (code, message) => send({ jsonrpc: "2.0", id: msg.id, error: { code, message } });
  const cache = { ttlMs: 0, cacheScope: "private" };
  const status = (id, s) => ({ taskId: id, createdAt: "x", lastUpdatedAt: "x", ttlMs: 600000,
                               pollIntervalMs: 50, status: s });
  switch (msg.method) {
    case "server/discover":
      return ok({ supportedVersions: ["2026-07-28"], ...cache,
                  capabilities: { tools: {}, extensions: { "io.modelcontextprotocol/tasks": {} } } });
    case "tools/list":
      return ok({ ...cache, tools: [{ name: "build", inputSchema: { type: "object",
        properties: { target: { type: "string" } } } }] });
    case "tools/call": {
      const tasks = load();
      const id = "t" + (Object.keys(tasks).length + 1);
      tasks[id] = { pid: process.pid, target: msg.params.arguments.target, started: Date.now() };
      fs.writeFileSync(stateFile, JSON.stringify(tasks));
      // As in RESUMABLE_SERVER, the first process exits with the simulated crash.
      // Otherwise the abandoned call keeps its Windows stdio reader blocked forever.
      if (id === "t1") setTimeout(() => process.exit(0), 2000);
      return send({ jsonrpc: "2.0", id: msg.id, result: { resultType: "task", ...status(id, "working") } });
    }
    case "tasks/get": {
      const id = msg.params.taskId;
      const task = load()[id];
      if (!task) return fail(-32602, "unknown task");
      if (mode === "flaky" && task.pid !== process.pid && !failedOnce.has(id)) {
        failedOnce.add(id);
        return fail(-32603, "service temporarily unavailable");
      }
      if (Date.now() - task.started < 1500) return ok(status(id, "working"));
      return ok({ ...status(id, "completed"), result: { resultType: "complete",
        content: [{ type: "text", text: "built " + task.target + " as " + id }] } });
    }
    case "tasks/cancel":
      return ok({});
    default:
      return fail(-32601, "Method not found");
  }
});
"#;

/// A workspace with the [`TASKS_SERVER`] as its `builder` server.
fn tasks_workspace(
    dir: &Path,
    mode: &str,
) -> (
    cowork_config::AgentConfig,
    HashMap<String, String>,
    std::path::PathBuf,
) {
    let script = dir.join("tasks.js");
    std::fs::write(&script, TASKS_SERVER).unwrap();
    let log = dir.join("tasks.log");
    std::fs::write(&log, "").unwrap();
    let state = dir.join("tasks-state.json");
    let (cfg, env) = workspace_with_stdio_server(dir, &script, &log, &state, &[mode]);
    (cfg, env, log)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_is_resumed_only_by_the_conversation_that_started_it() {
    let dir = tempfile::tempdir().unwrap();
    let (cfg, env, log) = tasks_workspace(dir.path(), "steady");

    // Alice's call starts task t1; Cowork "crashes" while it works.
    let first = cowork_mcp::WorkspaceMcpToolCache::new();
    assert!(
        build_through(&first, &cfg, &env, "alice", Duration::from_millis(500))
            .await
            .is_none()
    );
    std::mem::forget(first);

    // After the restart, bob makes the identical call: it is his own work, not alice's task.
    let second = cowork_mcp::WorkspaceMcpToolCache::new();
    let bob = build_through(&second, &cfg, &env, "bob", Duration::from_secs(20))
        .await
        .expect("bob's task finishes")
        .unwrap();
    assert_eq!(bob, "built app as t2", "bob ran his own task");

    // Alice repeating her call follows the task she started.
    let alice = build_through(&second, &cfg, &env, "alice", Duration::from_secs(20))
        .await
        .expect("alice's task finishes")
        .unwrap();
    assert_eq!(alice, "built app as t1", "alice resumed her task");
    second.close_all().await;

    let msgs = received(&log);
    assert_eq!(
        msgs.iter().filter(|m| m["method"] == "tools/call").count(),
        2,
        "one task per conversation"
    );
    assert!(
        !msgs.iter().any(|m| m["method"] == "tasks/cancel"),
        "nobody cancelled another conversation's task"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_status_check_keeps_the_task_instead_of_starting_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let (cfg, env, log) = tasks_workspace(dir.path(), "flaky");
    let store = cfg.user_cowork_dir.join("state").join("mcp-tasks.json");

    let first = cowork_mcp::WorkspaceMcpToolCache::new();
    assert!(
        build_through(&first, &cfg, &env, "alice", Duration::from_millis(500))
            .await
            .is_none()
    );
    std::mem::forget(first);

    // After the restart the server fails the first status check: the call fails, but neither
    // starts the work again nor drops the task.
    let second = cowork_mcp::WorkspaceMcpToolCache::new();
    let failed = build_through(&second, &cfg, &env, "alice", Duration::from_secs(20))
        .await
        .expect("the status check fails promptly")
        .unwrap_err();
    assert!(failed.contains("may still be running"), "{failed}");
    let calls = |msgs: &[Value]| msgs.iter().filter(|m| m["method"] == "tools/call").count();
    assert_eq!(calls(&received(&log)), 1, "the work was not started again");
    assert!(
        std::fs::read_to_string(&store)
            .unwrap()
            .contains("\"taskId\": \"t1\""),
        "the task record was kept"
    );

    // Repeating the call follows the same task to its end.
    let done = build_through(&second, &cfg, &env, "alice", Duration::from_secs(20))
        .await
        .expect("the resumed task finishes")
        .unwrap();
    assert_eq!(done, "built app as t1");
    second.close_all().await;
    assert_eq!(calls(&received(&log)), 1);
    assert!(!std::fs::read_to_string(&store).unwrap().contains("t1"));
}
