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

/// Constant-time comparison against a non-empty expected secret token.
pub(crate) fn constant_time_token_eq(provided: Option<&str>, expected: &str) -> bool {
    !expected.is_empty()
        && provided.is_some_and(|p| bool::from(p.as_bytes().ct_eq(expected.as_bytes())))
}

/// Extracts a trimmed non-empty Bearer token from `Authorization`.
pub(crate) fn read_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    if raw.len() < 7 || !raw[..7].eq_ignore_ascii_case("bearer ") {
        return None;
    }
    let token = raw[7..].trim();
    (!token.is_empty()).then_some(token)
}

/// True when any `Host` header is present on a loopback listener and is non-ASCII, duplicated,
/// malformed, carries userinfo, or names a non-loopback host (DNS rebinding guard).
pub fn has_untrusted_loopback_host(headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(first) = hosts.next() else {
        return false;
    };
    if hosts.next().is_some() {
        return true;
    }
    let Ok(raw) = first.to_str() else {
        return true;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('@') {
        return true;
    }
    let Ok(authority) = trimmed.parse::<axum::http::uri::Authority>() else {
        return true;
    };
    !is_loopback_host(authority.host())
}

fn is_cross_site_fetch(headers: &HeaderMap) -> bool {
    headers.get_all("sec-fetch-site").iter().any(|val| {
        val.to_str()
            .map(|s| s.trim().eq_ignore_ascii_case("cross-site"))
            .unwrap_or(true)
    })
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
///
/// A server that has a token asks every client for it, also on loopback: other accounts on the
/// same computer can reach a loopback port too. The one that starts the server gets the token
/// with the `server_listening` event. Phones and other computers pair through `mobile_h3` instead.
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
    if !network_exposed_listener && has_untrusted_loopback_host(headers) {
        return SecurityGateDecision::Reject {
            status: StatusCode::FORBIDDEN,
            body: "Forbidden host",
        };
    }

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
    let cross_site_fetch = is_cross_site_fetch(headers);
    if is_protected_server_path(pathname)
        && (has_browser_origin
            || cross_site_fetch
            || network_exposed_listener
            || configured_browser_token.is_some())
    {
        let Some(expected_token) = configured_browser_token.filter(|t| !t.is_empty()) else {
            return SecurityGateDecision::Reject {
                status: StatusCode::FORBIDDEN,
                body: "Browser access is not enabled for this server",
            };
        };
        let provided = read_browser_access_token(headers, query);
        let mut token_matches = constant_time_token_eq(provided.as_deref(), expected_token);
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
            token_matches = constant_time_token_eq(Some(scoped.as_str()), &expected_scoped);
        }
        if !token_matches {
            return SecurityGateDecision::Reject {
                status: StatusCode::UNAUTHORIZED,
                body: if has_browser_origin || cross_site_fetch {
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

    #[test]
    fn loopback_rejects_untrusted_host_and_unauthenticated_cross_site_fetch() {
        for bad in [
            "evil.example:7337",
            "evil.example",
            "127.0.0.1.evil.example:7337",
            "user@127.0.0.1:7337",
            "",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, HeaderValue::from_str(bad).unwrap());
            assert!(
                matches!(
                    evaluate_security_gate(
                        &Method::GET,
                        "/cowork/health",
                        None,
                        &headers,
                        false,
                        None
                    ),
                    SecurityGateDecision::Reject {
                        status: StatusCode::FORBIDDEN,
                        body: "Forbidden host",
                    }
                ),
                "expected {bad:?} to be rejected on loopback"
            );
        }

        let mut dup = HeaderMap::new();
        dup.append(header::HOST, HeaderValue::from_static("127.0.0.1:7337"));
        dup.append(header::HOST, HeaderValue::from_static("localhost:7337"));
        assert!(matches!(
            evaluate_security_gate(&Method::GET, "/cowork/health", None, &dup, false, None),
            SecurityGateDecision::Reject {
                status: StatusCode::FORBIDDEN,
                ..
            }
        ));

        for good in [
            "127.0.0.1:7337",
            "localhost",
            "LOCALHOST:7337",
            "[::1]:7337",
            "[::ffff:127.0.0.1]:7337",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, HeaderValue::from_static(good));
            assert!(
                matches!(
                    evaluate_security_gate(
                        &Method::GET,
                        "/cowork/health",
                        None,
                        &headers,
                        false,
                        None
                    ),
                    SecurityGateDecision::Allow
                ),
                "expected {good:?} to be allowed on loopback"
            );
        }

        // Network-exposed listeners allow non-loopback Host headers when the token is valid.
        let mut lan = HeaderMap::new();
        lan.insert(header::HOST, HeaderValue::from_static("192.168.1.10:7337"));
        lan.insert("x-cowork-browser-token", HeaderValue::from_static("tok"));
        assert!(matches!(
            evaluate_security_gate(
                &Method::GET,
                "/cowork/health",
                None,
                &lan,
                true,
                Some("tok")
            ),
            SecurityGateDecision::Allow
        ));

        // Cross-site fetch metadata without Origin requires a valid token on protected routes.
        let mut cross = HeaderMap::new();
        cross.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(matches!(
            evaluate_security_gate(&Method::GET, "/cowork/fs/read", None, &cross, false, None),
            SecurityGateDecision::Reject {
                status: StatusCode::FORBIDDEN,
                ..
            }
        ));
        assert!(matches!(
            evaluate_security_gate(
                &Method::GET,
                "/cowork/fs/read",
                None,
                &cross,
                false,
                Some("tok"),
            ),
            SecurityGateDecision::Reject {
                status: StatusCode::UNAUTHORIZED,
                ..
            }
        ));

        // Scoped renderToken still works when a sandboxed frame sends Sec-Fetch-Site: cross-site.
        let id = "hr-0123456789abcdef0123456789abcdef-html";
        let scoped = cowork_config::html_render_scoped_token("tok", id);
        assert!(matches!(
            evaluate_security_gate(
                &Method::GET,
                &format!("/cowork/html-render/{id}"),
                Some(&format!("renderToken={scoped}")),
                &cross,
                false,
                Some("tok"),
            ),
            SecurityGateDecision::Allow
        ));

        // A local program without browser headers needs the token of a server that has one.
        for (sent, allowed) in [(None, false), (Some("other"), false), (Some("tok"), true)] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:7337"));
            if let Some(sent) = sent {
                headers.insert("x-cowork-browser-token", HeaderValue::from_static(sent));
            }
            for path in ["/ws", "/rpc", "/cowork/fs/read"] {
                let gate =
                    evaluate_security_gate(&Method::GET, path, None, &headers, false, Some("tok"));
                assert_eq!(
                    matches!(gate, SecurityGateDecision::Allow),
                    allowed,
                    "{path} {sent:?}"
                );
            }
        }

        for safe in ["same-origin", "same-site", "none"] {
            let mut headers = HeaderMap::new();
            headers.insert("sec-fetch-site", HeaderValue::from_static(safe));
            assert!(matches!(
                evaluate_security_gate(
                    &Method::GET,
                    "/cowork/fs/read",
                    None,
                    &headers,
                    false,
                    None
                ),
                SecurityGateDecision::Allow
            ));
        }
    }
}
