//! Settings layer over [`crate::views::base`]: the page column, titled sections, stat tiles, the
//! operation banner, entity icons, confirmation dialogs, and the non-visual formatting and
//! targeting helpers shared by the settings pages.
//!
//! Rows, fields, selects, notices, empty states, switches, segmented controls, badges and
//! buttons come straight from the base (`SettingRow`, `FilledInput`, `filled_text_area`,
//! `filled_select`, `Banner`, `disclosure_button`, `settings_switch`, `status_badge`, ...); this
//! module only composes them.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine;
use rune::{Color, El, ImageCache, Pixels, col, el, row, text};
use rune_kit::{Dialog, Kit, SegmentedControl, Select};

use crate::actions::{Action, SettingsAction};
use crate::state::{AppState, DesktopSettings};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    Banner, SectionHeader, Tone, content_card, danger_button, filled_select, monogram_tile,
    primary_button, secondary_button, segmented_control, setting_group,
};

/// Maximum inner width of the Settings content column.
const SETTINGS_PAGE_MAX_WIDTH: f32 = 1040.0;

/// Vertical gap between the sections of a settings page.
const SETTINGS_SECTION_GAP: f32 = 28.0;

/// Centered vertical settings container (`max_w: 1040pt`).
pub fn settings_page(children: Vec<El>) -> El {
    col().w_full().items_center().child(
        col()
            .w_full()
            .max_w(SETTINGS_PAGE_MAX_WIDTH)
            .gap(SETTINGS_SECTION_GAP)
            .children(children),
    )
}

/// Keep every section accessible when equal-width tabs cannot fit in the pane.
#[allow(clippy::too_many_arguments)]
pub(super) fn settings_tabs(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
    key: &'static str,
    label: &'static str,
    labels: &[&'static str],
    active: usize,
    pick: impl Fn(&mut AppState, usize) + Clone + 'static,
) -> El {
    if s.shell_ui.layout_width() >= crate::views::shell::helpers::COMPACT_BREAKPOINT {
        return segmented_control(
            SegmentedControl::new(labels, Some(active))
                .label(label)
                .fit()
                .on_pick(move |s: &mut AppState, idx, _| pick(s, idx)),
            k,
        );
    }
    let choices = labels.to_vec();
    let select = Select::new(key, labels)
        .label(label)
        .current(labels.get(active).copied())
        .width(224.0)
        .open(s.settings_ui.open_select_key.as_deref() == Some(key))
        .on_toggle(move |s: &mut AppState| {
            let open = &mut s.settings_ui.open_select_key;
            *open = (open.as_deref() != Some(key)).then(|| key.to_owned());
        })
        .on_close(move |s: &mut AppState| {
            if s.settings_ui.open_select_key.as_deref() == Some(key) {
                s.settings_ui.open_select_key = None;
            }
        })
        .on_choose(move |s: &mut AppState, chosen, tx| {
            s.settings_ui.open_select_key = None;
            if let Some(idx) = choices.iter().position(|&choice| choice == chosen) {
                pick(s, idx);
                tx.settle();
            }
        });
    row()
        .min_w(0.0)
        .child(filled_select(s, select, k, t, overlays))
}

/// A titled group of settings rows: a [`SectionHeader`] (when titled) over a flat
/// [`setting_group`], so rows sit on the page divided by hairlines as in Claude's settings.
pub struct Section {
    title: Option<String>,
    description: Option<String>,
    action: Option<El>,
    rows: Vec<El>,
    fold_growth: Option<rune::GrowthSpec>,
}

impl Default for Section {
    fn default() -> Self {
        Self::new()
    }
}

impl Section {
    /// Creates an empty `Section` builder.
    pub fn new() -> Self {
        Self {
            title: None,
            description: None,
            action: None,
            rows: Vec::new(),
            fold_growth: None,
        }
    }

    /// Configures height growth animation on the section's row group (for foldable cards).
    pub fn growth(mut self, spec: rune::GrowthSpec) -> Self {
        self.fold_growth = Some(spec);
        self
    }

    /// Sets the section heading.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets muted guidance under the heading.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets an optional trailing header control (a secondary button, a count badge).
    pub fn action(mut self, action: El) -> Self {
        self.action = Some(action);
        self
    }

    /// Appends a single row/item to the group.
    pub fn child(mut self, row_el: El) -> Self {
        self.rows.push(row_el);
        self
    }

    /// Appends multiple rows/items to the group.
    pub fn children(mut self, items: impl IntoIterator<Item = El>) -> Self {
        self.rows.extend(items);
        self
    }

    /// Builds the header and the hairline-separated row group.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let mut out = col().w_full().min_w(0.0).gap(layout::SPACE_XS);
        let group_key = self
            .fold_growth
            .is_some()
            .then(|| {
                self.title
                    .as_deref()
                    .map(|title| format!("section-group-{title}"))
            })
            .flatten();
        if let Some(title) = self.title {
            let mut header = SectionHeader::new(title);
            if let Some(desc) = self.description {
                header = header.description(desc);
            }
            if let Some(action) = self.action {
                header = header.action(action);
            }
            out = out.child(header.build(k, t));
        } else if self.description.is_some() || self.action.is_some() {
            // Untitled group: the muted lead-in line (and action) without an empty heading.
            let mut header = row().w_full().min_w(0.0).items_end().gap(layout::SPACE_MD);
            if let Some(desc) = self.description {
                header = header.child(
                    text(desc)
                        .key("description")
                        .grow(1.0)
                        .min_w(0.0)
                        .font(t.body)
                        .color(t.text_muted)
                        .max_w(layout::SETTING_DESC_MAX_WIDTH)
                        .wrap(),
                );
            } else {
                header = header.child(el().grow(1.0));
            }
            if let Some(action) = self.action {
                header = header.child(row().key("action").shrink().center_y().child(action));
            }
            out = out.child(header);
        }
        let mut group = setting_group(t, self.rows);
        if let Some(spec) = self.fold_growth {
            if let Some(key) = group_key {
                group = group.key(key);
            }
            group = group.growth(spec);
        }
        out.child(group)
    }
}

/// Compact summary stat tile used on Usage, Providers, and Backups pages: an outlined content
/// card with a muted label over the value.
pub fn stat_tile(
    label: impl Into<String>,
    value: impl Into<String>,
    hint: Option<&str>,
    _k: &Kit,
    t: &ThemeTokens,
) -> El {
    let mut tile = col()
        .grow(1.0)
        .min_w(0.0)
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD)
        .gap(layout::SPACE_XS)
        .child(
            text(label.into())
                .font(t.label)
                .color(t.text_muted)
                .wrap_anywhere(),
        )
        .child(
            text(value.into())
                .font(rune::TextStyle::new(24.0, 550.0).lh(30.0))
                .color(t.text_base)
                .wrap_anywhere(),
        );

    if let Some(hint_text) = hint {
        tile = tile.child(
            text(hint_text)
                .font(t.caption)
                .color(t.text_muted)
                .wrap_anywhere(),
        );
    }
    content_card(t, tile)
}

/// Renders an inline spinner/error notice if `s.operations_by_key` tracks `op_key`.
pub fn operation_banner(s: &AppState, op_key: &str, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let op = s.operations_by_key.get(op_key)?;
    if let Some(err) = op.error.as_deref().filter(|msg| !msg.trim().is_empty()) {
        return Some(Banner::new(Tone::Danger, err).build(k, t));
    }
    if op.busy {
        return Some(Banner::new(Tone::Neutral, op.label.clone()).build(k, t));
    }
    None
}

/// Size preset for `entity_icon`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityIconSize {
    Xs,
    Sm,
    Md,
    Lg,
}

impl EntityIconSize {
    const fn points(self) -> f32 {
        match self {
            EntityIconSize::Xs => layout::ROW_ICON,
            EntityIconSize::Sm => 24.0,
            EntityIconSize::Md => layout::LIST_TILE,
            EntityIconSize::Lg => 40.0,
        }
    }
}

/// Computes deterministic palette index (`0..5`) matching Electron `entityIconPaletteClass`.
pub fn entity_palette_index(seed: &str) -> usize {
    let mut hash: i32 = 0;
    for unit in seed.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(unit as i32);
    }
    (hash.wrapping_abs() as usize) % 5
}

/// Derives up to two uppercase initials from a provider/plugin/skill/MCP name.
pub fn name_initials(name: &str) -> String {
    let initials: String = name
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '/')
        .filter(|part| !part.is_empty())
        .take(2)
        .filter_map(|part| part.chars().next())
        .map(|ch| ch.to_ascii_uppercase())
        .collect();
    if initials.is_empty() {
        "?".to_string()
    } else {
        initials
    }
}

const MAX_ENTITY_DECODED_CACHE: usize = 256;
const MAX_ENTITY_PIXELS_CACHE: usize = 256;
const MAX_TIMESTAMP_CACHE: usize = 512;

type DecodedEntityPayload = Arc<(String, Arc<[u8]>)>;
type DecodedEntityCache = HashMap<(u64, usize), Option<DecodedEntityPayload>>;

#[derive(Default)]
struct EntityImageCacheState {
    cache: Option<ImageCache>,
    has_real_waker: bool,
    decoded_data: DecodedEntityCache,
    remote_arcs: HashMap<(u64, u64, usize), Arc<[u8]>>,
    pixels: HashMap<(u64, usize, u32), Pixels>,
}

thread_local! {
    static ENTITY_IMAGE_CACHE: RefCell<EntityImageCacheState> =
        RefCell::new(EntityImageCacheState::default());
    static TIMESTAMP_FORMAT_CACHE: RefCell<HashMap<(i64, i32), String>> =
        RefCell::new(HashMap::new());
}

fn fast_bytes_hash(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.len().hash(&mut h);
    if bytes.len() <= 4096 {
        bytes.hash(&mut h);
    } else {
        bytes[..512].hash(&mut h);
        let mid = bytes.len() / 2;
        bytes[mid.saturating_sub(128)..(mid + 128).min(bytes.len())].hash(&mut h);
        bytes[bytes.len() - 512..].hash(&mut h);
    }
    h.finish()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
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

fn ensure_entity_image_cache<'a>(
    state: &'a mut EntityImageCacheState,
    s: &AppState,
) -> &'a mut ImageCache {
    if !state.has_real_waker
        && let Some(waker) = s.services.waker.clone()
    {
        state.cache = Some(ImageCache::new(waker));
        state.has_real_waker = true;
        state.pixels.clear();
    }
    state.cache.get_or_insert_with(|| {
        let waker = s.services.waker.clone().unwrap_or_else(|| Arc::new(|| {}));
        ImageCache::new(waker)
    })
}

fn decode_data_image(s: &AppState, src: &str, size_pt: f32) -> Option<Pixels> {
    let key = (fast_bytes_hash(src.as_bytes()), src.len());
    let px_key = (key.0, key.1, size_pt.to_bits());
    let sync_wait = s.services.waker.is_none();

    ENTITY_IMAGE_CACHE.with(|slot| {
        let mut state = slot.borrow_mut();
        let _ = ensure_entity_image_cache(&mut state, s);

        if let Some(px) = state.pixels.get(&px_key) {
            return Some(px.clone());
        }

        let decoded = if let Some(cached) = state.decoded_data.get(&key) {
            cached.clone()
        } else {
            let parsed = (|| {
                let payload = src
                    .get(..5)
                    .filter(|prefix| prefix.eq_ignore_ascii_case("data:"))
                    .and_then(|_| src.get(5..))?;
                let (meta, raw) = payload.split_once(',')?;
                let mime = meta.split(';').next().unwrap_or("image/png").trim();
                let is_base64 = meta
                    .split(';')
                    .skip(1)
                    .any(|p| p.trim().eq_ignore_ascii_case("base64"));
                let bytes = if is_base64 {
                    if raw.as_bytes().iter().any(u8::is_ascii_whitespace) {
                        let mut compact = Vec::with_capacity(raw.len());
                        for &b in raw.as_bytes() {
                            if !b.is_ascii_whitespace() {
                                compact.push(b);
                            }
                        }
                        base64::engine::general_purpose::STANDARD
                            .decode(&compact)
                            .ok()?
                    } else {
                        base64::engine::general_purpose::STANDARD
                            .decode(raw.as_bytes())
                            .ok()?
                    }
                } else if raw.contains('%') {
                    decode_percent_encoded_bytes(raw)
                } else {
                    raw.as_bytes().to_vec()
                };
                if bytes.is_empty() {
                    return None;
                }
                Some(Arc::new((mime.to_string(), Arc::<[u8]>::from(bytes))))
            })();
            if state.decoded_data.len() >= MAX_ENTITY_DECODED_CACHE {
                state.decoded_data.clear();
            }
            state.decoded_data.insert(key, parsed.clone());
            parsed
        }?;

        let cache = ensure_entity_image_cache(&mut state, s);
        let img = cache.load_mime(Arc::clone(&decoded.1), &decoded.0, size_pt, 2.0);
        if sync_wait && !img.is_ready() {
            let _ = img.wait();
        }
        if img.error().is_some() || !img.is_ready() {
            return None;
        }
        let px = img.pixels().clone();
        if state.pixels.len() >= MAX_ENTITY_PIXELS_CACHE {
            state.pixels.clear();
        }
        state.pixels.insert(px_key, px.clone());
        Some(px)
    })
}

fn lookup_cached_remote_image(s: &AppState, url: &str, size_pt: f32) -> Option<Pixels> {
    let (mime, bytes) = s.image_bytes_by_request.get(url)?;
    let mime = mime.as_deref().unwrap_or("image/png");
    let url_hash = fast_bytes_hash(url.as_bytes());
    let bytes_hash = fast_bytes_hash(bytes.as_slice());
    let combined_hash = url_hash ^ bytes_hash.rotate_left(17);
    let px_key = (combined_hash, bytes.len(), size_pt.to_bits());
    let arc_key = (url_hash, bytes_hash, bytes.len());
    let sync_wait = s.services.waker.is_none();

    ENTITY_IMAGE_CACHE.with(|slot| {
        let mut state = slot.borrow_mut();
        let _ = ensure_entity_image_cache(&mut state, s);

        if let Some(px) = state.pixels.get(&px_key) {
            return Some(px.clone());
        }

        let arc_bytes = if let Some(cached) = state.remote_arcs.get(&arc_key) {
            Arc::clone(cached)
        } else {
            if state.remote_arcs.len() >= MAX_ENTITY_DECODED_CACHE {
                state.remote_arcs.clear();
            }
            let shared = Arc::<[u8]>::from(bytes.as_slice());
            state.remote_arcs.insert(arc_key, Arc::clone(&shared));
            shared
        };

        let cache = ensure_entity_image_cache(&mut state, s);
        let img = cache.load_mime(arc_bytes, mime, size_pt, 2.0);
        if sync_wait && !img.is_ready() {
            let _ = img.wait();
        }
        if img.error().is_some() || !img.is_ready() {
            return None;
        }
        let px = img.pixels().clone();
        if state.pixels.len() >= MAX_ENTITY_PIXELS_CACHE {
            state.pixels.clear();
        }
        state.pixels.insert(px_key, px.clone());
        Some(px)
    })
}

/// Icon badge for providers, plugins, skills, and MCP servers: decodes `data:`
/// URIs or fetched remote image bytes when available, renders short emoji glyphs
/// directly, and otherwise draws a hash-tinted initials avatar.
pub fn entity_icon(
    s: &AppState,
    src: Option<&str>,
    name: &str,
    size: EntityIconSize,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let dim = size.points();
    let radius = if size == EntityIconSize::Xs {
        5.0
    } else {
        layout::RADIUS_MD
    };
    let trimmed = src.map(str::trim).unwrap_or("");
    if trimmed
        .get(..11)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:image/"))
        && let Some(px) = decode_data_image(s, trimmed, dim)
    {
        return el()
            .size(dim, dim)
            .radius(radius)
            .clip_rounded(radius)
            .fill(t.panel_bg)
            .border(1.0, t.border_muted)
            .pixels(&px)
            .shrink();
    }
    if (trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://")))
        && let Some(px) = lookup_cached_remote_image(s, trimmed, dim)
    {
        return el()
            .size(dim, dim)
            .radius(radius)
            .clip_rounded(radius)
            .fill(t.panel_bg)
            .border(1.0, t.border_muted)
            .pixels(&px)
            .shrink();
    }

    let char_count = trimmed.chars().count();
    if !trimmed.is_empty() && !trimmed.contains("://") && char_count <= 3 {
        let emoji_style = match size {
            EntityIconSize::Lg => t.title,
            _ => t.body_lg,
        };
        return el()
            .size(dim, dim)
            .radius(layout::RADIUS_MD)
            .center()
            .shrink()
            .child(text(trimmed).font(emoji_style).color(t.text_base));
    }

    // Borderless soft tiles (the base `ListRow` look): the neutral wash, or a light wash of a
    // hash-picked tone so neighbouring providers stay distinguishable.
    let (bg, fg): (Color, Color) = match entity_palette_index(name) {
        0 => (t.fill_soft, t.text_muted),
        1 => (k.alpha(t.accent, 0.12), t.accent),
        2 => (k.alpha(t.info, 0.12), t.info),
        3 => (k.alpha(t.warning, 0.12), t.warning),
        _ => (k.alpha(t.search_badges[0], 0.12), t.search_badges[0]),
    };
    let initials = name_initials(name);
    let font = match size {
        EntityIconSize::Xs => {
            if initials.chars().count() > 1 {
                rune::TextStyle::new(9.5, 600.0).lh(12.0)
            } else {
                rune::TextStyle::new(11.0, 600.0).lh(14.0)
            }
        }
        EntityIconSize::Lg => k.ty.ui_medium,
        _ => t.ui_small,
    };

    let mut tile = monogram_tile(t, dim, text(initials).font(font).color(fg)).fill(bg);
    if size == EntityIconSize::Xs {
        tile = tile.radius(radius);
    }
    tile
}

/// Normalized workspace management target with `one_off_chat` folders collapsed
/// into a single `Chats` bucket matching Electron's settings scope rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagementTarget {
    pub id: String,
    pub label: String,
    pub path: String,
    pub is_chats: bool,
}

/// Disambiguates duplicate workspace/target picker labels so every target in a `Select` control
/// has a strictly unique label (handling duplicate folder basenames as well as a project named
/// `"Chats"` colliding with the standalone `"Chats"` target).
pub(crate) fn disambiguate_target_labels(targets: &mut [ManagementTarget]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for target in targets.iter() {
        *counts.entry(target.label.clone()).or_insert(0) += 1;
    }
    if counts.values().all(|&c| c <= 1) {
        return;
    }

    // First pass: qualify colliding entries with parent directory (or "Standalone" for Chats).
    let mut qualified: Vec<String> = Vec::with_capacity(targets.len());
    for target in targets.iter() {
        if counts.get(&target.label).copied().unwrap_or(0) <= 1 {
            qualified.push(target.label.clone());
            continue;
        }
        if target.is_chats {
            qualified.push("Chats (Standalone)".to_string());
        } else {
            let parent = std::path::Path::new(&target.path)
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(parent_name) = parent {
                qualified.push(format!("{} ({parent_name})", target.label));
            } else if !target.path.trim().is_empty() {
                qualified.push(format!("{} ({})", target.label, target.path.trim()));
            } else {
                qualified.push(target.label.clone());
            }
        }
    }

    // Second pass: if parent-qualified labels still collide, fall back to full path.
    let mut qualified_counts: HashMap<String, usize> = HashMap::new();
    for q in &qualified {
        *qualified_counts.entry(q.clone()).or_insert(0) += 1;
    }
    for (idx, target) in targets.iter().enumerate() {
        if qualified_counts.get(&qualified[idx]).copied().unwrap_or(0) > 1
            && !target.is_chats
            && !target.path.trim().is_empty()
        {
            qualified[idx] = format!("{} ({})", target.label, target.path.trim());
        }
    }

    // Final uniqueness pass: guarantee zero duplicate labels even if paths match identically.
    let mut seen: HashSet<String> = HashSet::with_capacity(targets.len());
    for (idx, target) in targets.iter_mut().enumerate() {
        let base = qualified[idx].clone();
        if seen.insert(base.clone()) {
            target.label = base;
        } else {
            let mut n = 2usize;
            loop {
                let candidate = format!("{base} ({n})");
                if seen.insert(candidate.clone()) {
                    target.label = candidate;
                    break;
                }
                n += 1;
            }
        }
    }
}

/// Returns active management targets sorted with non-archived folders, collapsing
/// all non-archived `one_off_chat` workspaces into a single `"Chats"` target.
pub fn management_targets(s: &AppState) -> Vec<ManagementTarget> {
    let mut targets = Vec::new();
    let mut chats_target: Option<ManagementTarget> = None;

    for ws in &s.workspaces {
        if ws.archived {
            continue;
        }
        if ws.one_off_chat {
            if chats_target.is_none() {
                chats_target = Some(ManagementTarget {
                    id: ws.id.clone(),
                    label: "Chats".to_string(),
                    path: ws.path.clone(),
                    is_chats: true,
                });
            }
            continue;
        }
        targets.push(ManagementTarget {
            id: ws.id.clone(),
            label: if ws.name.trim().is_empty() {
                ws.path.clone()
            } else {
                ws.name.clone()
            },
            path: ws.path.clone(),
            is_chats: false,
        });
    }

    if let Some(chats) = chats_target {
        targets.push(chats);
    }
    disambiguate_target_labels(&mut targets);
    targets
}

/// Matches a workspace ID to its display [`ManagementTarget`], mapping any
/// non-archived standalone (`one_off_chat`) workspace onto the grouped
/// `"Chats"` target instead of falling back to an unrelated project.
pub fn match_management_target<'a>(
    s: &AppState,
    targets: &'a [ManagementTarget],
    workspace_id: &str,
) -> Option<&'a ManagementTarget> {
    if let Some(target) = targets.iter().find(|entry| entry.id == workspace_id) {
        return Some(target);
    }
    if s.workspaces
        .iter()
        .any(|ws| ws.id == workspace_id && !ws.archived && ws.one_off_chat)
    {
        return targets.iter().find(|entry| entry.is_chats);
    }
    None
}

/// Resolves an optional workspace ID to its display [`ManagementTarget`],
/// resolving any standalone (`one_off_chat`) workspace to the grouped
/// `"Chats"` target before falling back to the first available target.
pub fn find_management_target<'a>(
    s: &AppState,
    targets: &'a [ManagementTarget],
    workspace_id: Option<&str>,
) -> Option<&'a ManagementTarget> {
    workspace_id
        .and_then(|id| match_management_target(s, targets, id))
        .or_else(|| targets.first())
}

/// Label of the active workspace shown in the settings nav header when
/// `per_workspace_settings` is enabled.
pub fn active_workspace_banner_label(s: &AppState) -> Option<String> {
    if !s.desktop_settings.per_workspace_settings {
        return None;
    }
    let active_id = s.active_workspace_id.as_deref()?;
    let ws = s.workspaces.iter().find(|w| w.id == active_id)?;
    if ws.one_off_chat {
        Some("Chats".to_string())
    } else if ws.name.trim().is_empty() {
        Some(ws.path.clone())
    } else {
        Some(ws.name.clone())
    }
}

/// Applies a mutation to a cloned `DesktopSettings` and dispatches
/// `SettingsAction::UpdateDesktopSettings`.
pub fn update_desktop_settings(s: &mut AppState, mutate: impl FnOnce(&mut DesktopSettings)) {
    let mut next = s.desktop_settings.clone();
    mutate(&mut next);
    s.dispatch(Action::Settings(SettingsAction::UpdateDesktopSettings(
        next,
    )));
}

/// Configuration for a confirmation modal rendered via `rune_kit::Dialog` (themed as the base
/// dialog sheet: `RADIUS_XL`, overlay elevation).
pub struct ConfirmDialogSpec {
    pub key: &'static str,
    pub open: bool,
    pub title: &'static str,
    pub description: String,
    pub confirm_label: &'static str,
    pub danger: bool,
}

/// Mounts a modal confirmation dialog into `overlays` when `spec.open` is true: muted body copy,
/// then a secondary "Cancel" and the confirm action (danger or primary).
pub fn confirm_dialog(
    spec: ConfirmDialogSpec,
    on_cancel: impl Fn(&mut AppState) + 'static,
    on_confirm: impl Fn(&mut AppState) + 'static,
    k: &Kit,
    overlays: &mut Vec<El>,
) {
    if !spec.open {
        return;
    }
    confirm_dialog_inner(spec, Rc::new(on_cancel), Rc::new(on_confirm), k, overlays);
}

fn confirm_dialog_inner(
    spec: ConfirmDialogSpec,
    cancel_cb: Rc<dyn Fn(&mut AppState)>,
    confirm_cb: Rc<dyn Fn(&mut AppState)>,
    k: &Kit,
    overlays: &mut Vec<El>,
) {
    let cancel_for_btn = cancel_cb.clone();

    let confirm = if spec.danger {
        danger_button(spec.confirm_label)
    } else {
        primary_button(spec.confirm_label)
    };
    let footer = row()
        .w_full()
        .justify_end()
        .gap(layout::SPACE_SM)
        .pt(layout::SPACE_SM)
        .child(
            secondary_button("Cancel")
                .on_press(move |s: &mut AppState| {
                    cancel_for_btn(s);
                })
                .build(k),
        )
        .child(
            confirm
                .on_press(move |s: &mut AppState| {
                    confirm_cb(s);
                })
                .build(k)
                .key(format!("{}-confirm", spec.key)),
        );

    Dialog::new(spec.key, spec.title)
        .open(spec.open)
        .width(440.0)
        .fit()
        .on_close(move |s: &mut AppState| {
            cancel_cb(s);
        })
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(20.0)
                .pb(20.0)
                .gap(layout::SPACE_MD)
                .child(
                    text(spec.description)
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .wrap(),
                )
                .child(footer),
        )
        .build(k, overlays);
}

/// Formats a byte count into human-friendly units (`B`, `KB`, `MB`, `GB`).
pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Zero-allocation ASCII case-insensitive substring check matching
/// `haystack.to_ascii_lowercase().contains(needle_lower)` where `needle_lower`
/// is already ASCII-lowercased.
#[inline]
pub(crate) fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    let first = nb[0];
    let first_upper = first.to_ascii_uppercase();
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        let b = hb[i];
        if (b == first || b == first_upper) && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return true;
        }
        i += 1;
    }
    false
}

/// Zero-allocation ASCII case-insensitive lexicographical comparison for sort comparators.
#[inline]
pub(crate) fn cmp_ascii_ci(a: &str, b: &str) -> Ordering {
    for (&ab, &bb) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
        let ord = ab.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Stable hash of visual theme tokens + scale for `rune::memo` keys in Settings views.
pub(crate) fn theme_memo_sig(s: &AppState, t: &ThemeTokens) -> u64 {
    let mut h = DefaultHasher::new();
    (
        t.dark,
        t.accent.r.to_bits(),
        t.accent.g.to_bits(),
        t.accent.b.to_bits(),
        t.panel_bg.r.to_bits(),
        t.card_bg.r.to_bits(),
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

/// Formats a Unix timestamp in seconds or milliseconds into local `YYYY-MM-DD HH:MM`.
///
/// Results are cached per minute bucket in thread-local storage to avoid repeated
/// `chrono::Local` conversions across table/list rows every frame.
pub fn format_timestamp_friendly(ts: i64) -> String {
    if ts <= 0 {
        return "—".to_string();
    }
    let secs = if ts > 1_000_000_000_000 {
        ts / 1000
    } else {
        ts
    };
    let minute_bucket = secs.div_euclid(60);
    let tz_offset_secs = chrono::Local::now().offset().local_minus_utc();
    let cache_key = (minute_bucket, tz_offset_secs);
    TIMESTAMP_FORMAT_CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        if let Some(existing) = cache.get(&cache_key) {
            return existing.clone();
        }
        let formatted = match chrono::DateTime::from_timestamp(minute_bucket * 60, 0) {
            Some(utc) => utc
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            None => return "—".to_string(),
        };
        if cache.len() >= MAX_TIMESTAMP_CACHE {
            cache.clear();
        }
        cache.insert(cache_key, formatted.clone());
        formatted
    })
}
