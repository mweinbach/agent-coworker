//! Built-in `html_render` and `html_preview` tools matching t3code's inline HTML visual system.
//!
//! `html_render` stores bootstrapped, self-contained HTML under `<cowork_home>/html-renders/`
//! (never mutating the caller's workspace, so read-only sandboxes and Quick chats may use it)
//! and returns a structured `htmlRender` reference that clients mount directly from the tool
//! result. `html_preview` delegates rendering to [`HtmlPreviewBridge`] (offscreen `WKWebView` on
//! macOS) so the model can inspect a screenshot, measured height, console logs, and missing images
//! before publishing.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use async_trait::async_trait;
use cowork_config::ensure_private_dir_sync;
use cowork_config::sync::Mutex;
use cowork_inference::{MediaKind, MediaSource, ToolResultPart};
use cowork_protocol::html_render::{
    HTML_PREVIEW_TOOL_NAME, HTML_RENDER_COLUMN_WIDTH, HTML_RENDER_LAYOUT_GUIDE,
    HTML_RENDER_MAX_HEIGHT, HTML_RENDER_MAX_IMAGE_BYTES, HTML_RENDER_MAX_INLINE_CHARS,
    HTML_RENDER_MAX_PAGE_BYTES, HTML_RENDER_MAX_TITLE_CHARS, HTML_RENDER_MAX_WIDTH,
    HTML_RENDER_MEASURE_WIDTHS, HTML_RENDER_MIN_HEIGHT, HTML_RENDER_MIN_WIDTH,
    HTML_RENDER_THEME_GUIDE, HTML_RENDER_TOOL_NAME, HTML_TO_PDF_TOOL_NAME, HtmlRenderRef,
    find_viewport_height_unit, inject_bootstrap, is_valid_attachment_id, starts_with_html_document,
};
use cowork_sandbox::SandboxPolicy;
use data_encoding::BASE64;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::context::{
    BuiltinTool, HtmlPreviewRequest, HtmlPreviewResponse, ToolError, ToolExecutionContext,
    ToolOutput, ToolResult, assert_read_path_allowed, assert_write_path_allowed,
    normalize_and_validate_args, resolve_tool_path,
};
use crate::fs_tools::{
    is_symlink_open_error, model_supports_image_input, open_no_follow, open_read_checked,
    restore_blocking_mode,
};
use crate::mutation::{ExistingRead, StagedContent, with_file_mutation_staged};

const RENDER_DIR_NAME: &str = "html-renders";
const SESSION_INDEX_DIR_NAME: &str = "sessions";
const PREVIEW_CACHE_MAX_ENTRIES: usize = 16;
const PREVIEW_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
const PREVIEW_ID_PREFIX: &str = "hp-";
const MAX_CLICK_SELECTOR_CHARS: usize = 512;

struct CachedPreview {
    cowork_home: PathBuf,
    session_id: String,
    preview_id: String,
    html: String,
}

#[derive(Default)]
struct PreviewCache {
    entries: VecDeque<CachedPreview>,
    total_bytes: usize,
}

impl PreviewCache {
    fn insert(
        &mut self,
        cowork_home: PathBuf,
        session_id: String,
        preview_id: String,
        html: String,
    ) {
        let size = html.len();
        if size > PREVIEW_CACHE_MAX_BYTES {
            return;
        }
        self.remove(&cowork_home, &session_id, &preview_id);
        while self.entries.len() >= PREVIEW_CACHE_MAX_ENTRIES
            || self.total_bytes.saturating_add(size) > PREVIEW_CACHE_MAX_BYTES
        {
            let Some(evicted) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(evicted.html.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(size);
        self.entries.push_back(CachedPreview {
            cowork_home,
            session_id,
            preview_id,
            html,
        });
    }

    fn get(&mut self, cowork_home: &Path, session_id: &str, preview_id: &str) -> Option<String> {
        let pos = self.entries.iter().position(|e| {
            e.cowork_home == cowork_home && e.session_id == session_id && e.preview_id == preview_id
        })?;
        let entry = self.entries.remove(pos)?;
        let html = entry.html.clone();
        self.entries.push_back(entry);
        Some(html)
    }

    fn remove(&mut self, cowork_home: &Path, session_id: &str, preview_id: &str) {
        if let Some(pos) = self.entries.iter().position(|e| {
            e.cowork_home == cowork_home && e.session_id == session_id && e.preview_id == preview_id
        }) && let Some(removed) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(removed.html.len());
        }
    }

    fn purge_sessions(&mut self, cowork_home: &Path, session_ids: &[String]) {
        self.entries.retain(|e| {
            let drop_it =
                e.cowork_home == cowork_home && session_ids.iter().any(|s| s == &e.session_id);
            if drop_it {
                self.total_bytes = self.total_bytes.saturating_sub(e.html.len());
            }
            !drop_it
        });
    }
}

fn preview_cache() -> &'static Mutex<PreviewCache> {
    static CACHE: LazyLock<Mutex<PreviewCache>> = LazyLock::new(Mutex::default);
    &CACHE
}

fn is_valid_preview_id(id: &str) -> bool {
    id.strip_prefix(PREVIEW_ID_PREFIX).is_some_and(|hex| {
        hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn cache_preview_html(ctx: &ToolExecutionContext, html: &str) -> Option<String> {
    let sid = ctx.session_id.trim();
    if sid.is_empty() {
        return None;
    }
    let id = format!("{PREVIEW_ID_PREFIX}{}", Uuid::new_v4().simple());
    preview_cache().lock().insert(
        ctx.cowork_home.clone(),
        sid.to_owned(),
        id.clone(),
        html.to_owned(),
    );
    Some(id)
}

pub(crate) fn lookup_cached_preview(
    ctx: &ToolExecutionContext,
    preview_id: &str,
) -> ToolResult<String> {
    let trimmed = preview_id.trim();
    let sid = ctx.session_id.trim();
    if sid.is_empty() || !is_valid_preview_id(trimmed) {
        return Err(ToolError::InvalidArguments(format!(
            "Unknown or expired `previewId` '{preview_id}'. Pass `path` or `html`, or run `html_preview` again."
        )));
    }
    preview_cache()
        .lock()
        .get(&ctx.cowork_home, sid, trimmed)
        .ok_or_else(|| {
            ToolError::InvalidArguments(format!(
                "Unknown or expired `previewId` '{preview_id}'. Pass `path` or `html`, or run `html_preview` again."
            ))
        })
}

/// Directory under `<cowork_home>` where published inline HTML renders are stored.
pub fn html_renders_dir(cowork_home: &Path) -> PathBuf {
    cowork_home.join(RENDER_DIR_NAME)
}

/// Reads a persisted HTML render strictly by validated `attachment_id`, rejecting symlinks,
/// non-regular files, and files exceeding [`HTML_RENDER_MAX_PAGE_BYTES`].
pub fn read_html_render_file(
    cowork_home: &Path,
    attachment_id: &str,
) -> io::Result<Option<Vec<u8>>> {
    if !is_valid_attachment_id(attachment_id) {
        return Ok(None);
    }
    let dir = html_renders_dir(cowork_home);
    let path = dir.join(format!("{attachment_id}.html"));
    let file = match open_no_follow(&path) {
        Ok(f) => f,
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                || is_symlink_open_error(&e)
                || (cfg!(windows)
                    && e.kind() == io::ErrorKind::PermissionDenied
                    && fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file())) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > HTML_RENDER_MAX_PAGE_BYTES as u64 {
        return Ok(None);
    }
    restore_blocking_mode(&file);
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take((HTML_RENDER_MAX_PAGE_BYTES as u64) + 1)
        .read_to_end(&mut buf)?;
    if buf.len() > HTML_RENDER_MAX_PAGE_BYTES {
        return Ok(None);
    }
    Ok(Some(buf))
}

fn session_index_key(session_id: &str) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(session_id.as_bytes()))
}

/// Removes all persisted HTML renders owned by any of `session_ids`. Best-effort.
pub fn delete_session_html_renders(cowork_home: &Path, session_ids: &[String]) {
    preview_cache()
        .lock()
        .purge_sessions(cowork_home, session_ids);
    let root = html_renders_dir(cowork_home);
    let sessions_dir = root.join(SESSION_INDEX_DIR_NAME);
    for session_id in session_ids {
        if session_id.trim().is_empty() {
            continue;
        }
        let bucket = sessions_dir.join(session_index_key(session_id));
        let Ok(entries) = fs::read_dir(&bucket) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(id) = name.to_str()
                && is_valid_attachment_id(id)
            {
                let _ = fs::remove_file(root.join(format!("{id}.html")));
            }
        }
        let _ = fs::remove_dir_all(&bucket);
    }
}

fn persist_html_render(
    cowork_home: &Path,
    session_id: &str,
    attachment_id: &str,
    bytes: &[u8],
) -> ToolResult<()> {
    let root = html_renders_dir(cowork_home);
    ensure_private_dir_sync(&root)
        .map_err(|e| ToolError::Execution(format!("Cannot create html-renders directory: {e}")))?;
    let bucket = root
        .join(SESSION_INDEX_DIR_NAME)
        .join(session_index_key(session_id));
    ensure_private_dir_sync(&bucket).map_err(|e| {
        ToolError::Execution(format!("Cannot create html-renders session dir: {e}"))
    })?;

    let stage = root.join(format!(".stage-{}.tmp", Uuid::new_v4()));
    let dest = root.join(format!("{attachment_id}.html"));
    let write_res = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&stage)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&stage, &dest)?;
        let marker = bucket.join(attachment_id);
        let mut m_opts = OpenOptions::new();
        m_opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            m_opts.mode(0o600);
        }
        let _ = m_opts.open(&marker);
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&stage);
        return Err(ToolError::Execution(format!(
            "Cannot store HTML render: {err}"
        )));
    }
    Ok(())
}

fn allow_local_files(ctx: &ToolExecutionContext) -> bool {
    !ctx.read_only_role && !matches!(ctx.sandbox_policy, SandboxPolicy::ReadOnly { .. })
}

fn is_single_link(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() == 1
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

fn format_mib(bytes: usize) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

fn read_html_file(raw_path: &str, ctx: &ToolExecutionContext) -> ToolResult<String> {
    if !allow_local_files(ctx) {
        return Err(ToolError::PathDenied(
            "Pass inline `html` (and `data:` URIs for images) instead of a local `path`. Only writable sessions may pass a local file path.".into(),
        ));
    }
    let path = resolve_tool_path(raw_path, &ctx.working_directory)?;
    let resolved = assert_read_path_allowed(&path, ctx)?;
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if !matches!(ext.as_deref(), Some("html" | "htm")) {
        return Err(ToolError::InvalidArguments(
            "`path` must resolve to an .html or .htm file.".into(),
        ));
    }
    let file = open_read_checked(ctx, &resolved).map_err(|e| match e {
        ToolError::PathDenied(_) => e,
        other => ToolError::InvalidArguments(format!("Cannot read {raw_path}: {other}")),
    })?;
    let meta = file
        .metadata()
        .map_err(|e| ToolError::InvalidArguments(format!("Cannot read {raw_path}: {e}")))?;
    if !meta.is_file() || !is_single_link(&meta) {
        return Err(ToolError::PathDenied(
            "`path` must be a regular, unlinked HTML file (no symlinks or hard links).".into(),
        ));
    }
    if meta.len() > HTML_RENDER_MAX_PAGE_BYTES as u64 {
        return Err(ToolError::InvalidArguments(format!(
            "{raw_path} is {}; a page must be at most {}.",
            format_mib(usize::try_from(meta.len()).unwrap_or(usize::MAX)),
            format_mib(HTML_RENDER_MAX_PAGE_BYTES)
        )));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take((HTML_RENDER_MAX_PAGE_BYTES as u64) + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ToolError::InvalidArguments(format!("Cannot read {raw_path}: {e}")))?;
    if bytes.len() > HTML_RENDER_MAX_PAGE_BYTES {
        return Err(ToolError::InvalidArguments(format!(
            "{raw_path} is {}; a page must be at most {}.",
            format_mib(bytes.len()),
            format_mib(HTML_RENDER_MAX_PAGE_BYTES)
        )));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| ToolError::InvalidArguments(format!("{raw_path} is not valid UTF-8.")))?;
    if !starts_with_html_document(&text) {
        return Err(ToolError::InvalidArguments(
            "`path` must point to a full HTML document starting with <!doctype html> or <html>."
                .into(),
        ));
    }
    Ok(text)
}

fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) || bytes.starts_with(&[0x00, 0x00, 0x02, 0x00])
    {
        return Some("image/x-icon");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if matches!(brand, b"avif" | b"avis" | b"mif1" | b"msf1") {
            return Some("image/avif");
        }
    }
    if let Ok(head) = std::str::from_utf8(&bytes[..bytes.len().min(4096)]) {
        let trimmed = head.strip_prefix('\u{feff}').unwrap_or(head).trim_start();
        if trimmed.contains("<svg") && !trimmed.to_ascii_lowercase().contains("<html") {
            return Some("image/svg+xml");
        }
    }
    None
}

static LOCAL_IMAGE_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:file://)?(/(?:[^\s"'`<>()\\?#]+/)*[^\s"'`<>()\\?#]+\.(?:png|jpe?g|gif|webp|avif|svg|bmp|ico))(#[-a-z0-9_.:]+)?"#)
        .expect("valid local image path regex")
});

/// Replaces standalone local filesystem image paths with validated base64 `data:` URIs.
fn inline_local_images(html: &str, ctx: &ToolExecutionContext) -> ToolResult<String> {
    if !html.contains('/') {
        return Ok(html.to_owned());
    }
    let mut denied: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut cache: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut out = String::with_capacity(html.len());
    let mut last = 0usize;
    let can_read_local = allow_local_files(ctx);

    for caps in LOCAL_IMAGE_PATH_RE.captures_iter(html) {
        let whole = caps.get(0).unwrap();
        let path_match = caps.get(1).unwrap();
        let frag = caps.get(2).map_or("", |m| m.as_str());
        let start = whole.start();

        let preceded_ok = if start == 0 {
            true
        } else {
            let prev = html.as_bytes()[start - 1];
            matches!(
                prev,
                b'"' | b'\'' | b'`' | b'(' | b'=' | b' ' | b'\t' | b'\n' | b'\r' | b','
            )
        };
        if !preceded_ok {
            continue;
        }
        let raw_file = path_match.as_str();
        if raw_file.starts_with("//") {
            continue;
        }
        if is_inside_comment_or_text_attr(html, start) {
            continue;
        }
        let explicit_file = whole.as_str().to_ascii_lowercase().starts_with("file://");
        let looks_local_abs = explicit_file
            || raw_file.starts_with("/Users/")
            || raw_file.starts_with("/home/")
            || raw_file.starts_with("/tmp/")
            || raw_file.starts_with("/var/")
            || raw_file.starts_with("/private/")
            || raw_file.starts_with("/Volumes/")
            || raw_file.starts_with("/opt/");
        if !can_read_local {
            if looks_local_abs && !denied.iter().any(|p| p == raw_file) {
                denied.push(raw_file.to_owned());
            }
            continue;
        }
        let data_uri = if let Some(cached) = cache.get(raw_file) {
            cached.clone()
        } else {
            let resolved = match assert_read_path_allowed(Path::new(raw_file), ctx) {
                Ok(p) => p,
                Err(_) => {
                    if looks_local_abs && !missing.iter().any(|p| p == raw_file) {
                        missing.push(raw_file.to_owned());
                    }
                    continue;
                }
            };
            let file = match open_read_checked(ctx, &resolved) {
                Ok(f) => f,
                Err(ToolError::Execution(msg))
                    if !looks_local_abs && msg.starts_with("File not found:") =>
                {
                    continue;
                }
                Err(_) => {
                    if !missing.iter().any(|p| p == raw_file) {
                        missing.push(raw_file.to_owned());
                    }
                    continue;
                }
            };
            let meta = match file.metadata() {
                Ok(m) if m.is_file() && is_single_link(&m) => m,
                _ => {
                    if !missing.iter().any(|p| p == raw_file) {
                        missing.push(raw_file.to_owned());
                    }
                    continue;
                }
            };
            if meta.len() > HTML_RENDER_MAX_IMAGE_BYTES as u64 {
                return Err(ToolError::InvalidArguments(format!(
                    "{raw_file} is {}; each local image must be at most {}.",
                    format_mib(usize::try_from(meta.len()).unwrap_or(usize::MAX)),
                    format_mib(HTML_RENDER_MAX_IMAGE_BYTES)
                )));
            }
            let mut bytes = Vec::with_capacity(meta.len() as usize);
            if file
                .take((HTML_RENDER_MAX_IMAGE_BYTES as u64) + 1)
                .read_to_end(&mut bytes)
                .is_err()
            {
                if !missing.iter().any(|p| p == raw_file) {
                    missing.push(raw_file.to_owned());
                }
                continue;
            }
            if bytes.len() > HTML_RENDER_MAX_IMAGE_BYTES {
                return Err(ToolError::InvalidArguments(format!(
                    "{raw_file} is {}; each local image must be at most {}.",
                    format_mib(bytes.len()),
                    format_mib(HTML_RENDER_MAX_IMAGE_BYTES)
                )));
            }
            let Some(mime) = sniff_image_mime(&bytes) else {
                if !missing.iter().any(|p| p == raw_file) {
                    missing.push(raw_file.to_owned());
                }
                continue;
            };
            let uri = format!("data:{mime};base64,{}", BASE64.encode(&bytes));
            cache.insert(raw_file.to_owned(), uri.clone());
            uri
        };

        out.push_str(&html[last..start]);
        out.push_str(&data_uri);
        if raw_file.to_ascii_lowercase().ends_with(".svg") && !frag.is_empty() {
            out.push_str(frag);
        }
        last = whole.end();
        if out.len() + (html.len() - last) > HTML_RENDER_MAX_PAGE_BYTES {
            return Err(ToolError::InvalidArguments(format!(
                "With its images inlined the page exceeds {}; use smaller images.",
                format_mib(HTML_RENDER_MAX_PAGE_BYTES)
            )));
        }
    }

    if !denied.is_empty() {
        return Err(ToolError::PathDenied(format!(
            "Embed these images as data: URIs instead of local paths: {}. Only writable sessions may pass a local image path.",
            denied.join(", ")
        )));
    }
    if !missing.is_empty() {
        return Err(ToolError::InvalidArguments(format!(
            "These local images could not be read: {}. Use absolute paths to existing image files, or remove them.",
            missing.join(", ")
        )));
    }

    out.push_str(&html[last..]);
    if out.len() > HTML_RENDER_MAX_PAGE_BYTES {
        return Err(ToolError::InvalidArguments(format!(
            "With its images inlined the page is {}; the limit is {}. Use smaller images.",
            format_mib(out.len()),
            format_mib(HTML_RENDER_MAX_PAGE_BYTES)
        )));
    }
    Ok(out)
}

fn is_inside_comment_or_text_attr(html: &str, pos: usize) -> bool {
    let prefix = &html[..pos];
    if let Some(open) = prefix.rfind("<!--")
        && prefix[open + 4..].rfind("-->").is_none()
    {
        return true;
    }
    if let Some(lt) = prefix.rfind('<')
        && prefix[lt..].find('>').is_none()
    {
        let trimmed = prefix[lt..].trim_end();
        let lower = trimmed.to_ascii_lowercase();
        for attr in [
            "title",
            "alt",
            "placeholder",
            "aria-label",
            "aria-description",
        ] {
            if let Some(idx) = lower.rfind(attr) {
                let before_ok = idx == 0 || trimmed.as_bytes()[idx - 1].is_ascii_whitespace();
                let after = trimmed[idx + attr.len()..].trim_start();
                if before_ok && let Some(eq_rest) = after.strip_prefix('=') {
                    let val_start = eq_rest.trim_start();
                    if let Some(q) = val_start.chars().next().filter(|c| *c == '"' || *c == '\'')
                        && !val_start[1..].contains(q)
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn prepare_html_document(
    html: Option<String>,
    path: Option<String>,
    ctx: &ToolExecutionContext,
) -> ToolResult<String> {
    let raw = match (html, path) {
        (Some(inline), None) => {
            if inline.trim().is_empty() {
                return Err(ToolError::InvalidArguments(
                    "`html` must not be empty.".into(),
                ));
            }
            if inline.chars().count() > HTML_RENDER_MAX_INLINE_CHARS {
                return Err(ToolError::InvalidArguments(format!(
                    "`html` exceeds {HTML_RENDER_MAX_INLINE_CHARS} characters. Write the page to an .html file and pass `path` instead."
                )));
            }
            inline
        }
        (None, Some(file_path)) => read_html_file(&file_path, ctx)?,
        _ => {
            return Err(ToolError::InvalidArguments(
                "Provide exactly one of `html` or `path`.".into(),
            ));
        }
    };
    let inlined = inline_local_images(&raw, ctx)?;
    if let Some(found) = find_viewport_height_unit(&inlined) {
        return Err(ToolError::InvalidArguments(format!(
            "The page uses a viewport height unit ({found}). The frame grows to fit the page, so a size that follows the viewport makes it grow again and again. Let content set height or use fixed pixel heights instead."
        )));
    }
    Ok(inject_bootstrap(&inlined))
}

fn resolve_prepared_html(
    html: Option<String>,
    path: Option<String>,
    preview_id: Option<String>,
    ctx: &ToolExecutionContext,
) -> ToolResult<(String, Option<String>)> {
    match (html, path, preview_id) {
        (Some(inline), None, None) => Ok((prepare_html_document(Some(inline), None, ctx)?, None)),
        (None, Some(file_path), None) => {
            Ok((prepare_html_document(None, Some(file_path), ctx)?, None))
        }
        (None, None, Some(id)) => {
            let prepared = lookup_cached_preview(ctx, &id)?;
            Ok((prepared, Some(id.trim().to_owned())))
        }
        _ => Err(ToolError::InvalidArguments(
            "Provide exactly one of `html`, `path`, or `previewId`.".into(),
        )),
    }
}

fn capture_summary_json(resp: &HtmlPreviewResponse, appearance: Option<&str>) -> Value {
    let mut summary = json!({
        "width": resp.width,
        "contentHeight": resp.content_height,
        "capturedHeight": resp.captured_height,
        "consoleMessages": resp.console_messages,
    });
    if let Some(theme) = appearance {
        summary["appearance"] = json!(theme);
    }
    if let Some(clicked) = resp.clicked {
        summary["clicked"] = json!(clicked);
    }
    if !resp.missing_images.is_empty() {
        summary["missingImages"] = json!(resp.missing_images);
    }
    summary
}

pub(crate) struct HtmlPreviewTool;

#[async_trait]
impl BuiltinTool for HtmlPreviewTool {
    fn name(&self) -> &str {
        HTML_PREVIEW_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Render a self-contained HTML page offscreen to inspect its screenshot, measured height, console output, and any missing images before calling html_render. Pass exactly one of html (inline HTML up to 512k chars), path (path to a full .html/.htm document, absolute or relative to the working directory), or previewId (from an earlier html_preview in this session). When iterating on a page, prefer writing it once with write, editing with edit, and passing path—or reuse previewId across appearances/clicks/html_render—instead of resending inline HTML."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to a full HTML document (.html or .htm), absolute or relative to the working directory."
                },
                "html": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": HTML_RENDER_MAX_INLINE_CHARS,
                    "description": "Full, self-contained HTML document (inline CSS and JS)."
                },
                "previewId": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "Reuse a prepared page returned by an earlier html_preview call in this session (e.g. to check another appearance, width, or click state)."
                },
                "width": {
                    "type": "integer",
                    "minimum": HTML_RENDER_MIN_WIDTH,
                    "maximum": HTML_RENDER_MAX_WIDTH,
                    "description": "Viewport width in CSS pixels (default 728)."
                },
                "appearance": {
                    "type": "string",
                    "enum": ["dark", "light"],
                    "description": "Override theme appearance for a single preview capture."
                },
                "appearances": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 2,
                    "uniqueItems": true,
                    "items": {
                        "type": "string",
                        "enum": ["dark", "light"]
                    },
                    "description": "Capture multiple theme appearances in one call (e.g. [\"light\", \"dark\"]). Do not combine with appearance."
                },
                "click": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_CLICK_SELECTOR_CHARS,
                    "description": "Optional CSS selector to click once after load before measuring and taking the screenshot (useful for inspecting tabs or interactive states)."
                }
            }
        })
    }

    async fn execute(
        &self,
        raw: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let mut args = normalize_and_validate_args(&self.input_schema(), &raw)?;
        let html = args
            .remove("html")
            .and_then(|v| v.as_str().map(str::to_owned));
        let path = args
            .remove("path")
            .and_then(|v| v.as_str().map(str::to_owned));
        let preview_id_arg = args
            .remove("previewId")
            .and_then(|v| v.as_str().map(str::to_owned));
        let width = args
            .get("width")
            .and_then(Value::as_u64)
            .unwrap_or(HTML_RENDER_COLUMN_WIDTH as u64)
            .clamp(HTML_RENDER_MIN_WIDTH as u64, HTML_RENDER_MAX_WIDTH as u64)
            as u32;
        let appearance = args
            .get("appearance")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let appearances: Option<Vec<String>> = args
            .get("appearances")
            .and_then(Value::as_array)
            .map(|items| {
                let mut seen = Vec::new();
                for item in items {
                    if let Some(s) = item.as_str()
                        && !seen.iter().any(|existing| existing == s)
                    {
                        seen.push(s.to_owned());
                    }
                }
                seen
            });
        if appearance.is_some() && appearances.is_some() {
            return Err(ToolError::InvalidArguments(
                "Provide either `appearance` or `appearances`, not both.".into(),
            ));
        }
        let click_selector = args
            .remove("click")
            .and_then(|v| v.as_str().map(|s| s.trim().to_owned()))
            .filter(|s| !s.is_empty());

        let ctx_for_prepare = ctx.clone();
        let (prepared, reused_id) = tokio::task::spawn_blocking(move || {
            resolve_prepared_html(html, path, preview_id_arg, &ctx_for_prepare)
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))??;

        let cached_id = reused_id.or_else(|| cache_preview_html(ctx, &prepared));

        let Some(bridge) = ctx.html_preview_bridge.as_ref() else {
            let mut out = json!({
                "available": false,
                "message": "html_preview is unavailable in this environment (currently macOS only). Call html_render directly with an estimated height."
            });
            if let Some(id) = cached_id {
                out["previewId"] = json!(id);
            }
            return Ok(ToolOutput::Json(out));
        };

        let multi_mode = appearances.is_some();
        let targets: Vec<Option<String>> = match appearances {
            Some(list) if !list.is_empty() => list.into_iter().map(Some).collect(),
            _ => vec![appearance],
        };

        let mut captures: Vec<(Option<String>, HtmlPreviewResponse)> =
            Vec::with_capacity(targets.len());
        for target_appearance in targets {
            let resp = match bridge
                .preview(HtmlPreviewRequest {
                    html: prepared.clone(),
                    width,
                    appearance: target_appearance.clone(),
                    click_selector: click_selector.clone(),
                    measure_widths: Vec::new(),
                })
                .await
            {
                Ok(resp) => resp,
                Err(err) if err == "unsupported_platform" => {
                    let mut out = json!({
                        "available": false,
                        "message": "html_preview is currently only available on macOS. Call html_render directly with an estimated height."
                    });
                    if let Some(id) = cached_id {
                        out["previewId"] = json!(id);
                    }
                    return Ok(ToolOutput::Json(out));
                }
                Err(err) => {
                    return Err(ToolError::Execution(format!("HTML preview failed: {err}")));
                }
            };
            captures.push((target_appearance, resp));
        }

        let can_see_images = model_supports_image_input(ctx);
        if !multi_mode {
            let (theme, resp) = captures.into_iter().next().unwrap();
            let mut summary = capture_summary_json(&resp, theme.as_deref());
            if let Some(id) = cached_id {
                summary["previewId"] = json!(id);
            }
            if !can_see_images || resp.screenshot_png.is_empty() {
                if !can_see_images {
                    summary["note"] =
                        json!("This model does not support image input; screenshot omitted.");
                }
                return Ok(ToolOutput::Json(summary));
            }
            return Ok(ToolOutput::Content(vec![
                ToolResultPart::Text {
                    text: summary.to_string(),
                },
                ToolResultPart::Media {
                    kind: MediaKind::Image,
                    source: MediaSource::Base64 {
                        mime_type: "image/png".into(),
                        data: BASE64.encode(&resp.screenshot_png),
                    },
                },
            ]));
        }

        let capture_summaries: Vec<Value> = captures
            .iter()
            .map(|(theme, resp)| capture_summary_json(resp, theme.as_deref()))
            .collect();
        let mut summary = json!({
            "width": width,
            "captures": capture_summaries,
        });
        if let Some(id) = cached_id {
            summary["previewId"] = json!(id);
        }
        if !can_see_images || captures.iter().all(|(_, r)| r.screenshot_png.is_empty()) {
            if !can_see_images {
                summary["note"] =
                    json!("This model does not support image input; screenshot omitted.");
            }
            return Ok(ToolOutput::Json(summary));
        }
        let mut parts = vec![ToolResultPart::Text {
            text: summary.to_string(),
        }];
        for (theme, resp) in captures {
            if resp.screenshot_png.is_empty() {
                continue;
            }
            let label = theme.as_deref().unwrap_or("default");
            parts.push(ToolResultPart::Text {
                text: format!("Preview ({label}):"),
            });
            parts.push(ToolResultPart::Media {
                kind: MediaKind::Image,
                source: MediaSource::Base64 {
                    mime_type: "image/png".into(),
                    data: BASE64.encode(&resp.screenshot_png),
                },
            });
        }
        Ok(ToolOutput::Content(parts))
    }
}

pub(crate) struct HtmlRenderTool;

static HTML_RENDER_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Escape hatch for bespoke self-contained HTML pages (HTML, CSS, SVG, Canvas, WebGL, Web Audio, JS) rendered inline above your reply when native inline `ui` JSX blocks (cards, stats, controls, diffs, native `<Chart>`, and `<svg>`) are not enough. \
Pass exactly one of html, path, or previewId (from an earlier html_preview in this session), plus title and height. Shown automatically — do not write a reference marker in your reply. \
{HTML_RENDER_LAYOUT_GUIDE} {HTML_RENDER_THEME_GUIDE}"
    )
});

#[async_trait]
impl BuiltinTool for HtmlRenderTool {
    fn name(&self) -> &str {
        HTML_RENDER_TOOL_NAME
    }

    fn description(&self) -> &str {
        &HTML_RENDER_DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["title", "height"],
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to a full HTML document (.html or .htm), absolute or relative to the working directory."
                },
                "html": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": HTML_RENDER_MAX_INLINE_CHARS,
                    "description": "Full, self-contained HTML document (inline CSS and JS)."
                },
                "previewId": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "Publish a prepared page returned by an earlier html_preview call in this session without resending its HTML (works in read-only sessions too)."
                },
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": HTML_RENDER_MAX_TITLE_CHARS,
                    "description": "Short accessible title describing the rendered page (1-200 chars)."
                },
                "height": {
                    "type": "integer",
                    "minimum": HTML_RENDER_MIN_HEIGHT,
                    "maximum": HTML_RENDER_MAX_HEIGHT,
                    "description": "Initial frame height in CSS pixels (80-2000). Use contentHeight from html_preview when available."
                }
            }
        })
    }

    async fn execute(
        &self,
        raw: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let mut args = normalize_and_validate_args(&self.input_schema(), &raw)?;
        let html = args
            .remove("html")
            .and_then(|v| v.as_str().map(str::to_owned));
        let path = args
            .remove("path")
            .and_then(|v| v.as_str().map(str::to_owned));
        let preview_id_arg = args
            .remove("previewId")
            .and_then(|v| v.as_str().map(str::to_owned));
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ToolError::InvalidArguments("`title` must not be empty.".into()))?
            .to_owned();
        if title.chars().count() > HTML_RENDER_MAX_TITLE_CHARS {
            return Err(ToolError::InvalidArguments(format!(
                "`title` exceeds {HTML_RENDER_MAX_TITLE_CHARS} characters."
            )));
        }
        let height = args
            .get("height")
            .and_then(Value::as_u64)
            .ok_or_else(|| ToolError::InvalidArguments("`height` is required.".into()))?
            .clamp(HTML_RENDER_MIN_HEIGHT as u64, HTML_RENDER_MAX_HEIGHT as u64)
            as u32;

        let ctx_for_prepare = ctx.clone();
        let (prepared, _) = tokio::task::spawn_blocking(move || {
            resolve_prepared_html(html, path, preview_id_arg, &ctx_for_prepare)
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))??;
        let attachment_id = format!("hr-{}-html", Uuid::new_v4().simple());

        if ctx.is_cancelled() {
            return Err(ToolError::Execution("Turn was interrupted.".into()));
        }
        let cowork_home = ctx.cowork_home.clone();
        let session_id = ctx.session_id.clone();
        let id_clone = attachment_id.clone();
        let bytes = prepared.as_bytes().to_vec();
        tokio::task::spawn_blocking(move || {
            persist_html_render(&cowork_home, &session_id, &id_clone, &bytes)
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))??;

        let measured = if let Some(bridge) = ctx.html_preview_bridge.as_ref() {
            let widths = HTML_RENDER_MEASURE_WIDTHS.to_vec();
            let mut pairs = bridge.measure_heights(prepared, widths).await;
            pairs.retain(|&[w, h]| w > 0 && h > 0);
            pairs.sort_by_key(|p| p[0]);
            pairs.dedup_by_key(|p| p[0]);
            (!pairs.is_empty()).then_some(pairs)
        } else {
            None
        };

        let reference = HtmlRenderRef {
            attachment_id,
            title,
            height,
            heights: measured,
        };
        Ok(ToolOutput::Json(json!({
            "htmlRender": reference,
            "message": "Shown to the reader above your reply. Don't mention or describe the page; reply with only what it doesn't already say."
        })))
    }
}

pub(crate) struct HtmlToPdfTool;

const HTML_TO_PDF_DESCRIPTION: &str = "Export a self-contained HTML page to a vector PDF file with selectable text, embedded SVG, and CSS styling using the offscreen browser renderer (currently macOS only). Pass exactly one of html, path, or previewId (from an earlier html_preview in this session), plus an output path ending in .pdf. Check the result with pdf_render and present it with showFile.";

#[async_trait]
impl BuiltinTool for HtmlToPdfTool {
    fn name(&self) -> &str {
        HTML_TO_PDF_TOOL_NAME
    }

    fn description(&self) -> &str {
        HTML_TO_PDF_DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["output"],
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to a full HTML document (.html or .htm), absolute or relative to the working directory."
                },
                "html": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": HTML_RENDER_MAX_INLINE_CHARS,
                    "description": "Full, self-contained HTML document (inline CSS and JS)."
                },
                "previewId": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "Export a prepared page returned by an earlier html_preview call in this session without resending its HTML."
                },
                "output": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Path for the .pdf file to write (absolute or relative to the working directory). Must end in .pdf."
                },
                "overwrite": {
                    "type": "boolean",
                    "description": "Allow replacing an existing PDF at output (default false)."
                },
                "pageSize": {
                    "type": "string",
                    "enum": ["letter", "a4"],
                    "description": "Default layout width preset when width is omitted: letter (816px) or a4 (794px). Default: letter."
                },
                "width": {
                    "type": "integer",
                    "minimum": HTML_RENDER_MIN_WIDTH,
                    "maximum": HTML_RENDER_MAX_WIDTH,
                    "description": "Explicit layout width in CSS pixels (overrides pageSize)."
                },
                "appearance": {
                    "type": "string",
                    "enum": ["light", "dark"],
                    "description": "Theme appearance for the exported PDF (default light)."
                }
            }
        })
    }

    async fn execute(
        &self,
        raw: Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> ToolResult<ToolOutput> {
        let mut args = normalize_and_validate_args(&self.input_schema(), &raw)?;
        let html = args
            .remove("html")
            .and_then(|v| v.as_str().map(str::to_owned));
        let path = args
            .remove("path")
            .and_then(|v| v.as_str().map(str::to_owned));
        let preview_id_arg = args
            .remove("previewId")
            .and_then(|v| v.as_str().map(str::to_owned));
        let output_raw = args
            .get("output")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ToolError::InvalidArguments("`output` is required.".into()))?
            .to_owned();
        if !output_raw.to_ascii_lowercase().ends_with(".pdf") {
            return Err(ToolError::InvalidArguments(
                "`output` must end in .pdf.".into(),
            ));
        }
        let overwrite = args
            .get("overwrite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let default_width = match args.get("pageSize").and_then(Value::as_str) {
            Some("a4") => 794,
            _ => 816,
        };
        let width = args
            .get("width")
            .and_then(Value::as_u64)
            .unwrap_or(default_width)
            .clamp(HTML_RENDER_MIN_WIDTH as u64, HTML_RENDER_MAX_WIDTH as u64)
            as u32;
        let appearance = args
            .get("appearance")
            .and_then(Value::as_str)
            .unwrap_or("light")
            .to_owned();

        let target_path = resolve_tool_path(&output_raw, &ctx.working_directory)?;
        let checked_out = assert_write_path_allowed(&target_path, ctx)?;
        if !overwrite && fs::symlink_metadata(&checked_out).is_ok() {
            return Err(ToolError::InvalidArguments(format!(
                "'{output_raw}' already exists. Pass overwrite: true or choose another output path."
            )));
        }

        let ctx_for_prepare = ctx.clone();
        let (prepared, _) = tokio::task::spawn_blocking(move || {
            resolve_prepared_html(html, path, preview_id_arg, &ctx_for_prepare)
        })
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))??;

        let Some(bridge) = ctx.html_preview_bridge.as_ref() else {
            return Ok(ToolOutput::Json(json!({
                "available": false,
                "message": "html_to_pdf is unavailable in this environment (currently macOS only). Create a .docx/.pptx/.xlsx and call office_to_pdf instead."
            })));
        };

        let pdf_bytes = match bridge
            .render_pdf(HtmlPreviewRequest {
                html: prepared,
                width,
                appearance: Some(appearance),
                click_selector: None,
                measure_widths: Vec::new(),
            })
            .await
        {
            Ok(bytes) => bytes,
            Err(err) if err == "unsupported_platform" => {
                return Ok(ToolOutput::Json(json!({
                    "available": false,
                    "message": "html_to_pdf is currently only available on macOS. Create a .docx/.pptx/.xlsx and call office_to_pdf instead."
                })));
            }
            Err(err) => {
                return Err(ToolError::Execution(format!(
                    "HTML to PDF export failed: {err}"
                )));
            }
        };
        let byte_len = pdf_bytes.len();
        let taken_msg = format!(
            "'{output_raw}' already exists. Pass overwrite: true or choose another output path."
        );
        with_file_mutation_staged(
            &target_path,
            ctx,
            "write",
            ExistingRead::Prefix(0),
            move |snapshot| {
                if !overwrite && snapshot.exists {
                    return Err(ToolError::InvalidArguments(taken_msg));
                }
                Ok((StagedContent::Replace(pdf_bytes), ()))
            },
        )
        .await?;

        Ok(ToolOutput::Json(json!({
            "path": checked_out.to_string_lossy(),
            "bytes": byte_len,
            "width": width,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::create_builtin_tools;
    use cowork_config::ProviderName;
    use cowork_protocol::html_render::extract_html_render_ref;
    use cowork_sandbox::SandboxPolicy;

    fn test_ctx() -> (tempfile::TempDir, ToolExecutionContext) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ws = tmp.path().join("ws");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let ctx = ToolExecutionContext::new_for_tests(
            fs::canonicalize(&home).unwrap(),
            fs::canonicalize(&ws).unwrap(),
            ProviderName::Openai,
            "gpt-5.4",
        );
        (tmp, ctx)
    }

    #[tokio::test]
    async fn registered_in_read_only_and_no_project_write_sandboxes() {
        let (_tmp, mut ctx) = test_ctx();
        for policy in [
            SandboxPolicy::ReadOnly { network: true },
            SandboxPolicy::NoProjectWrite {
                network: true,
                project_roots: vec![ctx.working_directory.clone()],
            },
        ] {
            ctx.sandbox_policy = policy;
            let tools = create_builtin_tools(&ctx);
            assert!(tools.contains_key("html_render"));
            assert!(tools.contains_key("html_preview"));
            assert!(!tools.contains_key("visualize"));
        }
    }

    #[tokio::test]
    async fn renders_persists_reads_and_deletes_with_session() {
        let (_tmp, ctx) = test_ctx();
        let tools = create_builtin_tools(&ctx);
        let out = tools["html_render"]
            .execute(
                json!({
                    "html": "<!doctype html><html><body><h1>Hi</h1></body></html>",
                    "title": "Greeting",
                    "height": 240
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap();
        let val = out.to_json_value();
        let r = extract_html_render_ref("html_render", Some(&val)).unwrap();
        assert_eq!(r.title, "Greeting");
        assert_eq!(r.height, 240);
        let stored = read_html_render_file(&ctx.cowork_home, &r.attachment_id)
            .unwrap()
            .expect("stored file");
        let text = String::from_utf8(stored).unwrap();
        assert!(text.contains("id=\"cowork-theme\""));
        assert!(text.contains("<h1>Hi</h1>"));
        assert!(
            fs::read_dir(&ctx.working_directory)
                .unwrap()
                .next()
                .is_none()
        );

        delete_session_html_renders(&ctx.cowork_home, std::slice::from_ref(&ctx.session_id));
        assert!(
            read_html_render_file(&ctx.cowork_home, &r.attachment_id)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn rejects_viewport_height_and_read_only_path() {
        let (_tmp, mut ctx) = test_ctx();
        let tools = create_builtin_tools(&ctx);
        let err = tools["html_render"]
            .execute(
                json!({
                    "html": "<!doctype html><style>body{height:100vh}</style><body>x</body>",
                    "title": "Bad",
                    "height": 200
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("100vh"), "{err}");

        ctx.sandbox_policy = SandboxPolicy::ReadOnly { network: true };
        let file = ctx.working_directory.join("page.html");
        fs::write(&file, "<!doctype html><html><body>hi</body></html>").unwrap();
        let err = tools["html_render"]
            .execute(
                json!({
                    "path": file.to_string_lossy(),
                    "title": "File",
                    "height": 200
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("inline `html`"), "{err}");
    }

    #[tokio::test]
    async fn inlines_valid_local_png_and_skips_alt_and_comments() {
        let (_tmp, ctx) = test_ctx();
        let png = ctx.working_directory.join("pic.png");
        fs::write(&png, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").unwrap();
        let p = png.to_string_lossy();
        let html = format!(
            "<!doctype html><html><body><!-- {p} --><img src=\"{p}\" alt=\"{p}\"></body></html>"
        );
        let tools = create_builtin_tools(&ctx);
        let out = tools["html_render"]
            .execute(
                json!({"html": html, "title": "Img", "height": 200})
                    .as_object()
                    .unwrap()
                    .clone(),
                &ctx,
            )
            .await
            .unwrap();
        let r = extract_html_render_ref("html_render", Some(&out.to_json_value())).unwrap();
        let stored = String::from_utf8(
            read_html_render_file(&ctx.cowork_home, &r.attachment_id)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(stored.contains("src=\"data:image/png;base64,"));
        assert!(stored.contains(&format!("alt=\"{p}\"")));
    }

    #[test]
    fn inline_local_images_avoids_outside_oracle_and_preserves_web_paths() {
        let (_tmp, mut ctx) = test_ctx();
        let web_html = "<!doctype html><html><body><img src=\"/assets/logo.png\"></body></html>";
        assert_eq!(inline_local_images(web_html, &ctx).unwrap(), web_html);

        // Inside comments or text attributes, even local-looking missing paths are ignored.
        let comment_html = "<!-- /Users/missing/pic.png --><img alt=\"/Users/missing/pic.png\">";
        assert_eq!(
            inline_local_images(comment_html, &ctx).unwrap(),
            comment_html
        );

        // Outside-root local-looking paths report the same generic error whether they exist or not.
        #[cfg(unix)]
        {
            let outside_existing = _tmp.path().join("outside-exists.png");
            fs::write(&outside_existing, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").unwrap();
            let outside_missing = _tmp.path().join("outside-missing.png");
            let err_exists = inline_local_images(
                &format!("<img src=\"file://{}\">", outside_existing.display()),
                &ctx,
            )
            .unwrap_err();
            let err_missing = inline_local_images(
                &format!("<img src=\"file://{}\">", outside_missing.display()),
                &ctx,
            )
            .unwrap_err();
            assert!(matches!(err_exists, ToolError::InvalidArguments(_)));
            assert!(matches!(err_missing, ToolError::InvalidArguments(_)));
            assert_eq!(
                err_exists
                    .to_string()
                    .replace(&outside_existing.display().to_string(), "<P>"),
                err_missing
                    .to_string()
                    .replace(&outside_missing.display().to_string(), "<P>"),
            );
        }

        // Read-only mode denies explicit local-looking paths without rejecting web-relative paths
        // or paths inside comments.
        ctx.sandbox_policy = SandboxPolicy::ReadOnly { network: true };
        assert_eq!(inline_local_images(web_html, &ctx).unwrap(), web_html);
        assert_eq!(
            inline_local_images(comment_html, &ctx).unwrap(),
            comment_html
        );
        let denied = inline_local_images("<img src=\"/Users/missing/pic.png\">", &ctx).unwrap_err();
        assert!(matches!(denied, ToolError::PathDenied(_)), "{denied}");
    }

    #[test]
    fn html_reads_reject_symlinks_hardlinks_non_regular_and_oversized() {
        let (_tmp, ctx) = test_ctx();
        let renders = html_renders_dir(&ctx.cowork_home);
        fs::create_dir_all(&renders).unwrap();

        let dir_id = "hr-000000000001-html";
        fs::create_dir(renders.join(format!("{dir_id}.html"))).unwrap();
        assert!(
            read_html_render_file(&ctx.cowork_home, dir_id)
                .unwrap()
                .is_none()
        );

        let big_id = "hr-000000000002-html";
        fs::File::create(renders.join(format!("{big_id}.html")))
            .unwrap()
            .set_len((HTML_RENDER_MAX_PAGE_BYTES as u64) + 1)
            .unwrap();
        assert!(
            read_html_render_file(&ctx.cowork_home, big_id)
                .unwrap()
                .is_none()
        );

        #[cfg(unix)]
        {
            let secret = _tmp.path().join("secret.html");
            fs::write(&secret, "<!doctype html><html><body>secret</body></html>").unwrap();
            let link_id = "hr-000000000003-html";
            std::os::unix::fs::symlink(&secret, renders.join(format!("{link_id}.html"))).unwrap();
            assert!(
                read_html_render_file(&ctx.cowork_home, link_id)
                    .unwrap()
                    .is_none()
            );
        }

        let ok_html = ctx.working_directory.join("ok.html");
        fs::write(&ok_html, "<!doctype html><html><body>ok</body></html>").unwrap();
        assert!(
            read_html_file(&ok_html.to_string_lossy(), &ctx)
                .unwrap()
                .contains("ok")
        );

        let big_html = ctx.working_directory.join("big.html");
        fs::File::create(&big_html)
            .unwrap()
            .set_len((HTML_RENDER_MAX_PAGE_BYTES as u64) + 1)
            .unwrap();
        assert!(matches!(
            read_html_file(&big_html.to_string_lossy(), &ctx),
            Err(ToolError::InvalidArguments(_))
        ));

        #[cfg(unix)]
        {
            let linked_html = ctx.working_directory.join("linked.html");
            fs::hard_link(&ok_html, &linked_html).unwrap();
            assert!(matches!(
                read_html_file(&linked_html.to_string_lossy(), &ctx),
                Err(ToolError::PathDenied(_))
            ));

            let png = ctx.working_directory.join("img.png");
            let linked_png = ctx.working_directory.join("img-link.png");
            fs::write(&png, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").unwrap();
            fs::hard_link(&png, &linked_png).unwrap();
            assert!(matches!(
                inline_local_images(&format!("<img src=\"{}\">", linked_png.display()), &ctx),
                Err(ToolError::InvalidArguments(_))
            ));
        }
    }

    struct RecordingPreviewBridge {
        requests: Mutex<Vec<HtmlPreviewRequest>>,
    }

    #[async_trait]
    impl crate::context::HtmlPreviewBridge for RecordingPreviewBridge {
        async fn preview(&self, req: HtmlPreviewRequest) -> Result<HtmlPreviewResponse, String> {
            let clicked = req.click_selector.as_ref().map(|s| s == "#tab-2");
            let width = req.width;
            self.requests.lock().push(req);
            Ok(HtmlPreviewResponse {
                width,
                content_height: 320,
                captured_height: 320,
                console_messages: Vec::new(),
                missing_images: Vec::new(),
                screenshot_png: b"\x89PNG\r\n\x1a\n".to_vec(),
                screenshot_width: width,
                screenshot_height: 320,
                heights: Vec::new(),
                clicked,
            })
        }

        async fn render_pdf(&self, req: HtmlPreviewRequest) -> Result<Vec<u8>, String> {
            self.requests.lock().push(req);
            Ok(b"%PDF-1.4\n%%EOF\n".to_vec())
        }
    }

    #[tokio::test]
    async fn preview_supports_relative_path_appearances_click_and_preview_id_reuse() {
        let (_tmp, mut ctx) = test_ctx();
        let bridge = std::sync::Arc::new(RecordingPreviewBridge {
            requests: Mutex::new(Vec::new()),
        });
        ctx.html_preview_bridge = Some(bridge.clone());
        let page = "<!doctype html><html><body><button id='tab-2'>Two</button></body></html>";
        fs::create_dir_all(ctx.working_directory.join("out")).unwrap();
        fs::write(ctx.working_directory.join("out/report.html"), page).unwrap();
        let tools = create_builtin_tools(&ctx);

        // Relative path + multiple appearances + click selector.
        let out = tools["html_preview"]
            .execute(
                json!({
                    "path": "out/report.html",
                    "appearances": ["light", "dark"],
                    "click": "#tab-2"
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap();
        let ToolOutput::Content(parts) = out else {
            panic!("expected multipart preview output, got {out:?}");
        };
        let ToolResultPart::Text { text } = &parts[0] else {
            panic!("expected JSON summary part");
        };
        let summary: Value = serde_json::from_str(text).unwrap();
        let preview_id = summary["previewId"].as_str().unwrap().to_owned();
        assert!(preview_id.starts_with("hp-"));
        assert_eq!(summary["captures"].as_array().unwrap().len(), 2);
        assert_eq!(summary["captures"][0]["appearance"], "light");
        assert_eq!(summary["captures"][0]["clicked"], true);
        assert_eq!(summary["captures"][1]["appearance"], "dark");
        assert_eq!(bridge.requests.lock().len(), 2);
        assert_eq!(
            bridge.requests.lock()[0].click_selector.as_deref(),
            Some("#tab-2")
        );

        // Reuse previewId in html_render without resending HTML, even in read-only mode.
        let mut ro_ctx = ctx.clone();
        ro_ctx.read_only_role = true;
        let rendered = tools["html_render"]
            .execute(
                json!({
                    "previewId": preview_id,
                    "title": "Report",
                    "height": 320
                })
                .as_object()
                .unwrap()
                .clone(),
                &ro_ctx,
            )
            .await
            .unwrap();
        let r = extract_html_render_ref("html_render", Some(&rendered.to_json_value())).unwrap();
        let saved = String::from_utf8(
            read_html_render_file(&ctx.cowork_home, &r.attachment_id)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(saved.contains("id='tab-2'"));

        // Different session cannot reuse another session's previewId.
        let mut other = ctx.clone();
        other.session_id = "other-session".to_owned();
        assert!(
            tools["html_render"]
                .execute(
                    json!({
                        "previewId": summary["previewId"],
                        "title": "Leak",
                        "height": 320
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    &other,
                )
                .await
                .is_err()
        );

        // Combining appearance and appearances is rejected.
        assert!(
            tools["html_preview"]
                .execute(
                    json!({
                        "html": page,
                        "appearance": "light",
                        "appearances": ["dark"]
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    &ctx,
                )
                .await
                .is_err()
        );

        // Deleting the session purges its cached previewId.
        delete_session_html_renders(&ctx.cowork_home, std::slice::from_ref(&ctx.session_id));
        assert!(
            tools["html_render"]
                .execute(
                    json!({
                        "previewId": summary["previewId"],
                        "title": "Gone",
                        "height": 320
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    &ctx,
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn html_to_pdf_exports_and_respects_overwrite_and_write_gate() {
        let (_tmp, mut ctx) = test_ctx();
        let bridge = std::sync::Arc::new(RecordingPreviewBridge {
            requests: Mutex::new(Vec::new()),
        });
        ctx.html_preview_bridge = Some(bridge.clone());
        let tools = create_builtin_tools(&ctx);

        let res = tools["html_to_pdf"]
            .execute(
                json!({
                    "html": "<!doctype html><html><body>Hi</body></html>",
                    "output": "out/report.pdf",
                    "pageSize": "a4"
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap()
            .to_json_value();
        assert_eq!(res["width"], 794);
        assert!(
            fs::read(ctx.working_directory.join("out/report.pdf"))
                .unwrap()
                .starts_with(b"%PDF-")
        );
        assert_eq!(
            bridge.requests.lock()[0].appearance.as_deref(),
            Some("light")
        );

        // Refuses to overwrite unless overwrite: true.
        assert!(
            tools["html_to_pdf"]
                .execute(
                    json!({
                        "html": "<!doctype html><html><body>Again</body></html>",
                        "output": "out/report.pdf"
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    &ctx,
                )
                .await
                .is_err()
        );
        tools["html_to_pdf"]
            .execute(
                json!({
                    "html": "<!doctype html><html><body>Again</body></html>",
                    "output": "out/report.pdf",
                    "overwrite": true
                })
                .as_object()
                .unwrap()
                .clone(),
                &ctx,
            )
            .await
            .unwrap();

        // Rejects non-.pdf extension and outside paths.
        assert!(
            tools["html_to_pdf"]
                .execute(
                    json!({ "html": "<html></html>", "output": "out/report.txt" })
                        .as_object()
                        .unwrap()
                        .clone(),
                    &ctx,
                )
                .await
                .is_err()
        );
    }
}
