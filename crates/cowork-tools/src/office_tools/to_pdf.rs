//! `office_to_pdf`: saves a Word, Excel, or PowerPoint file as a PDF.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use cowork_office::render::{LaidOut, Page, PageSelection, PdfMetadata, write_pdf};
use cowork_office::{docs, sheets, slides};
use serde_json::{Map, Value, json};

use super::{create_file, file_text, read_bytes, required_str};
use crate::context::{
    BuiltinTool, ToolError, ToolExecutionContext, ToolOutput, ToolResult, resolve_tool_path,
};
use crate::document_text::DocumentKind;

pub(super) fn tools() -> Vec<Arc<dyn BuiltinTool>> {
    vec![Arc::new(OfficeToPdfTool)]
}

struct OfficeToPdfTool;

#[async_trait]
impl BuiltinTool for OfficeToPdfTool {
    fn name(&self) -> &str {
        "office_to_pdf"
    }

    fn description(&self) -> &str {
        "Convert, export, or save a Word document (.docx, .rtf, .odt), Excel spreadsheet or workbook (.xlsx, .xls, .csv), or PowerPoint slides (.pptx) as a new PDF file with selectable text and links. The Office file stays as it is. Check the result with pdf_render."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the Word, Excel, or PowerPoint file." },
                "output": { "type": "string", "description": "Path for the new .pdf file. It must not exist yet." },
                "pages": { "type": "string", "description": "Pages or slides to include, counted from 1, such as '1-3,5' or '2-last'. All by default." }
            },
            "required": ["file", "output"],
            "additionalProperties": false
        })
    }

    async fn execute(
        &self,
        args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let file = required_str(&args, "file")?.to_owned();
        let output = required_str(&args, "output")?;
        if !output.to_ascii_lowercase().ends_with(".pdf") {
            return Err(ToolError::InvalidArguments(
                "'output' must end in .pdf.".into(),
            ));
        }
        let pages = args
            .get("pages")
            .and_then(Value::as_str)
            .unwrap_or("all")
            .to_owned();
        let source = resolve_tool_path(&file, &ctx.working_directory)?;
        let reader = ctx.clone();
        let (path, answer) = create_file(ctx, output, move || {
            let extension = source.extension().and_then(|e| e.to_str()).unwrap_or("");
            let extension = extension.to_ascii_lowercase();
            let layout = match DocumentKind::from_path(&source) {
                _ if matches!(&*extension, "csv" | "tsv") => sheets::layout,
                _ if matches!(&*extension, "rtf" | "odt") => docs::layout,
                _ if extension == "pot" => slides::layout,
                _ if extension == "doc" => {
                    return Err(
                        "Only the text of a .doc file can be read, not its pages. Read it with doc_read, make a .docx with doc_create, and convert that."
                            .into(),
                    );
                }
                Some(DocumentKind::Word) => docs::layout,
                Some(DocumentKind::Excel) => sheets::layout,
                Some(DocumentKind::PowerPoint) => slides::layout,
                Some(DocumentKind::Pdf) => return Err("The file is already a PDF.".into()),
                None => {
                    return Err(
                        "office_to_pdf opens .docx, .rtf, .odt, .xlsx, .xls, .xlsb, .ods, .csv, .tsv, .pptx, .ppt, .pps, and .pot files."
                            .into(),
                    );
                }
            };
            let bytes = read_bytes(&reader, &source).map_err(|e| e.to_string())?;
            let laid_out = layout(&bytes, &file_name(&source), PageSelection::ALL)?;
            convert(&laid_out, &source, &pages)
        })
        .await?;
        Ok(file_text(format!("Wrote {}: {answer}", path.display())))
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn convert(laid_out: &LaidOut, source: &Path, pages: &str) -> Result<(Vec<u8>, String), String> {
    let chosen: Vec<&Page> = reader_core::parse_page_range(pages, laid_out.pages.len())
        .map_err(|e| format!("'pages' is not valid: {e}"))?
        .into_iter()
        .map(|i| &laid_out.pages[i].page)
        .collect();
    let metadata = PdfMetadata {
        title: source.file_stem().map(|s| s.to_string_lossy().into_owned()),
        author: None,
    };
    let bytes = write_pdf(&chosen, &metadata)?;
    let mut answer = format!(
        "{} page(s), {} KB.",
        chosen.len(),
        bytes.len().div_ceil(1024)
    );
    for note in &laid_out.notes {
        answer.push_str("\nNote: ");
        answer.push_str(note);
    }
    Ok((bytes, answer))
}

#[cfg(test)]
mod tests {
    use cowork_office::render::text::{ParagraphOptions, TextRun, TextStyle, layout_paragraph};
    use cowork_office::render::{LaidOutPage, fonts::FontBook};
    use reader_core::{LinkTarget, PageLink};
    use std::io::{Cursor, Read, Write};

    use super::*;

    fn page(text: &str) -> Page {
        let mut page = Page::new(400.0, 200.0);
        let style = TextStyle {
            size: 14.0,
            ..TextStyle::default()
        };
        let options = ParagraphOptions {
            width: 360.0,
            ..ParagraphOptions::default()
        };
        // The bundled font makes this the same on every machine.
        let book = FontBook::bundled_only();
        layout_paragraph(&book, &[TextRun::new(text, style)], &options).draw(
            20.0,
            20.0,
            &mut page.ops,
        );
        page
    }

    #[test]
    fn the_text_of_a_pdf_can_be_read_back() {
        let texts = [
            "An office with affluent staff: na\u{ef}ve r\u{e9}sum\u{e9}, 50 \u{20ac}.",
            "The second page wraps because it has far more words than fit on one line of this page.",
            "Third",
        ];
        let laid_out = LaidOut {
            pages: texts
                .iter()
                .enumerate()
                .map(|(index, text)| LaidOutPage {
                    index,
                    label: format!("Page {}", index + 1),
                    page: page(text),
                })
                .collect(),
            total: texts.len(),
            notes: vec!["A chart was left out.".into()],
        };
        let source = Path::new("report.docx");
        let read = |pages: &str| {
            let (bytes, answer) = convert(&laid_out, source, pages).unwrap();
            assert!(answer.contains("A chart was left out."));
            let doc = reader_core::Document::from_bytes(bytes, None).unwrap();
            (0..doc.page_count())
                .map(|i| {
                    let text = doc.text_page(i).unwrap().text();
                    text.split_whitespace().collect::<Vec<_>>().join(" ")
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(read("all"), texts);
        assert_eq!(read("3,1"), [texts[2], texts[0]]);
        assert!(convert(&laid_out, source, "4").is_err());
    }

    /// A copy of a file with one part changed.
    fn with_part(bytes: &[u8], part: &str, change: impl Fn(String) -> String) -> Vec<u8> {
        let mut old = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut new = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for i in 0..old.len() {
            let mut entry = old.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            if name == part {
                content = change(String::from_utf8(content).unwrap()).into_bytes();
            }
            new.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            new.write_all(&content).unwrap();
        }
        new.finish().unwrap().into_inner()
    }

    #[test]
    fn the_links_of_slides_work_in_the_pdf() {
        let spec = json!({ "slides": [{ "layout": "blank" }, { "layout": "blank" }] });
        let files = slides::Files::default();
        let (mut deck, _) = slides::create(spec.as_object().unwrap(), &files).unwrap();
        let web = "https://example.com/a";
        deck.edit(
            &[
                json!({ "op": "add_text_box", "slide": 1, "x": 40, "y": 40, "width": 300,
                    "text": [{ "runs": [{ "text": "web", "link": web }] }] }),
                json!({ "op": "add_text_box", "slide": 1, "x": 40, "y": 100, "width": 300,
                    "text": [{ "runs": [{ "text": "next", "link": "slide:2" }] }] }),
                json!({ "op": "add_shape", "slide": 1, "geometry": "rectangle", "alt_text": "button",
                    "x": 400, "y": 200, "width": 120, "height": 60 }),
            ],
            &files,
        )
        .unwrap();
        // The whole button gets the link of the first text box.
        let bytes = with_part(&deck.save().unwrap(), "ppt/slides/slide1.xml", |xml| {
            let start = xml.find("<a:hlinkClick").unwrap();
            let end = start + xml[start..].find("/>").unwrap() + 2;
            let linked = format!("descr=\"button\">{}</p:cNvPr>", &xml[start..end]);
            assert!(xml.contains("descr=\"button\"/>"));
            xml.replace("descr=\"button\"/>", &linked)
        });
        let laid_out = slides::layout(&bytes, "Plan.pptx", PageSelection::ALL).unwrap();
        let links = |pages: &str| {
            let (bytes, _) = convert(&laid_out, Path::new("Plan.pptx"), pages).unwrap();
            let doc = reader_core::Document::from_bytes(bytes, None).unwrap();
            doc.links(0)
        };
        let all = links("all");
        let to_web = |l: &&PageLink| l.target == LinkTarget::Uri(web.into());
        let areas: Vec<_> = all.iter().filter(to_web).map(|l| l.rect).collect();
        assert_eq!(areas.len(), 2, "{all:?}");
        let button = [400.0, 200.0, 520.0, 260.0];
        let is_button = |r: &[f32; 4]| r.iter().zip(button).all(|(a, b)| (a - b).abs() < 1.0);
        assert!(areas.iter().any(is_button), "{all:?}");
        assert!(
            all.iter()
                .any(|l| matches!(l.target, LinkTarget::Page { page: 1, .. })),
            "{all:?}"
        );
        // A page that is left out cannot be linked to.
        let first = links("1");
        assert_eq!(first.len(), 2, "{first:?}");
        assert!(first.iter().all(|l| to_web(&l)));
    }
}
