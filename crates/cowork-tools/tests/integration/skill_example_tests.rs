//! The calls shown in the built-in skills are what a model copies, so they must be valid.

use std::fs;
use std::path::PathBuf;

use cowork_config::ProviderName;
use cowork_office::sheets::edit::USAGE;
use cowork_tools::{ToolExecutionContext, create_builtin_tools, normalize_and_validate_args};
use serde_json::{Map, Value, json};

use crate::read_documents_tests::pdf;

type Args = Map<String, Value>;

/// Lines such as `pdf_text {"file": "report.pdf"}` in a skill.
fn examples(skill: &str) -> Vec<(String, Args)> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills")
        .join(skill)
        .join("SKILL.md");
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once(" {"))
        .filter(|(tool, _)| {
            tool.contains('_') && !tool.contains(|c: char| !c.is_ascii_lowercase() && c != '_')
        })
        .map(|(tool, args)| {
            let args = serde_json::from_str(&format!("{{{args}"))
                .unwrap_or_else(|e| panic!("{skill}: {tool} {{{args}: {e}"));
            (tool.to_owned(), args)
        })
        .collect()
}

/// Lines such as `{"op": "set_text"}` in a file next to a skill.
fn entries(skill: &str, reference: &str) -> Vec<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills")
        .join(skill)
        .join("references")
        .join(reference);
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}")))
        .collect()
}

/// A plain picture, 40 by 20 pixels.
fn picture() -> Vec<u8> {
    use cowork_office::render::{Page, RasterOptions, encode_png, rasterize};
    let page = Page::new(40.0, 20.0);
    encode_png(&rasterize(&page, RasterOptions::default()).unwrap()).unwrap()
}

#[tokio::test]
async fn presentation_skill_examples_run() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (home, ws) = (base.join("home"), base.join("ws"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let ctx =
        ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::Openai, "gpt-5.4");
    let tools = create_builtin_tools(&ctx);
    for name in ["office.png", "team.png"] {
        fs::write(ws.join(name), picture()).unwrap();
    }
    // Problems found in the result of an example are mistakes in the example.
    let run = async |tool: &str, args: Value| {
        let tool = tools
            .get(tool)
            .unwrap_or_else(|| panic!("there is no tool {tool}"));
        let args = args.as_object().unwrap();
        let args = normalize_and_validate_args(&tool.input_schema(), args)
            .unwrap_or_else(|e| panic!("{} {args:?}: {e}", tool.name()));
        let answer = tool.execute(args, &ctx).await;
        let text = answer
            .unwrap_or_else(|e| panic!("{}: {e}", tool.name()))
            .as_text()
            .unwrap_or_default();
        let found = text.find("\"issues\":[{").map(|at| &text[at..]);
        assert_eq!(found, None, "{}", tool.name());
        text
    };

    let layouts = entries("presentations", "layouts.md");
    run(
        "slides_create",
        json!({ "output": "layouts.pptx", "slides": layouts }),
    )
    .await;
    run(
        "slides_create",
        json!({ "output": "review.pptx", "slides": [
            { "layout": "title", "title": "Review", "subtitle": "2026" },
            { "title": "First", "body": ["First point", "Second point"] },
            { "title": "Second", "body": "Text" },
            { "title": "Third", "body": "Text" },
        ] }),
    )
    .await;
    let operations = entries("presentations", "operations.md");
    for name in cowork_office::slides::OPERATIONS {
        assert!(
            operations.iter().any(|o| o["op"] == *name),
            "there is no example of {name}"
        );
    }
    run(
        "slides_edit",
        json!({ "file": "review.pptx", "output": "edited.pptx", "operations": operations }),
    )
    .await;

    let examples = examples("presentations");
    assert!(examples.len() >= 7, "{}", examples.len());
    for (tool, args) in examples {
        run(&tool, Value::Object(args)).await;
    }
    let outline = run("slides_read", json!({ "file": "review-new.pptx" })).await;
    assert!(outline.contains("Third quarter review"), "{outline}");
    assert!(outline.contains("What comes next"), "{outline}");
}

#[tokio::test]
async fn pdf_skill_examples_run() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (home, ws) = (base.join("home"), base.join("ws"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let ctx =
        ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::Openai, "gpt-5.4");
    let tools = create_builtin_tools(&ctx);

    let report = ["Our renewal date is in May"; 12];
    for (name, pages) in [
        ("report.pdf", report.as_slice()),
        ("scan.pdf", &["one", "two", "three"]),
        ("appendix.pdf", &["Appendix"]),
        ("draft.pdf", &["This is subject to approval"]),
        ("offer.pdf", &["Offer for 2025"]),
        ("contract.pdf", &["Ada Example, ada@example.com"]),
        ("form-blank.pdf", &["Form"]),
        ("form-named.pdf", &["Form"]),
    ] {
        fs::write(ws.join(name), pdf(pages)).unwrap();
    }
    let run = async |tool: &str, args: Args| {
        let tool = tools
            .get(tool)
            .unwrap_or_else(|| panic!("there is no tool {tool}"));
        let args = normalize_and_validate_args(&tool.input_schema(), &args)
            .unwrap_or_else(|e| panic!("{} {args:?}: {e}", tool.name()));
        // Turning an Office file into a PDF has its own tests.
        if tool.name() == "office_to_pdf" {
            return String::new();
        }
        let shown = format!("{} {}", tool.name(), Value::Object(args.clone()));
        let answer = tool.execute(args, &ctx).await;
        answer
            .unwrap_or_else(|e| panic!("{shown}: {e}"))
            .as_text()
            .unwrap_or_default()
    };

    // The form that the examples fill in
    for (source, output, name, kind) in [
        ("form-blank.pdf", "form-half.pdf", "Full name", "text"),
        ("form-half.pdf", "form.pdf", "Agree", "checkbox"),
    ] {
        let top = if kind == "text" { 20 } else { 60 };
        let field = json!({
            "name": name, "page": 1, "kind": kind, "label": name, "rect": [20, top, 150, top + 20]
        });
        let args = json!({ "file": source, "op": "add", "field": field, "output": output });
        run("pdf_forms", args.as_object().unwrap().clone()).await;
    }

    let examples = examples("pdfs");
    assert!(examples.len() >= 18, "{}", examples.len());
    for (tool, args) in examples {
        let output = args
            .get("output")
            .and_then(Value::as_str)
            .map(|o| ws.join(o));
        run(&tool, args).await;
        if let Some(output) = output.filter(|_| tool != "office_to_pdf") {
            assert!(output.is_file(), "{} was written", output.display());
        }
    }

    let text = async |file: &str| {
        run(
            "pdf_text",
            json!({ "file": file, "pages": "all" })
                .as_object()
                .unwrap()
                .clone(),
        )
        .await
    };
    assert!(!text("contract-redacted.pdf").await.contains("Ada Example"));
    assert!(text("offer-2026.pdf").await.contains("2026"));
    assert!(text("report-full.pdf").await.contains("Appendix"));
}

#[tokio::test]
async fn spreadsheet_skill_examples_run() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (home, ws) = (base.join("home"), base.join("ws"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let ctx =
        ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::Openai, "gpt-5.4");
    let tools = create_builtin_tools(&ctx);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let old = root.join("crates/cowork-office/tests/fixtures/workbook.xls");
    fs::copy(old, ws.join("old.xls")).unwrap();

    let examples = examples("spreadsheets");
    assert!(examples.len() >= 15, "{}", examples.len());
    for (tool, args) in examples {
        let tool = &tools[&tool];
        let shown = format!("{} {}", tool.name(), Value::Object(args.clone()));
        let args = normalize_and_validate_args(&tool.input_schema(), &args)
            .unwrap_or_else(|e| panic!("{shown}: {e}"));
        let output = args.get("output").and_then(Value::as_str);
        let output = output.map(|o| ws.join(o));
        let answer = tool.execute(args, &ctx).await;
        let answer = answer.unwrap_or_else(|e| panic!("{shown}: {e}"));
        let text = answer.as_text().unwrap_or_default();
        assert!(!text.contains("now show an error"), "{shown}: {text}");
        assert!(output.is_none_or(|o| o.is_file()), "{shown}");
    }
    let csv = fs::read_to_string(ws.join("budget-may.csv")).unwrap();
    assert!(csv.contains("Power,90.00,98.00,-8.00"), "{csv}");

    let reference = root.join("skills/spreadsheets/references/operations.md");
    let reference = fs::read_to_string(reference).unwrap();
    for (name, example, _) in USAGE {
        assert!(reference.contains(example), "{name}");
    }
}
