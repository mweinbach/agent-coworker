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

/// One second of silence.
fn sound() -> Vec<u8> {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + 8000u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    // Plain samples, one channel, 8000 a second of 8 bits each
    wav.extend_from_slice(&[1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x40, 0x1f, 0, 0, 1, 0, 8, 0]);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.resize(wav.len() + 8000, 128);
    wav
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
    fs::write(ws.join("welcome.wav"), sound()).unwrap();
    let words = "WEBVTT\n\n00:01.000 --> 00:04.000\nWelcome.\n";
    fs::write(ws.join("demo.vtt"), words).unwrap();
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
    run(
        "slides_create",
        json!({ "output": "roadmap.pptx", "theme": "forest", "slides": [
            { "layout": "title", "title": "Roadmap" },
            { "title": "Spring", "body": ["Faster search"] },
            { "title": "Autumn", "body": ["Offline mode"] },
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

    let steps = run(
        "slides_read",
        json!({ "file": "edited.pptx", "slides": "all" }),
    )
    .await;
    for part in [
        "\"effect\":\"fade\"",
        "\"linked_file\":\"clips/demo.mp4\"",
        "\"across_slides\":true",
        "\"type\":\"push\"",
    ] {
        assert!(steps.contains(part), "{part}: {steps}");
    }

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

/// A workbook with the macros and the form that the examples use.
fn orders() -> Vec<u8> {
    use cowork_office::sheets::vba::ModuleKind;
    use cowork_office::sheets::vba::designer::{
        Choice, CommandButton, Control, ControlKind, Form, TextBox,
    };
    use cowork_office::sheets::vba::sample::with_macros_and_forms;
    let code = "Const Rate = 0.07

Sub AddTotals()
    Dim title As String
    title = InputBox(\"Title of the total?\", , \"Total\")
    If MsgBox(\"Add \" & title & \"?\", vbYesNo) = vbNo Then Exit Sub
    Range(\"A1\").Value = title
    Range(\"B1\").Formula = \"=SUM(B2:B9)\"
End Sub

Sub NewOrder()
    OrderForm.Show
End Sub
";
    let form_code = "Private Sub OkButton_Click()
    Range(\"A2\").Value = NameBox.Text
    Range(\"C2\").Value = RushCheck.Value
    Unload Me
End Sub
";
    let mut form = Form::new("OrderForm");
    form.controls = vec![
        Control::new("NameBox", ControlKind::TextBox(TextBox::default())),
        Control::new("RushCheck", ControlKind::CheckBox(Choice::default())),
        Control::new(
            "OkButton",
            ControlKind::CommandButton(CommandButton::default()),
        ),
    ];
    let modules = [
        ("Module1", ModuleKind::Standard, code),
        ("OrderForm", ModuleKind::Form, form_code),
    ];
    let plain = cowork_office::sheets::write::blank_xlsx(&["Orders".to_owned()]).unwrap();
    with_macros_and_forms(&plain, &modules, &[form]).unwrap()
}

#[tokio::test]
async fn spreadsheet_skill_examples_run() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (home, ws) = (base.join("home"), base.join("ws"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let mut ctx =
        ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::Openai, "gpt-5.4");
    // Running or changing a macro needs an approval, and nobody can be asked here.
    ctx.yolo = true;
    let tools = create_builtin_tools(&ctx);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let old = root.join("crates/cowork-office/tests/fixtures/workbook.xls");
    fs::copy(old, ws.join("old.xls")).unwrap();
    // The data that the pivot table in the examples sums up
    let mut rows = vec![json!(["Date", "Region", "Product", "Units", "Sales"])];
    rows.extend((0..199).map(|n| {
        let region = ["North", "South"][n % 2];
        json!([45_300 + n * 3, region, "Desk", n, n * 10])
    }));
    let args = json!({
        "output": "sales.xlsx", "sheets": [{ "name": "Data", "values": rows }],
        "operations": [{ "op": "format", "range": "Data!A:A", "number_format": "yyyy-mm-dd" }]
    });
    let args = args.as_object().unwrap().clone();
    tools["sheet_create"].execute(args, &ctx).await.unwrap();
    fs::write(ws.join("orders.xlsm"), orders()).unwrap();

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

/// Every example in the documents skill, with its made-up ids replaced by real ones.
#[tokio::test]
async fn documents_skill_examples_run() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (home, ws) = (base.join("home"), base.join("ws"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let mut picture = Vec::new();
    let mut encoder = png::Encoder::new(&mut picture, 8, 4);
    encoder.set_color(png::ColorType::Grayscale);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[90; 32])
        .unwrap();
    fs::write(ws.join("chart.png"), picture).unwrap();
    let ctx =
        ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::Openai, "gpt-5.4");
    let tools = create_builtin_tools(&ctx);
    let run = async |tool: &str, args: Value| {
        let tool = &tools[tool];
        let args = normalize_and_validate_args(&tool.input_schema(), args.as_object().unwrap())
            .unwrap_or_else(|e| panic!("{} {args}: {e}", tool.name()));
        let shown = format!("{} {}", tool.name(), Value::Object(args.clone()));
        let answer = tool.execute(args, &ctx).await;
        let output = answer.unwrap_or_else(|e| panic!("{shown}: {e}"));
        output.as_text().unwrap_or_default()
    };

    // The document that the examples are about
    run("doc_create", json!({
        "output": "report.docx",
        "markdown": "Demand grew 12% last year. Acme expects 5 percent in 2025.\n\nSecond.\n\nThird.\n\nFourth.\n\n## Key findings\n\n| Region | Growth |\n|---|---|\n| North | 14% |\n| South | 9% |\n\n![Chart](chart.png)"
    }))
    .await;
    let read = run("doc_read", json!({ "file": "report.docx" })).await;
    let ids = |after: &str| -> String {
        let at = read
            .find(after)
            .unwrap_or_else(|| panic!("no {after} in {read}"));
        let line = read[..at].rfind('\n').unwrap();
        let start = line + read[line..].find('[').unwrap() + 1;
        read[start..].split(']').next().unwrap().to_owned()
    };
    let picture = read
        .split("[picture ")
        .nth(1)
        .unwrap()
        .split(',')
        .next()
        .unwrap();
    let names = [
        ("3C1F0A21", ids("Demand grew")),
        ("3C1F0A22", ids("Second.")),
        ("3C1F0A23", ids("Third.")),
        ("t5D20B7E4", ids("table, 3 rows")),
        ("7E9A1C05#1", picture.to_owned()),
    ];
    let real = |example: &str| {
        names
            .iter()
            .fold(example.to_owned(), |text, (made_up, id)| {
                text.replace(made_up, id)
            })
    };
    run(
        "doc_edit",
        json!({
            "file": "report.docx", "in_place": true,
            "operations": [{ "op": "add_comment", "block": names[0].1, "text": "Check." },
            { "op": "insert", "before": ids("Key findings"), "blocks": [{ "type": "page_break" }] }]
        }),
    )
    .await;

    run(
        "doc_edit",
        json!({
            "file": "report.docx", "in_place": true, "track_changes": true, "author": "Ada Example",
            "operations": [{ "op": "replace_text", "find": "Fourth", "replace": "Last" }]
        }),
    )
    .await;

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills/documents/SKILL.md");
    let skill = fs::read_to_string(path).unwrap();
    let mut shown = std::collections::BTreeSet::new();
    let mut before = Value::Null;
    for (index, line) in skill
        .lines()
        .filter(|l| l.starts_with("{\"op\""))
        .enumerate()
    {
        let op: Value = serde_json::from_str(&real(line)).unwrap_or_else(|e| panic!("{line}: {e}"));
        shown.insert(op["op"].as_str().unwrap().to_owned());
        // Only a merged cell can be unmerged.
        let operations = if op["op"] == "unmerge_cells" {
            vec![before, op.clone()]
        } else {
            vec![op.clone()]
        };
        run("doc_edit", json!({
            "file": "report.docx", "output": format!("op-{index}.docx"), "operations": operations
        }))
        .await;
        before = op;
    }
    shown.insert("update_table_of_contents".into());
    shown.insert("add_comment".into());
    let schema = tools["doc_edit"].input_schema();
    let known = &schema["properties"]["operations"]["items"]["properties"]["op"]["enum"];
    for op in known.as_array().unwrap() {
        assert!(shown.contains(op.as_str().unwrap()), "{op} has no example");
    }

    let calls = examples("documents");
    assert!(calls.len() >= 9, "{}", calls.len());
    for (tool, args) in calls {
        let args: Value = serde_json::from_str(&real(&Value::Object(args).to_string())).unwrap();
        run(&tool, args).await;
    }
    let reviewed = run(
        "doc_read",
        json!({ "file": "report-reviewed.docx", "comments": true, "changes": true }),
    )
    .await;
    assert!(reviewed.contains("in 2025") && reviewed.contains("Which source"));
    assert!(reviewed.contains("by Cowork"), "{reviewed}");
}
