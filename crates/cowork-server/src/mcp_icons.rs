//! Icons MCP servers report about themselves (`serverInfo.icons`), turned into `data:` URIs the
//! clients can draw without fetching anything: `https:` icons are fetched here once, through the
//! same SSRF-safe path as `webFetch` (public addresses only, pinned DNS, no proxy, no
//! credentials, every redirect revalidated), capped in size and checked to be an image.
//!
//! Resolved icons are kept by server name and merged into every `mcp_servers` event.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use cowork_mcp::{MAX_MCP_ICON_DATA_URI_BYTES, McpIcon, McpServerCatalogEntry};
use data_encoding::BASE64;
use futures_util::StreamExt;
use parking_lot::Mutex;
use url::Url;

/// Largest icon fetched, in bytes.
const MAX_ICON_BYTES: usize = 128 * 1024;
const MAX_REDIRECTS: usize = 3;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one refresh may wait on icon fetches before the event goes out without them.
const REFRESH_BUDGET: Duration = Duration::from_secs(3);

/// Resolved icons by server name.
static SERVER_ICONS: LazyLock<Mutex<HashMap<String, Vec<McpIcon>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// Fetch outcomes by `https:` source (`None`: it could not be used), so each is fetched once.
/// A fetched icon: its MIME type and `data:` URI.
type FetchedIcon = (String, String);

static FETCHED: LazyLock<Mutex<HashMap<String, Option<FetchedIcon>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The image type the bytes are, from their magic numbers.
fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
        let head = head.trim_start_matches('\u{feff}').trim_start();
        (head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg")))
            .then_some("image/svg+xml")
    }
}

/// Fetches an `https:` icon: `(mime, data URI)`, or `None` when it is unreachable, not public,
/// too large, or not an image.
async fn fetch_icon(src: &str) -> Option<FetchedIcon> {
    let mut url = Url::parse(src).ok()?;
    for _ in 0..=MAX_REDIRECTS {
        if url.scheme() != "https" {
            return None;
        }
        let (host, addr) = cowork_tools::web::resolve_and_validate_url_target(&url, None)
            .await
            .ok()?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(FETCH_TIMEOUT)
            .user_agent("Cowork-Agent/1.0")
            .resolve(&host, addr)
            .build()
            .ok()?;
        let resp = client.get(url.clone()).send().await.ok()?;
        if resp.status().is_redirection() {
            let location = resp.headers().get("location")?.to_str().ok()?;
            url = url.join(location).ok()?;
            continue;
        }
        if !resp.status().is_success() {
            return None;
        }
        if resp
            .content_length()
            .is_some_and(|len| len > MAX_ICON_BYTES as u64)
        {
            return None;
        }
        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(&chunk.ok()?);
            if body.len() > MAX_ICON_BYTES {
                return None;
            }
        }
        let mime = sniff_image(&body)?;
        let uri = format!("data:{mime};base64,{}", BASE64.encode(&body));
        return (uri.len() <= MAX_MCP_ICON_DATA_URI_BYTES).then(|| (mime.to_owned(), uri));
    }
    None
}

/// `icons` with every source as a `data:` URI; icons that cannot be resolved are left out.
async fn resolve_icons(icons: &[McpIcon]) -> Vec<McpIcon> {
    let mut resolved = Vec::new();
    for icon in icons {
        if icon.src.starts_with("data:") {
            resolved.push(icon.clone());
            continue;
        }
        let cached = FETCHED.lock().get(&icon.src).cloned();
        let fetched = match cached {
            Some(outcome) => outcome,
            None => {
                let outcome = fetch_icon(&icon.src).await;
                FETCHED.lock().insert(icon.src.clone(), outcome.clone());
                outcome
            }
        };
        if let Some((mime, uri)) = fetched {
            resolved.push(McpIcon {
                src: uri,
                mime_type: Some(mime),
                ..icon.clone()
            });
        }
    }
    resolved
}

/// Resolves and keeps the icons `server` reported.
pub(crate) async fn record_server_icons(server: &str, icons: &[McpIcon]) -> Vec<McpIcon> {
    let resolved = resolve_icons(icons).await;
    if !resolved.is_empty() {
        SERVER_ICONS
            .lock()
            .insert(server.to_owned(), resolved.clone());
    }
    resolved
}

/// Records the icons of the workspace's live connections that are not known yet, waiting at
/// most [`REFRESH_BUDGET`] for fetches.
pub(crate) async fn refresh_from_live_connections(reported: HashMap<String, Vec<McpIcon>>) {
    let unknown: Vec<(String, Vec<McpIcon>)> = {
        let known = SERVER_ICONS.lock();
        reported
            .into_iter()
            .filter(|(name, _)| !known.contains_key(name))
            .collect()
    };
    if unknown.is_empty() {
        return;
    }
    let work = futures_util::future::join_all(
        unknown
            .iter()
            .map(|(name, icons)| record_server_icons(name, icons)),
    );
    let _ = tokio::time::timeout(REFRESH_BUDGET, work).await;
}

/// Fills each entry's `serverIcons` from the icons recorded for it.
pub(crate) fn apply_server_icons(servers: &mut [McpServerCatalogEntry]) {
    let known = SERVER_ICONS.lock();
    for entry in servers {
        if let Some(icons) = known.get(&entry.config.name) {
            entry.server_icons = Some(icons.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_icon_images_and_rejects_other_bytes() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(
            sniff_image(b"  <svg xmlns='http://www.w3.org/2000/svg'/>"),
            Some("image/svg+xml")
        );
        assert_eq!(sniff_image(b"<html><body>hi</body></html>"), None);
        assert_eq!(sniff_image(b"#!/bin/sh"), None);
    }

    #[tokio::test]
    async fn data_icons_pass_through_and_unusable_urls_are_dropped() {
        let data = McpIcon {
            src: "data:image/png;base64,iVBORw0KGgo=".to_owned(),
            mime_type: Some("image/png".to_owned()),
            sizes: None,
            theme: Some("dark".to_owned()),
        };
        let private = McpIcon {
            src: "https://127.0.0.1/icon.png".to_owned(),
            mime_type: None,
            sizes: None,
            theme: None,
        };
        let resolved = record_server_icons("icons-test", &[data.clone(), private]).await;
        assert_eq!(resolved, vec![data.clone()]);

        let mut entries: Vec<McpServerCatalogEntry> = serde_json::from_value(serde_json::json!([{
            "name": "icons-test", "transport": { "type": "stdio", "command": "x" },
            "source": "user", "inherited": false, "authMode": "none", "authScope": "user",
            "authMessage": "", "authState": { "mode": "none", "status": "not_configured", "message": "", "hasStoredSecret": false }
        }]))
        .unwrap();
        apply_server_icons(&mut entries);
        assert_eq!(entries[0].server_icons.as_deref(), Some(&[data][..]));
    }
}
