//! Read-only PowerPoint presentation preview renderer (`PptxPreview.tsx` parity).
//!
//! Renders slides returned by JSON-RPC `cowork/workspace/presentation/preview`
//! (rendered PNGs or deterministic text-only SVGs) in Deck or Grid
//! mode with thumbnail strip, prev/next controls, keyboard navigation, and notices.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use rune::{
    Align, Color, Cursor, El, Icon, Image, ImageCache, Pixels, ScrollSpec, SurfaceFit, TextStyle,
    Tx, col, el, icon, memo, row, text,
};
use rune_kit::{
    ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar, ScrollBarStyle, SegmentedControl,
    Spinner,
};

use super::state::{PresentationLayoutMode, PresentationPreviewData, PresentationSlideData};
use crate::actions::{Action, NativeAction};
use crate::state::{AppState, FilePreviewState};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, EmptyState, ToolbarButton};
use crate::views::chat::icons as chat_icons;
use crate::views::shell::helpers::{
    CHAT_WITH_PREVIEW_MIN, RightRailKind, can_split_preview, resolve_adaptive_layout,
};

const fn lucide_icon(name: &'static str, body: &'static str) -> Icon {
    Icon {
        name,
        view: 24.0,
        body,
    }
}

static ICON_PRESENTATION: Icon = lucide_icon(
    "preview-presentation",
    r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 3h20"/><path d="M21 3v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V3"/><path d="m7 21 5-5 5 5"/></g>"#,
);

static ICON_COLUMNS: Icon = lucide_icon(
    "preview-columns",
    r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/></g>"#,
);

static ICON_LAYOUT_GRID: Icon = lucide_icon(
    "preview-layout-grid",
    r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="7" height="7" x="3" y="3" rx="1"/><rect width="7" height="7" x="14" y="3" rx="1"/><rect width="7" height="7" x="14" y="14" rx="1"/><rect width="7" height="7" x="3" y="14" rx="1"/></g>"#,
);

static ICON_REFRESH_CW: Icon = lucide_icon(
    "preview-refresh-cw",
    r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/></g>"#,
);

static ICON_CHEVRON_LEFT: Icon = lucide_icon(
    "preview-chevron-left",
    r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m15 18-6-6 6-6"/></g>"#,
);

const MAX_DECODED_SLIDES_CACHE: usize = 128;
const MAX_PIXELS_SLIDES_CACHE: usize = 256;
const MAX_PENDING_SLIDE_LOADS: usize = 64;
const STAGE_SIZE_PT: f32 = 900.0;
const THUMB_SIZE_PT: f32 = 220.0;

type UriFingerprint = (u64, u64, usize);
type PixelsCacheKey = (UriFingerprint, u32);

#[derive(Clone)]
struct CachedDecodedSlide {
    mime: String,
    bytes: Arc<[u8]>,
    text_overlay: Option<Arc<SvgTextOverlay>>,
}

#[derive(Default)]
struct PresentationCacheState {
    image_cache: Option<ImageCache>,
    waker: Option<rune::Waker>,
    decoded: HashMap<UriFingerprint, Option<Arc<CachedDecodedSlide>>>,
    pixels: HashMap<PixelsCacheKey, Option<Pixels>>,
    pending: VecDeque<(PixelsCacheKey, Image)>,
    next_stage: Option<(PixelsCacheKey, Image)>,
    ready_gen: u64,
}

pub(super) fn is_text_only_rendering_mode(mode: Option<&str>) -> bool {
    matches!(mode, Some("text" | "text-fallback"))
}

/// Returns `(cache_bucket_id, decode_size_pt, decode_scale)` so slides are decoded once
/// across thumbnail, deck stage, grid card, and viewport resizes:
/// - Raster bitmaps (PNG/JPEG/WebP): size-independent `(0, 512.0, 1.0)`, scaled on GPU.
/// - Text-only fallback SVGs (native `text()` overlay on plain backdrop): compact `(320, 320.0, 1.0)`.
/// - Graphic SVGs (including SVGs with `<text>` labels): two coarse buckets
///   (`<= 320pt` -> `256@1.5x`, `> 320pt` -> `640@1.5x`).
fn slide_raster_spec(
    entry: &CachedDecodedSlide,
    text_only_deck: bool,
    requested_size_pt: f32,
) -> (u32, f32, f32) {
    if !entry.mime.eq_ignore_ascii_case("image/svg+xml") {
        (0, 512.0, 1.0)
    } else if text_only_deck && entry.text_overlay.is_some() {
        (320, 320.0, 1.0)
    } else if requested_size_pt <= 320.0 {
        (256, 256.0, 1.5)
    } else {
        (640, 640.0, 1.5)
    }
}

thread_local! {
    static PRESENTATION_IMAGE_CACHE: RefCell<PresentationCacheState> =
        RefCell::new(PresentationCacheState::default());
}

fn current_slide_ready_gen() -> u64 {
    PRESENTATION_IMAGE_CACHE.with(|slot| slot.borrow().ready_gen)
}

fn fnv1a_update(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Computes a fast O(1) 128-bit + length fingerprint for slide data URIs.
///
/// Small URIs (<= 4 KiB, e.g. SVG fallbacks and unit test fixtures) are hashed in full.
/// Multi-megabyte rasterized PNG data URIs hash header, 4 interior windows, and tail
/// (covering PNG headers, IDAT payload regions, and CRC/IEND chunks) in <1µs.
pub(super) fn uri_fingerprint(uri: &str) -> UriFingerprint {
    let bytes = uri.as_bytes();
    let len = bytes.len();
    let mut h1 = DefaultHasher::new();
    let mut h2 = 0xcbf29ce484222325_u64;
    len.hash(&mut h1);
    h2 = fnv1a_update(h2, &len.to_le_bytes());
    if len <= 4096 {
        bytes.hash(&mut h1);
        h2 = fnv1a_update(h2, bytes);
    } else {
        let head = &bytes[..512];
        let tail = &bytes[len - 512..];
        head.hash(&mut h1);
        h2 = fnv1a_update(h2, head);
        for step in 1..=4 {
            let start = ((len - 128) * step) / 5;
            let slice = &bytes[start..start + 128];
            slice.hash(&mut h1);
            h2 = fnv1a_update(h2, slice);
        }
        tail.hash(&mut h1);
        h2 = fnv1a_update(h2, tail);
    }
    (h1.finish(), h2, len)
}

impl PresentationCacheState {
    fn use_waker(&mut self, waker: Option<&rune::Waker>) {
        let same_window = match (&self.waker, waker) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same_window {
            // An unfinished request can only wake the window that started it.
            self.pending.clear();
            self.next_stage = None;
            self.ready_gen = self.ready_gen.wrapping_add(1);
            self.waker = waker.cloned();
            self.image_cache = None;
        }
    }

    // Most thumbnails and stage images already share their pixels. For vector
    // artwork that needs a larger raster, let Rune prepare just the next slide
    // while the current one is on screen. Never parse a URI or wait speculatively.
    fn prepare_next_stage(&mut self, fp: UriFingerprint, text_only: bool) {
        let (Some(Some(slide)), Some(cache)) = (self.decoded.get(&fp), self.image_cache.as_ref())
        else {
            return;
        };
        let (bucket, size, scale) = slide_raster_spec(slide, text_only, STAGE_SIZE_PT);
        let key = (fp, bucket);
        if bucket == slide_raster_spec(slide, text_only, THUMB_SIZE_PT).0
            || self.pixels.contains_key(&key)
            || self.next_stage.as_ref().is_some_and(|(k, _)| *k == key)
            || self.pending.iter().any(|(k, _)| *k == key)
        {
            return;
        }
        let image = cache.load_mime(Arc::clone(&slide.bytes), &slide.mime, size, scale);
        self.next_stage = Some((key, image));
    }

    fn finish(&mut self, key: PixelsCacheKey, image: &Image) -> Option<Pixels> {
        let pixels = image.error().is_none().then(|| image.pixels().clone());
        if self.pixels.len() >= MAX_PIXELS_SLIDES_CACHE {
            self.pixels.clear();
        }
        // Keep a failed decode terminal too, so a broken slide cannot loop on every wake.
        self.pixels.insert(key, pixels.clone());
        pixels
    }
}

/// Harvest the same requests that woke this window before computing the preview memo key.
pub(super) fn poll_pending_slide_visuals(s: &AppState) -> u64 {
    PRESENTATION_IMAGE_CACHE.with(|slot| {
        let mut state = slot.borrow_mut();
        state.use_waker(s.services.waker.as_ref());
        for _ in 0..state.pending.len() {
            let Some((key, image)) = state.pending.pop_front() else {
                break;
            };
            if image.is_ready() {
                state.finish(key, &image);
                state.ready_gen = state.ready_gen.wrapping_add(1);
            } else {
                state.pending.push_back((key, image));
            }
        }
        state.ready_gen
    })
}

fn decode_data_uri_payload(uri: &str) -> Option<Arc<CachedDecodedSlide>> {
    let trimmed = uri.trim();
    let payload = trimmed
        .get(..5)
        .filter(|prefix| prefix.eq_ignore_ascii_case("data:"))
        .and_then(|_| trimmed.get(5..))?;
    let (meta, raw) = payload.split_once(',')?;
    let mime = meta.split(';').next().unwrap_or("").trim();
    if !mime
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
    {
        return None;
    }

    let is_base64 = meta
        .split(';')
        .skip(1)
        .any(|p| p.trim().eq_ignore_ascii_case("base64"));

    let bytes: Vec<u8> = if is_base64 {
        if raw.as_bytes().iter().any(u8::is_ascii_whitespace) {
            let mut compact = Vec::with_capacity(raw.len());
            for &b in raw.as_bytes() {
                if !b.is_ascii_whitespace() {
                    compact.push(b);
                }
            }
            data_encoding::BASE64.decode(&compact).ok()?
        } else {
            data_encoding::BASE64.decode(raw.as_bytes()).ok()?
        }
    } else if raw.contains('%') {
        decode_percent_encoded_bytes(raw)
    } else {
        raw.as_bytes().to_vec()
    };

    if bytes.is_empty() {
        return None;
    }

    let text_overlay = if mime.eq_ignore_ascii_case("image/svg+xml") {
        extract_svg_text_overlay(&bytes).map(Arc::new)
    } else {
        None
    };
    let bytes = if text_overlay.is_some() {
        svg_backdrop(&bytes).unwrap_or(bytes)
    } else {
        bytes
    };

    Some(Arc::new(CachedDecodedSlide {
        mime: mime.to_string(),
        bytes: Arc::<[u8]>::from(bytes),
        text_overlay,
    }))
}

/// Rune paints the labels separately in the native text layer. Exclude only
/// their character data from the image cache key, so slides using the same
/// template can share a raster and a GPU upload. Keep styles and geometry intact.
fn svg_backdrop(bytes: &[u8]) -> Option<Vec<u8>> {
    // Keep the extra XML work bounded on the UI thread. More elaborate artwork,
    // invalid XML and unsupported labels still take the original rendering path.
    if bytes.len() > 256 * 1024 {
        return None;
    }
    let doc = roxmltree::Document::parse_with_options(
        std::str::from_utf8(bytes).ok()?,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 4096,
            ..Default::default()
        },
    )
    .ok()?;
    let mut result = Vec::new();
    let mut start = 0;
    for node in doc.descendants().filter(|node| node.is_text()) {
        let Some(parent) = node.parent_element() else {
            continue;
        };
        if !matches!(parent.tag_name().name(), "text" | "tspan") {
            continue;
        }
        let range = node.range();
        result.extend_from_slice(bytes.get(start..range.start)?);
        start = range.end;
    }
    if start == 0 {
        return None;
    }
    result.extend_from_slice(bytes.get(start..)?);
    Some(result)
}

fn decode_percent_encoded_bytes(raw: &str) -> Vec<u8> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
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
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct SvgTextLine {
    pub text: String,
    pub x_vb: f32,
    pub top_vb: f32,
    pub font_size_vb: f32,
    pub bold: bool,
    pub color: Color,
}

#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct SvgTextOverlay {
    pub view_w: f32,
    pub view_h: f32,
    pub lines: Vec<SvgTextLine>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct DecodedSlideVisual {
    pub pixels: Option<Pixels>,
    pub text_overlay: Option<Arc<SvgTextOverlay>>,
    pub loading: bool,
}

fn svg_srgb_channel(ch: u8) -> f32 {
    let c = ch as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn svg_srgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: svg_srgb_channel(r),
        g: svg_srgb_channel(g),
        b: svg_srgb_channel(b),
        a: 1.0,
    }
}

fn parse_svg_color(raw: &str) -> Option<Color> {
    let v = raw.trim();
    if let Some(hex) = v.strip_prefix('#') {
        let bytes = hex.as_bytes();
        return match bytes.len() {
            3 => {
                let r = hex_nibble(bytes[0])? * 17;
                let g = hex_nibble(bytes[1])? * 17;
                let b = hex_nibble(bytes[2])? * 17;
                Some(svg_srgb(r, g, b))
            }
            6 | 8 => {
                let r = (hex_nibble(bytes[0])? << 4) | hex_nibble(bytes[1])?;
                let g = (hex_nibble(bytes[2])? << 4) | hex_nibble(bytes[3])?;
                let b = (hex_nibble(bytes[4])? << 4) | hex_nibble(bytes[5])?;
                Some(svg_srgb(r, g, b))
            }
            _ => None,
        };
    }
    match v.to_ascii_lowercase().as_str() {
        "black" => Some(svg_srgb(0x18, 0x18, 0x1b)),
        "white" => Some(Color::WHITE),
        "gray" | "grey" => Some(svg_srgb(0x66, 0x66, 0x66)),
        _ => None,
    }
}

fn unescape_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        if let Some(semi) = after_amp.find(';') {
            let entity = &after_amp[..semi];
            let replacement = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = replacement {
                out.push(ch);
                rest = &after_amp[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn strip_xml_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    unescape_xml_entities(out.trim())
}

fn svg_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let mut i = 0;
    let bytes = attrs.as_bytes();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' {
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            if key.eq_ignore_ascii_case(name) {
                return Some(val);
            }
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let val = &attrs[val_start..i];
            if key.eq_ignore_ascii_case(name) {
                return Some(val);
            }
        }
    }
    None
}

fn parse_svg_number(raw: Option<&str>) -> Option<f32> {
    let s = raw?.trim();
    let trimmed = s.strip_suffix("px").unwrap_or(s).trim();
    trimmed.parse::<f32>().ok().filter(|n| n.is_finite())
}

fn parse_svg_is_bold(attrs: &str, default_bold: bool) -> bool {
    let Some(weight) = svg_attr(attrs, "font-weight") else {
        return default_bold;
    };
    let lower = weight.trim().to_ascii_lowercase();
    if lower == "bold" || lower == "bolder" {
        return true;
    }
    if lower == "normal" || lower == "lighter" {
        return false;
    }
    lower
        .parse::<f32>()
        .ok()
        .map_or(default_bold, |w| w >= 600.0)
}

/// Extracts `<text>` and `<tspan>` text lines from inline SVGs (such as server-generated
/// text-only fallback slides) because `rune::ImageCache::svg` rasterizes with an empty fontdb.
#[doc(hidden)]
pub fn extract_svg_text_overlay(svg_bytes: &[u8]) -> Option<SvgTextOverlay> {
    let svg = std::str::from_utf8(svg_bytes).ok()?;
    if !svg.contains("<text") {
        return None;
    }

    let (mut view_w, mut view_h) = (1600.0_f32, 900.0_f32);
    if let Some(svg_start) = svg.find("<svg")
        && let Some(svg_end) = svg[svg_start..].find('>')
    {
        let svg_attrs = &svg[svg_start + 4..svg_start + svg_end];
        if let Some(vb) = svg_attr(svg_attrs, "viewBox") {
            let nums: Vec<f32> = vb
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if nums.len() == 4
                && nums.iter().all(|n| n.is_finite())
                && nums[2] > 0.0
                && nums[3] > 0.0
            {
                view_w = nums[2];
                view_h = nums[3];
            }
        } else if let (Some(w), Some(h)) = (
            parse_svg_number(svg_attr(svg_attrs, "width")),
            parse_svg_number(svg_attr(svg_attrs, "height")),
        ) && w > 0.0
            && h > 0.0
        {
            view_w = w;
            view_h = h;
        }
    }

    let default_color = svg_srgb(0x20, 0x21, 0x24);
    let mut lines = Vec::new();
    let mut pos = 0;

    while let Some(rel_start) = svg[pos..].find("<text") {
        let tag_start = pos + rel_start;
        let next_ch = svg.as_bytes().get(tag_start + 5).copied();
        if !matches!(next_ch, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            pos = tag_start + 5;
            continue;
        }
        let Some(rel_gt) = svg[tag_start..].find('>') else {
            break;
        };
        let gt = tag_start + rel_gt;
        if gt > tag_start && svg.as_bytes()[gt - 1] == b'/' {
            pos = gt + 1;
            continue;
        }
        let attrs = &svg[tag_start + 5..gt];
        let body_start = gt + 1;
        let Some(rel_close) = svg[body_start..].find("</text>") else {
            break;
        };
        let body = &svg[body_start..body_start + rel_close];
        pos = body_start + rel_close + 7;

        let base_x = parse_svg_number(svg_attr(attrs, "x")).unwrap_or(0.0);
        let base_y = parse_svg_number(svg_attr(attrs, "y")).unwrap_or(0.0);
        let base_fs = parse_svg_number(svg_attr(attrs, "font-size")).unwrap_or(28.0);
        let base_bold = parse_svg_is_bold(attrs, false);
        let base_color = svg_attr(attrs, "fill")
            .and_then(parse_svg_color)
            .unwrap_or(default_color);

        if body.contains("<tspan") {
            let mut cur_x = base_x;
            let mut cur_y = base_y;
            let mut tpos = 0;
            while let Some(t_rel) = body[tpos..].find("<tspan") {
                let ts = tpos + t_rel;
                let Some(t_gt_rel) = body[ts..].find('>') else {
                    break;
                };
                let t_gt = ts + t_gt_rel;
                let t_attrs = &body[ts + 6..t_gt];
                let t_body_start = t_gt + 1;
                let Some(t_close_rel) = body[t_body_start..].find("</tspan>") else {
                    break;
                };
                let t_body = &body[t_body_start..t_body_start + t_close_rel];
                tpos = t_body_start + t_close_rel + 8;

                if let Some(tx) = parse_svg_number(svg_attr(t_attrs, "x")) {
                    cur_x = tx;
                } else if let Some(tdx) = parse_svg_number(svg_attr(t_attrs, "dx")) {
                    cur_x += tdx;
                }
                if let Some(ty) = parse_svg_number(svg_attr(t_attrs, "y")) {
                    cur_y = ty;
                } else if let Some(tdy) = parse_svg_number(svg_attr(t_attrs, "dy")) {
                    cur_y += tdy;
                }

                let span_fs = parse_svg_number(svg_attr(t_attrs, "font-size")).unwrap_or(base_fs);
                let span_bold = parse_svg_is_bold(t_attrs, base_bold);
                let span_color = svg_attr(t_attrs, "fill")
                    .and_then(parse_svg_color)
                    .unwrap_or(base_color);

                let text_val = strip_xml_tags(t_body);
                if !text_val.is_empty() {
                    lines.push(SvgTextLine {
                        text: text_val,
                        x_vb: cur_x,
                        top_vb: (cur_y - span_fs * 0.85).max(0.0),
                        font_size_vb: span_fs,
                        bold: span_bold,
                        color: span_color,
                    });
                }
            }
        } else {
            let text_val = strip_xml_tags(body);
            if !text_val.is_empty() {
                lines.push(SvgTextLine {
                    text: text_val,
                    x_vb: base_x,
                    top_vb: (base_y - base_fs * 0.85).max(0.0),
                    font_size_vb: base_fs,
                    bold: base_bold,
                    color: base_color,
                });
            }
        }
    }

    if lines.is_empty() {
        None
    } else {
        Some(SvgTextOverlay {
            view_w,
            view_h,
            lines,
        })
    }
}

/// Decodes a `data:image/...` URL (PNG or text-fallback SVG) into cached GPU pixels and
/// optional extracted SVG text lines.
///
/// Decoded bytes, parsed SVG text overlays, and ready GPU `Pixels` are cached per slide
/// fingerprint so repeated commits do zero base64 decoding or XML parsing.
pub(super) fn decode_slide_visual(
    s: &AppState,
    uri: &str,
    size_pt: f32,
    text_only_deck: bool,
) -> DecodedSlideVisual {
    let fp = uri_fingerprint(uri);
    let sync_wait = s.services.waker.is_none();

    PRESENTATION_IMAGE_CACHE.with(|slot| {
        let mut state = slot.borrow_mut();
        state.use_waker(s.services.waker.as_ref());

        let decoded_entry = if let Some(cached) = state.decoded.get(&fp) {
            cached.clone()
        } else {
            let parsed = decode_data_uri_payload(uri);
            if state.decoded.len() >= MAX_DECODED_SLIDES_CACHE {
                state.decoded.clear();
            }
            state.decoded.insert(fp, parsed.clone());
            parsed
        };

        let Some(entry) = decoded_entry else {
            return DecodedSlideVisual::default();
        };

        let (bucket_id, decode_size_pt, decode_scale) =
            slide_raster_spec(&entry, text_only_deck, size_pt);
        let px_key: PixelsCacheKey = (fp, bucket_id);

        let (pixels, loading) = if let Some(cached) = state.pixels.get(&px_key) {
            (cached.clone(), false)
        } else if state.pending.iter().any(|(key, _)| *key == px_key) {
            (None, true)
        } else {
            let image = if let Some((_, image)) = state.next_stage.take_if(|(k, _)| *k == px_key) {
                image
            } else {
                let cache = state.image_cache.get_or_insert_with(|| {
                    let waker = s.services.waker.clone().unwrap_or_else(|| Arc::new(|| {}));
                    ImageCache::new(waker)
                });
                cache.load_mime(
                    Arc::clone(&entry.bytes),
                    &entry.mime,
                    decode_size_pt,
                    decode_scale,
                )
            };
            if sync_wait {
                let _ = image.wait();
            }
            if image.is_ready() {
                (state.finish(px_key, &image), false)
            } else {
                // Both Rune's cache and worker only keep weak references. Hold the
                // original handle until the worker publishes pixels or an error.
                if state.pending.len() >= MAX_PENDING_SLIDE_LOADS {
                    state.pending.pop_front();
                }
                state.pending.push_back((px_key, image));
                (None, true)
            }
        };

        DecodedSlideVisual {
            pixels,
            text_overlay: entry.text_overlay.clone(),
            loading,
        }
    })
}

fn preview_width(s: &AppState) -> f32 {
    if let Some(width) = s.preview_ui.presentation_width {
        return width;
    }
    // Before the first layout, approximate the split. The pane itself then measures
    // the space left by the rails, window chrome and any active maximize preference.
    let vp_w = if s.shell_ui.layout_width() > 0.0 {
        s.shell_ui.layout_width()
    } else {
        1280.0
    };
    let adaptive = resolve_adaptive_layout(
        vp_w,
        s.sidebar.is_open(),
        s.sidebar.width(),
        true,
        s.context_sidebar.is_open(),
        s.context_sidebar.width(),
        RightRailKind::Context,
    );
    let content_w = (vp_w - adaptive.left_width - adaptive.right_width).max(320.0);
    if s.shell_ui.preview_maximized || !can_split_preview(content_w) {
        content_w
    } else {
        (content_w * 0.62).min(content_w - CHAT_WITH_PREVIEW_MIN)
    }
}

fn format_badge_for_path(path: &str) -> &'static str {
    let extension = path.rsplit('.').next().unwrap_or_default();
    if cowork_office::slides::new_extension(extension).is_some() {
        "PPT"
    } else {
        "PPTX"
    }
}

fn slide_display_title(slide: &PresentationSlideData, idx: usize) -> String {
    slide
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Slide {}", idx + 1))
}

fn dispatch_reload_presentation(s: &mut AppState, workspace_id: &str, path: &str) {
    s.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: workspace_id.to_string(),
        path: path.to_string(),
    }));
}

/// A color from a slide, as the interface paints it.
pub(super) fn slide_color(c: cowork_office::render::Color) -> Color {
    let part = |v: u8| rune::color::srgb_decode(f32::from(v) / 255.0);
    Color {
        r: part(c.r),
        g: part(c.g),
        b: part(c.b),
        a: f32::from(c.a) / 255.0,
    }
}

pub(super) fn presentation_theme_sig(s: &AppState, t: &ThemeTokens) -> u64 {
    let mut h = DefaultHasher::new();
    (
        t.dark,
        t.accent.r.to_bits(),
        t.accent.g.to_bits(),
        t.accent.b.to_bits(),
        t.panel_bg.r.to_bits(),
        t.sidebar_bg.r.to_bits(),
        t.border_muted.a.to_bits(),
        s.effective_reduced_transparency(),
        s.effective_high_contrast(),
        s.effective_reduce_motion(),
        s.desktop_settings.motion_style,
        s.ui_scale.to_bits(),
    )
        .hash(&mut h);
    h.finish()
}

fn grid_cols_for_width(est_width: f32) -> usize {
    if est_width >= 880.0 {
        3
    } else if est_width >= 540.0 {
        2
    } else {
        1
    }
}

fn reveal_grid_slide(tx: &mut Tx, index: usize, grid_cols: usize) {
    let row = index / grid_cols.max(1);
    tx.scroll_into_view_in(
        "pptx-grid-scroll",
        format!("pptx-grid-row-{row}/pptx-grid-card-{index}"),
    );
}

#[allow(clippy::too_many_arguments)]
fn presentation_memo_version(
    s: &AppState,
    preview: &FilePreviewState,
    data: &PresentationPreviewData,
    active_idx: usize,
    compact: bool,
    est_w: f32,
    ready_gen: u64,
    theme_sig: u64,
) -> u64 {
    let mut h = DefaultHasher::new();
    (
        theme_sig,
        s.services.waker.is_some(),
        ready_gen,
        preview.workspace_id.as_str(),
        preview.path.as_str(),
        data.loading,
        data.rendering_mode.as_deref(),
    )
        .hash(&mut h);
    (
        data.warnings.as_slice(),
        data.error_kind.as_deref(),
        data.error_message.as_deref(),
        data.slides.len(),
        active_idx,
        matches!(
            s.preview_ui.presentation_layout,
            PresentationLayoutMode::Grid
        ),
        compact,
    )
        .hash(&mut h);
    match s.preview_ui.presentation_layout {
        PresentationLayoutMode::Deck => {
            let stage_est_w =
                (est_w - if compact { 0.0 } else { 156.0 } - 28.0).clamp(260.0, 960.0);
            ((stage_est_w / 16.0).round() as i32).hash(&mut h);
        }
        PresentationLayoutMode::Grid => {
            let cols = grid_cols_for_width(est_w);
            let card_w =
                ((est_w - 24.0 - 12.0 * (cols as f32 - 1.0)) / cols as f32 - 16.0).max(160.0);
            (cols, (card_w / 16.0).round() as i32).hash(&mut h);
        }
    }
    for slide in &data.slides {
        (
            slide.slide_index,
            slide.slide_id.as_deref(),
            slide.title.as_deref(),
            uri_fingerprint(&slide.png_base64),
            &slide.media,
        )
            .hash(&mut h);
    }
    h.finish()
}

/// Renders the read-only PowerPoint presentation preview body inside `inline-file-preview`.
pub fn render_presentation_preview(
    s: &AppState,
    preview: &FilePreviewState,
    data: &PresentationPreviewData,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let est_w = preview_width(s);
    let compact = est_w < 520.0;
    let total_slides = data.slides.len();
    let active_idx = if total_slides == 0 {
        0
    } else {
        s.preview_ui.active_slide.min(total_slides - 1)
    };
    let ready_gen = poll_pending_slide_visuals(s);
    let theme_sig = presentation_theme_sig(s, t);
    let version = presentation_memo_version(
        s, preview, data, active_idx, compact, est_w, ready_gen, theme_sig,
    );

    memo("pptx-preview-root", version, || {
        render_presentation_preview_inner(
            s, preview, data, active_idx, compact, est_w, theme_sig, k, t,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn render_presentation_preview_inner(
    s: &AppState,
    preview: &FilePreviewState,
    data: &PresentationPreviewData,
    active_idx: usize,
    compact: bool,
    est_w: f32,
    theme_sig: u64,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let total_slides = data.slides.len();
    let presentation_layout = s.preview_ui.presentation_layout;
    let grid_cols = grid_cols_for_width(est_w);
    let meta_bar = build_meta_bar(s, preview, data, compact, k, t);

    let mut root = col()
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .focusable(true)
        .on_layout_tx(move |s: &mut AppState, rect, tx| {
            let width = rect[2];
            if width <= 0.0 {
                tx.live_only();
                return;
            }
            let before = preview_width(s);
            s.preview_ui.presentation_width = Some(width);
            // A new strip axis or grid column count changes where the active
            // slide lives. Reveal it in the incoming layout, even when virtual.
            if total_slides > 0 && before != width {
                let selected = s.preview_ui.active_slide.min(total_slides - 1);
                match s.preview_ui.presentation_layout {
                    PresentationLayoutMode::Deck if (before < 520.0) != (width < 520.0) => {
                        tx.scroll_into_view_in(
                            "pptx-thumb-strip",
                            format!("pptx-thumb-{selected}"),
                        );
                    }
                    PresentationLayoutMode::Grid
                        if grid_cols_for_width(before) != grid_cols_for_width(width) =>
                    {
                        reveal_grid_slide(tx, selected, grid_cols_for_width(width));
                    }
                    _ => {}
                }
            }
            // Rebuild only for a layout change or a new raster size bucket.
            let bucket = |w: f32| (w < 520.0, grid_cols_for_width(w), (w / 16.0).round());
            if bucket(before) == bucket(width) {
                tx.live_only();
            } else {
                tx.instant();
            }
        })
        .on_key(move |s: &mut AppState, ev, tx| {
            if !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
                let handled = s
                    .preview_ui
                    .handle_presentation_key_tx(&ev.key, total_slides, tx);
                if handled && presentation_layout == PresentationLayoutMode::Grid {
                    reveal_grid_slide(tx, s.preview_ui.active_slide, grid_cols);
                }
                handled
            } else {
                false
            }
        })
        .child(meta_bar)
        .child(base::hairline(t));

    if !data.loading
        && data.error_message.is_none()
        && let Some(notice_banner) = build_notice_banner(data, t)
    {
        root = root.child(notice_banner).child(base::hairline(t));
    }

    let body = if data.loading {
        build_loading_view(k, t)
    } else if let Some(err) = data.error_message.as_deref() {
        build_error_view(preview, err, k, t)
    } else if data.slides.is_empty() {
        build_empty_view(k, t)
    } else {
        match s.preview_ui.presentation_layout {
            PresentationLayoutMode::Deck => build_deck_view(
                s,
                &data.slides,
                active_idx,
                compact,
                est_w,
                is_text_only_rendering_mode(data.rendering_mode.as_deref()),
                theme_sig,
                k,
                t,
            ),
            PresentationLayoutMode::Grid => {
                build_grid_view(s, &data.slides, est_w, theme_sig, k, t)
            }
        }
    };

    root.child(body)
}

fn build_meta_bar(
    s: &AppState,
    preview: &FilePreviewState,
    data: &PresentationPreviewData,
    compact: bool,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let summary = if data.loading {
        "Rendering slides…".to_string()
    } else if !data.slides.is_empty() {
        let count = data.slides.len();
        format!("{count} slide{}", if count == 1 { "" } else { "s" })
    } else {
        "Presentation".to_string()
    };

    let mut bar = row()
        .key("pptx-preview-meta")
        .w_full()
        .min_h(layout::PANE_HEADER_HEIGHT)
        .pl(layout::SPACE_LG)
        .pr(layout::SPACE_SM)
        .py(4.0)
        .gap(layout::SPACE_SM)
        .center_y()
        .child(icon(&ICON_PRESENTATION, layout::ICON_SM).color(t.text_muted))
        .child(base::soft_badge(k, t, format_badge_for_path(&preview.path)))
        .child(text(summary).font(t.body).color(t.text_muted).truncate())
        .child(
            text(preview.path.as_str())
                .font(t.ui_small)
                .color(t.text_faint)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );

    if !data.loading && data.error_message.is_none() && !data.slides.is_empty() {
        let layout = s.preview_ui.presentation_layout;
        let selected = if layout == PresentationLayoutMode::Deck {
            0
        } else {
            1
        };
        let total_slides = data.slides.len();
        let layout_picker = SegmentedControl::new(&["", ""], Some(selected))
            .label("Presentation layout")
            .icons(&[Some(&ICON_COLUMNS), Some(&ICON_LAYOUT_GRID)])
            .help(0, "Deck view")
            .help(1, "Grid view")
            .fit()
            .on_pick(move |s: &mut AppState, idx, tx| {
                let mode = if idx == 1 {
                    PresentationLayoutMode::Grid
                } else {
                    PresentationLayoutMode::Deck
                };
                let active = s.preview_ui.active_slide;
                let grid_cols = grid_cols_for_width(preview_width(s));
                s.preview_ui.set_presentation_layout(mode);
                s.preview_ui.select_slide(active, total_slides, tx);
                if mode == PresentationLayoutMode::Grid {
                    reveal_grid_slide(tx, active, grid_cols);
                }
            });
        let layout_picker = base::segmented_control(layout_picker, k);
        bar = bar.child(el().key("pptx-layout-picker").child(layout_picker));
    }

    let ws_id = preview.workspace_id.clone();
    let path = preview.path.clone();
    let refresh_btn = if compact {
        el().key("pptx-refresh-btn").child(
            ToolbarButton::new(&ICON_REFRESH_CW, "Refresh presentation")
                .help("Refresh presentation")
                .disabled(data.loading)
                .on_click(move |s: &mut AppState| {
                    dispatch_reload_presentation(s, &ws_id, &path);
                })
                .build(k, t),
        )
    } else {
        el().key("pptx-refresh-btn").child(
            base::secondary_button("Refresh")
                .icon(&ICON_REFRESH_CW)
                .control_size(ControlSize::Small)
                .disabled(data.loading)
                .on_press(move |s: &mut AppState| {
                    dispatch_reload_presentation(s, &ws_id, &path);
                })
                .build(k),
        )
    };

    bar.child(refresh_btn)
}

fn build_notice_banner(data: &PresentationPreviewData, t: &ThemeTokens) -> Option<El> {
    let (text_only, details) = data.notice_details();
    if !text_only && details.is_empty() {
        return None;
    }

    let title = if text_only {
        "Text-only preview"
    } else {
        "Preview warning"
    };

    let mut body = col()
        .gap(2.0)
        .grow(1.0)
        .min_w(0.0)
        .child(text(title).font(t.label).color(t.warning));

    if text_only {
        body = body.child(
            text("Images, charts, layout, and original styling are not shown. Long slide text may be shortened.")
                .font(t.caption)
                .color(t.text_muted)
                .wrap()
                .w_full(),
        );
    }
    if !details.is_empty() {
        body = body.child(
            text(details.join(" "))
                .font(t.caption)
                .color(t.text_muted)
                .wrap()
                .w_full(),
        );
    }

    Some(
        row()
            .key("pptx-preview-notice")
            .w_full()
            .px(layout::SPACE_LG)
            .py(layout::SPACE_SM)
            .gap(layout::SPACE_SM)
            .fill(t.warning.alpha(if t.dark { 0.14 } else { 0.10 }))
            .child(
                el().pt(2.0)
                    .child(icon(&chat_icons::ALERT, layout::ICON_SM).color(t.warning)),
            )
            .child(body),
    )
}

fn build_loading_view(k: &Kit, t: &ThemeTokens) -> El {
    el().key("pptx-preview-loading")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .center()
        .padding(20.0)
        .child(
            col()
                .items_center()
                .gap(8.0)
                .child(Spinner::new().size(20.0).color(t.accent).build(k))
                .child(
                    text("Rendering slides…")
                        .font(t.caption)
                        .color(t.text_muted),
                ),
        )
}

fn build_error_view(preview: &FilePreviewState, error_msg: &str, k: &Kit, t: &ThemeTokens) -> El {
    let ws_id = preview.workspace_id.clone();
    let path = preview.path.clone();

    el().key("pptx-preview-error")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .center()
        .padding(16.0)
        .child(
            el().max_w(420.0).child(
                EmptyState::new("Couldn’t render presentation")
                    .icon(&chat_icons::ALERT)
                    .subtitle(error_msg)
                    .action(
                        el().key("pptx-retry-btn").child(
                            base::secondary_button("Try again")
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut AppState| {
                                    dispatch_reload_presentation(s, &ws_id, &path);
                                })
                                .build(k),
                        ),
                    )
                    .build(k, t),
            ),
        )
}

fn build_empty_view(k: &Kit, t: &ThemeTokens) -> El {
    el().key("pptx-preview-empty")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .center()
        .padding(20.0)
        .child(
            EmptyState::new("No slides to preview.")
                .icon(&ICON_PRESENTATION)
                .build(k, t),
        )
}

pub(super) fn visual_aspect_ratio(visual: &DecodedSlideVisual) -> f32 {
    if let Some(px) = visual.pixels.as_ref()
        && let (w, h) = px.size()
        && w > 0
        && h > 0
    {
        return w as f32 / h as f32;
    }
    if let Some(ov) = visual.text_overlay.as_ref()
        && ov.view_w.is_finite()
        && ov.view_h.is_finite()
        && ov.view_w > 0.0
        && ov.view_h > 0.0
    {
        let ratio = ov.view_w / ov.view_h;
        if ratio.is_finite() && ratio > 0.0 {
            return ratio;
        }
    }
    16.0 / 9.0
}

fn render_svg_text_overlay(overlay: &SvgTextOverlay, fit_w_pt: f32, is_thumb: bool) -> El {
    let fit_w_pt = if fit_w_pt.is_finite() {
        fit_w_pt.max(0.0)
    } else {
        0.0
    };
    let view_w = if overlay.view_w.is_finite() {
        overlay.view_w.max(1.0)
    } else {
        1.0
    };
    let raw_scale = fit_w_pt / view_w;
    let scale = if raw_scale.is_finite() {
        raw_scale.max(0.05)
    } else {
        0.05
    };
    let max_pad = (fit_w_pt * 0.25).max(0.0);
    let min_pad = (if is_thumb { 5.0_f32 } else { 14.0_f32 }).min(max_pad);
    let min_font = if is_thumb {
        6.5
    } else if fit_w_pt < 280.0 {
        7.0
    } else {
        9.0
    };
    let max_font = if is_thumb { 9.5 } else { 24.0 };
    let mut cursor_pt = 0.0_f32;
    let mut layer = col()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .w_full()
        .h_full();

    let max_lines = if is_thumb { 6 } else { usize::MAX };
    for line in overlay.lines.iter().take(max_lines) {
        let raw_font = line.font_size_vb * scale;
        let font_pt = if raw_font.is_nan() {
            min_font
        } else {
            raw_font.clamp(min_font, max_font)
        };
        let raw_top = line.top_vb * scale;
        let target_top = if raw_top.is_finite() { raw_top } else { 0.0 };
        let gap_above = (target_top - cursor_pt).max(0.0);
        let raw_pad_x = line.x_vb * scale;
        let pad_x = if raw_pad_x.is_nan() {
            min_pad
        } else {
            raw_pad_x.clamp(min_pad, max_pad)
        };
        let style = TextStyle::new(font_pt, if line.bold { 600.0 } else { 400.0 });
        let content_w = (fit_w_pt - pad_x * 2.0).max(40.0);
        let approx_chars = (content_w / (font_pt * 0.52)).max(12.0);
        let est_lines = if is_thumb {
            1.0
        } else {
            (line.text.chars().count() as f32 / approx_chars)
                .ceil()
                .max(1.0)
        };

        let txt = text(line.text.as_str()).font(style).color(line.color);
        let txt = if is_thumb {
            txt.truncate().w_full()
        } else {
            txt.wrap().w_full()
        };

        layer = layer.child(el().w_full().pt(gap_above).pl(pad_x).pr(pad_x).child(txt));
        cursor_pt += gap_above + est_lines * font_pt * 1.25;
    }

    layer
}

pub(super) fn render_slide_frame_with_visual(
    visual: &DecodedSlideVisual,
    image_key: Option<&str>,
    fit_w_pt: f32,
    is_thumb: bool,
    t: &ThemeTokens,
) -> El {
    let mut frame = el()
        .w_full()
        .h_full()
        .radius(layout::RADIUS_SM)
        .border(1.0, t.border_muted)
        .clip_rounded(layout::RADIUS_SM)
        .fill(Color::WHITE);

    if let Some(key) = image_key {
        frame = frame.key(key);
    }

    if visual.pixels.is_none() && visual.text_overlay.is_none() {
        if visual.loading {
            return frame.fill(t.sidebar_bg).center().padding(8.0).child(
                text("Loading slide…")
                    .font(t.caption)
                    .color(t.text_faint)
                    .align(Align::Center)
                    .wrap()
                    .w_full(),
            );
        }
        return frame.fill(t.sidebar_bg).center().padding(8.0).child(
            text("Slide preview unavailable.")
                .font(t.caption)
                .color(t.text_muted)
                .align(Align::Center)
                .wrap()
                .w_full(),
        );
    }

    if let Some(px) = visual.pixels.as_ref() {
        frame = frame.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(px, SurfaceFit::Fit),
        );
    }
    if let Some(overlay) = visual.text_overlay.as_ref() {
        frame = frame.child(render_svg_text_overlay(overlay, fit_w_pt, is_thumb));
    }
    frame
}

fn render_slide_canvas_frame(
    s: &AppState,
    slide: &PresentationSlideData,
    decode_size_pt: f32,
    box_size: (f32, f32),
    is_thumb: bool,
    text_only_deck: bool,
    t: &ThemeTokens,
) -> El {
    let visual = decode_slide_visual(s, &slide.png_base64, decode_size_pt, text_only_deck);
    let ratio = visual_aspect_ratio(&visual);
    let raw_fit_w = box_size.0.min(box_size.1 * ratio);
    let fit_w_pt = if raw_fit_w.is_finite() {
        raw_fit_w.max(40.0)
    } else {
        40.0
    };
    el().aspect_fit(ratio).child(render_slide_frame_with_visual(
        &visual, None, fit_w_pt, is_thumb, t,
    ))
}

fn slide_number_pill(idx: usize, pad_x: f32, pad_y: f32, inset: f32, t: &ThemeTokens) -> El {
    el().pin(None, None, Some(inset), Some(inset))
        .px(pad_x)
        .py(pad_y)
        .radius(if inset >= 6.0 { 4.0 } else { 3.0 })
        .border(1.0, t.border_muted)
        .fill(t.popover_bg)
        .child(
            text(format!("{}", idx + 1))
                .font(t.caption)
                .color(t.text_muted),
        )
}

#[allow(clippy::too_many_arguments)]
fn build_memoized_thumbnail_tile(
    s: &AppState,
    k: &Kit,
    slide: &PresentationSlideData,
    idx: usize,
    total_slides: usize,
    active: bool,
    compact: bool,
    ready_gen: u64,
    text_only_deck: bool,
    theme_sig: u64,
    t: &ThemeTokens,
) -> El {
    let mut h = DefaultHasher::new();
    (
        idx,
        total_slides,
        active,
        compact,
        ready_gen,
        text_only_deck,
    )
        .hash(&mut h);
    let fp = uri_fingerprint(&slide.png_base64);
    (
        theme_sig,
        s.services.waker.is_some(),
        slide.slide_index,
        slide.slide_id.as_deref(),
        slide.title.as_deref(),
        fp,
    )
        .hash(&mut h);
    let key = format!("pptx-thumb-{idx}");
    let tile = memo(key.as_str(), h.finish(), || {
        build_thumbnail_tile(
            s,
            k,
            slide,
            idx,
            total_slides,
            active,
            compact,
            text_only_deck,
            t,
        )
    });
    if idx == s.preview_ui.active_slide.saturating_add(1) {
        PRESENTATION_IMAGE_CACHE
            .with_borrow_mut(|cache| cache.prepare_next_stage(fp, text_only_deck));
    }
    tile
}

#[allow(clippy::too_many_arguments)]
fn build_thumbnail_tile(
    s: &AppState,
    k: &Kit,
    slide: &PresentationSlideData,
    idx: usize,
    total_slides: usize,
    active: bool,
    compact: bool,
    text_only_deck: bool,
    t: &ThemeTokens,
) -> El {
    let border_col = if active { t.accent } else { t.border_muted };
    let bg_col = if active {
        t.accent.alpha(if t.dark { 0.16 } else { 0.08 })
    } else {
        t.panel_bg
    };

    let (tile_w, thumb_w_pt, thumb_h) = if compact {
        (Some(112.0), 102.0, 58.0)
    } else {
        (None, 130.0, 74.0)
    };

    let thumb_box = el()
        .w_full()
        .h(thumb_h)
        .center()
        .child(render_slide_canvas_frame(
            s,
            slide,
            THUMB_SIZE_PT,
            (thumb_w_pt, thumb_h),
            true,
            text_only_deck,
            t,
        ))
        .child(slide_number_pill(idx, 4.0, 1.0, 4.0, t));

    let title = slide_display_title(slide, idx);
    let motion = s.motion_tokens();
    let mut tile = col()
        .gap(4.0)
        .padding(5.0)
        .radius(layout::RADIUS_SM)
        .border(if active { 1.5 } else { 1.0 }, border_col)
        .fill(bg_col)
        .motion(motion.effects.fast)
        .frame_motion(rune::Anim::INSTANT)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(title.clone())
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.preview_ui.select_slide(idx, total_slides, tx);
        })
        .child(thumb_box)
        .child(
            text(title)
                .font(t.caption)
                .color(if active { t.text_base } else { t.text_muted })
                .truncate()
                .w_full(),
        );

    if let Some(w) = tile_w {
        tile = tile.w(w).shrink();
    } else {
        tile = tile.w_full();
    }
    motion.apply_tactile_press(k.interactive_with(tile, t.hover, t.pressed))
}

/// Play buttons over the video and sound of a slide. The editor plays them.
fn media_buttons(s: &AppState, slide: &PresentationSlideData, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    const SIDE: f32 = 34.0;
    let preview = s.active_file_preview.as_ref();
    if !preview.is_some_and(super::office::editable) {
        return Vec::new();
    }
    let buttons = slide.media.iter().map(|media| {
        let shape = media.shape_id.clone();
        let button = ToolbarButton::new(&super::office::PLAY, format!("Play {}", media.name))
            .on_click(move |s| super::office::play(s, &shape))
            .build(k, t)
            .key(format!("pptx-play-{}", media.shape_id));
        let share = |from: i32, size: i32| (from as f32 + size as f32 / 2.0) / 1000.0;
        let (x, y) = (
            share(media.left, media.width),
            share(media.top, media.height),
        );
        // A point in the middle of the shape holds the button, which has a size of its own.
        el().absolute_frac(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0))
            .size(0.0, 0.0)
            .child(
                el().absolute(-SIDE / 2.0, -SIDE / 2.0)
                    .size(SIDE, SIDE)
                    .center()
                    .radius(9.0)
                    .fill(t.panel_bg)
                    .border(1.0, t.border_muted)
                    .shadow(1.0, 6.0, t.scrim.alpha(0.2))
                    .child(button),
            )
    });
    buttons.collect()
}

#[allow(clippy::too_many_arguments)]
fn build_deck_view(
    s: &AppState,
    slides: &[PresentationSlideData],
    active_idx: usize,
    compact: bool,
    est_width: f32,
    text_only_deck: bool,
    theme_sig: u64,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let total = slides.len();
    let active_slide = &slides[active_idx];

    let tokens = *t;
    let kit = k.clone();
    fn thumb_key(_: &AppState, idx: usize) -> Cow<'_, str> {
        Cow::Owned(format!("pptx-thumb-{idx}"))
    }
    let tile = move |s: &AppState, idx: usize| {
        let Some(pres) = s
            .active_file_preview
            .as_ref()
            .and_then(|p| p.presentation.as_deref())
        else {
            return el().key(format!("pptx-thumb-{idx}"));
        };
        let Some(slide) = pres.slides.get(idx) else {
            return el().key(format!("pptx-thumb-{idx}"));
        };
        let total = pres.slides.len();
        build_memoized_thumbnail_tile(
            s,
            &kit,
            slide,
            idx,
            total,
            idx == s.preview_ui.active_slide.min(total - 1),
            compact,
            current_slide_ready_gen(),
            is_text_only_rendering_mode(pres.rendering_mode.as_deref()),
            theme_sig,
            &tokens,
        )
    };
    let thumb_items = if compact {
        let tiles = row()
            .key("pptx-thumb-strip-cols")
            .h_full()
            .gap(6.0)
            .center_y()
            .virtual_cols(total, 112.0, thumb_key, tile)
            .virtual_overscan(0.75, 0.25);
        row()
            .key("pptx-thumb-strip")
            .w_full()
            .h(98.0)
            .shrink()
            .px(8.0)
            .py(6.0)
            .fill(t.sidebar_bg)
            .scroll_x()
            .child(tiles)
            .scroll_bar_styled(ScrollBarStyle::from_kit(k).horizontal())
    } else {
        let rows_stack = col()
            .key("pptx-thumb-strip-rows")
            .w_full()
            .padding(8.0)
            .gap(6.0)
            .growth(s.motion_tokens().growth_spec())
            .virtual_rows(total, 108.0, thumb_key, tile);
        k.scroll_bar(
            col()
                .key("pptx-thumb-strip")
                .w(156.0)
                .h_full()
                .shrink()
                .min_h(0.0)
                .fill(t.sidebar_bg)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(12.0)
                .child(rows_stack),
        )
    };

    let stage_visual =
        decode_slide_visual(s, &active_slide.png_base64, STAGE_SIZE_PT, text_only_deck);
    let stage_ratio = visual_aspect_ratio(&stage_visual);
    let stage_est_w = (est_width - if compact { 0.0 } else { 156.0 } - 28.0).clamp(260.0, 960.0);

    let stage_card = el()
        .key("pptx-slide-stage")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .padding(14.0)
        .fill(if t.dark { t.app_bg } else { t.sidebar_bg })
        .center()
        .child(
            el().aspect_fit(stage_ratio)
                .child(render_slide_frame_with_visual(
                    &stage_visual,
                    Some("pptx-active-slide-image"),
                    stage_est_w,
                    false,
                    t,
                ))
                .children(media_buttons(s, active_slide, k, t)),
        );

    let prev_btn = el().key("pptx-prev-btn").child(
        IconButton::new(&ICON_CHEVRON_LEFT)
            .label("Previous slide")
            .help("Previous slide")
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::Ghost)
            .disabled(active_idx == 0)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.preview_ui.prev_slide(tx);
            })
            .build(k),
    );
    let next_btn = el().key("pptx-next-btn").child(
        IconButton::new(&chat_icons::CHEVRON_RIGHT)
            .label("Next slide")
            .help("Next slide")
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::Ghost)
            .disabled(active_idx + 1 >= total)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.preview_ui.next_slide(total, tx);
            })
            .build(k),
    );

    let nav_bar = row()
        .key("pptx-nav-bar")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .child(
            text(slide_display_title(active_slide, active_idx))
                .font(t.caption)
                .color(t.text_muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(prev_btn)
                .child(
                    el().key("pptx-slide-counter").min_w(44.0).center().child(
                        text(format!("{} / {}", active_idx + 1, total))
                            .font(t.caption)
                            .color(t.text_muted),
                    ),
                )
                .child(next_btn),
        );

    let main_pane = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .child(stage_card)
        .child(el().w_full().h(1.0).fill(t.border_muted))
        .child(nav_bar);

    if compact {
        col()
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .child(main_pane)
            .child(el().w_full().h(1.0).fill(t.border_muted))
            .child(thumb_items)
    } else {
        row()
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .child(thumb_items)
            .child(el().w(1.0).h_full().fill(t.border_muted))
            .child(main_pane)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_memoized_grid_card(
    s: &AppState,
    k: &Kit,
    slide: &PresentationSlideData,
    idx: usize,
    total: usize,
    active: bool,
    card_w: f32,
    ready_gen: u64,
    text_only_deck: bool,
    theme_sig: u64,
    t: &ThemeTokens,
) -> El {
    let mut h = DefaultHasher::new();
    (
        idx,
        total,
        active,
        (card_w / 16.0).round() as i32,
        ready_gen,
        text_only_deck,
    )
        .hash(&mut h);
    (
        theme_sig,
        s.services.waker.is_some(),
        slide.slide_index,
        slide.slide_id.as_deref(),
        slide.title.as_deref(),
        uri_fingerprint(&slide.png_base64),
    )
        .hash(&mut h);
    let key = format!("pptx-grid-card-{idx}");
    memo(key.as_str(), h.finish(), || {
        let border_col = if active { t.accent } else { t.border_muted };
        let bg_col = if active {
            t.accent.alpha(if t.dark { 0.14 } else { 0.06 })
        } else {
            t.sidebar_bg
        };

        let img_box = el()
            .w_full()
            .h(128.0)
            .center()
            .child(render_slide_canvas_frame(
                s,
                slide,
                320.0,
                (card_w, 128.0),
                false,
                text_only_deck,
                t,
            ))
            .child(slide_number_pill(idx, 5.0, 2.0, 6.0, t));

        let motion = s.motion_tokens();
        let card = col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(6.0)
            .padding(8.0)
            .radius(layout::RADIUS_MD)
            .border(if active { 1.5 } else { 1.0 }, border_col)
            .fill(bg_col)
            .motion(motion.effects.fast)
            .frame_motion(rune::Anim::INSTANT)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(slide_display_title(slide, idx))
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.preview_ui.select_slide(idx, total, tx);
                s.preview_ui
                    .set_presentation_layout(PresentationLayoutMode::Deck);
            })
            .child(img_box)
            .child(
                text(slide_display_title(slide, idx))
                    .font(t.caption)
                    .color(if active { t.text_base } else { t.text_muted })
                    .truncate()
                    .w_full(),
            );
        motion.apply_tactile_press(k.interactive_with(card, t.hover, t.pressed))
    })
}

fn build_grid_view(
    s: &AppState,
    slides: &[PresentationSlideData],
    est_width: f32,
    theme_sig: u64,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let total = slides.len();
    let cols = grid_cols_for_width(est_width);
    let row_count = total.div_ceil(cols);
    let card_w = ((est_width - 24.0 - 12.0 * (cols as f32 - 1.0)) / cols as f32 - 16.0).max(160.0);
    let tokens = *t;
    let kit = k.clone();

    let grid_rows = col()
        .key("pptx-grid-rows")
        .w_full()
        .padding(12.0)
        .gap(12.0)
        .growth(s.motion_tokens().growth_spec())
        .virtual_rows(
            row_count,
            174.0,
            |_: &AppState, row_idx| Cow::Owned(format!("pptx-grid-row-{row_idx}")),
            move |s: &AppState, row_idx| {
                let Some(pres) = s
                    .active_file_preview
                    .as_ref()
                    .and_then(|p| p.presentation.as_deref())
                else {
                    return row()
                        .key(format!("pptx-grid-row-{row_idx}"))
                        .w_full()
                        .gap(12.0);
                };
                let slides = pres.slides.as_slice();
                let live_total = slides.len();
                let live_active = s.preview_ui.active_slide.min(live_total.saturating_sub(1));
                let live_text_only = is_text_only_rendering_mode(pres.rendering_mode.as_deref());
                let live_ready_gen = current_slide_ready_gen();
                let start = row_idx * cols;
                let end = (start + cols).min(slides.len());
                let row_slice = slides.get(start..end).unwrap_or(&[]);
                let mut grid_row = row()
                    .key(format!("pptx-grid-row-{row_idx}"))
                    .w_full()
                    .gap(12.0);
                for (offset, slide) in row_slice.iter().enumerate() {
                    let idx = start + offset;
                    grid_row = grid_row.child(build_memoized_grid_card(
                        s,
                        &kit,
                        slide,
                        idx,
                        live_total,
                        idx == live_active,
                        card_w,
                        live_ready_gen,
                        live_text_only,
                        theme_sig,
                        &tokens,
                    ));
                }
                for _ in row_slice.len()..cols {
                    grid_row = grid_row.child(el().grow(1.0).shrink().min_w(0.0));
                }
                grid_row
            },
        );

    k.scroll_bar(
        col()
            .key("pptx-grid-scroll")
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(12.0)
            .child(grid_rows),
    )
}

#[cfg(test)]
mod slide_cache_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn template_slides_share_pixels_but_keep_their_own_text_and_styling() {
        let state = AppState::default();
        let slide = |label: &str, color: &str| {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 180"><style>rect {{fill:{color}}}</style><rect width="320" height="180"/><text x="12" y="32"><tspan>{label}</tspan></text></svg>"#
            );
            let uri = format!(
                "data:image/svg+xml;base64,{}",
                data_encoding::BASE64.encode(svg.as_bytes())
            );
            let visual = decode_slide_visual(&state, &uri, 220.0, false);
            let pixels = visual.pixels.expect("valid slide raster");
            let overlay = visual.text_overlay.expect("native slide labels");
            (pixels.signature(), overlay.lines[0].text.clone())
        };
        let (first, first_label) = slide("Cost &amp; time", "red");
        let (second, second_label) = slide("Résumé", "red");
        assert_eq!(first, second);
        assert_eq!(first_label, "Cost & time");
        assert_eq!(second_label, "Résumé");
        assert_ne!(first, slide("Résumé", "blue").0);
        assert!(svg_backdrop(b"<svg><text>bad").is_none());
        assert!(svg_backdrop(b"<svg><title>keep</title></svg>").is_none());
    }

    #[test]
    fn next_stage_reuses_the_prepared_raster_and_skips_shared_sizes() {
        let state = AppState::default();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 360"><rect width="640" height="360" fill="navy"/><text x="20" y="60">Review</text></svg>"#;
        let uri = format!(
            "data:image/svg+xml;base64,{}",
            data_encoding::BASE64.encode(svg.as_bytes())
        );
        let fp = uri_fingerprint(&uri);
        let thumb = decode_slide_visual(&state, &uri, THUMB_SIZE_PT, false)
            .pixels
            .unwrap();
        let prepared = PRESENTATION_IMAGE_CACHE.with_borrow_mut(|cache| {
            cache.prepare_next_stage(fp, true);
            assert!(cache.next_stage.is_none(), "text fallback shares one size");
            cache.prepare_next_stage(fp, false);
            cache.next_stage.as_ref().unwrap().1.clone()
        });
        let stage = decode_slide_visual(&state, &uri, STAGE_SIZE_PT, false)
            .pixels
            .unwrap();
        assert!(stage.size().0 > thumb.size().0);
        assert_eq!(stage.signature(), prepared.pixels().signature());
        PRESENTATION_IMAGE_CACHE.with_borrow_mut(|cache| {
            assert!(cache.next_stage.is_none(), "the stage consumed the request");
            cache.prepare_next_stage(fp, false);
            assert!(
                cache.next_stage.is_none(),
                "the full size is already cached"
            );
        });
    }

    #[test]
    fn async_slides_finish_once_and_reuse_both_pixels_and_failures() {
        let mut state = AppState::default();
        for (mime, bytes, valid) in [
            (
                "image/svg+xml",
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="320" height="180" fill="red"/></svg>"#,
                true,
            ),
            ("image/png", "invalid raster", false),
        ] {
            let (send, wake) = mpsc::channel();
            state.services.waker = Some(Arc::new(move || {
                let _ = send.send(());
            }));
            let encoded = data_encoding::BASE64.encode(bytes.as_bytes());
            let uri = format!("data:{mime};base64,{encoded}");
            let before = poll_pending_slide_visuals(&state);
            let first = decode_slide_visual(&state, &uri, 220.0, false);
            if first.loading {
                wake.recv_timeout(Duration::from_secs(5))
                    .expect("the pending slide must stay alive to wake the window");
                assert_ne!(poll_pending_slide_visuals(&state), before);
            }
            let finished = current_slide_ready_gen();
            for _ in 0..3 {
                let result = decode_slide_visual(&state, &uri, 220.0, false);
                assert!(!result.loading, "a completed slide must not restart");
                assert_eq!(result.pixels.is_some(), valid);
                assert_eq!(poll_pending_slide_visuals(&state), finished);
            }
        }
    }

    #[test]
    fn svg_text_overlay_guards_non_finite_viewbox_and_narrow_fit_widths() {
        for vb in [
            "0 0 inf 900",
            "0 0 NaN 900",
            "0 0 -inf 900",
            "inf 0 640 360",
        ] {
            let svg = format!(r#"<svg viewBox="{vb}"><text x="10" y="20">Hi</text></svg>"#);
            let overlay = extract_svg_text_overlay(svg.as_bytes()).expect("text overlay");
            assert_eq!(overlay.view_w, 1600.0);
            assert_eq!(overlay.view_h, 900.0);
        }

        let overlay = SvgTextOverlay {
            view_w: f32::NAN,
            view_h: 900.0,
            lines: vec![
                SvgTextLine {
                    text: "Title".into(),
                    x_vb: f32::NAN,
                    top_vb: f32::INFINITY,
                    font_size_vb: f32::NAN,
                    bold: true,
                    color: Color::WHITE,
                },
                SvgTextLine {
                    text: "Body".into(),
                    x_vb: f32::INFINITY,
                    top_vb: 40.0,
                    font_size_vb: 24.0,
                    bold: false,
                    color: Color::WHITE,
                },
            ],
        };
        for (fit_w, is_thumb) in [
            (10.0, false),
            (4.0, true),
            (0.0, false),
            (-5.0, true),
            (f32::NAN, false),
            (f32::INFINITY, false),
        ] {
            let _ = render_svg_text_overlay(&overlay, fit_w, is_thumb);
        }

        let default_ratio = 16.0 / 9.0;
        for (view_w, view_h) in [
            (f32::INFINITY, 100.0),
            (f32::MAX, f32::MIN_POSITIVE),
            (f32::MIN_POSITIVE, f32::MAX),
        ] {
            let visual = DecodedSlideVisual {
                text_overlay: Some(Arc::new(SvgTextOverlay {
                    view_w,
                    view_h,
                    lines: Vec::new(),
                })),
                ..DecodedSlideVisual::default()
            };
            assert_eq!(visual_aspect_ratio(&visual), default_ratio);
        }
    }
}
