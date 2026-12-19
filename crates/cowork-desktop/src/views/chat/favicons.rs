//! Async, bounded in-memory favicon fetcher with deterministic initial-monogram fallbacks.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rune::{Color, El, Image, ImageCache, SurfaceFit, el, text};
use rune_kit::Kit;
use tokio::sync::mpsc;

use crate::theme::ThemeTokens;

const MAX_CACHE_ENTRIES: usize = 256;
const MAX_FAVICON_BYTES: usize = 128 * 1024;
const MAX_CONCURRENT_FETCHES: usize = 6;
const FETCH_TIMEOUT_SECS: u64 = 4;
const MAX_FAVICON_REDIRECTS: usize = 4;

static FAVICON_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Monotonic counter bumped when any favicon fetch finishes (succeeded or failed).
pub(crate) fn favicon_generation() -> u64 {
    FAVICON_GENERATION.load(Ordering::Acquire)
}

#[derive(Clone)]
enum FaviconEntry {
    Pending,
    Ready {
        bytes: Arc<[u8]>,
        mime: &'static str,
    },
    Failed,
}

struct FaviconJob {
    domain: String,
    waker: Arc<dyn Fn() + Send + Sync>,
}

struct FaviconCache {
    entries: Mutex<HashMap<String, FaviconEntry>>,
    tx: mpsc::Sender<FaviconJob>,
}

struct InFlightGuard {
    set: Arc<Mutex<HashSet<String>>>,
    domain: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.domain);
    }
}

fn insert_cache_entry(
    entries: &mut HashMap<String, FaviconEntry>,
    domain: String,
    entry: FaviconEntry,
) {
    if !entries.contains_key(&domain) && entries.len() >= MAX_CACHE_ENTRIES {
        entries.clear();
    }
    entries.insert(domain, entry);
}

fn global_cache() -> &'static FaviconCache {
    static CACHE: OnceLock<FaviconCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<FaviconJob>(MAX_CACHE_ENTRIES);
        let _ = std::thread::Builder::new()
            .name("cowork-favicons".into())
            .spawn(move || run_worker(rx));
        FaviconCache {
            entries: Mutex::new(HashMap::new()),
            tx,
        }
    })
}

fn run_worker(mut rx: mpsc::Receiver<FaviconJob>) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if should_follow_redirect(attempt.previous().len(), attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .user_agent("CoworkDesktop/1.0")
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            tracing::warn!("Failed to build favicon HTTP client: {err}");
            return;
        }
    };
    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_FETCHES));

    rt.block_on(async move {
        let in_flight: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
        while let Some(first) = rx.recv().await {
            let mut batch = vec![first];
            while batch.len() < 32
                && let Ok(next) = rx.try_recv()
            {
                batch.push(next);
            }
            for job in batch {
                enum Admit {
                    Added,
                    Duplicate,
                    Full,
                }
                let admit = {
                    let mut set = in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    if set.contains(&job.domain) {
                        Admit::Duplicate
                    } else if set.len() >= MAX_CACHE_ENTRIES {
                        Admit::Full
                    } else {
                        set.insert(job.domain.clone());
                        Admit::Added
                    }
                };
                match admit {
                    Admit::Duplicate => continue,
                    Admit::Full => {
                        if let Some(cache) = global_cache_opt()
                            && let Ok(mut guard) = cache.entries.lock()
                            && matches!(guard.get(&job.domain), Some(FaviconEntry::Pending))
                        {
                            guard.remove(&job.domain);
                        }
                        continue;
                    }
                    Admit::Added => {}
                }
                let in_flight_guard = InFlightGuard {
                    set: Arc::clone(&in_flight),
                    domain: job.domain.clone(),
                };
                let client = client.clone();
                let sem = Arc::clone(&sem);
                tokio::spawn(async move {
                    let _guard = in_flight_guard;
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return;
                    };
                    let fetched = fetch_favicon_bytes(&client, &job.domain).await;
                    if let Some(cache) = global_cache_opt()
                        && let Ok(mut guard) = cache.entries.lock()
                    {
                        let entry = match fetched {
                            Some((bytes, mime)) => FaviconEntry::Ready { bytes, mime },
                            None => FaviconEntry::Failed,
                        };
                        insert_cache_entry(&mut guard, job.domain, entry);
                    }
                    FAVICON_GENERATION.fetch_add(1, Ordering::Release);
                    (job.waker)();
                });
            }
        }
    });
}

fn global_cache_opt() -> Option<&'static FaviconCache> {
    Some(global_cache())
}

async fn fetch_favicon_bytes(
    client: &reqwest::Client,
    domain: &str,
) -> Option<(Arc<[u8]>, &'static str)> {
    let url = format!("https://www.google.com/s2/favicons?domain={domain}&sz=64");
    let mut resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let content_len = resp.content_length();
    if let Some(len) = content_len
        && len > MAX_FAVICON_BYTES as u64
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(
        content_len
            .and_then(|len| usize::try_from(len).ok())
            .map_or(0, |len| len.min(MAX_FAVICON_BYTES)),
    );
    while let Some(chunk) = resp.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > MAX_FAVICON_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return None;
    }
    let mime = sniff_favicon_mime(&bytes, &content_type)?;
    Some((Arc::<[u8]>::from(bytes), mime))
}

fn sniff_favicon_mime(bytes: &[u8], content_type: &str) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF8") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return Some("image/x-icon");
    }
    if content_type.starts_with("image/png") {
        Some("image/png")
    } else if content_type.starts_with("image/jpeg") {
        Some("image/jpeg")
    } else if content_type.starts_with("image/webp") {
        Some("image/webp")
    } else {
        None
    }
}

fn is_ip_or_internal_host(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    let unbracketed = lower
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(&lower);
    if unbracketed.is_empty()
        || lower.starts_with('[')
        || lower.ends_with(']')
        || unbracketed.parse::<std::net::IpAddr>().is_ok()
    {
        return true;
    }
    if unbracketed == "localhost"
        || unbracketed.ends_with(".localhost")
        || unbracketed.ends_with(".local")
        || unbracketed.ends_with(".localdomain")
        || unbracketed.ends_with(".internal")
        || unbracketed.ends_with(".home.arpa")
        || unbracketed.ends_with(".lan")
        || unbracketed.ends_with(".intranet")
        || unbracketed.ends_with(".invalid")
    {
        return true;
    }
    unbracketed.split('.').all(|label| {
        !label.is_empty()
            && (label.bytes().all(|b| b.is_ascii_digit())
                || label.strip_prefix("0x").is_some_and(|hex| {
                    !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
                }))
    })
}

fn is_allowed_redirect_url(url: &url::Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if matches!(
        url.host(),
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) | None
    ) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    !lower.is_empty()
        && lower.len() <= 253
        && lower.contains('.')
        && !is_ip_or_internal_host(&lower)
        && lower
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        && !lower.split('.').any(str::is_empty)
}

fn should_follow_redirect(previous_len: usize, next: &url::Url) -> bool {
    previous_len <= MAX_FAVICON_REDIRECTS && is_allowed_redirect_url(next)
}

/// Validates and normalizes a domain name suitable for favicon lookup.
/// Rejects redirect hosts, localhost, IP-like strings, and non-DNS characters.
pub fn normalize_favicon_domain(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed).ok()?;
        if matches!(
            parsed.host(),
            Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) | None
        ) {
            return None;
        }
        parsed.host_str()?.to_string()
    } else {
        let authority = trimmed.split('/').next().unwrap_or(trimmed);
        if authority.starts_with('[') || authority.contains('@') {
            return None;
        }
        authority.split(':').next().unwrap_or(authority).to_string()
    };
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    let stripped = lower.strip_prefix("www.").unwrap_or(&lower);
    if stripped.is_empty()
        || stripped.len() > 253
        || !stripped.contains('.')
        || is_ip_or_internal_host(&lower)
        || is_ip_or_internal_host(stripped)
        || stripped == "vertexaisearch.cloud.google.com"
        || !stripped
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        || stripped.split('.').any(str::is_empty)
    {
        return None;
    }
    Some(stripped.to_string())
}

/// Returns a decoded favicon if cached; when `fetch` is true and `waker` is present,
/// enqueues a background download for uncached domains.
pub fn get_favicon(
    domain: &str,
    image_cache: Option<&ImageCache>,
    waker: Option<&Arc<dyn Fn() + Send + Sync>>,
    fetch: bool,
) -> Option<Image> {
    let norm = normalize_favicon_domain(domain)?;
    let cache = global_cache();
    let entry = {
        let mut guard = cache.entries.lock().ok()?;
        match guard.get(&norm) {
            Some(existing) => Some(existing.clone()),
            None if fetch => {
                if let Some(wake) = waker {
                    match cache.tx.try_send(FaviconJob {
                        domain: norm.clone(),
                        waker: Arc::clone(wake),
                    }) {
                        Ok(()) => {
                            insert_cache_entry(&mut guard, norm, FaviconEntry::Pending);
                        }
                        Err(
                            mpsc::error::TrySendError::Full(_)
                            | mpsc::error::TrySendError::Closed(_),
                        ) => {}
                    }
                }
                None
            }
            None => None,
        }
    };

    if let Some(FaviconEntry::Ready { bytes, mime }) = entry {
        let img_cache = image_cache.unwrap_or_else(|| super::attachments::shared_image_cache());
        let img = img_cache.load_mime(bytes, mime, 20.0, 2.0);
        if img.size().is_some() {
            return Some(img);
        }
    }
    None
}

/// Deterministic calm palette for monogram fallback tiles (matches light & dark themes).
fn monogram_colors(domain: &str, dark: bool) -> (Color, Color) {
    let mut h = DefaultHasher::new();
    domain.hash(&mut h);
    let idx = (h.finish() as usize) % 6;
    if dark {
        match idx {
            0 => (
                Color::srgba_u8(59, 87, 122, 140),
                Color::srgb_u8(191, 222, 255),
            ),
            1 => (
                Color::srgba_u8(56, 102, 84, 140),
                Color::srgb_u8(184, 237, 212),
            ),
            2 => (
                Color::srgba_u8(115, 76, 56, 140),
                Color::srgb_u8(250, 207, 176),
            ),
            3 => (
                Color::srgba_u8(92, 71, 117, 140),
                Color::srgb_u8(219, 199, 250),
            ),
            4 => (
                Color::srgba_u8(110, 92, 51, 140),
                Color::srgb_u8(245, 224, 168),
            ),
            _ => (
                Color::srgba_u8(112, 64, 79, 140),
                Color::srgb_u8(250, 194, 209),
            ),
        }
    } else {
        match idx {
            0 => (Color::srgb_u8(232, 242, 252), Color::srgb_u8(46, 99, 171)),
            1 => (Color::srgb_u8(230, 245, 237), Color::srgb_u8(41, 117, 82)),
            2 => (Color::srgb_u8(250, 237, 227), Color::srgb_u8(168, 82, 41)),
            3 => (Color::srgb_u8(240, 235, 250), Color::srgb_u8(102, 69, 163)),
            4 => (Color::srgb_u8(250, 245, 224), Color::srgb_u8(143, 107, 26)),
            _ => (Color::srgb_u8(250, 232, 237), Color::srgb_u8(158, 56, 87)),
        }
    }
}

fn monogram_letter(domain: &str) -> String {
    let clean = domain.trim().strip_prefix("www.").unwrap_or(domain.trim());
    clean
        .chars()
        .find(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| "·".to_string())
}

/// Renders a crisp rounded favicon image when available, or a deterministic monogram fallback.
pub fn favicon_tile(k: &Kit, t: &ThemeTokens, domain: &str, size: f32, image: Option<Image>) -> El {
    let radius = (size * 0.28).max(4.0);
    if let Some(img) = image.filter(|i| i.size().is_some()) {
        return el()
            .size(size, size)
            .shrink()
            .radius(radius)
            .clip_rounded(radius)
            .fill(if t.dark {
                Color::srgba_u8(255, 255, 255, 235)
            } else {
                t.card_bg
            })
            .pixels_fit(img.pixels(), SurfaceFit::Fit);
    }
    let (bg, fg) = monogram_colors(domain, t.dark);
    let letter = monogram_letter(domain);
    el().size(size, size)
        .shrink()
        .radius(radius)
        .fill(bg)
        .center()
        .child(text(letter).font(k.ty.small_medium).color(fg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_favicon_domain_strips_www_and_rejects_redirect_hosts() {
        assert_eq!(
            normalize_favicon_domain("https://www.The-Decoder.com/article"),
            Some("the-decoder.com".to_string())
        );
        assert_eq!(
            normalize_favicon_domain("felloai.com"),
            Some("felloai.com".to_string())
        );
        assert_eq!(
            normalize_favicon_domain("vertexaisearch.cloud.google.com"),
            None
        );
        assert_eq!(normalize_favicon_domain("localhost"), None);
        assert_eq!(normalize_favicon_domain("example.invalid"), None);
    }

    #[test]
    fn normalize_favicon_domain_rejects_ip_literals_and_internal_hosts() {
        for rejected in [
            "127.0.0.1",
            "192.168.1.1",
            "10.0.0.1:8080",
            "127.0.0.1.",
            "www.127.0.0.1",
            "https://127.0.0.1/favicon.ico",
            "::1",
            "[::1]",
            "[::1]:8443",
            "https://[::1]/favicon.ico",
            "2001:db8::1",
            "0177.0.0.1",
            "127.1",
            "0x7f.0.0.1",
            "https://0177.0.0.1/",
            "sub.localhost",
            "printer.local",
            "metadata.google.internal",
            "user@example.com",
        ] {
            assert_eq!(
                normalize_favicon_domain(rejected),
                None,
                "expected rejection for {rejected}"
            );
        }
        assert_eq!(
            normalize_favicon_domain("3com.com"),
            Some("3com.com".into())
        );
    }

    #[test]
    fn redirect_policy_allows_only_https_public_hosts_within_hop_limit() {
        let ok =
            url::Url::parse("https://t3.gstatic.com/faviconV2?url=https://example.com").unwrap();
        assert!(should_follow_redirect(1, &ok));
        assert!(should_follow_redirect(MAX_FAVICON_REDIRECTS, &ok));
        assert!(!should_follow_redirect(MAX_FAVICON_REDIRECTS + 1, &ok));

        for blocked in [
            "http://t3.gstatic.com/faviconV2",
            "https://127.0.0.1/favicon.ico",
            "https://[::1]/favicon.ico",
            "https://169.254.169.254/latest/meta-data/",
            "https://localhost/favicon.ico",
            "https://api.localhost/favicon.ico",
            "https://metadata.google.internal/x",
            "https://service.local/x",
            "https://intranet/x",
            "https://user:pass@t3.gstatic.com/x",
        ] {
            let parsed = url::Url::parse(blocked).unwrap();
            assert!(
                !should_follow_redirect(1, &parsed),
                "expected redirect blocked for {blocked}"
            );
        }
    }

    #[test]
    fn in_flight_guard_removes_domain_on_drop_and_panic() {
        let set = Arc::new(Mutex::new(HashSet::new()));
        set.lock().unwrap().insert("a.com".to_string());
        {
            let _guard = InFlightGuard {
                set: Arc::clone(&set),
                domain: "a.com".to_string(),
            };
            assert!(set.lock().unwrap().contains("a.com"));
        }
        assert!(!set.lock().unwrap().contains("a.com"));

        set.lock().unwrap().insert("b.com".to_string());
        let set_panic = Arc::clone(&set);
        let res = std::panic::catch_unwind(move || {
            let _guard = InFlightGuard {
                set: set_panic,
                domain: "b.com".to_string(),
            };
            panic!("boom");
        });
        assert!(res.is_err());
        assert!(!set.lock().unwrap().contains("b.com"));
    }

    #[test]
    fn insert_cache_entry_enforces_max_entries() {
        let mut entries = HashMap::new();
        for i in 0..MAX_CACHE_ENTRIES {
            insert_cache_entry(&mut entries, format!("d{i}.example"), FaviconEntry::Failed);
        }
        assert_eq!(entries.len(), MAX_CACHE_ENTRIES);
        // Updating an existing entry does not clear the cache.
        insert_cache_entry(
            &mut entries,
            "d0.example".to_string(),
            FaviconEntry::Pending,
        );
        assert_eq!(entries.len(), MAX_CACHE_ENTRIES);
        // Inserting a brand-new entry past capacity evicts so len stays bounded.
        insert_cache_entry(
            &mut entries,
            "extra.example".to_string(),
            FaviconEntry::Failed,
        );
        assert!(entries.len() <= MAX_CACHE_ENTRIES);
        assert!(entries.contains_key("extra.example"));
    }

    #[test]
    fn sniff_favicon_mime_detects_common_formats() {
        assert_eq!(
            sniff_favicon_mime(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A], ""),
            Some("image/png")
        );
        assert_eq!(
            sniff_favicon_mime(&[0x00, 0x00, 0x01, 0x00, 0x01], ""),
            Some("image/x-icon")
        );
        assert_eq!(sniff_favicon_mime(b"not an image", "text/html"), None);
    }
}
