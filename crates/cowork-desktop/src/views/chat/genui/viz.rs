//! Visualization, structured display, and icon-lookup GenUI renderers:
//! `Sparkline`, `Gauge`, `Donut`, `Timeline`, `Steps`, `Tree`, `Terminal`, `Math`, `QrCode`,
//! and [`named_icon`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, TAU};

use cowork_protocol::genui::UiNode;
use qrcode::{Color as QrColor, QrCode};
use rune::{
    Color, Cursor, El, Icon, LineCap, Path, Pixels, Shape, StrokeStyle, TextStyle, Tx, canvas_with,
    col, el, icon, row, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, ProgressCircle};
use serde_json::{Map, Value, json};

use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, Tone};
use crate::views::chat::{icons, interactive_chart};

use super::widgets::{
    RenderCtx, collect_inline_text, format_number, prop_bool, prop_f64, prop_nonempty, prop_str,
    tone_for_opt,
};

const MAX_SPARKLINE_POINTS: usize = 256;
const MAX_DONUT_SEGMENTS: usize = 12;
const MAX_TIMELINE_ITEMS: usize = 32;
const MAX_STEPS_ITEMS: usize = 12;
const MAX_TREE_NODES: usize = 256;
const MAX_TREE_DEPTH: usize = 8;
const MAX_QR_BYTES: usize = 512;
const MAX_QR_CACHE: usize = 16;

thread_local! {
    static QR_CACHE: RefCell<VecDeque<(String, Pixels)>> = const { RefCell::new(VecDeque::new()) };
}

/// Resolves a short semantic icon name to an existing static Cowork/Rune glyph.
pub(super) fn named_icon(name: &str, k: &Kit) -> Option<&'static Icon> {
    match name.trim().to_ascii_lowercase().as_str() {
        "info" | "help" => Some(&icons::INFO),
        "check" | "done" | "ok" | "tick" => Some(k.glyph.check),
        "check-circle" | "checkcircle" | "success" => Some(&icons::CHECK_CIRCLE),
        "warning" | "warn" | "alert" => Some(&icons::ALERT),
        "error" | "danger" | "x" | "x-circle" | "xcircle" | "close" | "fail" => {
            Some(&icons::X_CIRCLE)
        }
        "shield" | "shield-alert" | "security" => Some(&icons::SHIELD_ALERT),
        "sparkles" | "sparkle" | "ai" | "magic" => Some(&icons::SPARKLES),
        "search" | "scan" => Some(&icons::SCAN_SEARCH),
        "folder" | "dir" | "directory" => Some(&icons::FOLDER),
        "file" | "file-text" | "doc" | "document" => Some(&icons::FILE_TEXT),
        "file-plus" | "new-file" => Some(&icons::FILE_PLUS),
        "spreadsheet" | "table" | "sheet" | "csv" => Some(&icons::SPREADSHEET),
        "terminal" | "code" | "command" | "shell" | "cli" => Some(&icons::TERMINAL),
        "clock" | "time" | "history" | "schedule" => Some(&icons::CLOCK),
        "lock" | "private" | "key" => Some(&icons::LOCK),
        "globe" | "web" | "network" | "world" => Some(&icons::GLOBE),
        "link" | "external" | "external-link" => Some(&icons::EXTERNAL_LINK),
        "lightbulb" | "bulb" | "idea" | "tip" => Some(&icons::LIGHTBULB),
        "book" | "book-open" | "docs" | "guide" => Some(&icons::BOOK_OPEN),
        "compass" | "explore" | "map" => Some(&icons::COMPASS),
        "checklist" | "tasks" | "todo" => Some(&icons::CHECKLIST),
        "wrench" | "tool" | "tools" | "settings" | "build" => Some(&icons::WRENCH),
        "image" | "photo" | "picture" => Some(&icons::IMAGE),
        "audio" | "music" | "sound" => Some(&icons::AUDIO),
        "video" | "film" | "media" => Some(&icons::VIDEO),
        "message" | "chat" | "comment" => Some(&icons::MESSAGE_SQUARE),
        "pencil" | "edit" | "write" => Some(&icons::PENCIL),
        "save" | "download" => Some(&icons::SAVE),
        "copy" | "clipboard" => Some(k.glyph.copy),
        "paperclip" | "attach" | "attachment" => Some(&icons::PAPERCLIP),
        "grid" | "layout" | "compare" => Some(&icons::GRID_2X2),
        "list" => Some(&icons::LIST),
        "list-ordered" | "ordered-list" => Some(&icons::LIST_ORDERED),
        "signal" | "chart" | "bars" | "metrics" => Some(&icons::SIGNAL_BARS),
        "arrow-up" | "up" => Some(&icons::ARROW_UP),
        "arrow-down" | "down" => Some(&icons::ARROW_DOWN),
        "chevron-right" => Some(&icons::CHEVRON_RIGHT),
        "chevron-down" => Some(&base::icons::CHEVRON_DOWN),
        "rotate" | "undo" | "refresh" | "retry" => Some(&icons::ROTATE_CCW),
        "pending" | "circle-dashed" | "dashed" => Some(&icons::CIRCLE_DASHED),
        "maximize" | "expand" => Some(&icons::MAXIMIZE_2),
        "minimize" | "collapse" => Some(&icons::MINIMIZE_2),
        _ => None,
    }
}

/// Renders a compact line, area, or bar sparkline from `values`.
#[allow(clippy::too_many_arguments)]
pub(super) fn sparkline_el(
    t: &ThemeTokens,
    values: Vec<f64>,
    kind: &str,
    color: Color,
    width: Option<f32>,
    height: f32,
    show_end_dot: bool,
    target: Option<f64>,
    label: Option<&str>,
) -> El {
    let dark = t.dark;
    let muted = t.text_muted;
    let is_bar = kind.eq_ignore_ascii_case("bar") || kind.eq_ignore_ascii_case("bars");
    let is_area = kind.eq_ignore_ascii_case("area");
    let mut node = canvas_with(move |[w, h], _| {
        let mut shape = Shape::new().view_box(w, h);
        if values.is_empty() || w <= 1.0 || h <= 1.0 {
            return shape;
        }
        let pad_y = if is_bar { 2.0 } else { 4.0 };
        let pad_x = if is_bar { 1.0 } else { 3.5 };
        let inner_w = (w - pad_x * 2.0).max(1.0);
        let inner_h = (h - pad_y * 2.0).max(1.0);
        let mut lo = values.iter().copied().fold(f64::INFINITY, f64::min);
        let mut hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if is_bar {
            lo = lo.min(0.0);
            hi = hi.max(0.0);
        }
        if let Some(tg) = target {
            lo = lo.min(tg);
            hi = hi.max(tg);
        }
        let span = if (hi - lo).abs() < 1e-12 {
            1.0
        } else {
            hi - lo
        };
        let map_y = |v: f64| pad_y + inner_h * ((hi - v) / span) as f32;

        if let Some(tg) = target {
            let py = map_y(tg);
            let style = StrokeStyle::new()
                .with_cap(LineCap::Butt)
                .with_dash_array([3.0, 3.0]);
            shape = shape.stroke_styled(
                [[pad_x, py], [pad_x + inner_w, py]],
                false,
                1.0,
                style,
                muted,
            );
        }

        if is_bar {
            let n = values.len();
            let slot = inner_w / n as f32;
            let bar_w = (slot * 0.72).max(1.5);
            let base_y = map_y(0.0);
            for (i, &v) in values.iter().enumerate() {
                let left = pad_x + i as f32 * slot + (slot - bar_w) * 0.5;
                let py = map_y(v);
                let bh = (py - base_y).abs().max(1.0);
                let fill = if i + 1 == n { color } else { color.alpha(0.62) };
                shape = shape.rounded_rect(
                    [left, py.min(base_y), bar_w, bh],
                    (bar_w * 0.25).min(2.5),
                    fill,
                );
            }
            return shape;
        }

        let n = values.len();
        let points: Vec<[f32; 2]> = values
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let px = if n == 1 {
                    pad_x + inner_w * 0.5
                } else {
                    pad_x + inner_w * (i as f32 / (n - 1) as f32)
                };
                [px, map_y(v)]
            })
            .collect();
        if is_area && points.len() > 1 {
            let bottom = pad_y + inner_h;
            let mut poly = Vec::with_capacity(points.len() + 2);
            poly.push([points[0][0], bottom]);
            poly.extend_from_slice(&points);
            poly.push([points[points.len() - 1][0], bottom]);
            shape = shape.fill(poly, color.alpha(if dark { 0.24 } else { 0.14 }));
        }
        if points.len() > 1 {
            shape = shape.stroke(points.clone(), 1.8, color);
        }
        if show_end_dot && let Some(&[lx, ly]) = points.last() {
            let r = 2.6;
            shape = shape.rounded_rect([lx - r, ly - r, r * 2.0, r * 2.0], r, color);
        }
        shape
    })
    .h(height)
    .min_w(0.0);
    node = match width {
        Some(w) => node.w(w).shrink(),
        None => node.w_full(),
    };
    if let Some(lbl) = label {
        node = node.role("image").label(lbl.to_owned());
    } else {
        node = node.a11y_hidden();
    }
    node
}

pub(super) fn parse_sparkline_values(val: Option<&Value>) -> Vec<f64> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .take(MAX_SPARKLINE_POINTS)
                .filter_map(Value::as_f64)
                .filter(|v| v.is_finite())
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn render_sparkline(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    let values = parse_sparkline_values(props.get("values").or_else(|| props.get("data")));
    let kind = prop_str(props, "kind").unwrap_or("line");
    let color = prop_nonempty(props, "tone")
        .map(|s| tone_for_opt(Some(s)))
        .filter(|t| *t != Tone::Neutral)
        .map_or(ctx.t.accent, |t| t.ink(ctx.t));
    let width =
        prop_f64(props, "width").map(|w| (w as f32).clamp(32.0, layout::TRANSCRIPT_MAX_WIDTH));
    let height = prop_f64(props, "height")
        .map(|h| (h as f32).clamp(14.0, 120.0))
        .unwrap_or(36.0);
    let show_end_dot = prop_bool(props, "showEndDot").unwrap_or(true);
    let target = prop_f64(props, "target");
    let label = prop_nonempty(props, "label").or_else(|| prop_nonempty(props, "alt"));
    sparkline_el(
        ctx.t,
        values,
        kind,
        color,
        width,
        height,
        show_end_dot,
        target,
        label,
    )
}

pub(super) fn render_gauge(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    if props
        .get("segments")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return render_donut(ctx, props);
    }
    let max = prop_f64(props, "max").unwrap_or(100.0).max(0.0001);
    let value = prop_f64(props, "value").unwrap_or(0.0);
    let frac = ((value / max) as f32).clamp(0.0, 1.0);
    let size = prop_f64(props, "size")
        .map(|s| (s as f32).clamp(28.0, 180.0))
        .unwrap_or(72.0);
    let thickness = prop_f64(props, "thickness")
        .map(|w| (w as f32).clamp(2.5, size * 0.3))
        .unwrap_or((size * 0.1).clamp(4.0, 12.0));
    let tone = prop_nonempty(props, "tone")
        .map(|s| tone_for_opt(Some(s)))
        .filter(|t| *t != Tone::Neutral);
    let color = tone.map_or(ctx.t.accent, |t| t.ink(ctx.t));
    let label = prop_nonempty(props, "label");
    let show_value = prop_bool(props, "showValue").unwrap_or(true);
    let value_text = prop_nonempty(props, "valueText")
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}%", (frac * 100.0).round() as i32));

    let mut ring = ProgressCircle::new(frac)
        .size(size)
        .thickness(thickness)
        .color(color)
        .track_color(ctx.t.fill_soft)
        .value_text(value_text.clone());
    if let Some(l) = label {
        ring = ring.label(l);
    }
    let mut ring_box = el().size(size, size).shrink().child(ring.build(ctx.k));
    if show_value && size >= 44.0 {
        let font_sz = (size * 0.22).clamp(11.0, 22.0);
        ring_box = ring_box.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .a11y_hidden()
                .child(
                    text(value_text)
                        .font(TextStyle {
                            size: font_sz,
                            weight: 600.0,
                            line_height: font_sz * 1.15,
                            features: "'tnum' 1",
                            ..ctx.t.body
                        })
                        .color(ctx.t.text_base),
                ),
        );
    }
    if let Some(l) = label {
        col()
            .items_center()
            .gap(6.0)
            .shrink()
            .child(ring_box)
            .child(
                text(l.to_owned())
                    .font(ctx.t.caption)
                    .color(ctx.t.text_muted)
                    .align(rune::Align::Center)
                    .wrap()
                    .max_w((size + 40.0).max(100.0)),
            )
    } else {
        ring_box
    }
}

pub(super) fn render_donut(ctx: &RenderCtx<'_>, props: &Map<String, Value>) -> El {
    struct Seg {
        value: f64,
        color: Color,
        label: Option<String>,
        value_text: Option<String>,
    }
    let mut segments = Vec::new();
    if let Some(arr) = props
        .get("segments")
        .or_else(|| props.get("data"))
        .and_then(Value::as_array)
    {
        for (idx, item) in arr.iter().take(MAX_DONUT_SEGMENTS).enumerate() {
            let Some(map) = item.as_object() else {
                continue;
            };
            let val = prop_f64(map, "value").unwrap_or(0.0).max(0.0);
            let color = match prop_nonempty(map, "tone") {
                Some(name) => match tone_for_opt(Some(name)) {
                    Tone::Neutral => ctx.t.border_strong,
                    other => other.ink(ctx.t),
                },
                None => interactive_chart::series_color(ctx.t.dark, idx),
            };
            segments.push(Seg {
                value: val,
                color,
                label: prop_nonempty(map, "label")
                    .or_else(|| prop_nonempty(map, "name"))
                    .map(str::to_owned),
                value_text: prop_nonempty(map, "valueText").map(str::to_owned),
            });
        }
    }
    if segments.is_empty() {
        return super::ui_note(ctx.t, "donut", "No segments to display.");
    }
    let sum: f64 = segments.iter().map(|s| s.value).sum();
    let total = sum.max(0.0001);
    let size = prop_f64(props, "size")
        .map(|s| (s as f32).clamp(64.0, 220.0))
        .unwrap_or(120.0);
    let thickness = prop_f64(props, "thickness")
        .map(|w| (w as f32).clamp(6.0, size * 0.42))
        .unwrap_or((size * 0.16).clamp(10.0, 24.0));
    let track_color = ctx.t.fill_soft;
    let slices: Vec<(f32, Color)> = segments
        .iter()
        .filter(|s| s.value > 0.0)
        .map(|s| ((s.value / total) as f32, s.color))
        .collect();
    let slice_count = slices.len();
    let ring = canvas_with(move |[w, h], _| {
        let mut shape = Shape::new().view_box(w, h);
        let cx = w * 0.5;
        let cy = h * 0.5;
        let r = (w.min(h) - thickness) * 0.5;
        if r <= 1.0 {
            return shape;
        }
        let style = StrokeStyle::new().with_cap(LineCap::Butt);
        let bg = Path::arc([cx, cy], r, 0.0, TAU - 0.0001);
        shape = shape.stroke_path_styled(&bg, thickness, &style, track_color);
        if slice_count == 0 {
            return shape;
        }
        let gap_rad = if slice_count > 1 {
            (1.6 / r).min(0.08)
        } else {
            0.0
        };
        let mut angle = -FRAC_PI_2;
        for &(frac, color) in &slices {
            let sweep = (frac * TAU - gap_rad).max(0.01);
            let arc = Path::arc([cx, cy], r, angle, angle + sweep);
            shape = shape.stroke_path_styled(&arc, thickness, &style, color);
            angle += frac * TAU;
        }
        shape
    })
    .size(size, size)
    .role("image")
    .label(
        prop_nonempty(props, "label")
            .unwrap_or("Donut chart")
            .to_owned(),
    );

    let center_value = prop_nonempty(props, "centerValue")
        .or_else(|| prop_nonempty(props, "valueText"))
        .map(str::to_owned);
    let center_label = prop_nonempty(props, "centerLabel").map(str::to_owned);
    let mut ring_box = el().size(size, size).shrink().child(ring);
    if (center_value.is_some() || center_label.is_some()) && size - thickness * 2.0 >= 44.0 {
        let val_sz = (size * 0.16).clamp(12.0, 22.0);
        ring_box = ring_box.child(
            col()
                .pin(
                    Some(thickness),
                    Some(thickness),
                    Some(thickness),
                    Some(thickness),
                )
                .center()
                .gap(1.0)
                .a11y_hidden()
                .children(center_value.map(|v| {
                    text(v)
                        .font(TextStyle {
                            size: val_sz,
                            weight: 600.0,
                            line_height: val_sz * 1.15,
                            features: "'tnum' 1",
                            ..ctx.t.body
                        })
                        .color(ctx.t.text_base)
                        .truncate()
                }))
                .children(center_label.map(|l| {
                    text(l)
                        .font(ctx.t.caption)
                        .color(ctx.t.text_muted)
                        .truncate()
                })),
        );
    }

    let show_legend = prop_bool(props, "showLegend").unwrap_or(true);
    let show_value = prop_bool(props, "showValue").unwrap_or(true);
    if !show_legend || !segments.iter().any(|s| s.label.is_some()) {
        return ring_box;
    }
    let mut legend = col().grow(1.0).min_w(140.0).gap(6.0);
    for seg in &segments {
        let Some(lbl) = &seg.label else {
            continue;
        };
        let pct = if sum > 0.0 {
            format!("{}%", (seg.value / sum * 100.0).round() as i32)
        } else {
            "0%".to_owned()
        };
        let detail = seg
            .value_text
            .clone()
            .unwrap_or_else(|| format!("{} ({pct})", format_number(seg.value)));
        let mut entry = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(el().size(9.0, 9.0).radius(3.0).fill(seg.color).shrink())
            .child(
                text(lbl.clone())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            );
        if show_value {
            entry = entry.child(
                text(detail)
                    .font(TextStyle {
                        features: "'tnum' 1",
                        ..ctx.t.ui_small
                    })
                    .color(ctx.t.text_muted)
                    .shrink(),
            );
        }
        legend = legend.child(entry);
    }
    row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(layout::SPACE_LG)
        .child(ring_box)
        .child(legend)
}

pub(super) fn render_timeline(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let items = props
        .get("items")
        .or_else(|| props.get("events"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if items.is_empty() {
        return super::ui_note(ctx.t, el_key, "No timeline items.");
    }
    let click_handler = handlers
        .get("onItemClick")
        .or_else(|| handlers.get("onClick"))
        .or_else(|| handlers.get("onSelect"))
        .cloned();
    let capped = &items[..items.len().min(MAX_TIMELINE_ITEMS)];
    let mut stack = col().w_full().min_w(0.0);
    for (idx, raw) in capped.iter().enumerate() {
        let Some(map) = raw.as_object() else {
            continue;
        };
        let is_last = idx + 1 == capped.len();
        let title = prop_nonempty(map, "title")
            .or_else(|| prop_nonempty(map, "label"))
            .unwrap_or("Event");
        let meta = prop_nonempty(map, "time")
            .or_else(|| prop_nonempty(map, "date"))
            .or_else(|| prop_nonempty(map, "subtitle"));
        let body = prop_nonempty(map, "description")
            .or_else(|| prop_nonempty(map, "body"))
            .or_else(|| prop_nonempty(map, "detail"));
        let badge = prop_nonempty(map, "badge");
        let status = prop_str(map, "status").unwrap_or("").to_ascii_lowercase();
        let tone = prop_nonempty(map, "tone")
            .map(|s| tone_for_opt(Some(s)))
            .unwrap_or(match status.as_str() {
                "done" | "complete" | "completed" | "success" => Tone::Success,
                "active" | "current" | "running" | "in-progress" => Tone::Accent,
                "error" | "failed" | "danger" => Tone::Danger,
                "warning" | "warn" => Tone::Warning,
                "info" => Tone::Info,
                _ => Tone::Neutral,
            });
        let custom_icon = prop_nonempty(map, "icon").and_then(|n| named_icon(n, ctx.k));
        let marker_glyph = custom_icon.or(match status.as_str() {
            "done" | "complete" | "completed" | "success" => Some(&icons::CHECK_CIRCLE),
            "error" | "failed" | "danger" => Some(&icons::X_CIRCLE),
            "warning" | "warn" => Some(&icons::ALERT),
            "pending" | "todo" | "upcoming" => Some(&icons::CIRCLE_DASHED),
            _ => None,
        });
        let marker = if let Some(g) = marker_glyph {
            icon(g, 15.0)
                .color(if tone == Tone::Neutral {
                    ctx.t.text_muted
                } else {
                    tone.ink(ctx.t)
                })
                .shrink()
                .a11y_hidden()
        } else {
            let dot_color = if tone == Tone::Neutral {
                ctx.t.border_strong
            } else {
                tone.ink(ctx.t)
            };
            el().size(15.0, 15.0)
                .center()
                .shrink()
                .a11y_hidden()
                .child(el().size(8.0, 8.0).radius(4.0).fill(dot_color))
        };
        let mut rail = col().w(18.0).items_center().pt(2.0).shrink().child(marker);
        if !is_last {
            rail = rail.child(
                el().w(1.5)
                    .grow(1.0)
                    .min_h(14.0)
                    .mt(3.0)
                    .fill(ctx.t.border_muted),
            );
        }
        let mut head = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(6.0)
            .child(
                text(title.to_owned())
                    .font(TextStyle {
                        weight: 550.0,
                        ..ctx.t.body
                    })
                    .color(ctx.t.text_base)
                    .wrap()
                    .min_w(0.0),
            );
        if let Some(b) = badge {
            let bt = prop_nonempty(map, "badgeTone")
                .map(|s| tone_for_opt(Some(s)))
                .unwrap_or(tone);
            head = head.child(if bt == Tone::Neutral {
                base::soft_badge(ctx.k, ctx.t, b)
            } else {
                base::status_badge(ctx.k, ctx.t, b, bt)
            });
        }
        if let Some(m) = meta {
            head = head.child(el().grow(1.0).min_w(0.0)).child(
                text(m.to_owned())
                    .font(ctx.t.caption)
                    .color(ctx.t.text_faint)
                    .shrink(),
            );
        }
        let mut content = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(3.0)
            .pb(if is_last { 0.0 } else { layout::SPACE_MD })
            .child(head);
        if let Some(b) = body {
            content = content.child(
                text(b.to_owned())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_muted)
                    .wrap(),
            );
        }
        let mut entry = row()
            .key(format!("{el_key}:tl:{idx}"))
            .w_full()
            .min_w(0.0)
            .items_stretch()
            .gap(layout::SPACE_SM)
            .child(rail)
            .child(content);
        if let Some(h) = &click_handler {
            let bk = ctx.block_key.to_owned();
            let h = h.clone();
            let payload = raw.clone();
            entry = entry
                .role("button")
                .label(title.to_owned())
                .focusable(true)
                .cursor(Cursor::Pointer)
                .radius(layout::RADIUS_SM)
                .hover_fill(ctx.t.hover)
                .on_press(move |s: &mut AppState| {
                    s.chat_ui.genui.dispatch(&bk, &h, payload.clone());
                });
        }
        stack = stack.child(entry);
    }
    stack
}

pub(super) fn render_steps(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let items = props
        .get("items")
        .or_else(|| props.get("steps"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if items.is_empty() {
        return row();
    }
    let current = prop_f64(props, "current").unwrap_or(0.0).max(0.0).floor() as usize;
    let handler = handlers
        .get("onChange")
        .or_else(|| handlers.get("onSelect"))
        .cloned();
    let capped = &items[..items.len().min(MAX_STEPS_ITEMS)];
    let mut r = row().w_full().min_w(0.0).items_start().flex_wrap().gap(6.0);
    for (idx, raw) in capped.iter().enumerate() {
        let (title, desc, status_override) = match raw {
            Value::String(s) => (s.as_str(), None, None),
            Value::Object(map) => (
                prop_nonempty(map, "label")
                    .or_else(|| prop_nonempty(map, "title"))
                    .unwrap_or("Step"),
                prop_nonempty(map, "description").or_else(|| prop_nonempty(map, "subtitle")),
                prop_str(map, "status").map(str::to_ascii_lowercase),
            ),
            _ => continue,
        };
        let status = status_override.as_deref().unwrap_or(if idx < current {
            "done"
        } else if idx == current {
            "active"
        } else {
            "pending"
        });
        let (circle_fill, circle_border, circle_ink, label_ink, done_check) = match status {
            "done" | "complete" | "completed" => (
                ctx.t.success,
                ctx.t.success,
                ctx.t.panel_bg,
                ctx.t.text_base,
                true,
            ),
            "active" | "current" => (
                ctx.t.accent,
                ctx.t.accent,
                ctx.t.panel_bg,
                ctx.t.text_base,
                false,
            ),
            "error" | "failed" => (
                ctx.t.danger,
                ctx.t.danger,
                ctx.t.panel_bg,
                ctx.t.danger,
                false,
            ),
            _ => (
                ctx.t.fill_soft,
                ctx.t.border_strong,
                ctx.t.text_muted,
                ctx.t.text_muted,
                false,
            ),
        };
        let badge = el()
            .size(22.0, 22.0)
            .radius(11.0)
            .fill(circle_fill)
            .border(1.0, circle_border)
            .center()
            .shrink()
            .a11y_hidden()
            .child(if done_check {
                icon(ctx.k.glyph.check, 12.0).color(circle_ink)
            } else {
                text((idx + 1).to_string())
                    .font(TextStyle {
                        size: 11.0,
                        weight: 600.0,
                        features: "'tnum' 1",
                        ..ctx.t.caption
                    })
                    .color(circle_ink)
            });
        let labels = col()
            .min_w(0.0)
            .gap(1.0)
            .child(
                text(title.to_owned())
                    .font(TextStyle {
                        weight: if status == "active" || status == "current" {
                            600.0
                        } else {
                            500.0
                        },
                        ..ctx.t.ui_small
                    })
                    .color(label_ink)
                    .wrap(),
            )
            .children(desc.map(|d| {
                text(d.to_owned())
                    .font(ctx.t.caption)
                    .color(ctx.t.text_faint)
                    .wrap()
            }));
        let mut step_el = row()
            .key(format!("{el_key}:step:{idx}"))
            .items_center()
            .gap(7.0)
            .px(4.0)
            .py(3.0)
            .radius(layout::RADIUS_SM)
            .shrink()
            .child(badge)
            .child(labels);
        if let Some(h) = &handler {
            let bk = ctx.block_key.to_owned();
            let h = h.clone();
            step_el = step_el
                .role("button")
                .label(format!("Step {}: {title}", idx + 1))
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover_fill(ctx.t.hover)
                .on_press(move |s: &mut AppState| {
                    s.chat_ui.genui.dispatch(&bk, &h, json!(idx));
                });
        }
        r = r.child(step_el);
        if idx + 1 < capped.len() {
            r = r.child(
                el().grow(1.0)
                    .min_w(16.0)
                    .h(1.5)
                    .mt(13.0)
                    .fill(if idx < current {
                        ctx.t.success
                    } else {
                        ctx.t.border_muted
                    })
                    .a11y_hidden(),
            );
        }
    }
    r
}

struct TreeRender<'a> {
    ctx: &'a RenderCtx<'a>,
    el_key: &'a str,
    expanded: HashSet<String>,
    selected: Option<String>,
    on_toggle: Option<String>,
    on_select: Option<String>,
    count: usize,
}

impl TreeRender<'_> {
    fn walk(&mut self, nodes: &[Value], prefix: &str, depth: usize, out: &mut Vec<El>) {
        if depth > MAX_TREE_DEPTH || self.count >= MAX_TREE_NODES {
            return;
        }
        for (idx, raw) in nodes.iter().enumerate() {
            if self.count >= MAX_TREE_NODES {
                break;
            }
            let Some(map) = raw.as_object() else {
                continue;
            };
            self.count += 1;
            let id = prop_nonempty(map, "id")
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if prefix.is_empty() {
                        idx.to_string()
                    } else {
                        format!("{prefix}.{idx}")
                    }
                });
            let label = prop_nonempty(map, "label")
                .or_else(|| prop_nonempty(map, "name"))
                .unwrap_or(&id);
            let detail = prop_nonempty(map, "detail").or_else(|| prop_nonempty(map, "meta"));
            let badge = prop_nonempty(map, "badge");
            let children = map
                .get("children")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let has_children = !children.is_empty();
            let is_open = has_children && self.expanded.contains(&id);
            let is_selected = self.selected.as_deref() == Some(id.as_str());
            let is_folder = has_children
                || prop_str(map, "kind").is_some_and(|k| {
                    k.eq_ignore_ascii_case("folder") || k.eq_ignore_ascii_case("dir")
                });
            let glyph = prop_nonempty(map, "icon")
                .and_then(|n| named_icon(n, self.ctx.k))
                .unwrap_or(if is_folder {
                    &icons::FOLDER
                } else {
                    &icons::FILE_TEXT
                });
            let indent = depth as f32 * 16.0;
            let chevron = if has_children {
                icon(&icons::CHEVRON_RIGHT, 12.0)
                    .rotate(if is_open { FRAC_PI_2 } else { 0.0 })
                    .color(self.ctx.t.text_muted)
                    .shrink()
                    .a11y_hidden()
            } else {
                el().size(12.0, 12.0).shrink().a11y_hidden()
            };
            let mut item = row()
                .key(format!("{}:tree:{id}", self.el_key))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .pl(8.0 + indent)
                .pr(8.0)
                .py(4.0)
                .radius(layout::RADIUS_SM)
                .fill(if is_selected {
                    self.ctx.t.accent_soft
                } else {
                    Color::TRANSPARENT
                })
                .role("button")
                .label(label.to_owned())
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover_fill(self.ctx.t.hover)
                .child(chevron)
                .child(
                    icon(glyph, 14.0)
                        .color(self.ctx.t.text_muted)
                        .shrink()
                        .a11y_hidden(),
                )
                .child(
                    text(label.to_owned())
                        .font(TextStyle {
                            weight: if is_folder || is_selected {
                                550.0
                            } else {
                                400.0
                            },
                            ..self.ctx.t.ui_small
                        })
                        .color(if is_selected {
                            self.ctx.t.accent
                        } else {
                            self.ctx.t.text_base
                        })
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                );
            if let Some(d) = detail {
                item = item.child(
                    text(d.to_owned())
                        .font(self.ctx.t.caption)
                        .color(self.ctx.t.text_faint)
                        .shrink(),
                );
            }
            if let Some(b) = badge {
                let bt = prop_nonempty(map, "badgeTone")
                    .map(|s| tone_for_opt(Some(s)))
                    .unwrap_or(Tone::Neutral);
                item = item.child(if bt == Tone::Neutral {
                    base::soft_badge(self.ctx.k, self.ctx.t, b)
                } else {
                    base::status_badge(self.ctx.k, self.ctx.t, b, bt)
                });
            }
            let bk = self.ctx.block_key.to_owned();
            let toggle_h = self.on_toggle.clone();
            let select_h = self.on_select.clone();
            let node_id = id.clone();
            let node_label = label.to_owned();
            item = item.on_press(move |s: &mut AppState| {
                if has_children && let Some(th) = &toggle_h {
                    s.chat_ui.genui.dispatch(&bk, th, json!(node_id));
                }
                if let Some(sh) = &select_h {
                    s.chat_ui.genui.dispatch(
                        &bk,
                        sh,
                        json!({ "id": node_id, "label": node_label }),
                    );
                }
            });
            out.push(item);
            if is_open {
                self.walk(children, &id, depth + 1, out);
            }
        }
    }
}

pub(super) fn render_tree_widget(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let items = props
        .get("items")
        .or_else(|| props.get("nodes"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if items.is_empty() {
        return super::ui_note(ctx.t, el_key, "No tree items.");
    }
    let expanded: HashSet<String> = props
        .get("expanded")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    let selected = props.get("selected").and_then(|v| {
        v.as_str()
            .map(str::to_owned)
            .or_else(|| v.as_i64().map(|n| n.to_string()))
    });
    let mut state = TreeRender {
        ctx,
        el_key,
        expanded,
        selected,
        on_toggle: handlers.get("onToggle").cloned(),
        on_select: handlers.get("onSelect").cloned(),
        count: 0,
    };
    let mut rows = Vec::new();
    state.walk(items, "", 0, &mut rows);
    base::soft_well(
        ctx.t,
        col()
            .w_full()
            .min_w(0.0)
            .padding(layout::SPACE_XS)
            .gap(1.0)
            .children(rows),
    )
}

pub(super) fn render_terminal(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
) -> El {
    let command = prop_nonempty(props, "command").or_else(|| prop_nonempty(props, "cmd"));
    let raw_output = props
        .get("output")
        .or_else(|| props.get("code"))
        .or_else(|| props.get("value"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| collect_inline_text(children));
    let output = raw_output.trim_end_matches('\n');
    let title = prop_nonempty(props, "title")
        .or_else(|| prop_nonempty(props, "cwd"))
        .unwrap_or("Terminal");
    let exit_code = prop_f64(props, "exitCode").map(|n| n.round() as i32);
    let copyable = prop_bool(props, "copyable").unwrap_or(true);
    let max_h = prop_f64(props, "maxHeight").map(|h| (h as f32).clamp(60.0, 480.0));
    let copy_payload = match (command, output.is_empty()) {
        (Some(cmd), true) => cmd.to_owned(),
        (Some(cmd), false) => format!("{cmd}\n{output}"),
        (None, _) => output.to_owned(),
    };

    let mut header = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .pl(12.0)
        .pr(6.0)
        .py(4.0)
        .child(
            icon(&icons::TERMINAL, 13.0)
                .color(ctx.t.text_muted)
                .shrink()
                .a11y_hidden(),
        )
        .child(
            text(title.to_owned())
                .font(ctx.k.ty.mono)
                .color(ctx.t.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if let Some(code) = exit_code {
        let tone = if code == 0 {
            Tone::Success
        } else {
            Tone::Danger
        };
        header = header.child(base::status_badge(
            ctx.k,
            ctx.t,
            if code == 0 {
                "exit 0".into()
            } else {
                format!("exit {code}")
            },
            tone,
        ));
    }
    if copyable && !copy_payload.is_empty() {
        let copy_key = format!("{el_key}:copy");
        let copied = ctx.is_copied(&copy_key);
        let on_copy = ctx.on_copy.clone();
        let ck = copy_key.clone();
        header = header.child(
            Button::new(if copied { "Copied" } else { "Copy" })
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .icon(if copied {
                    ctx.k.glyph.check
                } else {
                    ctx.k.glyph.copy
                })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    tx.copy(copy_payload.clone());
                    if let Some(cb) = &on_copy {
                        cb(s, ck.clone(), tx);
                    } else {
                        s.chat_ui.mark_copied(ck.clone(), s.now_secs);
                    }
                })
                .build(ctx.k)
                .key(copy_key),
        );
    }

    let mut body = col().padding(12.0).gap(6.0).min_w(0.0);
    if let Some(cmd) = command {
        body = body.child(
            row()
                .items_start()
                .gap(6.0)
                .child(text("$").font(ctx.t.code).color(ctx.t.accent).shrink())
                .child(
                    text(cmd.to_owned())
                        .font(TextStyle {
                            weight: 550.0,
                            ..ctx.t.code
                        })
                        .color(ctx.t.text_base)
                        .selectable(true),
                ),
        );
    }
    if !output.is_empty() {
        body = body.child(
            text(output.to_owned())
                .font(ctx.t.code)
                .color(ctx.t.text_muted)
                .selectable(true),
        );
    }
    let viewport = match max_h {
        Some(h) => col().w_full().min_w(0.0).max_h(h).scroll_xy(),
        None => col().w_full().min_w(0.0).scroll_x().scroll_x_wheel(true),
    };
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .radius(layout::RADIUS_MD)
        .fill(ctx.t.code_bg)
        .border(1.0, ctx.t.border_muted)
        .border_layout()
        .clip_rounded(layout::RADIUS_MD)
        .child(header)
        .child(base::hairline(ctx.t))
        .child(viewport.child(body));
    if command.is_none() && output.is_empty() {
        card = super::ui_note(ctx.t, el_key, "No terminal command or output.");
    }
    card
}

pub(super) fn render_math(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
) -> El {
    let expr = prop_nonempty(props, "code")
        .or_else(|| prop_nonempty(props, "formula"))
        .or_else(|| prop_nonempty(props, "value"))
        .or_else(|| prop_nonempty(props, "latex"))
        .map(str::to_owned)
        .unwrap_or_else(|| collect_inline_text(children));
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return col().w_full().min_w(0.0);
    }
    let display = prop_bool(props, "block")
        .or_else(|| prop_bool(props, "display"))
        .unwrap_or(true);
    let md = if display {
        format!("$$\n{trimmed}\n$$")
    } else {
        format!("${trimmed}$")
    };
    (ctx.render_md)(&md, &format!("{el_key}:math"))
}

fn qr_pixels_cached(payload: &str) -> Option<Pixels> {
    QR_CACHE.with(|cache| {
        let mut guard = cache.borrow_mut();
        if let Some(pos) = guard.iter().position(|(k, _)| k == payload) {
            let entry = guard.remove(pos).expect("located qr entry");
            let px = entry.1.clone();
            guard.push_front(entry);
            return Some(px);
        }
        let code = QrCode::new(payload.as_bytes()).ok()?;
        let modules = code.width();
        let quiet = 4usize;
        let total_mods = modules + quiet * 2;
        let scale = (220usize / total_mods).max(2);
        let size = total_mods * scale;
        let mut rgba = vec![255u8; size * size * 4];
        for my in 0..modules {
            for mx in 0..modules {
                if matches!(code[(mx, my)], QrColor::Dark) {
                    let px_x = (mx + quiet) * scale;
                    let px_y = (my + quiet) * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let idx = ((px_y + dy) * size + (px_x + dx)) * 4;
                            rgba[idx] = 0;
                            rgba[idx + 1] = 0;
                            rgba[idx + 2] = 0;
                            rgba[idx + 3] = 255;
                        }
                    }
                }
            }
        }
        let px = Pixels::new();
        px.set(size as u32, size as u32, rgba);
        guard.push_front((payload.to_owned(), px.clone()));
        guard.truncate(MAX_QR_CACHE);
        Some(px)
    })
}

pub(super) fn render_qr_code(ctx: &RenderCtx<'_>, el_key: &str, props: &Map<String, Value>) -> El {
    let Some(payload) = prop_nonempty(props, "value")
        .or_else(|| prop_nonempty(props, "data"))
        .or_else(|| prop_nonempty(props, "text"))
    else {
        return super::ui_note(ctx.t, el_key, "QR code value is missing.");
    };
    if payload.len() > MAX_QR_BYTES {
        return super::ui_note(ctx.t, el_key, "QR code value is too long.");
    }
    let Some(pixels) = qr_pixels_cached(payload) else {
        return super::ui_note(ctx.t, el_key, "Couldn’t encode this QR code.");
    };
    let size = prop_f64(props, "size")
        .map(|s| (s as f32).clamp(64.0, 320.0))
        .unwrap_or(148.0);
    let label = prop_nonempty(props, "label").unwrap_or("QR code");
    let caption = prop_nonempty(props, "caption");
    let qr = el()
        .size(size, size)
        .radius(layout::RADIUS_MD)
        .clip_rounded(layout::RADIUS_MD)
        .border(1.0, ctx.t.border_muted)
        .role("image")
        .label(label.to_owned())
        .pixels(&pixels)
        .shrink();
    col()
        .items_center()
        .gap(6.0)
        .shrink()
        .child(qr)
        .children(caption.map(|c| {
            text(c.to_owned())
                .font(ctx.t.caption)
                .color(ctx.t.text_muted)
                .align(rune::Align::Center)
                .wrap()
                .max_w((size + 48.0).max(160.0))
        }))
}
