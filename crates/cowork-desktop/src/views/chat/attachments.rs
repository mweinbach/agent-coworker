//! Shared attachment cards for composer drafts and sent user message bubbles.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use cowork_protocol::TurnAttachmentInputPart;
use rune::{El, Image, ImageCache, SurfaceFit, col, el, icon, row, text};
use rune_kit::Kit;

use crate::theme::{ThemeTokens, layout};
use crate::views::base::Tone;

use super::icons;
use super::model::{AttachmentCategory, AttachmentDisplayInfo, attachment_display_info_meta};

const MAX_BASE64_CACHE_ENTRIES: usize = 64;
const MAX_BASE64_CACHE_BYTES: usize = 64 * 1024 * 1024;
const MAX_DATA_URL_DECODED_BYTES: usize = 16 * 1024 * 1024;
const MAX_BASE64_COMPACT_BYTES: usize = MAX_DATA_URL_DECODED_BYTES.div_ceil(3) * 4;
/// Allows line-wrapping whitespace overhead while rejecting oversized payloads before scanning.
const MAX_BASE64_RAW_BYTES: usize = MAX_BASE64_COMPACT_BYTES + MAX_BASE64_COMPACT_BYTES / 16;
const MAX_DATA_URL_PERCENT_BYTES: usize = MAX_DATA_URL_DECODED_BYTES * 3;
/// Side of the thumbnail / file-type tile at the start of an attachment chip.
const ATTACHMENT_THUMB: f32 = 32.0;

static IMAGE_DECODE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Monotonic generation bumped whenever an async `ImageCache` decode completes and wakes the UI.
pub(crate) fn image_decode_generation() -> u64 {
    IMAGE_DECODE_GENERATION.load(Ordering::Acquire)
}

pub(crate) fn shared_image_cache() -> &'static ImageCache {
    static CACHE: OnceLock<ImageCache> = OnceLock::new();
    CACHE.get_or_init(|| ImageCache::new(Arc::new(|| {})))
}

thread_local! {
    static WAKER_IMAGE_CACHE: RefCell<Option<(usize, Arc<ImageCache>)>> = const { RefCell::new(None) };
    static BASE64_DECODE_CACHE: RefCell<Base64DecodeCache> = RefCell::new(Base64DecodeCache::default());
}

type Base64CacheKey = (u64, usize, u64);
type Base64CacheEntry = (u64, Arc<[u8]>);

struct Base64DecodeCache {
    tick: u64,
    total_bytes: usize,
    max_bytes: usize,
    entries: HashMap<Base64CacheKey, Base64CacheEntry>,
}

impl Default for Base64DecodeCache {
    fn default() -> Self {
        Self::with_max_bytes(MAX_BASE64_CACHE_BYTES)
    }
}

impl Base64DecodeCache {
    fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            tick: 0,
            total_bytes: 0,
            max_bytes,
            entries: HashMap::new(),
        }
    }

    fn get_or_decode(&mut self, raw_b64: &str) -> Option<Arc<[u8]>> {
        let trimmed = raw_b64.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_BASE64_RAW_BYTES {
            return None;
        }
        let key = base64_cache_key(trimmed);
        self.tick = self.tick.wrapping_add(1);
        let now_tick = self.tick;
        if let Some((entry_tick, bytes)) = self.entries.get_mut(&key) {
            *entry_tick = now_tick;
            return Some(Arc::clone(bytes));
        }
        let decoded = if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
            let compact_len = trimmed.bytes().filter(|b| !b.is_ascii_whitespace()).count();
            if compact_len > MAX_BASE64_COMPACT_BYTES {
                return None;
            }
            let mut compact = Vec::with_capacity(compact_len);
            compact.extend(trimmed.bytes().filter(|b| !b.is_ascii_whitespace()));
            base64::engine::general_purpose::STANDARD
                .decode(&compact)
                .ok()?
        } else {
            if trimmed.len() > MAX_BASE64_COMPACT_BYTES {
                return None;
            }
            base64::engine::general_purpose::STANDARD
                .decode(trimmed)
                .ok()?
        };
        if decoded.len() > MAX_DATA_URL_DECODED_BYTES {
            return None;
        }
        let decoded: Arc<[u8]> = decoded.into();
        let entry_len = decoded.len();
        if entry_len <= self.max_bytes {
            while self.entries.len() >= MAX_BASE64_CACHE_ENTRIES
                || self.total_bytes.saturating_add(entry_len) > self.max_bytes
            {
                let Some(oldest_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, (t, _))| *t)
                    .map(|(k, _)| *k)
                else {
                    break;
                };
                if let Some((_, evicted)) = self.entries.remove(&oldest_key) {
                    self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
                }
            }
            self.total_bytes = self.total_bytes.saturating_add(entry_len);
            self.entries.insert(key, (now_tick, Arc::clone(&decoded)));
        }
        Some(decoded)
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_bytes(input: &str, max_decoded_bytes: usize) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len().min(max_decoded_bytes));
    let mut i = 0;
    while i < bytes.len() {
        if out.len() >= max_decoded_bytes {
            return None;
        }
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(out)
}

fn decode_data_url_payload(meta: &str, payload: &str) -> Option<Arc<[u8]>> {
    let is_base64 = meta
        .split(';')
        .skip(1)
        .any(|param| param.trim().eq_ignore_ascii_case("base64"));
    if is_base64 {
        return decode_base64_cached(payload);
    }
    if payload.len() > MAX_DATA_URL_PERCENT_BYTES {
        return None;
    }
    if payload.contains('%') {
        percent_decode_bytes(payload, MAX_DATA_URL_DECODED_BYTES).map(Arc::<[u8]>::from)
    } else if payload.len() <= MAX_DATA_URL_DECODED_BYTES {
        Some(Arc::<[u8]>::from(payload.as_bytes()))
    } else {
        None
    }
}

fn strip_data_scheme_prefix(uri: &str) -> Option<&str> {
    let prefix = uri.get(..5)?;
    prefix.eq_ignore_ascii_case("data:").then_some(&uri[5..])
}

fn base64_cache_key(s: &str) -> (u64, usize, u64) {
    let bytes = s.as_bytes();
    let mut h1 = DefaultHasher::new();
    bytes.hash(&mut h1);
    let mut h2 = DefaultHasher::new();
    bytes.len().hash(&mut h2);
    let head_len = bytes.len().min(64);
    bytes[..head_len].hash(&mut h2);
    bytes[bytes.len().saturating_sub(64)..].hash(&mut h2);
    (h1.finish(), bytes.len(), h2.finish())
}

/// Returns a thread-local waker-backed `Arc<ImageCache>` for live windows so image decoding
/// runs off the UI thread without blocking on `img.wait()`. Returns `None` in headless/test mode
/// where `waker` is absent so synchronous frame-0 readiness is preserved.
pub(crate) fn shared_waker_image_cache(
    waker: Option<&Arc<dyn Fn() + Send + Sync>>,
) -> Option<Arc<ImageCache>> {
    let wake = waker?;
    let wake_ptr = Arc::as_ptr(wake) as *const () as usize;
    WAKER_IMAGE_CACHE.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some((cached_ptr, cache)) = guard.as_ref()
            && *cached_ptr == wake_ptr
        {
            return Some(Arc::clone(cache));
        }
        let inner = Arc::clone(wake);
        let wrapped: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            IMAGE_DECODE_GENERATION.fetch_add(1, Ordering::Release);
            (inner)();
        });
        let cache = Arc::new(ImageCache::new(wrapped));
        *guard = Some((wake_ptr, Arc::clone(&cache)));
        Some(cache)
    })
}

/// Decodes base64 bytes through a bounded thread-local LRU cache, avoiding repeated decoding
/// across renders and keystrokes.
pub(super) fn decode_base64_cached(payload: &str) -> Option<Arc<[u8]>> {
    BASE64_DECODE_CACHE.with(|cache| cache.borrow_mut().get_or_decode(payload))
}

/// Splits a filename into `(stem, Some(".ext"))` when a non-leading extension exists.
pub fn split_filename_extension(filename: &str) -> (&str, Option<&str>) {
    match filename.rfind('.') {
        Some(idx) if idx > 0 && idx < filename.len() - 1 => {
            (&filename[..idx], Some(&filename[idx..]))
        }
        _ => (filename, None),
    }
}

fn is_strictly_inside_normalized(parent: &Path, child: &Path) -> bool {
    if cfg!(windows) {
        let p_low = PathBuf::from(parent.to_string_lossy().to_lowercase());
        let c_low = PathBuf::from(child.to_string_lossy().to_lowercase());
        c_low
            .strip_prefix(&p_low)
            .is_ok_and(|rel| !rel.as_os_str().is_empty())
    } else {
        child
            .strip_prefix(parent)
            .is_ok_and(|rel| !rel.as_os_str().is_empty())
    }
}

fn parse_lexical_candidate<'a>(
    raw_path: &str,
    base_path: Option<&'a str>,
) -> Option<(&'a Path, PathBuf, PathBuf)> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }

    let base_raw = base_path?.trim();
    if base_raw.is_empty() {
        return None;
    }

    let candidate = if trimmed.starts_with("file://") {
        url::Url::parse(trimmed)
            .ok()
            .and_then(|u| u.to_file_path().ok())?
    } else if trimmed.contains("://") {
        return None;
    } else if let Ok(parsed) = url::Url::parse(trimmed)
        && parsed.scheme() != "file"
        && parsed.scheme().len() > 1
    {
        return None;
    } else {
        PathBuf::from(trimmed)
    };

    let base = Path::new(base_raw);
    let normalized_base = normalize_lexical(base);
    let lexical_target = if candidate.is_absolute() {
        normalize_lexical(&candidate)
    } else {
        let mut joined = normalized_base.clone();
        for component in candidate.components() {
            match component {
                Component::CurDir => {}
                Component::Normal(seg) => joined.push(seg),
                Component::ParentDir => {
                    if joined == normalized_base || !joined.pop() {
                        return None;
                    }
                }
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        joined
    };

    Some((base, normalized_base, lexical_target))
}

/// Lexically resolves `raw_path` strictly inside `base_path` with zero filesystem syscalls.
///
/// Intended for view-time link synthesis (`cowork-file:` hrefs) where no file is opened or read;
/// click handlers and image loaders MUST still call [`resolve_safe_local_path`] for fresh
/// canonical symlink confinement checks.
pub(super) fn resolve_lexical_local_path(
    raw_path: &str,
    base_path: Option<&str>,
) -> Option<PathBuf> {
    let (_, normalized_base, lexical_target) = parse_lexical_candidate(raw_path, base_path)?;
    is_strictly_inside_normalized(&normalized_base, &lexical_target).then_some(lexical_target)
}

/// Resolves `raw_path` strictly inside `base_path`, blocking missing workspace roots, `..` traversal,
/// non-file schemes, and symlinks pointing outside `base_path`.
///
/// On Windows a network (`\\server\share`) or device (`\\.\`) target is refused before anything
/// touches the filesystem, unless the workspace itself is on that share.
pub fn resolve_safe_local_path(raw_path: &str, base_path: Option<&str>) -> Option<PathBuf> {
    let (base, _, lexical_target) = parse_lexical_candidate(raw_path, base_path)?;
    if is_unapproved_remote_target(base, &lexical_target, cowork_config::host_platform()) {
        return None;
    }
    let canon_base = cowork_config::canonicalize_sync(base);
    let canon_target = cowork_config::canonicalize_sync(&lexical_target);
    is_strictly_inside_normalized(&canon_base, &canon_target).then_some(canon_target)
}

/// Whether `target` is a Windows network share or device path that `base` does not vouch for.
///
/// Resolving such a path makes Windows connect to the server it names and offer the user's
/// sign-in to it, so an image source like `file://attacker/share/photo.png` in a model's reply
/// would do that just by being rendered. The check reads the path text only; the confinement
/// check that follows still decides whether an allowed path is inside the workspace.
fn is_unapproved_remote_target(base: &Path, target: &Path, platform: &str) -> bool {
    crate::native::validation::assert_no_unapproved_remote_path(
        &[base.to_path_buf()],
        target,
        "Image path",
        platform,
    )
    .is_err()
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Live callers keep the returned handle in the element, including while decoding. Rune's
/// cache and worker only hold weak handles. Dropping a pending image cancels its wake-up.
/// Headless frames have no waker and need a finished image on the first pass.
fn requested_image(img: Image, live: bool) -> Option<Image> {
    if !live {
        img.wait().ok()?;
    }
    Some(img)
}

/// Requests a `data:image/...` URL or safe local image. A live handle may still be pending.
pub fn decode_image_from_uri(
    uri: &str,
    base_path: Option<&str>,
    external_cache: Option<&ImageCache>,
) -> Option<Image> {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cache: &ImageCache = match external_cache {
        Some(c) => c,
        None => shared_image_cache(),
    };

    if let Some(rest) = strip_data_scheme_prefix(trimmed) {
        let (meta, payload) = rest.split_once(',')?;
        let mime = meta.split(';').next().unwrap_or("").trim();
        if !mime.to_ascii_lowercase().starts_with("image/") {
            return None;
        }
        let bytes = decode_data_url_payload(meta, payload)?;
        return requested_image(
            cache.load_mime(bytes, mime, 420.0, 2.0),
            external_cache.is_some(),
        );
    }

    if let Some(local_path) = resolve_safe_local_path(trimmed, base_path)
        && looks_like_image_path(&local_path)
    {
        return requested_image(cache.file(local_path, 420.0, 2.0), external_cache.is_some());
    }

    None
}

/// Reuse the existing chat lightbox without opening a file from a document caption.
pub(crate) fn expandable_document_image(frame: El, image: &Image, alt: &str) -> El {
    let label = if alt.trim().is_empty() { "image" } else { alt };
    super::image_preview::expandable(frame, image, label)
}

/// Fitted logical width for `image` when clamped to `(max_w, max_h)` while preserving aspect ratio.
pub(super) fn fitted_image_width(image: &Image, max_w: f32, max_h: f32) -> Option<f32> {
    let [w, h] = image.size()?;
    if w == 0 || h == 0 || !max_w.is_finite() || !max_h.is_finite() || max_w <= 0.0 || max_h <= 0.0
    {
        return None;
    }
    let ratio = w as f32 / h as f32;
    Some((w as f32).min(max_w).min(max_h * ratio))
}

/// Clamp both dimensions together. A height cap alone leaves a stretched or cropped
/// portrait in a wide column, especially in the middle of a window resize.
pub(super) fn fitted_image(frame: El, image: &Image, max_w: f32, max_h: f32) -> El {
    let Some([w, h]) = image.size() else {
        return frame;
    };
    let Some(fitted_w) = fitted_image_width(image, max_w, max_h) else {
        return frame;
    };
    let ratio = w as f32 / h as f32;
    frame
        .w_full()
        .max_w(fitted_w)
        .aspect_ratio(ratio)
        .pixels_fit(image.pixels(), SurfaceFit::Fit)
}

/// Keep failures as well as in-flight requests attached to their placeholder. This prevents
/// a corrupt image from scheduling a new decode on every wake-up.
pub(super) fn image_placeholder(t: &ThemeTokens, image: Option<Image>, label: Option<&str>) -> El {
    let loading = image.as_ref().is_some_and(|image| !image.is_ready());
    let status = if loading {
        "Loading image…"
    } else {
        "Image unavailable"
    };
    let mut frame = row()
        .w_full()
        .min_w(0.0)
        .gap(layout::SPACE_SM)
        .items_center()
        .padding(layout::SPACE_MD)
        .radius(layout::RADIUS_BASE)
        .fill(t.fill_soft)
        .child(icon(&icons::IMAGE, layout::ICON_SM).color(t.text_muted))
        .child(
            text(status)
                .font(t.caption)
                .color(t.text_muted)
                .min_w(0.0)
                .wrap(),
        );
    if let Some(label) = label {
        frame = frame.role("image").label(label.to_owned());
    }
    if let Some(image) = image {
        frame = frame.data(image);
    }
    frame
}

fn looks_like_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif"
            )
        })
}

/// Decodes a thumbnail [`rune::Image`] from an inline or uploaded attachment if it is an image.
pub fn decode_attachment_thumbnail(
    info: &AttachmentDisplayInfo,
    external_cache: Option<&ImageCache>,
) -> Option<Image> {
    if info.category != AttachmentCategory::Image {
        return None;
    }
    thumbnail(
        info.decoded_image_bytes.as_deref().map(Arc::from),
        info.path.as_deref(),
        external_cache,
    )
}

fn thumbnail(
    bytes: Option<Arc<[u8]>>,
    path: Option<&str>,
    external_cache: Option<&ImageCache>,
) -> Option<Image> {
    let cache = external_cache.unwrap_or_else(|| shared_image_cache());
    let image = match bytes {
        Some(bytes) => cache.load_scaled(bytes, ATTACHMENT_THUMB, 2.0),
        None => cache.file_scaled(path?, ATTACHMENT_THUMB, 2.0),
    };
    requested_image(image, external_cache.is_some())
}

fn category_icon(category: AttachmentCategory) -> &'static rune::Icon {
    match category {
        AttachmentCategory::Spreadsheet => &icons::SPREADSHEET,
        AttachmentCategory::Image => &icons::IMAGE,
        AttachmentCategory::Audio => &icons::AUDIO,
        AttachmentCategory::Video => &icons::VIDEO,
        AttachmentCategory::Pdf
        | AttachmentCategory::Word
        | AttachmentCategory::Presentation
        | AttachmentCategory::Generic => &icons::FILE_TEXT,
    }
}

/// Renders a single horizontal compact file/image attachment card (`w: 240`, `size: sm`).
pub fn file_attachment_card(
    k: &Kit,
    t: &ThemeTokens,
    info: &AttachmentDisplayInfo,
    key: impl rune::IntoMemoKey,
    trailing: Option<El>,
    external_cache: Option<&ImageCache>,
) -> El {
    let preview = decode_attachment_thumbnail(info, external_cache);
    render_attachment_card(k, t, info, preview, key, trailing)
}

/// Renders a compact attachment card directly from a protocol part, using cached base64 decoding
/// so repeated renders never re-decode inline image payloads.
pub(super) fn file_attachment_card_for_part(
    k: &Kit,
    t: &ThemeTokens,
    part: &TurnAttachmentInputPart,
    preview_data_url: Option<&str>,
    key: impl rune::IntoMemoKey,
    trailing: Option<El>,
    external_cache: Option<&ImageCache>,
) -> El {
    let info = attachment_display_info_meta(part);
    let preview = if info.category == AttachmentCategory::Image {
        let inline_bytes = match part {
            TurnAttachmentInputPart::InlineFile { content_base64, .. } => {
                decode_base64_cached(content_base64)
            }
            TurnAttachmentInputPart::UploadedFile { .. } => preview_data_url
                .map(str::trim)
                .and_then(strip_data_scheme_prefix)
                .and_then(|rest| rest.split_once(','))
                .and_then(|(meta, payload)| decode_data_url_payload(meta, payload)),
        };
        thumbnail(inline_bytes, info.path.as_deref(), external_cache)
    } else {
        None
    };
    render_attachment_card(k, t, &info, preview, key, trailing)
}

fn render_attachment_card(
    k: &Kit,
    t: &ThemeTokens,
    info: &AttachmentDisplayInfo,
    preview: Option<Image>,
    key: impl rune::IntoMemoKey,
    trailing: Option<El>,
) -> El {
    let spreadsheet = info.category == AttachmentCategory::Spreadsheet;

    let media = if let Some(image) = preview.as_ref().filter(|img| img.size().is_some()) {
        el().size(ATTACHMENT_THUMB, ATTACHMENT_THUMB)
            .shrink()
            .radius(layout::RADIUS_SM)
            .clip_rounded(layout::RADIUS_SM)
            .pixels_fit(image.pixels(), SurfaceFit::Fill)
    } else {
        let (badge_bg, badge_fg) = if spreadsheet {
            (Tone::Success.fill(k, t), Tone::Success.ink(t))
        } else {
            (t.fill_soft, t.text_muted)
        };
        let tile = el()
            .size(ATTACHMENT_THUMB, ATTACHMENT_THUMB)
            .shrink()
            .radius(layout::RADIUS_SM)
            .fill(badge_bg)
            .center()
            .child(icon(category_icon(info.category), 16.0).color(badge_fg));
        match preview {
            Some(image) => tile.data(image),
            None => tile,
        }
    };

    let (stem, ext_opt) = split_filename_extension(&info.filename);
    let title_style = k.ty.small_medium;
    let mut title_row = row().w_full().min_w(0.0).items_center().child(
        text(stem.to_owned())
            .font(title_style)
            .color(t.text_base)
            .truncate()
            .shrink(),
    );
    if let Some(ext) = ext_opt {
        title_row = title_row.child(text(ext.to_owned()).font(title_style).color(t.text_base));
    }

    let content = col().grow(1.0).min_w(0.0).gap(2.0).child(title_row).child(
        text(info.subtitle.clone())
            .font(t.ui_small)
            .color(t.text_muted)
            .truncate(),
    );

    // An outlined chip in the content-card language: panel fill, hairline edge, base radius.
    let mut card = row()
        .key(key)
        .w(240.0)
        .max_w(240.0)
        .shrink()
        .items_center()
        .gap(layout::ROW_GAP)
        .px(layout::SPACE_SM)
        .py(6.0)
        .radius(layout::RADIUS_BASE)
        .fill(t.panel_bg)
        .border(1.0, t.border_muted)
        .help(info.filename.clone())
        .child(media)
        .child(content);

    if let Some(trailing_el) = trailing {
        card = card.child(trailing_el);
    }

    card
}

/// Renders a wrapping group of sent attachments for a user message bubble.
pub fn user_attachment_group(
    k: &Kit,
    t: &ThemeTokens,
    attachments: &[TurnAttachmentInputPart],
    key_prefix: &str,
    external_cache: Option<&ImageCache>,
) -> Option<El> {
    if attachments.is_empty() {
        return None;
    }

    let mut group = row().w_full().min_w(0.0).flex_wrap().gap(8.0);
    for (idx, part) in attachments.iter().enumerate() {
        let card = file_attachment_card_for_part(
            k,
            t,
            part,
            None,
            format!("{key_prefix}:att:{idx}"),
            None,
            external_cache,
        );
        group = group.child(card);
    }
    Some(group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_filename_preserves_extension_only_when_non_leading() {
        assert_eq!(
            split_filename_extension("quarterly-report.xlsx"),
            ("quarterly-report", Some(".xlsx"))
        );
        assert_eq!(split_filename_extension(".env"), (".env", None));
        assert_eq!(split_filename_extension("README"), ("README", None));
    }

    #[test]
    fn resolve_safe_local_path_blocks_workspace_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let root = cowork_config::canonicalize_sync(tmp.path());
        let project = root.join("repo").join("project");
        let chart = project.join("assets").join("chart.png");
        std::fs::create_dir_all(chart.parent().unwrap()).unwrap();
        let base = project.to_str();
        let file_url = url::Url::from_file_path(&chart).unwrap();
        for path in [
            "assets/chart.png",
            "./sub/../assets/chart.png",
            chart.to_str().unwrap(),
            file_url.as_str(),
        ] {
            assert_eq!(
                resolve_safe_local_path(path, base).as_ref(),
                Some(&chart),
                "{path}"
            );
        }
        let outside = root.join("other.png");
        let outside_url = url::Url::from_file_path(&outside).unwrap();
        for path in [
            "../../other.png",
            outside.to_str().unwrap(),
            outside_url.as_str(),
            "https://example.com/a.png",
            "data:image/png;base64,AAAA",
        ] {
            assert_eq!(resolve_safe_local_path(path, base), None, "{path}");
        }
        assert_eq!(resolve_safe_local_path(chart.to_str().unwrap(), None), None);
        assert_eq!(resolve_safe_local_path("assets/chart.png", None), None);
    }

    /// A network or device target must be refused from its text alone: canonicalizing it is
    /// what contacts the server. The platform is passed in so the Windows rule runs everywhere.
    #[test]
    fn remote_image_targets_are_refused_before_any_filesystem_access() {
        let local_ws = Path::new(r"C:\Users\me\project");
        for target in [
            r"\\attacker\share\photo.png",
            r"\\attacker\share",
            r"//attacker/share/photo.png",
            r"\\?\UNC\attacker\share\photo.png",
            r"\\.\pipe\secret",
            r"\\?\GLOBALROOT\Device\Mup\attacker\share\photo.png",
        ] {
            assert!(
                is_unapproved_remote_target(local_ws, Path::new(target), "win32"),
                "{target} must be refused for a local workspace"
            );
        }
        // Ordinary local targets pass on to the confinement check.
        for target in [
            r"C:\Users\me\project\assets\chart.png",
            r"\\?\C:\Users\me\project\assets\chart.png",
            r"D:\elsewhere\chart.png",
        ] {
            assert!(
                !is_unapproved_remote_target(local_ws, Path::new(target), "win32"),
                "{target} is a local path"
            );
        }
        // A workspace that lives on a share may show images from that share, and no other.
        let share_ws = Path::new(r"\\corp\projects\site");
        assert!(!is_unapproved_remote_target(
            share_ws,
            Path::new(r"\\CORP\Projects\site\assets\chart.png"),
            "win32"
        ));
        assert!(is_unapproved_remote_target(
            share_ws,
            Path::new(r"\\corp\other\chart.png"),
            "win32"
        ));
        assert!(is_unapproved_remote_target(
            share_ws,
            Path::new(r"\\attacker\projects\site\chart.png"),
            "win32"
        ));
        // Other systems have no such paths: the text is an ordinary (relative) name there.
        assert!(!is_unapproved_remote_target(
            Path::new("/repo/project"),
            Path::new(r"\\attacker\share\photo.png"),
            "darwin"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_safe_local_path_blocks_symlink_escape_and_non_image_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");
        let outside_img = outside.path().join("secret.png");
        std::fs::write(&outside_img, b"not-a-workspace-file").expect("write outside");

        let escape_link = dir.path().join("escape.png");
        std::os::unix::fs::symlink(&outside_img, &escape_link).expect("symlink outside");
        assert_eq!(
            resolve_safe_local_path("escape.png", dir.path().to_str()),
            None
        );
        assert!(decode_image_from_uri("escape.png", dir.path().to_str(), None).is_none());

        let inside_txt = dir.path().join("secret.txt");
        std::fs::write(&inside_txt, b"secret").expect("write txt");
        let masquerade_link = dir.path().join("photo.png");
        std::os::unix::fs::symlink(&inside_txt, &masquerade_link).expect("symlink inside txt");
        assert_eq!(
            resolve_safe_local_path("photo.png", dir.path().to_str()),
            Some(cowork_config::canonicalize_sync(&inside_txt))
        );
        assert!(decode_image_from_uri("photo.png", dir.path().to_str(), None).is_none());
    }

    #[test]
    fn thumbnail_bounds_decoded_pixels_for_inline_and_uploaded_images() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.png");
        rune::render::write_png(&path, 600, 300, &vec![255; 600 * 300 * 4]).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        for thumb in [
            thumbnail(Some(bytes.into()), None, None),
            thumbnail(None, path.to_str(), None),
        ] {
            assert_eq!(thumb.unwrap().size(), Some([64, 32]));
        }
    }

    #[test]
    fn decode_image_from_uri_decodes_valid_png_data_url() {
        // 1x1 transparent PNG base64
        let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let decoded = decode_image_from_uri(tiny_png, None, None).expect("1x1 png should decode");
        assert_eq!(decoded.size(), Some([1, 1]));
    }

    #[test]
    fn decode_image_from_uri_handles_whitespace_base64_and_percent_encoded_svg() {
        let wrapped_png = "data:image/png;BASE64,\niVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ\nAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==\n";
        let decoded_png = decode_image_from_uri(wrapped_png, None, None)
            .expect("wrapped base64 png should decode");
        assert_eq!(decoded_png.size(), Some([1, 1]));

        let encoded_svg = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%224%22%20height%3D%224%22%3E%3Crect%20width%3D%224%22%20height%3D%224%22%20fill%3D%22red%22%2F%3E%3C%2Fsvg%3E";
        assert!(
            decode_image_from_uri(encoded_svg, None, None).is_some(),
            "percent-encoded SVG data URI should decode"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_safe_local_path_observes_immediate_symlink_changes() {
        let root = tempfile::tempdir().expect("tempdir");
        let ws1 = root.path().join("ws1");
        let ws2 = root.path().join("ws2");
        std::fs::create_dir_all(&ws1).expect("create ws1");
        std::fs::create_dir_all(&ws2).expect("create ws2");
        let pic1 = ws1.join("pic.png");
        let pic2 = ws2.join("pic.png");
        let secret2 = ws2.join("secret.txt");
        std::fs::write(&pic1, b"png1").expect("write pic1");
        std::fs::write(&pic2, b"png2").expect("write pic2");
        std::fs::write(&secret2, b"secret").expect("write secret");

        let ws_link = root.path().join("ws_link");
        std::os::unix::fs::symlink(&ws1, &ws_link).expect("symlink ws1");
        assert_eq!(
            resolve_safe_local_path("pic.png", ws_link.to_str()),
            Some(cowork_config::canonicalize_sync(&pic1))
        );

        std::fs::remove_file(&ws_link).expect("remove ws_link");
        std::os::unix::fs::symlink(&ws2, &ws_link).expect("repoint ws_link -> ws2");
        assert_eq!(
            resolve_safe_local_path("pic.png", ws_link.to_str()),
            Some(cowork_config::canonicalize_sync(&pic2))
        );

        std::fs::remove_file(&pic2).expect("remove pic2");
        std::os::unix::fs::symlink(&secret2, &pic2).expect("replace pic2 with txt symlink");
        assert_eq!(
            resolve_safe_local_path("pic.png", ws_link.to_str()),
            Some(cowork_config::canonicalize_sync(&secret2))
        );
        assert!(decode_image_from_uri("pic.png", ws_link.to_str(), None).is_none());
    }

    #[test]
    fn base64_decode_cache_evicts_oldest_entries_to_stay_within_byte_budget() {
        let mut cache = Base64DecodeCache::with_max_bytes(10);
        let a = base64::engine::general_purpose::STANDARD.encode(b"aaaa");
        let b = base64::engine::general_purpose::STANDARD.encode(b"bbbb");
        let c = base64::engine::general_purpose::STANDARD.encode(b"ccccc");
        let huge = base64::engine::general_purpose::STANDARD.encode(b"0123456789a");

        assert_eq!(cache.get_or_decode(&a).as_deref(), Some(b"aaaa".as_slice()));
        assert_eq!(cache.get_or_decode(&b).as_deref(), Some(b"bbbb".as_slice()));
        assert_eq!(cache.total_bytes, 8);
        assert_eq!(cache.entries.len(), 2);

        // Touch `a` so `b` becomes the least recently used entry.
        assert_eq!(cache.get_or_decode(&a).as_deref(), Some(b"aaaa".as_slice()));
        assert_eq!(
            cache.get_or_decode(&c).as_deref(),
            Some(b"ccccc".as_slice())
        );
        assert_eq!(cache.total_bytes, 9);
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.entries.contains_key(&base64_cache_key(&a)));
        assert!(!cache.entries.contains_key(&base64_cache_key(&b)));
        assert!(cache.entries.contains_key(&base64_cache_key(&c)));

        // Entries larger than `max_bytes` still decode but are not cached.
        assert_eq!(
            cache.get_or_decode(&huge).as_deref(),
            Some(b"0123456789a".as_slice())
        );
        assert_eq!(cache.total_bytes, 9);
        assert!(!cache.entries.contains_key(&base64_cache_key(&huge)));
    }

    #[test]
    fn decode_data_url_payload_enforces_size_limits() {
        assert_eq!(percent_decode_bytes("a%20b", 3), Some(b"a b".to_vec()));
        assert_eq!(percent_decode_bytes("a%20b", 2), None);

        {
            let oversized_plain = "a".repeat(MAX_DATA_URL_DECODED_BYTES + 1);
            assert!(decode_data_url_payload("image/svg+xml", &oversized_plain).is_none());
        }
        {
            let oversized_pct = format!("{}%20", "a".repeat(MAX_DATA_URL_DECODED_BYTES));
            assert!(decode_data_url_payload("image/svg+xml", &oversized_pct).is_none());
        }
        {
            let oversized_b64 = "A".repeat(MAX_BASE64_COMPACT_BYTES + 4);
            assert!(decode_data_url_payload("image/png;base64", &oversized_b64).is_none());
        }
        {
            let exact_over_b64 = base64::engine::general_purpose::STANDARD.encode(vec![
                0u8;
                MAX_DATA_URL_DECODED_BYTES
                    + 1
            ]);
            assert_eq!(exact_over_b64.len(), MAX_BASE64_COMPACT_BYTES);
            assert!(decode_data_url_payload("image/png;base64", &exact_over_b64).is_none());
        }
        {
            let oversized_ws_b64 = format!("A{}A==", "\n".repeat(MAX_BASE64_RAW_BYTES));
            assert!(decode_data_url_payload("image/png;base64", &oversized_ws_b64).is_none());
        }
    }
}
