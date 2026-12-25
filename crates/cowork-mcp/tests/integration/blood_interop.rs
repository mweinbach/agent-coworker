//! The Blood port (`blood/mcp_core`, `blood/mcp_files`) must read, write and send what this crate does.
//!
//! `fixtures/interop/mcp.json` holds inputs and what Rust makes of them, and the `interop_tests.blood`
//! of both packages go through it. Set `COWORK_WRITE_INTEROP_FIXTURE=1` to write it again.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use cowork_config::{AgentConfig, LoadConfigOptions, load_config};
use cowork_mcp::plugin_overrides::normalize_plugin_overrides_document;
use cowork_mcp::protocol::{
    ResultKind, RpcError, classify_result, encode_header_value, param_header_values, param_headers,
};
use cowork_mcp::types::McpIcon;
use cowork_mcp::{
    McpConfigSource, McpServerConfig, build_mcp_tool_name, compute_auth_state, delete_mcp_server,
    is_mcp_skill_content_tool, normalize_mcp_json_schema, normalize_mcp_name,
    read_mcp_servers_snapshot, set_mcp_server_api_key, set_mcp_server_enabled,
    truncate_mcp_description, try_read_credentials_file, upsert_mcp_server,
};
use serde_json::{Value, json};

fn names() -> Vec<Value> {
    [
        "github",
        "Git Hub!",
        "a__b",
        "--x--",
        "_a_",
        "ünïcode",
        "",
        "日本",
        "a.b/c:d",
        "mcp__x__y",
        " spaces ",
        "A-1_b",
    ]
    .iter()
    .map(|name| {
        json!({
            "name": name,
            "slug": normalize_mcp_name(name),
            "tool": build_mcp_tool_name(name, "read file"),
        })
    })
    .collect()
}

fn descriptions() -> Vec<Value> {
    [3_999, 4_000, 4_001, 9_000]
        .iter()
        .map(|n| {
            let short = truncate_mcp_description(&"é".repeat(*n));
            json!({ "count": n, "characters": short.chars().count(), "end": short.chars().rev().take(30).collect::<Vec<_>>().into_iter().rev().collect::<String>() })
        })
        .collect()
}

fn skill_tools() -> Vec<Value> {
    [
        "mcp__a__mcp_skill_load",
        "mcp__a__mcp_skill_read_file",
        "mcp__a_2__mcp_skill_load",
        "mcp__a__mcp_skills_list",
        "mcp____mcp_skill_load",
        "mcp_skill_load",
        "mcp__a__b__mcp_skill_load",
        "xmcp__a__mcp_skill_load",
    ]
    .iter()
    .map(|name| json!({ "name": name, "made": is_mcp_skill_content_tool(name) }))
    .collect()
}

fn schemas() -> Vec<Value> {
    [
        json!({}),
        json!(null),
        json!([]),
        json!({"type": "object"}),
        json!({"$schema": "x", "type": "object", "properties": {"a": {}, "b": true, "c": false}}),
        json!({"properties": {"a": {"description": "x"}}, "required": ["a"]}),
        json!({"type": "object", "properties": {"a": {"type": "array"}}}),
        json!({"type": "object", "properties": {"a": {"type": ["array", "null"]}}}),
        json!({"type": "object", "properties": {"a": {"type": "array", "items": [{"type": "string"}, {"type": "number"}]}}}),
        json!({"type": "object", "properties": {"a": {"type": "array", "items": [{"type": "string"}], "additionalItems": false}}}),
        json!({"type": "object", "properties": {"a": {"type": "array", "items": [{"type": "string"}], "additionalItems": {"type": "null"}}}}),
        json!({"type": "object", "properties": {"a": {"prefixItems": [{"type": "string"}, {"type": "string"}]}}}),
        json!({"type": "object", "properties": {"a": {"prefixItems": [{"type": "string"}], "items": {"type": "number"}}}}),
        json!({"type": "object", "properties": {"a": {"prefixItems": [{"type": "string"}], "items": false, "maxItems": 9}}}),
        json!({"type": "object", "properties": {"a": {"type": "array", "items": {}}}}),
        json!({"type": "object", "properties": {"a": {"type": "array", "items": {"properties": {"b": {}}}}}}),
        json!({"type": "object", "properties": {"a": {"anyOf": [{}, {"type": "string"}]}}}),
        json!({"type": "object", "properties": {"a": {"enum": ["x", 1]}, "b": {"const": {"items": []}}}}),
        json!({"type": "object", "properties": {"a": {"$ref": "#/$defs/x"}}, "$defs": {"x": {"items": {"type": "string"}, "type": "array"}}}),
        json!({"type": "object", "additionalProperties": {"properties": {"a": {}}}}),
        json!({"type": "object", "additionalProperties": false, "patternProperties": {"^a": {}}}),
        json!({"type": "object", "properties": {"description": {"description": "d", "type": "string"}, "items": {"type": "string"}}}),
        json!({"anyOf": [{"type": "object", "properties": {"a": {}}}, {"required": ["b"]}]}),
        json!({"type": "object", "properties": {"a": {"default": {"properties": {"x": {}}}, "examples": [{"items": []}]}}}),
        json!({"type": "object", "properties": {"a": {"not": {}, "if": {"required": ["z"]}}}}),
        json!({"type": "string"}),
    ]
    .iter()
    .map(|schema| json!({ "schema": schema, "made": normalize_mcp_json_schema(schema, true) }))
    .collect()
}

fn header_values() -> Vec<Value> {
    [
        "",
        "plain",
        " a",
        "a ",
        "a\tb",
        "\ta",
        "é",
        "a\nb",
        "=?base64?eA==?=",
        "=?base64?x",
        "~ !",
    ]
    .iter()
    .map(|value| json!({ "value": value, "made": encode_header_value(value) }))
    .collect()
}

fn mirrored() -> Vec<Value> {
    let arguments = json!({
        "a": "x y ", "b": 5, "c": true, "d": 9_007_199_254_740_993i64, "e": null, "f": 1.5,
        "deep": {"g": "é"},
    });
    [
        json!({"properties": {"a": {"type": "string", "x-mcp-header": "A"}, "b": {"type": "integer", "x-mcp-header": "B"}}}),
        json!({"properties": {"c": {"type": "boolean", "x-mcp-header": "C"}, "d": {"type": "integer", "x-mcp-header": "D"}}}),
        json!({"properties": {"e": {"type": "string", "x-mcp-header": "E"}, "f": {"type": "integer", "x-mcp-header": "F"}}}),
        json!({"properties": {"deep": {"type": "object", "properties": {"g": {"type": "string", "x-mcp-header": "G"}}}}}),
        json!({"properties": {"a": {"type": "string", "x-mcp-header": "A"}, "b": {"type": "integer", "x-mcp-header": "a"}}}),
        json!({"properties": {"a": {"type": "string", "x-mcp-header": "a b"}}}),
        json!({"properties": {"a": {"type": "string", "x-mcp-header": ""}}}),
        json!({"properties": {"a": {"type": "string", "x-mcp-header": 5}}}),
        json!({"properties": {"a": {"type": "object", "x-mcp-header": "A"}}}),
        json!({"properties": {"a": {"type": "array", "items": {"type": "string", "x-mcp-header": "A"}}}}),
        json!({"anyOf": [{"properties": {"a": {"type": "string", "x-mcp-header": "A"}}}]}),
        json!({"type": "object"}),
    ]
    .iter()
    .map(|schema| {
        let made = match param_headers(schema) {
            Ok(headers) => json!(param_header_values(&headers, &arguments)),
            Err(_) => json!("refused"),
        };
        json!({ "schema": schema, "arguments": arguments, "made": made })
    })
    .collect()
}

fn results() -> Vec<Value> {
    [
        json!({"content": []}),
        json!({"resultType": "complete"}),
        json!({"resultType": "input_required", "inputRequests": {"a": {"method": "roots/list"}}, "requestState": "s"}),
        json!({"resultType": "input_required"}),
        json!({"resultType": "task", "taskId": "1"}),
        json!({"resultType": "other"}),
    ]
    .iter()
    .map(|result| {
        let made = match classify_result(result) {
            ResultKind::Complete => "complete".to_owned(),
            ResultKind::Task => "task".to_owned(),
            ResultKind::InputRequired { input_requests, request_state } => {
                format!("input {} {}", input_requests.len(), request_state.unwrap_or_default())
            }
            ResultKind::Unknown(kind) => format!("unknown {kind}"),
        };
        json!({ "result": result, "made": made })
    })
    .collect()
}

fn errors() -> Vec<Value> {
    [
        json!({"code": -32022, "message": "no", "data": {"supported": ["2026-07-28", 4]}}),
        json!({"code": -32020, "message": "mismatch"}),
        json!({"code": -32021}),
        json!({"code": -32601, "message": "Method not found"}),
        json!({"message": "x"}),
        json!("text"),
    ]
    .iter()
    .map(|error| {
        let made = RpcError::from_value(error);
        json!({ "error": error, "code": made.code, "message": made.message, "modern": made.is_modern(), "versions": made.supported_versions() })
    })
    .collect()
}

fn icons() -> Vec<Value> {
    [
        json!({"icons": [{"src": "https://a.example/i.png"}, {"src": "http://a.example/i.png"}, {"src": "javascript:alert(1)"}, {"src": "file:///etc/passwd"}]}),
        json!({"icons": [{"src": "data:image/png;base64,AAAA", "mimeType": "image/png", "sizes": ["48x48"], "theme": "dark"}, {"src": "data:text/html;base64,AAAA"}, {"src": "data:image/png,AAAA"}]}),
        json!({"icons": [{"src": "https://user:pw@a.example/i.png"}, {"src": "https://user@a.example/i.png"}, {"src": 5}, {}]}),
        json!({"icons": "no"}),
        json!({"icons": (0..12).map(|i| json!({"src": format!("https://a.example/{i}")})).collect::<Vec<_>>()}),
    ]
    .iter()
    .map(|info| json!({ "info": info, "made": McpIcon::list_from_server_info(info) }))
    .collect()
}

fn overrides() -> Vec<Value> {
    [
        json!({}),
        json!({"version": 1, "plugins": {"pdf": false, "mine": false, " x ": {"enabled": true}, "": true, "bad": 4}}),
        json!({"version": 2, "plugins": {"pdf": false}, "removedDefaultPlugins": {"documents": true, "other": true}}),
        json!({"version": 2, "removedDefaultPlugins": ["spreadsheets", "workspace-tools"], "updatedAt": "2026-01-01T00:00:00.000Z"}),
        json!({"version": 2, "removedDefaultPlugins": {"pdf": false}, "updatedAt": "  "}),
        json!({"version": 2, "skills": {"a:b": false}, "mcpServers": {"a:c": {"enabled": false}}}),
    ]
    .iter()
    .map(|file| json!({ "file": file, "made": normalize_plugin_overrides_document(file) }))
    .collect()
}

fn credentials() -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.json");
    let tokens = json!({"accessToken": "access-123456", "tokenType": "Bearer", "refreshToken": "r", "expiresAt": 4_000_000_000_000u64, "scope": "a b"});
    [
        json!({"version": 1, "servers": {}}),
        json!({"version": 1}),
        json!({"servers": {}}),
        json!([]),
        json!({"version": 1, "servers": {"s": {"apiKey": {"apiKey": "secret-123456", "keyId": "k", "updatedAt": 5}}}}),
        json!({"version": 1, "servers": {"s": {"apiKey": {"value": "secret-123456", "updatedAt": "2026-01-02T03:04:05.678Z"}}}}),
        json!({"version": 1, "servers": {"s": {"apiKey": {"apiKey": "short", "updatedAt": "7"}, "oauth": null}}}),
        json!({"version": 1, "servers": {"s": {"apiKey": {"updatedAt": 5}}}}),
        json!({"version": 1, "servers": {"s": {"apiKey": {"apiKey": "x", "updatedAt": "yesterday"}}}}),
        json!({"version": 1, "servers": {"s": {"oauth": {"tokens": tokens, "clientInfo": {"clientId": "c", "redirectUris": ["http://127.0.0.1:1/oauth/callback"]}, "discoveryIssuer": "https://i.example", "updatedAt": 9}}}}),
        json!({"version": 1, "servers": {"s": {"oauth": {"tokens": {"accessToken": "a", "expiresAt": "2020-01-01T00:00:00Z", "updatedAt": "2020-01-01T00:00:00Z"}, "clientInformation": {"clientId": "c", "updatedAt": "2021-01-01T00:00:00Z"}}}}}),
        json!({"version": 1, "servers": {"s": {"oauth": {"tokens": {"accessToken": "a", "refreshToken": "r", "expiresAt": 5}}}}}),
        json!({"version": 1, "servers": {"s": {"oauth": {"tokens": {"accessToken": ""}}}}}),
        json!({"version": 1, "servers": {"s": {"oauth": {"pending": {"state": "s"}, "updatedAt": 3}}}}),
        json!({"version": 1, "servers": {"s": {"oauth": {"pending": {
            "state": "s", "codeVerifier": "v", "redirectUri": "u", "authorizationEndpoint": "a", "tokenEndpoint": "t",
            "expiresAt": 4_000_000_000_000u64, "tokenEndpointAuthMethodsSupported": ["none"], "resource": "r"
        }, "updatedAt": 3}}}}),
    ]
    .iter()
    .map(|file| {
        fs::write(&path, file.to_string()).unwrap();
        let read = try_read_credentials_file(&path);
        let state = |auth: Value| {
            let auth = serde_json::from_value(auth).unwrap();
            let state = compute_auth_state("s", Some(&auth), read.as_ref().unwrap());
            json!([state.mode, state.message])
        };
        match &read {
            Ok(store) => json!({
                "file": file, "made": store,
                "key": state(json!({"type": "api_key"})), "login": state(json!({"type": "oauth"})),
            }),
            Err(_) => json!({ "file": file, "made": "refused" }),
        }
    })
    .collect()
}

/// Folders with config files, and what Rust makes of them before and after some changes.
fn folders() -> Vec<Value> {
    let server =
        |name: &str, url: &str| json!({"name": name, "transport": {"type": "http", "url": url}});
    [
        json!({"files": {}}),
        json!({"files": {
            "ws/.cowork/mcp-servers.json": {"servers": [server("a", "https://ws.example/mcp"), server("b", "https://ws.example/b")]},
            "home/.cowork/config/mcp-servers.json": {"servers": [server("a", "https://user.example/mcp"), server("c", "https://user.example/c")]},
            "builtin/config/mcp-servers.json": {"servers": [server("a", "https://system.example/mcp"), server("d", "https://system.example/d")]},
        }}),
        json!({"files": {
            "home/.cowork/config/mcp-servers.json": {"servers": [
                {"name": "ok", "transport": {"type": "stdio", "command": "node", "args": ["x"], "env": {"A": "1"}, "cwd": "/tmp"}, "retries": 2, "required": true, "enabled": false},
                {"name": "no-transport"}, {"name": "", "transport": {"type": "stdio", "command": "x"}},
                {"name": "bad-url", "transport": {"type": "http", "url": "ftp://x"}}, {"name": "empty", "transport": {"type": "stdio", "command": " "}},
                {"name": "auth", "transport": {"type": "stdio", "command": "x"}, "auth": {"type": "oauth"}},
                {"name": "key", "transport": {"type": "sse", "url": "https://k.example"}, "auth": {"type": "api_key", "headerName": "X-Key"}},
            ]},
            "ws/.cowork/mcp-servers.json": {"nope": 1},
        }}),
        json!({"files": {
            "home/.cowork/plugins/tools/.cowork-plugin/plugin.json": {"name": "tools", "version": "1.2", "description": "d", "interface": {"displayName": "My Tools"}},
            "home/.cowork/plugins/tools/.mcp.json": {"mcpServers": {
                "local": {"command": "node", "args": ["./server.js", "--flag", "${CLAUDE_PLUGIN_ROOT}/x.json", "@scope/package", "lib/present.js", "lib/missing.js"], "cwd": "."},
                "remote": {"url": "https://p.example/mcp", "type": "http"}, "outside": {"command": "../../bin/x"},
            }},
            "home/.cowork/plugins/tools/lib/present.js": "text",
            "home/.cowork/plugins/tools/server.js": "text",
            "ws/.cowork/plugins/of-project/.claude-plugin/plugin.json": {"name": "of-project"},
            "ws/.cowork/plugins/of-project/.mcp.json": {"mcpServers": {"project": {"command": "node"}, "remote": {"url": "https://q.example/mcp"}}},
            "home/.cowork/plugins/off/.codex-plugin/plugin.json": {"name": "off"},
            "home/.cowork/plugins/off/.mcp.json": {"mcpServers": {"hidden": {"command": "x"}}},
            "home/.cowork/config/plugins.json": {"version": 2, "plugins": {"off": false}, "mcpServers": {"tools:remote": false}},
        }}),
        json!({
            "files": {
                "home/.cowork/config/mcp-servers.json": {"servers": [server("a", "https://a.example"), {"name": "k", "transport": {"type": "http", "url": "https://k.example"}, "auth": {"type": "api_key"}}], "extra": 1},
                "home/.cowork/auth/mcp-credentials.json": {"version": 1, "servers": {"a": {"apiKey": {"apiKey": "of-a-123456", "updatedAt": 1}}}},
            },
            "changes": [
                {"do": "put", "source": "user", "server": server("new", "https://new.example"), "previous": null},
                {"do": "put", "source": "user", "server": server("z", "https://z.example"), "previous": "a"},
                {"do": "put", "source": "user", "server": server("z", "https://z.example"), "previous": "k"},
                {"do": "enable", "source": "user", "name": "new", "on": false},
                {"do": "enable", "source": "user", "name": "nobody", "on": false},
                {"do": "key", "source": "user", "name": "k", "key": "key-123456789"},
                {"do": "put", "source": "workspace", "server": server("w", "https://w.example"), "previous": null},
                {"do": "put", "source": "system", "server": server("w", "https://w.example"), "previous": null},
                {"do": "delete", "source": "user", "name": "z"},
                {"do": "delete", "source": "user", "name": "z"},
            ],
        }),
    ]
    .into_iter()
    .map(|mut case| {
        let folder = Folder::new(&case["files"]);
        let before = folder.snapshot();
        let mut answers = Vec::new();
        for change in case["changes"].as_array().into_iter().flatten() {
            answers.push(folder.change(change));
        }
        case["before"] = before;
        case["answers"] = json!(answers);
        case["after"] = folder.snapshot();
        case["written"] = folder.written(&["home/.cowork/config/mcp-servers.json", "ws/.cowork/mcp-servers.json", "home/.cowork/auth/mcp-credentials.json"]);
        case
    })
    .collect()
}

struct Folder {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    config: AgentConfig,
}

impl Folder {
    fn new(files: &Value) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        for dir in ["home/.cowork/config", "ws/.cowork", "builtin/config"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        for (path, value) in files.as_object().unwrap() {
            let path = base.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, value.to_string()).unwrap();
        }
        let env = HashMap::from([
            (
                "HOME".to_owned(),
                base.join("home").to_string_lossy().into_owned(),
            ),
            ("COWORK_DISABLE_RUNTIME".to_owned(), "1".to_owned()),
            ("AGENT_TRUST_WORKSPACE_MCP".to_owned(), "1".to_owned()),
        ]);
        let config = load_config(LoadConfigOptions {
            cwd: Some(base.join("ws")),
            homedir: Some(base.join("home")),
            built_in_dir: Some(base.join("builtin")),
            env: Some(env),
        })
        .unwrap();
        Self {
            _tmp: tmp,
            base,
            config,
        }
    }

    fn snapshot(&self) -> Value {
        let mut made =
            serde_json::to_value(read_mcp_servers_snapshot(&self.config).unwrap()).unwrap();
        // The parser's own words, which differ.
        for file in made["files"].as_array_mut().unwrap() {
            if file.get("parseError").is_some() {
                file["parseError"] = json!("…");
            }
        }
        let count = made["warnings"].as_array().map_or(0, Vec::len);
        made["warnings"] = json!(count);
        self.hide_base(&made)
    }

    fn change(&self, change: &Value) -> Value {
        let source = match change["source"].as_str().unwrap() {
            "user" => McpConfigSource::User,
            "workspace" => McpConfigSource::Workspace,
            _ => McpConfigSource::System,
        };
        let name = change["name"].as_str().unwrap_or_default();
        let made = match change["do"].as_str().unwrap() {
            "put" => {
                let server: McpServerConfig =
                    serde_json::from_value(change["server"].clone()).unwrap();
                upsert_mcp_server(&self.config, source, server, change["previous"].as_str())
                    .map(|_| ())
            }
            "enable" => set_mcp_server_enabled(
                &self.config,
                source,
                name,
                change["on"].as_bool().unwrap(),
                None,
                None,
            )
            .map(|_| ()),
            "delete" => delete_mcp_server(&self.config, source, name).map(|_| ()),
            _ => set_mcp_server_api_key(
                &self.config,
                name,
                Some(source),
                None,
                None,
                change["key"].as_str().unwrap(),
            )
            .map(|_| ()),
        };
        json!(made.err().unwrap_or_else(|| "ok".to_owned()))
    }

    fn written(&self, paths: &[&str]) -> Value {
        let mut out = BTreeMap::new();
        for path in paths {
            let Ok(text) = fs::read_to_string(self.base.join(path)) else {
                continue;
            };
            let mut value: Value = serde_json::from_str(&text).unwrap();
            if let Some(servers) = value.get_mut("servers").and_then(Value::as_object_mut) {
                for credential in servers.values_mut() {
                    credential["apiKey"]["updatedAt"] = json!(0);
                }
            }
            out.insert((*path).to_owned(), value);
        }
        json!(out)
    }

    fn hide_base(&self, value: &Value) -> Value {
        let base = serde_json::to_string(&self.base.to_string_lossy()).unwrap();
        serde_json::from_str(&value.to_string().replace(base.trim_matches('"'), "BASE")).unwrap()
    }
}

#[test]
fn the_blood_port_reads_and_writes_the_same() {
    let lists: Vec<String> = [
        ("names", names()),
        ("descriptions", descriptions()),
        ("skillTools", skill_tools()),
        ("schemas", schemas()),
        ("headerValues", header_values()),
        ("mirrored", mirrored()),
        ("results", results()),
        ("errors", errors()),
        ("icons", icons()),
        ("overrides", overrides()),
        ("credentials", credentials()),
        ("folders", folders()),
    ]
    .iter()
    .map(|(name, cases)| {
        let lines: Vec<String> = cases.iter().map(|case| format!("  {case}")).collect();
        format!("\"{name}\": [\n{}\n]", lines.join(",\n"))
    })
    .collect();
    let text = format!("{{\n{}\n}}\n", lists.join(",\n"));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop/mcp.json");
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &text).unwrap();
    }
    let kept = fs::read_to_string(&path).unwrap();
    if let Some(difference) = first_difference(&kept, &text) {
        panic!(
            "Rust no longer does what {} says. If that is right, write it again and run the Blood tests.\n{difference}",
            path.display()
        );
    }
}

/// The first line that differs, which names the case.
fn first_difference(kept: &str, made: &str) -> Option<String> {
    let (mut kept, mut made) = (kept.lines(), made.lines());
    loop {
        match (kept.next(), made.next()) {
            (None, None) => return None,
            (a, b) if a == b => {}
            (a, b) => return Some(format!("  kept {a:?}\n  made {b:?}")),
        }
    }
}
