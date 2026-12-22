//! Text from Office and PDF files for `read` and `grep`, and pointers from the plain file tools to
//! the tools that understand those files.

use std::io::Read as _;
use std::path::Path;

use cowork_office::{docs, sheets, slides};

use crate::context::{ToolError, ToolExecutionContext, ToolResult};
use crate::fs_tools::open_read_checked;
use crate::office_tools::MAX_OFFICE_BYTES;

/// A binary document that has its own tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DocumentKind {
    Word,
    Excel,
    PowerPoint,
    Pdf,
}

impl DocumentKind {
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "docx" | "docm" | "dotx" | "dotm" | "doc" | "odt" => Self::Word,
            "xlsx" | "xlsm" | "xltx" | "xltm" | "xlam" | "xls" | "xlt" | "xla" | "xlsb" | "ods" => {
                Self::Excel
            }
            "pptx" | "pptm" | "potx" | "potm" | "ppsx" | "ppsm" | "ppt" | "pps" => Self::PowerPoint,
            "pdf" => Self::Pdf,
            // A `.pot` file is more often a list of translations than a PowerPoint template.
            _ => return None,
        })
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Word => "Word document",
            Self::Excel => "spreadsheet",
            Self::PowerPoint => "presentation",
            Self::Pdf => "PDF",
        }
    }

    /// Names the tools that open this kind of file.
    pub(crate) fn reading_tools(self) -> &'static str {
        match self {
            Self::Word => "doc_read for structure and block ids, or doc_render to see the pages",
            Self::Excel => {
                "sheet_read for ranges, formulas, and formats, or sheet_render to see the sheets"
            }
            Self::PowerPoint => {
                "slides_read for structure and shape ids, or slides_render to see the slides"
            }
            Self::Pdf => {
                "pdf_text for chosen pages and scanned text, or pdf_render to see the pages"
            }
        }
    }

    /// Why `write` and `edit` refuse this file, and what to call instead.
    pub(crate) fn plain_text_refusal(self, path: &Path, tool: &str) -> ToolError {
        let instead = match self {
            Self::Word => "doc_create for a new file or doc_edit to change one",
            Self::Excel => "sheet_create for a new file or sheet_edit to change one",
            Self::PowerPoint => "slides_create for a new file or slides_edit to change one",
            Self::Pdf => {
                "office_to_pdf to make one from an Office file, or the pdf_* tools to change one"
            }
        };
        ToolError::InvalidArguments(format!(
            "{tool} only handles plain text, and {} is a {}. Use {instead}.",
            path.display(),
            self.noun()
        ))
    }

    /// Shown above the text that `read` returns.
    pub(crate) fn read_header(self, file_name: &str) -> String {
        format!(
            "{file_name} ({}), text only. Use {}.",
            self.noun(),
            self.reading_tools()
        )
    }
}

/// Passes the file's text to `sink` in pieces, until `sink` returns true or the text ends. A PDF
/// is read page by page, so an early stop skips the remaining pages.
///
/// Blocking. The path must have passed the read policy already.
pub(crate) fn stream_document_text(
    ctx: &ToolExecutionContext,
    path: &Path,
    kind: DocumentKind,
    sink: &mut dyn FnMut(&str) -> bool,
) -> ToolResult<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let failed = |e: String| ToolError::Execution(format!("Could not read {name}: {e}"));
    let mut bytes = Vec::new();
    open_read_checked(ctx, path)?
        .take(MAX_OFFICE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| failed(e.to_string()))?;
    if bytes.len() as u64 > MAX_OFFICE_BYTES {
        return Err(failed("it is larger than the 100 MiB limit.".into()));
    }
    let to_text = match kind {
        DocumentKind::Word => docs::to_text,
        DocumentKind::Excel => sheets::to_text,
        DocumentKind::PowerPoint => slides::to_text,
        DocumentKind::Pdf => return stream_pdf_text(ctx, bytes, sink).map_err(failed),
    };
    let text = to_text(&bytes, &name).map_err(failed)?;
    sink(&text);
    Ok(())
}

fn stream_pdf_text(
    ctx: &ToolExecutionContext,
    bytes: Vec<u8>,
    sink: &mut dyn FnMut(&str) -> bool,
) -> Result<(), String> {
    let doc = reader_core::Document::from_bytes(bytes, None)
        .map_err(|e| format!("{e}. If it has a password, call pdf_text with password_file."))?;
    let count = doc.page_count();
    for page in 0..count {
        if ctx.is_cancelled() {
            return Err("cancelled.".into());
        }
        let text = match doc.text_page(page) {
            Ok(page) => page.text(),
            Err(e) => format!("[This page could not be read: {e}]"),
        };
        let text = if text.trim().is_empty() {
            "[No text on this page. It may be a scan: call pdf_text, which can read scanned pages.]"
        } else {
            text.trim_end()
        };
        if sink(&format!("--- Page {} of {count} ---\n{text}\n", page + 1)) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_kinds_are_found_by_extension() {
        let kind = |name: &str| DocumentKind::from_path(Path::new(name));
        assert_eq!(kind("a/Report.DOCX"), Some(DocumentKind::Word));
        assert_eq!(kind("a.xlsm"), Some(DocumentKind::Excel));
        assert_eq!(kind("a.pptx"), Some(DocumentKind::PowerPoint));
        assert_eq!(kind("a.pdf"), Some(DocumentKind::Pdf));
        assert_eq!(kind("a.csv"), None);
        assert_eq!(kind("docx"), None);
    }
}
