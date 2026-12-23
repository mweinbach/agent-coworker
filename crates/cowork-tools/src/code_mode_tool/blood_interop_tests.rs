//! The Blood port (`blood/code_mode`) must do the same as `code_mode_prompt.rs` and the tool search with the same
//! input.
//!
//! `tests/fixtures/interop/code_mode.json` holds inputs and what Rust makes of them, and
//! `blood/code_mode/src/interop_tests.blood` goes through it. `shared.rs` in `cowork-providers` says how to write it
//! again. What Blood does differently on purpose isn't in here. `blood/code_mode/src/lib.blood` lists it.

use std::path::PathBuf;

use cowork_config::ProviderName;
use cowork_mcp::McpToolErrorEntry;

use super::*;
use crate::blood_interop_shared::{Dice, check_fixture, object};
use crate::catalog::create_builtin_tools;
use crate::code_mode_prompt::{schema_to_typescript, tool_listing};

#[tokio::test]
async fn blood_code_mode_cases_are_up_to_date() {
    let own = own_tools();
    let mut dice = Dice(7);
    let catalogs: Vec<Vec<Value>> = std::iter::once(own.clone())
        .chain((0..6).map(|_| made_up_tools(&mut dice)))
        .collect();
    let searches = searches(&mut dice, &catalogs).await;
    check_fixture(
        "code_mode",
        &[
            ("types", types()),
            ("signatures", signatures(&own)),
            ("listings", listings()),
            ("catalogs", json!(catalogs)),
            ("searches", searches),
        ],
    );
}

fn context() -> ToolExecutionContext {
    ToolExecutionContext::new_for_tests(
        PathBuf::from("/nonexistent-home"),
        PathBuf::from("/nonexistent-ws"),
        ProviderName::Openai,
        "gpt-5.4",
    )
}

fn tool(name: &str, description: &str, parameters: Value) -> Value {
    json!({"name": name, "description": description, "parameters": parameters})
}

/// Cowork's own tools as they were when the file was written, so that changing one doesn't fail this test.
fn own_tools() -> Vec<Value> {
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_none() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/interop/code_mode.json"
        );
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        return saved["catalogs"][0].as_array().unwrap().clone();
    }
    create_builtin_tools(&context())
        .values()
        .filter(|t| !is_reserved_code_mode_tool(t.name()))
        .map(|t| tool(t.name(), t.description(), t.input_schema()))
        .collect()
}

// Types and signatures.

const ODD_NAMES: [&str; 12] = [
    "path",
    "maxResults",
    "x-y",
    "with space",
    "$ref",
    "_id",
    "2nd",
    "é",
    "a.b",
    "quote\"d",
    "",
    "@type",
];

/// Something other than a choice, so that a choice between several of them has each only once.
fn single(dice: &mut Dice, kind: usize, depth: usize) -> Value {
    match kind {
        0 => json!({"type": "string", "description": "Some | text { }"}),
        1 => json!({"type": *dice.pick(&["integer", "number"]), "minimum": 0}),
        2 => json!({"type": "boolean", "default": false}),
        3 => json!({"type": "null"}),
        4 => {
            json!({"const": dice.pick(&[json!("auto"), json!(3), json!(-1.5), json!("a \"b\"\n\u{e9}"), json!({"k": [1]})])})
        }
        5 => {
            let item = *dice.pick(&[0, 1, 2, 6]);
            json!({"type": "array", "items": single(dice, item, depth + 1)})
        }
        _ => made_up_object(dice, depth),
    }
}

fn made_up_schema(dice: &mut Dice, depth: usize) -> Value {
    let values = [
        json!("fast"),
        json!("full"),
        json!(1),
        json!(null),
        json!(true),
        json!("x/y"),
    ];
    let from = dice.roll(4);
    let some_values = &values[from..from + 1 + dice.roll(values.len() - from)];
    match dice.roll(18) {
        kind @ 0..=6 => single(dice, kind, depth),
        7 => json!({"enum": some_values}),
        8 => json!({"type": "string", "enum": some_values, "description": "One of them"}),
        9 | 10 => {
            // Different kinds in some order.
            let mut kinds = vec![0, 1, 2, 3, 4, 5, 6];
            let options: Vec<Value> = (0..1 + dice.roll(4))
                .map(|_| {
                    let kind = kinds.remove(dice.roll(kinds.len()));
                    single(dice, kind, depth)
                })
                .collect();
            json!({*dice.pick(&["anyOf", "oneOf"]): options})
        }
        11 => {
            json!({"type": dice.pick(&[json!(["string", "null"]), json!(["null", "integer"]), json!(["boolean"]), json!(["string", "number", "array"])]), "items": {"type": "string"}})
        }
        12 => json!({"allOf": [made_up_schema(dice, depth)], "description": "Wrapped"}),
        13 => {
            let extra = [
                json!({"type": "string"}),
                json!({"type": ["number", "null"]}),
                json!(false),
                json!({}),
                json!({"enum": ["a", "b"]}),
            ];
            json!({"type": "object", "additionalProperties": dice.pick(&extra)})
        }
        14 => json!({"type": "array", "items": {"enum": ["a", "b"]}}),
        15 => json!({"items": {"type": ["string", "null"]}}),
        16 => dice
            .pick(&[
                json!({}),
                json!(true),
                json!(false),
                json!({"description": "Anything"}),
                json!({"type": "array"}),
                json!({"type": "array", "items": true}),
                json!({"type": "object"}),
                json!({"type": "date"}),
            ])
            .clone(),
        _ => json!({"type": "array", "items": {"type": "array", "items": {"type": "number"}}}),
    }
}

fn made_up_object(dice: &mut Dice, depth: usize) -> Value {
    let mut properties = Map::new();
    if depth < 6 {
        for _ in 0..1 + dice.roll(4) {
            let name = *dice.pick(&ODD_NAMES);
            let schema = made_up_schema(dice, depth + 1);
            properties.insert(name.to_owned(), schema);
        }
    } else {
        properties.insert("end".to_owned(), json!({"type": "string"}));
    }
    let required: Vec<&String> = properties.keys().filter(|_| dice.roll(2) == 0).collect();
    let mut out = json!({"properties": properties, "required": required});
    if dice.roll(4) > 0 {
        out["type"] = json!("object");
    }
    if dice.roll(3) == 0 {
        out["additionalProperties"] = json!(false);
    }
    out
}

fn types() -> Value {
    let mut dice = Dice(1);
    let mut schemas = vec![
        json!({"type": "object", "properties": {"a": {"type": "object", "properties": {"b": {"type": "object", "properties": {"c": {"type": "object", "properties": {"d": {"type": "string"}}}}}}}}}),
        json!({"type": "object", "properties": {"list": {"type": "array", "items": {"type": "array", "items": {"type": "object", "properties": {"x": {"type": "string"}}}}}}}),
        json!({"enum": []}),
        json!(null),
        json!("string"),
        json!([]),
    ];
    schemas.extend((0..600).map(|_| made_up_schema(&mut dice, 0)));
    schemas
        .into_iter()
        .map(|schema| {
            let shown = schema_to_typescript(&schema);
            json!({"schema": schema, "type": shown})
        })
        .collect()
}

fn listing_of(t: &Value) -> String {
    tool_listing(
        t["name"].as_str().unwrap(),
        t["description"].as_str().unwrap(),
        &t["parameters"],
    )
}

/// Rust also puts brackets around what isn't a choice, as in `((string | null)[])[]`. Blood doesn't.
fn has_spare_brackets(s: &str) -> bool {
    s.contains(")[])[]") || s.contains("(Record<")
}

/// Whether Rust found a signature that isn't too long. Blood shortens the others further.
fn fits(t: &Value) -> bool {
    let bare = tool_listing(t["name"].as_str().unwrap(), "", &t["parameters"]);
    bare.len() <= 700
}

fn signatures(own: &[Value]) -> Value {
    let mut dice = Dice(2);
    let mut tools = own.to_vec();
    for name in [
        "mcp__github__list_issues",
        "mcp__my-server__a.b",
        "2fast",
        "$run",
        "class",
        "\u{e9}t\u{e9}",
        "a\"b",
    ] {
        tools.push(tool(name, "", json!({"type": "object", "properties": {}})));
        tools.push(tool(name, "", json!({"type": "object"})));
        tools.push(tool(name, "", made_up_object(&mut dice, 0)));
    }
    tools
        .into_iter()
        .map(|t| {
            let signature = tool_signature(t["name"].as_str().unwrap(), &t["parameters"]);
            let signature = Some(signature).filter(|s| !has_spare_brackets(s));
            let listing = Some(listing_of(&t)).filter(|s| fits(&t) && !has_spare_brackets(s));
            json!({"tool": t, "signature": signature, "listing": listing})
        })
        .collect()
}

fn listings() -> Value {
    let mut dice = Dice(3);
    let long = "x".repeat(400);
    let mut tools: Vec<Value> = [
        "",
        "Does it.",
        "Does it.\nAnd more.",
        "  Spaces  \r\nMore",
        &long,
        &long[..160],
        &long[..161],
        &"\u{e9}\u{1f600}".repeat(90),
    ]
    .iter()
    .map(|about| {
        tool(
            "t",
            about,
            json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        )
    })
    .collect();
    // Some of these are too long with all of their inner objects.
    while tools.len() < 60 {
        let mut properties = Map::new();
        for i in 0..1 + dice.roll(8) {
            properties.insert(format!("field{i}"), made_up_schema(&mut dice, 1));
        }
        let t = tool(
            "t",
            "About it.",
            json!({"type": "object", "properties": properties}),
        );
        if fits(&t) {
            tools.push(t);
        }
    }
    tools
        .into_iter()
        .map(|t| json!({"listing": listing_of(&t), "tool": t}))
        .collect()
}

// Searching.

/// No two are forms of the same word, because Rust doesn't know that they belong together. Some contain others or
/// begin like them.
const WORDS: [&str; 26] = [
    "calendar",
    "event",
    "message",
    "channel",
    "invoice",
    "payment",
    "customer",
    "repository",
    "branch",
    "commit",
    "weather",
    "forecast",
    "document",
    "folder",
    "upload",
    "download",
    "export",
    "import",
    "report",
    "search",
    "archive",
    "sheet",
    "spreadsheet",
    "doc",
    "cal",
    "create",
];
const PARTS: [&str; 8] = [
    "port", "load", "cast", "repo", "mess", "docu", "spread", "nothing",
];
const SERVERS: [&str; 4] = ["executor", "Google_Drive", "my-server", "crm"];

fn made_up_tools(dice: &mut Dice) -> Vec<Value> {
    let mut tools = std::collections::BTreeMap::new();
    for _ in 0..12 + dice.roll(30) {
        let words: Vec<&str> = (0..2 + dice.roll(2)).map(|_| *dice.pick(&WORDS)).collect();
        let name = match dice.roll(6) {
            0 => words[0].to_owned(),
            1 => words
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    if i == 0 {
                        (*w).to_owned()
                    } else {
                        format!("{}{}", w[..1].to_uppercase(), &w[1..])
                    }
                })
                .collect(),
            2 => words.join("_"),
            _ => format!("mcp__{}__{}", dice.pick(&SERVERS), words.join("_")),
        };
        let about: Vec<&str> = (0..dice.roll(9)).map(|_| *dice.pick(&WORDS)).collect();
        // Blood searches these too.
        let schema = json!({"type": "object", "properties": {"zq": {"type": "string"}, "zj": {"enum": [1, 2]}}, "required": ["zq"]});
        tools.insert(
            name.clone(),
            tool(&name, &about.join(*dice.pick(&[" ", ", ", "-"])), schema),
        );
    }
    tools.into_values().collect()
}

struct Stub(Value);

#[async_trait]
impl BuiltinTool for Stub {
    fn name(&self) -> &str {
        self.0["name"].as_str().unwrap()
    }
    fn description(&self) -> &str {
        self.0["description"].as_str().unwrap()
    }
    fn input_schema(&self) -> Value {
        self.0["parameters"].clone()
    }
    async fn execute(
        &self,
        _args: Map<String, Value>,
        _ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        Ok(ToolOutput::Json(Value::Null))
    }
}

fn catalog_of(tools: &[Value], errors: &[McpToolErrorEntry]) -> DeferredToolCatalog {
    let tools = tools
        .iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap().to_owned(),
                Arc::new(Stub(t.clone())) as Arc<dyn BuiltinTool>,
            )
        })
        .collect();
    DeferredToolCatalog::new(tools).with_mcp_errors(errors.to_vec())
}

/// `same` says what has to be the same: `all`, only which tools match (`set`) or only the best match (`first`).
async fn search(
    catalogs: &[Vec<Value>],
    at: usize,
    args: Value,
    errors: &[McpToolErrorEntry],
    same: &str,
) -> Value {
    let catalog = catalog_of(&catalogs[at], errors);
    let found = catalog.execute_tool_search(&object(&args)).ok();
    let bridge = HarnessCodeModeCatalogBridge {
        catalog,
        ctx: context(),
        activated: None,
        execution_lock: Arc::new(tokio::sync::RwLock::new(())),
        denied_errors: None,
    };
    let in_code = bridge
        .search_with_options(&args, CancellationToken::new())
        .await
        .ok();
    let mut case = json!({"catalog": at, "args": args, "errors": errors, "same": same});
    if same == "all" {
        case["answer"] = json!(found.as_ref().map(|f| &f.value));
        case["inCode"] = json!(in_code);
    }
    case["names"] = json!(found.map(|f| f.discovered_names));
    case
}

async fn searches(dice: &mut Dice, catalogs: &[Vec<Value>]) -> Value {
    let mut out = Vec::new();
    let no_errors: &[McpToolErrorEntry] = &[];
    let errors = [McpToolErrorEntry {
        server: "crm".to_owned(),
        error: "It \"didn't\" start.".to_owned(),
    }];

    // What people ask for, with Cowork's own tools.
    for query in [
        "excel",
        "excel spreadsheet",
        "edit xlsx cells",
        "word document",
        "read docx",
        "create word document",
        "powerpoint slides",
        "pptx presentation",
        "create a deck",
        "convert to pdf",
        "docx to pdf",
        "merge pdf pages",
        "fill pdf form",
        "redact pdf",
        "read",
        "webFetch",
        "sheet_edit",
        "run macro",
        "todo",
        "memory",
    ] {
        out.push(search(catalogs, 0, json!({"query": query}), no_errors, "first").await);
    }
    // One word puts the tools in the same order. Blood weighs several words by how rare they are.
    for at in 1..catalogs.len() {
        for word in WORDS.iter().chain(&PARTS) {
            let args = json!({"query": word, "limit": 1 + dice.roll(12), "offset": dice.roll(3), "includeSchema": dice.roll(2) == 0});
            out.push(search(catalogs, at, args, no_errors, "all").await);
        }
        for _ in 0..25 {
            let words: Vec<&str> = (0..2 + dice.roll(3))
                .map(|_| {
                    let from: &[&str] = if dice.roll(4) == 0 { &PARTS } else { &WORDS };
                    *dice.pick(from)
                })
                .collect();
            let args = json!({"query": words.join(" "), "limit": 50});
            out.push(search(catalogs, at, args, no_errors, "set").await);
        }
        for namespace in [
            "executor",
            "EXECUTOR",
            " google drive ",
            "Google_Drive",
            "mcp__crm",
            "my-server",
            "my",
            "none",
            "*",
            "",
        ] {
            let query = dice
                .pick(&[
                    json!("*"),
                    json!(""),
                    json!(null),
                    json!("calendar"),
                    json!("port"),
                ])
                .clone();
            let args =
                json!({"query": query, "namespace": namespace, "limit": 3, "includeSchema": false});
            out.push(search(catalogs, at, args, &errors, "all").await);
        }
        // Its own name first.
        for _ in 0..5 {
            let name = dice.pick(&catalogs[at])["name"]
                .as_str()
                .unwrap()
                .to_uppercase();
            out.push(search(catalogs, at, json!({"query": name}), no_errors, "first").await);
        }
        for args in [
            json!({}),
            json!({"offset": 1000}),
            json!({"limit": 50}),
            json!({"query": 5}),
            json!({"limit": "5"}),
            json!({"offset": -1}),
            json!({"includeSchema": "no"}),
            json!({"namespace": ["crm"]}),
        ] {
            out.push(search(catalogs, at, args, no_errors, "all").await);
        }
    }
    json!(out)
}
