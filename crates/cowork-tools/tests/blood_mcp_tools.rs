//! The public entry points of mcp_host.rs and mcp_tools.rs. Only a temporary home.
#[path = "../../cowork-providers/tests/integration/blood_interop/shared.rs"]
#[allow(dead_code)]
mod shared;

use cowork_config::ProviderName;
use cowork_tools::{
    ToolExecutionContext, is_overflow_exempt_tool, mcp_access_enabled,
    mcp_host::mcp_call_result_output_with_schema, mcp_server_allowed, native_mcp_server_allowed,
};
use serde_json::{Value, json};

#[test]
fn blood_mcp_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = ToolExecutionContext::new_for_tests(
        tmp.path().join("home"),
        tmp.path().join("ws"),
        ProviderName::Openai,
        "fake",
    );
    let mut access = Vec::new();
    for (read_only, names, server) in [
        (false, None, None),
        (true, None, None),
        (false, None, Some("github")),
        (true, None, Some("github")),
        (false, Some(vec![]), Some("github")),
        (true, Some(vec![]), Some("github")),
        (true, Some(vec!["crm"]), None),
        (false, Some(vec!["crm"]), None),
        (true, Some(vec!["crm"]), Some("crm")),
        (true, Some(vec!["crm"]), Some("other")),
        (false, Some(vec!["crm"]), Some("other")),
        (true, Some(vec!["GitHub"]), Some("github")),
        (
            false,
            Some(vec!["linear server", "crm"]),
            Some("linear_server"),
        ),
        (true, Some(vec!["linear_server"]), Some(" linear  server ")),
    ] {
        ctx.read_only_role = read_only;
        ctx.allowed_mcp_servers = names.map(|v| v.into_iter().map(str::to_owned).collect());
        let list = ctx.allowed_mcp_servers.as_ref();
        access.push(json!({
            "readOnly":read_only, "allow":list, "server":server,
            "any":mcp_access_enabled(&ctx),
            "local":server.map(|s| mcp_server_allowed(read_only, list, s)),
            "native":native_mcp_server_allowed(true, read_only, list, server),
            "off":native_mcp_server_allowed(false, read_only, list, server),
        }));
    }
    let schema = json!({
        "type":"object", "properties":{"count":{"type":"integer"}}, "required":["count"]
    });
    let mut answers = Vec::new();
    for (input, output_schema) in [
        (json!({"unusual":true}), None),
        (json!({"content":[]}), None),
        (
            json!({"content":[{"type":"text","text":"one"},{"type":"text","text":"two"}]}),
            None,
        ),
        (
            json!({"content":[{"type":"resource_link","uri":"file:///a.txt","mimeType":"text/plain","description":"A file"},{"type":"resource","resource":{"uri":"file:///b.txt","text":"B body"}},{"type":"audio","mimeType":"audio/wav","data":"YQ=="}]}),
            None,
        ),
        (
            json!({"content":[{"type":"resource","resource":{"uri":"asset://archive","blob":"eA=="}}]}),
            None,
        ),
        (
            json!({"content":[],"structuredContent":{"count":3}}),
            Some(&schema),
        ),
        (
            json!({"content":[],"structuredContent":{"count":"bad"}}),
            Some(&schema),
        ),
        (
            json!({"isError":true,"content":[{"type":"text","text":"bad"}],"structuredContent":{"count":"bad"}}),
            Some(&schema),
        ),
        (
            json!({"content":[],"structuredContent":null}),
            Some(&schema),
        ),
    ] {
        let actual = mcp_call_result_output_with_schema(input.clone(), output_schema, &ctx);
        answers.push(json!({
            "input":input, "schema":output_schema, "ok":actual.is_ok(),
            "value":actual.ok().map(|o| o.to_json_value()),
        }));
    }
    let overflow: Vec<Value> = [
        "mcp__docs_server__mcp_skill_load",
        "mcp__docs_server__mcp_skill_read_file",
        "mcp__docs_server__mcp_skills_list",
        "mcp__docs_server__other_mcp_skill_load",
        "mcp__a__b__mcp_skill_load",
        "mcp____mcp_skill_load",
    ]
    .iter()
    .map(|name| json!([name, is_overflow_exempt_tool(name, None)]))
    .collect();
    shared::check_fixture(
        "mcp_tools",
        &[
            ("access", json!(access)),
            ("answers", json!(answers)),
            ("inline", json!(overflow)),
        ],
    );
}
