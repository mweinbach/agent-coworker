//! Async, bounded in-memory favicon fetcher with deterministic initial-monogram fallbacks.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use rune::{Color, El, Image, ImageCache, SurfaceFit, el, text};
use rune_kit::Kit;

use crate::theme::ThemeTokens;

const MAX_CACHE_ENTRIES: usize = 256;
const MAX_FAVICON_BYTES: usize = 128 * 1024;
const MAX_CONCURRENT_FETCHES: usize = 6;
const FETCH_TIMEOUT_SECS: u64 = 4;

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

fn global_cache() -> &'static FaviconCache {
    static CACHE: OnceLock<FaviconCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<FaviconJob>();
        let _ = std::thread::Builder::new()
            .name("cowork-favicons".into())
            .spawn(move || run_worker(rx));
        FaviconCache {
            entries: Mutex::new(HashMap::new()),
            tx,
        }
    })
}

fn run_worker(rx: mpsc::Receiver<FaviconJob>) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::limited(4))
        .user_agent("CoworkDesktop/1.0")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_FETCHES));

    rt.block_on(async move {
        let mut in_flight: HashSet<String> = HashSet::new();
        while let Ok(first) = rx.recv() {
            let mut batch = vec![first];
            while batch.len() < 32
                && let Ok(next) = rx.try_recv()
            {
                batch.push(next);
            }
            for job in batch {
                if !in_flight.insert(job.domain.clone()) {
                    continue;
                }
                let client = client.clone();
                let sem = Arc::clone(&sem);
                tokio::spawn(async move {
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return;
                    };
                    let fetched = fetch_favicon_bytes(&client, &job.domain).await;
                    if let Some(cache) = global_cache_opt()
                        && let Ok(mut guard) = cache.entries.lock()
                    {
                        match fetched {
                            Some((bytes, mime)) => {
                                guard.insert(job.domain, FaviconEntry::Ready { bytes, mime });
                            }
                            None => {
                                guard.insert(job.domain, FaviconEntry::Failed);
                            }
                        }
                    }
                    FAVICON_GENERATION.fetch_add(1, Ordering::Release);
                    (job.waker)();
                });
            }
            // Keep the local dedup set bounded on long sessions.
            if in_flight.len() > MAX_CACHE_ENTRIES {
                in_flight.clear();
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
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if let Some(len) = resp.content_length()
        && len as usize > MAX_FAVICON_BYTES
    {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_FAVICON_BYTES {
        return None;
    }
    let mime = sniff_favicon_mime(&bytes, &content_type)?;
    Some((Arc::<[u8]>::from(bytes.as_ref()), mime))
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

/// Validates and normalizes a domain name suitable for favicon lookup.
/// Rejects redirect hosts, localhost, IP-like strings, and non-DNS characters.
pub fn normalize_favicon_domain(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = if trimmed.contains("://") {
        url::Url::parse(trimmed).ok()?.host_str()?.to_string()
    } else {
        trimmed
            .split('/')
            .next()
            .unwrap_or(trimmed)
            .split(':')
            .next()
            .unwrap_or(trimmed)
            .to_string()
    };
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    let stripped = lower.strip_prefix("www.").unwrap_or(&lower);
    if stripped.is_empty()
        || stripped.len() > 253
        || !stripped.contains('.')
        || stripped == "localhost"
        || stripped == "vertexaisearch.cloud.google.com"
        || stripped.ends_with(".local")
        || stripped.ends_with(".invalid")
        || !stripped
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        || stripped.split('.').any(|lbl| lbl.is_empty())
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
                    if guard.len() >= MAX_CACHE_ENTRIES {
                        guard.clear();
                    }
                    guard.insert(norm.clone(), FaviconEntry::Pending);
                    let _ = cache.tx.send(FaviconJob {
                        domain: norm,
                        waker: Arc::clone(wake),
                    });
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
