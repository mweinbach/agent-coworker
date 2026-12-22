//! The toolbar, the field with the cell's content, the notices, and the sheet tabs.

use cowork_office::sheets::model::{
    Area, FileKind, HAlign, MAX_COLS, MAX_ROWS, Sheet, Value, Visibility, Workbook,
};
use cowork_office::sheets::numfmt;
use rune::{Cursor, El, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{ControlSize, Kit, SegmentedControl, TextInput};
use serde_json::json;

use super::select::{self, Cell};
use super::{
    Change, INPUT, Menu, Mode, SheetView, ask, change, commit, drawings, find, format, icons, keys,
    macros, menus, older, pivots, redo, reload, retry, rgb, undo, view, view_mut,
};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, FilledInput, ToolbarButton, icons as base_icons};
use crate::views::chat::icons as chat_icons;
use crate::views::shell::icons as shell_icons;

pub(super) const NUMBERS: &str = "sheet-number-format";
pub(super) const TEXT_COLOR: &str = "sheet-text-color";
pub(super) const FILL_COLOR: &str = "sheet-fill-color";
pub(super) const ALIGN: &str = "sheet-align";
pub(super) const BORDERS: &str = "sheet-borders";
const RENAME: &str = "sheet-rename";

/// The sum, average, and count of the chosen cells, as the status line shows them.
pub(super) fn summary(book: &Workbook, sheet: &Sheet, area: Area) -> String {
    if area.cells() == 1 {
        return String::new();
    }
    let (mut count, mut numbers, mut sum) = (0_u64, 0_u64, 0.0);
    let mut format = None;
    for row in sheet.rows.range(area.top..=area.bottom).map(|r| r.1) {
        for (_, cell) in row.cells_in(area.left, area.right) {
            count += u64::from(!cell.value.is_empty());
            if let Value::Number(n) = cell.value {
                numbers += 1;
                sum += n;
                format.get_or_insert(cell.style);
            }
        }
    }
    let Some(format) = format else {
        return if count > 1 {
            format!("Count: {count}")
        } else {
            String::new()
        };
    };
    let code = &book.style(format).number_format;
    // The sum of dates is not a date.
    let code = if numfmt::NumberFormat::cached(code).is_date() {
        "General"
    } else {
        code
    };
    let shown = |n: f64| numfmt::format_value(code, &Value::Number(n), false).text;
    format!(
        "Sum: {} · Average: {} · Count: {count}",
        shown(sum),
        shown(sum / numbers as f64)
    )
}

fn space() -> El {
    el().w(layout::SPACE_SM).h(1.0)
}

fn button(icon: &'static rune::Icon, label: &str) -> ToolbarButton {
    ToolbarButton::new(icon, label)
}

/// A button's work, after which keys go to the cells again.
fn then_cells(f: impl Fn(&mut AppState) + 'static) -> impl Fn(&mut AppState, &mut Tx) + 'static {
    move |s, tx| {
        f(s);
        tx.focus(INPUT, false);
    }
}

fn open(s: &mut AppState, menu: Menu) {
    if commit(s)
        && let Some(v) = view_mut(s)
    {
        v.menu = Some(menu);
    }
}

pub(super) fn toolbar(s: &AppState, v: &SheetView, k: &Kit, t: &ThemeTokens) -> El {
    let mut bar = row()
        .key("spreadsheet-toolbar")
        .w_full()
        .h(layout::PANE_HEADER_HEIGHT)
        .shrink()
        .px(layout::SPACE_SM)
        .gap(2.0)
        .center_y()
        .scroll_x();
    if v.can_edit {
        bar = bar
            .child(
                button(&icons::UNDO, "Undo")
                    .shortcut("cmd+z")
                    .disabled(v.undo.is_empty())
                    .on_click_tx(then_cells(undo))
                    .build(k, t)
                    .key("sheet-undo"),
            )
            .child(
                button(&icons::REDO, "Redo")
                    .shortcut("shift+cmd+z")
                    .disabled(v.redo.is_empty())
                    .on_click_tx(then_cells(redo))
                    .build(k, t)
                    .key("sheet-redo"),
            )
            .child(space());
        if !v.is_text_file() {
            bar = bar.children(looks(v, k, t));
        }
    }
    if v.is_text_file() {
        bar = bar.child(base::segmented_control(
            SegmentedControl::new(&["Table", "Raw"], Some(usize::from(v.raw.is_some())))
                .label("CSV view mode")
                .fit()
                .on_pick(|s: &mut AppState, index, tx: &mut Tx| {
                    if commit(s)
                        && let Some(v) = view_mut(s)
                    {
                        v.show_raw(index == 1);
                    }
                    tx.settle();
                }),
            k,
        ));
    }
    let is_active = s.active_workspace().is_some_and(|w| w.id == v.workspace);
    bar.child(el().grow(1.0))
        .child(find::button(k, t))
        .children(macros::toolbar_button(v, k, t))
        .child(
            base::quiet_button("Ask agent")
                .control_size(ControlSize::Small)
                .disabled(!is_active || v.raw.is_some())
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    if commit(s) {
                        ask(s, tx);
                    }
                })
                .build(k)
                .key("spreadsheet-ask")
                .help("Add the chosen cells to your message"),
        )
}

/// The buttons that change how cells look.
fn looks(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    // They are for cells, not for a chart.
    let is_off = v.picked.is_some();
    let style = if is_off { &v.book.styles[0] } else { v.style() };
    let is_open = |menu: &Menu| v.menu.as_ref() == Some(menu);
    let toggle = |glyph, label: &str, keys: &str, name: &'static str, on: bool| {
        button(glyph, label)
            .shortcut(keys)
            .toggled(on)
            .disabled(is_off)
            .on_click_tx(then_cells(move |s| format(s, json!({name: !on}))))
            .build(k, t)
            .key(format!("sheet-{name}"))
    };
    let menu = |glyph, label: &str, menu: Menu| {
        button(glyph, label)
            .open(is_open(&menu))
            .disabled(is_off)
            .on_click(move |s: &mut AppState| open(s, menu.clone()))
            .build(k, t)
    };
    let decimals = |glyph, label: &str, is_more: bool| {
        let code = with_decimals(&style.number_format, is_more);
        button(glyph, label)
            .disabled(is_off || code.is_none())
            .on_click_tx(then_cells(move |s| {
                if let Some(code) = &code {
                    format(s, json!({"number_format": code}));
                }
            }))
            .build(k, t)
            .key(if is_more {
                "sheet-more-decimals"
            } else {
                "sheet-fewer-decimals"
            })
    };
    // Shows the color that is in use under the icon.
    let with_color = |button: El, color: Option<[u8; 3]>| {
        el().child(button).children(color.map(|c| {
            el().absolute(6.0, layout::TOOLBAR_BUTTON_SIZE - 5.0)
                .size(layout::TOOLBAR_BUTTON_SIZE - 12.0, 3.0)
                .radius(1.5)
                .fill(rgb(c))
                .outline(0.5, 0.0, t.border_strong)
                .inert()
        }))
    };
    let align = match style.align.horizontal {
        HAlign::Center | HAlign::CenterAcross => &icons::ALIGN_CENTER,
        HAlign::Right => &icons::ALIGN_RIGHT,
        _ => &icons::ALIGN_LEFT,
    };
    let area = v.area();
    let is_merged = !is_off && v.sheet().merges.iter().any(|m| area.covers(*m));
    let wraps = style.align.wrap;
    let numbers = menus::format_name(&style.number_format);
    vec![
        base::quiet_button(numbers)
            .control_size(ControlSize::Small)
            .expanded(is_open(&Menu::Numbers))
            .disabled(is_off)
            .label_with(move |font, ink| {
                row()
                    .center_y()
                    .gap(layout::SPACE_XS)
                    .child(text(numbers).font(font).color(ink))
                    .child(icon(&base_icons::CHEVRON_DOWN, 14.0).color(ink))
            })
            .on_press(|s: &mut AppState| open(s, Menu::Numbers))
            .build(k)
            .key(NUMBERS)
            .help("Number format"),
        decimals(&icons::FEWER_DECIMALS, "Fewer decimals", false),
        decimals(&icons::MORE_DECIMALS, "More decimals", true),
        space(),
        toggle(&chat_icons::BOLD, "Bold", "cmd+b", "bold", style.font.bold),
        toggle(
            &chat_icons::ITALIC,
            "Italic",
            "cmd+i",
            "italic",
            style.font.italic,
        ),
        toggle(
            &icons::UNDERLINE,
            "Underline",
            "cmd+u",
            "underline",
            style.font.underline,
        ),
        with_color(
            menu(&icons::TEXT_COLOR, "Text color", Menu::TextColor).key(TEXT_COLOR),
            style.font.color,
        ),
        with_color(
            menu(&icons::FILL, "Fill color", Menu::FillColor).key(FILL_COLOR),
            style.fill.as_ref().and_then(|f| f.color()),
        ),
        space(),
        menu(align, "Alignment", Menu::Align).key(ALIGN),
        button(&icons::WRAP, "Wrap text")
            .toggled(wraps)
            .disabled(is_off)
            .on_click_tx(then_cells(move |s| format(s, json!({"wrap": !wraps}))))
            .build(k, t)
            .key("sheet-wrap"),
        button(
            &icons::MERGE,
            if is_merged {
                "Unmerge cells"
            } else {
                "Merge cells"
            },
        )
        .toggled(is_merged)
        .disabled(is_off || area.cells() == 1)
        .on_click_tx(then_cells(move |s| merge(s, !is_merged)))
        .build(k, t)
        .key("sheet-merge"),
        menu(&icons::BORDERS, "Borders", Menu::Borders).key(BORDERS),
        space(),
        button(&icons::SUM, "Sum")
            .disabled(is_off)
            .on_click_tx(add_sum)
            .build(k, t)
            .key("sheet-sum"),
        drawings::insert_button(v, k, t),
        pivots::button(v, k, t),
    ]
}

fn merge(s: &mut AppState, joins: bool) {
    if !commit(s) {
        return;
    }
    let Some(v) = view(s) else { return };
    let op = if joins { "merge" } else { "unmerge" };
    let op = json!({"op": op, "range": v.named(v.area())});
    change(s, Change::edit(vec![op]));
}

/// A number format with one more or one less decimal place, or none when it has no such place.
fn with_decimals(code: &str, is_more: bool) -> Option<String> {
    let format = numfmt::NumberFormat::cached(code);
    if format.is_date() || format.is_text() {
        return None;
    }
    if format.is_general() {
        return Some(if is_more { "0.0" } else { "0" }.into());
    }
    let mut out = String::new();
    let mut is_changed = false;
    // Where the digits of this section end, and whether they have a decimal point.
    let (mut end, mut has_point, mut is_past) = (None, false, false);
    let (mut in_quotes, mut in_brackets) = (false, false);
    let mut chars = code.chars();
    let mut finish = |out: &mut String, end: Option<usize>, has_point: bool| {
        let Some(end) = end else { return };
        if is_more {
            out.insert_str(end, if has_point { "0" } else { ".0" });
            is_changed = true;
        } else if has_point {
            let start = if out[..end - 1].ends_with('.') {
                end - 2
            } else {
                end - 1
            };
            out.replace_range(start..end, "");
            is_changed = true;
        }
    };
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '"' => in_quotes = !in_quotes,
            '[' if !in_quotes => in_brackets = true,
            ']' if !in_quotes => in_brackets = false,
            _ if in_quotes || in_brackets => {}
            '\\' | '_' | '*' => out.extend(chars.next()),
            '0' | '#' | '?' if !is_past => end = Some(out.len()),
            '.' if !is_past => {
                has_point = true;
                end = Some(out.len());
            }
            'E' | 'e' | '/' => is_past = true,
            ';' => {
                out.pop();
                finish(&mut out, end, has_point);
                out.push(';');
                (end, has_point, is_past) = (None, false, false);
            }
            _ => {}
        }
    }
    finish(&mut out, end, has_point);
    is_changed.then_some(out)
}

/// Adds up the numbers of the chosen cells: each column below its numbers, or one row beside them.
/// Nothing when no number is chosen.
fn sums(v: &SheetView) -> Option<Result<Vec<(Cell, Area)>, String>> {
    let (sheet, metrics) = (v.sheet(), v.canvas.metrics());
    let area = v.area().intersect(sheet.used_area()?)?;
    let is_number = |row: u32, col: u32| {
        let cell = sheet.cell(row, col);
        cell.is_some_and(|c| matches!(c.value, Value::Number(_)))
    };
    let is_free = |at: Cell| {
        select::is_seen(sheet, metrics, at)
            && sheet.cell(at.0, at.1).is_none_or(|c| !c.has_content())
    };
    let found = if v.area().rows() == 1 {
        let row = area.top;
        let last = (area.left..=area.right).rfind(|col| is_number(row, *col))?;
        (last + 1..MAX_COLS)
            .find(|col| is_free((row, *col)))
            .map(|col| {
                let numbers = Area::new((row, area.left), (row, last));
                vec![((row, col), numbers)]
            })
    } else {
        let cols: Vec<u32> = (area.left..=area.right)
            .filter(|col| (area.top..=area.bottom).any(|row| is_number(row, *col)))
            .collect();
        let last =
            (area.top..=area.bottom).rfind(|row| cols.iter().any(|c| is_number(*row, *c)))?;
        // The sums share a row, as totals do.
        (last + 1..MAX_ROWS)
            .find(|row| cols.iter().all(|col| is_free((*row, *col))))
            .map(|row| {
                let sum = |col: &u32| ((row, *col), Area::new((area.top, *col), (last, *col)));
                cols.iter().map(sum).collect()
            })
    };
    Some(found.ok_or("There is no empty cell for the sum.".into()))
}

/// Adds up the chosen numbers, or those above or beside a single cell.
pub(super) fn add_sum(s: &mut AppState, tx: &mut Tx) {
    if !commit(s) {
        return;
    }
    let Some(v) = view_mut(s) else { return };
    let area = v.area();
    let (row, col) = v.cursor;
    if area.cells() > 1 && v.sheet().merge_at(row, col) != Some(area) {
        let sums = match sums(v) {
            None => return,
            Some(Ok(sums)) => sums,
            Some(Err(message)) => {
                v.error = Some(message);
                return;
            }
        };
        let cells: serde_json::Map<String, serde_json::Value> = sums
            .iter()
            .map(|((row, col), numbers)| {
                let sum = json!(format!("=SUM({numbers})"));
                (v.named(Area::cell(*row, *col)), sum)
            })
            .collect();
        let at = sums.iter().map(|sum| sum.0);
        let to = Area::new(
            at.clone().min().unwrap_or(v.cursor),
            at.max().unwrap_or(v.cursor),
        );
        let op = json!({"op": "set", "cells": cells});
        change(s, Change::edit(vec![op]).choosing(to));
        return;
    }
    let sheet = v.sheet();
    let is_number = |row: u32, col: u32| {
        sheet
            .cell(row, col)
            .is_some_and(|c| matches!(c.value, Value::Number(_)))
    };
    let mut top = row;
    while top > 0 && is_number(top - 1, col) {
        top -= 1;
    }
    let mut left = col;
    while left > 0 && is_number(row, left - 1) {
        left -= 1;
    }
    let range = if top < row {
        Area::new((top, col), (row - 1, col)).to_string()
    } else if left < col {
        Area::new((row, left), (row, col - 1)).to_string()
    } else {
        String::new()
    };
    // The formula stays open, so that another range can be chosen.
    let mut input = TextEdit::new(format!("=SUM({range})"));
    input.set_selection(5, 5 + range.len());
    v.input = input;
    v.mode = Mode::Enter;
    v.pointed = Area::parse(&range).map(|a| {
        let cells = ((a.top, a.left), (a.bottom, a.right));
        (5..5 + range.len(), cells.0, cells.1)
    });
    tx.focus(INPUT, false);
}

pub(super) fn formula_bar(v: &SheetView, k: &Kit, t: &ThemeTokens) -> El {
    let cell = Area::cell(v.cursor.0, v.cursor.1);
    let input = TextInput::new(&v.input)
        .label(if v.picked.is_some() {
            "No cell is chosen".to_owned()
        } else {
            format!("Content of {cell}")
        })
        .read_only(!v.can_edit)
        .on_edit(|s: &mut AppState| match &mut s.preview_ui.sheet {
            Some(v) => &mut v.input,
            None => &mut s.preview_ui.retired_field,
        })
        .on_change(|s: &mut AppState, _: &mut Tx| keys::typed(s))
        .on_input_paste(keys::handle_paste);
    row()
        .key("spreadsheet-edit")
        .w_full()
        .shrink()
        .px(layout::SPACE_SM)
        .py(layout::SPACE_XS)
        .gap(layout::SPACE_SM)
        .center_y()
        .child(
            text(v.picked_what().map_or_else(|| v.address(), str::to_owned))
                .key("spreadsheet-address")
                .font(t.code)
                .color(t.text_muted)
                .min_w(56.0)
                .nowrap(),
        )
        .child(
            col()
                .key(INPUT)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_key_preview(keys::handle)
                .child(FilledInput::new(input, &v.input).build(k, t)),
        )
}

/// What went wrong, or what the drawing leaves out.
pub(super) fn notice(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let bar = |message: String, tone: base::Tone| {
        row()
            .key("spreadsheet-notice")
            .role("status")
            .w_full()
            .shrink()
            .pl(layout::SPACE_LG)
            .pr(layout::SPACE_SM)
            .py(6.0)
            .gap(layout::SPACE_SM)
            .center_y()
            .fill(tone.fill(k, t))
            .child(icon(&chat_icons::ALERT, layout::ICON_SM).color(tone.ink(t)))
            .child(
                text(message)
                    .font(t.ui_small)
                    .color(t.text_base)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
    };
    let small = |label: &str| base::secondary_button(label).control_size(ControlSize::Small);
    if let Some(error) = &v.error {
        let mut bar = bar(pivots::plain(error), base::Tone::Danger);
        if v.can_replace() {
            bar = bar.child(
                small("Replace")
                    .on_press(then_cells(pivots::replace))
                    .build(k)
                    .key("sheet-replace")
                    .help("Puts the pivot table over the cells that are in the way"),
            );
        }
        return Some(if v.is_refused {
            bar.child(
                small("Try again")
                    .on_press(then_cells(retry))
                    .build(k)
                    .key("sheet-retry"),
            )
            .child(
                small("Load the file")
                    .on_press(then_cells(reload))
                    .build(k)
                    .key("sheet-reload")
                    .help("Gives up your changes that are not saved"),
            )
        } else {
            let close = |s: &mut AppState| {
                if let Some(v) = view_mut(s) {
                    v.error = None;
                }
            };
            bar.child(
                small("Close")
                    .on_press(close)
                    .build(k)
                    .key("sheet-close-notice"),
            )
        });
    }
    let notes: Vec<&str> = (v.book.notes.iter())
        .chain(v.canvas.notes())
        .map(String::as_str)
        .collect();
    if notes.is_empty() || v.hides_notes {
        return None;
    }
    let close = |s: &mut AppState| {
        if let Some(v) = view_mut(s) {
            v.hides_notes = true;
        }
    };
    let bar = bar(notes.join(" "), base::Tone::Warning);
    Some(
        bar.child(
            small("Close")
                .on_press(close)
                .build(k)
                .key("sheet-close-notice"),
        ),
    )
}

/// The state of the file and the sum of the chosen cells.
pub(super) fn status(v: &SheetView) -> &'static str {
    if v.is_loading && !v.is_refused {
        "Loading…"
    } else if v.is_refused {
        "Not saved"
    } else if let Some(old) = &v.old {
        older::status(old)
    } else if v.saves() {
        "Saving…"
    } else if !v.own_versions.is_empty() {
        "Saved"
    } else if v.can_edit {
        ""
    } else if v.is_read_only {
        "This file is read-only"
    } else if v.book.kind == FileKind::Xlsx || v.is_text_file() {
        "Only part of this file is open, so it can only be read"
    } else {
        "This format can only be read here"
    }
}

pub(super) fn footer(v: &SheetView, k: &Kit, t: &ThemeTokens) -> El {
    let mut bar = row()
        .key("spreadsheet-footer")
        .w_full()
        .h(36.0)
        .shrink()
        .px(layout::SPACE_SM)
        .gap(layout::SPACE_SM)
        .center_y()
        .fill(t.sidebar_bg);
    let shown = |i: usize| v.book.sheets[i].visibility == Visibility::Visible;
    if v.is_text_file() {
        bar = bar.child(el().grow(1.0));
    } else {
        let mut tabs = row()
            .key("spreadsheet-sheet-tabs")
            .role("tablist")
            .label("Sheets")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(layout::SPACE_XS)
            .center_y()
            .scroll_x();
        for index in (0..v.book.sheets.len()).filter(|i| shown(*i)) {
            tabs = tabs.child(tab(v, index, k, t));
        }
        if v.can_edit {
            tabs = tabs.child(
                button(&shell_icons::PLUS, "Add sheet")
                    .muted(true)
                    .on_click_tx(then_cells(add_sheet))
                    .build(k, t)
                    .key("sheet-add"),
            );
        }
        bar = bar.child(tabs);
    }
    let note = |words: String| {
        text(words)
            .font(t.caption)
            .color(t.text_muted)
            .truncate()
            .shrink()
    };
    let state = status(v);
    bar.children(super::macros::sign(v, k, t))
        .children((!v.summary.is_empty()).then(|| {
            note(v.summary.clone())
                .key("spreadsheet-summary")
                .selectable(true)
        }))
        .children(
            (!state.is_empty())
                .then(|| note(state.into()).key("spreadsheet-status").role("status")),
        )
        .children(v.old.as_ref().map(|old| older::save_button(old, k)))
}

fn tab(v: &SheetView, index: usize, k: &Kit, t: &ThemeTokens) -> El {
    let sheet = &v.book.sheets[index];
    if let Some((renamed, edit)) = &v.renaming
        && *renamed == index
    {
        let input = TextInput::new(edit)
            .label("Name of the sheet")
            .on_edit(|s: &mut AppState| {
                let view = s.preview_ui.sheet.as_deref_mut();
                match view.and_then(|v| v.renaming.as_mut()) {
                    Some((_, edit)) => edit,
                    None => &mut s.preview_ui.retired_field,
                }
            })
            .on_submit(|s: &mut AppState, tx: &mut Tx| {
                finish_renaming(s);
                tx.focus(INPUT, false);
            });
        return col()
            .key(RENAME)
            .w(140.0)
            .on_key_preview(|s: &mut AppState, ev, tx| {
                let is_escape = ev.key == rune::Key::Escape;
                if is_escape && let Some(v) = view_mut(s) {
                    v.renaming = None;
                    tx.focus(INPUT, false);
                }
                is_escape
            })
            .child(FilledInput::new(input, edit).build(k, t));
    }
    let is_shown = index == v.index();
    let can_edit = v.can_edit;
    let mut tab = row()
        .key(format!("sheet-tab-{index}"))
        .role("tab")
        .label(sheet.name.clone())
        .checked(is_shown)
        .h(26.0)
        .px(layout::SPACE_MD)
        .center_y()
        .radius(layout::RADIUS_SM)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            show(s, index);
            tx.focus(INPUT, false);
            tx.settle();
        })
        .on_secondary_press_local(move |s: &mut AppState, p, _| {
            show(s, index);
            if let Some(v) = view_mut(s).filter(|v| v.can_edit && v.index() == index) {
                v.menu = Some(Menu::Tab {
                    index,
                    x: p.window_x,
                    y: p.window_y,
                });
            }
        })
        .child(
            text(sheet.name.clone())
                .font(t.ui_small)
                .color(if is_shown { t.text_base } else { t.text_muted })
                .nowrap(),
        );
    if can_edit {
        tab = tab.on_double_press(move |s: &mut AppState, tx: &mut Tx| rename(s, index, tx));
    }
    if let Some(color) = sheet.tab_color {
        tab = tab.child(
            row()
                .absolute(0.0, 22.0)
                .w_full()
                .px(layout::SPACE_SM)
                .inert()
                .child(el().h(2.0).grow(1.0).fill(rgb(color))),
        );
    }
    if is_shown {
        tab.fill(t.pressed)
    } else {
        tab.hover_fill(t.hover)
    }
}

fn show(s: &mut AppState, index: usize) {
    if commit(s)
        && let Some(v) = view_mut(s).filter(|v| v.index() != index && index < v.book.sheets.len())
    {
        v.show_sheet(index);
    }
}

pub(super) fn rename(s: &mut AppState, index: usize, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let Some(sheet) = v.book.sheets.get(index) else {
        return;
    };
    let mut edit = TextEdit::new(sheet.name.clone());
    edit.set_selection(0, edit.text.len());
    v.renaming = Some((index, edit));
    tx.focus_when_shown(RENAME, false);
}

fn finish_renaming(s: &mut AppState) {
    let Some(v) = view_mut(s) else { return };
    let Some((index, edit)) = v.renaming.take() else {
        return;
    };
    let name = edit.text.trim().to_owned();
    let Some(sheet) = v.book.sheets.get(index).map(|s| s.name.clone()) else {
        return;
    };
    if name.is_empty() || name == sheet {
        return;
    }
    v.keep_place(name.clone());
    let op = json!({"op": "rename_sheet", "sheet": sheet, "name": name});
    let is_made = change(s, Change::edit(vec![op]).showing(name));
    if let Some(v) = view_mut(s).filter(|_| !is_made) {
        v.renaming = Some((index, edit));
    }
}

fn add_sheet(s: &mut AppState) {
    if !commit(s) {
        return;
    }
    let Some(v) = view(s) else { return };
    let name = (v.book.sheets.len() + 1..)
        .map(|n| format!("Sheet{n}"))
        .find(|n| v.book.sheet_index(n).is_none())
        .unwrap_or_default();
    let op = json!({"op": "add_sheet", "name": name, "position": v.index() + 2});
    change(s, Change::edit(vec![op]).showing(name));
}

#[cfg(test)]
mod tests {
    use super::with_decimals;

    #[test]
    fn decimals_change_in_every_part_of_a_number_format() {
        let more = |code| with_decimals(code, true).unwrap_or_default();
        let fewer = |code| with_decimals(code, false).unwrap_or_default();
        assert_eq!(more("General"), "0.0");
        assert_eq!(more("0%"), "0.0%");
        assert_eq!(more("#,##0.0;[Red](#,##0.0)"), "#,##0.00;[Red](#,##0.00)");
        assert_eq!(more("0.0E+00"), "0.00E+00");
        assert_eq!(more("0\" m2\""), "0.0\" m2\"");
        assert_eq!(fewer("$#,##0.0"), "$#,##0");
        assert_eq!(fewer("0.00"), "0.0");
        assert_eq!(with_decimals("0", false), None);
        assert_eq!(with_decimals("yyyy-mm-dd", true), None);
    }
}
