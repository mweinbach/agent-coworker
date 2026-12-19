use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::time::Duration;

use cowork_inference::ProviderTransportError;
use eventsource_stream::Eventsource;
use futures_util::{Stream, StreamExt};
use reqwest::header::{CONTENT_TYPE, HeaderMap};
use serde_json::Value;

/// Raw decoded Server-Sent Event frame (`event:` type and `data:` payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: String,
    pub data: String,
}

pub type BoxedSseStream =
    Pin<Box<dyn Stream<Item = Result<SseFrame, ProviderTransportError>> + Send>>;

/// A provider's endpoint can redirect within its own origin. Crossing origins would send
/// custom API key headers and, on a 307/308, the authenticated request body to a different peer.
pub(crate) fn same_origin_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt
            .previous()
            .first()
            .is_some_and(|original| original.origin() == attempt.url().origin())
        {
            reqwest::redirect::Policy::default().redirect(attempt)
        } else {
            attempt.stop()
        }
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ProxyEnvKey {
    http_proxy: Option<String>,
    http_proxy_lower: Option<String>,
    https_proxy: Option<String>,
    https_proxy_lower: Option<String>,
    all_proxy: Option<String>,
    all_proxy_lower: Option<String>,
    no_proxy: Option<String>,
    no_proxy_lower: Option<String>,
}

impl ProxyEnvKey {
    fn current() -> Self {
        Self {
            http_proxy: std::env::var("HTTP_PROXY").ok(),
            http_proxy_lower: std::env::var("http_proxy").ok(),
            https_proxy: std::env::var("HTTPS_PROXY").ok(),
            https_proxy_lower: std::env::var("https_proxy").ok(),
            all_proxy: std::env::var("ALL_PROXY").ok(),
            all_proxy_lower: std::env::var("all_proxy").ok(),
            no_proxy: std::env::var("NO_PROXY").ok(),
            no_proxy_lower: std::env::var("no_proxy").ok(),
        }
    }
}

static SHARED_HTTP_CLIENT: parking_lot::Mutex<Option<(ProxyEnvKey, reqwest::Client)>> =
    parking_lot::Mutex::new(None);
static SHARED_LOOPBACK_HTTP_CLIENT: parking_lot::Mutex<Option<reqwest::Client>> =
    parking_lot::Mutex::new(None);

fn pooled_http_client(
    cache: &mut Option<(ProxyEnvKey, reqwest::Client)>,
    key: ProxyEnvKey,
    build: impl FnOnce() -> Result<reqwest::Client, ProviderTransportError>,
) -> Result<reqwest::Client, ProviderTransportError> {
    if let Some((cached_key, client)) = cache.as_ref()
        && *cached_key == key
    {
        return Ok(client.clone());
    }
    let client = build()?;
    *cache = Some((key, client.clone()));
    Ok(client)
}

fn new_http_client() -> Result<reqwest::Client, ProviderTransportError> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .redirect(same_origin_redirect_policy())
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .map_err(|err| {
            ProviderTransportError::network(format!("Failed to build HTTP client: {err}"))
        })
}

/// Builds (or reuses) the shared pooled HTTP client for provider requests.
///
/// Reuses TLS root certificates and HTTP/2 connection pools across transports, OAuth, discovery,
/// and probes while rebuilding automatically if proxy environment variables change.
pub fn build_http_client() -> Result<reqwest::Client, ProviderTransportError> {
    let key = ProxyEnvKey::current();
    pooled_http_client(&mut SHARED_HTTP_CLIENT.lock(), key, new_http_client)
}

fn new_loopback_http_client() -> Result<reqwest::Client, ProviderTransportError> {
    reqwest::Client::builder()
        .no_proxy()
        .use_rustls_tls()
        .redirect(same_origin_redirect_policy())
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .map_err(|err| {
            ProviderTransportError::network(format!("Failed to build loopback HTTP client: {err}"))
        })
}

/// Builds (or reuses) the shared pooled HTTP client configured with `.no_proxy()` for loopback
/// provider endpoints so host proxy settings never intercept local traffic.
pub(crate) fn build_loopback_http_client() -> Result<reqwest::Client, ProviderTransportError> {
    let mut cache = SHARED_LOOPBACK_HTTP_CLIENT.lock();
    if let Some(client) = cache.as_ref() {
        return Ok(client.clone());
    }
    let client = new_loopback_http_client()?;
    *cache = Some(client.clone());
    Ok(client)
}

/// Returns `true` when `url`'s host is strictly `127.0.0.1`, `::1`, or `localhost`
/// (case-insensitively).
pub(crate) fn is_strict_loopback_url(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip == Ipv4Addr::LOCALHOST,
        Some(url::Host::Ipv6(ip)) => ip == Ipv6Addr::LOCALHOST,
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

/// Validates a provider endpoint URL before sending credentials: trims whitespace, rejects control
/// characters and embedded userinfo, requires `http(s)`, and allows cleartext `http` only for
/// strictly loopback hosts (`127.0.0.1`, `::1`, or `localhost`).
pub(crate) fn validate_provider_endpoint_url(raw: &str) -> Result<url::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Provider endpoint URL must not be empty".to_string());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Provider endpoint URL must not contain control characters".to_string());
    }
    let parsed =
        url::Url::parse(trimmed).map_err(|err| format!("Invalid provider endpoint URL: {err}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Provider endpoint URL must not include embedded credentials".to_string());
    }
    match parsed.scheme() {
        "https" if parsed.has_host() => Ok(parsed),
        "http" if is_strict_loopback_url(&parsed) => Ok(parsed),
        "http" => Err(
            "Provider endpoint URL must use https:// (or http:// on localhost, 127.0.0.1, or ::1)"
                .to_string(),
        ),
        _ => Err("Provider endpoint URL must use https:// or http://".to_string()),
    }
}

/// Returns the shared loopback (`.no_proxy()`) HTTP client when `url` targets a strictly loopback
/// host, otherwise clones `default_client`.
pub(crate) fn client_for_endpoint(
    url: &str,
    default_client: &reqwest::Client,
) -> Result<reqwest::Client, ProviderTransportError> {
    if url::Url::parse(url.trim()).is_ok_and(|parsed| is_strict_loopback_url(&parsed)) {
        build_loopback_http_client()
    } else {
        Ok(default_client.clone())
    }
}

/// Returns the shared loopback (`.no_proxy()`) HTTP client when `url` targets a strictly loopback
/// host, otherwise the shared pooled default HTTP client.
pub(crate) fn build_http_client_for_url(
    url: &str,
) -> Result<reqwest::Client, ProviderTransportError> {
    if url::Url::parse(url.trim()).is_ok_and(|parsed| is_strict_loopback_url(&parsed)) {
        build_loopback_http_client()
    } else {
        build_http_client()
    }
}

/// Sends `request` and waits for the response headers, failing with a timeout error when they do
/// not arrive within `header_timeout` (connect + TLS + request upload + response headers).
///
/// This is the pi `timeoutMs` contract: the provider SDKs pi hands it to (OpenAI, Anthropic, the
/// Codex SSE path) clear their timer once the response headers arrive, so it never caps the
/// streamed body. Do NOT use `RequestBuilder::timeout` for streaming model calls: reqwest applies
/// that deadline to the whole body as well, killing long streams. The body is bounded by the
/// caller's `StepBudget`.
pub async fn send_with_header_timeout(
    request: reqwest::RequestBuilder,
    header_timeout: Duration,
) -> Result<reqwest::Response, ProviderTransportError> {
    match tokio::time::timeout(header_timeout, request.send()).await {
        Ok(result) => result.map_err(map_reqwest_error),
        Err(_) => Err(ProviderTransportError::timeout(format!(
            "Provider response headers timed out after {}ms",
            header_timeout.as_millis()
        ))),
    }
}

/// Sends a JSON `POST` request and converts a `2xx` response body into a streaming `BoxedSseStream`
/// via `eventsource-stream`. Non-`2xx` responses capture HTTP headers (`retry-after`,
/// `retry-after-ms`, `x-should-retry`) and extract vendor error messages cleanly.
///
/// `header_timeout` bounds only the wait for response headers (see [`send_with_header_timeout`]);
/// the returned stream has no deadline of its own and must be consumed under a `StepBudget`.
pub async fn post_json_sse(
    client: &reqwest::Client,
    url: &str,
    headers: HeaderMap,
    body: &Value,
    header_timeout: Duration,
) -> Result<BoxedSseStream, ProviderTransportError> {
    let response =
        send_with_header_timeout(client.post(url).headers(headers).json(body), header_timeout)
            .await?;

    let status = response.status();
    if !status.is_success() {
        let header_map = extract_headers_lowercase(response.headers());
        let raw_body = read_body_capped(response, MAX_ERROR_BODY_BYTES).await;
        return Err(http_error_from_body(status.as_u16(), header_map, &raw_body));
    }

    // A 2xx that is not an event stream (a JSON error from a gateway, an HTML captive portal) would
    // otherwise parse as an empty SSE stream. A missing header is tolerated.
    if let Some(content_type) = response.headers().get(CONTENT_TYPE) {
        let content_type = String::from_utf8_lossy(content_type.as_bytes()).into_owned();
        let essence = content_type.split(';').next().unwrap_or_default().trim();
        if !essence.eq_ignore_ascii_case("text/event-stream") {
            let header_map = extract_headers_lowercase(response.headers());
            let raw_body = read_body_capped(response, MAX_ERROR_BODY_BYTES).await;
            let mut error = http_error_from_body(status.as_u16(), header_map, &raw_body);
            error.message = format!(
                "Expected a text/event-stream response but got \"{content_type}\": {}",
                error.message
            );
            return Err(error);
        }
    }

    Ok(sse_frames(response.bytes_stream()))
}

/// Upper bound on how much of a non-streaming (error) response body is read into memory.
pub(crate) const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

/// Reads at most `limit` bytes of `response`'s body (lossily decoded), dropping the rest.
pub(crate) async fn read_body_capped(response: reqwest::Response, limit: usize) -> String {
    let mut buf = Vec::new();
    let mut body = response.bytes_stream();
    while let Some(Ok(chunk)) = body.next().await {
        let room = limit - buf.len();
        if chunk.len() >= room {
            buf.extend_from_slice(&chunk[..room]);
            break;
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Reads `response`'s body into bytes, failing if reading fails or the body exceeds `max_bytes`.
pub(crate) async fn read_body_limited(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(format!("response body exceeded {max_bytes}-byte limit"));
    }
    let mut buf = Vec::new();
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|err| err.to_string())?;
        if chunk.len() > max_bytes.saturating_sub(buf.len()) {
            return Err(format!("response body exceeded {max_bytes}-byte limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Decodes a byte stream into SSE frames. Bytes go through [`LossyUtf8Decoder`] first:
/// `eventsource-stream` buffers everything after an invalid UTF-8 byte forever, stalling the
/// stream, whereas the SSE spec decodes the body with UTF-8 decode (invalid bytes become U+FFFD).
/// Also strips a single leading UTF-8 BOM (`\u{feff}`) before handing chunks to
/// `eventsource-stream` (0.2.3 slices `&string[1..]` on a leading BOM and panics).
fn sse_frames<S, B, E>(bytes: S) -> BoxedSseStream
where
    S: Stream<Item = Result<B, E>> + Send + 'static,
    B: AsRef<[u8]>,
    E: std::fmt::Display + 'static,
{
    let decoded = futures_util::stream::unfold(
        (Box::pin(bytes), LossyUtf8Decoder::default(), false, false),
        |(mut bytes, mut decoder, mut seen_non_empty, done)| async move {
            if done {
                return None;
            }
            match bytes.next().await {
                Some(Ok(chunk)) => {
                    let mut text = decoder.decode(chunk.as_ref());
                    if !seen_non_empty && !text.is_empty() {
                        seen_non_empty = true;
                        if let Some(stripped) = text.strip_prefix('\u{feff}') {
                            // `eventsource-stream 0.2.3` panics with `&string[1..]` if the first
                            // non-empty string it sees starts with a 3-byte UTF-8 BOM. Emit a
                            // harmless leading empty line after stripping the single spec-allowed
                            // BOM so the parser transitions to `Started` even if another BOM
                            // immediately follows (which the spec keeps as field-name text).
                            let mut safe = String::with_capacity(stripped.len() + 1);
                            safe.push('\n');
                            safe.push_str(stripped);
                            text = safe;
                        }
                    }
                    Some((Ok(text), (bytes, decoder, seen_non_empty, false)))
                }
                Some(Err(err)) => Some((Err(err), (bytes, decoder, seen_non_empty, false))),
                None => {
                    let tail = decoder.finish();
                    Some((Ok(tail), (bytes, decoder, seen_non_empty, true)))
                }
            }
        },
    );
    Box::pin(decoded.eventsource().map(|item| match item {
        Ok(ev) => Ok(SseFrame {
            event: ev.event,
            data: ev.data,
        }),
        Err(err) => Err(ProviderTransportError::network(format!(
            "SSE stream decode error: {err}"
        ))),
    }))
}

/// Streaming WHATWG "UTF-8 decode": each maximal invalid subsequence becomes one U+FFFD, and only a
/// truly incomplete trailing sequence is held back for the next chunk.
#[derive(Default)]
struct LossyUtf8Decoder {
    pending: Vec<u8>,
}

impl LossyUtf8Decoder {
    fn decode(&mut self, chunk: &[u8]) -> String {
        if self.pending.is_empty()
            && let Ok(valid) = std::str::from_utf8(chunk)
        {
            return valid.to_owned();
        }
        self.pending.extend_from_slice(chunk);
        let mut out = String::with_capacity(self.pending.len());
        let mut rest = self.pending.as_slice();
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    out.push_str(valid);
                    rest = &[];
                    break;
                }
                Err(err) => {
                    let (valid, after) = rest.split_at(err.valid_up_to());
                    out.push_str(std::str::from_utf8(valid).unwrap_or_default());
                    match err.error_len() {
                        Some(invalid_len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = &after[invalid_len..];
                        }
                        // An incomplete sequence at the end: wait for the next chunk.
                        None => {
                            rest = after;
                            break;
                        }
                    }
                }
            }
        }
        let consumed = self.pending.len() - rest.len();
        self.pending.drain(..consumed);
        out
    }

    /// End of stream: a still-incomplete trailing sequence is one decoding error.
    fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            String::new()
        } else {
            self.pending.clear();
            char::REPLACEMENT_CHARACTER.to_string()
        }
    }
}

fn map_reqwest_error(err: reqwest::Error) -> ProviderTransportError {
    if err.is_timeout() {
        ProviderTransportError::timeout(format!("HTTP request timed out: {err}"))
    } else if err.is_connect() || err.is_request() || err.is_body() || err.is_decode() {
        ProviderTransportError::network(format!("HTTP transport error: {err}"))
    } else {
        ProviderTransportError::network(err.to_string())
    }
}

fn extract_headers_lowercase(headers: &HeaderMap) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (name, val) in headers {
        if let Ok(text) = val.to_str() {
            map.insert(name.as_str().to_ascii_lowercase(), text.to_string());
        }
    }
    map
}

fn http_error_from_body(
    status: u16,
    headers: HashMap<String, String>,
    body: &str,
) -> ProviderTransportError {
    let trimmed = body.trim();
    let payload = serde_json::from_str::<Value>(trimmed).unwrap_or(Value::Null);
    let vendor_error = &payload["error"];
    let message = [&vendor_error["message"], vendor_error, &payload["message"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty())
        .unwrap_or(trimmed);
    let description = if message.is_empty() {
        format!("Provider HTTP {status}")
    } else {
        format!("HTTP {status}: {message}")
    };
    let mut error = ProviderTransportError::http(status, description, headers);
    // OpenAI-style `error.code`, Anthropic's `error.details.error_code` (for example
    // `enforced_spend_limit_reached` on a 429), a top-level `code`, then the error `type`.
    error.code = [
        &vendor_error["code"],
        &vendor_error["details"]["error_code"],
        &payload["code"],
        &vendor_error["type"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|code| !code.is_empty())
    .map(str::to_owned);
    error
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::convert::Infallible;
    use std::time::Instant;

    use axum::Router;
    use axum::body::Body;
    use axum::response::Response;
    use axum::routing::post;
    use cowork_config::ProviderName;
    use cowork_inference::{
        CanonicalMessage, ContentBlock, MessageRole, ProviderOpaqueMeta, RequestPolicy, StepBudget,
        StopReason, StreamEvent, execute_step_with_pre_output_retry,
    };
    use serde_json::{Map, json};
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    use super::*;
    use crate::chat_completions::ChatCompletionsTransport;
    use crate::transport::{ProviderStepRequest, ProviderTransport};

    fn policy(timeout_ms: u64, step_timeout_ms: u64, max_attempts: usize) -> RequestPolicy {
        RequestPolicy {
            timeout_ms,
            step_timeout_ms,
            max_attempts,
            base_delay_ms: 10,
            max_retry_delay_ms: 50,
        }
    }

    /// Serves SSE with response headers sent immediately, then each frame of `frames` after
    /// `gap` (repeating `frames` forever when `forever` is set).
    async fn spawn_slow_sse_server(
        path: &'static str,
        frames: Vec<String>,
        gap: Duration,
        forever: bool,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            path,
            post(move || {
                let frames = frames.clone();
                async move {
                    let stream = futures_util::stream::unfold(0usize, move |i| {
                        let frames = frames.clone();
                        async move {
                            if !forever && i >= frames.len() {
                                return None;
                            }
                            tokio::time::sleep(gap).await;
                            let frame = frames[i % frames.len()].clone();
                            Some((Ok::<_, Infallible>(bytes::Bytes::from(frame)), i + 1))
                        }
                    });
                    Response::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), server)
    }

    /// Mirrors the provider transports: header timeout from the budget, then consume the stream,
    /// emitting each frame as visible output.
    async fn run_step(url: String, policy: RequestPolicy) -> Result<usize, ProviderTransportError> {
        let budget = StepBudget::new(policy.step_timeout_ms, None);
        let client = build_http_client()?;
        execute_step_with_pre_output_retry(&policy, &budget, |_attempt, mut emit| {
            let client = client.clone();
            let url = url.clone();
            let budget = budget.clone();
            async move {
                let header_timeout = budget.attempt_timeout(policy.timeout_ms)?;
                let mut sse =
                    post_json_sse(&client, &url, HeaderMap::new(), &json!({}), header_timeout)
                        .await?;
                let mut frames = 0;
                while let Some(frame) = sse.next().await {
                    let frame = frame?;
                    emit(StreamEvent::TextDelta {
                        turn_id: "turn".into(),
                        block_index: 0,
                        delta: frame.data,
                        phase: None,
                    });
                    frames += 1;
                }
                Ok(frames)
            }
        })
        .await
    }

    async fn collect_frames(chunks: Vec<&'static [u8]>) -> Vec<String> {
        let bytes = futures_util::stream::iter(
            chunks
                .into_iter()
                .map(Ok::<_, Infallible>)
                .collect::<Vec<_>>(),
        );
        sse_frames(bytes)
            .map(|frame| frame.expect("lossy decoding never fails").data)
            .collect()
            .await
    }

    #[tokio::test]
    async fn invalid_utf8_is_replaced_and_split_multibyte_chars_are_reassembled() {
        let frames = collect_frames(vec![
            b"data: a\xFFb\n\n",
            // \u{1F44D} split across three chunks.
            b"data: \xF0\x9F",
            b"\x91",
            b"\x8D\n\n",
            // A truncated sequence followed by ASCII is a maximal subpart: one U+FFFD.
            b"data: x\xE2\x82y\n\ndata: after\n\n",
        ])
        .await;
        assert_eq!(
            frames,
            vec!["a\u{FFFD}b", "\u{1F44D}", "x\u{FFFD}y", "after"]
        );

        let mut decoder = LossyUtf8Decoder::default();
        assert_eq!(decoder.decode(b"ok\xC3"), "ok");
        assert_eq!(decoder.finish(), "\u{FFFD}");
    }

    async fn spawn_fixed_response_server(
        status: u16,
        content_type: Option<&'static str>,
        body: String,
    ) -> String {
        let app = Router::new().route(
            "/",
            post(move || {
                let body = body.clone();
                async move {
                    let mut builder = Response::builder().status(status);
                    if let Some(content_type) = content_type {
                        builder = builder.header("content-type", content_type);
                    }
                    builder.body(Body::from(body)).unwrap()
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        format!("http://{addr}")
    }

    async fn post_empty(url: &str) -> Result<BoxedSseStream, ProviderTransportError> {
        let client = build_http_client().unwrap();
        post_json_sse(
            &client,
            url,
            HeaderMap::new(),
            &json!({}),
            Duration::from_secs(5),
        )
        .await
    }

    #[tokio::test]
    async fn non_event_stream_success_is_an_error_but_a_missing_content_type_is_streamed() {
        let url = spawn_fixed_response_server(
            200,
            Some("application/json"),
            json!({"error": {"message": "upstream gateway refused"}}).to_string(),
        )
        .await;
        let err = post_empty(&url)
            .await
            .err()
            .expect("JSON 200 is not an SSE stream");
        assert_eq!(err.status, Some(200));
        assert!(!err.is_retryable(), "{err:?}");
        assert!(
            err.message.contains("application/json")
                && err.message.contains("upstream gateway refused"),
            "{}",
            err.message
        );

        let url = spawn_fixed_response_server(200, None, "data: hello\n\n".to_owned()).await;
        let frames: Vec<String> = post_empty(&url)
            .await
            .expect("missing content-type is tolerated")
            .map(|frame| frame.unwrap().data)
            .collect()
            .await;
        assert_eq!(frames, vec!["hello"]);

        let url = spawn_fixed_response_server(
            200,
            Some("text/event-stream; charset=utf-8"),
            "data: hi\n\n".to_owned(),
        )
        .await;
        assert!(post_empty(&url).await.is_ok());
    }

    #[tokio::test]
    async fn error_bodies_are_read_with_a_size_cap() {
        let url = spawn_fixed_response_server(
            500,
            Some("text/plain"),
            "x".repeat(4 * MAX_ERROR_BODY_BYTES),
        )
        .await;
        let err = post_empty(&url).await.err().expect("500 is an error");
        assert_eq!(err.status, Some(500));
        assert!(
            err.message.len() <= MAX_ERROR_BODY_BYTES + 64,
            "{}",
            err.message.len()
        );
    }

    #[test]
    fn http_error_code_reads_anthropic_error_details_and_type() {
        let spend_cap = http_error_from_body(
            429,
            HashMap::new(),
            &json!({
                "type": "error",
                "error": {
                    "type": "rate_limit_error",
                    "message": "You have reached your API usage limits",
                    "details": {"error_code": "enforced_spend_limit_reached"}
                }
            })
            .to_string(),
        );
        assert_eq!(
            spend_cap.code.as_deref(),
            Some("enforced_spend_limit_reached")
        );
        assert!(!spend_cap.is_retryable());

        let overloaded = http_error_from_body(
            529,
            HashMap::new(),
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        );
        assert_eq!(overloaded.code.as_deref(), Some("overloaded_error"));
        assert!(overloaded.is_retryable());

        let openai = http_error_from_body(
            429,
            HashMap::new(),
            r#"{"error":{"type":"insufficient_quota","code":"insufficient_quota","message":"quota"}}"#,
        );
        assert_eq!(openai.code.as_deref(), Some("insufficient_quota"));
        assert!(!openai.is_retryable());

        let top_level =
            http_error_from_body(400, HashMap::new(), r#"{"code":"bad","message":"m"}"#);
        assert_eq!(top_level.code.as_deref(), Some("bad"));
    }

    #[tokio::test]
    async fn provider_redirects_keep_credentials_and_request_bodies_on_the_original_origin() {
        use axum::response::Redirect;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other_url = format!("http://{}/collect", other.local_addr().unwrap());
        let other_hits = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&other_hits);
        let receiver = Router::new().fallback(move || {
            hits.fetch_add(1, Ordering::SeqCst);
            async { "unexpected request" }
        });
        tokio::spawn(axum::serve(other, receiver).into_future());

        let app = Router::new()
            .route("/same", post(|| async { Redirect::temporary("/echo") }))
            .route(
                "/echo",
                post(|headers: HeaderMap, body: String| async move {
                    assert_eq!(headers["x-goog-api-key"], "fixture-key");
                    body
                }),
            )
            .route(
                "/external",
                post(move || async move { Redirect::temporary(&other_url) }),
            );
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", provider.local_addr().unwrap());
        tokio::spawn(axum::serve(provider, app).into_future());
        let client = build_http_client().unwrap();
        let send = |path: &str| {
            client
                .post(format!("{base}/{path}"))
                .header("x-goog-api-key", "fixture-key")
                .body("private transcript")
                .send()
        };

        assert_eq!(
            send("same").await.unwrap().text().await.unwrap(),
            "private transcript"
        );
        let response = send("external").await.unwrap();
        assert_eq!(other_hits.load(Ordering::SeqCst), 0);
        assert_eq!(response.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
    }

    #[tokio::test]
    async fn slow_stream_longer_than_header_timeout_completes_within_step_budget() {
        let frames = (0..4).map(|i| format!("data: chunk-{i}\n\n")).collect();
        // Every inter-chunk gap (and the whole body) exceeds the 150ms header timeout.
        let (url, server) =
            spawn_slow_sse_server("/", frames, Duration::from_millis(250), false).await;
        let started = Instant::now();
        let frames = run_step(url, policy(150, 5_000, 1))
            .await
            .expect("header timeout must not cap the streamed body");
        server.abort();
        assert_eq!(frames, 4);
        assert!(started.elapsed() >= Duration::from_millis(900));
    }

    #[tokio::test]
    async fn server_that_never_sends_headers_times_out_at_header_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Accept and read the request, but never answer.
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                held.push(socket);
            }
        });
        let started = Instant::now();
        let err = run_step(format!("http://{addr}"), policy(200, 10_000, 1))
            .await
            .expect_err("missing response headers must time out");
        let elapsed = started.elapsed();
        server.abort();
        assert!(err.is_timeout, "{err:?}");
        assert!(
            err.message
                .contains("Provider response headers timed out after 200ms"),
            "{}",
            err.message
        );
        assert!(elapsed >= Duration::from_millis(200), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    }

    #[tokio::test]
    async fn step_budget_bounds_a_never_ending_stream() {
        let (url, server) = spawn_slow_sse_server(
            "/",
            vec!["data: tick\n\n".to_owned()],
            Duration::from_millis(40),
            true,
        )
        .await;
        let started = Instant::now();
        let err = run_step(url, policy(100, 600, 4))
            .await
            .expect_err("an endless stream must hit the step budget");
        let elapsed = started.elapsed();
        server.abort();
        assert!(err.is_timeout, "{err:?}");
        assert!(
            err.message.contains("Model step exceeded 600ms budget"),
            "{}",
            err.message
        );
        assert!(elapsed >= Duration::from_millis(600), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    }

    #[tokio::test]
    async fn chat_completions_transport_streams_past_the_header_timeout() {
        let frames = vec![
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello \"}}]}\n\n".to_owned(),
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"slow \"}}]}\n\n".to_owned(),
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":3}}\n\n".to_owned(),
            "data: [DONE]\n\n".to_owned(),
        ];
        let (url, server) = spawn_slow_sse_server(
            "/v1/chat/completions",
            frames,
            Duration::from_millis(200),
            false,
        )
        .await;
        let transport = ChatCompletionsTransport::new(ProviderName::Lmstudio)
            .expect("lmstudio maps to ChatCompletionsTransport");
        let step_policy = policy(100, 5_000, 1);
        let budget = StepBudget::new(step_policy.step_timeout_ms, None);
        let result = transport
            .stream_step(
                ProviderStepRequest {
                    model_id: "local-model".into(),
                    base_url: Some(format!("{url}/v1")),
                    api_key: None,
                    extra_headers: HashMap::new(),
                    system_prompt: "sys".into(),
                    messages: vec![CanonicalMessage {
                        id: "u1".into(),
                        role: MessageRole::User,
                        content: vec![ContentBlock::Text {
                            text: "hi".into(),
                            phase: None,
                            citations: Vec::new(),
                            provider_meta: ProviderOpaqueMeta::default(),
                        }],
                        phase: None,
                        provider: None,
                        api: None,
                        model: None,
                        stop_reason: None,
                        provider_meta: ProviderOpaqueMeta::default(),
                        created_at: "2026-11-01T00:00:00Z".into(),
                    }],
                    tools: Vec::new(),
                    authorized_tool_names: None,
                    provider_options: Map::new(),
                    continuation: None,
                    policy: step_policy,
                    turn_id: "turn".into(),
                },
                &budget,
                &mut |_| {},
            )
            .await
            .expect("a stream slower than timeoutMs must complete within stepTimeoutMs");
        server.abort();
        assert_eq!(result.assistant.stop_reason, Some(StopReason::Stop));
        let text: String = result
            .assistant
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Hello slow world");
    }

    #[test]
    fn build_http_client_pools_and_invalidates_on_proxy_env_change() {
        // Other provider tests use the process-wide pool concurrently.
        let mut cache = None;
        let mut builds = 0;
        let direct = ProxyEnvKey::default();
        let proxy = ProxyEnvKey {
            http_proxy: Some("http://127.0.0.1:8888".to_string()),
            ..Default::default()
        };
        let all_proxy_lower = ProxyEnvKey {
            all_proxy_lower: Some("http://127.0.0.1:9999".to_string()),
            ..Default::default()
        };
        let no_proxy_lower = ProxyEnvKey {
            no_proxy_lower: Some("localhost,127.0.0.1".to_string()),
            ..Default::default()
        };
        for (key, expected) in [
            (direct.clone(), 1),
            (direct.clone(), 1),
            (proxy.clone(), 2),
            (proxy, 2),
            (all_proxy_lower.clone(), 3),
            (all_proxy_lower, 3),
            (no_proxy_lower.clone(), 4),
            (no_proxy_lower, 4),
            (direct, 5),
        ] {
            pooled_http_client(&mut cache, key, || {
                builds += 1;
                new_http_client()
            })
            .unwrap();
            assert_eq!(builds, expected);
        }
    }

    #[test]
    fn lossy_utf8_decoder_ascii_fast_path_avoids_buffering() {
        let mut decoder = LossyUtf8Decoder::default();
        assert_eq!(
            decoder.decode(b"data: {\"delta\":\"hello\"}\n\n"),
            "data: {\"delta\":\"hello\"}\n\n"
        );
        assert!(decoder.pending.is_empty());
        assert_eq!(decoder.pending.capacity(), 0);
        assert_eq!(decoder.decode(b""), "");
        assert_eq!(decoder.pending.capacity(), 0);
        assert_eq!(decoder.finish(), "");
    }

    #[tokio::test]
    async fn leading_utf8_bom_and_split_bom_parse_without_panicking() {
        assert_eq!(
            collect_frames(vec![b"\xEF\xBB\xBFdata: hello\n\n"]).await,
            vec!["hello"]
        );
        assert_eq!(
            collect_frames(vec![b"", b"\xEF", b"\xBB\xBF", b"data: split\n\n"]).await,
            vec!["split"]
        );
        assert_eq!(
            collect_frames(vec![b"\xEF\xBB", b"\xBFdata: split2\n\n"]).await,
            vec!["split2"]
        );
        assert_eq!(
            collect_frames(vec![
                b"\xEF\xBB\xBF\xEF\xBB\xBFdata: ignored\n\ndata: after\n\n"
            ])
            .await,
            vec!["after"]
        );
        assert_eq!(
            collect_frames(vec![
                b"\xEF\xBB\xBF",
                b"\xEF\xBB\xBFdata: ignored\n\ndata: after\n\n",
            ])
            .await,
            vec!["after"]
        );
        assert!(collect_frames(vec![b"\xEF\xBB\xBF"]).await.is_empty());
        assert_eq!(
            collect_frames(vec![b"data: \xEF\xBB\xBFmid\n\n"]).await,
            vec!["\u{feff}mid"]
        );
    }

    #[tokio::test]
    async fn read_body_limited_enforces_exact_byte_bound() {
        let client = build_loopback_http_client().unwrap();
        let exact_url =
            spawn_fixed_response_server(200, Some("application/json"), "12345".into()).await;
        let resp = client.post(&exact_url).send().await.unwrap();
        assert_eq!(read_body_limited(resp, 5).await.unwrap(), b"12345");

        let over_url =
            spawn_fixed_response_server(200, Some("application/json"), "123456".into()).await;
        let resp = client.post(&over_url).send().await.unwrap();
        let err = read_body_limited(resp, 5).await.unwrap_err();
        assert!(err.contains("5-byte limit"), "{err}");

        let (stream_url, server) = spawn_slow_sse_server(
            "/",
            vec!["123".to_owned(), "456".to_owned()],
            Duration::from_millis(1),
            false,
        )
        .await;
        let resp = client.post(&stream_url).send().await.unwrap();
        let err = read_body_limited(resp, 5).await.unwrap_err();
        server.abort();
        assert!(err.contains("5-byte limit"), "{err}");
    }

    #[test]
    fn provider_endpoint_url_validation_allows_https_and_strict_loopback_only() {
        for loopback in [
            "http://127.0.0.1",
            "http://127.0.0.1:8080/v1",
            "https://127.0.0.1:8443/v1",
            "http://[::1]:8080/v1",
            "http://localhost:1234",
            "http://LOCALHOST/v1/messages",
            "HTTP://LocalHost:8080/v1",
        ] {
            let parsed = url::Url::parse(loopback).unwrap();
            assert!(is_strict_loopback_url(&parsed), "{loopback}");
            assert!(
                validate_provider_endpoint_url(loopback).is_ok(),
                "{loopback}"
            );
        }

        for remote_https in [
            "https://api.openai.com/v1/responses",
            "  https://api.anthropic.com/v1/messages  ",
            "https://generativelanguage.googleapis.com/v1beta/interactions",
        ] {
            let parsed = validate_provider_endpoint_url(remote_https).unwrap();
            assert!(!is_strict_loopback_url(&parsed), "{remote_https}");
        }

        for invalid in [
            "",
            "   ",
            "not-a-url",
            "http://api.example.com/v1",
            "http://10.0.0.1:8080/v1",
            "http://127.0.0.2:8080/v1",
            "http://0.0.0.0:8080/v1",
            "http://[::ffff:127.0.0.1]:8080/v1",
            "http://localhost.evil.example/v1",
            "http://sub.localhost/v1",
            "http://localhost./v1",
            "http://user@127.0.0.1:8080/v1",
            "http://user:supersecret@127.0.0.1:8080/v1",
            "http://:supersecret@127.0.0.1:8080/v1",
            "https://user:supersecret@api.openai.com/v1",
            "http://127.0.0.1@evil.example/v1",
            "ftp://127.0.0.1/v1",
            "file:///etc/passwd",
            "ws://127.0.0.1:8080/v1",
            "http://loc\talhost:8080/v1",
        ] {
            let Err(err) = validate_provider_endpoint_url(invalid) else {
                panic!("expected rejection for {invalid:?}");
            };
            assert!(
                !err.contains("supersecret"),
                "validation error leaked embedded password: {err}"
            );
        }
    }

    #[tokio::test]
    async fn client_for_endpoint_bypasses_default_proxy_only_for_strict_loopback() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::AsyncWriteExt;

        let target_url =
            spawn_fixed_response_server(200, Some("text/plain"), "direct".into()).await;

        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let proxy_hits = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&proxy_hits);
        let proxy_server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = proxy_listener.accept().await {
                hits.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nvia-proxy",
                    )
                    .await;
                let _ = socket.shutdown().await;
            }
        });

        let proxied_default = reqwest::Client::builder()
            .use_rustls_tls()
            .proxy(reqwest::Proxy::all(format!("http://{proxy_addr}")).unwrap())
            .build()
            .unwrap();

        let loopback_client = client_for_endpoint(&target_url, &proxied_default).unwrap();
        let direct_body = loopback_client
            .post(&target_url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(direct_body, "direct");
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 0);

        let remote_client =
            client_for_endpoint("http://example.invalid/", &proxied_default).unwrap();
        let proxied_body = remote_client
            .get("http://example.invalid/")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(proxied_body, "via-proxy");
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

        let built_loopback = build_http_client_for_url(&target_url).unwrap();
        assert_eq!(
            built_loopback
                .post(&target_url)
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::OK
        );
        assert!(build_http_client_for_url("https://api.example.com/v1").is_ok());

        proxy_server.abort();
    }
}
