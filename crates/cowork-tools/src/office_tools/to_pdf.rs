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
        "Convert, export, or save a Word document (.docx), Excel spreadsheet or workbook (.xlsx, .xls, .csv), or PowerPoint slides (.pptx) as a new PDF file with selectable text and links. The Office file stays as it is. Check the result with pdf_render."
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
                _ if matches!(&*extension, "doc" | "rtf" | "odt") => {
                    return Err(format!(
                        "Only the text of a .{extension} file can be read, not its pages. Read it with doc_read, make a .docx with doc_create, and convert that."
                    ));
                }
                Some(DocumentKind::Word) => docs::layout,
                Some(DocumentKind::Excel) => sheets::layout,
                Some(DocumentKind::PowerPoint) => slides::layout,
                Some(DocumentKind::Pdf) => return Err("The file is already a PDF.".into()),
                None => {
                    return Err(
                        "office_to_pdf opens .docx, .xlsx, .xls, .xlsb, .ods, .csv, .tsv, .pptx, and .ppt files."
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
}
