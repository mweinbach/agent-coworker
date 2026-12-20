//! Data-display, selection, and input GenUI widget renderers (`Table`, `CodeBlock`, `Select`,
//! `Chips`, `TextArea`, `RadioGroup`, `RangeSlider`, `Rating`, `DatePicker`, `Calendar`) plus the
//! anchored popover overlay helpers.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::f32::consts::{FRAC_PI_2, PI};
use std::fmt::Write as _;

use chrono::{Datelike, Local, NaiveDate};
use cowork_protocol::genui::UiNode;
use rune::{
    Align, Color, Cursor, El, Key, KeyEvent, ScrollSpec, Shape, TextStyle, Tx, canvas_with, col,
    el, icon, rich, row, text,
};
use rune_kit::syntax::{Highlighter, SyntaxTheme, lang_for_path};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Placement, RadioGroup, RadioItem, RangeHandle,
    RangeSlider, TextArea, scrim,
};
use serde_json::{Map, Value, json};

use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, Tone};
use crate::views::chat::icons;

use super::host::{GenUiDatePopover, GenUiSelectOption, GenUiSelectPopover};
use super::widgets::{
    RenderCtx, collect_inline_text, format_number, prop_bool, prop_display, prop_f64,
    prop_nonempty, prop_str, round_to_step, tone_for_opt,
};

const MAX_TABLE_COLS: usize = 24;
const MAX_TABLE_ROWS: usize = 200;
const MAX_SELECT_OPTIONS: usize = 64;
const MAX_CHIP_OPTIONS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellAlign {
    Left,
    Center,
    Right,
}

struct TableCol {
    key: String,
    label: String,
    align: CellAlign,
    sortable: bool,
    mono: bool,
    width: Option<f32>,
    min_width: Option<f32>,
}

fn parse_align(raw: Option<&str>, numeric: bool) -> CellAlign {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("right" | "end") => CellAlign::Right,
        Some("center") => CellAlign::Center,
        Some("left" | "start") => CellAlign::Left,
        _ if numeric => CellAlign::Right,
        _ => CellAlign::Left,
    }
}

fn cell_raw_value<'a>(row_val: &'a Value, col_key: &str, col_idx: usize) -> Option<&'a Value> {
    match row_val {
        Value::Object(map) => map.get(col_key),
        Value::Array(arr) => arr.get(col_idx),
        _ => None,
    }
}

struct ResolvedCell {
    text: String,
    tone: Option<Tone>,
    badge: bool,
    mono: bool,
    align: CellAlign,
    sort_num: Option<f64>,
}

fn parse_sort_number(s: &str) -> Option<f64> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed
        .trim_start_matches(['$', '€', '£', '¥'])
        .trim_end_matches('%')
        .trim();
    if stripped.is_empty() {
        return None;
    }
    let normalized: String = stripped.chars().filter(|&c| c != ',' && c != '_').collect();
    normalized.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn value_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => if *b { "Yes" } else { "No" }.to_owned(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn resolve_cell(raw: Option<&Value>, col: &TableCol) -> ResolvedCell {
    let Some(val) = raw else {
        return ResolvedCell {
            text: "—".to_owned(),
            tone: None,
            badge: false,
            mono: col.mono,
            align: col.align,
            sort_num: None,
        };
    };
    if let Value::Object(map) = val {
        let inner = map
            .get("value")
            .or_else(|| map.get("label"))
            .or_else(|| map.get("text"));
        let txt = inner.map(value_to_text).unwrap_or_default();
        let display = if txt.is_empty() {
            "—".to_owned()
        } else {
            txt
        };
        let tone = map
            .get("tone")
            .and_then(Value::as_str)
            .map(|s| tone_for_opt(Some(s)))
            .filter(|t| *t != Tone::Neutral);
        let badge = map.get("badge").and_then(Value::as_bool).unwrap_or(false);
        let mono = map.get("mono").and_then(Value::as_bool).unwrap_or(col.mono);
        let align = map
            .get("align")
            .and_then(Value::as_str)
            .map_or(col.align, |a| parse_align(Some(a), false));
        let sort_num = map
            .get("sortValue")
            .and_then(Value::as_f64)
            .or_else(|| inner.and_then(Value::as_f64))
            .or_else(|| parse_sort_number(&display));
        return ResolvedCell {
            text: display,
            tone,
            badge,
            mono,
            align,
            sort_num,
        };
    }
    let sort_num = val
        .as_f64()
        .or_else(|| val.as_str().and_then(parse_sort_number));
    let txt = value_to_text(val);
    ResolvedCell {
        text: if txt.is_empty() {
            "—".to_owned()
        } else {
            txt
        },
        tone: None,
        badge: false,
        mono: col.mono,
        align: col.align,
        sort_num,
    }
}

pub(super) fn render_table(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let default_sortable = prop_bool(props, "sortable").unwrap_or(false);
    let compact = prop_bool(props, "compact").unwrap_or(false);
    let striped = prop_bool(props, "striped").unwrap_or(false);
    let searchable = prop_bool(props, "searchable").unwrap_or(false);
    let copy_csv = prop_bool(props, "copyCsv")
        .or_else(|| prop_bool(props, "exportable"))
        .unwrap_or(false);
    let search_placeholder = prop_nonempty(props, "searchPlaceholder")
        .or_else(|| prop_nonempty(props, "placeholder"))
        .unwrap_or("Filter rows…");
    let query = prop_str(props, "query").unwrap_or("");
    let page_size = prop_f64(props, "pageSize")
        .filter(|&n| n >= 1.0)
        .map(|n| (n.floor() as usize).min(MAX_TABLE_ROWS));
    let requested_page = prop_f64(props, "page").unwrap_or(0.0).max(0.0).floor() as usize;
    let empty_text = prop_nonempty(props, "empty").unwrap_or("No rows");
    let sort_key = prop_nonempty(props, "sortKey");
    let sort_desc = prop_str(props, "sortDir").is_some_and(|d| d.eq_ignore_ascii_case("desc"));

    let mut cols: Vec<TableCol> = Vec::new();
    if let Some(arr) = props.get("columns").and_then(Value::as_array) {
        for (idx, item) in arr.iter().take(MAX_TABLE_COLS).enumerate() {
            match item {
                Value::String(s) => {
                    let trimmed = s.trim();
                    let label = if trimmed.is_empty() {
                        format!("Col {}", idx + 1)
                    } else {
                        trimmed.to_owned()
                    };
                    cols.push(TableCol {
                        key: s.clone(),
                        label,
                        align: CellAlign::Left,
                        sortable: default_sortable,
                        mono: false,
                        width: None,
                        min_width: None,
                    });
                }
                Value::Object(map) => {
                    let key = map
                        .get("key")
                        .or_else(|| map.get("accessor"))
                        .or_else(|| map.get("field"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| idx.to_string());
                    let label = map
                        .get("label")
                        .or_else(|| map.get("title"))
                        .or_else(|| map.get("header"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| key.clone());
                    let numeric = map.get("numeric").and_then(Value::as_bool).unwrap_or(false);
                    let align = parse_align(map.get("align").and_then(Value::as_str), numeric);
                    let sortable = map
                        .get("sortable")
                        .and_then(Value::as_bool)
                        .unwrap_or(default_sortable);
                    let mono = map.get("mono").and_then(Value::as_bool).unwrap_or(false);
                    let width = map
                        .get("width")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .map(|v| (v as f32).clamp(48.0, 480.0));
                    let min_width = map
                        .get("minWidth")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .map(|v| (v as f32).clamp(48.0, 480.0));
                    cols.push(TableCol {
                        key,
                        label,
                        align,
                        sortable,
                        mono,
                        width,
                        min_width,
                    });
                }
                _ => {}
            }
        }
    }
    let raw_rows = props
        .get("rows")
        .or_else(|| props.get("data"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if cols.is_empty()
        && let Some(Value::Object(first)) = raw_rows.first()
    {
        for key in first.keys().take(MAX_TABLE_COLS) {
            if key.starts_with('_') {
                continue;
            }
            cols.push(TableCol {
                key: key.clone(),
                label: key.clone(),
                align: CellAlign::Left,
                sortable: default_sortable,
                mono: false,
                width: None,
                min_width: None,
            });
        }
    }
    if cols.is_empty() {
        return super::ui_note(ctx.t, el_key, "This table has no columns.");
    }

    let capped_rows = &raw_rows[..raw_rows.len().min(MAX_TABLE_ROWS)];
    let needle = query.trim().to_ascii_lowercase();
    let mut order: Vec<usize> = (0..capped_rows.len())
        .filter(|&i| {
            if needle.is_empty() {
                return true;
            }
            cols.iter().enumerate().any(|(ci, c)| {
                resolve_cell(cell_raw_value(&capped_rows[i], &c.key, ci), c)
                    .text
                    .to_ascii_lowercase()
                    .contains(&needle)
            })
        })
        .collect();
    if let Some(sk) = sort_key
        && let Some((sort_col_idx, sort_col)) = cols
            .iter()
            .enumerate()
            .find(|(_, c)| c.key == sk || c.label == sk)
    {
        order.sort_by(|&a, &b| {
            let ca = resolve_cell(
                cell_raw_value(&capped_rows[a], &sort_col.key, sort_col_idx),
                sort_col,
            );
            let cb = resolve_cell(
                cell_raw_value(&capped_rows[b], &sort_col.key, sort_col_idx),
                sort_col,
            );
            let a_empty = ca.text == "—" || ca.text.trim().is_empty();
            let b_empty = cb.text == "—" || cb.text.trim().is_empty();
            let cmp = match (a_empty, b_empty) {
                (true, true) => Ordering::Equal,
                (true, false) => return Ordering::Greater,
                (false, true) => return Ordering::Less,
                (false, false) => match (ca.sort_num, cb.sort_num) {
                    (Some(na), Some(nb)) => na.partial_cmp(&nb).unwrap_or(Ordering::Equal),
                    _ => ca
                        .text
                        .to_ascii_lowercase()
                        .cmp(&cb.text.to_ascii_lowercase()),
                },
            };
            if sort_desc { cmp.reverse() } else { cmp }
        });
    }

    // Estimate natural column widths from headers and a bounded sample of rows so short numeric
    // columns stay tight while text columns get room to breathe.
    let mut col_weights: Vec<f32> = Vec::with_capacity(cols.len());
    let mut col_mins: Vec<f32> = Vec::with_capacity(cols.len());
    for (ci, c) in cols.iter().enumerate() {
        let mut max_chars = c.label.chars().count() + usize::from(c.sortable) * 2;
        for row_val in capped_rows.iter().take(40) {
            let cell = resolve_cell(cell_raw_value(row_val, &c.key, ci), c);
            max_chars = max_chars.max(cell.text.chars().count().min(36));
        }
        let est = (max_chars as f32 * 7.2 + 24.0).clamp(64.0, 260.0);
        let min_w = c
            .width
            .or(c.min_width)
            .unwrap_or_else(|| est.clamp(68.0, 156.0));
        col_mins.push(min_w);
        col_weights.push(c.width.unwrap_or(est));
    }
    let min_table_w: f32 = col_mins.iter().sum::<f32>();

    let cell_px = if compact { 8.0 } else { 12.0 };
    let cell_py = if compact { 5.0 } else { 8.0 };
    let base_font = if compact { ctx.t.ui_small } else { ctx.t.body };
    let row_font = TextStyle {
        features: "'tnum' 1",
        ..base_font
    };
    let head_font = TextStyle {
        weight: 600.0,
        features: "'tnum' 1",
        ..ctx.t.ui_small
    };
    let sort_handler = handlers.get("onSort").cloned();
    let row_click_handler = handlers
        .get("onRowClick")
        .or_else(|| handlers.get("onClick"))
        .cloned();

    let mut header_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .fill(ctx.t.fill_soft);
    for (ci, c) in cols.iter().enumerate() {
        let is_sorted = sort_key.is_some_and(|sk| sk == c.key || sk == c.label);
        let justify = |r: El| match c.align {
            CellAlign::Left => r.justify_start(),
            CellAlign::Center => r.justify_center(),
            CellAlign::Right => r.justify_end(),
        };
        let mut h_cell = justify(
            row()
                .w(0.0)
                .min_w(col_mins[ci])
                .grow(col_weights[ci])
                .items_center()
                .gap(4.0)
                .px(cell_px)
                .py(cell_py + 1.0),
        );
        if let Some(fixed_w) = c.width {
            h_cell = h_cell.w(fixed_w).grow(0.0).shrink();
        }
        h_cell = h_cell.child(
            text(c.label.clone())
                .font(head_font)
                .color(if is_sorted {
                    ctx.t.text_base
                } else {
                    ctx.t.text_muted
                })
                .truncate()
                .min_w(0.0),
        );
        if is_sorted {
            h_cell = h_cell.child(
                icon(&base::icons::CHEVRON_DOWN, 11.0)
                    .rotate(if sort_desc { 0.0 } else { std::f32::consts::PI })
                    .color(ctx.t.accent)
                    .a11y_hidden(),
            );
        }
        if c.sortable
            && let Some(handler) = &sort_handler
        {
            let bk = ctx.block_key.to_owned();
            let h = handler.clone();
            let ck = c.key.clone();
            let dir_hint = if !is_sorted {
                "Sort ascending"
            } else if sort_desc {
                "Clear sort"
            } else {
                "Sort descending"
            };
            h_cell = h_cell
                .key(format!("{el_key}:th:{ci}"))
                .role("button")
                .label(format!("{} — {dir_hint}", c.label))
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover_fill(ctx.t.hover)
                .on_press(move |s: &mut AppState| {
                    s.chat_ui.genui.dispatch(&bk, &h, json!(ck));
                });
        }
        header_row = header_row.child(h_cell);
    }

    let total_filtered = order.len();
    let (page_count, current_page, page_start, page_end) = match page_size {
        Some(ps) if total_filtered > ps => {
            let pages = total_filtered.div_ceil(ps);
            let pg = requested_page.min(pages - 1);
            let start = pg * ps;
            let end = (start + ps).min(total_filtered);
            (pages, pg, start, end)
        }
        _ => (1, 0, 0, total_filtered),
    };
    let visible_order = &order[page_start..page_end];

    let mut table_col = col().w_frac(0.999_999).min_w(min_table_w).child(header_row);
    if visible_order.is_empty() {
        let msg = if !needle.is_empty() && !capped_rows.is_empty() {
            "No matching rows"
        } else {
            empty_text
        };
        table_col = table_col.child(base::hairline(ctx.t)).child(
            row()
                .w_full()
                .justify_center()
                .padding(layout::SPACE_LG)
                .child(
                    text(msg.to_owned())
                        .font(ctx.t.ui_small)
                        .color(ctx.t.text_muted),
                ),
        );
    } else {
        for (vis_idx, &orig_idx) in visible_order.iter().enumerate() {
            let row_val = &capped_rows[orig_idx];
            table_col = table_col.child(base::hairline(ctx.t));
            let row_tone = row_val
                .as_object()
                .and_then(|m| m.get("_tone").or_else(|| m.get("tone")))
                .and_then(Value::as_str)
                .map(|s| tone_for_opt(Some(s)))
                .filter(|t| *t != Tone::Neutral);
            let row_bg = if let Some(rt) = row_tone {
                ctx.k
                    .alpha(rt.ink(ctx.t), if ctx.t.dark { 0.08 } else { 0.05 })
            } else if striped && vis_idx % 2 == 1 {
                ctx.k.alpha(ctx.t.fill_soft, 0.55)
            } else {
                Color::TRANSPARENT
            };
            let mut r = row()
                .key(format!("{el_key}:tr:{orig_idx}"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .fill(row_bg);
            for (ci, c) in cols.iter().enumerate() {
                let cell = resolve_cell(cell_raw_value(row_val, &c.key, ci), c);
                let text_align = match cell.align {
                    CellAlign::Left => Align::Start,
                    CellAlign::Center => Align::Center,
                    CellAlign::Right => Align::End,
                };
                let justify = |el_node: El| match cell.align {
                    CellAlign::Left => el_node.justify_start(),
                    CellAlign::Center => el_node.justify_center(),
                    CellAlign::Right => el_node.justify_end(),
                };
                let mut td = justify(
                    row()
                        .w(0.0)
                        .min_w(col_mins[ci])
                        .grow(col_weights[ci])
                        .items_center()
                        .px(cell_px)
                        .py(cell_py),
                );
                if let Some(fixed_w) = c.width {
                    td = td.w(fixed_w).grow(0.0).shrink();
                }
                if cell.badge {
                    let badge_el = match cell.tone {
                        Some(t) => base::status_badge(ctx.k, ctx.t, cell.text, t),
                        None => base::soft_badge(ctx.k, ctx.t, cell.text),
                    };
                    td = td.child(badge_el);
                } else {
                    let mut font = if cell.mono {
                        TextStyle {
                            size: (row_font.size * 0.92).max(10.5),
                            line_height: row_font.line_height,
                            features: "'tnum' 1",
                            ..ctx.t.code
                        }
                    } else {
                        row_font
                    };
                    if cell.tone.is_some() {
                        font.weight = 550.0;
                    }
                    let ink = cell.tone.map_or(ctx.t.text_base, |t| t.ink(ctx.t));
                    td = td.child(
                        text(cell.text)
                            .font(font)
                            .color(ink)
                            .align(text_align)
                            .wrap()
                            .min_w(0.0)
                            .grow(1.0),
                    );
                }
                r = r.child(td);
            }
            if let Some(handler) = &row_click_handler {
                let bk = ctx.block_key.to_owned();
                let h = handler.clone();
                let first_label =
                    resolve_cell(cell_raw_value(row_val, &cols[0].key, 0), &cols[0]).text;
                r = r
                    .role("button")
                    .label(first_label)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .hover_fill(ctx.t.hover)
                    .on_press(move |s: &mut AppState| {
                        s.chat_ui.genui.dispatch(&bk, &h, json!(orig_idx));
                    });
            }
            table_col = table_col.child(r);
        }
    }

    let scroller = col()
        .w_full()
        .min_w(0.0)
        .scroll_x()
        .scroll_x_wheel(true)
        .scroll_edge_fade(20.0)
        .child(table_col);
    let mut frame = col()
        .w_full()
        .min_w(0.0)
        .radius(layout::RADIUS_MD)
        .fill(ctx.t.panel_bg)
        .border(1.0, ctx.t.border_muted)
        .border_layout()
        .clip_rounded(layout::RADIUS_MD)
        .child(scroller);
    if page_count > 1 {
        let on_page = handlers.get("onPage").cloned();
        let can_prev = current_page > 0;
        let can_next = current_page + 1 < page_count;
        let mut prev_btn = base::quiet_button("Prev")
            .control_size(ControlSize::Small)
            .disabled(!can_prev);
        let mut next_btn = base::quiet_button("Next")
            .control_size(ControlSize::Small)
            .disabled(!can_next);
        if let Some(h) = on_page {
            let bk1 = ctx.block_key.to_owned();
            let h1 = h.clone();
            let prev_idx = current_page.saturating_sub(1);
            prev_btn = prev_btn.on_press(move |s: &mut AppState, _tx: &mut Tx| {
                s.chat_ui.genui.dispatch(&bk1, &h1, json!(prev_idx));
            });
            let bk2 = ctx.block_key.to_owned();
            let next_idx = (current_page + 1).min(page_count - 1);
            next_btn = next_btn.on_press(move |s: &mut AppState, _tx: &mut Tx| {
                s.chat_ui.genui.dispatch(&bk2, &h, json!(next_idx));
            });
        }
        let summary = format!("{}–{} of {}", page_start + 1, page_end, total_filtered);
        frame = frame.child(base::hairline(ctx.t)).child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(layout::SPACE_MD)
                .py(layout::SPACE_XS)
                .child(
                    text(summary)
                        .font(TextStyle {
                            features: "'tnum' 1",
                            ..ctx.t.caption
                        })
                        .color(ctx.t.text_muted),
                )
                .child(
                    row()
                        .items_center()
                        .gap(4.0)
                        .child(prev_btn.build(ctx.k).key(format!("{el_key}:prev")))
                        .child(next_btn.build(ctx.k).key(format!("{el_key}:next"))),
                ),
        );
    }
    if !searchable && !copy_csv {
        return frame;
    }
    let mut toolbar = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(layout::SPACE_SM);
    if searchable {
        let field_key = format!("{el_key}:search");
        let mut display_edit = ctx.inputs.get(&field_key).cloned().unwrap_or_default();
        if !display_edit.focused && display_edit.text != query {
            display_edit.replace_text(query);
        }
        let fk_edit = field_key.clone();
        let seed = query.to_owned();
        let mut field = rune_kit::TextInput::new(&display_edit)
            .label(search_placeholder)
            .placeholder(search_placeholder)
            .on_edit(move |s: &mut AppState| s.chat_ui.genui_input_mut(&fk_edit, &seed));
        if let Some(h) = handlers.get("onSearch").cloned() {
            let bk = ctx.block_key.to_owned();
            let fk = field_key.clone();
            field = field.on_change(move |s: &mut AppState, _tx: &mut Tx| {
                let txt = s
                    .chat_ui
                    .genui_inputs
                    .get(&fk)
                    .map(|e| e.text.clone())
                    .unwrap_or_default();
                s.chat_ui.sync_genui_inputs_snapshot();
                s.chat_ui.genui.dispatch(&bk, &h, json!(txt));
            });
        } else {
            field = field.on_change(move |s: &mut AppState, _tx: &mut Tx| {
                s.chat_ui.sync_genui_inputs_snapshot();
            });
        }
        toolbar = toolbar.child(
            col()
                .grow(1.0)
                .min_w(140.0)
                .max_w(300.0)
                .child(base::FilledInput::new(field, &display_edit).build(ctx.k, ctx.t)),
        );
    }
    toolbar = toolbar.child(el().grow(1.0).min_w(0.0));
    if copy_csv {
        let csv_escape = |s: &str| {
            if s.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_owned()
            }
        };
        let mut csv = String::new();
        for (ci, c) in cols.iter().enumerate() {
            if ci > 0 {
                csv.push(',');
            }
            csv.push_str(&csv_escape(&c.label));
        }
        for &orig_idx in &order {
            csv.push('\n');
            for (ci, c) in cols.iter().enumerate() {
                if ci > 0 {
                    csv.push(',');
                }
                let val = resolve_cell(cell_raw_value(&capped_rows[orig_idx], &c.key, ci), c).text;
                csv.push_str(&csv_escape(if val == "—" { "" } else { &val }));
            }
        }
        let copy_key = format!("{el_key}:csv");
        let copied = ctx.is_copied(&copy_key);
        let on_copy = ctx.on_copy.clone();
        let ck = copy_key.clone();
        toolbar = toolbar.child(
            Button::new(if copied { "Copied" } else { "Copy CSV" })
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .icon(if copied {
                    ctx.k.glyph.check
                } else {
                    ctx.k.glyph.copy
                })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    tx.copy(csv.clone());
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
    col()
        .w_full()
        .min_w(0.0)
        .gap(layout::SPACE_SM)
        .child(toolbar)
        .child(frame)
}

pub(super) fn render_code_block(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    children: &[UiNode],
) -> El {
    let raw = props
        .get("code")
        .or_else(|| props.get("source"))
        .or_else(|| props.get("value"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| collect_inline_text(children));
    let code = raw.trim_end_matches('\n').to_owned();
    let lang = prop_nonempty(props, "language")
        .or_else(|| prop_nonempty(props, "lang"))
        .or_else(|| {
            prop_nonempty(props, "filename")
                .or_else(|| prop_nonempty(props, "title"))
                .and_then(|name| {
                    lang_for_path(name).or_else(|| lang_for_path(&name.to_ascii_lowercase()))
                })
        });
    let header_label = prop_nonempty(props, "title")
        .or_else(|| prop_nonempty(props, "filename"))
        .or(lang)
        .unwrap_or("code");
    let copyable = prop_bool(props, "copyable").unwrap_or(true);
    let wrap = prop_bool(props, "wrap").unwrap_or(false);
    let line_numbers = prop_bool(props, "lineNumbers").unwrap_or(false);
    let max_h = prop_f64(props, "maxHeight").map(|h| (h as f32).clamp(60.0, 640.0));

    let highlights = Highlighter::builtin().highlight(lang, &code);
    let spans = SyntaxTheme::from_kit(ctx.k).spans(&highlights, 0);

    let mut header = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .pl(12.0)
        .pr(6.0)
        .py(4.0)
        .child(
            text(header_label.to_owned())
                .font(ctx.k.ty.mono)
                .color(ctx.t.text_muted)
                .min_w(0.0)
                .grow(1.0)
                .shrink()
                .truncate(),
        );
    if copyable {
        let copy_key = format!("{el_key}:copy");
        let copied = ctx.is_copied(&copy_key);
        let on_copy = ctx.on_copy.clone();
        let payload = code.clone();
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
                    tx.copy(payload.clone());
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

    let line_count = code.bytes().filter(|&b| b == b'\n').count() + 1;
    let mut code_el = rich(code, spans)
        .font(ctx.t.code)
        .color(ctx.t.text_base)
        .selectable(true);
    if wrap {
        code_el = code_el.wrap_anywhere();
    }
    let body = if line_numbers && !wrap {
        let digits = line_count.to_string().len();
        let mut nums = String::with_capacity((digits + 1) * line_count);
        for n in 1..=line_count {
            if n > 1 {
                nums.push('\n');
            }
            let _ = write!(nums, "{n:digits$}");
        }
        row()
            .padding(12.0)
            .items_start()
            .gap(12.0)
            .min_w(0.0)
            .child(
                text(nums)
                    .font(TextStyle {
                        features: "'tnum' 1",
                        ..ctx.t.code
                    })
                    .color(ctx.t.text_faint)
                    .shrink()
                    .a11y_hidden(),
            )
            .child(code_el)
    } else {
        col().padding(12.0).min_w(0.0).child(code_el)
    };
    let mut viewport = col().w_full().min_w(0.0);
    viewport = match (wrap, max_h) {
        (true, Some(h)) => viewport.max_h(h).scroll(ScrollSpec::default()),
        (true, None) => viewport,
        (false, Some(h)) => viewport.max_h(h).scroll_xy(),
        (false, None) => viewport.scroll_x().scroll_x_wheel(true),
    };
    col()
        .w_full()
        .min_w(0.0)
        .radius(layout::RADIUS_MD)
        .fill(ctx.t.code_bg)
        .border(1.0, ctx.t.border_muted)
        .border_layout()
        .clip_rounded(layout::RADIUS_MD)
        .child(header)
        .child(base::hairline(ctx.t))
        .child(viewport.child(body))
}

struct ParsedOption {
    label: String,
    value: Value,
    description: Option<String>,
    count: Option<String>,
    tone: Option<Tone>,
    disabled: bool,
}

fn parse_options(props: &Map<String, Value>, limit: usize) -> Vec<ParsedOption> {
    let mut out = Vec::new();
    let Some(arr) = props.get("options").and_then(Value::as_array) else {
        return out;
    };
    for opt in arr.iter().take(limit) {
        match opt {
            Value::String(s) => out.push(ParsedOption {
                label: s.clone(),
                value: Value::String(s.clone()),
                description: None,
                count: None,
                tone: None,
                disabled: false,
            }),
            Value::Number(n) => out.push(ParsedOption {
                label: n.to_string(),
                value: Value::Number(n.clone()),
                description: None,
                count: None,
                tone: None,
                disabled: false,
            }),
            Value::Object(map) => {
                let lbl = map
                    .get("label")
                    .or_else(|| map.get("title"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| map.get("value").map(value_to_text))
                    .unwrap_or_else(|| "Option".to_owned());
                let val = map
                    .get("value")
                    .cloned()
                    .unwrap_or_else(|| Value::String(lbl.clone()));
                let description = map
                    .get("description")
                    .or_else(|| map.get("hint"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let count = map
                    .get("count")
                    .map(value_to_text)
                    .filter(|s| !s.is_empty());
                let tone = map
                    .get("tone")
                    .and_then(Value::as_str)
                    .map(|s| tone_for_opt(Some(s)))
                    .filter(|t| *t != Tone::Neutral);
                let disabled = map
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                out.push(ParsedOption {
                    label: lbl,
                    value: val,
                    description,
                    count,
                    tone,
                    disabled,
                });
            }
            _ => {}
        }
    }
    out
}

fn values_match(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    match (a.as_str(), b.as_str()) {
        (Some(sa), Some(sb)) => sa == sb,
        _ => {
            let as_s = a
                .as_str()
                .map(str::to_owned)
                .or_else(|| a.as_i64().map(|n| n.to_string()));
            let bs_s = b
                .as_str()
                .map(str::to_owned)
                .or_else(|| b.as_i64().map(|n| n.to_string()));
            as_s.is_some() && as_s == bs_s
        }
    }
}

pub(super) fn render_select(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let options = parse_options(props, MAX_SELECT_OPTIONS);
    let label = prop_nonempty(props, "label");
    let placeholder = prop_nonempty(props, "placeholder").unwrap_or("Select…");
    let disabled = prop_bool(props, "disabled").unwrap_or(false) || options.is_empty();
    let width = prop_f64(props, "width").map(|w| (w as f32).clamp(120.0, 480.0));
    let current = props.get("value");
    let selected_index = current
        .filter(|v| !v.is_null())
        .and_then(|cur| options.iter().position(|o| values_match(&o.value, cur)));
    let selected_label = selected_index.map(|i| options[i].label.clone());
    let anchor_key = format!("{el_key}:trigger");
    let is_open = ctx.open_select_key.as_deref() == Some(anchor_key.as_str());

    let handler = handlers
        .get("onChange")
        .or_else(|| handlers.get("onSelect"))
        .or_else(|| handlers.get("onPick"))
        .cloned();
    let popover_opts: Vec<GenUiSelectOption> = options
        .iter()
        .map(|o| GenUiSelectOption {
            label: o.label.clone(),
            value: o.value.clone(),
            description: o.description.clone(),
            disabled: o.disabled,
        })
        .collect();
    let highlighted_index = selected_index
        .filter(|&i| popover_opts.get(i).is_some_and(|o| !o.disabled))
        .or_else(|| popover_opts.iter().position(|o| !o.disabled))
        .unwrap_or(0);
    let popover = GenUiSelectPopover {
        anchor_key: anchor_key.clone(),
        block_key: ctx.block_key.to_owned(),
        handler,
        options: popover_opts,
        selected_index,
        highlighted_index,
        width: width.unwrap_or(220.0),
    };
    let mut trigger = base::SelectTrigger::new(selected_label)
        .placeholder(placeholder)
        .label(label.unwrap_or(placeholder))
        .open(is_open)
        .disabled(disabled)
        .on_click_tx(move |s: &mut AppState, tx: &mut Tx| {
            let was_open =
                s.chat_ui.genui.open_select_key().as_deref() == Some(popover.anchor_key.as_str());
            s.chat_ui.genui.toggle_select(popover.clone());
            if !was_open {
                tx.focus("genui-select-listbox", false);
            }
        });
    if let Some(w) = width {
        trigger = trigger.width(w);
    }
    let mut trigger_el = trigger.build(ctx.k, ctx.t).key(anchor_key);
    if is_open {
        trigger_el = trigger_el.on_key(|s: &mut AppState, ev: &KeyEvent, _| {
            if ev.key == Key::Escape {
                s.chat_ui.genui.close_popovers()
            } else {
                s.chat_ui.genui.handle_select_key(ev)
            }
        });
    }
    if width.is_none() {
        trigger_el = trigger_el.min_w(160.0).max_w(360.0);
    }
    if let Some(l) = label {
        col()
            .min_w(0.0)
            .gap(4.0)
            .items_start()
            .child(
                text(l.to_owned())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_muted)
                    .wrap()
                    .a11y_hidden(),
            )
            .child(trigger_el)
    } else {
        trigger_el
    }
}

/// Renders the currently open GenUI `<Select>` dropdown into the chat overlay layer.
pub(crate) fn render_active_select_popover(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
) {
    let Some(pop) = s.chat_ui.genui.active_select() else {
        return;
    };
    overlays.push(
        scrim("genui-select-scrim", |s: &mut AppState| {
            s.chat_ui.genui.close_select();
        })
        .transition(rune::Transition::none()),
    );
    let mut list = col()
        .key("genui-select-listbox")
        .role("listbox")
        .focusable(true)
        .on_key(|s: &mut AppState, ev: &KeyEvent, _| {
            if ev.key == Key::Escape {
                s.chat_ui.genui.close_popovers()
            } else {
                s.chat_ui.genui.handle_select_key(ev)
            }
        })
        .min_w(pop.width.clamp(160.0, 320.0))
        .max_w(340.0)
        .max_h(280.0)
        .scroll(ScrollSpec::default())
        .padding(4.0)
        .gap(2.0);
    for (idx, opt) in pop.options.iter().enumerate() {
        let selected = pop.selected_index == Some(idx);
        let highlighted = !opt.disabled && pop.highlighted_index == idx;
        let labels = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                text(opt.label.clone())
                    .font(t.body)
                    .color(if opt.disabled {
                        t.text_faint
                    } else {
                        t.text_base
                    })
                    .wrap(),
            )
            .children(
                opt.description
                    .as_ref()
                    .map(|d| text(d.clone()).font(t.caption).color(t.text_muted).wrap()),
            );
        let mut item = row()
            .key(format!("genui-select-opt:{idx}"))
            .role("option")
            .label(opt.label.clone())
            .checked(selected)
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .px(8.0)
            .py(6.0)
            .radius(layout::RADIUS_SM)
            .fill(if selected {
                t.accent_soft
            } else if highlighted {
                t.hover
            } else {
                Color::TRANSPARENT
            })
            .focusable(!opt.disabled)
            .cursor(if opt.disabled {
                Cursor::Default
            } else {
                Cursor::Pointer
            })
            .child(labels)
            .child(if selected {
                icon(k.glyph.check, layout::ICON_SM)
                    .color(t.accent)
                    .shrink()
                    .a11y_hidden()
            } else {
                el().size(layout::ICON_SM, layout::ICON_SM)
                    .shrink()
                    .a11y_hidden()
            });
        if !opt.disabled {
            let bk = pop.block_key.clone();
            let handler = pop.handler.clone();
            let val = opt.value.clone();
            item = item.hover_fill(t.hover).on_press(move |s: &mut AppState| {
                s.chat_ui.genui.close_select();
                if let Some(h) = &handler {
                    s.chat_ui.genui.dispatch(&bk, h, val.clone());
                }
            });
        }
        list = list.child(item);
    }
    let surface = base::popover_surface(k, t, list);
    overlays.push(s.motion_tokens().anchored_popover(
        surface,
        &pop.anchor_key,
        Placement::BottomStart,
        6.0,
    ));
}

pub(super) fn render_chips(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let options = parse_options(props, MAX_CHIP_OPTIONS);
    if options.is_empty() {
        return row();
    }
    let label = prop_nonempty(props, "label");
    let multiple = prop_bool(props, "multiple").unwrap_or(true);
    let clearable = prop_bool(props, "clearable")
        .or_else(|| prop_bool(props, "allowEmpty"))
        .unwrap_or(false);
    let group_disabled = prop_bool(props, "disabled").unwrap_or(false);
    let group_tone = prop_nonempty(props, "tone")
        .map(|s| tone_for_opt(Some(s)))
        .filter(|t| *t != Tone::Neutral);
    let current = props.get("value");
    let selected_vec: Vec<Value> = if multiple {
        current
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    } else {
        current
            .filter(|v| !v.is_null())
            .cloned()
            .into_iter()
            .collect()
    };
    let handler = handlers
        .get("onChange")
        .or_else(|| handlers.get("onSelect"))
        .or_else(|| handlers.get("onPick"))
        .cloned();

    let mut chips_row = row().w_full().min_w(0.0).flex_wrap().gap(6.0);
    for (idx, opt) in options.into_iter().enumerate() {
        let selected = selected_vec.iter().any(|v| values_match(v, &opt.value));
        let disabled = group_disabled || opt.disabled;
        let tone = opt.tone.or(group_tone).unwrap_or(Tone::Accent);
        let (fill, border, ink) = if selected {
            (
                tone.fill(ctx.k, ctx.t),
                ctx.k.alpha(tone.ink(ctx.t), 0.55),
                tone.ink(ctx.t),
            )
        } else {
            (
                ctx.t.fill_soft,
                ctx.t.border_muted,
                if disabled {
                    ctx.t.text_faint
                } else {
                    ctx.t.text_base
                },
            )
        };
        let mut chip = row()
            .key(format!("{el_key}:chip:{idx}"))
            .role("button")
            .label(opt.label.clone())
            .checked(selected)
            .items_center()
            .gap(5.0)
            .px(10.0)
            .py(5.0)
            .radius(999.0)
            .fill(fill)
            .border(1.0, border)
            .shrink()
            .focusable(!disabled)
            .cursor(if disabled {
                Cursor::Default
            } else {
                Cursor::Pointer
            });
        if multiple && selected {
            chip = chip.child(
                icon(ctx.k.glyph.check, 12.0)
                    .color(ink)
                    .shrink()
                    .a11y_hidden(),
            );
        }
        chip = chip.child(
            text(opt.label)
                .font(TextStyle {
                    weight: if selected { 550.0 } else { 450.0 },
                    ..ctx.t.ui_small
                })
                .color(ink)
                .a11y_hidden(),
        );
        if let Some(cnt) = opt.count {
            chip = chip.child(
                text(cnt)
                    .font(TextStyle {
                        features: "'tnum' 1",
                        ..ctx.t.caption
                    })
                    .color(if selected { ink } else { ctx.t.text_muted })
                    .a11y_hidden(),
            );
        }
        if !disabled && let Some(h) = &handler {
            let next_payload = if multiple {
                let mut next: Vec<Value> = selected_vec
                    .iter()
                    .filter(|v| !values_match(v, &opt.value))
                    .cloned()
                    .collect();
                if !selected {
                    next.push(opt.value.clone());
                }
                Value::Array(next)
            } else if selected && clearable {
                Value::Null
            } else {
                opt.value.clone()
            };
            let bk = ctx.block_key.to_owned();
            let h = h.clone();
            chip = chip
                .hover_border(if selected {
                    tone.ink(ctx.t)
                } else {
                    ctx.t.border_strong
                })
                .on_press(move |s: &mut AppState| {
                    s.chat_ui.genui.dispatch(&bk, &h, next_payload.clone());
                });
            if !selected {
                chip = chip.hover_fill(ctx.t.hover);
            }
        }
        chips_row = chips_row.child(chip);
    }
    if let Some(l) = label {
        col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text(l.to_owned())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_muted)
                    .wrap(),
            )
            .child(chips_row)
    } else {
        chips_row
    }
}

pub(super) fn render_text_area(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let field_key = format!("{el_key}:textarea");
    let prop_value = prop_display(props, "value").unwrap_or_default();
    let placeholder = prop_str(props, "placeholder").unwrap_or("").to_owned();
    let label = prop_nonempty(props, "label").map(str::to_owned);
    let rows = prop_f64(props, "rows")
        .map(|r| (r.round() as usize).clamp(2, 14))
        .unwrap_or(3);
    let disabled = prop_bool(props, "disabled").unwrap_or(false);

    let mut display_edit = ctx.inputs.get(&field_key).cloned().unwrap_or_default();
    if !display_edit.focused && display_edit.text != prop_value {
        display_edit.replace_text(&prop_value);
    }
    let fk_edit = field_key.clone();
    let seed_val = prop_value.clone();
    let mut area = TextArea::new(&display_edit)
        .label(label.clone().unwrap_or_else(|| {
            if placeholder.is_empty() {
                "Text area".to_owned()
            } else {
                placeholder.clone()
            }
        }))
        .placeholder(placeholder)
        .rows(rows)
        .disabled(disabled)
        .on_edit(move |s: &mut AppState| s.chat_ui.genui_input_mut(&fk_edit, &seed_val));
    if let Some(handler) = handlers.get("onChange").cloned() {
        let bk = ctx.block_key.to_owned();
        let fk = field_key.clone();
        area = area.on_change(move |s: &mut AppState, _tx: &mut Tx| {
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
        area = area.on_change(move |s: &mut AppState, _tx: &mut Tx| {
            s.chat_ui.sync_genui_inputs_snapshot();
        });
    }
    let field = base::filled_text_area(area, &display_edit, ctx.k, ctx.t);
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

pub(super) fn render_radio_group(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let options = parse_options(props, 24);
    if options.is_empty() {
        return col();
    }
    let label = prop_nonempty(props, "label");
    let description = prop_nonempty(props, "description");
    let horizontal = prop_str(props, "orientation")
        .or_else(|| prop_str(props, "direction"))
        .is_some_and(|s| s.eq_ignore_ascii_case("horizontal") || s.eq_ignore_ascii_case("row"));
    let disabled = prop_bool(props, "disabled").unwrap_or(false);
    let current = props.get("value");
    let handler = handlers
        .get("onChange")
        .or_else(|| handlers.get("onSelect"))
        .cloned();

    let mut group = RadioGroup::new()
        .key(format!("{el_key}:radio"))
        .disabled(disabled)
        .gap(if horizontal { 14.0 } else { 8.0 });
    if horizontal {
        group = group.horizontal();
    }
    if let Some(l) = label {
        group = group.label(l);
    }
    if let Some(d) = description {
        group = group.description(d);
    }
    for (idx, opt) in options.into_iter().enumerate() {
        let checked = current.is_some_and(|cur| !cur.is_null() && values_match(cur, &opt.value));
        let mut item = RadioItem::new(opt.label, checked).key(format!("{el_key}:radio:{idx}"));
        if let Some(d) = opt.description {
            item = item.description(d);
        }
        if opt.disabled {
            item = item.aria_disabled(true);
        }
        if !disabled
            && !opt.disabled
            && let Some(h) = &handler
        {
            let bk = ctx.block_key.to_owned();
            let h = h.clone();
            let val = opt.value.clone();
            item = item.on_select(move |s: &mut AppState| {
                s.chat_ui.genui.dispatch(&bk, &h, val.clone());
            });
        }
        group = group.item(item);
    }
    group.build(ctx.k)
}

pub(super) fn render_range_slider(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let min = prop_f64(props, "min").unwrap_or(0.0);
    let max = prop_f64(props, "max").unwrap_or(100.0).max(min + 0.0001);
    let step = prop_f64(props, "step").unwrap_or(1.0).max(0.0);
    let min_gap = prop_f64(props, "minGap").unwrap_or(0.0).max(0.0);
    let (raw_lo, raw_hi) = props
        .get("value")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 2)
        .and_then(|a| Some((a[0].as_f64()?, a[1].as_f64()?)))
        .filter(|(a, b)| a.is_finite() && b.is_finite())
        .unwrap_or((min, max));
    let low = raw_lo.clamp(min, max);
    let high = raw_hi.clamp(low, max);
    let label = prop_nonempty(props, "label");
    let unit = prop_nonempty(props, "unit").unwrap_or("");
    let fmt_val = |v: f64| {
        if unit.is_empty() {
            format_number(v)
        } else {
            format!("{} {unit}", format_number(v))
        }
    };
    let value_text = prop_nonempty(props, "valueText")
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{} – {}", fmt_val(low), fmt_val(high)));
    let show_value = prop_bool(props, "showValue").unwrap_or(label.is_some());
    let disabled = prop_bool(props, "disabled").unwrap_or(false);

    let mut slider = RangeSlider::new(format!("{el_key}:range"), low as f32, high as f32)
        .range(min as f32..=max as f32)
        .min_gap(min_gap as f32)
        .disabled(disabled)
        .low_label(label.map_or_else(|| "Minimum".to_owned(), |l| format!("{l} minimum")))
        .high_label(label.map_or_else(|| "Maximum".to_owned(), |l| format!("{l} maximum")))
        .low_value_text(fmt_val(low))
        .high_value_text(fmt_val(high));
    if let Some(l) = label {
        slider = slider.label(l).hide_label();
    }
    if step > 0.0 {
        slider = slider.step(step as f32);
    }
    if let Some(handler) = handlers.get("onChange").cloned() {
        let bk = ctx.block_key.to_owned();
        slider = slider.on_change(move |s: &mut AppState, handle, val, _done| {
            let v = round_to_step(f64::from(val), min, max, step);
            let pair = match handle {
                RangeHandle::Low => [v.min(high), high],
                RangeHandle::High => [low, v.max(low)],
            };
            s.chat_ui.genui.dispatch(&bk, &handler, json!(pair));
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
    stack.child(slider.build(ctx.k).w_full())
}

fn star_canvas(fill_frac: f32, size: f32, active: Color, empty: Color) -> El {
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new().view_box(w, h);
        let cx = w * 0.5;
        let cy = h * 0.52;
        let outer = w.min(h) * 0.46;
        let inner = outer * 0.42;
        let mut pts = Vec::with_capacity(10);
        for i in 0..10 {
            let angle = -FRAC_PI_2 + i as f32 * PI / 5.0;
            let r = if i % 2 == 0 { outer } else { inner };
            pts.push([cx + r * angle.cos(), cy + r * angle.sin()]);
        }
        shape = shape.fill(pts.clone(), empty);
        if fill_frac >= 0.75 {
            shape = shape.fill(pts, active);
        } else if fill_frac >= 0.25 {
            // Left half star (top vertex, counter-clockwise to bottom-inner vertex, then center).
            let half = vec![pts[0], pts[5], pts[6], pts[7], pts[8], pts[9]];
            shape = shape.fill(half, active);
        }
        shape
    })
    .size(size, size)
    .shrink()
    .a11y_hidden()
}

pub(super) fn render_rating(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
) -> El {
    let max = prop_f64(props, "max")
        .map(|n| (n.round() as usize).clamp(1, 10))
        .unwrap_or(5);
    let value = prop_f64(props, "value")
        .unwrap_or(0.0)
        .clamp(0.0, max as f64);
    let read_only = prop_bool(props, "readOnly").unwrap_or(false);
    let size = prop_f64(props, "size")
        .map(|s| (s as f32).clamp(12.0, 32.0))
        .unwrap_or(18.0);
    let label = prop_nonempty(props, "label");
    let show_value = prop_bool(props, "showValue").unwrap_or(false);
    let active_color = prop_nonempty(props, "tone")
        .map(|s| tone_for_opt(Some(s)))
        .filter(|t| *t != Tone::Neutral)
        .map_or(ctx.t.warning, |t| t.ink(ctx.t));
    let empty_color = ctx.t.border_strong;
    let handler = handlers
        .get("onChange")
        .or_else(|| handlers.get("onSelect"))
        .cloned();

    let mut stars = row().items_center().gap(2.0).shrink();
    for i in 1..=max {
        let frac = ((value - (i - 1) as f64) as f32).clamp(0.0, 1.0);
        let glyph = star_canvas(frac, size, active_color, empty_color);
        if !read_only && let Some(h) = &handler {
            let bk = ctx.block_key.to_owned();
            let h = h.clone();
            stars = stars.child(
                row()
                    .key(format!("{el_key}:star:{i}"))
                    .role("button")
                    .label(format!("{i} of {max} stars"))
                    .padding(2.0)
                    .radius(layout::RADIUS_XS)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .hover_fill(ctx.t.hover)
                    .on_press(move |s: &mut AppState| {
                        s.chat_ui.genui.dispatch(&bk, &h, json!(i));
                    })
                    .child(glyph),
            );
        } else {
            stars = stars.child(el().padding(1.0).child(glyph));
        }
    }
    if show_value {
        stars = stars.child(
            text(format!("{}/{max}", format_number(value)))
                .font(TextStyle {
                    features: "'tnum' 1",
                    ..ctx.t.ui_small
                })
                .color(ctx.t.text_muted)
                .pl(6.0),
        );
    }
    if let Some(l) = label {
        col()
            .min_w(0.0)
            .gap(4.0)
            .items_start()
            .child(
                text(l.to_owned())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_muted)
                    .wrap(),
            )
            .child(stars)
    } else {
        stars
    }
}

fn parse_iso_date(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").ok()
}

fn parse_year_month(raw: &str) -> Option<(i32, u32)> {
    let mut parts = raw.trim().split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    (1..=12).contains(&m).then_some((y, m))
}

fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = (total.rem_euclid(12) + 1) as u32;
    (ny, nm)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = shift_month(year, month, 1);
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid month start");
    let next = NaiveDate::from_ymd_opt(ny, nm, 1).expect("valid next month start");
    (next - first).num_days() as u32
}

fn month_name(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

#[allow(clippy::too_many_arguments)]
fn build_calendar_grid(
    k: &Kit,
    t: &ThemeTokens,
    key_prefix: &str,
    block_key: &str,
    year: i32,
    month: u32,
    selected: Option<NaiveDate>,
    min_date: Option<NaiveDate>,
    max_date: Option<NaiveDate>,
    clearable: bool,
    on_change: Option<String>,
    on_navigate: Option<String>,
    is_popover: bool,
) -> El {
    let today = Local::now().date_naive();
    let (py, pm) = shift_month(year, month, -1);
    let (ny, nm) = shift_month(year, month, 1);
    let nav_btn = |id: &str, label: &str, rotate: f32, target_y: i32, target_m: u32| {
        let bk = block_key.to_owned();
        let nav_h = on_navigate.clone();
        row()
            .key(format!("{key_prefix}:{id}"))
            .size(26.0, 26.0)
            .radius(layout::RADIUS_SM)
            .center()
            .role("button")
            .label(label.to_owned())
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover_fill(t.hover)
            .on_press(move |s: &mut AppState| {
                if is_popover {
                    s.chat_ui.genui.set_date_picker_month(target_y, target_m);
                }
                if let Some(h) = &nav_h {
                    s.chat_ui
                        .genui
                        .dispatch(&bk, h, json!(format!("{target_y:04}-{target_m:02}")));
                }
            })
            .child(
                icon(&base::icons::CHEVRON_RIGHT, 13.0)
                    .rotate(rotate)
                    .color(t.text_muted)
                    .a11y_hidden(),
            )
    };
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .pb(4.0)
        .child(nav_btn("prev-mo", "Previous month", PI, py, pm))
        .child(
            text(format!("{} {year}", month_name(month)))
                .font(TextStyle {
                    weight: 600.0,
                    ..t.ui_small
                })
                .color(t.text_base),
        )
        .child(nav_btn("next-mo", "Next month", 0.0, ny, nm));

    let mut weekdays = row().w_full().pb(2.0);
    for wd in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
        weekdays = weekdays.child(
            el().grow(1.0)
                .h(22.0)
                .center()
                .child(text(wd).font(t.caption).color(t.text_faint).a11y_hidden()),
        );
    }

    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid month start");
    let lead = first.weekday().num_days_from_monday() as usize;
    let total_days = days_in_month(year, month);
    let mut grid = col().w_full().gap(2.0);
    let mut day_num: i32 = 1 - lead as i32;
    for week in 0..6 {
        if day_num > total_days as i32 {
            break;
        }
        let mut wk = row()
            .key(format!("{key_prefix}:wk:{week}"))
            .w_full()
            .gap(2.0);
        for _ in 0..7 {
            if day_num >= 1 && day_num <= total_days as i32 {
                let d = day_num as u32;
                let date = NaiveDate::from_ymd_opt(year, month, d).expect("valid day");
                let iso = date.format("%Y-%m-%d").to_string();
                let is_selected = selected == Some(date);
                let is_today = today == date;
                let disabled =
                    min_date.is_some_and(|m| date < m) || max_date.is_some_and(|m| date > m);
                let mut cell = el()
                    .key(format!("{key_prefix}:d:{iso}"))
                    .grow(1.0)
                    .h(28.0)
                    .radius(layout::RADIUS_SM)
                    .center()
                    .role("button")
                    .label(iso.clone())
                    .checked(is_selected)
                    .focusable(!disabled)
                    .cursor(if disabled {
                        Cursor::Default
                    } else {
                        Cursor::Pointer
                    })
                    .fill(if is_selected {
                        t.accent
                    } else {
                        Color::TRANSPARENT
                    })
                    .child(
                        text(d.to_string())
                            .font(TextStyle {
                                weight: if is_selected || is_today {
                                    600.0
                                } else {
                                    400.0
                                },
                                features: "'tnum' 1",
                                ..t.ui_small
                            })
                            .color(if is_selected {
                                t.panel_bg
                            } else if disabled {
                                t.text_faint
                            } else if is_today {
                                t.accent
                            } else {
                                t.text_base
                            })
                            .a11y_hidden(),
                    );
                if is_today && !is_selected {
                    cell = cell.border(1.0, k.alpha(t.accent, 0.45));
                }
                if !disabled {
                    if !is_selected {
                        cell = cell.hover_fill(t.hover);
                    }
                    let bk = block_key.to_owned();
                    let ch = on_change.clone();
                    cell = cell.on_press(move |s: &mut AppState| {
                        if is_popover {
                            s.chat_ui.genui.close_popovers();
                        }
                        if let Some(h) = &ch {
                            s.chat_ui.genui.dispatch(&bk, h, json!(iso));
                        }
                    });
                }
                wk = wk.child(cell);
            } else {
                wk = wk.child(el().grow(1.0).h(28.0));
            }
            day_num += 1;
        }
        grid = grid.child(wk);
    }

    let mut out = col()
        .w(248.0)
        .padding(layout::SPACE_SM)
        .gap(2.0)
        .child(header)
        .child(weekdays)
        .child(grid);

    let today_ok = min_date.is_none_or(|m| today >= m) && max_date.is_none_or(|m| today <= m);
    if today_ok || (clearable && selected.is_some()) {
        let mut footer = row().w_full().items_center().justify_between().pt(4.0);
        if today_ok {
            let bk = block_key.to_owned();
            let ch = on_change.clone();
            let iso = today.format("%Y-%m-%d").to_string();
            footer = footer.child(
                base::quiet_button("Today")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState, _tx: &mut Tx| {
                        if is_popover {
                            s.chat_ui.genui.close_popovers();
                        }
                        if let Some(h) = &ch {
                            s.chat_ui.genui.dispatch(&bk, h, json!(iso));
                        }
                    })
                    .build(k)
                    .key(format!("{key_prefix}:today")),
            );
        } else {
            footer = footer.child(el());
        }
        if clearable && selected.is_some() {
            let bk = block_key.to_owned();
            let ch = on_change;
            footer = footer.child(
                base::quiet_button("Clear")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState, _tx: &mut Tx| {
                        if is_popover {
                            s.chat_ui.genui.close_popovers();
                        }
                        if let Some(h) = &ch {
                            s.chat_ui.genui.dispatch(&bk, h, Value::Null);
                        }
                    })
                    .build(k)
                    .key(format!("{key_prefix}:clear")),
            );
        }
        out = out.child(base::hairline(t)).child(footer);
    }
    out
}

pub(super) fn render_date_control(
    ctx: &RenderCtx<'_>,
    el_key: &str,
    props: &Map<String, Value>,
    handlers: &BTreeMap<String, String>,
    default_inline: bool,
) -> El {
    let inline = prop_bool(props, "inline").unwrap_or(default_inline);
    let label = prop_nonempty(props, "label");
    let placeholder = prop_nonempty(props, "placeholder").unwrap_or("Pick a date…");
    let disabled = prop_bool(props, "disabled").unwrap_or(false);
    let clearable = prop_bool(props, "clearable").unwrap_or(false);
    let value_str = prop_nonempty(props, "value").map(str::to_owned);
    let selected = value_str.as_deref().and_then(parse_iso_date);
    let min_str = prop_nonempty(props, "min").map(str::to_owned);
    let max_str = prop_nonempty(props, "max").map(str::to_owned);
    let min_date = min_str.as_deref().and_then(parse_iso_date);
    let max_date = max_str.as_deref().and_then(parse_iso_date);
    let today = Local::now().date_naive();
    let (year, month) = prop_nonempty(props, "viewMonth")
        .and_then(parse_year_month)
        .or_else(|| selected.map(|d| (d.year(), d.month())))
        .unwrap_or((today.year(), today.month()));
    let on_change = handlers
        .get("onChange")
        .or_else(|| handlers.get("onSelect"))
        .cloned();
    let on_navigate = handlers.get("onNavigate").cloned();

    let control = if inline {
        base::content_card(
            ctx.t,
            build_calendar_grid(
                ctx.k,
                ctx.t,
                el_key,
                ctx.block_key,
                year,
                month,
                selected,
                min_date,
                max_date,
                clearable,
                on_change,
                on_navigate,
                false,
            ),
        )
        .w(250.0)
        .shrink()
    } else {
        let anchor_key = format!("{el_key}:date-trigger");
        let is_open = ctx.open_date_key.as_deref() == Some(anchor_key.as_str());
        let display = selected.map(|d| d.format("%b %-d, %Y").to_string());
        let popover = GenUiDatePopover {
            anchor_key: anchor_key.clone(),
            block_key: ctx.block_key.to_owned(),
            value: value_str,
            view_month: (year, month),
            min: min_str,
            max: max_str,
            clearable,
            on_change,
            on_navigate,
        };
        base::SelectTrigger::new(display)
            .leading_icon(&icons::CLOCK)
            .placeholder(placeholder)
            .label(label.unwrap_or(placeholder))
            .open(is_open)
            .disabled(disabled)
            .on_click(move |s: &mut AppState| {
                s.chat_ui.genui.toggle_date_picker(popover.clone());
            })
            .build(ctx.k, ctx.t)
            .key(anchor_key)
            .min_w(168.0)
    };
    if let Some(l) = label {
        col()
            .min_w(0.0)
            .gap(4.0)
            .items_start()
            .child(
                text(l.to_owned())
                    .font(ctx.t.ui_small)
                    .color(ctx.t.text_muted)
                    .wrap()
                    .a11y_hidden(),
            )
            .child(control)
    } else {
        control
    }
}

fn render_active_date_popover(s: &AppState, k: &Kit, t: &ThemeTokens, overlays: &mut Vec<El>) {
    let Some(pop) = s.chat_ui.genui.active_date_picker() else {
        return;
    };
    overlays.push(
        scrim("genui-date-scrim", |s: &mut AppState| {
            s.chat_ui.genui.close_popovers();
        })
        .transition(rune::Transition::none()),
    );
    let grid = build_calendar_grid(
        k,
        t,
        "genui-date-pop",
        &pop.block_key,
        pop.view_month.0,
        pop.view_month.1,
        pop.value.as_deref().and_then(parse_iso_date),
        pop.min.as_deref().and_then(parse_iso_date),
        pop.max.as_deref().and_then(parse_iso_date),
        pop.clearable,
        pop.on_change,
        pop.on_navigate,
        true,
    );
    let surface = base::popover_surface(k, t, grid);
    overlays.push(s.motion_tokens().anchored_popover(
        surface,
        &pop.anchor_key,
        Placement::BottomStart,
        6.0,
    ));
}

/// Renders any active GenUI `<Select>` or `<DatePicker>` popover into the chat overlay layer.
pub(crate) fn render_active_genui_popovers(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
) {
    render_active_select_popover(s, k, t, overlays);
    render_active_date_popover(s, k, t, overlays);
}
