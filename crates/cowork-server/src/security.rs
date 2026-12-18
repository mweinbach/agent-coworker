use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use subtle::ConstantTimeEq;
use url::Url;

pub const EXPOSED_CORS_HEADERS: &str = "X-Cowork-File-Path, X-Cowork-Byte-Length, X-Cowork-Truncated, X-Cowork-File-Modified-At, X-Cowork-File-Change-Time, X-Cowork-File-Size, X-Cowork-File-Fingerprint";
pub const ALLOWED_CORS_METHODS: &str = "GET, POST, PATCH, DELETE, OPTIONS";
pub const ALLOWED_CORS_HEADERS: &str = "Authorization, Content-Type, Idempotency-Key, Sec-WebSocket-Protocol, X-Cowork-Browser-Token, X-Cowork-Client-Id";

/// Checks whether a host string refers to loopback (`127.0.0.1`, `::1`, `localhost`, `::ffff:127.0.0.1`).
pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().to_ascii_lowercase();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&trimmed);
    matches!(
        stripped,
        "127.0.0.1" | "::1" | "localhost" | "::ffff:127.0.0.1"
    )
}

/// Returns `Some(origin)` iff `origin` parses as a URL with a loopback hostname.
pub fn pick_loopback_origin(origin: Option<&str>) -> Option<String> {
    let raw = origin?.trim();
    if raw.is_empty() {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    let host = parsed.host_str()?;
    is_loopback_host(host).then(|| raw.to_owned())
}

/// Checks whether `origin` is `"null"` or `file://...` (sandboxed or legacy `file://` renderer origins).
pub fn is_file_browser_origin(origin: Option<&str>) -> bool {
    let Some(raw) = origin else {
        return false;
    };
    let lower = raw.trim().to_ascii_lowercase();
    lower == "null" || lower.starts_with("file://")
}

/// True when any `Origin` header is present and is non-ASCII or neither loopback nor `file://`/`"null"`.
pub fn has_untrusted_browser_origin(headers: &HeaderMap) -> bool {
    for val in headers.get_all(header::ORIGIN) {
        let Ok(origin) = val.to_str() else {
            return true;
        };
        if pick_loopback_origin(Some(origin)).is_none() && !is_file_browser_origin(Some(origin)) {
            return true;
        }
    }
    false
}

/// True for server routes guarded by `browserAccessToken` (`/ws`, `/rpc`, `/cowork*`).
pub fn is_protected_server_path(pathname: &str) -> bool {
    pathname == "/ws" || pathname == "/rpc" || pathname.starts_with("/cowork")
}

/// Extracts `X-Cowork-Browser-Token` header first, falling back to `?coworkBrowserToken=` query param.
fn read_query_param(query: Option<&str>, key: &str) -> Option<String> {
    let q = query?;
    for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
        if k == key {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

pub fn read_browser_access_token(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(hdr) = headers
        .get("x-cowork-browser-token")
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = hdr.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let q = query?;
    for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
        if k == "coworkBrowserToken" {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Attaches loopback CORS response headers when there is a single valid loopback `Origin` header.
pub fn apply_cors_headers(resp_headers: &mut HeaderMap, req_headers: &HeaderMap) {
    let mut origins = req_headers.get_all(header::ORIGIN).iter();
    let Some(first) = origins.next() else {
        return;
    };
    if origins.next().is_some() {
        return;
    }
    let origin = first.to_str().ok();
    if let Some(allowed) = pick_loopback_origin(origin)
        && let Ok(val) = HeaderValue::from_str(&allowed)
    {
        resp_headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
        resp_headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static(EXPOSED_CORS_HEADERS),
        );
        resp_headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    }
}

/// Decision returned by the top-level Origin + CORS + `browserAccessToken` security gate.
#[derive(Debug)]
pub enum SecurityGateDecision {
    Allow,
    Reject {
        status: StatusCode,
        body: &'static str,
    },
    OptionsPreflight,
}

pub fn evaluate_security_gate(
    method: &Method,
    pathname: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    network_exposed_listener: bool,
    configured_browser_token: Option<&str>,
) -> SecurityGateDecision {
    if has_untrusted_browser_origin(headers) {
        return SecurityGateDecision::Reject {
            status: StatusCode::FORBIDDEN,
            body: "Forbidden origin",
        };
    }

    if method == Method::OPTIONS {
        return SecurityGateDecision::OptionsPreflight;
    }

    let has_browser_origin = headers.contains_key(header::ORIGIN);
    if is_protected_server_path(pathname) && (has_browser_origin || network_exposed_listener) {
        let Some(expected_token) = configured_browser_token.filter(|t| !t.is_empty()) else {
            return SecurityGateDecision::Reject {
                status: StatusCode::FORBIDDEN,
                body: "Browser access is not enabled for this server",
            };
        };
        let provided = read_browser_access_token(headers, query);
        let mut token_matches = provided
            .as_deref()
            .is_some_and(|p| bool::from(p.as_bytes().ct_eq(expected_token.as_bytes())));
        if !token_matches
            && *method == Method::GET
            && let Some(attachment_id) =
                pathname.strip_prefix(cowork_protocol::html_render::HTML_RENDER_ROUTE_PREFIX)
            && cowork_protocol::html_render::is_valid_attachment_id(attachment_id)
            && let Some(scoped) =
                read_query_param(query, cowork_protocol::html_render::HTML_RENDER_TOKEN_PARAM)
        {
            let expected_scoped =
                cowork_config::html_render_scoped_token(expected_token, attachment_id);
            token_matches = bool::from(scoped.as_bytes().ct_eq(expected_scoped.as_bytes()));
        }
        if !token_matches {
            return SecurityGateDecision::Reject {
                status: StatusCode::UNAUTHORIZED,
                body: if has_browser_origin {
                    "Unauthorized browser access"
                } else {
                    "Unauthorized server access"
                },
            };
        }
    }

    SecurityGateDecision::Allow
}

#[cfg(test)]
mod html_render_security_tests {
    use super::*;

    #[test]
    fn scoped_render_token_authorizes_only_matching_html_render_get() {
        let master = "master-secret-token";
        let id = "hr-0123456789abcdef0123456789abcdef-html";
        let other_id = "hr-fedcba9876543210fedcba9876543210-html";
        let scoped = cowork_config::html_render_scoped_token(master, id);
        let path = format!("/cowork/html-render/{id}");
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, HeaderValue::from_static("null"));

        assert!(matches!(
            evaluate_security_gate(
                &Method::GET,
                &path,
                Some(&format!("renderToken={scoped}")),
                &headers,
                true,
                Some(master),
            ),
            SecurityGateDecision::Allow
        ));
        assert!(matches!(
            evaluate_security_gate(
                &Method::GET,
                &format!("/cowork/html-render/{other_id}"),
                Some(&format!("renderToken={scoped}")),
                &headers,
                true,
                Some(master),
            ),
            SecurityGateDecision::Reject {
                status: StatusCode::UNAUTHORIZED,
                ..
            }
        ));
        assert!(matches!(
            evaluate_security_gate(
                &Method::POST,
                "/rpc",
                Some(&format!("renderToken={scoped}")),
                &headers,
                true,
                Some(master),
            ),
            SecurityGateDecision::Reject {
                status: StatusCode::UNAUTHORIZED,
                ..
            }
        ));
        assert!(matches!(
            evaluate_security_gate(
                &Method::POST,
                "/rpc",
                Some(&format!("coworkBrowserToken={scoped}")),
                &headers,
                true,
                Some(master),
            ),
            SecurityGateDecision::Reject {
                status: StatusCode::UNAUTHORIZED,
                ..
            }
        ));
    }
}
