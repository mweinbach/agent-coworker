//! `read`, `grep`, `write`, and `edit` on Word, Excel, PowerPoint, and PDF files.

use std::fs;
use std::io::{Cursor, Write as _};
use std::path::PathBuf;

use cowork_config::ProviderName;
use cowork_tools::{ToolError, ToolExecutionContext, ToolOutput, create_builtin_tools};
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

fn package(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, data) in entries {
        writer
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn docx(paragraphs: &[&str]) -> Vec<u8> {
    let body: String = paragraphs
        .iter()
        .map(|p| format!("<w:p><w:r><w:t>{p}</w:t></w:r></w:p>"))
        .collect();
    package(&[(
        "word/document.xml",
        &format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
        ),
    )])
}

fn xlsx() -> Vec<u8> {
    package(&[
        (
            "xl/workbook.xml",
            r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Rent</t></is></c><c r="B1"><v>1200</v></c></row></sheetData></worksheet>"#,
        ),
    ])
}

pub(crate) fn pdf(pages: &[&str]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + i * 2))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (i, text) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + i * 2
        ));
        let content = if text.is_empty() {
            String::new()
        } else {
            format!("BT /F1 18 Tf 20 100 Td ({text}) Tj ET")
        };
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut data = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i + 1));
    }
    let xref = data.len();
    data.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in offsets {
        data.push_str(&format!("{offset:010} 00000 n \n"));
    }
    data.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    ));
    data.into_bytes()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    ws: PathBuf,
    ctx: ToolExecutionContext,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (home, ws) = (base.join("home"), base.join("ws"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let ctx =
        ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::Openai, "gpt-5.4");
    Fixture { _tmp: tmp, ws, ctx }
}

impl Fixture {
    async fn run(&self, tool: &str, args: Value) -> Result<String, ToolError> {
        let output = create_builtin_tools(&self.ctx)[tool]
            .execute(serde_json::from_value(args).unwrap(), &self.ctx)
            .await?;
        // Text from a file always follows the untrusted-content notice.
        if let ToolOutput::Content(parts) = &output {
            assert!(parts.len() > 1, "{parts:?}");
        }
        Ok(output.as_text().unwrap())
    }
}

#[tokio::test]
async fn read_returns_office_text_with_paging_and_names_the_richer_tools() {
    let f = fixture();
    fs::write(f.ws.join("plan.docx"), docx(&["First", "Second", "Third"])).unwrap();
    fs::write(f.ws.join("budget.xlsx"), xlsx()).unwrap();

    let all = f
        .run("read", json!({ "filePath": "plan.docx" }))
        .await
        .unwrap();
    assert!(
        all.contains("doc_read") && all.contains("doc_render"),
        "{all}"
    );
    for text in ["First", "Second", "Third"] {
        assert!(all.contains(text), "{all}");
    }

    let line = all
        .lines()
        .find_map(|l| l.strip_suffix("\tSecond"))
        .and_then(|n| n.parse::<usize>().ok())
        .expect("numbered line");
    let page = f
        .run(
            "read",
            json!({ "filePath": "plan.docx", "offset": line, "limit": 1 }),
        )
        .await
        .unwrap();
    assert!(
        page.contains("Second") && !page.contains("First") && !page.contains("Third"),
        "{page}"
    );
    assert!(
        page.contains(&format!("pass offset={} to continue", line + 1)),
        "{page}"
    );

    let sheet = f
        .run("read", json!({ "filePath": "budget.xlsx" }))
        .await
        .unwrap();
    assert!(
        sheet.contains("sheet_read") && sheet.contains("Budget") && sheet.contains("1200"),
        "{sheet}"
    );

    fs::write(f.ws.join("broken.pptx"), "not a zip").unwrap();
    let err = f
        .run("read", json!({ "filePath": "broken.pptx" }))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Could not read broken.pptx"),
        "{err}"
    );

    // Word saves RTF under this name too. The file's contents decide how it is read.
    fs::write(f.ws.join("old.doc"), r"{\rtf1\ansi Old words\par}").unwrap();
    let old = f
        .run("read", json!({ "filePath": "old.doc" }))
        .await
        .unwrap();
    assert!(old.contains("Old words"), "{old}");
}

/// The older Word formats have the same tools as a .docx. Only the new file is written.
#[tokio::test]
async fn an_older_word_file_is_edited_into_a_new_docx() {
    let f = fixture();
    let old = include_bytes!("../../../cowork-office/tests/fixtures/made-by-textutil.doc");
    fs::write(f.ws.join("old.doc"), old).unwrap();
    let read = f
        .run("doc_read", json!({ "file": "old.doc" }))
        .await
        .unwrap();
    assert!(read.contains("saves changes as a new .docx"), "{read}");
    let line = read.lines().find(|l| l.contains("[")).unwrap();
    let id = line.split(['[', ']']).nth(1).unwrap();
    let edit = |more: Value| {
        let mut args = json!({ "file": "old.doc", "operations": [
            { "op": "set_text", "block": id, "text": "A new title" }
        ] });
        args.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        args
    };
    for more in [json!({ "in_place": true }), json!({ "output": "new.doc" })] {
        let error = f.run("doc_edit", edit(more)).await.unwrap_err();
        assert!(error.to_string().contains(".docx"), "{error}");
    }
    let output = json!({ "output": "new.docx" });
    f.run("doc_edit", edit(output)).await.unwrap();
    let new = f
        .run("doc_read", json!({ "file": "new.docx" }))
        .await
        .unwrap();
    assert!(new.contains("A new title"), "{new}");
    assert_eq!(fs::read(f.ws.join("old.doc")).unwrap(), old);
    f.run(
        "office_to_pdf",
        json!({ "file": "old.doc", "output": "old.pdf" }),
    )
    .await
    .unwrap();
    assert!(fs::read(f.ws.join("old.pdf")).unwrap().starts_with(b"%PDF"));
}

/// The name of the new file decides whether it keeps the macros of the old one.
#[tokio::test]
async fn macros_of_older_files_come_along_when_the_new_name_allows_them() {
    let f = fixture();
    let doc = include_bytes!("../../../cowork-office/tests/fixtures/macros.doc");
    let deck = include_bytes!("../../../cowork-office/tests/fixtures/macros.ppt");
    fs::write(f.ws.join("old.doc"), doc).unwrap();
    fs::write(f.ws.join("old.ppt"), deck).unwrap();
    let read = f.run("doc_read", json!({ "file": "old.doc" })).await;
    assert!(read.unwrap().contains("ends in .docm keeps them"));
    let read = f.run("slides_read", json!({ "file": "old.ppt" })).await;
    assert!(read.unwrap().contains("ends in .pptm"));
    let has_macros = |name: &str| {
        let bytes = fs::read(f.ws.join(name)).unwrap();
        memchr::memmem::find(&bytes, b"vbaProject.bin").is_some()
    };
    let replace = json!([{ "op": "replace_text", "find": "plan", "replace": "budget" }]);
    let copy = json!([{ "op": "duplicate_slide", "slide": 1 }]);
    for (tool, file, operations, names) in [
        ("doc_edit", "old.doc", replace, ["new.docm", "new.docx"]),
        ("slides_edit", "old.ppt", copy, ["new.ppsm", "new.pptx"]),
    ] {
        for (name, keeps) in names.into_iter().zip([true, false]) {
            let args = json!({ "file": file, "operations": operations, "output": name });
            f.run(tool, args).await.unwrap();
            assert_eq!(has_macros(name), keeps, "{name}");
        }
        // The new file is edited like any other, and keeps them.
        let mut args = json!({ "file": names[0], "operations": operations, "in_place": true });
        if tool == "doc_edit" {
            args["operations"][0]["find"] = "budget".into();
        }
        f.run(tool, args).await.unwrap();
        assert!(has_macros(names[0]));
    }
}

#[tokio::test]
async fn read_returns_pdf_text_by_page_and_points_scans_to_ocr() {
    let f = fixture();
    fs::write(
        f.ws.join("report.pdf"),
        pdf(&["Opening words", "", "Closing words"]),
    )
    .unwrap();
    let text = f
        .run("read", json!({ "filePath": "report.pdf" }))
        .await
        .unwrap();
    for expected in [
        "--- Page 1 of 3 ---",
        "Opening words",
        "Closing words",
        "No text on this page",
        "pdf_text",
        "pdf_render",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
}

#[tokio::test]
async fn grep_searches_one_document_and_counts_the_ones_it_skips() {
    let f = fixture();
    fs::write(f.ws.join("plan.docx"), docx(&["Alpha", "needle here"])).unwrap();
    fs::write(f.ws.join("report.pdf"), pdf(&["needle in a page"])).unwrap();
    fs::write(f.ws.join("notes.txt"), "needle\n").unwrap();

    let folder = f.run("grep", json!({ "pattern": "needle" })).await.unwrap();
    assert!(folder.contains("notes.txt:1:needle"), "{folder}");
    assert!(folder.contains("Not searched: 2 Word"), "{folder}");

    let one = f
        .run("grep", json!({ "pattern": "needle", "path": "plan.docx" }))
        .await
        .unwrap();
    assert!(
        one.contains("needle here") && !one.contains("Alpha"),
        "{one}"
    );
    let page = f
        .run("grep", json!({ "pattern": "needle", "path": "report.pdf" }))
        .await
        .unwrap();
    assert!(page.contains("needle in a page"), "{page}");
}

#[tokio::test]
async fn plain_text_is_not_written_into_documents() {
    let f = fixture();
    let original = docx(&["Keep me"]);
    fs::write(f.ws.join("plan.docx"), &original).unwrap();
    let edit = json!({ "filePath": "plan.docx", "oldString": "Keep", "newString": "Drop" });
    let err = f.run("edit", edit).await.unwrap_err();
    assert!(err.to_string().contains("doc_edit"), "{err}");

    for (name, tool) in [
        ("plan.docx", "doc_create"),
        ("new.XLSX", "sheet_create"),
        ("new.pptx", "slides_create"),
        ("new.pdf", "office_to_pdf"),
    ] {
        let args = json!({ "filePath": name, "content": "plain" });
        let err = f.run("write", args).await.unwrap_err();
        assert!(err.to_string().contains(tool), "{err}");
    }
    assert_eq!(fs::read(f.ws.join("plan.docx")).unwrap(), original);
    assert!(!f.ws.join("new.XLSX").exists());
}

#[tokio::test]
async fn office_to_pdf_never_replaces_a_file_and_explains_bad_paths() {
    let f = fixture();
    fs::write(f.ws.join("plan.docx"), docx(&["First"])).unwrap();
    fs::write(f.ws.join("taken.pdf"), "mine").unwrap();
    for (file, output, says) in [
        ("plan.docx", "taken.pdf", "already exists"),
        ("plan.docx", "plan.txt", "must end in .pdf"),
        ("taken.pdf", "new.pdf", "already a PDF"),
        ("notes.txt", "new.pdf", "office_to_pdf opens"),
    ] {
        let error = f
            .run("office_to_pdf", json!({ "file": file, "output": output }))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(says), "{error}");
    }
    assert_eq!(fs::read(f.ws.join("taken.pdf")).unwrap(), b"mine");
    assert!(!f.ws.join("new.pdf").exists());
}
