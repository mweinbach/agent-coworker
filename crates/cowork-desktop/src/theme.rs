//! Cowork desktop design tokens and `rune_kit::Kit` construction.
//!
//! Ported from `apps/desktop/src/styles/tokens/base.css`,
//! `apps/desktop/src/styles/tokens/platform.css`, and
//! `apps/desktop/src/styles/tokens/theme-bridge.css`.

use std::cell::RefCell;

use rune::{Color, TextStyle};
use rune_kit::{
    ButtonMetrics, BySize, CheckboxColors, DialogMetrics, FieldMetrics, IconButtonMetrics, Kit,
    MenuMetrics, PaletteSeed, PopoverMetrics, PopupRowMetrics, SegmentedMetrics, SwitchLook,
    SwitchMetrics, TextAreaMetrics,
};
use serde::{Deserialize, Serialize};

use crate::motion::{MotionStyle, MotionTokens};

/// User theme preference persisted with desktop settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    /// Resolves whether dark mode is active given the OS appearance.
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            ThemePreference::System => system_dark,
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
        }
    }
}

/// User-selectable warm accent palette persisted with desktop settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccentPalette {
    KhakiSand,
    OchreAmber,
    #[default]
    BurntOrange,
}

impl AccentPalette {
    /// All candidate accent palettes in Settings display order.
    pub const ALL: [AccentPalette; 3] = [
        AccentPalette::KhakiSand,
        AccentPalette::OchreAmber,
        AccentPalette::BurntOrange,
    ];

    /// Stable kebab-case identifier used for persistence and CLI overrides.
    pub const fn id(self) -> &'static str {
        match self {
            AccentPalette::KhakiSand => "khaki-sand",
            AccentPalette::OchreAmber => "ochre-amber",
            AccentPalette::BurntOrange => "burnt-orange",
        }
    }

    /// Human-facing label shown in Settings.
    pub const fn label(self) -> &'static str {
        match self {
            AccentPalette::KhakiSand => "Khaki Sand",
            AccentPalette::OchreAmber => "Ochre Amber",
            AccentPalette::BurntOrange => "Burnt Orange",
        }
    }

    /// Short description of the palette tone.
    pub const fn description(self) -> &'static str {
        match self {
            AccentPalette::KhakiSand => "Warm limestone and muted brass sand.",
            AccentPalette::OchreAmber => "Burnished golden ochre and warm amber.",
            AccentPalette::BurntOrange => "Muted terracotta and warm burnt orange.",
        }
    }

    /// Parses a palette id or alias (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "khaki-sand" | "khaki_sand" | "khaki" | "sand" => Some(Self::KhakiSand),
            "ochre-amber" | "ochre_amber" | "ochre" | "amber" => Some(Self::OchreAmber),
            "burnt-orange" | "burnt_orange" | "terracotta" | "orange" => Some(Self::BurntOrange),
            _ => None,
        }
    }
}

/// Accent token set for a single `(AccentPalette, dark, high_contrast)` configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccentTokenSet {
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub accent_on: Color,
    pub accent_soft: Color,
    pub focus_ring: Color,
    pub cta_bg: Color,
    pub cta_hover: Color,
    pub cta_pressed: Color,
    pub cta_on: Color,
    pub send_bg: Color,
    pub send_hover: Color,
    pub send_on: Color,
    /// Straight-alpha overlays painted by `rune_kit` (`contrast_hover`, `contrast_pressed`, `submit_hover`).
    pub hover_overlay: Color,
    pub pressed_overlay: Color,
}

/// Serif families tried, in order, for the landing greeting before falling back to the sans slot:
/// macOS ships Charter and New York-adjacent Iowan; Windows and most Linux installs have Georgia.
pub const DISPLAY_SERIF_FAMILIES: &str = "Charter, Iowan Old Style, Georgia, Times New Roman";

/// Standard spacing and layout constants used across views.
pub mod layout {
    pub const TITLEBAR_HEIGHT: f32 = 38.0;
    /// Main window toolbar band (traffic lights, sidebar toggle, nav, title, actions).
    pub const SHELL_TOOLBAR_HEIGHT: f32 = 40.0;
    /// How much of the sidebar's tint sits over the native vibrancy material: high enough to
    /// keep text legible and the look restrained, low enough that the desktop shows through.
    pub const SIDEBAR_TINT_ALPHA_LIGHT: f32 = 0.82;
    pub const SIDEBAR_TINT_ALPHA_DARK: f32 = 0.84;
    pub const SIDEBAR_DEFAULT_WIDTH: f32 = 268.0;
    pub const SIDEBAR_MIN_WIDTH: f32 = 210.0;
    pub const SIDEBAR_MAX_WIDTH: f32 = 420.0;
    pub const CONTEXT_SIDEBAR_DEFAULT_WIDTH: f32 = 340.0;
    pub const CONTEXT_SIDEBAR_MIN_WIDTH: f32 = 260.0;
    pub const CONTEXT_SIDEBAR_MAX_WIDTH: f32 = 520.0;

    pub const SPACE_XS: f32 = 4.0;
    pub const SPACE_SM: f32 = 8.0;
    pub const SPACE_MD: f32 = 12.0;
    pub const SPACE_LG: f32 = 16.0;
    pub const SPACE_XL: f32 = 24.0;

    pub const RADIUS_XS: f32 = 4.0;
    pub const RADIUS_SM: f32 = 6.0;
    pub const RADIUS_MD: f32 = 8.0;
    pub const RADIUS_BASE: f32 = 10.0;
    pub const RADIUS_LG: f32 = 12.0;
    /// Menus, popovers and the settings shell's floating panels.
    pub const RADIUS_POPOVER: f32 = 14.0;
    /// Dialogs and other large floating sheets.
    pub const RADIUS_XL: f32 = 16.0;
    /// The message composer's input bar.
    pub const RADIUS_COMPOSER: f32 = 14.0;
    pub const RADIUS_PILL: f32 = 9999.0;

    /// The chat transcript's content column: rows are at most this wide, centred inside
    /// `TRANSCRIPT_PX` of side padding. The composer bar shares the column so their edges line up.
    pub const TRANSCRIPT_MAX_WIDTH: f32 = 768.0;
    pub const TRANSCRIPT_PX: f32 = 24.0;
    /// Space under the last transcript row, the only gap between the conversation and the bar.
    pub const TRANSCRIPT_BOTTOM_GAP: f32 = 10.0;

    /// Insets for the message and the trailing action in the composer.
    pub const COMPOSER_BAR_PL: f32 = 16.0;
    pub const COMPOSER_BAR_PR: f32 = 10.0;
    /// Lines of text the bar grows to before it scrolls (`auto_grow`'s cap).
    pub const COMPOSER_MAX_LINES: usize = 8;
    /// The quiet text triggers in that row.
    pub const COMPOSER_TRIGGER_HEIGHT: f32 = 24.0;
    pub const COMPOSER_TRIGGER_PX: f32 = 6.0;
    /// Narrowest a long model name truncates to before the row runs out of room.
    pub const COMPOSER_MODEL_LABEL_MIN_WIDTH: f32 = 56.0;
    /// Widest the model name grows before it truncates.
    pub const COMPOSER_MODEL_LABEL_MAX_WIDTH: f32 = 200.0;
    /// Space under the composer at the bottom of the window.
    pub const COMPOSER_DOCK_PB: f32 = 10.0;

    /// Height of a navigation or menu row (sidebar items, popover rows, settings nav).
    pub const NAV_ROW_HEIGHT: f32 = 32.0;
    /// Padding around the rows inside a menu or popover.
    pub const MENU_PADDING: f32 = 6.0;

    // ---- Base primitive metrics (`views/base`). One UI text size (14 pt); hierarchy comes
    // from ink (base / muted / faint) and medium weight on headings only.

    /// Leading icon size in nav rows, menu rows and list rows.
    pub const ROW_ICON: f32 = 18.0;
    /// Small glyphs: chevrons, checks, field icons, trailing marks.
    pub const ICON_SM: f32 = 16.0;
    /// Space between a row's leading icon and its label.
    pub const ROW_GAP: f32 = 10.0;
    /// Horizontal padding inside nav rows and menu rows.
    pub const ROW_PX: f32 = 10.0;
    /// Each nesting level of a nav row indents this far.
    pub const NAV_INDENT: f32 = 16.0;
    /// A menu row with a muted second line ("Auto" / "Chooses based on repository").
    pub const MENU_ROW_TWO_LINE_HEIGHT: f32 = 44.0;
    /// Narrowest a menu card gets.
    pub const MENU_MIN_WIDTH: f32 = 220.0;
    /// Space above and below a menu's hairline separator.
    pub const MENU_SEPARATOR_GAP: f32 = 6.0;
    /// Height of the search line at the top of a menu (ref: "Search environments").
    pub const MENU_SEARCH_HEIGHT: f32 = 40.0;

    /// Regular push button height (the kit's `ControlSize::Regular`).
    pub const BUTTON_HEIGHT: f32 = 30.0;
    /// Square toolbar icon button (the kit's `ControlSize::Large` icon button).
    pub const TOOLBAR_BUTTON_SIZE: f32 = 28.0;
    /// Text fields, search fields and select triggers.
    pub const FIELD_HEIGHT: f32 = 32.0;
    /// Text inset inside a filled field.
    pub const FIELD_PX: f32 = 10.0;
    /// Focus ring width on filled fields.
    pub const FOCUS_RING_WIDTH: f32 = 1.5;

    /// Settings switch track (the kit's `ControlSize::Mini` switch).
    pub const SWITCH_TRACK_WIDTH: f32 = 36.0;
    pub const SWITCH_TRACK_HEIGHT: f32 = 20.0;
    pub const SWITCH_KNOB: f32 = 16.0;
    pub const SWITCH_INSET: f32 = 2.0;

    /// Segmented control height, groove radius and pill inset.
    pub const SEGMENTED_HEIGHT: f32 = 30.0;
    pub const RADIUS_SEGMENTED: f32 = 9.0;
    pub const SEGMENTED_INSET: f32 = 3.0;
    pub const SEGMENTED_PX: f32 = 14.0;

    /// Soft badge ("Beta", "Local only") height and side padding; corners are `RADIUS_SM`.
    pub const BADGE_HEIGHT: f32 = 20.0;
    pub const BADGE_PX: f32 = 7.0;
    /// Round status dot (unread, attention, connected).
    pub const STATUS_DOT: f32 = 7.0;
    /// Small round avatar in nav rows and footers.
    pub const AVATAR_SM: f32 = 20.0;

    /// Vertical padding of a setting row; descriptions wrap at `SETTING_DESC_MAX_WIDTH`.
    pub const SETTING_ROW_PY: f32 = 16.0;
    pub const SETTING_DESC_MAX_WIDTH: f32 = 580.0;
    /// Vertical padding of a list row (provider list, plugin list).
    pub const LIST_ROW_PY: f32 = 12.0;
    /// Leading tile in a list row.
    pub const LIST_TILE: f32 = 32.0;

    /// Pane header band (title + trailing icon buttons).
    pub const PANE_HEADER_HEIGHT: f32 = 40.0;
    /// Empty state icon and the gap between its lines.
    pub const EMPTY_ICON: f32 = 24.0;
    pub const EMPTY_GAP: f32 = 8.0;
    /// Preview band on top of a tile card ("Recent artifacts").
    pub const TILE_PREVIEW_HEIGHT: f32 = 96.0;
}

/// Complete semantic color and typography tokens for Cowork desktop views.
#[derive(Clone, Copy, Debug)]
pub struct ThemeTokens {
    pub dark: bool,
    pub app_bg: Color,
    pub sidebar_bg: Color,
    pub panel_bg: Color,
    pub elevated_bg: Color,
    pub card_bg: Color,
    pub popover_bg: Color,
    pub input_bg: Color,
    pub glass_bg: Color,
    pub glass_hover: Color,
    pub glass_active: Color,
    pub glass_border: Color,
    pub text_base: Color,
    pub text_muted: Color,
    pub text_faint: Color,
    pub primary_fg: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub accent_on: Color,
    pub accent_soft: Color,
    pub cta_bg: Color,
    pub cta_hover: Color,
    pub cta_pressed: Color,
    pub cta_on: Color,
    pub send_bg: Color,
    pub send_hover: Color,
    pub send_on: Color,
    pub accent_hover_overlay: Color,
    pub accent_pressed_overlay: Color,
    pub danger: Color,
    pub danger_hover: Color,
    pub danger_fg: Color,
    pub success: Color,
    pub warning: Color,
    pub info: Color,
    pub border: Color,
    pub border_muted: Color,
    pub border_strong: Color,
    pub focus_ring: Color,
    pub hover: Color,
    pub pressed: Color,
    /// Soft ink wash behind secondary buttons, filled fields, select triggers and soft badges:
    /// the Claude apps' borderless "filled gray" look.
    pub fill_soft: Color,
    pub scrim: Color,
    pub code_bg: Color,
    pub selection_bg: Color,
    /// Warm accent wash under the selected sidebar row (the active page, project, task or
    /// thread), in place of `rune_kit`'s neutral pressed fill.
    pub nav_selected: Color,
    /// The same wash a shade stronger, for the pointer resting on a selected row.
    pub nav_selected_hover: Color,
    pub search_badges: [Color; 7],
    /// Classic translucent-friendly markup swatch colors for PDF annotations (yellow, green, blue, rose).
    pub pdf_markup_colors: [Color; 4],
    pub caption: TextStyle,
    pub label: TextStyle,
    /// 13 pt quiet labels: menu and sidebar section labels ("Pinned", "Local").
    pub ui_small: TextStyle,
    pub body: TextStyle,
    pub body_lg: TextStyle,
    pub title: TextStyle,
    /// Toolbar-weight page title: smaller than `title`, but clearly a heading next to `body`.
    pub title_sm: TextStyle,
    /// Large serif greeting used on the new-chat landing.
    pub display: TextStyle,
    pub code: TextStyle,
}

fn srgb_unit_to_linear(channel: f32) -> f32 {
    let c = channel.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub(crate) fn linear_to_srgb_channel(linear: f32) -> f32 {
    let c = linear.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_to_linear(channel: u8) -> f32 {
    srgb_unit_to_linear(channel as f32 / 255.0)
}

fn srgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color {
        r: srgb_to_linear(r),
        g: srgb_to_linear(g),
        b: srgb_to_linear(b),
        a,
    }
}

fn srgb(r: u8, g: u8, b: u8) -> Color {
    srgba(r, g, b, 1.0)
}

/// A color of a document's own, such as its paper or its text, as `0xRRGGBB`. It is the same in
/// every theme.
pub fn document_color(rgb: u32) -> Color {
    let [_, r, g, b] = rgb.to_be_bytes();
    srgb(r, g, b)
}

/// Composites straight-alpha `top` over opaque `bottom` in sRGB perceptual space (matching Rune's `srgb_blend`).
pub fn composite_srgb_over(top: Color, bottom: Color) -> Color {
    let a = top.a.clamp(0.0, 1.0);
    if a <= 0.0 {
        return bottom;
    }
    if a >= 0.999 {
        return Color { a: 1.0, ..top };
    }
    let mix = |t: f32, b: f32| {
        let s = linear_to_srgb_channel(t) * a + linear_to_srgb_channel(b) * (1.0 - a);
        srgb_unit_to_linear(s)
    };
    Color {
        r: mix(top.r, bottom.r),
        g: mix(top.g, bottom.g),
        b: mix(top.b, bottom.b),
        a: 1.0,
    }
}

/// Relative luminance of an opaque linear `rune::Color` per WCAG 2.1.
pub fn relative_luminance(color: Color) -> f32 {
    0.2126 * color.r.clamp(0.0, 1.0)
        + 0.7152 * color.g.clamp(0.0, 1.0)
        + 0.0722 * color.b.clamp(0.0, 1.0)
}

/// WCAG 2.1 contrast ratio between `fg` and `bg` (compositing semi-transparent `fg` over `bg` first).
pub fn contrast_ratio(fg: Color, bg: Color) -> f32 {
    let resolved_bg = if bg.a < 0.999 {
        composite_srgb_over(bg, Color::BLACK)
    } else {
        bg
    };
    let resolved_fg = if fg.a < 0.999 {
        composite_srgb_over(fg, resolved_bg)
    } else {
        fg
    };
    let l1 = relative_luminance(resolved_fg);
    let l2 = relative_luminance(resolved_bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

struct AccentSeed {
    accent: Color,
    accent_on: Color,
    accent_hover_overlay: Color,
    accent_pressed_overlay: Color,
    cta_bg: Color,
    send_bg: Color,
    cta_on: Color,
    focus_ring: Color,
    soft_alpha: f32,
    hover_overlay: Color,
    pressed_overlay: Color,
}

fn build_accent_set(seed: AccentSeed) -> AccentTokenSet {
    AccentTokenSet {
        accent: seed.accent,
        accent_hover: composite_srgb_over(seed.accent_hover_overlay, seed.accent),
        accent_pressed: composite_srgb_over(seed.accent_pressed_overlay, seed.accent),
        accent_on: seed.accent_on,
        accent_soft: seed.accent.alpha(seed.soft_alpha),
        focus_ring: seed.focus_ring,
        cta_bg: seed.cta_bg,
        cta_hover: composite_srgb_over(seed.hover_overlay, seed.cta_bg),
        cta_pressed: composite_srgb_over(seed.pressed_overlay, seed.cta_bg),
        cta_on: seed.cta_on,
        send_bg: seed.send_bg,
        send_hover: composite_srgb_over(seed.hover_overlay, seed.send_bg),
        send_on: seed.cta_on,
        hover_overlay: seed.hover_overlay,
        pressed_overlay: seed.pressed_overlay,
    }
}

const fn accent_palette_index(palette: AccentPalette) -> usize {
    match palette {
        AccentPalette::KhakiSand => 0,
        AccentPalette::OchreAmber => 1,
        AccentPalette::BurntOrange => 2,
    }
}

const fn accent_cache_index(palette: AccentPalette, dark: bool, high_contrast: bool) -> usize {
    accent_palette_index(palette) * 4 + (dark as usize) * 2 + (high_contrast as usize)
}

const fn base_tokens_cache_index(dark: bool, palette: AccentPalette) -> usize {
    accent_palette_index(palette) * 2 + (dark as usize)
}

const fn resolved_cache_index(
    dark: bool,
    reduced_transparency: bool,
    high_contrast: bool,
    palette: AccentPalette,
) -> usize {
    accent_palette_index(palette) * 8
        + (dark as usize) * 4
        + (reduced_transparency as usize) * 2
        + (high_contrast as usize)
}

const fn kit_cache_index(
    dark: bool,
    reduced_transparency: bool,
    high_contrast: bool,
    palette: AccentPalette,
    motion_style: MotionStyle,
    reduce_motion: bool,
) -> usize {
    resolved_cache_index(dark, reduced_transparency, high_contrast, palette) * 4
        + motion_style.cache_index() * 2
        + (reduce_motion as usize)
}

thread_local! {
    static ACCENT_TOKENS_CACHE: RefCell<[Option<AccentTokenSet>; 12]> =
        const { RefCell::new([None; 12]) };
    static BASE_TOKENS_CACHE: RefCell<[Option<ThemeTokens>; 6]> =
        const { RefCell::new([None; 6]) };
    static RESOLVED_TOKENS_CACHE: RefCell<[Option<ThemeTokens>; 24]> =
        const { RefCell::new([None; 24]) };
    static KIT_CACHE: RefCell<[Option<(Kit, ThemeTokens)>; 96]> =
        const { RefCell::new([const { None }; 96]) };
}

/// True when running under Rune's live hot-patching runtime, where thread-local theme caches
/// must be bypassed so patched token values render immediately on the next frame.
#[inline]
pub(crate) fn hot_patch_active() -> bool {
    #[cfg(feature = "hot")]
    {
        rune::hot::enabled()
    }
    #[cfg(not(feature = "hot"))]
    {
        false
    }
}

/// Resolves the named [`AccentTokenSet`] for a palette, appearance mode, and high-contrast setting.
pub fn accent_tokens(palette: AccentPalette, dark: bool, high_contrast: bool) -> AccentTokenSet {
    if hot_patch_active() {
        return accent_tokens_uncached(palette, dark, high_contrast);
    }
    let idx = accent_cache_index(palette, dark, high_contrast);
    ACCENT_TOKENS_CACHE.with(|cell| {
        if let Some(cached) = cell.borrow()[idx] {
            return cached;
        }
        let computed = accent_tokens_uncached(palette, dark, high_contrast);
        cell.borrow_mut()[idx] = Some(computed);
        computed
    })
}

fn accent_tokens_uncached(
    palette: AccentPalette,
    dark: bool,
    high_contrast: bool,
) -> AccentTokenSet {
    let h = if high_contrast { 0.14 } else { 0.12 };
    let p = if high_contrast { 0.24 } else { 0.22 };
    // Filled CTA/Send surfaces always pair with white ink so dark-mode disabled Contrast buttons
    // stay light-on-dark instead of collapsing into dark ink on muddy brown, and hover/press
    // consistently darken the fill.
    let hover_overlay = srgba(0x00, 0x00, 0x00, h);
    let pressed_overlay = srgba(0x00, 0x00, 0x00, p);
    let (accent_hover_overlay, accent_pressed_overlay, soft_alpha) = if dark {
        let s = if high_contrast { 0.17 } else { 0.12 };
        (srgba(0xff, 0xff, 0xff, h), srgba(0xff, 0xff, 0xff, p), s)
    } else {
        let s = if high_contrast { 0.14 } else { 0.10 };
        (hover_overlay, pressed_overlay, s)
    };

    let seed = match (palette, dark, high_contrast) {
        (AccentPalette::KhakiSand, false, false) => AccentSeed {
            accent: srgb(0x6d, 0x56, 0x30),
            accent_on: Color::WHITE,
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x65, 0x4f, 0x2b),
            send_bg: srgb(0x5d, 0x48, 0x27),
            cta_on: Color::WHITE,
            focus_ring: srgb(0x6d, 0x56, 0x30),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::KhakiSand, false, true) => AccentSeed {
            accent: srgb(0x5a, 0x46, 0x23),
            accent_on: Color::WHITE,
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x52, 0x3f, 0x1f),
            send_bg: srgb(0x4c, 0x3a, 0x1c),
            cta_on: Color::WHITE,
            focus_ring: srgb(0x4c, 0x3a, 0x1c),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::KhakiSand, true, false) => AccentSeed {
            accent: srgb(0xcb, 0xb2, 0x7d),
            accent_on: srgb(0x18, 0x14, 0x0d),
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x8b, 0x70, 0x42),
            send_bg: srgb(0x80, 0x67, 0x3b),
            cta_on: Color::WHITE,
            focus_ring: srgb(0xcb, 0xb2, 0x7d),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::KhakiSand, true, true) => AccentSeed {
            accent: srgb(0xe0, 0xca, 0x98),
            accent_on: srgb(0x10, 0x0d, 0x08),
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x7a, 0x62, 0x38),
            send_bg: srgb(0x70, 0x59, 0x33),
            cta_on: Color::WHITE,
            focus_ring: srgb(0xe0, 0xca, 0x98),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::OchreAmber, false, false) => AccentSeed {
            accent: srgb(0x85, 0x4e, 0x07),
            accent_on: Color::WHITE,
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x7b, 0x47, 0x05),
            send_bg: srgb(0x73, 0x42, 0x04),
            cta_on: Color::WHITE,
            focus_ring: srgb(0x85, 0x4e, 0x07),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::OchreAmber, false, true) => AccentSeed {
            accent: srgb(0x70, 0x40, 0x04),
            accent_on: Color::WHITE,
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x66, 0x3a, 0x03),
            send_bg: srgb(0x5e, 0x35, 0x02),
            cta_on: Color::WHITE,
            focus_ring: srgb(0x5e, 0x35, 0x02),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::OchreAmber, true, false) => AccentSeed {
            accent: srgb(0xde, 0x9e, 0x35),
            accent_on: srgb(0x19, 0x12, 0x06),
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0xa6, 0x66, 0x11),
            send_bg: srgb(0x99, 0x5c, 0x0c),
            cta_on: Color::WHITE,
            focus_ring: srgb(0xde, 0x9e, 0x35),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::OchreAmber, true, true) => AccentSeed {
            accent: srgb(0xee, 0xb6, 0x55),
            accent_on: srgb(0x12, 0x0c, 0x03),
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x95, 0x59, 0x0a),
            send_bg: srgb(0x8a, 0x52, 0x08),
            cta_on: Color::WHITE,
            focus_ring: srgb(0xee, 0xb6, 0x55),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::BurntOrange, false, false) => AccentSeed {
            accent: srgb(0x9b, 0x40, 0x1e),
            accent_on: Color::WHITE,
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x90, 0x3b, 0x1b),
            send_bg: srgb(0x86, 0x36, 0x18),
            cta_on: Color::WHITE,
            focus_ring: srgb(0x9b, 0x40, 0x1e),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::BurntOrange, false, true) => AccentSeed {
            accent: srgb(0x82, 0x33, 0x14),
            accent_on: Color::WHITE,
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0x78, 0x2e, 0x11),
            send_bg: srgb(0x6f, 0x2a, 0x0f),
            cta_on: Color::WHITE,
            focus_ring: srgb(0x6f, 0x2a, 0x0f),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::BurntOrange, true, false) => AccentSeed {
            accent: srgb(0xea, 0x8c, 0x64),
            accent_on: srgb(0x18, 0x0d, 0x08),
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0xc2, 0x52, 0x27),
            send_bg: srgb(0xb6, 0x49, 0x1f),
            cta_on: Color::WHITE,
            focus_ring: srgb(0xea, 0x8c, 0x64),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
        (AccentPalette::BurntOrange, true, true) => AccentSeed {
            accent: srgb(0xf5, 0xa2, 0x7d),
            accent_on: srgb(0x11, 0x08, 0x05),
            accent_hover_overlay,
            accent_pressed_overlay,
            cta_bg: srgb(0xb1, 0x47, 0x1f),
            send_bg: srgb(0xa5, 0x41, 0x1b),
            cta_on: Color::WHITE,
            focus_ring: srgb(0xf5, 0xa2, 0x7d),
            soft_alpha,
            hover_overlay,
            pressed_overlay,
        },
    };
    build_accent_set(seed)
}

fn apply_accent_set(tok: &mut ThemeTokens, set: AccentTokenSet) {
    tok.primary_fg = set.accent_on;
    tok.accent = set.accent;
    tok.accent_hover = set.accent_hover;
    tok.accent_pressed = set.accent_pressed;
    tok.accent_on = set.accent_on;
    tok.accent_soft = set.accent_soft;
    tok.focus_ring = set.focus_ring;
    tok.cta_bg = set.cta_bg;
    tok.cta_hover = set.cta_hover;
    tok.cta_pressed = set.cta_pressed;
    tok.cta_on = set.cta_on;
    tok.send_bg = set.send_bg;
    tok.send_hover = set.send_hover;
    tok.send_on = set.send_on;
    tok.accent_hover_overlay = set.hover_overlay;
    tok.accent_pressed_overlay = set.pressed_overlay;
    tok.selection_bg = set.accent.alpha(if tok.dark { 0.28 } else { 0.24 });
}

/// Returns Cowork's semantic tokens for light or dark appearance using the default accent palette.
pub fn tokens(dark: bool) -> ThemeTokens {
    tokens_with_accent(dark, AccentPalette::default())
}

/// Returns Cowork's semantic tokens for light or dark appearance with the chosen accent palette.
pub fn tokens_with_accent(dark: bool, accent_palette: AccentPalette) -> ThemeTokens {
    if hot_patch_active() {
        return tokens_with_accent_uncached(dark, accent_palette);
    }
    let idx = base_tokens_cache_index(dark, accent_palette);
    BASE_TOKENS_CACHE.with(|cell| {
        if let Some(cached) = cell.borrow()[idx] {
            return cached;
        }
        let computed = tokens_with_accent_uncached(dark, accent_palette);
        cell.borrow_mut()[idx] = Some(computed);
        computed
    })
}

fn tokens_with_accent_uncached(dark: bool, accent_palette: AccentPalette) -> ThemeTokens {
    let search_badges = [
        srgb(0xa8, 0x38, 0xff), // purple
        srgb(0x00, 0x7a, 0xff), // blue
        srgb(0xff, 0x8a, 0x00), // orange
        srgb(0x00, 0xc7, 0xbe), // teal
        srgb(0x34, 0xc7, 0x59), // green
        srgb(0xff, 0x2d, 0x55), // pink
        srgb(0x58, 0x56, 0xd6), // indigo
    ];
    let pdf_markup_colors = [
        srgb(0xff, 0xd9, 0x33), // yellow
        srgb(0x4c, 0xc9, 0x64), // green
        srgb(0x4d, 0xa3, 0xff), // blue
        srgb(0xff, 0x6b, 0x81), // rose
    ];

    // A calmer, slightly larger scale: 14 point UI text, medium (not bold) headings, and a serif
    // display face for the landing greeting.
    let caption = TextStyle::new(12.0, 400.0).lh(16.0);
    let label = TextStyle::new(12.0, 500.0).lh(16.0);
    let ui_small = TextStyle::new(13.0, 400.0).lh(18.0);
    let body = TextStyle::new(14.0, 400.0).lh(20.0);
    let body_lg = TextStyle::new(15.0, 400.0).lh(24.0);
    let title = TextStyle::new(17.0, 500.0).lh(24.0);
    let title_sm = TextStyle::new(15.0, 500.0).lh(20.0);
    let display = TextStyle::new(32.0, 400.0)
        .family(rune::Family::Named(DISPLAY_SERIF_FAMILIES))
        .lh(40.0);
    let code = TextStyle::new(12.5, 400.0).mono().lh(18.0);
    let set = accent_tokens(accent_palette, dark, false);
    let sidebar_bg = if dark {
        srgb(0x1f, 0x1e, 0x1d)
    } else {
        srgb(0xef, 0xee, 0xeb)
    };
    // Selected rows take a quiet neutral fill (not an accent wash), composited over the sidebar
    // up front so the row keeps the same fill, a shade stronger, under the pointer.
    let (nav_selected, nav_selected_hover) = if dark {
        (
            srgba(0xff, 0xff, 0xff, 0.08),
            composite_srgb_over(srgba(0xff, 0xff, 0xff, 0.11), sidebar_bg),
        )
    } else {
        (
            srgba(0x1f, 0x1e, 0x1d, 0.08),
            composite_srgb_over(srgba(0x1f, 0x1e, 0x1d, 0.11), sidebar_bg),
        )
    };

    if dark {
        let text_base = srgb(0xf5, 0xf4, 0xef);
        ThemeTokens {
            dark: true,
            app_bg: srgb(0x1f, 0x1e, 0x1d),
            sidebar_bg,
            panel_bg: srgb(0x26, 0x26, 0x24),
            elevated_bg: srgb(0x2b, 0x2a, 0x28),
            card_bg: srgb(0x2a, 0x29, 0x27),
            popover_bg: srgb(0x30, 0x30, 0x2e),
            input_bg: srgb(0x30, 0x30, 0x2e),
            glass_bg: srgba(0x1f, 0x1e, 0x1d, 0.88),
            glass_hover: srgba(0xff, 0xff, 0xff, 0.08),
            glass_active: srgba(0xff, 0xff, 0xff, 0.14),
            glass_border: srgba(0xff, 0xff, 0xff, 0.12),
            text_base,
            text_muted: srgb(0xb5, 0xb3, 0xab),
            // Also the placeholder ink, so it has to read on a field's soft fill (>= 4.5:1).
            text_faint: srgb(0xa9, 0xa7, 0x9f),
            primary_fg: set.accent_on,
            accent: set.accent,
            accent_hover: set.accent_hover,
            accent_pressed: set.accent_pressed,
            accent_on: set.accent_on,
            accent_soft: set.accent_soft,
            cta_bg: set.cta_bg,
            cta_hover: set.cta_hover,
            cta_pressed: set.cta_pressed,
            cta_on: set.cta_on,
            send_bg: set.send_bg,
            send_hover: set.send_hover,
            send_on: set.send_on,
            accent_hover_overlay: set.hover_overlay,
            accent_pressed_overlay: set.pressed_overlay,
            // Light enough to read on a button's hover fill and on its own tint, not only on a panel.
            danger: srgb(0xf9, 0x9e, 0x9a),
            danger_hover: srgb(0xfb, 0xb0, 0xac),
            danger_fg: srgb(0x14, 0x14, 0x15),
            success: srgb(0x5e, 0xcc, 0x7e),
            warning: srgb(0xf3, 0xb0, 0x1d),
            info: srgb(0x6a, 0xac, 0xfa),
            border: srgba(0xff, 0xff, 0xff, 0.11),
            border_muted: srgba(0xff, 0xff, 0xff, 0.07),
            border_strong: srgba(0xff, 0xff, 0xff, 0.18),
            focus_ring: set.focus_ring,
            hover: srgba(0xff, 0xff, 0xff, 0.06),
            pressed: srgba(0xff, 0xff, 0xff, 0.10),
            fill_soft: srgba(0xff, 0xff, 0xff, 0.08),
            scrim: srgba(0x00, 0x00, 0x00, 0.56),
            code_bg: srgba(0x00, 0x00, 0x00, 0.30),
            selection_bg: set.accent.alpha(0.28),
            nav_selected,
            nav_selected_hover,
            search_badges,
            pdf_markup_colors,
            caption,
            label,
            ui_small,
            body,
            body_lg,
            title,
            title_sm,
            display,
            code,
        }
    } else {
        let text_base = srgb(0x1f, 0x1e, 0x1d);
        ThemeTokens {
            dark: false,
            app_bg: srgb(0xf5, 0xf4, 0xf1),
            sidebar_bg,
            panel_bg: srgb(0xff, 0xff, 0xff),
            elevated_bg: srgb(0xff, 0xff, 0xff),
            card_bg: srgb(0xfa, 0xf9, 0xf7),
            popover_bg: srgb(0xff, 0xff, 0xff),
            input_bg: srgb(0xff, 0xff, 0xff),
            glass_bg: srgba(0xff, 0xff, 0xff, 0.88),
            glass_hover: srgba(0x1f, 0x1f, 0x1c, 0.06),
            glass_active: srgba(0x1f, 0x1f, 0x1c, 0.11),
            glass_border: srgba(0x1f, 0x1f, 0x1c, 0.14),
            text_base,
            text_muted: srgb(0x66, 0x65, 0x5f),
            // Secondary ink stays below muted, but still readable as body text (>= 4.5:1).
            text_faint: srgb(0x68, 0x67, 0x62),
            primary_fg: set.accent_on,
            accent: set.accent,
            accent_hover: set.accent_hover,
            accent_pressed: set.accent_pressed,
            accent_on: set.accent_on,
            accent_soft: set.accent_soft,
            cta_bg: set.cta_bg,
            cta_hover: set.cta_hover,
            cta_pressed: set.cta_pressed,
            cta_on: set.cta_on,
            send_bg: set.send_bg,
            send_hover: set.send_hover,
            send_on: set.send_on,
            accent_hover_overlay: set.hover_overlay,
            accent_pressed_overlay: set.pressed_overlay,
            danger: srgb(0xb0, 0x34, 0x34),
            danger_hover: srgb(0x9c, 0x2c, 0x2c),
            danger_fg: Color::WHITE,
            // Status inks in light mode must clear 4.5:1 on the panel and on their own tint, so
            // keep these darker than the dark-mode seeds instead of reusing the vivid accents.
            success: srgb(0x17, 0x70, 0x3a),
            warning: srgb(0x8a, 0x5a, 0x00),
            info: srgb(0x00, 0x5c, 0xc0),
            border: srgba(0x1f, 0x1e, 0x1d, 0.12),
            border_muted: srgba(0x1f, 0x1e, 0x1d, 0.08),
            border_strong: srgba(0x1f, 0x1e, 0x1d, 0.22),
            focus_ring: set.focus_ring,
            hover: srgba(0x1f, 0x1e, 0x1d, 0.05),
            pressed: srgba(0x1f, 0x1e, 0x1d, 0.09),
            fill_soft: srgba(0x1f, 0x1e, 0x1d, 0.06),
            scrim: srgba(0x1f, 0x1e, 0x1d, 0.32),
            code_bg: srgba(0x1f, 0x1e, 0x1d, 0.04),
            selection_bg: set.accent.alpha(0.24),
            nav_selected,
            nav_selected_hover,
            search_badges,
            pdf_markup_colors,
            caption,
            label,
            ui_small,
            body,
            body_lg,
            title,
            title_sm,
            display,
            code,
        }
    }
}

/// Resolves Cowork's semantic tokens with optional reduced-transparency and high-contrast overrides
/// using the default accent palette.
pub fn resolve_tokens(dark: bool, reduced_transparency: bool, high_contrast: bool) -> ThemeTokens {
    resolve_tokens_with_accent(
        dark,
        reduced_transparency,
        high_contrast,
        AccentPalette::default(),
    )
}

/// Resolves Cowork's semantic tokens with reduced-transparency, high-contrast, and accent overrides.
pub fn resolve_tokens_with_accent(
    dark: bool,
    reduced_transparency: bool,
    high_contrast: bool,
    accent_palette: AccentPalette,
) -> ThemeTokens {
    if hot_patch_active() {
        return resolve_tokens_with_accent_uncached(
            dark,
            reduced_transparency,
            high_contrast,
            accent_palette,
        );
    }
    let idx = resolved_cache_index(dark, reduced_transparency, high_contrast, accent_palette);
    RESOLVED_TOKENS_CACHE.with(|cell| {
        if let Some(cached) = cell.borrow()[idx] {
            return cached;
        }
        let computed = resolve_tokens_with_accent_uncached(
            dark,
            reduced_transparency,
            high_contrast,
            accent_palette,
        );
        cell.borrow_mut()[idx] = Some(computed);
        computed
    })
}

fn resolve_tokens_with_accent_uncached(
    dark: bool,
    reduced_transparency: bool,
    high_contrast: bool,
    accent_palette: AccentPalette,
) -> ThemeTokens {
    let mut tok = tokens_with_accent(dark, accent_palette);
    if high_contrast {
        apply_accent_set(&mut tok, accent_tokens(accent_palette, dark, true));
        if dark {
            // Deepen dark HC background neutrals so saturated HC CTAs and switches maintain >= 3:1
            // UI boundary contrast even on elevated cards without sacrificing button text contrast.
            tok.app_bg = srgb(0x06, 0x06, 0x07);
            tok.sidebar_bg = srgb(0x0c, 0x0c, 0x0d);
            tok.panel_bg = srgb(0x11, 0x11, 0x12);
            tok.elevated_bg = srgb(0x16, 0x16, 0x18);
            tok.card_bg = tok.panel_bg;
            tok.popover_bg = tok.elevated_bg;
            tok.input_bg = srgb(0x18, 0x18, 0x1b);
            tok.glass_bg = srgba(0x0c, 0x0c, 0x0d, 0.94);
        }
        tok.border = if dark {
            srgba(0xff, 0xff, 0xff, 0.28)
        } else {
            srgba(0x1f, 0x1f, 0x1c, 0.34)
        };
        tok.border_strong = if dark {
            srgba(0xff, 0xff, 0xff, 0.45)
        } else {
            srgba(0x1f, 0x1f, 0x1c, 0.50)
        };
        // A stronger fill keeps the selected row unmistakable on the deeper high-contrast surfaces.
        tok.nav_selected = tok.text_base.alpha(if dark { 0.16 } else { 0.14 });
        tok.nav_selected_hover = composite_srgb_over(
            tok.text_base.alpha(if dark { 0.22 } else { 0.20 }),
            tok.sidebar_bg,
        );
        tok.text_muted = tok.text_base.alpha(0.88);
        // Filled controls keep their shape readable on the deeper high-contrast surfaces.
        tok.fill_soft = tok.text_base.alpha(if dark { 0.14 } else { 0.10 });
    }
    if reduced_transparency {
        tok.glass_bg = tok.panel_bg;
    }
    tok
}

/// Builds a `rune_kit::Kit` configured with Cowork's semantic palette, typography, and radii
/// using the default accent palette.
pub fn build_kit(
    dark: bool,
    reduced_transparency: bool,
    high_contrast: bool,
) -> (Kit, ThemeTokens) {
    build_kit_with_accent(
        dark,
        reduced_transparency,
        high_contrast,
        AccentPalette::default(),
    )
}

/// Borrows a cached `(Kit, ThemeTokens)` pair keyed by appearance, accessibility, accent palette,
/// and motion profile so `kit.motion` stays synchronized with both user and OS motion settings.
pub(crate) fn with_cached_kit_with_options<R>(
    dark: bool,
    reduced_transparency: bool,
    high_contrast: bool,
    accent_palette: AccentPalette,
    motion_style: MotionStyle,
    reduce_motion: bool,
    f: impl FnOnce(&Kit, &ThemeTokens) -> R,
) -> R {
    if hot_patch_active() {
        let (kit, tok) = build_kit_with_options(
            dark,
            reduced_transparency,
            high_contrast,
            accent_palette,
            motion_style,
            reduce_motion,
        );
        return f(&kit, &tok);
    }
    let idx = kit_cache_index(
        dark,
        reduced_transparency,
        high_contrast,
        accent_palette,
        motion_style,
        reduce_motion,
    );
    KIT_CACHE.with(|cell| {
        let needs_init = cell
            .try_borrow()
            .map(|cache| cache[idx].is_none())
            .unwrap_or(true);
        if needs_init {
            if let Ok(mut cache) = cell.try_borrow_mut() {
                if cache[idx].is_none() {
                    cache[idx] = Some(build_kit_with_options(
                        dark,
                        reduced_transparency,
                        high_contrast,
                        accent_palette,
                        motion_style,
                        reduce_motion,
                    ));
                }
            } else {
                let (kit, tok) = build_kit_with_options(
                    dark,
                    reduced_transparency,
                    high_contrast,
                    accent_palette,
                    motion_style,
                    reduce_motion,
                );
                return f(&kit, &tok);
            }
        }
        let cache = cell.borrow();
        let (kit, tok) = cache[idx].as_ref().expect("kit cache slot populated");
        f(kit, tok)
    })
}

/// Builds a `rune_kit::Kit` configured with Cowork's semantic palette, typography, radii, and
/// selected [`AccentPalette`], paired with `ThemeTokens`.
pub fn build_kit_with_accent(
    dark: bool,
    reduced_transparency: bool,
    high_contrast: bool,
    accent_palette: AccentPalette,
) -> (Kit, ThemeTokens) {
    build_kit_with_options(
        dark,
        reduced_transparency,
        high_contrast,
        accent_palette,
        MotionStyle::default(),
        false,
    )
}

/// Builds a `rune_kit::Kit` configured with Cowork's semantic palette, typography, radii,
/// [`AccentPalette`], and physics-based [`MotionTokens`] wired into `kit.motion`.
pub fn build_kit_with_options(
    dark: bool,
    reduced_transparency: bool,
    high_contrast: bool,
    accent_palette: AccentPalette,
    motion_style: MotionStyle,
    reduce_motion: bool,
) -> (Kit, ThemeTokens) {
    let tok = resolve_tokens_with_accent(dark, reduced_transparency, high_contrast, accent_palette);

    let mut kit = Kit::from_palette(PaletteSeed {
        bg: tok.panel_bg,
        fg: tok.text_base,
        accent: tok.accent,
    });

    let motion = MotionTokens::resolve(motion_style, reduce_motion);
    let (hover_enter, hover_exit) = motion.hover_motion();
    let (press_down, press_up) = motion.press_motion();
    kit.motion.control = motion.spatial.fast;
    kit.motion.overlay = motion.overlay_pair().enter;
    kit.motion.disclosure = motion.spatial.fast;
    kit.motion = kit
        .motion
        .hover_motion(hover_enter, hover_exit)
        .press_motion(press_down, press_up);

    kit.c.page = tok.app_bg;
    kit.c.bg_base = tok.panel_bg;
    kit.c.bg_deep = tok.sidebar_bg;
    kit.c.layer_01 = tok.panel_bg;
    kit.c.layer_02 = tok.elevated_bg;
    kit.c.bg_accent = tok.cta_bg;
    kit.c.bg_contrast = tok.cta_bg;
    kit.c.bg_icon_button_contrast = tok.send_bg;
    kit.c.text_contrast = tok.cta_on;
    kit.c.icon_contrast = tok.cta_on;
    kit.c.contrast_hover = tok.accent_hover_overlay;
    kit.c.contrast_pressed = tok.accent_pressed_overlay;
    kit.c.submit_highlight = Color::TRANSPARENT;
    kit.c.submit_hover = tok.accent_hover_overlay;
    kit.c.submit_fg = tok.send_on;
    kit.c.submit_icon = tok.send_on;
    // Secondary buttons (`ButtonVariant::Neutral`, `Danger`, `Warning`) are a soft filled
    // rounded rect with no outline, as in the Claude apps. `ButtonVariant::Outline` cannot be
    // re-skinned from tokens (the kit draws it clear with a `border_muted` ring), so views use
    // `views::base::secondary_button` instead.
    kit.c.bg_button_neutral = tok.fill_soft;
    kit.c.depth_top = Color::TRANSPARENT;
    kit.c.depth_bottom = Color::TRANSPARENT;
    kit.c.knob_on = tok.cta_on;
    // Off switches: a white knob on a soft neutral track (not a dark knob).
    kit.c.knob = Color::WHITE;
    kit.c.layer_04 = composite_srgb_over(
        if dark {
            srgba(0xff, 0xff, 0xff, 0.20)
        } else {
            srgba(0x1f, 0x1e, 0x1d, 0.24)
        },
        tok.panel_bg,
    );
    kit.c.text_base = tok.text_base;
    kit.c.text_muted = tok.text_muted;
    kit.c.text_faint = tok.text_faint;
    kit.c.text_accent = tok.accent;
    kit.c.icon_base = tok.text_base;
    kit.c.icon_muted = tok.text_muted;
    kit.c.icon_faint = tok.text_faint;
    kit.c.icon_accent = tok.accent;
    kit.c.border_muted = tok.border_muted;
    kit.c.border_base = tok.border;
    kit.c.border_strong = tok.border_strong;
    kit.c.border_focus = tok.focus_ring;
    kit.c.hover = tok.hover;
    kit.c.pressed = tok.pressed;
    kit.c.scrim = tok.scrim;
    kit.c.surface_base = tok.panel_bg;
    kit.c.surface_weak = tok.sidebar_bg;
    kit.c.surface_hover = tok.hover;
    kit.c.surface_raised = tok.elevated_bg;
    kit.c.surface_raised_base = tok.elevated_bg;
    kit.c.surface_raised_hover = tok.hover;
    kit.c.surface_float = tok.popover_bg;
    kit.c.danger.fg = tok.danger;
    kit.c.danger.icon = tok.danger;
    kit.c.danger.border = tok.danger.alpha(0.35);
    kit.c.danger.bg = tok.danger.alpha(0.12);
    kit.c.success.fg = tok.success;
    kit.c.success.icon = tok.success;
    kit.c.success.border = tok.success.alpha(0.35);
    kit.c.success.bg = tok.success.alpha(0.12);
    kit.c.warning.fg = tok.warning;
    kit.c.warning.icon = tok.warning;
    kit.c.warning.border = tok.warning.alpha(0.35);
    kit.c.warning.bg = tok.warning.alpha(0.12);
    kit.c.info.fg = tok.info;
    kit.c.info.icon = tok.info;

    kit.ty.ui = tok.body;
    kit.ty.ui_medium = TextStyle {
        weight: 500.0,
        ..tok.body
    };
    kit.ty.ui_compact = tok.body.lh(18.0);
    kit.ty.small = tok.caption;
    kit.ty.small_medium = tok.label;
    kit.ty.body = tok.body_lg;
    kit.ty.body_medium = TextStyle {
        weight: 500.0,
        ..tok.body_lg
    };
    kit.ty.text_small = tok.body;
    kit.ty.text_small_medium = TextStyle {
        weight: 500.0,
        ..tok.body
    };
    kit.ty.text_xsmall = tok.caption;
    kit.ty.text_xsmall_medium = tok.label;
    kit.ty.mono = tok.code;

    // `md` rounds sidebar rows, cards, select triggers and the kit's menus and listboxes, so it
    // sits between control corners and popover corners. Controls set their own radii below.
    kit.radius.xs = layout::RADIUS_XS;
    kit.radius.sm = layout::RADIUS_SM;
    kit.radius.md = layout::RADIUS_BASE;
    kit.radius.lg = layout::RADIUS_LG;
    kit.radius.xl = layout::RADIUS_XL;

    let btn = |height, padding_x, radius, icon| ButtonMetrics {
        height,
        padding_x,
        radius,
        icon,
    };
    kit.metrics.button = Some(BySize {
        mini: btn(20.0, 8.0, 6.0, 12.0),
        small: btn(26.0, 10.0, 7.0, 14.0),
        regular: btn(30.0, 12.0, 8.0, 16.0),
        large: btn(34.0, 14.0, 10.0, 16.0),
        extra_large: btn(40.0, 18.0, 12.0, 18.0),
    });
    let ib = |size, radius, icon| IconButtonMetrics { size, radius, icon };
    // Icon buttons keep the kit's square sizes (toolbars are laid out around them) with
    // softer corners.
    kit.metrics.icon_button = Some(BySize {
        mini: ib(16.0, 5.0, 12.0),
        small: ib(20.0, 6.0, 15.0),
        regular: ib(24.0, 7.0, 16.0),
        // The toolbar size: a 28 point square with an 18 point glyph (ref: top bar icons).
        large: ib(
            layout::TOOLBAR_BUTTON_SIZE,
            layout::RADIUS_MD,
            layout::ROW_ICON,
        ),
        extra_large: ib(36.0, 10.0, 18.0),
    });
    // Settings switches (`ControlSize::Mini`) are Claude's ~36 x 20 capsule with a round knob;
    // the other sizes keep `NSSwitch`'s proportions.
    kit.metrics.switch = Some(BySize {
        mini: SwitchMetrics {
            track_width: layout::SWITCH_TRACK_WIDTH,
            track_height: layout::SWITCH_TRACK_HEIGHT,
            knob_width: layout::SWITCH_KNOB,
            knob_height: layout::SWITCH_KNOB,
            inset: layout::SWITCH_INSET,
        },
        ..SwitchMetrics::NS_SWITCH
    });
    // Checked checkboxes take the accent, like switches that are on.
    kit.metrics.checkbox = Some(CheckboxColors {
        fill: tok.cta_bg,
        border: tok.cta_bg,
        mark: tok.cta_on,
        ..CheckboxColors::kit(&kit)
    });
    kit.metrics.field = Some(FieldMetrics {
        height: 32.0,
        large_height: 36.0,
        padding_x: 10.0,
        radius: layout::RADIUS_MD,
        focus_width: 1.5,
        focus_offset: -1.5,
    });
    kit.metrics.text_area = Some(TextAreaMetrics {
        style: tok.body,
        padding: 10.0,
    });
    kit.metrics.segmented = Some(SegmentedMetrics {
        height: layout::SEGMENTED_HEIGHT,
        padding_x: layout::SEGMENTED_PX,
        radius: layout::RADIUS_SEGMENTED,
        inset: layout::SEGMENTED_INSET,
        gap: 0.0,
    });
    kit.metrics.popup_row = Some(PopupRowMetrics {
        height: layout::NAV_ROW_HEIGHT,
        radius: layout::RADIUS_MD,
        ..PopupRowMetrics::kit(&kit)
    });
    kit.metrics.menu = Some(MenuMetrics {
        padding: layout::MENU_PADDING,
        standard_padding: layout::MENU_PADDING,
        separator_above: 6.0,
        separator_below: 6.0,
        standard_separator_above: 6.0,
        standard_separator_below: 6.0,
        standard_inner_border: 0.0,
        ..MenuMetrics::kit(&kit)
    });
    kit.metrics.popover = Some(PopoverMetrics {
        min_width: 220.0,
        max_width: 360.0,
        ..PopoverMetrics::kit(&kit)
    });
    // Dialogs are large soft sheets with a medium-weight title, and switches are plain filled
    // capsules (no sheen, no outline).
    kit.metrics.dialog = Some(DialogMetrics {
        radius: layout::RADIUS_XL,
        padding: 20.0,
        title: Some(tok.title),
        ..DialogMetrics::kit(&kit)
    });
    kit.metrics.switch_look = Some(SwitchLook::flat(&kit));
    // Menus and popovers paint an opaque surface: crisp white (or charcoal) cards read closer to
    // the native Claude apps than a frosted tint does.

    // Surfaces stay flat with hairlines; floating layers get a soft, wide shadow so menus,
    // popovers and dialogs lift off the page without a heavy outline.
    let hairline_ring = rune::Shadow {
        spread: 0.5,
        color: tok.border,
        ..rune::Shadow::default()
    };
    let ambient = Color::BLACK.alpha(if dark { 0.28 } else { 0.04 });
    let drop = Color::BLACK.alpha(if dark { 0.36 } else { 0.10 });
    kit.elevation.raised = vec![hairline_ring];
    kit.elevation.button_neutral = Vec::new();
    kit.elevation = std::mem::take(&mut kit.elevation).with_input(vec![rune::Shadow {
        spread: 0.5,
        color: tok.border_strong,
        ..rune::Shadow::default()
    }]);
    kit.elevation.button_contrast = Vec::new();
    kit.elevation.elements = Vec::new();
    kit.elevation.floating = vec![
        rune::Shadow {
            y: 1.0,
            blur: 3.0,
            color: ambient,
            ..rune::Shadow::default()
        },
        rune::Shadow {
            y: 8.0,
            blur: 24.0,
            color: drop,
            ..rune::Shadow::default()
        },
        hairline_ring,
    ];
    kit.elevation.md = kit.elevation.floating.clone();
    kit.elevation.overlay = vec![
        rune::Shadow {
            y: 2.0,
            blur: 6.0,
            color: ambient,
            ..rune::Shadow::default()
        },
        rune::Shadow {
            y: 16.0,
            blur: 48.0,
            color: drop.alpha(drop.a * 1.4),
            ..rune::Shadow::default()
        },
        hairline_ring,
    ];
    (kit, tok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_candidate_palettes_meet_wcag_aa_across_all_variants() {
        for palette in AccentPalette::ALL {
            for dark in [false, true] {
                for high_contrast in [false, true] {
                    let (kit, tok) = build_kit_with_accent(dark, false, high_contrast, palette);

                    // Text/icon on accent, CTA, and Send surfaces must meet WCAG AA >= 4.5:1 across all states.
                    for (role, fg, bg) in [
                        ("accent", tok.accent_on, tok.accent),
                        ("accent_hover", tok.accent_on, tok.accent_hover),
                        ("accent_pressed", tok.accent_on, tok.accent_pressed),
                        ("cta_bg", tok.cta_on, tok.cta_bg),
                        ("cta_hover", tok.cta_on, tok.cta_hover),
                        ("cta_pressed", tok.cta_on, tok.cta_pressed),
                        ("send_bg", tok.send_on, tok.send_bg),
                        ("send_hover", tok.send_on, tok.send_hover),
                        ("badge_accent", kit.c.text_contrast, kit.c.bg_accent),
                    ] {
                        let ratio = contrast_ratio(fg, bg);
                        assert!(
                            ratio >= 4.5,
                            "{palette:?} dark={dark} hc={high_contrast} {role} ratio {ratio:.2} < 4.5"
                        );
                    }

                    // Accent used as text/icon and subtle surface foreground must meet WCAG AA >= 4.5:1.
                    for (surf_name, surface) in [
                        ("app_bg", tok.app_bg),
                        ("sidebar_bg", tok.sidebar_bg),
                        ("panel_bg", tok.panel_bg),
                        ("elevated_bg", tok.elevated_bg),
                    ] {
                        let fg_ratio = contrast_ratio(tok.accent, surface);
                        assert!(
                            fg_ratio >= 4.5,
                            "{palette:?} dark={dark} hc={high_contrast} accent on {surf_name} {fg_ratio:.2} < 4.5"
                        );

                        let soft_bg = composite_srgb_over(tok.accent_soft, surface);
                        let soft_ratio = contrast_ratio(tok.accent, soft_bg);
                        assert!(
                            soft_ratio >= 4.5,
                            "{palette:?} dark={dark} hc={high_contrast} accent on soft({surf_name}) {soft_ratio:.2} < 4.5"
                        );

                        let ring_ratio = contrast_ratio(tok.focus_ring, surface);
                        let min_ring = if high_contrast { 6.0 } else { 3.0 };
                        assert!(
                            ring_ratio >= min_ring,
                            "{palette:?} dark={dark} hc={high_contrast} focus_ring on {surf_name} {ring_ratio:.2} < {min_ring:.1}"
                        );
                    }

                    // The selected-row wash must keep the row's label readable and its accent
                    // icon visible, both at rest and under the pointer.
                    for (wash_name, wash) in [
                        ("nav_selected", tok.nav_selected),
                        ("nav_selected_hover", tok.nav_selected_hover),
                    ] {
                        let wash_bg = composite_srgb_over(wash, tok.sidebar_bg);
                        let label_ratio = contrast_ratio(tok.text_base, wash_bg);
                        assert!(
                            label_ratio >= 4.5,
                            "{palette:?} dark={dark} hc={high_contrast} label on {wash_name} {label_ratio:.2} < 4.5"
                        );
                        let icon_ratio = contrast_ratio(tok.accent, wash_bg);
                        assert!(
                            icon_ratio >= 3.0,
                            "{palette:?} dark={dark} hc={high_contrast} accent icon on {wash_name} {icon_ratio:.2} < 3.0"
                        );
                    }

                    for (surf_name, surface) in
                        [("panel_bg", tok.panel_bg), ("elevated_bg", tok.elevated_bg)]
                    {
                        let ui_ratio = contrast_ratio(tok.cta_bg, surface);
                        assert!(
                            ui_ratio >= 3.0,
                            "{palette:?} dark={dark} hc={high_contrast} cta_bg on {surf_name} {ui_ratio:.2} < 3.0"
                        );
                    }

                    // Disabled Contrast buttons render with rune-kit's 0.4 layer opacity; in dark
                    // mode, white CTA ink composites to light neutral over panel_bg rather than
                    // collapsing near the background luminance.
                    if dark {
                        let disabled_ink = composite_srgb_over(tok.cta_on.alpha(0.4), tok.panel_bg);
                        let dis_panel_ratio = contrast_ratio(disabled_ink, tok.panel_bg);
                        assert!(
                            dis_panel_ratio >= 3.5,
                            "{palette:?} dark={dark} hc={high_contrast} disabled Contrast ink vs panel_bg {dis_panel_ratio:.2} < 3.5"
                        );
                    }

                    assert_eq!(kit.c.bg_accent, tok.cta_bg);
                    assert_eq!(kit.c.bg_contrast, tok.cta_bg);
                    assert_eq!(kit.c.bg_icon_button_contrast, tok.send_bg);
                    assert_eq!(kit.c.text_contrast, tok.cta_on);
                    assert_eq!(kit.c.submit_fg, tok.send_on);
                    assert_eq!(kit.c.knob_on, tok.cta_on);
                    assert_eq!(kit.c.border_focus, tok.focus_ring);
                }
            }
        }
    }

    #[test]
    fn status_and_secondary_ink_meet_wcag_aa() {
        for dark in [false, true] {
            let tok = resolve_tokens_with_accent(dark, false, false, AccentPalette::default());

            // Status text and icons (pills, badges, banners) must stay readable on the panel and
            // on the wash they paint themselves.
            for (role, ink) in [
                ("success", tok.success),
                ("warning", tok.warning),
                ("info", tok.info),
                ("danger", tok.danger),
            ] {
                let ratio = contrast_ratio(ink, tok.panel_bg);
                assert!(
                    ratio >= 4.5,
                    "{role} ink on panel_bg in dark={dark}: {ratio:.2} < 4.5"
                );
                for wash in [0.10, 0.14] {
                    let tinted = composite_srgb_over(ink.alpha(wash), tok.panel_bg);
                    let r = contrast_ratio(ink, tinted);
                    assert!(
                        r >= 4.5,
                        "{role} ink on its own {wash:.0}% tint in dark={dark}: {r:.2} < 4.5"
                    );
                }
            }

            for (surface_name, surface) in
                [("panel_bg", tok.panel_bg), ("sidebar_bg", tok.sidebar_bg)]
            {
                let r = contrast_ratio(composite_srgb_over(tok.text_faint, surface), surface);
                assert!(
                    r >= 4.5,
                    "text_faint on {surface_name} in dark={dark}: {r:.2} < 4.5"
                );
            }

            // Destructive buttons: danger ink on the soft fill, at rest and under the hover wash.
            // Fields: placeholder ink on the same fill.
            for (surface_name, surface) in [
                ("panel_bg", tok.panel_bg),
                ("elevated_bg", tok.elevated_bg),
                ("card_bg", tok.card_bg),
                ("app_bg", tok.app_bg),
            ] {
                let rest = composite_srgb_over(tok.fill_soft, surface);
                let hovered = composite_srgb_over(tok.hover, rest);
                for (role, ink, fill) in [
                    ("danger button", tok.danger, rest),
                    ("hovered danger button", tok.danger, hovered),
                    ("placeholder", tok.text_faint, rest),
                    ("danger_fg on danger", tok.danger_fg, tok.danger),
                    ("danger_fg on danger_hover", tok.danger_fg, tok.danger_hover),
                ] {
                    let r = contrast_ratio(ink, fill);
                    assert!(
                        r >= 4.5,
                        "{role} on {surface_name} in dark={dark}: {r:.2} < 4.5"
                    );
                }
            }
        }
    }

    #[test]
    fn high_contrast_strengthens_accent_contrast() {
        for palette in AccentPalette::ALL {
            for dark in [false, true] {
                let normal = resolve_tokens_with_accent(dark, false, false, palette);
                let hc = resolve_tokens_with_accent(dark, false, true, palette);
                assert!(
                    contrast_ratio(hc.cta_on, hc.cta_bg)
                        > contrast_ratio(normal.cta_on, normal.cta_bg),
                    "{palette:?} dark={dark} high-contrast CTA did not increase text contrast"
                );
                assert!(
                    contrast_ratio(hc.focus_ring, hc.panel_bg)
                        > contrast_ratio(normal.focus_ring, normal.panel_bg),
                    "{palette:?} dark={dark} high-contrast focus ring did not increase contrast"
                );
            }
        }
    }

    #[test]
    fn accent_palette_parse_and_serde_roundtrip() {
        for palette in AccentPalette::ALL {
            assert_eq!(AccentPalette::parse(palette.id()), Some(palette));
            let json = serde_json::to_value(palette).expect("serialize accent palette");
            assert_eq!(json, serde_json::Value::String(palette.id().to_string()));
            let back: AccentPalette = serde_json::from_value(json).expect("deserialize");
            assert_eq!(back, palette);
        }
        assert_eq!(
            AccentPalette::parse("amber"),
            Some(AccentPalette::OchreAmber)
        );
        assert_eq!(AccentPalette::parse("SAND"), Some(AccentPalette::KhakiSand));
        assert_eq!(AccentPalette::parse("unknown"), None);
    }
}
