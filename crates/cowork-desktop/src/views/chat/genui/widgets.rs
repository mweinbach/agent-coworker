//! Native Rune renderer for platform-neutral [`UiNode`] trees produced by the sandboxed GenUI
//! runtime. Every surface, border, ink, and control routes through [`ThemeTokens`], [`Kit`], and
//! [`crate::views::base`] so generated UI looks indistinguishable from hand-built Cowork views
//! with zero props required.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use cowork_protocol::chart::Chart;
use cowork_protocol::genui::{UiNode, UiTheme, canonical_tag};
use cowork_visualization::svg_markup_hash;
use rune::{
    Align, Color, Cursor, El, ImageCache, LineCap, Path, Shape, Span, StrokeStyle, TextEdit,
    TextStyle, Tx, canvas_with, col, el, icon, row, text,
};
use rune_kit::{
    Checkbox, ControlSize, Keybind, Kit, Progress, SegmentedControl, Skeleton, Slider, Spinner,
    TextInput,
};
use serde_json::{Map, Value, json};

use crate::actions::{Action, NativeAction, ShellAction};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout, linear_to_srgb_channel};
use crate::views::base::{self, Tone};
use crate::views::chat::image_preview::GalleryItem;
use crate::views::chat::markdown::{CopyHandler, CopyStateCheck};
use crate::views::chat::{icons, image_preview, interactive_chart, markdown};

use super::data;
use super::host::{GenUiHost, SvgSlot};
use super::viz;
use super::{
    handoff, image_cache_key, image_cell_with_options, prefill_prompt, send_prompt, title_icon,
    tone_for, tone_icon, ui_error_note, ui_note,
};

/// Shared rendering context for a single reactive GenUI block.
pub(super) struct RenderCtx<'a> {
    pub k: &'a Kit,
    pub t: &'a ThemeTokens,
    pub block_key: &'a str,
    pub host: &'a GenUiHost,
    pub workspace_id: Option<&'a str>,
    pub workspace_path: Option<&'a str>,
    pub cache: Option<&'a ImageCache>,
    pub charts: &'a interactive_chart::Charts,
    pub svgs: &'a HashMap<String, SvgSlot>,
    pub inputs: &'a HashMap<String, TextEdit>,
    pub is_copied_fn: Option<CopyStateCheck>,
    pub on_copy: Option<CopyHandler>,
    pub open_select_key: Option<String>,
    pub open_date_key: Option<String>,
    pub gallery_items: Rc<[GalleryItem]>,
    pub gallery_index_by_key: HashMap<String, usize>,
    pub render_md: &'a dyn Fn(&str, &str) -> El,
    pub streaming: bool,
}

impl RenderCtx<'_> {
    pub(super) fn is_copied(&self, key: &str) -> bool {
        self.is_copied_fn.as_ref().is_some_and(|f| f(key))
    }

    pub(super) fn error_note(&self, key: &str, note: &str, detail: &str) -> El {
        ui_error_note(
            self.k,
            self.t,
            key,
            note,
            detail,
            self.host,
            self.is_copied_fn.as_ref(),
            self.on_copy.as_ref(),
        )
    }
}

/// Converts the active [`ThemeTokens`] palette into opaque sRGB hex strings exposed to GenUI JS
/// as `theme` (for inline `<svg>` diagrams and semantic styling).
pub(super) fn ui_theme_from_tokens(k: &Kit, t: &ThemeTokens) -> UiTheme {
    let bg = t.app_bg;
    let hex = |c: Color| color_over_hex(c, bg);
    let _ = k;
    UiTheme {
        dark: t.dark,
        bg: hex(t.app_bg),
        surface: hex(t.panel_bg),
        well: hex(t.fill_soft),
        border: hex(t.border_muted),
        text: hex(t.text_base),
        muted: hex(t.text_muted),
        faint: hex(t.text_faint),
        accent: hex(t.accent),
        accent_soft: hex(t.accent_soft),
        success: hex(t.success),
        warning: hex(t.warning),
        danger: hex(t.danger),
        info: hex(t.info),
        chart: std::array::from_fn(|j| hex(interactive_chart::series_color(t.dark, j))),
    }
}

fn color_over_hex(fg: Color, bg: Color) -> String {
    let a = fg.a.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let to_u8 = |v: f32| {
        (linear_to_srgb_channel(v) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    let r = to_u8(fg.r * a + bg.r * inv);
    let g = to_u8(fg.g * a + bg.g * inv);
    let b = to_u8(fg.b * a + bg.b * inv);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Renders the root of a validated [`UiNode`] tree into a native Rune element.
pub(super) fn render_tree(ctx: &RenderCtx<'_>, node: &UiNode, streaming: bool) -> El {
    let mut inner = render_node(ctx, node, 0).unwrap_or_else(|| col().w_full().min_w(0.0));
    if streaming {
        inner = col()
            .w_full()
            .min_w(0.0)
            .gap(layout::SPACE_SM)
            .child(inner)
            .child(
                row()
                    .items_center()
                    .gap(6.0)
                    .child(
                        icon(&icons::SPARKLES, 12.0)
                            .color(ctx.t.accent)
                            .a11y_hidden(),
                    )
                    .child(
                        text("Updating preview…")
                            .font(ctx.t.caption)
                            .color(ctx.t.text_muted),
                    ),
            );
    }
    inner.key(format!("{}:ui-jsx", ctx.block_key))
}

fn render_node(ctx: &RenderCtx<'_>, node: &UiNode, depth: usize) -> Option<El> {
    if depth > 28 {
        return None;
    }
    match node {
        UiNode::Text { text: s } => {
            if s.is_empty() {
                return None;
            }
            Some(
                text(s.clone())
                    .font(ctx.t.body)
                    .color(ctx.t.text_base)
                    .wrap(),
            )
        }
        UiNode::Fragment { children } => {
            let built: Vec<El> = children
                .iter()
                .filter_map(|c| render_node(ctx, c, depth + 1))
                .collect();
            if built.is_empty() {
                None
            } else if built.len() == 1 {
                built.into_iter().next()
            } else {
                Some(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(layout::SPACE_MD)
                        .children(built),
                )
            }
        }
        UiNode::Element {
            tag,
            key,
            props,
            handlers,
            children,
        } => {
            let el_key = format!("{}:n:{key}", ctx.block_key);
            let canonical = canonical_tag(tag);
            let built = match canonical {
                "Stack" => render_stack(ctx, &el_key, props, children, depth),
                "Row" => render_row(ctx, &el_key, props, children, depth),
                "Grid" => render_grid(ctx, &el_key, props, children, depth),
                "Card" => render_card(ctx, &el_key, props, handlers, children, depth),
                "Well" => render_well(ctx, &el_key, props, handlers, children, depth),
                "Divider" => render_divider(ctx, props),
                "Connector" => render_connector(ctx, props),
                "Spacer" => render_spacer(props),
                "Heading" => render_heading(ctx, tag, props, children),
                "SectionHeader" => render_section_header(ctx, props, children, depth),
                "Text" => render_text(ctx, tag, props, children),
                "Markdown" => render_markdown(ctx, &el_key, props, children),
                "Math" => viz::render_math(ctx, &el_key, props, children),
                "Badge" => render_badge(ctx, props, children),
                "StatusDot" => render_status_dot(ctx, props),
                "Icon" => render_icon(ctx, props),
                "Kbd" => render_kbd(ctx, props, children),
                "Avatar" => render_avatar(ctx, props),
                "AvatarGroup" => render_avatar_group(ctx, props),
                "Stat" => render_stat(ctx, props),
                "Callout" => render_callout(ctx, &el_key, props, children, depth),
                "EmptyState" => render_empty_state(ctx, props, children, depth),
                "KeyValue" => render_key_value(ctx, props, children, depth),
                "Progress" => render_progress(ctx, props),
                "Gauge" => viz::render_gauge(ctx, props),
                "Donut" => viz::render_donut(ctx, props),
                "Sparkline" => viz::render_sparkline(ctx, props),
                "Diff" => render_diff(ctx, props),
                "Table" => data::render_table(ctx, &el_key, props, handlers),
                "CodeBlock" => data::render_code_block(ctx, &el_key, props, children),
                "Terminal" => viz::render_terminal(ctx, &el_key, props, children),
                "Timeline" => viz::render_timeline(ctx, &el_key, props, handlers),
                "Steps" => viz::render_steps(ctx, &el_key, props, handlers),
                "Tree" => viz::render_tree_widget(ctx, &el_key, props, handlers),
                "Chart" => render_chart(ctx, &el_key, props),
                "Mermaid" => render_mermaid(ctx, &el_key, props, children, depth),
                "Svg" => render_svg(ctx, &el_key, props),
                "Image" => render_image(ctx, &el_key, props),
                "QrCode" => viz::render_qr_code(ctx, &el_key, props),
                "Link" => render_link(ctx, props, handlers, children),
                "Spinner" => render_spinner(ctx, props),
                "Skeleton" => render_skeleton(ctx, props),
                "Button" => render_button(ctx, &el_key, props, handlers, children),
                "Checkbox" => render_checkbox(ctx, props, handlers),
                "Switch" => render_switch(ctx, props, handlers),
                "Slider" => render_slider(ctx, &el_key, props, handlers),
                "RangeSlider" => data::render_range_slider(ctx, &el_key, props, handlers),
                "Segmented" => render_segmented(ctx, &el_key, props, handlers),
                "RadioGroup" => data::render_radio_group(ctx, &el_key, props, handlers),
                "Select" => data::render_select(ctx, &el_key, props, handlers),
                "Chips" => data::render_chips(ctx, &el_key, props, handlers),
                "Rating" => data::render_rating(ctx, &el_key, props, handlers),
                "DatePicker" => data::render_date_control(ctx, &el_key, props, handlers, false),
                "Calendar" => data::render_date_control(ctx, &el_key, props, handlers, true),
                "Stepper" => render_stepper(ctx, &el_key, props, handlers),
                "Input" => render_input(ctx, &el_key, props, handlers),
                "TextArea" => data::render_text_area(ctx, &el_key, props, handlers),
                "Disclosure" => render_disclosure(ctx, &el_key, props, handlers, children, depth),
                "Accordion" => render_accordion(ctx, children, depth),
                "FileRow" => render_file_row(ctx, props),
                "Handoff" => render_handoff(ctx, &el_key, props),
                _ => {
                    let built_children: Vec<El> = children
                        .iter()
                        .filter_map(|c| render_node(ctx, c, depth + 1))
                        .collect();
                    if built_children.is_empty() {
                        ui_note(ctx.t, &el_key, "This element isn’t supported.")
                    } else {
                        col()
                            .w_full()
                            .min_w(0.0)
                            .gap(layout::SPACE_SM)
                            .children(built_children)
                    }
                }
            };
            Some(apply_flex_child(built, props).key(el_key))
        }
    }
}

pub(super) fn prop_str<'a>(props: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    props.get(key).and_then(Value::as_str).map(str::trim)
}

pub(super) fn prop_nonempty<'a>(props: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    prop_str(props, key).filter(|s| !s.is_empty())
}

pub(super) fn prop_bool(props: &Map<String, Value>, key: &str) -> Option<bool> {
    props.get(key).and_then(Value::as_bool)
}

pub(super) fn prop_f64(props: &Map<String, Value>, key: &str) -> Option<f64> {
    match props.get(key)? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

pub(super) fn prop_display(props: &Map<String, Value>, key: &str) -> Option<String> {
    match props.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn prop_space(props: &Map<String, Value>, key: &str, default: f32) -> f32 {
    match props.get(key) {
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "none" | "0" => 0.0,
            "xs" => layout::SPACE_XS,
            "sm" => layout::SPACE_SM,
            "md" => layout::SPACE_MD,
            "lg" => layout::SPACE_LG,
            "xl" => layout::SPACE_XL,
            _ => default,
        },
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .map_or(default, |v| (v as f32).clamp(0.0, 48.0)),
        _ => default,
    }
}

fn apply_flex_child(mut node: El, props: &Map<String, Value>) -> El {
    match props.get("grow") {
        Some(Value::Bool(true)) => node = node.grow(1.0).min_w(0.0),
        Some(Value::Number(n)) if n.as_f64().is_some_and(|v| v > 0.0) => {
            node = node
                .grow((n.as_f64().unwrap() as f32).clamp(0.1, 4.0))
                .min_w(0.0);
        }
        _ => {}
    }
    if let Some(w) = prop_f64(props, "minWidth") {
        node = node.min_w((w as f32).clamp(0.0, layout::TRANSCRIPT_MAX_WIDTH));
    }
    if let Some(w) = prop_f64(props, "maxWidth") {
        node = node.max_w((w as f32).clamp(40.0, layout::TRANSCRIPT_MAX_WIDTH));
    }
    if let Some(opacity) = prop_f64(props, "opacity") {
        let clamped = (opacity as f32).clamp(0.0, 1.0);
        if clamped < 0.999 {
            node = node.opacity(clamped);
        }
    } else if prop_bool(props, "dimmed").unwrap_or(false) {
        node = node.opacity(0.4);
    }
    if let Some(tip) = prop_nonempty(props, "tooltip").or_else(|| prop_nonempty(props, "help")) {
        node = node.help(tip.to_owned());
    }
    node
}

fn apply_align(mut node: El, props: &Map<String, Value>) -> El {
    match prop_str(props, "align")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("start" | "left" | "top") => node = node.items_start(),
        Some("center") => node = node.items_center(),
        Some("end" | "right" | "bottom") => node = node.items_end(),
        Some("stretch") => node = node.items_stretch(),
        Some("baseline") => node = node.items_baseline(),
        _ => {}
    }
    match prop_str(props, "justify")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("start" | "left") => node = node.justify_start(),
        Some("center") => node = node.justify_center(),
        Some("end" | "right") => node = node.justify_end(),
        Some("between" | "space-between") => node = node.justify_between(),
        Some("around" | "space-around") => node = node.justify_around(),
        Some("evenly" | "space-evenly") => node = node.justify_evenly(),
        _ => {}
    }
    node
}

pub(super) fn collect_inline_text(children: &[UiNode]) -> String {
    let mut out = String::new();
    for child in children {
        match child {
            UiNode::Text { text: s } => out.push_str(s),
            UiNode::Fragment { children } => out.push_str(&collect_inline_text(children)),
            UiNode::Element { children, .. } => out.push_str(&collect_inline_text(children)),
        }
    }
    out
}

fn all_text_children(children: &[UiNode]) -> bool {
    !children.is_empty()
        && children.iter().all(|c| match c {
            UiNode::Text { .. } => true,
            UiNode::Fragment { children } => all_text_children(children),
            _ => false,
        })
}

fn render_children(ctx: &RenderCtx<'_>, children: &[UiNode], depth: usize) -> Vec<El> {
    let mut out = Vec::with_capacity(children.len());
    let mut pending_text = String::new();
    let flush_text = |buf: &mut String, out: &mut Vec<El>| {
        if !buf.trim().is_empty() {
            out.push(
                text(std::mem::take(buf))
                    .font(ctx.t.body)
                    .color(ctx.t.text_base)
                    .wrap(),
            );
        } else {
            buf.clear();
        }
    };
    for child in children {
        if let UiNode::Text { text: s } = child {
            pending_text.push_str(s);
            continue;
        }
        flush_text(&mut pending_text, &mut out);
        if let Some(el) = render_node(ctx, child, depth + 1) {
            out.push(el);
        }
    }
    flush_text(&mut pending_text, &mut out);
    out
}

fn render_stack(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let gap = prop_space(props, "gap", layout::SPACE_MD);
    let pad = prop_space(props, "padding", 0.0);
    let mut c = col()
        .w_full()
        .min_w(0.0)
        .gap(gap)
        .children(render_children(ctx, children, depth));
    if pad > 0.0 {
        c = c.padding(pad);
    }
    c = apply_align(c, props);
    match prop_str(props, "surface")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("card") => base::content_card(
            ctx.t,
            c.padding(if pad > 0.0 { pad } else { layout::SPACE_LG }),
        ),
        Some("well") => base::soft_well(
            ctx.t,
            c.padding(if pad > 0.0 { pad } else { layout::SPACE_MD }),
        ),
        _ => {
            let _ = el_key;
            c
        }
    }
}

fn render_row(
    ctx: &RenderCtx<'_>,
    _el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let gap = prop_space(props, "gap", layout::SPACE_SM);
    let pad = prop_space(props, "padding", 0.0);
    let wrap = prop_bool(props, "wrap").unwrap_or(true);
    let mut r = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(gap)
        .children(render_children(ctx, children, depth));
    if wrap {
        r = r.flex_wrap();
    }
    if pad > 0.0 {
        r = r.padding(pad);
    }
    apply_align(r, props)
}

fn render_grid(
    ctx: &RenderCtx<'_>,
    _el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let gap = prop_space(props, "gap", layout::SPACE_MD);
    let cols = prop_f64(props, "cols")
        .or_else(|| prop_f64(props, "columns"))
        .map(|n| (n.round() as usize).clamp(1, 6));
    let built = render_children(ctx, children, depth);
    if cols == Some(1) {
        return col().w_full().min_w(0.0).gap(gap).children(built);
    }
    let requested_min_w = prop_f64(props, "minColWidth")
        .map(|w| (w as f32).clamp(80.0, 480.0))
        .unwrap_or_else(|| match cols {
            Some(2) => 220.0,
            Some(3) => 176.0,
            Some(4) => 140.0,
            Some(_) => 100.0,
            None => 190.0,
        });
    let container_max_w = prop_f64(props, "maxWidth")
        .map(|w| (w as f32).clamp(160.0, layout::TRANSCRIPT_MAX_WIDTH))
        .unwrap_or(layout::TRANSCRIPT_MAX_WIDTH);
    let effective_min_w = match cols {
        Some(c) => {
            // Raise the auto-fit floor just above container_max_w / (c + 1) so `cols` caps the
            // maximum column count even when `minColWidth` is smaller, while still wrapping on
            // narrower panes.
            let c_f = c as f32;
            let cap_floor = ((container_max_w - c_f * gap) / (c_f + 1.0)).floor() + 1.0;
            requested_min_w.max(cap_floor.max(80.0))
        }
        None => requested_min_w,
    };
    el().w_full()
        .min_w(0.0)
        .auto_fit_columns(effective_min_w)
        .gap(gap)
        .children(built)
}

fn apply_clickable(
    mut node: El,
    ctx: &RenderCtx<'_>,
    handlers: &BTreeMap<String, String>,
    a11y_label: Option<&str>,
) -> El {
    if let Some(handler) = handlers
        .get("onClick")
        .or_else(|| handlers.get("onPress"))
        .cloned()
    {
        let block_key = ctx.block_key.to_owned();
        node = node.cursor(Cursor::Pointer).focusable(true).on_press(
            move |s: &mut AppState, _tx: &mut rune::Tx| {
                s.chat_ui.genui.dispatch(&block_key, &handler, Value::Null);
            },
        );
        if let Some(label) = a11y_label {
            node = node.label(label.to_owned());
        }
    }
    node
}

fn dashed_border_overlay(radius: f32, stroke_w: f32, color: Color) -> El {
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new().view_box(w, h);
        let inset = stroke_w * 0.5;
        let rw = (w - stroke_w).max(0.0);
        let rh = (h - stroke_w).max(0.0);
        if rw < 1.0 || rh < 1.0 {
            return shape;
        }
        let r = radius.clamp(0.0, rw.min(rh) * 0.5);
        let (x0, y0, x1, y1) = (inset, inset, inset + rw, inset + rh);
        let path = Path::new()
            .move_to([x0 + r, y0])
            .line_to([x1 - r, y0])
            .quad_to([x1, y0], [x1, y0 + r])
            .line_to([x1, y1 - r])
            .quad_to([x1, y1], [x1 - r, y1])
            .line_to([x0 + r, y1])
            .quad_to([x0, y1], [x0, y1 - r])
            .line_to([x0, y0 + r])
            .quad_to([x0, y0], [x0 + r, y0])
            .close();
        let style = StrokeStyle::new()
            .with_cap(LineCap::Round)
            .with_dash_array([5.0, 4.0]);
        shape = shape.stroke_path_styled(&path, stroke_w, &style, color);
        shape
    })
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    .a11y_hidden()
}

fn render_card(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let title = prop_nonempty(props, "title");
    let subtitle = prop_nonempty(props, "subtitle");
    let badge = prop_nonempty(props, "badge");
    let body_prop = prop_nonempty(props, "body");
    let accent = prop_nonempty(props, "accent").or_else(|| prop_nonempty(props, "tone"));
    let active = prop_bool(props, "active").unwrap_or(false);
    let dashed = prop_bool(props, "dashed").unwrap_or(false);
    let collapsible = prop_bool(props, "collapsible").unwrap_or(false);
    let open = prop_bool(props, "open").unwrap_or(true);
    let custom_icon = prop_nonempty(props, "icon").and_then(|n| viz::named_icon(n, ctx.k));
    let gap = prop_space(props, "gap", layout::SPACE_MD);
    let pad = prop_space(props, "padding", layout::SPACE_LG);
    let show_body = !collapsible || open;
    let built_children = if show_body {
        render_children(ctx, children, depth)
    } else {
        Vec::new()
    };
    let has_body = show_body && (body_prop.is_some() || !built_children.is_empty());

    let mut content = col().w_full().min_w(0.0);
    if title.is_some()
        || subtitle.is_some()
        || badge.is_some()
        || custom_icon.is_some()
        || collapsible
    {
        let mut header = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(layout::SPACE_MD)
            .px(layout::SPACE_LG)
            .py(layout::SPACE_MD);
        if let Some(glyph) = custom_icon {
            let tone = accent.map_or(Tone::Neutral, |a| tone_for_opt(Some(a)));
            header = header.child(title_icon(ctx.k, ctx.t, tone, glyph));
        } else if accent.is_some() {
            let tone = tone_for(accent);
            header = header.child(title_icon(ctx.k, ctx.t, tone, tone_icon(tone)));
        }
        let labels = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .children(title.map(|s| {
                text(s.to_owned())
                    .role("heading")
                    .font(ctx.t.title_sm)
                    .color(ctx.t.text_base)
                    .wrap_anywhere()
            }))
            .children(subtitle.map(|s| {
                text(s.to_owned())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_muted)
                    .wrap_anywhere()
            }));
        header = header.child(labels);
        if let Some(badge_text) = badge {
            let tone = prop_nonempty(props, "badgeTone")
                .or_else(|| prop_nonempty(props, "badgeVariant"))
                .map(|bt| tone_for_opt(Some(bt)))
                .unwrap_or_else(|| accent.map_or(Tone::Neutral, |a| tone_for(Some(a))));
            if tone == Tone::Neutral {
                header = header.child(base::soft_badge(ctx.k, ctx.t, badge_text));
            } else {
                header = header.child(base::status_badge(ctx.k, ctx.t, badge_text, tone));
            }
        }
        if collapsible {
            header = header.child(
                icon(&base::icons::CHEVRON_DOWN, layout::ICON_SM)
                    .rotate(if open {
                        0.0
                    } else {
                        -std::f32::consts::FRAC_PI_2
                    })
                    .color(ctx.t.text_muted)
                    .shrink()
                    .a11y_hidden(),
            );
            if let Some(h) = handlers
                .get("onToggle")
                .or_else(|| handlers.get("onChange"))
                .cloned()
            {
                let bk = ctx.block_key.to_owned();
                let next = !open;
                header = header
                    .key(format!("{el_key}:card-toggle"))
                    .role("button")
                    .label(title.unwrap_or("Toggle card").to_owned())
                    .expanded(open)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .hover_fill(ctx.t.hover)
                    .on_press(move |s: &mut AppState| {
                        s.chat_ui.genui.dispatch(&bk, &h, json!(next));
                    });
            }
        }
        content = content.child(header);
        if has_body {
            content = content.child(base::hairline(ctx.t));
        }
    }
    if has_body {
        let mut body_col = col().w_full().min_w(0.0).padding(pad).gap(gap);
        if let Some(md) = body_prop {
            body_col = body_col.child((ctx.render_md)(md, &format!("{el_key}:md")));
        }
        body_col = body_col.children(built_children);
        content = content.child(body_col);
    }
    let explicit_tone = accent
        .map(|a| tone_for_opt(Some(a)))
        .filter(|t| *t != Tone::Neutral);
    let border_tone = explicit_tone.unwrap_or(Tone::Accent);
    let border_color = if active {
        border_tone.ink(ctx.t)
    } else if dashed {
        explicit_tone.map_or(ctx.t.border_strong, |t| ctx.k.alpha(t.ink(ctx.t), 0.5))
    } else {
        ctx.t.border_muted
    };
    let stroke_w = if active { 1.5 } else { 1.0 };
    let mut card = if dashed {
        col()
            .w_full()
            .min_w(0.0)
            .radius(layout::RADIUS_LG)
            .clip_rounded(layout::RADIUS_LG)
            .fill(ctx.t.panel_bg)
            .child(dashed_border_overlay(
                layout::RADIUS_LG,
                stroke_w,
                border_color,
            ))
            .child(content)
    } else if active {
        base::content_card(ctx.t, content).border(stroke_w, border_color)
    } else {
        base::content_card(ctx.t, content)
    };
    let clickable = handlers.contains_key("onClick") || handlers.contains_key("onPress");
    if clickable {
        if !dashed {
            card = card.hover_border(if active {
                border_color
            } else {
                ctx.t.border_strong
            });
        }
        card = apply_clickable(card, ctx, handlers, title);
    }
    card
}

fn render_well(
    ctx: &RenderCtx<'_>,
    _el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let gap = prop_space(props, "gap", layout::SPACE_SM);
    let pad = prop_space(props, "padding", layout::SPACE_MD);
    let title = prop_nonempty(props, "title").or_else(|| prop_nonempty(props, "label"));
    let tone = prop_nonempty(props, "tone");
    let active = prop_bool(props, "active").unwrap_or(false);
    let dashed = prop_bool(props, "dashed").unwrap_or(false);
    let show_border = prop_bool(props, "border").unwrap_or(dashed || active);
    let surface_is_panel = matches!(
        prop_str(props, "surface")
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("panel" | "card")
    );
    let resolved = tone.map(|t| tone_for_opt(Some(t))).unwrap_or(if active {
        Tone::Accent
    } else {
        Tone::Neutral
    });
    let header_color = if active || resolved != Tone::Neutral {
        resolved.ink(ctx.t)
    } else {
        ctx.t.text_muted
    };
    let inner = apply_align(
        col()
            .w_full()
            .min_w(0.0)
            .padding(pad)
            .gap(gap)
            .children(title.map(|s| {
                text(s.to_owned())
                    .font(TextStyle {
                        weight: 600.0,
                        ..ctx.t.caption
                    })
                    .color(header_color)
                    .wrap_anywhere()
            }))
            .children(render_children(ctx, children, depth)),
        props,
    );
    let fill = if active {
        resolved.fill(ctx.k, ctx.t)
    } else if surface_is_panel {
        ctx.t.panel_bg
    } else if tone.is_some() {
        resolved.fill(ctx.k, ctx.t)
    } else {
        ctx.t.fill_soft
    };
    let stroke_w = if active { 1.5 } else { 1.0 };
    let border_color = if active {
        resolved.ink(ctx.t)
    } else if resolved != Tone::Neutral {
        ctx.k.alpha(resolved.ink(ctx.t), 0.4)
    } else if dashed {
        ctx.t.border_strong
    } else {
        ctx.t.border_muted
    };
    let mut node = if dashed {
        col()
            .w_full()
            .min_w(0.0)
            .radius(layout::RADIUS_MD)
            .fill(fill)
            .child(dashed_border_overlay(
                layout::RADIUS_MD,
                stroke_w,
                border_color,
            ))
            .child(inner)
    } else if show_border {
        inner
            .radius(layout::RADIUS_MD)
            .fill(fill)
            .border(stroke_w, border_color)
    } else if surface_is_panel || tone.is_some() {
        inner.radius(layout::RADIUS_MD).fill(fill)
    } else {
        base::soft_well(ctx.t, inner)
    };
    let clickable = handlers.contains_key("onClick") || handlers.contains_key("onPress");
    if clickable {
        if !dashed {
            if !show_border {
                node = node.border(1.0, ctx.t.border_muted);
            }
            node = node.hover_border(if active {
                border_color
            } else {
                ctx.t.border_strong
            });
        }
        node = apply_clickable(node, ctx, handlers, title);
    }
    node
}

fn connector_segment(
    horizontal: bool,
    length: f32,
    arrow_start: bool,
    arrow_end: bool,
    dashed: bool,
    color: Color,
) -> El {
    let thickness = 14.0;
    let (cw, ch) = if horizontal {
        (length, thickness)
    } else {
        (thickness, length)
    };
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new().view_box(w, h);
        if w <= 0.0 || h <= 0.0 {
            return shape;
        }
        let head_len = 5.5_f32;
        let head_half = 4.0_f32;
        let stroke_w = 1.5_f32;
        let (p0, p1, tip0, tip1) = if horizontal {
            let cy = h * 0.5;
            (
                [if arrow_start { head_len - 1.0 } else { 0.0 }, cy],
                [
                    if arrow_end {
                        (w - head_len + 1.0).max(0.0)
                    } else {
                        w
                    },
                    cy,
                ],
                [0.0, cy],
                [w, cy],
            )
        } else {
            let cx = w * 0.5;
            (
                [cx, if arrow_start { head_len - 1.0 } else { 0.0 }],
                [
                    cx,
                    if arrow_end {
                        (h - head_len + 1.0).max(0.0)
                    } else {
                        h
                    },
                ],
                [cx, 0.0],
                [cx, h],
            )
        };
        let span_ok = if horizontal {
            p1[0] > p0[0] + 0.5
        } else {
            p1[1] > p0[1] + 0.5
        };
        if span_ok {
            if dashed {
                let style = StrokeStyle::new()
                    .with_cap(LineCap::Butt)
                    .with_dash_array([4.0, 3.0]);
                shape = shape.stroke_styled([p0, p1], false, stroke_w, style, color);
            } else {
                shape = shape.line(p0, p1, stroke_w, LineCap::Butt, color);
            }
        }
        if arrow_start {
            let tri = if horizontal {
                [
                    tip0,
                    [tip0[0] + head_len, tip0[1] - head_half],
                    [tip0[0] + head_len, tip0[1] + head_half],
                ]
            } else {
                [
                    tip0,
                    [tip0[0] - head_half, tip0[1] + head_len],
                    [tip0[0] + head_half, tip0[1] + head_len],
                ]
            };
            shape = shape.fill(tri, color);
        }
        if arrow_end {
            let tri = if horizontal {
                [
                    tip1,
                    [tip1[0] - head_len, tip1[1] - head_half],
                    [tip1[0] - head_len, tip1[1] + head_half],
                ]
            } else {
                [
                    tip1,
                    [tip1[0] - head_half, tip1[1] - head_len],
                    [tip1[0] + head_half, tip1[1] - head_len],
                ]
            };
            shape = shape.fill(tri, color);
        }
        shape
    })
    .size(cw, ch)
    .shrink()
    .a11y_hidden()
}

fn render_connector(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let dir = prop_str(props, "direction")
        .or_else(|| prop_str(props, "dir"))
        .unwrap_or("down")
        .to_ascii_lowercase();
    let (horizontal, dir_start, dir_end) = match dir.as_str() {
        "right" | "horizontal" | "row" => (true, false, true),
        "left" => (true, true, false),
        "both" | "lr" | "rl" | "both-x" => (true, true, true),
        "up" => (false, true, false),
        "tb" | "ud" | "both-y" => (false, true, true),
        _ => (false, false, true),
    };
    let bidi = prop_bool(props, "bidirectional").unwrap_or(false);
    let show_arrow = prop_bool(props, "arrow").unwrap_or(true);
    let arrow_start = show_arrow && (dir_start || bidi);
    let arrow_end = show_arrow && (dir_end || bidi);
    let dashed = prop_bool(props, "dashed").unwrap_or(false);
    let label = prop_nonempty(props, "label");
    let tone = prop_nonempty(props, "tone")
        .map(|t| tone_for_opt(Some(t)))
        .filter(|t| *t != Tone::Neutral);
    let color = tone.map_or(ctx.t.border_strong, |t| t.ink(ctx.t));
    let seg_len = prop_f64(props, "length")
        .or_else(|| prop_f64(props, "size"))
        .map(|v| (v as f32).clamp(10.0, 160.0))
        .unwrap_or(if label.is_some() { 18.0 } else { 28.0 });

    let container = if horizontal {
        row().items_center().justify_center().shrink()
    } else {
        col().w_full().items_center().justify_center()
    };
    if let Some(lbl) = label {
        let pill_border = tone
            .map(|t| ctx.k.alpha(t.ink(ctx.t), 0.35))
            .unwrap_or(ctx.t.border_muted);
        let pill_ink = tone.map_or(ctx.t.text_muted, |t| t.ink(ctx.t));
        let pill = el()
            .px(8.0)
            .py(2.0)
            .radius(layout::RADIUS_SM)
            .fill(ctx.t.panel_bg)
            .border(1.0, pill_border)
            .shrink()
            .child(text(lbl.to_owned()).font(ctx.t.caption).color(pill_ink));
        container
            .child(connector_segment(
                horizontal,
                seg_len,
                arrow_start,
                false,
                dashed,
                color,
            ))
            .child(pill)
            .child(connector_segment(
                horizontal, seg_len, false, arrow_end, dashed, color,
            ))
    } else {
        container.child(connector_segment(
            horizontal,
            seg_len,
            arrow_start,
            arrow_end,
            dashed,
            color,
        ))
    }
}

fn render_divider(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    if prop_bool(props, "vertical").unwrap_or(false) {
        base::vertical_hairline(ctx.t)
    } else {
        base::hairline(ctx.t)
    }
}

fn render_spacer(props: &Map<String, Value>) -> El {
    if props.contains_key("size") {
        let sz = prop_space(props, "size", layout::SPACE_MD);
        el().size(sz, sz).shrink()
    } else {
        el().grow(1.0).min_w(0.0).min_h(0.0)
    }
}

fn render_heading(
    ctx: &RenderCtx<'_>,
    raw_tag: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
) -> El {
    let default_level = match raw_tag {
        "h1" => 1,
        "h3" => 3,
        "h4" | "h5" | "h6" => 4,
        _ => 2,
    };
    let level = prop_f64(props, "level")
        .map(|n| (n.round() as u8).clamp(1, 4))
        .unwrap_or(default_level);
    let font = match level {
        1 => ctx.t.display,
        2 => ctx.t.title,
        3 => ctx.t.title_sm,
        _ => ctx.t.label,
    };
    let content = prop_display(props, "value").unwrap_or_else(|| collect_inline_text(children));
    text(content)
        .role("heading")
        .level(u32::from(level))
        .font(font)
        .color(ctx.t.text_base)
        .wrap()
}

#[derive(Clone, Copy, Default)]
struct InlineStyle {
    weight: Option<f32>,
    italic: bool,
    mono: bool,
    color: Option<Color>,
    bg: Option<Color>,
    size: Option<f32>,
    strike: bool,
}

impl InlineStyle {
    fn has_span_attrs(self) -> bool {
        self.weight.is_some()
            || self.italic
            || self.mono
            || self.color.is_some()
            || self.bg.is_some()
            || self.size.is_some()
    }

    fn to_span(self, start: usize, end: usize) -> Span {
        let mut s = Span::new(start, end);
        if let Some(w) = self.weight {
            s = s.weight(w);
        }
        if self.italic {
            s = s.italic();
        }
        if self.mono {
            s = s.mono();
        }
        if let Some(c) = self.color {
            s = s.color(c);
        }
        if let Some(bg) = self.bg {
            s = s.bg(bg, 1.5);
        }
        if let Some(sz) = self.size {
            s = s.size(sz);
        }
        s
    }
}

fn has_rich_inline_children(children: &[UiNode]) -> bool {
    children.iter().any(|c| match c {
        UiNode::Text { .. } => false,
        UiNode::Fragment { children } => has_rich_inline_children(children),
        UiNode::Element { tag, children, .. } => {
            canonical_tag(tag) == "Text" || has_rich_inline_children(children)
        }
    })
}

fn parse_text_weight(raw: Option<&str>) -> Option<f32> {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("normal" | "regular") => Some(400.0),
        Some("medium") => Some(500.0),
        Some("semibold") => Some(600.0),
        Some("bold") => Some(700.0),
        _ => None,
    }
}

fn resolve_inline_style(
    ctx: &RenderCtx<'_>,
    base_size: f32,
    parent: InlineStyle,
    raw_tag: &str,
    props: &Map<String, Value>,
) -> InlineStyle {
    let mut next = parent;
    match raw_tag {
        "strong" | "b" => next.weight = Some(650.0),
        "em" | "i" => next.italic = true,
        "code" => {
            next.mono = true;
            next.size = Some((base_size * 0.9).max(10.0));
            next.bg = Some(ctx.t.code_bg);
        }
        "small" => next.size = Some(ctx.t.ui_small.size),
        _ => {}
    }
    if let Some(sz) = prop_str(props, "size")
        .map(str::to_ascii_lowercase)
        .as_deref()
        .and_then(|s| match s {
            "xs" => Some(ctx.t.caption.size),
            "sm" => Some(ctx.t.ui_small.size),
            "lg" => Some(ctx.t.body_lg.size),
            "xl" => Some(22.0),
            "2xl" => Some(28.0),
            _ => None,
        })
    {
        next.size = Some(sz);
    }
    if let Some(mono) = prop_bool(props, "mono") {
        next.mono = mono;
        if mono && next.bg.is_none() {
            next.size = Some((next.size.unwrap_or(base_size) * 0.9).max(10.0));
            next.bg = Some(ctx.t.code_bg);
        }
    }
    if let Some(italic) = prop_bool(props, "italic") {
        next.italic = italic;
    }
    if let Some(w) = parse_text_weight(prop_str(props, "weight")) {
        next.weight = Some(w);
    }
    if let Some(tone) = prop_nonempty(props, "tone") {
        next.color = Some(tone_for_opt(Some(tone)).ink(ctx.t));
    } else if prop_bool(props, "muted").unwrap_or(false) {
        next.color = Some(ctx.t.text_muted);
    } else if prop_bool(props, "faint").unwrap_or(false) {
        next.color = Some(ctx.t.text_faint);
    }
    if prop_bool(props, "strike").unwrap_or(false) {
        next.strike = true;
    }
    next
}

fn collect_inline_runs(
    ctx: &RenderCtx<'_>,
    base_size: f32,
    children: &[UiNode],
    style: InlineStyle,
    plain: &mut String,
    spans: &mut Vec<Span>,
    strikes: &mut Vec<(usize, usize)>,
) {
    for child in children {
        match child {
            UiNode::Text { text: s } => {
                if s.is_empty() {
                    continue;
                }
                let start = plain.len();
                plain.push_str(s);
                let end = plain.len();
                if style.has_span_attrs() {
                    spans.push(style.to_span(start, end));
                }
                if style.strike {
                    strikes.push((start, end));
                }
            }
            UiNode::Fragment { children } => {
                collect_inline_runs(ctx, base_size, children, style, plain, spans, strikes);
            }
            UiNode::Element {
                tag,
                props,
                children,
                ..
            } => {
                let next_style = if canonical_tag(tag) == "Text" {
                    resolve_inline_style(ctx, base_size, style, tag, props)
                } else {
                    style
                };
                if let Some(val) = prop_display(props, "value")
                    && canonical_tag(tag) == "Text"
                {
                    let start = plain.len();
                    plain.push_str(&val);
                    let end = plain.len();
                    if next_style.has_span_attrs() {
                        spans.push(next_style.to_span(start, end));
                    }
                    if next_style.strike {
                        strikes.push((start, end));
                    }
                } else {
                    collect_inline_runs(
                        ctx, base_size, children, next_style, plain, spans, strikes,
                    );
                }
            }
        }
    }
}

fn render_text(
    ctx: &RenderCtx<'_>,
    raw_tag: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
) -> El {
    let mut font = match prop_str(props, "size")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("xs") => ctx.t.caption,
        Some("sm") => ctx.t.ui_small,
        Some("lg") => ctx.t.body_lg,
        Some("xl") => TextStyle::new(22.0, 600.0).lh(28.0),
        Some("2xl") => TextStyle::new(28.0, 600.0).lh(34.0),
        _ if raw_tag == "small" => ctx.t.ui_small,
        _ => ctx.t.body,
    };
    let is_code_root = prop_bool(props, "mono").unwrap_or(raw_tag == "code");
    if is_code_root {
        font = TextStyle {
            size: font.size,
            line_height: font.line_height,
            ..ctx.t.code
        };
    }
    font.weight = parse_text_weight(prop_str(props, "weight")).unwrap_or(
        if matches!(raw_tag, "strong" | "b") {
            650.0
        } else {
            font.weight
        },
    );
    if prop_bool(props, "tabular").unwrap_or(false) {
        font = TextStyle {
            features: "'tnum' 1",
            ..font
        };
    }
    let color = if let Some(tone) = prop_nonempty(props, "tone") {
        tone_for_opt(Some(tone)).ink(ctx.t)
    } else if prop_bool(props, "muted").unwrap_or(false) {
        ctx.t.text_muted
    } else if prop_bool(props, "faint").unwrap_or(false) {
        ctx.t.text_faint
    } else {
        ctx.t.text_base
    };
    let outer_italic = prop_bool(props, "italic").unwrap_or(matches!(raw_tag, "em" | "i"));
    let outer_strike = prop_bool(props, "strike").unwrap_or(false);
    let value_prop = prop_display(props, "value");
    let (content, spans, strikes) = if value_prop.is_none() && has_rich_inline_children(children) {
        let mut plain = String::new();
        let mut spans = Vec::new();
        let mut strikes = Vec::new();
        let base_inline = InlineStyle {
            italic: outer_italic,
            strike: outer_strike,
            bg: (raw_tag == "code").then_some(ctx.t.code_bg),
            ..Default::default()
        };
        collect_inline_runs(
            ctx,
            font.size,
            children,
            base_inline,
            &mut plain,
            &mut spans,
            &mut strikes,
        );
        (plain, spans, strikes)
    } else {
        let content = value_prop.unwrap_or_else(|| collect_inline_text(children));
        let mut spans = Vec::new();
        if !content.is_empty() && (outer_italic || raw_tag == "code") {
            let mut s = Span::new(0, content.len());
            if outer_italic {
                s = s.italic();
            }
            if raw_tag == "code" {
                s = s.bg(ctx.t.code_bg, 1.5);
            }
            spans.push(s);
        }
        let strikes = if outer_strike && !content.is_empty() {
            vec![(0, content.len())]
        } else {
            Vec::new()
        };
        (content, spans, strikes)
    };
    let mut node = text(content).font(font).color(color);
    if !spans.is_empty() {
        node = node.spans(spans);
    }
    if prop_bool(props, "wrap").unwrap_or(true) {
        node = node.wrap();
    } else {
        node = node.truncate();
    }
    match prop_str(props, "align")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("center") => node = node.align(Align::Center),
        Some("right" | "end") => node = node.align(Align::End),
        Some("left" | "start") => node = node.align(Align::Start),
        _ => {}
    }
    for (start, end) in strikes {
        node = node.strike(start, end, None);
    }
    node
}

fn render_markdown(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
) -> El {
    let md = prop_nonempty(props, "content")
        .or_else(|| prop_nonempty(props, "body"))
        .or_else(|| prop_nonempty(props, "value"))
        .map(str::to_owned)
        .unwrap_or_else(|| collect_inline_text(children));
    if md.trim().is_empty() {
        return col().w_full().min_w(0.0);
    }
    (ctx.render_md)(&md, &format!("{el_key}:md"))
}

pub(super) fn tone_for_opt(name: Option<&str>) -> Tone {
    match name.unwrap_or_default().to_ascii_lowercase().as_str() {
        "neutral" | "muted" | "default" | "gray" => Tone::Neutral,
        "danger" | "error" | "red" | "negative" => Tone::Danger,
        "success" | "green" | "positive" => Tone::Success,
        "warning" | "warn" | "yellow" | "amber" => Tone::Warning,
        "info" | "blue" => Tone::Info,
        "accent" | "primary" | "tip" => Tone::Accent,
        _ => Tone::Neutral,
    }
}

fn render_badge(ctx: &RenderCtx<'_>, props: &Map<String, Value>, children: &[UiNode]) -> El {
    let label = prop_display(props, "label")
        .or_else(|| prop_display(props, "value"))
        .unwrap_or_else(|| collect_inline_text(children));
    let tone =
        tone_for_opt(prop_nonempty(props, "tone").or_else(|| prop_nonempty(props, "variant")));
    if prop_bool(props, "count").unwrap_or(false) && tone == Tone::Neutral {
        return base::count_badge(ctx.k, ctx.t, label);
    }
    if let Some(glyph) = prop_nonempty(props, "icon").and_then(|n| viz::named_icon(n, ctx.k)) {
        return base::status_badge_with_icon(ctx.k, ctx.t, label, tone, glyph);
    }
    if prop_bool(props, "dot").unwrap_or(false) {
        let ink = tone.ink(ctx.t);
        return row()
            .items_center()
            .h(layout::BADGE_HEIGHT)
            .px(layout::BADGE_PX)
            .radius(layout::RADIUS_SM)
            .fill(tone.fill(ctx.k, ctx.t))
            .gap(5.0)
            .shrink()
            .child(base::status_dot(ink))
            .child(text(label).font(ctx.k.ty.small_medium).color(ink));
    }
    if tone == Tone::Neutral {
        base::soft_badge(ctx.k, ctx.t, label)
    } else {
        base::status_badge(ctx.k, ctx.t, label, tone)
    }
}

fn render_stat(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let label = prop_nonempty(props, "label");
    let value = prop_display(props, "value").unwrap_or_else(|| "—".to_owned());
    let hint = prop_nonempty(props, "hint").or_else(|| prop_nonempty(props, "delta"));
    let stat_icon = prop_nonempty(props, "icon").and_then(|n| viz::named_icon(n, ctx.k));
    let spark_values = viz::parse_sparkline_values(props.get("sparkline"));
    let tone = prop_nonempty(props, "tone")
        .map(|t| tone_for_opt(Some(t)))
        .filter(|t| *t != Tone::Neutral);
    let value_color = if hint.is_none() {
        tone.map_or(ctx.t.text_base, |t| t.ink(ctx.t))
    } else {
        ctx.t.text_base
    };
    let number_style = if value.chars().count() > 12 {
        TextStyle {
            features: "'tnum' 1",
            ..ctx.t.title
        }
    } else {
        TextStyle {
            features: "'tnum' 1",
            ..TextStyle::new(24.0, 550.0).lh(30.0)
        }
    };
    let mut card = col()
        .w_full()
        .min_w(120.0)
        .gap(3.0)
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD)
        .radius(layout::RADIUS_LG)
        .fill(ctx.t.fill_soft);
    if label.is_some() || stat_icon.is_some() {
        card = card.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(6.0)
                .children(label.map(|s| {
                    text(s.to_owned())
                        .font(ctx.t.label)
                        .color(ctx.t.text_muted)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0)
                }))
                .children(stat_icon.map(|g| {
                    icon(g, layout::ICON_SM)
                        .color(tone.map_or(ctx.t.text_muted, |t| t.ink(ctx.t)))
                        .shrink()
                        .a11y_hidden()
                })),
        );
    }
    card = card
        .child(
            text(value)
                .font(number_style)
                .color(value_color)
                .wrap_anywhere(),
        )
        .children(hint.map(|s| {
            text(s.to_owned())
                .font(ctx.t.caption)
                // The accent marks emphasis, not a verdict, and beside a number it reads as a bad one.
                .color(match tone {
                    Some(tone) if tone != Tone::Accent => tone.ink(ctx.t),
                    _ => ctx.t.text_muted,
                })
                .wrap_anywhere()
        }));
    if !spark_values.is_empty() {
        let spark_color = tone.map_or(ctx.t.accent, |t| t.ink(ctx.t));
        card = card.child(el().w_full().pt(4.0).child(viz::sparkline_el(
            ctx.t,
            spark_values,
            "area",
            spark_color,
            None,
            26.0,
            true,
            None,
            None,
        )));
    }
    card
}

fn render_callout(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let kind = prop_nonempty(props, "kind")
        .or_else(|| prop_nonempty(props, "tone"))
        .unwrap_or("info");
    let tone = tone_for(Some(kind));
    let glyph = if kind.eq_ignore_ascii_case("tip") || kind.eq_ignore_ascii_case("idea") {
        &icons::LIGHTBULB
    } else {
        tone_icon(tone)
    };
    let title = prop_nonempty(props, "title");
    let body_prop = prop_nonempty(props, "body");
    let mut labels = col()
        .min_w(0.0)
        .grow(1.0)
        .gap(layout::SPACE_XS)
        .children(title.map(|s| {
            text(s.to_owned())
                .role("heading")
                .font(ctx.t.title_sm)
                .color(ctx.t.text_base)
                .wrap_anywhere()
        }))
        .children(body_prop.map(|md| (ctx.render_md)(md, &format!("{el_key}:body"))));
    if all_text_children(children) {
        let md = collect_inline_text(children);
        if !md.trim().is_empty() {
            labels = labels.child((ctx.render_md)(&md, &format!("{el_key}:md")));
        }
    } else {
        labels = labels.children(render_children(ctx, children, depth));
    }
    row()
        .w_full()
        .items_start()
        .gap(layout::ROW_GAP)
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD)
        .radius(layout::RADIUS_LG)
        .fill(
            ctx.k
                .alpha(tone.ink(ctx.t), if ctx.t.dark { 0.115 } else { 0.075 }),
        )
        .border(1.0, ctx.k.alpha(tone.ink(ctx.t), 0.18))
        .child(
            icon(glyph, layout::ROW_ICON)
                .color(tone.ink(ctx.t))
                .mt(1.0)
                .a11y_hidden(),
        )
        .child(labels)
}

fn render_key_value(
    ctx: &RenderCtx<'_>,
    props: &Map<String, Value>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let label = prop_nonempty(props, "label").unwrap_or("");
    let hint = prop_nonempty(props, "hint");
    let value = prop_display(props, "value");
    let val_style = TextStyle {
        weight: 550.0,
        features: "'tnum' 1",
        ..ctx.t.body
    };
    let value_color = prop_nonempty(props, "tone")
        .map(|t| tone_for_opt(Some(t)).ink(ctx.t))
        .unwrap_or(ctx.t.text_base);
    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label.to_owned())
                .font(ctx.t.body)
                .color(ctx.t.text_muted)
                .wrap(),
        )
        .children(hint.map(|h| {
            text(h.to_owned())
                .font(ctx.t.caption)
                .color(ctx.t.text_faint)
                .wrap()
        }));
    let mut r = row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .justify_between()
        .gap(layout::SPACE_MD)
        .py(layout::SPACE_XS)
        .child(left);
    if let Some(v) = value {
        r = r.child(
            text(v)
                .font(val_style)
                .color(value_color)
                .align(Align::End)
                .wrap_anywhere()
                .shrink()
                .min_w(0.0)
                .max_w_frac(0.65),
        );
    } else {
        r = r.children(render_children(ctx, children, depth));
    }
    r
}

fn render_progress(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    if let Some(raw_segments) = props
        .get("segments")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
    {
        struct Seg<'a> {
            value: f64,
            color: Color,
            label: Option<&'a str>,
            value_text: Option<&'a str>,
        }
        let mut segments = Vec::new();
        for (idx, item) in raw_segments.iter().take(12).enumerate() {
            let Some(map) = item.as_object() else {
                continue;
            };
            let val = prop_f64(map, "value").unwrap_or(0.0).max(0.0);
            let color = match prop_nonempty(map, "tone") {
                Some(t_name) => match tone_for_opt(Some(t_name)) {
                    Tone::Neutral => ctx.t.border_strong,
                    other => other.ink(ctx.t),
                },
                None => interactive_chart::series_color(ctx.t.dark, idx),
            };
            segments.push(Seg {
                value: val,
                color,
                label: prop_nonempty(map, "label"),
                value_text: prop_nonempty(map, "valueText"),
            });
        }
        if !segments.is_empty() {
            let sum: f64 = segments.iter().map(|s| s.value).sum();
            let total = prop_f64(props, "max")
                .filter(|&m| m > 0.0)
                .map_or(sum, |m| m.max(sum))
                .max(0.0001);
            let active_count = segments.iter().filter(|s| s.value > 0.0).count();
            let mut track = row()
                .w_full()
                .min_w(0.0)
                .h(8.0)
                .radius(4.0)
                .fill(ctx.t.fill_soft)
                .clip_rounded(4.0)
                .gap(if active_count > 1 { 1.5 } else { 0.0 });
            for seg in &segments {
                if seg.value > 0.0 {
                    track = track.child(
                        el().h_full()
                            .min_w(0.0)
                            .grow(seg.value as f32)
                            .fill(seg.color),
                    );
                }
            }
            if sum < total {
                track = track.child(el().h_full().min_w(0.0).grow((total - sum) as f32));
            }
            let label = prop_nonempty(props, "label");
            let value_text = prop_nonempty(props, "valueText");
            let show_value = prop_bool(props, "showValue").unwrap_or(false);
            let show_legend = prop_bool(props, "showLegend").unwrap_or(true);
            let mut out = col().w_full().min_w(0.0).gap(6.0);
            if label.is_some() || value_text.is_some() {
                let mut header = row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0);
                if let Some(l) = label {
                    header = header.child(
                        text(l.to_owned())
                            .font(ctx.t.ui_small)
                            .color(ctx.t.text_muted)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    );
                }
                if let Some(vt) = value_text {
                    header = header.child(
                        text(vt.to_owned())
                            .font(TextStyle {
                                weight: 550.0,
                                features: "'tnum' 1",
                                ..ctx.t.ui_small
                            })
                            .color(ctx.t.text_base)
                            .shrink(),
                    );
                }
                out = out.child(header);
            }
            out = out.child(track);
            if show_legend && segments.iter().any(|s| s.label.is_some()) {
                let mut legend = row().w_full().min_w(0.0).flex_wrap().gap(10.0);
                for seg in &segments {
                    let Some(lbl) = seg.label else {
                        continue;
                    };
                    let mut entry = row()
                        .items_center()
                        .gap(5.0)
                        .shrink()
                        .child(el().size(8.0, 8.0).radius(2.5).fill(seg.color).shrink())
                        .child(
                            text(lbl.to_owned())
                                .font(ctx.t.caption)
                                .color(ctx.t.text_muted),
                        );
                    let display_val = seg
                        .value_text
                        .map(str::to_owned)
                        .or_else(|| show_value.then(|| format_number(seg.value)));
                    if let Some(dv) = display_val {
                        entry = entry.child(
                            text(dv)
                                .font(TextStyle {
                                    weight: 550.0,
                                    features: "'tnum' 1",
                                    ..ctx.t.caption
                                })
                                .color(ctx.t.text_base),
                        );
                    }
                    legend = legend.child(entry);
                }
                out = out.child(legend);
            }
            return out;
        }
    }
    let max = prop_f64(props, "max").unwrap_or(100.0).max(0.0001);
    let raw = prop_f64(props, "value");
    let frac = raw.map(|v| ((v / max) as f32).clamp(0.0, 1.0));
    let mut p = Progress::new(frac);
    if let Some(label) = prop_nonempty(props, "label") {
        p = p.label(label);
    }
    if let Some(vt) = prop_nonempty(props, "valueText") {
        p = p.show_value().value_text(vt);
    } else if prop_bool(props, "showValue").unwrap_or(false) {
        p = p.show_value();
    }
    if let Some(tone) = prop_nonempty(props, "tone") {
        p = p.color(tone_for_opt(Some(tone)).ink(ctx.t));
    }
    p.build(ctx.k)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal,
    Remove,
    Add,
}

fn bounded_lcs<'a>(a: &[&'a str], b: &[&'a str]) -> Option<Vec<(DiffOp, &'a str)>> {
    const MAX_TOKENS: usize = 320;
    if a.len() > MAX_TOKENS || b.len() > MAX_TOKENS {
        return None;
    }
    let m = a.len();
    let n = b.len();
    let mut dp = vec![0u16; (m + 1) * (n + 1)];
    let stride = n + 1;
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * stride + j] = if a[i] == b[j] {
                dp[(i + 1) * stride + (j + 1)] + 1
            } else {
                dp[(i + 1) * stride + j].max(dp[i * stride + (j + 1)])
            };
        }
    }
    let mut ops = Vec::with_capacity(m + n);
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if a[i] == b[j] {
            ops.push((DiffOp::Equal, a[i]));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)] {
            ops.push((DiffOp::Remove, a[i]));
            i += 1;
        } else {
            ops.push((DiffOp::Add, b[j]));
            j += 1;
        }
    }
    while i < m {
        ops.push((DiffOp::Remove, a[i]));
        i += 1;
    }
    while j < n {
        ops.push((DiffOp::Add, b[j]));
        j += 1;
    }
    Some(ops)
}

fn render_diff(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let before = prop_str(props, "before")
        .or_else(|| prop_str(props, "original"))
        .unwrap_or("");
    let after = prop_str(props, "after")
        .or_else(|| prop_str(props, "revised"))
        .unwrap_or("");
    let mode = prop_str(props, "mode").unwrap_or("auto");
    let use_lines =
        mode.eq_ignore_ascii_case("lines") || before.contains('\n') || after.contains('\n');
    let add_bg = ctx
        .k
        .alpha(ctx.t.success, if ctx.t.dark { 0.18 } else { 0.14 });
    let rem_bg = ctx
        .k
        .alpha(ctx.t.danger, if ctx.t.dark { 0.18 } else { 0.14 });

    if use_lines {
        let a: Vec<&str> = before.lines().collect();
        let b: Vec<&str> = after.lines().collect();
        let ops = bounded_lcs(&a, &b).unwrap_or_else(|| {
            a.iter()
                .map(|&l| (DiffOp::Remove, l))
                .chain(b.iter().map(|&l| (DiffOp::Add, l)))
                .collect()
        });
        let rows = ops.into_iter().map(|(op, line)| {
            let (prefix, bg, ink) = match op {
                DiffOp::Equal => (" ", Color::TRANSPARENT, ctx.t.text_base),
                DiffOp::Remove => ("−", rem_bg, ctx.t.danger),
                DiffOp::Add => ("+", add_bg, ctx.t.success),
            };
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(8.0)
                .px(layout::SPACE_SM)
                .py(2.0)
                .radius(layout::RADIUS_XS)
                .fill(bg)
                .child(text(prefix).font(ctx.t.code).color(ink).shrink())
                .child(
                    text(line.to_owned())
                        .font(ctx.t.code)
                        .color(ctx.t.text_base)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                )
        });
        return base::soft_well(
            ctx.t,
            col()
                .w_full()
                .min_w(0.0)
                .padding(layout::SPACE_SM)
                .gap(2.0)
                .children(rows),
        );
    }

    let a: Vec<&str> = before.split_whitespace().collect();
    let b: Vec<&str> = after.split_whitespace().collect();
    let ops = bounded_lcs(&a, &b).unwrap_or_else(|| {
        a.iter()
            .map(|&w| (DiffOp::Remove, w))
            .chain(b.iter().map(|&w| (DiffOp::Add, w)))
            .collect()
    });
    let mut runs: Vec<(DiffOp, String)> = Vec::new();
    for (op, word) in ops {
        if let Some((prev_op, prev_text)) = runs.last_mut()
            && std::mem::discriminant(prev_op) == std::mem::discriminant(&op)
        {
            prev_text.push(' ');
            prev_text.push_str(word);
        } else {
            runs.push((op, word.to_owned()));
        }
    }
    let tokens = runs.into_iter().map(|(op, chunk)| match op {
        DiffOp::Equal => text(chunk)
            .font(ctx.t.body)
            .color(ctx.t.text_base)
            .wrap()
            .min_w(0.0),
        DiffOp::Remove => {
            let len = chunk.len();
            el().px(5.0)
                .py(1.0)
                .min_w(0.0)
                .radius(layout::RADIUS_XS)
                .fill(rem_bg)
                .child(
                    text(chunk)
                        .font(ctx.t.body)
                        .color(ctx.t.danger)
                        .strike(0, len, None)
                        .wrap()
                        .min_w(0.0),
                )
        }
        DiffOp::Add => el()
            .px(5.0)
            .py(1.0)
            .min_w(0.0)
            .radius(layout::RADIUS_XS)
            .fill(add_bg)
            .child(
                text(chunk)
                    .font(ctx.t.body)
                    .color(ctx.t.success)
                    .wrap()
                    .min_w(0.0),
            ),
    });
    let body = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(5.0)
        .children(tokens);
    base::soft_well(
        ctx.t,
        col()
            .w_full()
            .min_w(0.0)
            .padding(layout::SPACE_MD)
            .child(body),
    )
}

fn render_chart(ctx: &RenderCtx<'_>, el_key: &str, props: &Map<String, Value>) -> El {
    let mut obj = Map::new();
    for field in ["title", "kind", "unit", "labels", "series", "target"] {
        if let Some(v) = props.get(field) {
            obj.insert(field.to_owned(), v.clone());
        }
    }
    match serde_json::from_value::<Chart>(Value::Object(obj)) {
        Ok(chart) if chart.validate().is_ok() => {
            interactive_chart::view(ctx.t, Rc::new(chart), el_key, ctx.charts, None)
        }
        Ok(chart) => {
            let msg = chart.validate().unwrap_err();
            ctx.error_note(el_key, "Couldn’t display this chart.", &msg)
        }
        Err(err) => ctx.error_note(el_key, "Couldn’t display this chart.", &err.to_string()),
    }
}

fn mermaid_placeholder(t: &ThemeTokens) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .h(120.0)
        .radius(layout::RADIUS_MD)
        .fill(t.fill_soft)
        .role("image")
        .label("Rendering diagram…")
}

fn render_mermaid(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let raw = prop_nonempty(props, "code")
        .or_else(|| prop_nonempty(props, "source"))
        .or_else(|| prop_nonempty(props, "chart"))
        .or_else(|| prop_nonempty(props, "value"))
        .map(str::to_owned)
        .unwrap_or_else(|| collect_inline_text(children));
    let code = raw.trim();
    if code.is_empty() {
        return if ctx.streaming {
            mermaid_placeholder(ctx.t)
        } else {
            ui_note(ctx.t, el_key, "Diagram markup is missing.")
        };
    }
    let caption = prop_nonempty(props, "caption");
    let alt = prop_nonempty(props, "alt").or(caption);
    let default_max_w = if depth > 0 {
        layout::TRANSCRIPT_MAX_WIDTH - layout::SPACE_LG * 4.0
    } else {
        layout::TRANSCRIPT_MAX_WIDTH
    };
    let max_w = prop_f64(props, "maxWidth")
        .map(|w| (w as f32).clamp(200.0, layout::TRANSCRIPT_MAX_WIDTH))
        .unwrap_or(default_max_w);
    let md_style =
        markdown::markdown_style(ctx.k, ctx.t, false, Some(max_w)).diagram_max_width(max_w);
    let label_diagram = |el: El| match alt {
        Some(label) => el.label(label.to_owned()),
        None => el,
    };
    let rendered = if ctx.streaming {
        match rune_kit::mermaid::diagram(
            code,
            &md_style,
            rune_kit::mermaid::FenceState::new(true, true),
            None,
        ) {
            Some(diagram) => label_diagram(diagram),
            None => mermaid_placeholder(ctx.t),
        }
    } else {
        match rune_kit::mermaid::try_render(code, &md_style) {
            Ok(diagram) => label_diagram(diagram),
            Err(err) => ctx.error_note(el_key, "Couldn’t render this diagram.", &err.to_string()),
        }
    };
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(rendered)
        .children(caption.map(|c| {
            text(c.to_owned())
                .font(ctx.t.ui_small)
                .color(ctx.t.text_muted)
                .wrap()
        }))
}

fn render_svg(ctx: &RenderCtx<'_>, el_key: &str, props: &Map<String, Value>) -> El {
    let Some(markup) = prop_nonempty(props, "markup") else {
        return ui_note(ctx.t, el_key, "Diagram markup is missing.");
    };
    let hash = svg_markup_hash(markup);
    let caption = prop_nonempty(props, "caption");
    let alt = prop_nonempty(props, "alt").or(caption).unwrap_or("Diagram");
    let logical_w = prop_f64(props, "width")
        .map(|v| v as f32)
        .filter(|v| v.is_finite() && *v > 0.0);
    let logical_h = prop_f64(props, "height")
        .map(|v| v as f32)
        .filter(|v| v.is_finite() && *v > 0.0);
    let frame = match ctx.svgs.get(&hash) {
        Some(SvgSlot::Ready {
            pixels,
            width,
            height,
        }) => {
            let w = logical_w.unwrap_or((*width as f32).min(layout::TRANSCRIPT_MAX_WIDTH));
            let h = logical_h.unwrap_or_else(|| {
                if *width > 0 {
                    w * (*height as f32 / *width as f32)
                } else {
                    180.0
                }
            });
            let raw_ratio = w / h.max(1.0);
            let ratio = if raw_ratio.is_finite() {
                raw_ratio.clamp(0.2, 10.0)
            } else {
                1.0
            };
            let surface = col()
                .w_full()
                .min_w(0.0)
                .max_w(w.min(layout::TRANSCRIPT_MAX_WIDTH))
                .aspect_ratio(ratio)
                .radius(layout::RADIUS_MD)
                .clip_rounded(layout::RADIUS_MD)
                .child(
                    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .role("image")
                        .label(alt.to_owned())
                        .pixels(pixels),
                );
            if *width > 0 && *height > 0 && prop_bool(props, "zoomable").unwrap_or(true) {
                image_preview::expandable_pixels(surface, pixels.clone(), [*width, *height], alt)
            } else {
                surface
            }
        }
        Some(SvgSlot::Error(err)) => ctx.error_note(el_key, "Couldn’t render this diagram.", err),
        None => {
            let w = logical_w.unwrap_or(480.0).min(layout::TRANSCRIPT_MAX_WIDTH);
            let h = logical_h.unwrap_or(200.0).max(40.0);
            col()
                .w_full()
                .min_w(0.0)
                .max_w(w)
                .aspect_ratio((w / h).clamp(0.2, 10.0))
                .radius(layout::RADIUS_MD)
                .fill(ctx.t.fill_soft)
                .role("image")
                .label("Rendering diagram…")
        }
    };
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(frame)
        .children(caption.map(|c| {
            text(c.to_owned())
                .font(ctx.t.ui_small)
                .color(ctx.t.text_muted)
                .wrap()
        }))
}

fn render_image(ctx: &RenderCtx<'_>, el_key: &str, props: &Map<String, Value>) -> El {
    let entry = Value::Object(props.clone());
    let max_h = prop_f64(props, "maxHeight")
        .map(|h| (h as f32).clamp(80.0, 640.0))
        .unwrap_or(420.0);
    let preloaded = prop_nonempty(props, "src").and_then(|src| {
        let ck = image_cache_key(ctx.workspace_path, src);
        ctx.host.retained_image(ctx.block_key, &ck)
    });
    let gallery = ctx
        .gallery_index_by_key
        .get(el_key)
        .copied()
        .filter(|_| ctx.gallery_items.len() > 1)
        .map(|idx| (Rc::clone(&ctx.gallery_items), idx));
    image_cell_with_options(
        ctx.t,
        &entry,
        ctx.workspace_path,
        ctx.cache,
        max_h,
        preloaded,
        gallery,
    )
}

fn render_button(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
    children: &[UiNode],
) -> El {
    let copy_text = props
        .get("copy")
        .or_else(|| props.get("copyText"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let prompt_text = prop_nonempty(props, "prompt").map(str::to_owned);
    let sends = prop_bool(props, "send").unwrap_or(false);
    let href_url = prop_nonempty(props, "href")
        .or_else(|| prop_nonempty(props, "url"))
        .filter(|u| markdown::is_allowed_external_url(u))
        .map(str::to_owned);
    let copy_key = copy_text.as_ref().map(|_| format!("{el_key}:copy"));
    let copied = copy_key.as_deref().is_some_and(|k| ctx.is_copied(k));
    let base_label = prop_display(props, "label").unwrap_or_else(|| {
        let t = collect_inline_text(children);
        if !t.trim().is_empty() {
            t.trim().to_owned()
        } else if copy_text.is_some() {
            "Copy".to_owned()
        } else if prompt_text.is_some() {
            "Ask".to_owned()
        } else if href_url.is_some() {
            "Open".to_owned()
        } else {
            "Button".to_owned()
        }
    });
    let label = if copied {
        "Copied".to_owned()
    } else {
        base_label
    };
    let active = prop_bool(props, "active").unwrap_or(false);
    let mut btn = match prop_str(props, "variant")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("primary" | "submit" | "accent") => base::primary_button(label),
        Some("ghost") => base::ghost_button(label),
        Some("quiet") => base::quiet_button(label),
        Some("danger" | "destructive") => base::danger_button(label),
        _ if active => base::primary_button(label),
        _ => base::secondary_button(label),
    };
    if copy_text.is_some() {
        btn = btn.icon(if copied {
            ctx.k.glyph.check
        } else {
            ctx.k.glyph.copy
        });
    } else if let Some(glyph) = prop_nonempty(props, "icon").and_then(|n| viz::named_icon(n, ctx.k))
    {
        btn = btn.icon(glyph);
    } else if href_url.is_some() {
        btn = btn.icon(&icons::EXTERNAL_LINK);
    }
    if matches!(
        prop_str(props, "size")
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("sm" | "small")
    ) {
        btn = btn.control_size(ControlSize::Small);
    }
    let disabled = prop_bool(props, "disabled").unwrap_or(false);
    if disabled {
        btn = btn.disabled(true);
    }
    let handler = handlers
        .get("onClick")
        .or_else(|| handlers.get("onPress"))
        .cloned();
    // The label is the model's; what a press says in the user's name shouldn't be a surprise.
    let help = prompt_text
        .as_ref()
        .filter(|_| sends)
        .map(|prompt| format!("Sends: {}", prompt_preview(prompt)));
    if copy_text.is_some() || prompt_text.is_some() || href_url.is_some() || handler.is_some() {
        let block_key = ctx.block_key.to_owned();
        let on_copy = ctx.on_copy.clone();
        btn = btn.on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(payload) = &copy_text {
                tx.copy(payload.clone());
                if let Some(ck) = &copy_key {
                    if let Some(cb) = &on_copy {
                        cb(s, ck.clone(), tx);
                    } else {
                        s.chat_ui.mark_copied(ck.clone(), s.now_secs);
                    }
                }
            }
            if let Some(prompt) = &prompt_text {
                if sends {
                    send_prompt(s, tx, prompt);
                } else {
                    prefill_prompt(s, tx, prompt);
                }
            }
            if let Some(url) = &href_url {
                s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(url.clone())));
            }
            if let Some(h) = &handler {
                s.chat_ui.genui.dispatch(&block_key, h, Value::Null);
            }
        });
    }
    let built = btn.build(ctx.k);
    match help {
        Some(help) => built.help(help),
        None => built,
    }
}

/// `prompt` on one line, cut to what a tooltip can hold.
fn prompt_preview(prompt: &str) -> String {
    let line = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= 240 {
        return line;
    }
    let cut: String = line.chars().take(239).collect();
    format!("{}…", cut.trim_end())
}

fn render_checkbox(
    ctx: &RenderCtx<'_>,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let checked = prop_bool(props, "checked").unwrap_or(false);
    let label = prop_nonempty(props, "label").unwrap_or("Option");
    let disabled = prop_bool(props, "disabled").unwrap_or(false);
    let mut cb = Checkbox::new(checked)
        .label(label)
        .wrap()
        .disabled(disabled);
    if let Some(desc) = prop_nonempty(props, "description") {
        cb = cb.description(desc);
    }
    if let Some(handler) = handlers
        .get("onChange")
        .or_else(|| handlers.get("onToggle"))
        .cloned()
    {
        let block_key = ctx.block_key.to_owned();
        let next = !checked;
        cb = cb.on_toggle(move |s: &mut AppState| {
            s.chat_ui.genui.dispatch(&block_key, &handler, json!(next));
        });
    }
    cb.build(ctx.k)
}

fn render_switch(
    ctx: &RenderCtx<'_>,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let checked = prop_bool(props, "checked").unwrap_or(false);
    let label = prop_nonempty(props, "label").unwrap_or("Toggle");
    let disabled = prop_bool(props, "disabled").unwrap_or(false);
    let mut sw = base::settings_switch(checked, label).disabled(disabled);
    if let Some(handler) = handlers
        .get("onChange")
        .or_else(|| handlers.get("onToggle"))
        .cloned()
    {
        let block_key = ctx.block_key.to_owned();
        let next = !checked;
        sw = sw.on_toggle(move |s: &mut AppState| {
            s.chat_ui.genui.dispatch(&block_key, &handler, json!(next));
        });
    }
    row()
        .items_center()
        .gap(layout::SPACE_SM)
        .child(sw.build(ctx.k))
        .child(
            text(label.to_owned())
                .font(ctx.t.body)
                .color(if disabled {
                    ctx.t.text_muted
                } else {
                    ctx.t.text_base
                })
                .wrap()
                .a11y_hidden(),
        )
}

fn render_slider(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let min = prop_f64(props, "min").unwrap_or(0.0);
    let max = prop_f64(props, "max").unwrap_or(100.0).max(min + 0.0001);
    let step = prop_f64(props, "step").unwrap_or(1.0).max(0.0);
    let value = prop_f64(props, "value").unwrap_or(min).clamp(min, max);
    let label = prop_nonempty(props, "label");
    let value_text = prop_nonempty(props, "valueText")
        .map(str::to_owned)
        .unwrap_or_else(|| format_number(value));
    let show_value = prop_bool(props, "showValue").unwrap_or(label.is_some());
    let disabled = prop_bool(props, "disabled").unwrap_or(false);

    let mut slider = Slider::new(format!("{el_key}:slider"), value as f32)
        .range(min as f32..=max as f32)
        .fill()
        .disabled(disabled)
        .value_text(value_text.clone());
    if let Some(l) = label {
        slider = slider.label(l).hide_label();
    }
    if step > 0.0 {
        slider = slider.step(step as f32);
    }
    if let Some(handler) = handlers.get("onChange").cloned() {
        let block_key = ctx.block_key.to_owned();
        slider = slider.on_change(move |s: &mut AppState, val, _done| {
            let rounded = round_to_step(f64::from(val), min, max, step);
            s.chat_ui
                .genui
                .dispatch(&block_key, &handler, json!(rounded));
        });
    }
    let mut stack = col().w_full().min_w(0.0).gap(4.0);
    if label.is_some() || show_value {
        let mut header = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(8.0);
        if let Some(l) = label {
            header = header.child(
                text(l.to_owned())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_muted)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            );
        }
        if show_value {
            header = header.child(
                text(value_text)
                    .font(TextStyle {
                        weight: 550.0,
                        features: "'tnum' 1",
                        ..ctx.t.ui_small
                    })
                    .color(ctx.t.text_base)
                    .shrink(),
            );
        }
        stack = stack.child(header);
    }
    stack.child(slider.build(ctx.k))
}

fn render_segmented(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let mut labels = Vec::new();
    let mut values = Vec::new();
    if let Some(opts) = props.get("options").and_then(Value::as_array) {
        for opt in opts.iter().take(12) {
            match opt {
                Value::String(s) => {
                    labels.push(s.clone());
                    values.push(Value::String(s.clone()));
                }
                Value::Number(n) => {
                    labels.push(n.to_string());
                    values.push(Value::Number(n.clone()));
                }
                Value::Object(map) => {
                    let lbl = map
                        .get("label")
                        .and_then(Value::as_str)
                        .or_else(|| map.get("value").and_then(Value::as_str))
                        .unwrap_or("Option");
                    let val = map
                        .get("value")
                        .cloned()
                        .unwrap_or_else(|| Value::String(lbl.to_owned()));
                    labels.push(lbl.to_owned());
                    values.push(val);
                }
                _ => {}
            }
        }
    }
    if labels.is_empty() {
        return row();
    }
    let current = props.get("value");
    let selected = current
        .and_then(|cur| {
            values.iter().position(|v| v == cur).or_else(|| {
                let cs = cur
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| cur.as_i64().map(|n| n.to_string()))?;
                values.iter().position(|v| {
                    v.as_str() == Some(cs.as_str())
                        || v.as_i64().is_some_and(|n| n.to_string() == cs)
                })
            })
        })
        .or(Some(0));
    let label = prop_nonempty(props, "label");
    let hide_label = prop_bool(props, "hideLabel").unwrap_or(false);
    let mut seg = SegmentedControl::new(&labels, selected)
        .key(format!("{el_key}:seg"))
        .fit();
    if let Some(l) = label {
        seg = seg.label(l);
    }
    if prop_bool(props, "tabs").unwrap_or(false) {
        seg = seg.as_tabs();
    }
    if let Some(handler) = handlers
        .get("onChange")
        .or_else(|| handlers.get("onSelect"))
        .cloned()
    {
        let block_key = ctx.block_key.to_owned();
        seg = seg.on_pick(move |s: &mut AppState, idx, _tx| {
            if let Some(val) = values.get(idx).cloned() {
                s.chat_ui.genui.dispatch(&block_key, &handler, val);
            }
        });
    }
    let strip = row()
        .max_w_frac(1.0)
        .min_w(0.0)
        .shrink()
        .scroll_x()
        .scroll_x_wheel(true)
        .child(base::segmented_control(seg, ctx.k));
    if let Some(l) = label.filter(|_| !hide_label) {
        col()
            .max_w_frac(1.0)
            .min_w(0.0)
            .shrink()
            .gap(4.0)
            .items_start()
            .child(
                text(l.to_owned())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_muted)
                    .wrap()
                    .a11y_hidden(),
            )
            .child(strip)
    } else {
        strip
    }
}

fn render_stepper(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let (min, max) = normalize_bounds(
        prop_f64(props, "min").unwrap_or(f64::NEG_INFINITY),
        prop_f64(props, "max").unwrap_or(f64::INFINITY),
    );
    let step = prop_f64(props, "step").unwrap_or(1.0).max(0.0001);
    let value = prop_f64(props, "value").unwrap_or(0.0).clamp(min, max);
    let label = prop_nonempty(props, "label");
    let unit = prop_nonempty(props, "unit");
    let disabled = prop_bool(props, "disabled").unwrap_or(false);
    let handler = handlers
        .get("onChange")
        .or_else(|| handlers.get("onStep"))
        .cloned();

    let dec_val = round_to_step((value - step).clamp(min, max), min, max, step);
    let inc_val = round_to_step((value + step).clamp(min, max), min, max, step);
    let can_dec = !disabled && value > min + 1e-9;
    let can_inc = !disabled && value < max - 1e-9;

    let mut dec_btn = base::secondary_button("−")
        .control_size(ControlSize::Small)
        .disabled(!can_dec);
    let mut inc_btn = base::secondary_button("+")
        .control_size(ControlSize::Small)
        .disabled(!can_inc);
    if let Some(h) = handler {
        let bk1 = ctx.block_key.to_owned();
        let h1 = h.clone();
        dec_btn = dec_btn.on_press(move |s: &mut AppState, _tx: &mut rune::Tx| {
            s.chat_ui.genui.dispatch(&bk1, &h1, json!(dec_val));
        });
        let bk2 = ctx.block_key.to_owned();
        inc_btn = inc_btn.on_press(move |s: &mut AppState, _tx: &mut rune::Tx| {
            s.chat_ui.genui.dispatch(&bk2, &h, json!(inc_val));
        });
    }
    let display = match unit {
        Some(u) => format!("{} {u}", format_number(value)),
        None => format_number(value),
    };
    let controls = row()
        .items_center()
        .gap(layout::SPACE_SM)
        .shrink()
        .child(dec_btn.build(ctx.k).key(format!("{el_key}:dec")))
        .child(
            el().min_w(36.0)
                .items_center()
                .justify_center()
                .shrink()
                .child(
                    text(display)
                        .font(TextStyle {
                            weight: 600.0,
                            features: "'tnum' 1",
                            ..ctx.t.body
                        })
                        .color(ctx.t.text_base),
                ),
        )
        .child(inc_btn.build(ctx.k).key(format!("{el_key}:inc")));
    if let Some(l) = label {
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(layout::SPACE_MD)
            .child(
                text(l.to_owned())
                    .font(ctx.t.body)
                    .color(ctx.t.text_base)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(controls)
    } else {
        controls
    }
}

fn render_input(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let field_key = format!("{el_key}:field");
    let prop_value = prop_display(props, "value").unwrap_or_default();
    let placeholder = prop_str(props, "placeholder").unwrap_or("").to_owned();
    let label = prop_nonempty(props, "label").map(str::to_owned);
    let disabled = prop_bool(props, "disabled").unwrap_or(false);

    let mut display_edit = ctx.inputs.get(&field_key).cloned().unwrap_or_default();
    if !display_edit.focused && display_edit.text != prop_value {
        display_edit.replace_text(&prop_value);
    }

    let fk_edit = field_key.clone();
    let seed_val = prop_value.clone();
    let mut input = TextInput::new(&display_edit)
        .label(label.clone().unwrap_or_else(|| {
            if placeholder.is_empty() {
                "Input".to_owned()
            } else {
                placeholder.clone()
            }
        }))
        .placeholder(placeholder)
        .on_edit(move |s: &mut AppState| s.chat_ui.genui_input_mut(&fk_edit, &seed_val));

    if let Some(handler) = handlers.get("onChange").cloned() {
        let bk = ctx.block_key.to_owned();
        let fk = field_key.clone();
        input = input.on_change(move |s: &mut AppState, _tx: &mut rune::Tx| {
            let txt = s
                .chat_ui
                .genui_inputs
                .get(&fk)
                .map(|e| e.text.clone())
                .unwrap_or_default();
            s.chat_ui.sync_genui_inputs_snapshot();
            s.chat_ui.genui.dispatch(&bk, &handler, json!(txt));
        });
    } else {
        input = input.on_change(move |s: &mut AppState, _tx: &mut rune::Tx| {
            s.chat_ui.sync_genui_inputs_snapshot();
        });
    }
    if let Some(handler) = handlers.get("onSubmit").cloned() {
        let bk = ctx.block_key.to_owned();
        let fk = field_key.clone();
        input = input.on_submit(move |s: &mut AppState, _tx: &mut rune::Tx| {
            let txt = s
                .chat_ui
                .genui_inputs
                .get(&fk)
                .map(|e| e.text.clone())
                .unwrap_or_default();
            s.chat_ui.genui.dispatch(&bk, &handler, json!(txt));
        });
    }

    let field = base::FilledInput::new(input, &display_edit)
        .disabled(disabled)
        .build(ctx.k, ctx.t);
    if let Some(l) = label {
        col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(text(l).font(ctx.t.ui_small).color(ctx.t.text_muted).wrap())
            .child(field)
    } else {
        field
    }
}

fn render_disclosure(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let open = prop_bool(props, "open").unwrap_or(false);
    let title = prop_nonempty(props, "title")
        .or_else(|| prop_nonempty(props, "label"))
        .unwrap_or("Details");
    let grouped = prop_bool(props, "grouped").unwrap_or(false);
    if grouped {
        let subtitle = prop_nonempty(props, "subtitle");
        let badge = prop_nonempty(props, "badge");
        let mut head = row()
            .key(format!("{el_key}:toggle"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(layout::SPACE_SM)
            .px(layout::SPACE_MD)
            .py(layout::SPACE_SM + 2.0)
            .role("button")
            .label(title.to_owned())
            .expanded(open)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover_fill(ctx.t.hover)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(title.to_owned())
                            .font(TextStyle {
                                weight: 550.0,
                                ..ctx.t.body
                            })
                            .color(ctx.t.text_base)
                            .wrap(),
                    )
                    .children(subtitle.map(|s| {
                        text(s.to_owned())
                            .font(ctx.t.caption)
                            .color(ctx.t.text_muted)
                            .wrap()
                    })),
            );
        if let Some(b) = badge {
            let bt = prop_nonempty(props, "badgeTone")
                .map(|s| tone_for_opt(Some(s)))
                .unwrap_or(Tone::Neutral);
            head = head.child(if bt == Tone::Neutral {
                base::soft_badge(ctx.k, ctx.t, b)
            } else {
                base::status_badge(ctx.k, ctx.t, b, bt)
            });
        }
        head = head.child(
            icon(&base::icons::CHEVRON_DOWN, layout::ICON_SM)
                .rotate(if open {
                    0.0
                } else {
                    -std::f32::consts::FRAC_PI_2
                })
                .color(ctx.t.text_muted)
                .shrink()
                .a11y_hidden(),
        );
        if let Some(handler) = handlers
            .get("onToggle")
            .or_else(|| handlers.get("onChange"))
            .cloned()
        {
            let bk = ctx.block_key.to_owned();
            let next = !open;
            head = head.on_press(move |s: &mut AppState| {
                s.chat_ui.genui.dispatch(&bk, &handler, json!(next));
            });
        }
        let mut item = col().w_full().min_w(0.0).child(head);
        if open {
            item = item.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(layout::SPACE_MD)
                    .pb(layout::SPACE_MD)
                    .gap(layout::SPACE_SM)
                    .children(render_children(ctx, children, depth)),
            );
        }
        return item;
    }
    let quiet = prop_bool(props, "quiet").unwrap_or(true);
    let mut trigger = base::disclosure_button(title, open, quiet, ctx.k);
    if let Some(handler) = handlers
        .get("onToggle")
        .or_else(|| handlers.get("onChange"))
        .cloned()
    {
        let bk = ctx.block_key.to_owned();
        let next = !open;
        trigger = trigger.on_press(move |s: &mut AppState, _tx: &mut rune::Tx| {
            s.chat_ui.genui.dispatch(&bk, &handler, json!(next));
        });
    }
    let mut out = col()
        .w_full()
        .min_w(0.0)
        .gap(layout::SPACE_SM)
        .items_start()
        .child(trigger.build(ctx.k).key(format!("{el_key}:toggle")));
    if open {
        out = out.child(base::soft_well(
            ctx.t,
            col()
                .w_full()
                .min_w(0.0)
                .padding(layout::SPACE_MD)
                .gap(layout::SPACE_SM)
                .children(render_children(ctx, children, depth)),
        ));
    }
    out
}

fn render_accordion(ctx: &RenderCtx<'_>, children: &[UiNode], depth: usize) -> El {
    let items: Vec<El> = children
        .iter()
        .filter_map(|c| render_node(ctx, c, depth + 1))
        .collect();
    if items.is_empty() {
        return col().w_full().min_w(0.0);
    }
    let mut stack = col().w_full().min_w(0.0);
    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            stack = stack.child(base::hairline(ctx.t));
        }
        stack = stack.child(item);
    }
    base::content_card(ctx.t, stack)
}

fn render_section_header(
    ctx: &RenderCtx<'_>,
    props: &Map<String, Value>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let title = prop_nonempty(props, "title")
        .or_else(|| prop_nonempty(props, "label"))
        .unwrap_or("");
    let description =
        prop_nonempty(props, "description").or_else(|| prop_nonempty(props, "subtitle"));
    let mut header = base::SectionHeader::new(title);
    if let Some(d) = description {
        header = header.description(d);
    }
    let actions = render_children(ctx, children, depth);
    if !actions.is_empty() {
        header = header.action(row().items_center().gap(6.0).shrink().children(actions));
    } else if let Some(badge) = prop_nonempty(props, "badge") {
        let bt = prop_nonempty(props, "badgeTone")
            .map(|s| tone_for_opt(Some(s)))
            .unwrap_or(Tone::Neutral);
        header = header.action(if bt == Tone::Neutral {
            base::soft_badge(ctx.k, ctx.t, badge)
        } else {
            base::status_badge(ctx.k, ctx.t, badge, bt)
        });
    }
    header.build(ctx.k, ctx.t)
}

fn render_status_dot(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let tone =
        tone_for_opt(prop_nonempty(props, "tone").or_else(|| prop_nonempty(props, "status")));
    let size = prop_f64(props, "size")
        .map(|s| (s as f32).clamp(5.0, 14.0))
        .unwrap_or(layout::STATUS_DOT);
    let dot = el()
        .size(size, size)
        .radius(size * 0.5)
        .fill(tone.ink(ctx.t))
        .shrink()
        .a11y_hidden();
    if let Some(lbl) = prop_nonempty(props, "label") {
        row().items_center().gap(6.0).shrink().child(dot).child(
            text(lbl.to_owned())
                .font(ctx.t.ui_small)
                .color(ctx.t.text_base),
        )
    } else {
        dot
    }
}

fn render_icon(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let Some(glyph) = prop_nonempty(props, "name")
        .or_else(|| prop_nonempty(props, "icon"))
        .and_then(|n| viz::named_icon(n, ctx.k))
    else {
        return el().size(0.0, 0.0).a11y_hidden();
    };
    let size = prop_f64(props, "size")
        .map(|s| (s as f32).clamp(10.0, 48.0))
        .unwrap_or(layout::ICON_SM);
    let color = prop_nonempty(props, "tone")
        .map(|s| tone_for_opt(Some(s)))
        .filter(|t| *t != Tone::Neutral)
        .map_or(ctx.t.text_muted, |t| t.ink(ctx.t));
    let mut node = icon(glyph, size).color(color).shrink();
    if let Some(lbl) = prop_nonempty(props, "label") {
        node = node.role("image").label(lbl.to_owned());
    } else {
        node = node.a11y_hidden();
    }
    node
}

fn render_kbd(ctx: &RenderCtx<'_>, props: &Map<String, Value>, children: &[UiNode]) -> El {
    let keys: Vec<String> = if let Some(arr) = props.get("keys").and_then(Value::as_array) {
        arr.iter()
            .filter_map(Value::as_str)
            .map(|s| crate::shortcut_label(s.trim()))
            .filter(|s| !s.is_empty())
            .take(6)
            .collect()
    } else {
        let raw = prop_nonempty(props, "keys")
            .or_else(|| prop_nonempty(props, "shortcut"))
            .or_else(|| prop_nonempty(props, "value"))
            .map(str::to_owned)
            .unwrap_or_else(|| collect_inline_text(children));
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            Vec::new()
        } else {
            trimmed
                .split('+')
                .map(|part| crate::shortcut_label(part.trim()))
                .filter(|s| !s.is_empty())
                .take(6)
                .collect()
        }
    };
    if keys.is_empty() {
        return el().shrink();
    }
    Keybind::new(&keys).build(ctx.k)
}

fn initials_from_name(name: &str) -> String {
    let mut out = String::new();
    for word in name.split_whitespace().take(2) {
        if let Some(ch) = word.chars().next() {
            for upper in ch.to_uppercase() {
                out.push(upper);
            }
        }
    }
    if out.is_empty() { "?".to_owned() } else { out }
}

fn avatar_px(props: &Map<String, Value>) -> f32 {
    match prop_str(props, "size")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("xs") => 18.0,
        Some("sm") => 24.0,
        Some("lg") => 40.0,
        Some("xl") => 48.0,
        _ => prop_f64(props, "size")
            .map(|s| (s as f32).clamp(16.0, 64.0))
            .unwrap_or(30.0),
    }
}

fn render_avatar_single(
    ctx: &RenderCtx<'_>,
    name: Option<&str>,
    src: Option<&str>,
    size: f32,
    tone: Option<Tone>,
    status: Option<&str>,
) -> El {
    let radius = size * 0.5;
    let img = src.and_then(|s| {
        let ck = image_cache_key(ctx.workspace_path, s);
        ctx.host.retained_image(ctx.block_key, &ck).or_else(|| {
            crate::views::chat::attachments::decode_image_from_uri(s, ctx.workspace_path, ctx.cache)
        })
    });
    let core = if let Some(image) = img
        && image.size().is_some()
    {
        el().size(size, size)
            .radius(radius)
            .clip_rounded(radius)
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fill)
    } else {
        let initials = initials_from_name(name.unwrap_or(""));
        let (fill, ink) = match tone.filter(|t| *t != Tone::Neutral) {
            Some(t) => (t.fill(ctx.k, ctx.t), t.ink(ctx.t)),
            None => (ctx.t.fill_soft, ctx.t.text_base),
        };
        let font_sz = (size * 0.38).clamp(9.0, 18.0);
        el().size(size, size)
            .radius(radius)
            .fill(fill)
            .border(1.0, ctx.t.border_muted)
            .center()
            .child(
                text(initials)
                    .font(TextStyle {
                        size: font_sz,
                        weight: 600.0,
                        line_height: font_sz * 1.1,
                        ..ctx.t.body
                    })
                    .color(ink),
            )
    };
    let mut node = el().size(size, size).shrink().child(core);
    if let Some(st) = status {
        let dot_tone = match st.to_ascii_lowercase().as_str() {
            "online" | "active" | "available" => Tone::Success,
            "busy" | "dnd" | "error" => Tone::Danger,
            "away" | "idle" | "warning" => Tone::Warning,
            _ => Tone::Neutral,
        };
        let dot_sz = (size * 0.3).clamp(6.0, 11.0);
        node = node.child(
            el().pin(None, Some(-1.0), Some(-1.0), None)
                .size(dot_sz, dot_sz)
                .radius(dot_sz * 0.5)
                .fill(dot_tone.ink(ctx.t))
                .border(1.5, ctx.t.panel_bg)
                .a11y_hidden(),
        );
    }
    if let Some(n) = name {
        node = node.role("image").label(n.to_owned());
    } else {
        node = node.a11y_hidden();
    }
    node
}

fn render_avatar(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let name = prop_nonempty(props, "name").or_else(|| prop_nonempty(props, "label"));
    let src = prop_nonempty(props, "src");
    let size = avatar_px(props);
    let tone = prop_nonempty(props, "tone").map(|s| tone_for_opt(Some(s)));
    let status = prop_nonempty(props, "status");
    render_avatar_single(ctx, name, src, size, tone, status)
}

fn render_avatar_group(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let items = props
        .get("items")
        .or_else(|| props.get("avatars"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if items.is_empty() {
        return row().shrink();
    }
    let size = avatar_px(props);
    let max = prop_f64(props, "max")
        .map(|n| (n.round() as usize).clamp(1, 16))
        .unwrap_or(5);
    let shown = items.len().min(max);
    let overlap = (size * 0.25).round();
    let mut r = row().items_center().shrink();
    for (idx, raw) in items.iter().take(shown).enumerate() {
        let mut av = match raw {
            Value::String(name) => render_avatar_single(ctx, Some(name), None, size, None, None),
            Value::Object(map) => render_avatar_single(
                ctx,
                prop_nonempty(map, "name").or_else(|| prop_nonempty(map, "label")),
                prop_nonempty(map, "src"),
                size,
                prop_nonempty(map, "tone").map(|s| tone_for_opt(Some(s))),
                prop_nonempty(map, "status"),
            ),
            _ => continue,
        };
        if idx > 0 {
            av = av.ml(-overlap);
        }
        r = r.child(av.border(1.5, ctx.t.panel_bg).radius(size * 0.5));
    }
    if items.len() > shown {
        r = r.child(
            el().ml(-overlap)
                .size(size, size)
                .radius(size * 0.5)
                .fill(ctx.t.fill_soft)
                .border(1.5, ctx.t.panel_bg)
                .center()
                .child(
                    text(format!("+{}", items.len() - shown))
                        .font(TextStyle {
                            size: (size * 0.34).clamp(9.0, 14.0),
                            weight: 600.0,
                            features: "'tnum' 1",
                            ..ctx.t.caption
                        })
                        .color(ctx.t.text_muted),
                ),
        );
    }
    r
}

fn render_empty_state(
    ctx: &RenderCtx<'_>,
    props: &Map<String, Value>,
    children: &[UiNode],
    depth: usize,
) -> El {
    let title = prop_nonempty(props, "title").unwrap_or("Nothing here yet");
    let mut state = base::EmptyState::new(title);
    if let Some(sub) =
        prop_nonempty(props, "subtitle").or_else(|| prop_nonempty(props, "description"))
    {
        state = state.subtitle(sub);
    }
    if let Some(glyph) = prop_nonempty(props, "icon").and_then(|n| viz::named_icon(n, ctx.k)) {
        state = state.icon(glyph);
    }
    let actions = render_children(ctx, children, depth);
    if !actions.is_empty() {
        state = state.action(row().items_center().gap(8.0).children(actions));
    }
    state.build(ctx.k, ctx.t)
}

fn render_link(
    ctx: &RenderCtx<'_>,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
    children: &[UiNode],
) -> El {
    let href = prop_nonempty(props, "href").or_else(|| prop_nonempty(props, "url"));
    let path = prop_nonempty(props, "path").and_then(handoff::relative_file);
    let label = prop_display(props, "label").unwrap_or_else(|| {
        let t = collect_inline_text(children);
        if !t.trim().is_empty() {
            t.trim().to_owned()
        } else if let Some(h) = href {
            h.to_owned()
        } else if let Some(p) = path {
            p.to_owned()
        } else {
            "Link".to_owned()
        }
    });
    let safe_url = href
        .filter(|u| markdown::is_allowed_external_url(u))
        .map(str::to_owned);
    let file_target = path
        .zip(ctx.workspace_id)
        .map(|(p, ws)| (ws.to_owned(), p.to_owned()));
    let handler = handlers
        .get("onClick")
        .or_else(|| handlers.get("onPress"))
        .cloned();
    let disabled = prop_bool(props, "disabled").unwrap_or(false)
        || (safe_url.is_none() && file_target.is_none() && handler.is_none());
    let mut link = base::LinkButton::new(label).disabled(disabled);
    if let Some(u) = &safe_url {
        link = link.help(u.clone());
    } else if let Some((_, p)) = &file_target {
        link = link.help(p.clone());
    }
    let show_ext = prop_bool(props, "external").unwrap_or(safe_url.is_some());
    if !disabled {
        let bk = ctx.block_key.to_owned();
        link = link.on_click(move |s: &mut AppState| {
            if let Some(url) = &safe_url {
                s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(url.clone())));
            } else if let Some((ws, p)) = &file_target {
                s.dispatch(Action::Native(NativeAction::LoadFilePreview {
                    workspace_id: ws.clone(),
                    path: p.clone(),
                }));
            }
            if let Some(h) = &handler {
                s.chat_ui.genui.dispatch(&bk, h, Value::Null);
            }
        });
    }
    let built = link.build(ctx.k, ctx.t);
    if show_ext {
        row().items_center().gap(3.0).shrink().child(built).child(
            icon(&icons::EXTERNAL_LINK, 11.0)
                .color(ctx.t.accent)
                .shrink()
                .a11y_hidden(),
        )
    } else {
        built
    }
}

fn render_spinner(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let size = prop_f64(props, "size")
        .map(|s| (s as f32).clamp(10.0, 48.0))
        .unwrap_or(16.0);
    let color = prop_nonempty(props, "tone")
        .map(|s| tone_for_opt(Some(s)))
        .filter(|t| *t != Tone::Neutral)
        .map_or(ctx.t.accent, |t| t.ink(ctx.t));
    let sp = Spinner::new().size(size).color(color).build(ctx.k);
    if let Some(lbl) = prop_nonempty(props, "label") {
        row().items_center().gap(8.0).shrink().child(sp).child(
            text(lbl.to_owned())
                .font(ctx.t.ui_small)
                .color(ctx.t.text_muted),
        )
    } else {
        sp
    }
}

fn render_skeleton(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let mut sk = Skeleton::new().color(ctx.t.fill_soft);
    if prop_bool(props, "circle").unwrap_or(false) {
        let d = prop_f64(props, "size")
            .or_else(|| prop_f64(props, "width"))
            .or_else(|| prop_f64(props, "height"))
            .map(|s| (s as f32).clamp(12.0, 160.0))
            .unwrap_or(36.0);
        sk = sk.circle(d);
    } else {
        if let Some(lines) = prop_f64(props, "lines").map(|n| (n.round() as usize).clamp(1, 12)) {
            sk = sk.lines(lines);
        }
        if let Some(w) =
            prop_f64(props, "width").map(|s| (s as f32).clamp(16.0, layout::TRANSCRIPT_MAX_WIDTH))
        {
            sk = sk.width(w);
        }
        if let Some(h) = prop_f64(props, "height").map(|s| (s as f32).clamp(8.0, 320.0)) {
            sk = sk.height(h);
        }
        if let Some(r) = prop_f64(props, "radius").map(|s| (s as f32).clamp(0.0, 32.0)) {
            sk = sk.radius(r);
        }
    }
    sk.build(ctx.k)
}

fn render_file_row(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let val = Value::Object(props.clone());
    handoff::file_row(ctx.k, ctx.t, &val, ctx.workspace_id)
}

fn render_handoff(ctx: &RenderCtx<'_>, el_key: &str, props: &Map<String, Value>) -> El {
    let val = Value::Object(props.clone());
    handoff::render(ctx.k, ctx.t, &val, el_key, ctx.workspace_id)
}

fn normalize_bounds(mut min: f64, mut max: f64) -> (f64, f64) {
    if min.is_nan() {
        min = f64::NEG_INFINITY;
    }
    if max.is_nan() {
        max = f64::INFINITY;
    }
    if min > max {
        std::mem::swap(&mut min, &mut max);
    }
    (min, max)
}

pub(super) fn round_to_step(val: f64, min: f64, max: f64, step: f64) -> f64 {
    let (min, max) = normalize_bounds(min, max);
    if val.is_nan() {
        return 0.0_f64.clamp(min, max);
    }
    let clamped = val.clamp(min, max);
    if !step.is_finite() || step <= 0.0 || !min.is_finite() {
        return (clamped * 1_000_000.0).round() / 1_000_000.0;
    }
    let steps = ((clamped - min) / step).round();
    let snapped = (min + steps * step).clamp(min, max);
    (snapped * 1_000_000.0).round() / 1_000_000.0
}

pub(super) fn format_number(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_owned();
    }
    if (v - v.round()).abs() < 1e-6 {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_bounds_and_round_to_step_handle_inverted_and_nan_inputs() {
        let (lo, hi) = normalize_bounds(10.0, 5.0);
        assert!((lo - 5.0).abs() < 1e-9 && (hi - 10.0).abs() < 1e-9);

        let (lo, hi) = normalize_bounds(f64::NAN, 10.0);
        assert!(lo.is_infinite() && lo.is_sign_negative() && (hi - 10.0).abs() < 1e-9);

        let (lo, hi) = normalize_bounds(2.0, f64::NAN);
        assert!((lo - 2.0).abs() < 1e-9 && hi.is_infinite() && hi.is_sign_positive());

        let (lo, hi) = normalize_bounds(f64::NAN, f64::NAN);
        assert!(lo.is_infinite() && lo.is_sign_negative());
        assert!(hi.is_infinite() && hi.is_sign_positive());

        assert!((round_to_step(7.4, 10.0, 5.0, 0.5) - 7.5).abs() < 1e-9);
        assert!((round_to_step(1.0, 10.0, 5.0, 1.0) - 5.0).abs() < 1e-9);
        assert!((round_to_step(3.0, f64::NAN, f64::NAN, 1.0) - 3.0).abs() < 1e-9);
        assert!((round_to_step(f64::NAN, 5.0, 10.0, 1.0) - 5.0).abs() < 1e-9);
    }
}
