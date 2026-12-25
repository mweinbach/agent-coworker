//! The catalogs and replies for the tests in blood/tool_core and blood/tools.
//! Run with COWORK_WRITE_INTEROP_FIXTURE=1 to record the deterministic local cases again.
#[path = "../../cowork-providers/tests/integration/blood_interop/shared.rs"]
#[allow(dead_code)]
mod shared;

use std::sync::Arc;

use cowork_config::ProviderName;
use cowork_tools::{
    BuiltinTool, ManageMemoryTool, McpCallTool, McpToolSearchTool, MemoryTool,
    ReadPastConversationTool, RecallMemoryTool, ThreadManagementTool, ToolExecutionContext,
    ToolExecutionPolicy, WorkflowTool, all_subagent_tools, create_builtin_tools,
    normalize_and_validate_args,
};
use serde_json::{Value, json};
use tempfile::TempDir;

fn fixture(tool: &dyn BuiltinTool) -> Value {
    json!({
        "name": tool.name(),
        "description": tool.description(),
        "parameters": tool.input_schema(),
        "parallel": tool.execution_policy() == ToolExecutionPolicy::ParallelRead,
    })
}

fn context(root: &TempDir) -> ToolExecutionContext {
    let root = root.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::create_dir_all(root.join("project")).unwrap();
    ToolExecutionContext::new_for_tests(
        root.join("home"),
        root.join("project"),
        ProviderName::Openai,
        "test",
    )
}

fn catalogs() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(&dir);
    let mut tools = create_builtin_tools(&ctx);
    for t in ThreadManagementTool::all_tools()
        .into_iter()
        .chain(all_subagent_tools())
    {
        tools.insert(t.name().to_string(), t);
    }
    let extra: Vec<Arc<dyn BuiltinTool>> = vec![
        Arc::new(McpToolSearchTool),
        Arc::new(McpCallTool),
        Arc::new(WorkflowTool),
        Arc::new(MemoryTool),
        Arc::new(RecallMemoryTool),
        Arc::new(ManageMemoryTool),
        Arc::new(ReadPastConversationTool),
    ];
    for t in extra {
        tools.insert(t.name().to_string(), t);
    }
    Value::Array(tools.values().map(|t| fixture(t.as_ref())).collect())
}

fn arguments() -> Value {
    let schema = json!({"type":"object","properties":{
      "x":{"type":"integer","minimum":1,"maximum":5},
      "allow":{"type":["null","string"]},
      "part":{"type":"object","properties":{"title":{"type":"string"},"description":{"type":"string"}},"required":["title"]},
      "items":{"type":"array","items":{"type":"object","properties":{"on":{"type":"boolean"}}}}
    }, "required":["part"], "additionalProperties":false});
    let mut cases = Vec::new();
    for part in [
        Value::Null,
        json!({}),
        json!({"title":null}),
        json!({"title":"a","description":null}),
        json!({"title":"b","other":null}),
    ] {
        for x in [
            Value::Null,
            json!(0),
            json!(2),
            json!(5),
            json!(6),
            json!(false),
            json!("text"),
        ] {
            let args = json!({"x":x,"part":part,"allow":null,"items":[{}]});
            let normalized = normalize_and_validate_args(&schema, args.as_object().unwrap()).ok();
            cases.push(json!({"schema":schema, "args":args, "normalized":normalized}));
        }
    }
    json!(cases)
}

#[tokio::test]
async fn blood_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(&tmp);
    let ws = tmp.path().canonicalize().unwrap().join("project");
    let tools = create_builtin_tools(&ctx);
    let path = ws.join("letters.txt");
    let mut calls = Vec::new();
    for (name, args) in [
        (
            "write",
            json!({"filePath":"letters.txt","content":"Alpha\r\nβeta\r\nGamma\r\n"}),
        ),
        ("read", json!({"path":"letters.txt"})),
        (
            "read",
            json!({"file_path":"letters.txt","offset":2,"limit":1,"columnOffset":2}),
        ),
        (
            "edit",
            json!({"filePath":"letters.txt","oldString":"βeta","newString":"Beta\n2"}),
        ),
        ("read", json!({"filePath":"letters.txt","limit":null})),
        (
            "edit",
            json!({"path":"letters.txt","old_string":"missing","new_string":"skip"}),
        ),
        (
            "write",
            json!({"file_path":"letters.txt","content":"Last","mode":"append"}),
        ),
        ("read", json!({"filePath":"letters.txt","offset":100})),
        ("read", json!({"filePath":"letters.txt","offset":2})),
        ("skill", json!({"skillName":"no_such_skill"})),
        (
            "todoWrite",
            json!({"todos":[{"content":"Compile","status":"in_progress","activeForm":"Compiling"}]}),
        ),
        (
            "AskUserQuestion",
            json!({"question":"Choose","options":["A","B"]}),
        ),
    ] {
        let result = tools[name]
            .execute(args.as_object().unwrap().clone(), &ctx)
            .await;
        let answer = match result {
            Ok(o) => {
                json!({"output":o.to_json_value(),"text":o.as_text(),"parts":o.to_tool_result_parts()})
            }
            Err(e) => json!({"error":e.to_string()}),
        };
        let workspace = ws.to_string_lossy();
        let adopted = answer.to_string().replace(workspace.as_ref(), "WORKSPACE");
        calls.push(json!({"name":name,"args":args,"answer":serde_json::from_str::<Value>(&adopted).unwrap(),"after":std::fs::read_to_string(&path).ok()}));
    }
    shared::check_fixture(
        "tools",
        &[
            ("catalog", catalogs()),
            ("arguments", arguments()),
            ("calls", json!(calls)),
        ],
    );
}
