//! HTML visualization document preparation, metadata parsing, and sandbox policy shared
//! between `cowork-tools` (server) and `cowork-desktop` (native WebView host).
//!
//! Unlike the legacy QuickJS/SVG-fragment path, visualizations are persisted as standalone
//! HTML5 documents (`visualizations/<sha256>.html`) and rendered inside a real, sandboxed
//! OS WebView (WKWebView on macOS, WebView2 on Windows, WebKitGTK on Linux X11).

#[cfg(feature = "svg-raster")]
pub mod svg;

pub use cowork_protocol::{
    VISUALIZATION_MAX_DOCUMENT_BYTES as MAX_DOCUMENT_BYTES,
    VISUALIZATION_MAX_HTML_BYTES as MAX_HTML_BYTES, visualization_html_path,
};

/// Maximum UTF-8 byte length of an optional visualization title.
pub const MAX_TITLE_BYTES: usize = 256;
/// Minimum inline viewport height in CSS pixels.
pub const MIN_HEIGHT: u32 = 120;
/// Default inline viewport height in CSS pixels when none is declared.
pub const DEFAULT_HEIGHT: u32 = 420;
/// Maximum inline viewport height in CSS pixels (expanded modal fills the window).
pub const MAX_HEIGHT: u32 = 1200;

/// Custom URI scheme used to serve verified HTML visualizations inside the sandboxed WebView.
pub const CUSTOM_PROTOCOL_SCHEME: &str = "coworkviz";
/// Marker `<meta>` name identifying a raw HTML visualization document.
pub const META_KIND_NAME: &str = "cowork-viz-kind";
/// Marker `<meta>` content value for a raw HTML visualization document.
pub const META_KIND_HTML: &str = "html";
/// Optional `<meta>` name carrying the author-declared title when the document already has `<title>`.
pub const META_TITLE_NAME: &str = "cowork-viz-title";
/// Optional `<meta>` name carrying the initial inline height in CSS pixels.
pub const META_HEIGHT_NAME: &str = "cowork-viz-height";

/// Strict Content Security Policy delivered as an HTTP response header by the custom protocol.
///
/// - `default-src 'none'` / `connect-src 'none'` / `frame-src 'none'` / `object-src 'none'`
///   block all external network traffic, `localhost` RPC calls, `file://` loads, and subframes.
/// - `script-src 'unsafe-inline' blob:` and `style-src 'unsafe-inline' blob:` allow full
///   self-contained HTML/CSS/JS, modules, `<canvas>`, WebGL, and inline SVG.
/// - `img-src data: blob:`, `font-src data:`, `media-src data: blob:`, `worker-src blob:`
///   allow embedded/generated media and web workers without reaching outside the document.
/// - `sandbox allow-scripts allow-forms` enforces an opaque (`null`) origin per document (no
///   shared cookies/storage) and suppresses `alert`/`confirm`/`prompt`, popups, downloads, and
///   top-level navigation (and `form-action 'none'` blocks form submission).
pub const SANDBOX_CSP: &str = concat!(
    "default-src 'none'; ",
    "script-src 'unsafe-inline' blob:; ",
    "style-src 'unsafe-inline' blob:; ",
    "img-src data: blob:; ",
    "font-src data:; ",
    "media-src data: blob:; ",
    "worker-src blob:; ",
    "child-src blob:; ",
    "connect-src 'none'; ",
    "frame-src 'none'; ",
    "object-src 'none'; ",
    "base-uri 'none'; ",
    "form-action 'none'; ",
    "sandbox allow-scripts allow-forms;",
);

/// Maximum IPC message payload size (bytes) accepted from an embedded visualization.
pub const MAX_IPC_MESSAGE_BYTES: usize = 256;

/// A validated, content-addressed HTML visualization loaded from a workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlDocument {
    pub id: String,
    pub title: String,
    pub initial_height: u32,
    pub explicit_height: bool,
    pub html: String,
}

impl HtmlDocument {
    /// Returns the workspace-relative HTML path (`visualizations/<id>.html`) for a valid digest ID.
    pub fn path(id: &str) -> Option<String> {
        visualization_html_path(id)
    }

    /// Parses and validates a standalone HTML visualization document from its verified UTF-8 bytes.
    pub fn from_bytes(id: &str, bytes: &[u8]) -> Option<Self> {
        if !cowork_protocol::is_valid_visualization_id(id)
            || bytes.is_empty()
            || bytes.len() > MAX_DOCUMENT_BYTES
            || bytes.contains(&0)
        {
            return None;
        }
        let html = std::str::from_utf8(bytes).ok()?;
        let stripped = html.strip_prefix('\u{feff}').unwrap_or(html);
        if stripped.trim().is_empty() {
            return None;
        }
        let meta_title = extract_meta_content(stripped, META_TITLE_NAME);
        let tag_title = extract_title_tag(stripped);
        let title = meta_title
            .or(tag_title)
            .and_then(|raw| sanitize_title(&decode_basic_entities(&raw)))
            .unwrap_or_else(|| "Visualization".to_owned());
        let declared_height = extract_meta_content(stripped, META_HEIGHT_NAME)
            .and_then(|raw| raw.trim().parse::<u32>().ok())
            .map(|h| h.clamp(MIN_HEIGHT, MAX_HEIGHT));
        Some(Self {
            id: id.to_owned(),
            title,
            initial_height: declared_height.unwrap_or(DEFAULT_HEIGHT),
            explicit_height: declared_height.is_some(),
            html: stripped.to_owned(),
        })
    }
}

/// Returns `true` if `bytes` carries the explicit `<meta name="cowork-viz-kind" content="html">`
/// marker emitted by [`prepare_document`], distinguishing a raw HTML visualization from a
/// structured `chart` document that happens to embed `cowork-chart` JSON.
pub fn has_html_kind_marker(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let head = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Only scan the leading 16 KiB header region to avoid scanning large inline scripts.
    let prefix = truncate_utf8(head, 16 * 1024);
    extract_meta_content(prefix, META_KIND_NAME)
        .is_some_and(|v| v.trim().eq_ignore_ascii_case(META_KIND_HTML))
}

/// Validates and normalizes an author-supplied HTML document or fragment into a standalone
/// UTF-8 HTML5 document ready to persist under `visualizations/<sha256>.html`.
pub fn prepare_document(
    raw_html: &str,
    title: Option<&str>,
    height: Option<u32>,
) -> Result<String, String> {
    if raw_html.len() > MAX_HTML_BYTES {
        return Err(format!("html exceeds {MAX_HTML_BYTES} UTF-8 bytes"));
    }
    if raw_html.as_bytes().contains(&0) {
        return Err("html must not contain NUL bytes".into());
    }
    let body = raw_html.strip_prefix('\u{feff}').unwrap_or(raw_html);
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("html must not be empty".into());
    }
    let clean_title = match title {
        Some(raw) => {
            let t = raw.trim();
            if t.is_empty() {
                None
            } else if t.len() > MAX_TITLE_BYTES {
                return Err(format!("title exceeds {MAX_TITLE_BYTES} UTF-8 bytes"));
            } else if t.contains(char::is_control) {
                return Err("title must be a single line without control characters".into());
            } else {
                Some(t)
            }
        }
        None => None,
    };
    if let Some(h) = height
        && !(MIN_HEIGHT..=MAX_HEIGHT).contains(&h)
    {
        return Err(format!(
            "height must be between {MIN_HEIGHT} and {MAX_HEIGHT} pixels"
        ));
    }

    let document = if is_full_document(trimmed) {
        let mut meta = String::new();
        if !has_html_kind_marker(body.as_bytes()) {
            meta.push_str(&format!(
                "<meta name=\"{META_KIND_NAME}\" content=\"{META_KIND_HTML}\">"
            ));
        }
        if let Some(h) = height
            && extract_meta_content(truncate_utf8(body, 16 * 1024), META_HEIGHT_NAME).is_none()
        {
            meta.push_str(&format!(
                "<meta name=\"{META_HEIGHT_NAME}\" content=\"{h}\">"
            ));
        }
        if let Some(t) = clean_title {
            if extract_title_tag(body).is_none() {
                meta.push_str(&format!("<title>{}</title>", escape_html_text(t)));
            } else if extract_meta_content(truncate_utf8(body, 16 * 1024), META_TITLE_NAME)
                .is_none()
            {
                meta.push_str(&format!(
                    "<meta name=\"{META_TITLE_NAME}\" content=\"{}\">",
                    escape_html_attr(t)
                ));
            }
        }
        if meta.is_empty() {
            body.to_owned()
        } else {
            inject_into_head(body, &meta)
        }
    } else {
        let mut meta = format!("<meta name=\"{META_KIND_NAME}\" content=\"{META_KIND_HTML}\">\n");
        if let Some(h) = height {
            meta.push_str(&format!(
                "<meta name=\"{META_HEIGHT_NAME}\" content=\"{h}\">\n"
            ));
        }
        let doc_title = escape_html_text(clean_title.unwrap_or("Visualization"));
        format!(
            concat!(
                "<!doctype html>\n",
                "<html lang=\"en\">\n",
                "<head>\n",
                "<meta charset=\"utf-8\">\n",
                "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
                "<title>{title}</title>\n",
                "{meta}",
                "<style>\n",
                ":root {{ color-scheme: light dark; }}\n",
                "*, *::before, *::after {{ box-sizing: border-box; }}\n",
                "html, body {{ margin: 0; padding: 0; font-family: system-ui, -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif; }}\n",
                "</style>\n",
                "</head>\n",
                "<body>\n",
                "{body}\n",
                "</body>\n",
                "</html>\n",
            ),
            title = doc_title,
            meta = meta,
            body = trimmed,
        )
    };

    if document.len() > MAX_DOCUMENT_BYTES {
        return Err(format!(
            "Prepared HTML document exceeds {MAX_DOCUMENT_BYTES} UTF-8 bytes"
        ));
    }
    Ok(document)
}

/// Returns the canonical custom-protocol URL for a WebView instance token.
pub fn instance_url(token: &str) -> String {
    format!("{CUSTOM_PROTOCOL_SCHEME}://localhost/{token}/index.html")
}

/// Returns the request path served for a WebView instance token.
pub fn instance_path(token: &str) -> String {
    format!("/{token}/index.html")
}

/// Returns `true` only when `url` matches the exact visualization document for `token`
/// (with an optional `#fragment`, and no query string or path traversal).
///
/// On Windows, WebView2 rewrites `<scheme>://localhost/...` to `http(s)://<scheme>.localhost/...`.
pub fn is_allowed_navigation(url: &str, token: &str, allow_windows_workaround: bool) -> bool {
    let base = url.split_once('#').map_or(url, |(left, _)| left);
    if base == instance_url(token) {
        return true;
    }
    if allow_windows_workaround {
        let suffix = format!("{CUSTOM_PROTOCOL_SCHEME}.localhost/{token}/index.html");
        if base == format!("http://{suffix}") || base == format!("https://{suffix}") {
            return true;
        }
    }
    false
}

/// Parses a strictly bounded height-report IPC message (`{"height":480}`) from the host script.
/// Returns `None` for any oversized, malformed, non-finite, or unrecognized payload.
pub fn parse_height_ipc(message: &str) -> Option<u32> {
    if message.len() > MAX_IPC_MESSAGE_BYTES {
        return None;
    }
    let trimmed = message.trim();
    let inner = trimmed.strip_prefix('{')?.strip_suffix('}')?.trim();
    let (key, val) = inner.split_once(':')?;
    if key.trim() != "\"height\"" {
        return None;
    }
    let val = val.trim();
    if val.is_empty() || val.len() > 8 || !val.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let height = val.parse::<u32>().ok()?;
    Some(height.clamp(MIN_HEIGHT, MAX_HEIGHT))
}

fn is_full_document(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    starts_with_tag_ci(bytes, b"<!doctype") || starts_with_tag_ci(bytes, b"<html")
}

fn starts_with_tag_ci(bytes: &[u8], prefix: &[u8]) -> bool {
    if bytes.len() < prefix.len() || !bytes[..prefix.len()].eq_ignore_ascii_case(prefix) {
        return false;
    }
    bytes
        .get(prefix.len())
        .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
}

fn find_open_tag_end(html: &str, tag_name: &str) -> Option<usize> {
    let needle = format!("<{tag_name}");
    let bytes = html.as_bytes();
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i..].starts_with(b"<!--")
            && let Some(end) = html[i + 4..].find("-->")
        {
            i += 4 + end + 3;
            continue;
        }
        if starts_with_tag_ci(&bytes[i..], needle.as_bytes()) {
            let close = find_tag_close(html, i + needle.len())?;
            return Some(close + 1);
        }
        i += 1;
    }
    None
}

fn find_tag_close(html: &str, mut i: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn inject_into_head(html: &str, snippet: &str) -> String {
    if let Some(pos) = find_open_tag_end(html, "head") {
        let mut out = String::with_capacity(html.len() + snippet.len() + 1);
        out.push_str(&html[..pos]);
        out.push('\n');
        out.push_str(snippet);
        out.push_str(&html[pos..]);
        return out;
    }
    if let Some(pos) = find_open_tag_end(html, "html") {
        let mut out = String::with_capacity(html.len() + snippet.len() + 15);
        out.push_str(&html[..pos]);
        out.push_str("\n<head>");
        out.push_str(snippet);
        out.push_str("</head>");
        out.push_str(&html[pos..]);
        return out;
    }
    format!("{snippet}\n{html}")
}

fn extract_title_tag(html: &str) -> Option<String> {
    let prefix = truncate_utf8(html, 32 * 1024);
    let start = find_open_tag_end(prefix, "title")?;
    let rest = &prefix[start..];
    let bytes = rest.as_bytes();
    let needle = b"</title";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if starts_with_tag_ci(&bytes[i..], needle) {
            let content = rest[..i].trim();
            return (!content.is_empty()).then(|| content.to_owned());
        }
        i += 1;
    }
    None
}

fn extract_meta_content(html: &str, target_name: &str) -> Option<String> {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i + 5 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i..].starts_with(b"<!--")
            && let Some(end) = html[i + 4..].find("-->")
        {
            i += 4 + end + 3;
            continue;
        }
        if starts_with_tag_ci(&bytes[i..], b"<meta")
            && let Some(close) = find_tag_close(html, i + 5)
        {
            let attrs = &html[i + 5..close];
            let mut name_matches = false;
            let mut content = None;
            for (k, v) in parse_attributes(attrs) {
                if k.eq_ignore_ascii_case("name") {
                    name_matches = v.eq_ignore_ascii_case(target_name);
                } else if k.eq_ignore_ascii_case("content") {
                    content = Some(v);
                }
            }
            if name_matches {
                return content.map(str::to_owned);
            }
            i = close + 1;
            continue;
        }
        i += 1;
    }
    None
}

fn parse_attributes(attrs: &str) -> Vec<(&str, &str)> {
    let bytes = attrs.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'/' | b'>')
        {
            i += 1;
        }
        if i == name_start {
            break;
        }
        let name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && matches!(bytes[i], b'"' | b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let v = &attrs[v_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                v
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                &attrs[v_start..i]
            }
        } else {
            ""
        };
        out.push((name, value));
    }
    out
}

fn escape_html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_html_attr(s: &str) -> String {
    escape_html_text(s)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn decode_basic_entities(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
}

fn sanitize_title(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_utf8(&collapsed, MAX_TITLE_BYTES).trim().to_owned())
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn wraps_html_fragments_into_standalone_documents() {
        let doc = prepare_document(
            r#"<div id="app">Hello</div><script>document.getElementById('app').textContent = 'Hi'</script>"#,
            Some("Greeting & <demo>"),
            Some(500),
        )
        .unwrap();
        assert!(doc.starts_with("<!doctype html>"));
        assert!(doc.contains("<title>Greeting &amp; &lt;demo&gt;</title>"));
        assert!(doc.contains("color-scheme: light dark"));
        assert!(doc.contains("<script>"));
        assert!(has_html_kind_marker(doc.as_bytes()));

        let parsed = HtmlDocument::from_bytes(ID, doc.as_bytes()).unwrap();
        assert_eq!(parsed.title, "Greeting & <demo>");
        assert_eq!(parsed.initial_height, 500);
        assert!(parsed.explicit_height);
    }

    #[test]
    fn preserves_full_documents_and_injects_metadata_into_head() {
        let raw = "<!DOCTYPE html><html><head><title>Existing</title><style>body{color:red}</style></head><body><canvas id='c'></canvas></body></html>";
        let doc = prepare_document(raw, Some("Override Title"), Some(640)).unwrap();
        assert!(doc.contains("<title>Existing</title>"));
        assert!(doc.contains("<canvas id='c'></canvas>"));
        let parsed = HtmlDocument::from_bytes(ID, doc.as_bytes()).unwrap();
        assert_eq!(parsed.title, "Override Title");
        assert_eq!(parsed.initial_height, 640);
        assert!(has_html_kind_marker(doc.as_bytes()));
    }

    #[test]
    fn extracts_existing_title_when_tool_title_is_omitted() {
        let raw =
            "<!doctype html><html><head><title>Solar System</title></head><body></body></html>";
        let doc = prepare_document(raw, None, None).unwrap();
        let parsed = HtmlDocument::from_bytes(ID, doc.as_bytes()).unwrap();
        assert_eq!(parsed.title, "Solar System");
        assert_eq!(parsed.initial_height, DEFAULT_HEIGHT);
        assert!(!parsed.explicit_height);
    }

    #[test]
    fn rejects_empty_nul_oversized_and_out_of_range_inputs() {
        assert!(prepare_document("   \n ", None, None).is_err());
        assert!(prepare_document("<div>\0</div>", None, None).is_err());
        assert!(prepare_document(&"a".repeat(MAX_HTML_BYTES + 1), None, None).is_err());
        assert!(prepare_document("<div/>", Some("bad\ntitle"), None).is_err());
        assert!(prepare_document("<div/>", Some(&"a".repeat(MAX_TITLE_BYTES + 1)), None).is_err());
        assert!(prepare_document("<div/>", None, Some(MIN_HEIGHT - 1)).is_err());
        assert!(prepare_document("<div/>", None, Some(MAX_HEIGHT + 1)).is_err());
        assert!(HtmlDocument::from_bytes("not-a-sha", b"<div/>").is_none());
        assert!(HtmlDocument::from_bytes(ID, b"").is_none());
        assert!(HtmlDocument::from_bytes(ID, b"\xff\xfe").is_none());
    }

    #[test]
    fn allows_only_exact_instance_navigation_urls() {
        let token = "abc123";
        assert!(is_allowed_navigation(
            "coworkviz://localhost/abc123/index.html",
            token,
            false
        ));
        assert!(is_allowed_navigation(
            "coworkviz://localhost/abc123/index.html#section",
            token,
            false
        ));
        assert!(!is_allowed_navigation(
            "http://coworkviz.localhost/abc123/index.html",
            token,
            false
        ));
        assert!(is_allowed_navigation(
            "http://coworkviz.localhost/abc123/index.html",
            token,
            true
        ));
        assert!(is_allowed_navigation(
            "https://coworkviz.localhost/abc123/index.html#top",
            token,
            true
        ));
        for blocked in [
            "coworkviz://localhost/other/index.html",
            "coworkviz://localhost/abc123/other.html",
            "coworkviz://localhost/abc123/index.html?x=1",
            "https://example.com",
            "http://127.0.0.1:7337/ws",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "about:blank",
            "data:text/html,hi",
        ] {
            assert!(!is_allowed_navigation(blocked, token, true), "{blocked}");
        }
    }

    #[test]
    fn parses_and_clamps_height_ipc_messages() {
        assert_eq!(parse_height_ipc(r#"{"height":480}"#), Some(480));
        assert_eq!(parse_height_ipc(r#" { "height" : 50 } "#), Some(MIN_HEIGHT));
        assert_eq!(parse_height_ipc(r#"{"height":99999}"#), Some(MAX_HEIGHT));
        for bad in [
            "",
            "{}",
            r#"{"height":-10}"#,
            r#"{"height":"480"}"#,
            r#"{"height":480,"extra":1}"#,
            r#"{"cmd":"open"}"#,
            r#"{"height":480.5}"#,
        ] {
            assert_eq!(parse_height_ipc(bad), None, "{bad}");
        }
        assert_eq!(
            parse_height_ipc(&" ".repeat(MAX_IPC_MESSAGE_BYTES + 1)),
            None
        );
    }
}
