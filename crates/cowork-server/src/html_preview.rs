//! Offscreen HTML preview & responsive height measurement using an isolated macOS `WKWebView`
//! subprocess (`cowork-server __html-preview`).
//!
//! Running WebKit in a short-lived self-exec child process before Tokio starts matches the
//! `__sandbox-exec` convention, keeps `cowork-server`'s main thread free of `NSApplication`, and
//! isolates WebContent helper crashes or hangs from the live workspace server.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use cowork_tools::{
    HtmlPreviewBridge, HtmlPreviewConsoleMessage, HtmlPreviewRequest, HtmlPreviewResponse,
};
use data_encoding::BASE64;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

const MAX_CONCURRENT_PREVIEWS: usize = 2;
const PREVIEW_TIMEOUT_MS: u64 = 8_000;
const PDF_TIMEOUT_MS: u64 = 15_000;
const MEASURE_TIMEOUT_MS: u64 = 6_000;
const PROCESS_GRACE_MS: u64 = 3_000;
#[cfg(cowork_has_wkwebview)]
const MAX_STDIN_BYTES: usize = 32 * 1024 * 1024;
const MAX_STDOUT_BYTES: usize = 32 * 1024 * 1024;
const SAFE_HELPER_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "XPC_FLAGS",
    "XPC_SERVICE_NAME",
    "TERM",
    "__CF_USER_TEXT_ENCODING",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "SystemRoot",
    "WINDIR",
    "LOCALAPPDATA",
    "APPDATA",
    "USERPROFILE",
    "COMSPEC",
    "PATHEXT",
];

fn is_safe_helper_env_key(key: &str) -> bool {
    if cfg!(windows) {
        SAFE_HELPER_ENV_KEYS
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
    } else {
        SAFE_HELPER_ENV_KEYS.contains(&key)
    }
}

fn filter_helper_env<I>(vars: I) -> Vec<(String, String)>
where
    I: IntoIterator<Item = (String, String)>,
{
    vars.into_iter()
        .filter(|(k, _)| is_safe_helper_env_key(k))
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HelperRequest<'a> {
    html: &'a str,
    width: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    appearance: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    click_selector: Option<&'a str>,
    capture_screenshot: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    render_pdf: bool,
    measure_widths: &'a [u32],
    timeout_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HelperResponse {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    content_height: u32,
    #[serde(default)]
    captured_height: u32,
    #[serde(default)]
    console_messages: Vec<HtmlPreviewConsoleMessage>,
    #[serde(default)]
    missing_images: Vec<String>,
    #[serde(default)]
    screenshot_base64: String,
    #[serde(default)]
    screenshot_width: u32,
    #[serde(default)]
    screenshot_height: u32,
    #[serde(default)]
    heights: Vec<[u32; 2]>,
    #[serde(default)]
    clicked: Option<bool>,
    #[serde(default)]
    pdf_base64: String,
}

/// Entry point for `cowork-server __html-preview`. Must be called on the main thread before any
/// Tokio runtime starts so AppKit/WebKit run on thread 0.
pub fn run_html_preview_cli() -> i32 {
    #[cfg(cowork_has_wkwebview)]
    {
        use std::ffi::{CStr, CString};
        use std::io::{self, Read, Write};
        use std::os::raw::c_char;

        unsafe extern "C" {
            fn cowork_html_preview_run(request_json_utf8: *const c_char) -> *mut c_char;
            fn cowork_html_preview_free(ptr: *mut c_char);
        }

        let mut buf = Vec::new();
        if let Err(err) = io::stdin()
            .take((MAX_STDIN_BYTES as u64) + 1)
            .read_to_end(&mut buf)
        {
            let _ = writeln!(io::stderr(), "failed to read preview stdin: {err}");
            return 1;
        }
        if buf.len() > MAX_STDIN_BYTES {
            let _ = writeln!(
                io::stdout(),
                r#"{{"error":"Preview request exceeds limit"}}"#
            );
            return 0;
        }
        let Ok(c_req) = CString::new(buf) else {
            let _ = writeln!(
                io::stdout(),
                r#"{{"error":"Preview request contains NUL"}}"#
            );
            return 0;
        };
        // SAFETY: `c_req` is a valid NUL-terminated UTF-8/C string and we are on the main thread.
        let raw_out = unsafe { cowork_html_preview_run(c_req.as_ptr()) };
        if raw_out.is_null() {
            let _ = writeln!(io::stdout(), r#"{{"error":"Out of memory in preview"}}"#);
            return 0;
        }
        // SAFETY: `raw_out` is a heap-allocated NUL-terminated string returned by
        // `cowork_html_preview_run` and freed immediately via `cowork_html_preview_free`.
        let out_bytes = unsafe { CStr::from_ptr(raw_out).to_bytes().to_vec() };
        unsafe { cowork_html_preview_free(raw_out) };
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(&out_bytes);
        let _ = stdout.write_all(b"\n");
        let _ = stdout.flush();
        0
    }
    #[cfg(not(cowork_has_wkwebview))]
    {
        use std::io::{self, Write};
        let _ = writeln!(io::stdout(), r#"{{"error":"unsupported_platform"}}"#);
        0
    }
}

fn global_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_PREVIEWS)))
}

fn resolve_helper_exe() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("COWORK_SERVER_BIN") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let stem = exe.file_stem()?.to_str()?;
    // Avoid accidentally re-executing a `cargo test` harness binary.
    if stem == "cowork-server" {
        Some(exe)
    } else {
        None
    }
}

async fn kill_oversized_helper(child: &mut tokio::process::Child) -> String {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
    "HTML preview response exceeded maximum size".to_owned()
}

async fn run_helper_io(
    child: tokio::process::Child,
    payload: Vec<u8>,
    deadline: Duration,
) -> Result<Vec<u8>, String> {
    run_helper_io_with_limit(child, payload, deadline, MAX_STDOUT_BYTES).await
}

async fn run_helper_io_with_limit(
    mut child: tokio::process::Child,
    payload: Vec<u8>,
    deadline: Duration,
    max_stdout_bytes: usize,
) -> Result<Vec<u8>, String> {
    let stdin = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "missing preview helper stdout".to_owned())?;
    let io_fut = async move {
        let write_fut = async move {
            if let Some(mut stdin) = stdin {
                stdin
                    .write_all(&payload)
                    .await
                    .map_err(|e| format!("failed to write preview request: {e}"))?;
                let _ = stdin.shutdown().await;
                drop(stdin);
            }
            Ok::<(), String>(())
        };
        let read_fut = async move {
            let mut out = Vec::new();
            stdout
                .take((max_stdout_bytes as u64).saturating_add(1))
                .read_to_end(&mut out)
                .await
                .map_err(|e| format!("failed to read preview output: {e}"))?;
            Ok::<Vec<u8>, String>(out)
        };
        tokio::pin!(write_fut);
        tokio::pin!(read_fut);
        let (write_res, read_res) = tokio::select! {
            read_res = &mut read_fut => {
                if let Ok(ref out) = read_res
                    && out.len() > max_stdout_bytes
                {
                    return Err(kill_oversized_helper(&mut child).await);
                }
                (write_fut.await, read_res)
            }
            write_res = &mut write_fut => {
                let read_res = read_fut.await;
                (write_res, read_res)
            }
        };
        if let Ok(ref out) = read_res
            && out.len() > max_stdout_bytes
        {
            return Err(kill_oversized_helper(&mut child).await);
        }
        let _ = child.wait().await;
        write_res?;
        read_res
    };
    tokio::time::timeout(deadline, io_fut)
        .await
        .map_err(|_| "Timed out waiting for HTML preview helper".to_owned())?
}

/// [`HtmlPreviewBridge`] implementation backed by `cowork-server __html-preview`.
#[derive(Debug, Default)]
pub struct ServerHtmlPreviewBridge;

impl ServerHtmlPreviewBridge {
    pub fn new() -> Self {
        Self
    }

    async fn invoke(&self, req: &HelperRequest<'_>) -> Result<HelperResponse, String> {
        if !cfg!(cowork_has_wkwebview) {
            return Err("unsupported_platform".to_owned());
        }
        let Some(exe) = resolve_helper_exe() else {
            return Err("unsupported_platform".to_owned());
        };
        let _permit = global_semaphore()
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "preview semaphore closed".to_owned())?;

        let payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        let child = Command::new(exe)
            .arg("__html-preview")
            .env_clear()
            .envs(filter_helper_env(std::env::vars()))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("failed to spawn preview helper: {e}"))?;

        let deadline = Duration::from_millis(req.timeout_ms.saturating_add(PROCESS_GRACE_MS));
        let raw = run_helper_io(child, payload, deadline).await?;
        if raw.len() > MAX_STDOUT_BYTES {
            return Err("HTML preview response exceeded maximum size".to_owned());
        }
        let parsed: HelperResponse = serde_json::from_slice(&raw)
            .map_err(|e| format!("Invalid preview helper response: {e}"))?;
        if let Some(err) = parsed.error {
            return Err(err);
        }
        Ok(parsed)
    }
}

#[async_trait]
impl HtmlPreviewBridge for ServerHtmlPreviewBridge {
    async fn preview(&self, req: HtmlPreviewRequest) -> Result<HtmlPreviewResponse, String> {
        let helper_req = HelperRequest {
            html: &req.html,
            width: req.width,
            appearance: req.appearance.as_deref(),
            click_selector: req.click_selector.as_deref(),
            capture_screenshot: true,
            render_pdf: false,
            measure_widths: &req.measure_widths,
            timeout_ms: PREVIEW_TIMEOUT_MS,
        };
        let resp = self.invoke(&helper_req).await?;
        let screenshot_png = if resp.screenshot_base64.is_empty() {
            Vec::new()
        } else {
            BASE64
                .decode(resp.screenshot_base64.as_bytes())
                .map_err(|e| format!("Invalid preview screenshot encoding: {e}"))?
        };
        Ok(HtmlPreviewResponse {
            width: resp.width.max(1),
            content_height: resp.content_height.max(1),
            captured_height: resp.captured_height,
            console_messages: resp.console_messages,
            missing_images: resp.missing_images,
            screenshot_png,
            screenshot_width: resp.screenshot_width,
            screenshot_height: resp.screenshot_height,
            heights: resp.heights,
            clicked: resp.clicked,
        })
    }

    async fn measure_heights(&self, html: String, widths: Vec<u32>) -> Vec<[u32; 2]> {
        if widths.is_empty() {
            return Vec::new();
        }
        let helper_req = HelperRequest {
            html: &html,
            width: cowork_protocol::html_render::HTML_RENDER_COLUMN_WIDTH,
            appearance: None,
            click_selector: None,
            capture_screenshot: false,
            render_pdf: false,
            measure_widths: &widths,
            timeout_ms: MEASURE_TIMEOUT_MS,
        };
        match self.invoke(&helper_req).await {
            Ok(resp) => resp.heights,
            Err(_) => Vec::new(),
        }
    }

    async fn render_pdf(&self, req: HtmlPreviewRequest) -> Result<Vec<u8>, String> {
        let helper_req = HelperRequest {
            html: &req.html,
            width: req.width,
            appearance: req.appearance.as_deref(),
            click_selector: req.click_selector.as_deref(),
            capture_screenshot: false,
            render_pdf: true,
            measure_widths: &[],
            timeout_ms: PDF_TIMEOUT_MS,
        };
        let resp = self.invoke(&helper_req).await?;
        if resp.pdf_base64.is_empty() {
            return Err("PDF export returned no data".to_owned());
        }
        let pdf_bytes = BASE64
            .decode(resp.pdf_base64.as_bytes())
            .map_err(|e| format!("Invalid PDF encoding: {e}"))?;
        if !pdf_bytes.starts_with(b"%PDF-") {
            return Err("PDF export did not produce a valid PDF header".to_owned());
        }
        Ok(pdf_bytes)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_helper_io_times_out_when_stdin_blocks() {
        let child = Command::new("sh")
            .args(["-c", "exec sleep 10"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn sh");
        // Exceeds the OS pipe buffer so stdin.write_all would block without a timeout.
        let payload = vec![b'x'; 2 * 1024 * 1024];
        let err = run_helper_io(child, payload, Duration::from_millis(250))
            .await
            .unwrap_err();
        assert_eq!(err, "Timed out waiting for HTML preview helper");
    }

    #[tokio::test]
    async fn run_helper_io_delivers_eof_and_reads_large_echo() {
        let child = Command::new("sh")
            .args(["-c", "exec cat"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn sh");
        let payload = vec![b'a'; 512 * 1024];
        let out = run_helper_io(child, payload.clone(), Duration::from_secs(5))
            .await
            .expect("cat should finish after stdin EOF");
        assert_eq!(out, payload);
    }

    #[tokio::test]
    async fn run_helper_io_kills_child_when_stdout_exceeds_limit() {
        let child = Command::new("sh")
            .args([
                "-c",
                "trap '' PIPE; dd if=/dev/zero bs=1024 count=512 2>/dev/null; exec sleep 10",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn sh");
        let started = std::time::Instant::now();
        let err = run_helper_io_with_limit(child, Vec::new(), Duration::from_secs(5), 64 * 1024)
            .await
            .unwrap_err();
        assert_eq!(err, "HTML preview response exceeded maximum size");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "oversized helper should be killed promptly instead of waiting for deadline: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn filter_helper_env_forwards_only_safe_allowlist() {
        let input = [
            ("PATH", "/usr/bin:/bin"),
            ("HOME", "/Users/test"),
            ("TMPDIR", "/tmp"),
            ("LANG", "en_US.UTF-8"),
            ("LC_ALL", "en_US.UTF-8"),
            ("LC_CTYPE", "UTF-8"),
            ("XPC_FLAGS", "0x0"),
            ("__CF_USER_TEXT_ENCODING", "0x1F5:0:0"),
            ("COWORK_BROWSER_ACCESS_TOKEN", "secret-token"),
            ("COWORK_DESKTOP_PARENT_MANAGED", "1"),
            ("OPENAI_API_KEY", "sk-secret"),
            ("ANTHROPIC_API_KEY", "sk-ant-secret"),
            ("CUSTOM_UNLISTED_VAR", "nope"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()));

        let filtered = filter_helper_env(input);
        let keys: Vec<&str> = filtered.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "PATH",
                "HOME",
                "TMPDIR",
                "LANG",
                "LC_ALL",
                "LC_CTYPE",
                "XPC_FLAGS",
                "__CF_USER_TEXT_ENCODING",
            ]
        );
    }
}
