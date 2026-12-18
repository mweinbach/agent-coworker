//! Base UI primitives shared by the chat, shell, and settings views.
//!
//! These follow the Claude desktop apps' visual language: flat warm neutrals, one 14 pt UI text
//! size (hierarchy from ink and medium weight, not size), neutral gray washes for hover /
//! selected / open (never the accent), borderless *filled* secondary buttons, fields and select
//! triggers, hairlines between groups, and opaque floating cards with soft wide shadows.
//!
//! Views assemble their chrome from this module instead of hand-rolling radii, fills, borders
//! and row layouts. Every primitive reads colours from [`ThemeTokens`] / the kit palette and
//! metrics from [`crate::theme::layout`], so light, dark, high-contrast and reduced-transparency
//! all follow from the theme.
//!
//! | Module | What it holds |
//! |---|---|
//! | [`surfaces`] | popover / menu card, dialog sheet, outlined content card, soft well, hairlines, composer shadow |
//! | [`menu`] | [`MenuRow`], section label, separator, header line, search line (plain or around a configured input), disclosure row, [`anchored_menu`] / [`push_context_menu_at`] hosts |
//! | [`nav`] | [`NavRow`], [`NavHeader`], footer bar, empty hint, avatar, [`nav_kit`] for `SidebarRow` |
//! | [`buttons`] | named button constructors, [`disclosure_button`], [`LinkButton`], [`ToolbarButton`] |
//! | [`fields`] | [`FilledField`] (text / search), [`FilledInput`] (configured kit input), [`filled_text_area`], [`SelectTrigger`], [`filled_select`] |
//! | [`toggles`] | settings switch, segmented control + groove, checkbox with label |
//! | [`badges`] | soft / tinted / status (plain or with a glyph) / count badges, monogram tile, status dot, shortcut hint |
//! | [`notices`] | tone-wash [`Banner`], outlined [`Callout`] card (stacked or inline, optionally soft) |
//! | [`trailing`] | [`Trailing`]: the shared trailing slot of menu, nav and list rows |
//! | [`rows`] | [`SettingRow`] (badge, description, meta line, leading tile), [`setting_group`], [`hairline_separated`], [`card_heading`], [`ListRow`], [`page_title`], [`SectionHeader`] |
//! | [`panes`] | [`EmptyState`], [`PaneHeader`], [`TileCard`] |
//! | [`activity`] | thinking orbs and border beams for pending work |
//! | [`trace`] | activity trace: [`TraceSummary`], [`trace_card`], [`TraceStep`], [`TraceNote`], command block, diffstat, working dots |
//!
//! Handlers are closures over `&mut AppState` (plus `&mut Tx` for the `_tx` variants), like the
//! kit's own controls. Builders that wrap a kit control return the kit builder preconfigured
//! (`secondary_button("Save").on_press(..).build(k)`), so every kit option stays available.

use rune::{El, Tx};

use crate::state::AppState;

pub mod activity;
pub mod badges;
pub mod buttons;
pub mod fields;
pub mod icons;
pub mod menu;
pub mod nav;
pub mod notices;
pub mod panes;
pub mod rows;
pub mod surfaces;
pub mod toggles;
pub mod trace;
pub mod trailing;

pub use activity::{BeamLook, BeamPalette, BeamStyle, BorderBeam, OrbSize, ThinkingOrb};
pub use badges::{
    Tone, count_badge, monogram_tile, shortcut_hint, soft_badge, status_badge,
    status_badge_with_icon, status_dot, tinted_badge,
};
pub use buttons::{
    LinkButton, ToolbarButton, danger_button, disclosure_button, ghost_button, primary_button,
    quiet_button, secondary_button,
};
pub use fields::{
    FilledField, FilledInput, SelectTrigger, filled_select, filled_text_area, search_field,
};
pub use menu::{
    MenuRow, anchored_menu, anchored_submenu, menu_disclosure_row, menu_header, menu_search,
    menu_search_input, menu_section_label, menu_separator, push_context_menu_at,
};
pub use nav::{NavHeader, NavRow, avatar, nav_empty_hint, nav_footer, nav_kit, nav_selected_fill};
pub use notices::{Banner, Callout};
pub use panes::{EmptyState, PaneHeader, TileCard};
pub use rows::{
    ListRow, SectionHeader, SettingRow, card_heading, hairline_separated, page_title, setting_group,
};
pub use surfaces::{
    composer_shadows, content_card, dialog_sheet, ghost_trigger_fill, hairline, menu_card,
    menu_card_with_header, popover_inner_radius, popover_surface, soft_well, vertical_hairline,
};
pub use toggles::{checkbox_label, segmented_control, segmented_groove, settings_switch};
pub use trace::{
    TraceNote, TraceStep, TraceSummary, command_block, diff_stat, trace_card, trace_detail_text,
    trace_output, working_dots,
};
pub use trailing::Trailing;

/// A press handler stored by a base builder until it is built.
pub(crate) type Handler = Box<dyn Fn(&mut AppState, &mut Tx)>;

/// Wraps a state-only handler as a [`Handler`].
pub(crate) fn handler(f: impl Fn(&mut AppState) + 'static) -> Handler {
    Box::new(move |s: &mut AppState, _tx: &mut Tx| f(s))
}

/// Attaches `h` as the element's press handler, if there is one.
pub(crate) fn attach_press(e: El, h: Option<Handler>) -> El {
    match h {
        Some(h) => e.on_press(move |s: &mut AppState, tx: &mut Tx| h(s, tx)),
        None => e,
    }
}

/// Opacity of a disabled row or control, matching the kit's disabled dimming.
pub(crate) const DISABLED_OPACITY: f32 = 0.4;
