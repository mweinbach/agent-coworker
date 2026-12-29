//! Built-in PDF inspection, OCR, rendering, and editing tools backed by Darkline's
//! `reader-core`, `reader-ops`, and `reader-mcp` crates.
//!
//! All 8 document tool families from `reader_mcp::pdf` (`pdf_find`, `pdf_pages`,
//! `pdf_annotations`, `pdf_forms`, `pdf_content`, `pdf_redact`, `pdf_document`, `pdf_export`) are
//! exposed alongside `pdf_text` (text extraction with optional OCR) and `pdf_render` (rasterizes a
//! page including annotations to PNG for vision-capable models). Reads go through
//! [`open_read_checked`], writes go through [`with_file_mutation`] (so sandbox policy, approvals,
//! task locks, cancellation, and symlink revalidation all apply), and every result returned from a
//! PDF is framed with [`reader_mcp::UNTRUSTED`].

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use cowork_inference::{MediaKind, MediaSource, ToolResultPart};
use reader_core::{
    CancelToken, Document, OcrCache, OcrEngine, OcrParams, RenderRequest, parse_page_range,
};
use reader_mcp::pdf::{self, Kind};
use reader_ops::Bytes;
use reader_ops::edit::{SaveOptions, SaveReport};
use serde_json::{Map, Value, json};

use crate::context::{
    BuiltinTool, ToolError, ToolExecutionContext, ToolExecutionPolicy, ToolOutput, ToolResult,
    assert_read_path_allowed, assert_write_path_allowed, resolve_tool_path,
};
use crate::fs_tools::{model_supports_image_input, open_read_checked};
use crate::mutation::{
    ExistingRead, StagedContent, authorize_file_change, with_file_mutation_staged,
};

const MAX_PDF_BYTES: u64 = 100 * 1024 * 1024;
const MAX_PASSWORD_FILE_BYTES: u64 = 4096;
const MAX_TEXT_PAGES: usize = 25;
const MAX_RENDER_PAGES: usize = 8;
const DEFAULT_RENDER_PAGES: usize = 4;
const DEFAULT_RENDER_DPI: f32 = 110.0;
const MIN_RENDER_DPI: f32 = 36.0;
const MAX_RENDER_DPI: f32 = 200.0;
const MAX_RENDER_SIDE: f32 = 2400.0;
const OCR_CACHE_APP_ID: &str = "com.cowork.desktop";

/// Canonical tool names registered by [`all_pdf_tools`].
pub const PDF_TOOL_NAMES: [&str; 10] = [
    "pdf_text",
    "pdf_render",
    "pdf_find",
    "pdf_pages",
    "pdf_annotations",
    "pdf_forms",
    "pdf_content",
    "pdf_redact",
    "pdf_document",
    "pdf_export",
];

static SHARED_OCR: OnceLock<Mutex<Option<OcrEngine>>> = OnceLock::new();

fn shared_ocr_engine() -> Result<OcrEngine, String> {
    let lock = SHARED_OCR.get_or_init(Mutex::default);
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(engine) = guard.as_ref() {
        return Ok(engine.clone());
    }
    let engine = OcrEngine::platform_default(None, Vec::new(), false).map_err(|e| e.to_string())?;
    *guard = Some(engine.clone());
    Ok(engine)
}

fn ocr_cache() -> Option<OcrCache> {
    OcrCache::default_dir(OCR_CACHE_APP_ID).map(|d| OcrCache::new(d, OcrCache::DEFAULT_MAX_BYTES))
}

fn format_byte_limit(cap: u64) -> String {
    if cap >= 1024 * 1024 && cap.is_multiple_of(1024 * 1024) {
        format!("{} MiB", cap / (1024 * 1024))
    } else {
        format!("{cap} bytes")
    }
}

struct CancelGuard {
    token: CancelToken,
    watcher: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        self.token.cancel();
        if let Some(handle) = self.watcher.take() {
            handle.abort();
        }
    }
}

fn linked_cancel_token(ctx: &ToolExecutionContext) -> CancelGuard {
    let token = CancelToken::new();
    if ctx.is_cancelled() {
        token.cancel();
        return CancelGuard {
            token,
            watcher: None,
        };
    }
    let watcher = ctx.cancel_rx.clone().map(|mut rx| {
        let cancel = token.clone();
        tokio::spawn(async move {
            if *rx.borrow() {
                cancel.cancel();
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    cancel.cancel();
                    break;
                }
            }
        })
    });
    CancelGuard { token, watcher }
}

fn derived_images_dir(dest: &Path) -> PathBuf {
    let base = dest.parent().unwrap_or_else(|| Path::new(""));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    base.join(format!("{stem}_images"))
}

fn read_checked_bytes(ctx: &ToolExecutionContext, path: &Path, cap: u64) -> ToolResult<Vec<u8>> {
    // Opening a path such as `\\host\share` contacts the host, so it is checked before that.
    let file = open_read_checked(ctx, &assert_read_path_allowed(path, ctx)?)?;
    let meta = file
        .metadata()
        .map_err(|e| ToolError::Execution(format!("Failed to stat {}: {e}", path.display())))?;
    if meta.len() > cap {
        return Err(ToolError::Execution(format!(
            "{} exceeds the {} PDF tool limit.",
            path.display(),
            format_byte_limit(cap)
        )));
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(cap + 1)
        .read_to_end(&mut buf)
        .map_err(|e| ToolError::Execution(format!("Failed to read {}: {e}", path.display())))?;
    if buf.len() as u64 > cap {
        return Err(ToolError::Execution(format!(
            "{} exceeds the {} PDF tool limit.",
            path.display(),
            format_byte_limit(cap)
        )));
    }
    Ok(buf)
}

fn read_optional_password(
    ctx: &ToolExecutionContext,
    args: &Map<String, Value>,
) -> ToolResult<Option<pdf::Secret>> {
    let Some(raw) = args.get("password_file").and_then(Value::as_str) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let resolved = resolve_tool_path(trimmed, &ctx.working_directory)?;
    let bytes = read_checked_bytes(ctx, &resolved, MAX_PASSWORD_FILE_BYTES)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| ToolError::InvalidArguments("password_file must be valid UTF-8.".into()))?;
    let line = text
        .lines()
        .next()
        .unwrap_or_default()
        .trim_end_matches('\r')
        .to_string();
    Ok(Some(pdf::Secret::new(line)))
}

fn untrusted_json_output(value: &Value) -> ToolOutput {
    ToolOutput::Content(vec![
        ToolResultPart::Text {
            text: reader_mcp::UNTRUSTED.to_owned(),
        },
        ToolResultPart::Text {
            text: serde_json::to_string(value).unwrap_or_else(|_| value.to_string()),
        },
    ])
}

fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG header failed: {e}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| format!("PNG encode failed: {e}"))?;
    }
    Ok(out)
}

fn new_ref_of(s: &str) -> Option<reader_ops::pdf::Ref> {
    let mut it = s.split_whitespace();
    let (num, gn, tag) = (it.next()?, it.next()?, it.next()?);
    if tag != "new" || it.next().is_some() {
        return None;
    }
    Some(reader_ops::pdf::Ref {
        src: reader_ops::pdf::Ref::NEW,
        num: num.parse::<u32>().ok()?,
        gn: gn.parse::<u16>().ok()?,
    })
}

fn map_new_ids(value: &mut Value, report: &SaveReport) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if matches!(k.as_str(), "id" | "widget")
                    && let Value::String(s) = v
                    && let Some(r) = new_ref_of(s)
                {
                    let (num, gn) = report.saved_ref(r);
                    *s = format!("{num} {gn}");
                }
                map_new_ids(v, report);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| map_new_ids(v, report)),
        _ => {}
    }
}

enum PdfWritePolicy {
    Deny,
    DryRunCheck,
    Authorized {
        files: Vec<PathBuf>,
        precreated_dir: Option<PathBuf>,
    },
}

struct CoworkPdfHost {
    ctx: ToolExecutionContext,
    password: Option<pdf::Secret>,
    write_policy: PdfWritePolicy,
}

impl pdf::Host for CoworkPdfHost {
    fn path(&self, p: &str, write: bool) -> Result<PathBuf, String> {
        if p == "-" {
            return Err("Standard input/output is not supported; pass a file path.".into());
        }
        if write {
            if self.ctx.read_only_role {
                return Err("Write operations are not allowed in this context.".into());
            }
            match &self.write_policy {
                PdfWritePolicy::Deny => {
                    return Err("Write operations are not allowed in this context.".into());
                }
                PdfWritePolicy::DryRunCheck => {
                    let resolved = resolve_tool_path(p, &self.ctx.working_directory)
                        .map_err(|e| e.to_string())?;
                    return assert_write_path_allowed(&resolved, &self.ctx)
                        .map_err(|e| e.to_string());
                }
                PdfWritePolicy::Authorized {
                    files,
                    precreated_dir,
                } => {
                    if self.ctx.is_cancelled() {
                        return Err("Write operation cancelled.".into());
                    }
                    self.ctx
                        .check_before_tool_invocation("write")
                        .map_err(|e| e.to_string())?;
                    let resolved = resolve_tool_path(p, &self.ctx.working_directory)
                        .map_err(|e| e.to_string())?;
                    let checked = assert_write_path_allowed(&resolved, &self.ctx)
                        .map_err(|e| e.to_string())?;
                    if precreated_dir.as_deref() == Some(checked.as_path()) {
                        if fs::symlink_metadata(&checked).is_ok_and(|m| m.is_dir()) {
                            return Ok(checked);
                        }
                        return Err(format!(
                            "Write path '{}' is not a valid images directory.",
                            checked.display()
                        ));
                    }
                    if !files.iter().any(|path| path == &checked) {
                        return Err(format!(
                            "Write path '{}' was not authorized.",
                            checked.display()
                        ));
                    }
                    if fs::symlink_metadata(&checked).is_ok() {
                        return Err(format!(
                            "{} already exists; pick a new destination path.",
                            checked.display()
                        ));
                    }
                    return Ok(checked);
                }
            }
        }
        let resolved =
            resolve_tool_path(p, &self.ctx.working_directory).map_err(|e| e.to_string())?;
        let checked = assert_read_path_allowed(&resolved, &self.ctx).map_err(|e| e.to_string())?;
        let file = open_read_checked(&self.ctx, &checked).map_err(|e| e.to_string())?;
        let meta = file
            .metadata()
            .map_err(|e| format!("Failed to stat {}: {e}", checked.display()))?;
        if meta.len() > MAX_PDF_BYTES {
            return Err(format!(
                "{} exceeds the {} PDF tool limit.",
                checked.display(),
                format_byte_limit(MAX_PDF_BYTES)
            ));
        }
        drop(file);
        Ok(checked)
    }

    fn password(&self) -> Option<String> {
        self.password.as_ref().map(|s| (**s).clone())
    }

    fn ask_password(&self, _file: &Path, _reason: &str) -> Result<pdf::Secret, pdf::Asked> {
        self.password.clone().ok_or(pdf::Asked::Unavailable)
    }
}

/// Returns all Darkline-backed built-in PDF tools (`pdf_text`, `pdf_render`, and the 8
/// `reader_mcp::pdf` tools).
pub fn all_pdf_tools() -> Vec<Arc<dyn BuiltinTool>> {
    let mut out: Vec<Arc<dyn BuiltinTool>> = vec![Arc::new(PdfTextTool), Arc::new(PdfRenderTool)];
    for tool in pdf::tools(Kind::File) {
        let inner_name = tool.name;
        out.push(Arc::new(PdfMcpTool {
            name: format!("pdf_{inner_name}"),
            inner_name,
            description: tool.description,
            input_schema: tool.input_schema,
        }));
    }
    out
}

struct PdfTextTool;

#[async_trait]
impl BuiltinTool for PdfTextTool {
    fn name(&self) -> &str {
        "pdf_text"
    }

    fn description(&self) -> &str {
        "Extract text from a PDF file using Darkline (with optional OCR for scanned pages). Pages are 1-based (default up to 10 pages, max 25 per call)."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the PDF file." },
                "pages": { "type": "string", "description": "1-based page range such as '1', '1-5', or '1,3,7' (max 25 pages)." },
                "ocr": { "type": "string", "enum": ["auto", "always", "never"], "description": "Run OCR on scanned pages ('auto' default), every requested page ('always'), or never ('never')." },
                "password_file": { "type": "string", "description": "Optional path to a file containing the PDF password on its first line." }
            },
            "required": ["file"]
        })
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::ParallelRead
    }

    async fn execute(
        &self,
        raw_args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let file = raw_args
            .get("file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ToolError::InvalidArguments("pdf_text requires 'file'.".into()))?
            .to_owned();
        let pages_spec = raw_args
            .get("pages")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let ocr_mode = raw_args
            .get("ocr")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_owned();
        if !matches!(ocr_mode.as_str(), "auto" | "always" | "never") {
            return Err(ToolError::InvalidArguments(
                "ocr must be 'auto', 'always', or 'never'.".into(),
            ));
        }
        if ctx.is_cancelled() {
            return Err(ToolError::Execution("pdf_text cancelled.".into()));
        }
        let password = read_optional_password(ctx, &raw_args)?;
        let resolved = resolve_tool_path(&file, &ctx.working_directory)?;
        let cancel_guard = linked_cancel_token(ctx);
        let cancel_token = cancel_guard.token.clone();
        let ctx_owned = ctx.clone();
        let value = tokio::task::spawn_blocking(move || -> ToolResult<Value> {
            let bytes = read_checked_bytes(&ctx_owned, &resolved, MAX_PDF_BYTES)?;
            let doc = Document::from_bytes(bytes, password.as_deref().map(String::as_str))
                .map_err(|e| ToolError::Execution(format!("Failed to open PDF: {e}")))?;
            let count = doc.page_count();
            let indices = match pages_spec {
                Some(spec) => parse_page_range(&spec, count)
                    .map_err(|e| ToolError::InvalidArguments(e.to_string()))?,
                None => (0..count.min(10)).collect(),
            };
            if indices.len() > MAX_TEXT_PAGES {
                return Err(ToolError::InvalidArguments(format!(
                    "pdf_text reads at most {MAX_TEXT_PAGES} pages per call; pass a narrower 'pages' range."
                )));
            }
            let cache = if ocr_mode == "never" {
                None
            } else {
                ocr_cache()
            };
            let mut out_pages = Vec::with_capacity(indices.len());
            let mut ocr_note: Option<String> = None;
            for page in indices {
                if cancel_token.is_cancelled() || ctx_owned.is_cancelled() {
                    return Err(ToolError::Execution("pdf_text cancelled.".into()));
                }
                let mut used_ocr = false;
                let should_ocr = match ocr_mode.as_str() {
                    "always" => true,
                    "auto" => doc
                        .ocr_regions(page)
                        .map(|r| !r.is_empty())
                        .unwrap_or(false),
                    _ => false,
                };
                if should_ocr {
                    match shared_ocr_engine() {
                        Ok(engine) => {
                            let params = OcrParams {
                                force: ocr_mode == "always",
                                ..OcrParams::default()
                            };
                            if let Ok(res) = doc.recognize_cached(
                                page,
                                &engine,
                                params,
                                cache.as_ref(),
                                &cancel_token,
                            ) && res.word_count() > 0
                            {
                                used_ocr = true;
                            }
                            if cancel_token.is_cancelled() || ctx_owned.is_cancelled() {
                                return Err(ToolError::Execution("pdf_text cancelled.".into()));
                            }
                        }
                        Err(err) => {
                            if ocr_note.is_none() {
                                ocr_note = Some(err);
                            }
                        }
                    }
                }
                let text = doc
                    .text_page(page)
                    .map(|tp| tp.text())
                    .map_err(|e| ToolError::Execution(format!("Page {}: {e}", page + 1)))?;
                out_pages.push(json!({
                    "page": page + 1,
                    "text": text,
                    "ocr": used_ocr
                }));
            }
            let mut body = json!({
                "file": file,
                "page_count": count,
                "pages": out_pages
            });
            if let Some(note) = ocr_note {
                body["ocr_unavailable"] = json!(note);
            }
            Ok(body)
        })
        .await
        .map_err(|e| ToolError::Execution(format!("pdf_text task failed: {e}")))??;
        Ok(untrusted_json_output(&value))
    }
}

struct PdfRenderTool;

#[async_trait]
impl BuiltinTool for PdfRenderTool {
    fn name(&self) -> &str {
        "pdf_render"
    }

    fn description(&self) -> &str {
        "Render PDF pages (including annotations, highlights, and form values) to PNG so you can visually inspect them. Ask for all the pages you need in one call, at most 8."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to the PDF file." },
                "pages": { "type": "string", "description": "1-based page range such as '2', '2-5', or '1,3,7' (max 8 pages). Default: the first 4." },
                "page": { "type": "integer", "minimum": 1, "description": "One page, instead of 'pages'." },
                "dpi": { "type": "number", "minimum": 36, "maximum": 200, "description": "Resolution in DPI (default 110, max 200)." },
                "annotations": { "type": "boolean", "description": "Include annotation appearances (default true)." },
                "password_file": { "type": "string", "description": "Optional path to a file containing the PDF password on its first line." }
            },
            "required": ["file"]
        })
    }

    fn execution_policy(&self) -> ToolExecutionPolicy {
        ToolExecutionPolicy::ParallelRead
    }

    async fn execute(
        &self,
        raw_args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let file = raw_args
            .get("file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ToolError::InvalidArguments("pdf_render requires 'file'.".into()))?
            .to_owned();
        let has_page = raw_args.get("page").is_some_and(|v| !v.is_null());
        let page_1 = if has_page {
            Some(
                raw_args
                    .get("page")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .filter(|&v| v >= 1)
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("pdf_render requires 'page' >= 1.".into())
                    })?,
            )
        } else {
            None
        };
        let pages_spec = raw_args
            .get("pages")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if page_1.is_some() && pages_spec.is_some() {
            return Err(ToolError::InvalidArguments(
                "Provide either 'page' or 'pages', not both.".into(),
            ));
        }
        let dpi = raw_args
            .get("dpi")
            .and_then(Value::as_f64)
            .map(|v| (v as f32).clamp(MIN_RENDER_DPI, MAX_RENDER_DPI))
            .unwrap_or(DEFAULT_RENDER_DPI);
        let annotations = raw_args
            .get("annotations")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if ctx.is_cancelled() {
            return Err(ToolError::Execution("pdf_render cancelled.".into()));
        }
        let password = read_optional_password(ctx, &raw_args)?;
        let resolved = resolve_tool_path(&file, &ctx.working_directory)?;
        let can_see_images = model_supports_image_input(ctx);
        let cancel_guard = linked_cancel_token(ctx);
        let cancel_token = cancel_guard.token.clone();
        let ctx_owned = ctx.clone();

        let (count, rendered) = tokio::task::spawn_blocking(
            move || -> ToolResult<(usize, Vec<(usize, u32, u32, Vec<u8>)>)> {
                let bytes = read_checked_bytes(&ctx_owned, &resolved, MAX_PDF_BYTES)?;
                if cancel_token.is_cancelled() || ctx_owned.is_cancelled() {
                    return Err(ToolError::Execution("pdf_render cancelled.".into()));
                }
                let doc = Document::from_bytes(bytes, password.as_deref().map(String::as_str))
                    .map_err(|e| ToolError::Execution(format!("Failed to open PDF: {e}")))?;
                let count = doc.page_count();
                let indices: Vec<usize> = if let Some(p1) = page_1 {
                    let page = p1 - 1;
                    if page >= count {
                        return Err(ToolError::InvalidArguments(format!(
                            "Page {p1} is out of range (document has {count} pages)."
                        )));
                    }
                    vec![page]
                } else if let Some(spec) = pages_spec {
                    let parsed = parse_page_range(&spec, count)
                        .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
                    if parsed.len() > MAX_RENDER_PAGES {
                        return Err(ToolError::InvalidArguments(format!(
                            "pdf_render renders at most {MAX_RENDER_PAGES} pages per call; pass a narrower 'pages' range."
                        )));
                    }
                    parsed
                } else {
                    (0..count.min(DEFAULT_RENDER_PAGES)).collect()
                };
                let mut out = Vec::with_capacity(indices.len());
                for page in indices {
                    if cancel_token.is_cancelled() || ctx_owned.is_cancelled() {
                        return Err(ToolError::Execution("pdf_render cancelled.".into()));
                    }
                    let size = doc
                        .page_size(page)
                        .map_err(|e| ToolError::Execution(e.to_string()))?;
                    let long = size.w.max(size.h).max(1.0);
                    let scale = (dpi / 72.0).min(MAX_RENDER_SIDE / long);
                    let mut req = RenderRequest::page(page, scale);
                    req.annotations = annotations;
                    let bmp = doc.render(&req, &cancel_token).map_err(|e| {
                        if cancel_token.is_cancelled() || ctx_owned.is_cancelled() {
                            ToolError::Execution("pdf_render cancelled.".into())
                        } else {
                            ToolError::Execution(format!("Render failed: {e}"))
                        }
                    })?;
                    if cancel_token.is_cancelled() || ctx_owned.is_cancelled() {
                        return Err(ToolError::Execution("pdf_render cancelled.".into()));
                    }
                    let png = encode_rgba_png(bmp.width, bmp.height, &bmp.data)
                        .map_err(ToolError::Execution)?;
                    out.push((page + 1, bmp.width, bmp.height, png));
                }
                Ok((count, out))
            },
        )
        .await
        .map_err(|e| ToolError::Execution(format!("pdf_render task failed: {e}")))??;

        if !can_see_images {
            if rendered.len() == 1 {
                let (p1, width, height, _) = &rendered[0];
                return Ok(ToolOutput::Text(format!(
                    "Rendered {file} page {p1}/{count} ({width}x{height} px), but the active model does not support image inputs. Use pdf_text, pdf_annotations, or pdf_find instead."
                )));
            }
            let labels: Vec<String> = rendered.iter().map(|(p, ..)| p.to_string()).collect();
            return Ok(ToolOutput::Text(format!(
                "Rendered {file} pages {} of {count}, but the active model does not support image inputs. Use pdf_text, pdf_annotations, or pdf_find instead.",
                labels.join(", ")
            )));
        }
        let mut parts = Vec::with_capacity(1 + rendered.len() * 2);
        parts.push(ToolResultPart::Text {
            text: reader_mcp::UNTRUSTED.to_owned(),
        });
        for (p1, width, height, png_bytes) in rendered {
            parts.push(ToolResultPart::Text {
                text: format!("PDF page {p1} of {count} ({file}, {width}x{height} px)"),
            });
            parts.push(ToolResultPart::Media {
                kind: MediaKind::Image,
                source: MediaSource::Base64 {
                    mime_type: "image/png".to_owned(),
                    data: data_encoding::BASE64.encode(&png_bytes),
                },
            });
        }
        Ok(ToolOutput::Content(parts))
    }
}

struct PdfMcpTool {
    name: String,
    inner_name: String,
    description: String,
    input_schema: Value,
}

impl PdfMcpTool {
    fn is_read_only_call(&self, args: &Map<String, Value>) -> bool {
        let Some(op) = pdf::op_of(&self.inner_name, args) else {
            return false;
        };
        if matches!(op, "convert" | "extract_attachment") {
            return false;
        }
        if args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return true;
        }
        pdf::reads(op)
    }
}

#[async_trait]
impl BuiltinTool for PdfMcpTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        self.input_schema.clone()
    }

    fn execution_policy_for_call(
        &self,
        raw_args: &Map<String, Value>,
        _ctx: &ToolExecutionContext,
    ) -> ToolExecutionPolicy {
        if self.is_read_only_call(raw_args) {
            ToolExecutionPolicy::ParallelRead
        } else {
            ToolExecutionPolicy::Sequential
        }
    }

    async fn execute(
        &self,
        mut args: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        reader_mcp::typed(&self.input_schema, &mut args).map_err(ToolError::InvalidArguments)?;
        let file = args
            .get("file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ToolError::InvalidArguments(format!("{} requires 'file'.", self.name)))?
            .to_owned();
        let op = pdf::op_of(&self.inner_name, &args)
            .unwrap_or_default()
            .to_owned();
        let dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let in_place = args
            .get("in_place")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let to = args
            .get("to")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let output = args
            .get("output")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if ctx.is_cancelled() {
            return Err(ToolError::Execution(format!("{} cancelled.", self.name)));
        }
        let password = read_optional_password(ctx, &args)?;
        let src_path = resolve_tool_path(&file, &ctx.working_directory)?;
        let inner_name = self.inner_name.clone();
        let exports_to_file = matches!(op.as_str(), "convert" | "extract_attachment");
        let is_read = pdf::reads(&op) && !exports_to_file;

        let mut write_policy = PdfWritePolicy::Deny;
        let mut precreate_img_dir: Option<(PathBuf, PathBuf)> = None;
        if exports_to_file {
            if ctx.read_only_role {
                return Err(ToolError::PathDenied(
                    "Export/extract writes are not allowed in a read-only role.".into(),
                ));
            }
            if args
                .get("to")
                .and_then(Value::as_str)
                .is_some_and(|raw| raw.trim().is_empty())
                || args
                    .get("output")
                    .and_then(Value::as_str)
                    .is_some_and(|raw| raw.trim().is_empty())
            {
                return Err(ToolError::InvalidArguments(
                    "Export destination must not be empty.".into(),
                ));
            }
            let dest = match (to.as_deref(), output.as_deref()) {
                (Some(t), Some(o)) if t != o => {
                    return Err(ToolError::InvalidArguments(
                        "Pass either 'to' or 'output', or the same path for both.".into(),
                    ));
                }
                (Some(t), _) => t.to_owned(),
                (None, Some(o)) => o.to_owned(),
                (None, None) => {
                    return Err(ToolError::InvalidArguments(format!(
                        "{} '{op}' requires 'to' or 'output'.",
                        self.name
                    )));
                }
            };
            if dest == "-" {
                return Err(ToolError::InvalidArguments(
                    "Export destination must be a file path, not '-'.".into(),
                ));
            }
            args.insert("to".into(), json!(&dest));
            args.remove("output");

            let dest_path = resolve_tool_path(&dest, &ctx.working_directory)?;
            let checked_dest = assert_write_path_allowed(&dest_path, ctx)?;

            let is_markdown = op == "convert"
                && args
                    .get("format")
                    .and_then(Value::as_str)
                    .unwrap_or("markdown")
                    == "markdown";
            let explicit_images_dir = if is_markdown {
                match args
                    .get("images_dir")
                    .and_then(Value::as_str)
                    .map(str::trim)
                {
                    Some("") => {
                        return Err(ToolError::InvalidArguments(
                            "'images_dir' must not be empty.".into(),
                        ));
                    }
                    Some(trimmed) => {
                        let owned = trimmed.to_owned();
                        args.insert("images_dir".into(), json!(&owned));
                        Some(owned)
                    }
                    None => None,
                }
            } else {
                None
            };
            let wants_images = is_markdown
                && (args.get("images").and_then(Value::as_bool) == Some(true)
                    || explicit_images_dir.is_some());
            let checked_img_dir = if wants_images {
                let img_dir_path = match explicit_images_dir.as_deref() {
                    Some(dir) => resolve_tool_path(dir, &ctx.working_directory)?,
                    None => derived_images_dir(&checked_dest),
                };
                Some((assert_write_path_allowed(&img_dir_path, ctx)?, img_dir_path))
            } else {
                None
            };

            if dry_run {
                write_policy = PdfWritePolicy::DryRunCheck;
            } else {
                if fs::symlink_metadata(&checked_dest).is_ok() {
                    return Err(ToolError::InvalidArguments(format!(
                        "{} already exists; pick a new destination path.",
                        dest_path.display()
                    )));
                }
                if let Some((checked_dir, raw_dir)) = checked_img_dir.as_ref()
                    && fs::symlink_metadata(checked_dir).is_ok()
                {
                    return Err(ToolError::InvalidArguments(format!(
                        "{} already exists; pick a new 'images_dir' path.",
                        raw_dir.display()
                    )));
                }
                let auth_dest = authorize_file_change(&dest_path, ctx, "write").await?;
                if wants_images {
                    let img_dir_path = match explicit_images_dir.as_deref() {
                        Some(dir) => resolve_tool_path(dir, &ctx.working_directory)?,
                        None => derived_images_dir(&auth_dest),
                    };
                    let auth_img_dir = authorize_file_change(&img_dir_path, ctx, "write").await?;
                    if auth_img_dir == auth_dest {
                        return Err(ToolError::InvalidArguments(
                            "'images_dir' must differ from the export destination file.".into(),
                        ));
                    }
                    precreate_img_dir = Some((img_dir_path, auth_img_dir));
                }
                write_policy = PdfWritePolicy::Authorized {
                    files: vec![auth_dest],
                    precreated_dir: None,
                };
            }
        }

        if is_read || exports_to_file || dry_run {
            let ctx_owned = ctx.clone();
            let answer = tokio::task::spawn_blocking(move || -> ToolResult<Value> {
                let bytes = read_checked_bytes(&ctx_owned, &src_path, MAX_PDF_BYTES)?;
                let mut edit_doc = reader_ops::edit::open(
                    Arc::new(Bytes::Owned(bytes)),
                    password.as_deref().map(String::as_str),
                    Some(&src_path),
                )
                .map_err(|e| ToolError::Execution(format!("Failed to open PDF: {e}")))?;
                let base = edit_doc
                    .engine_document(0)
                    .map_err(|e| ToolError::Execution(format!("Failed to open PDF: {e}")))?;
                let mut created_img_dir: Option<PathBuf> = None;
                if let Some((raw_img_dir, auth_img_dir)) = precreate_img_dir {
                    if let Some(parent) = auth_img_dir.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        if !parent.exists() {
                            fs::create_dir_all(parent).map_err(|e| {
                                ToolError::Execution(format!(
                                    "Failed to create parent directory for {}: {e}",
                                    raw_img_dir.display()
                                ))
                            })?;
                        }
                        let rechecked = assert_write_path_allowed(&raw_img_dir, &ctx_owned)?;
                        let real_parent = fs::canonicalize(parent).map_err(|e| {
                            ToolError::Execution(format!(
                                "Failed to verify parent directory {}: {e}",
                                parent.display()
                            ))
                        })?;
                        if rechecked != auth_img_dir || real_parent != parent {
                            return Err(ToolError::PathDenied(format!(
                                "Write path '{}' changed before export.",
                                raw_img_dir.display()
                            )));
                        }
                    }
                    match fs::create_dir(&auth_img_dir) {
                        Ok(()) => created_img_dir = Some(auth_img_dir),
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            return Err(ToolError::InvalidArguments(format!(
                                "{} already exists; pick a new 'images_dir' path.",
                                raw_img_dir.display()
                            )));
                        }
                        Err(e) => {
                            return Err(ToolError::Execution(format!(
                                "Failed to create {}: {e}",
                                raw_img_dir.display()
                            )));
                        }
                    }
                }
                if let PdfWritePolicy::Authorized { precreated_dir, .. } = &mut write_policy {
                    *precreated_dir = created_img_dir.clone();
                }
                let host = CoworkPdfHost {
                    ctx: ctx_owned,
                    password,
                    write_policy,
                };
                let call_res =
                    pdf::call(Kind::File, &inner_name, &args, &mut edit_doc, &base, &host)
                        .map_err(ToolError::InvalidArguments);
                if let Some(ref dir) = created_img_dir {
                    // Remove the pre-created directory if no images were written into it.
                    let _ = fs::remove_dir(dir);
                }
                let mut done = call_res?;
                if dry_run && !done.ops.is_empty() {
                    done.answer["dry_run"] = json!(true);
                }
                Ok(done.answer)
            })
            .await
            .map_err(|e| ToolError::Execution(format!("{} task failed: {e}", self.name)))??;
            return Ok(untrusted_json_output(&answer));
        }

        // Mutating operation: require explicit `output` or `in_place`, and run via
        // `with_file_mutation_staged` so approvals, sandbox checks, locks, and atomic staging apply.
        if ctx.read_only_role {
            return Err(ToolError::PathDenied(format!(
                "{} '{op}' modifies a PDF and is not allowed in a read-only role.",
                self.name
            )));
        }
        if in_place && output.is_some() {
            return Err(ToolError::InvalidArguments(
                "Pass either 'output' or 'in_place', not both.".into(),
            ));
        }
        if !in_place && output.is_none() {
            return Err(ToolError::InvalidArguments(format!(
                "{} '{op}' modifies the document; pass 'output' (a new file) or 'in_place: true'.",
                self.name
            )));
        }

        let target_path = if in_place {
            src_path.clone()
        } else {
            let out_raw = output.as_deref().expect("checked above");
            if out_raw == "-" {
                return Err(ToolError::InvalidArguments(
                    "'output' must be a file path, not '-'.".into(),
                ));
            }
            resolve_tool_path(out_raw, &ctx.working_directory)?
        };
        if !in_place {
            let checked = assert_write_path_allowed(&target_path, ctx)?;
            if fs::symlink_metadata(&checked).is_ok() {
                return Err(ToolError::InvalidArguments(format!(
                    "{} already exists; pick a new 'output' path or pass 'in_place: true'.",
                    target_path.display()
                )));
            }
        }

        let ctx_owned = ctx.clone();
        let target_for_msg = target_path.clone();
        let read_mode = if in_place {
            ExistingRead::Prefix(MAX_PDF_BYTES as usize)
        } else {
            ExistingRead::Prefix(0)
        };
        let answer = with_file_mutation_staged(
            &target_path,
            ctx,
            "edit",
            read_mode,
            move |snapshot| -> ToolResult<(StagedContent, Value)> {
                let src_bytes = if in_place {
                    if snapshot.bytes_truncated {
                        return Err(ToolError::Execution(format!(
                            "{} exceeds the {} PDF tool limit.",
                            src_path.display(),
                            format_byte_limit(MAX_PDF_BYTES)
                        )));
                    }
                    snapshot.bytes.ok_or_else(|| {
                        ToolError::Execution(format!("File not found: {}", src_path.display()))
                    })?
                } else {
                    if snapshot.exists {
                        return Err(ToolError::InvalidArguments(format!(
                            "{} already exists; pick a new 'output' path or pass 'in_place: true'.",
                            target_for_msg.display()
                        )));
                    }
                    read_checked_bytes(&ctx_owned, &src_path, MAX_PDF_BYTES)?
                };
                let mut edit_doc = reader_ops::edit::open(
                    Arc::new(Bytes::Owned(src_bytes)),
                    password.as_deref().map(String::as_str),
                    Some(&src_path),
                )
                .map_err(|e| ToolError::Execution(format!("Failed to open PDF: {e}")))?;
                let base = edit_doc
                    .engine_document(0)
                    .map_err(|e| ToolError::Execution(format!("Failed to open PDF: {e}")))?;
                let host = CoworkPdfHost {
                    ctx: ctx_owned,
                    password,
                    write_policy: PdfWritePolicy::Deny,
                };
                let mut done =
                    pdf::call(Kind::File, &inner_name, &args, &mut edit_doc, &base, &host)
                        .map_err(ToolError::InvalidArguments)?;
                if done.ops.is_empty() {
                    return Err(ToolError::Execution(format!(
                        "No document changes applied: {}",
                        done.answer
                    )));
                }
                let mut out_bytes = Vec::new();
                let report = edit_doc
                    .save_to(
                        &mut out_bytes,
                        &SaveOptions {
                            new_file: !in_place,
                            no_overwrite: !in_place,
                            ..Default::default()
                        },
                    )
                    .map_err(|e| ToolError::Execution(format!("Failed to save PDF: {e}")))?;
                map_new_ids(&mut done.answer, &report);
                done.answer["written"] = json!(target_for_msg.to_string_lossy());
                done.answer["bytes"] = json!(report.bytes);
                done.answer["dry_run"] = json!(false);
                Ok((StagedContent::Replace(out_bytes), done.answer))
            },
        )
        .await?;

        Ok(untrusted_json_output(&answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::create_builtin_tools;
    use cowork_config::ProviderName;

    fn sample_pdf() -> Vec<u8> {
        let mut data = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        let stream = "BT /F1 12 Tf 10 50 Td (Hello Darkline MCP) Tj ET\n";
        for object in [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        ] {
            offsets.push(data.len());
            data.push_str(&format!("{} 0 obj\n{object}\nendobj\n", offsets.len()));
        }
        let xref = data.len();
        data.push_str("xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            data.push_str(&format!("{offset:010} 00000 n \n"));
        }
        data.push_str(&format!(
            "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        ));
        data.into_bytes()
    }

    fn setup() -> (tempfile::TempDir, ToolExecutionContext, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let home = tmp.path().join("home");
        fs::create_dir(&ws).unwrap();
        fs::create_dir(&home).unwrap();
        let ws_canon = fs::canonicalize(&ws).unwrap();
        let pdf_path = ws_canon.join("report.pdf");
        fs::write(&pdf_path, sample_pdf()).unwrap();
        let ctx = ToolExecutionContext::new_for_tests(
            fs::canonicalize(&home).unwrap(),
            ws_canon,
            ProviderName::Openai,
            "gpt-5.4",
        );
        (tmp, ctx, pdf_path)
    }

    fn parse_untrusted_json(output: ToolOutput) -> Value {
        let ToolOutput::Content(parts) = output else {
            panic!("expected untrusted content output, got {output:?}");
        };
        assert!(
            matches!(&parts[0], ToolResultPart::Text { text } if text == reader_mcp::UNTRUSTED)
        );
        let ToolResultPart::Text { text } = &parts[1] else {
            panic!("expected json text part");
        };
        serde_json::from_str(text).unwrap()
    }

    #[tokio::test]
    async fn pdf_tools_read_search_annotate_render_and_enforce_boundaries() {
        let (_tmp, ctx, _pdf_path) = setup();
        let tools = create_builtin_tools(&ctx);
        for name in PDF_TOOL_NAMES {
            assert!(tools.contains_key(name), "missing builtin tool {name}");
        }

        // Extract text (with untrusted framing).
        let text_out = tools["pdf_text"]
            .execute(
                json!({ "file": "report.pdf", "ocr": "never" })
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap();
        let text_json = parse_untrusted_json(text_out);
        assert_eq!(text_json["page_count"], 1);
        assert!(
            text_json["pages"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Hello Darkline MCP")
        );

        // Search via reader_mcp::pdf find.
        let find_out = tools["pdf_find"]
            .execute(
                json!({ "file": "report.pdf", "query": "darkline" })
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap();
        let find_json = parse_untrusted_json(find_out);
        assert_eq!(
            find_json["count"].as_u64(),
            Some(1),
            "expected one find hit: {find_json}"
        );
        assert_eq!(
            find_json["matches"].as_array().map(Vec::len),
            Some(1),
            "expected one find match entry: {find_json}"
        );

        // Add a sticky note in place, verify saved object ref mapping, and list it back.
        let add_out = tools["pdf_annotations"]
            .execute(
                json!({
                    "file": "report.pdf",
                    "op": "add",
                    "marks": [{
                        "kind": "note",
                        "page": 1,
                        "at": [30, 30],
                        "text": "Agent comment"
                    }],
                    "in_place": true
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap();
        let add_json = parse_untrusted_json(add_out);
        assert_eq!(add_json["dry_run"], false);
        let added_id = add_json["added"][0]["id"].as_str().unwrap();
        assert!(
            !added_id.ends_with("new"),
            "expected saved ref, got {added_id}"
        );

        let list_out = tools["pdf_annotations"]
            .execute(
                json!({ "file": "report.pdf", "op": "list" })
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap();
        let list_json = parse_untrusted_json(list_out);
        assert!(
            list_json.to_string().contains("Agent comment"),
            "expected saved note in list: {list_json}"
        );

        // Render page 1 to PNG with annotations included.
        let render_out = tools["pdf_render"]
            .execute(
                json!({ "file": "report.pdf", "page": 1, "dpi": 72 })
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap();
        let ToolOutput::Content(parts) = render_out else {
            panic!("expected media output");
        };
        assert!(parts.iter().any(|p| matches!(
            p,
            ToolResultPart::Media {
                kind: MediaKind::Image,
                source: MediaSource::Base64 { mime_type, data }
            } if mime_type == "image/png" && !data.is_empty()
        )));

        // Multi-page and default `pdf_render` calls work; combining `page` and `pages` is rejected.
        let default_out = tools["pdf_render"]
            .execute(
                json!({ "file": "report.pdf", "dpi": 72 })
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap();
        assert!(matches!(default_out, ToolOutput::Content(ref p) if p.len() >= 3));
        assert!(
            tools["pdf_render"]
                .execute(
                    json!({ "file": "report.pdf", "page": 1, "pages": "1" })
                        .as_object()
                        .unwrap()
                        .clone(),
                    &ctx,
                )
                .await
                .is_err()
        );

        // Read-only role blocks mutating PDF calls while allowing reads.
        let mut ro_ctx = ctx.clone();
        ro_ctx.read_only_role = true;
        assert!(
            tools["pdf_annotations"]
                .execute(
                    json!({
                        "file": "report.pdf",
                        "op": "add",
                        "marks": [{ "kind": "note", "page": 1, "at": [10, 10], "text": "nope" }],
                        "in_place": true
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    &ro_ctx,
                )
                .await
                .is_err()
        );
        assert!(
            tools["pdf_annotations"]
                .execute(
                    json!({ "file": "report.pdf", "op": "list" })
                        .as_object()
                        .unwrap()
                        .clone(),
                    &ro_ctx,
                )
                .await
                .is_ok()
        );

        // Path traversal outside the workspace is denied.
        assert!(
            tools["pdf_text"]
                .execute(
                    json!({ "file": "../outside.pdf" })
                        .as_object()
                        .unwrap()
                        .clone(),
                    &ctx,
                )
                .await
                .is_err()
        );
    }

    struct RecordingApproval {
        allow: bool,
        paths: Mutex<Vec<PathBuf>>,
    }

    #[async_trait]
    impl crate::context::ApprovalHandler for RecordingApproval {
        async fn approve_command(
            &self,
            _req: crate::context::ApprovalDecisionRequest,
        ) -> Result<bool, String> {
            Ok(self.allow)
        }

        async fn approve_file_change(
            &self,
            path: &Path,
            _reason: Option<&str>,
        ) -> Result<bool, String> {
            self.paths.lock().unwrap().push(path.to_path_buf());
            Ok(self.allow)
        }

        async fn ask_user(
            &self,
            _question: &str,
            _options: Option<Vec<String>>,
        ) -> Result<String, String> {
            Err("unexpected ask_user".into())
        }
    }

    #[tokio::test]
    async fn pdf_export_authorizes_to_and_images_dir_rejects_mismatch_and_skips_dry_run_prompt() {
        let (tmp, mut ctx, _pdf_path) = setup();
        let deny = Arc::new(RecordingApproval {
            allow: false,
            paths: Mutex::new(Vec::new()),
        });
        ctx.approval_handler = Some(deny.clone());
        let tools = create_builtin_tools(&ctx);

        // Passing `to` without `output` must still hit approval and fail when denied.
        let err = tools["pdf_export"]
            .execute(
                json!({ "file": "report.pdf", "op": "convert", "to": "out.md" })
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not approved"), "{err}");
        assert!(!ctx.working_directory.join("out.md").exists());
        assert_eq!(
            *deny.paths.lock().unwrap(),
            vec![ctx.working_directory.join("out.md")]
        );

        // Mismatched `to` and `output` are rejected before prompting.
        deny.paths.lock().unwrap().clear();
        let err = tools["pdf_export"]
            .execute(
                json!({
                    "file": "report.pdf",
                    "op": "convert",
                    "to": "a.md",
                    "output": "b.md"
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::InvalidArguments(_)), "{err}");
        assert!(deny.paths.lock().unwrap().is_empty());

        // Dry run succeeds without prompting or writing.
        let dry = tools["pdf_export"]
            .execute(
                json!({
                    "file": "report.pdf",
                    "op": "convert",
                    "to": "dry.md",
                    "images": true,
                    "dry_run": true
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(parse_untrusted_json(dry)["dry_run"], json!(true));
        assert!(deny.paths.lock().unwrap().is_empty());
        assert!(!ctx.working_directory.join("dry.md").exists());

        // Approved markdown export with `images: true` authorizes both file and derived dir.
        let allow = Arc::new(RecordingApproval {
            allow: true,
            paths: Mutex::new(Vec::new()),
        });
        ctx.approval_handler = Some(allow.clone());
        let ok = tools["pdf_export"]
            .execute(
                json!({
                    "file": "report.pdf",
                    "op": "convert",
                    "to": "with_imgs.md",
                    "images": true
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap();
        assert!(parse_untrusted_json(ok)["bytes"].as_u64().unwrap_or(0) > 0);
        assert!(ctx.working_directory.join("with_imgs.md").exists());
        assert_eq!(
            *allow.paths.lock().unwrap(),
            vec![
                ctx.working_directory.join("with_imgs.md"),
                ctx.working_directory.join("with_imgs_images"),
            ]
        );

        // Existing `images_dir` is rejected so extracted images cannot overwrite existing files.
        let existing_dir = ctx.working_directory.join("existing_imgs");
        fs::create_dir(&existing_dir).unwrap();
        let err = tools["pdf_export"]
            .execute(
                json!({
                    "file": "report.pdf",
                    "op": "convert",
                    "to": "blocked.md",
                    "images_dir": "existing_imgs"
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::InvalidArguments(_)), "{err}");
        assert!(!ctx.working_directory.join("blocked.md").exists());

        // Out-of-workspace existing `output` returns PathDenied instead of leaking existence.
        let outside = tmp.path().join("outside-secret.pdf");
        fs::write(&outside, b"secret").unwrap();
        let err = tools["pdf_annotations"]
            .execute(
                json!({
                    "file": "report.pdf",
                    "op": "add",
                    "marks": [{ "kind": "note", "page": 1, "at": [10, 10], "text": "x" }],
                    "output": "../outside-secret.pdf"
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::PathDenied(_)), "{err}");
    }

    #[tokio::test]
    async fn pdf_tools_respect_cancellation_and_format_small_byte_limits() {
        let (_tmp, mut ctx, _pdf_path) = setup();
        let pw_file = ctx.working_directory.join("pw.txt");
        fs::write(&pw_file, vec![b'a'; (MAX_PASSWORD_FILE_BYTES + 1) as usize]).unwrap();
        let tools = create_builtin_tools(&ctx);

        let err = tools["pdf_text"]
            .execute(
                json!({ "file": "report.pdf", "password_file": "pw.txt" })
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("4096 bytes"), "{err}");

        let (tx, rx) = tokio::sync::watch::channel(true);
        ctx.cancel_rx = Some(rx);
        let text_err = tools["pdf_text"]
            .execute(
                json!({ "file": "report.pdf" }).as_object().unwrap().clone(),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(text_err.to_string().contains("cancelled"), "{text_err}");
        let render_err = tools["pdf_render"]
            .execute(
                json!({ "file": "report.pdf", "page": 1 })
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(render_err.to_string().contains("cancelled"), "{render_err}");
        drop(tx);
    }

    #[test]
    fn pdf_host_secondary_read_checks_regular_file_and_size_limit() {
        let (_tmp, ctx, _pdf_path) = setup();
        let host = CoworkPdfHost {
            ctx: ctx.clone(),
            password: None,
            write_policy: PdfWritePolicy::Deny,
        };

        let ok_file = ctx.working_directory.join("note.txt");
        fs::write(&ok_file, b"hello").unwrap();
        assert_eq!(pdf::Host::path(&host, "note.txt", false).unwrap(), ok_file);

        let subdir = ctx.working_directory.join("subdir");
        fs::create_dir(&subdir).unwrap();
        assert!(pdf::Host::path(&host, "subdir", false).is_err());

        let big = ctx.working_directory.join("oversized.bin");
        fs::File::create(&big)
            .unwrap()
            .set_len(MAX_PDF_BYTES + 1)
            .unwrap();
        let err = pdf::Host::path(&host, "oversized.bin", false).unwrap_err();
        assert!(err.contains("exceeds"), "{err}");

        #[cfg(unix)]
        {
            let fifo = ctx.working_directory.join("pipe.bin");
            let c_fifo = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: `c_fifo` is a valid NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
            assert!(pdf::Host::path(&host, "pipe.bin", false).is_err());
        }
    }
}
