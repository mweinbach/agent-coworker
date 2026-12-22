//! The menus of the toolbar, the cells, and the sheet tabs.

use cowork_office::sheets::model::{Area, Value, Visibility};
use cowork_office::sheets::numfmt;
use rune::{Align, El, Side, Tx, el, row};
use rune_kit::Kit;
use serde_json::{Value as Json, json};

use super::{
    Change, INPUT, Menu, SheetView, ask, bars, change, chart_card, clear_contents, clips, copy,
    drawings, format, icons, links, macros, pivots, rgb, slicers, view, view_mut,
};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{self, MenuRow, Trailing};

/// Number formats by name, with an example.
const FORMATS: [(&str, &str, &str); 10] = [
    ("General", "General", "1234.5"),
    ("Number", "#,##0.00", "1,234.50"),
    ("Whole number", "#,##0", "1,235"),
    ("Currency", "$#,##0.00", "$1,234.50"),
    (
        "Accounting",
        r#"_($* #,##0.00_);_($* (#,##0.00);_($* "-"??_);_(@_)"#,
        "$ 1,234.50",
    ),
    ("Percent", "0.00%", "12.50%"),
    ("Date", "yyyy-mm-dd", "2026-01-31"),
    ("Time", "h:mm AM/PM", "3:30 PM"),
    ("Scientific", "0.00E+00", "1.23E+03"),
    ("Text", "@", ""),
];

const COLORS: [[(&str, &str); 10]; 3] = [
    [
        ("Black", "#000000"),
        ("Dark gray", "#404040"),
        ("Gray", "#7F7F7F"),
        ("Medium gray", "#A6A6A6"),
        ("Silver", "#BFBFBF"),
        ("Light gray", "#D9D9D9"),
        ("Pale gray", "#F2F2F2"),
        ("White", "#FFFFFF"),
        ("Dark blue", "#1F3864"),
        ("Dark green", "#375623"),
    ],
    [
        ("Dark red", "#C00000"),
        ("Red", "#FF0000"),
        ("Orange", "#FFC000"),
        ("Yellow", "#FFFF00"),
        ("Light green", "#92D050"),
        ("Green", "#00B050"),
        ("Light blue", "#00B0F0"),
        ("Blue", "#0070C0"),
        ("Navy", "#002060"),
        ("Purple", "#7030A0"),
    ],
    [
        ("Pale red", "#FFC7CE"),
        ("Pale orange", "#FCE4D6"),
        ("Pale yellow", "#FFF2CC"),
        ("Pale lime", "#E2EFDA"),
        ("Pale green", "#C6EFCE"),
        ("Pale teal", "#D0E0E3"),
        ("Pale blue", "#DDEBF7"),
        ("Pale navy", "#D9E1F2"),
        ("Pale purple", "#E4DFEC"),
        ("Pale pink", "#EAD1DC"),
    ],
];

/// What to call a number format in the toolbar.
pub(super) fn format_name(code: &str) -> &'static str {
    if let Some(known) = FORMATS.iter().find(|f| f.1 == code) {
        return known.0;
    }
    let format = numfmt::NumberFormat::cached(code);
    if format.is_date() {
        "Date"
    } else if code.contains('%') {
        "Percent"
    } else if code.contains(['$', '€', '£', '¥']) {
        "Currency"
    } else if code.contains("E+") {
        "Scientific"
    } else {
        "Number"
    }
}

fn close(s: &mut AppState) {
    if let Some(v) = view_mut(s) {
        v.menu = None;
    }
}

/// A row that closes the menu and then does something.
pub(super) fn item(
    label: impl Into<String>,
    act: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> MenuRow {
    MenuRow::new(label).on_click_tx(move |s, tx| {
        close(s);
        tx.focus(INPUT, false);
        act(s, tx);
    })
}

fn shortcut(row: MenuRow, keys: &str) -> MenuRow {
    row.trailing(Trailing::Shortcut(keys.into()))
}

fn look(label: &str, look: Json) -> MenuRow {
    item(label, move |s, _| format(s, look.clone()))
}

/// A row that makes one change.
fn makes(label: impl Into<String>, op: Json) -> MenuRow {
    item(label, move |s, _| {
        change(s, Change::edit(vec![op.clone()]));
    })
}

fn swatches(name: &'static str, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let clear = if name == "fill" {
        "No fill"
    } else {
        "Automatic"
    };
    let mut rows = vec![
        look(clear, json!({name: "none"})).build(k, t),
        base::menu_separator(t),
    ];
    rows.extend(palette(t, move |s, hex| format(s, json!({name: hex}))));
    rows
}

/// The colors to choose from. `choose` gets the one that was pressed.
fn palette(t: &ThemeTokens, choose: impl Fn(&mut AppState, &str) + Copy + 'static) -> Vec<El> {
    let rows = COLORS.iter().map(|colors| {
        let cells = colors.iter().map(|&(label, hex)| {
            let part = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or_default();
            el().key(format!("sheet-color-{hex}"))
                .role("menuitem")
                .label(label)
                .help(label)
                .size(20.0, 20.0)
                .radius(4.0)
                .fill(rgb([part(1), part(3), part(5)]))
                .outline(1.0, 0.0, t.border)
                .cursor(rune::Cursor::Pointer)
                .focusable(true)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    close(s);
                    tx.focus(INPUT, false);
                    choose(s, hex);
                })
        });
        row().px(10.0).py(3.0).gap(6.0).children(cells)
    });
    rows.collect()
}

fn count(n: u32, one: &str) -> String {
    if n == 1 {
        one.to_owned()
    } else {
        format!("{n} {one}s")
    }
}

/// The filled cells around one cell.
pub(super) fn region(v: &SheetView) -> Area {
    let sheet = v.sheet();
    let own = v.area();
    if own.cells() > 1 {
        return own;
    }
    let has = |area: Area| {
        sheet.rows.range(area.top..=area.bottom).any(|(_, r)| {
            r.cells_in(area.left, area.right)
                .iter()
                .any(|c| c.1.has_content())
        })
    };
    // Each edge remembers what was empty there, so that a long table is read only once.
    let mut empty: [Option<Area>; 4] = [None; 4];
    let mut has_more = |side: usize, edge: Area| {
        let known = empty[side].filter(|known| edge.covers(*known));
        let found = match known {
            None => has(edge),
            Some(known) => {
                let before = Area::new((edge.top, edge.left), (known.top, known.left));
                let after = Area::new((known.bottom, known.right), (edge.bottom, edge.right));
                has(before) || has(after)
            }
        };
        empty[side] = (!found).then_some(edge);
        found
    };
    let mut area = own;
    loop {
        let before = area;
        let row = |at: u32, area: Area| Area {
            top: at,
            bottom: at,
            ..area
        };
        let col = |at: u32, area: Area| Area {
            left: at,
            right: at,
            ..area
        };
        if area.top > 0 && has_more(0, row(area.top - 1, area)) {
            area.top -= 1;
        }
        if has_more(1, row(area.bottom + 1, area)) {
            area.bottom += 1;
        }
        if area.left > 0 && has_more(2, col(area.left - 1, area)) {
            area.left -= 1;
        }
        if has_more(3, col(area.right + 1, area)) {
            area.right += 1;
        }
        if area == before {
            return area;
        }
    }
}

/// Whether the first row names the columns: only text, above something that is not.
fn has_header(v: &SheetView, area: Area) -> bool {
    let value = |row: u32, col: u32| v.sheet().cell(row, col).map(|c| &c.value);
    let is_text = |v: Option<&Value>| matches!(v, Some(Value::Text(_)));
    let cols = || area.left..=area.right;
    area.rows() > 1
        && cols().all(|c| is_text(value(area.top, c)))
        && cols().any(|c| !is_text(value(area.top + 1, c)))
}

fn sort(s: &mut AppState, descending: bool) {
    let Some(v) = view(s) else { return };
    let area = region(v);
    let column = v.cursor.1.clamp(area.left, area.right);
    let op = json!({
        "op": "sort",
        "range": v.named(area),
        "by": [{
            "column": cowork_office::sheets::model::col_name(column),
            "descending": descending,
        }],
        "header": has_header(v, area),
    });
    change(s, Change::edit(vec![op]).choosing(area));
}

fn cell_rows(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let copy_row = |label: &str, keys: &str, is_cut: bool| {
        let row = item(label, move |s, tx| copy(s, is_cut, tx));
        shortcut(row, keys).build(k, t)
    };
    let mut rows = Vec::new();
    if v.can_edit && v.pivot().is_some() {
        rows.extend(pivots::cell_rows(v, k, t));
        rows.push(base::menu_separator(t));
    }
    if v.can_edit {
        rows.push(copy_row("Cut", "cmd+x", true));
    }
    rows.push(copy_row("Copy", "cmd+c", false));
    if v.link().is_some() {
        rows.push(item("Open link", links::follow).build(k, t));
    }
    let ask_row = item("Ask agent about this", ask).build(k, t);
    if !v.can_edit {
        rows.extend([base::menu_separator(t), ask_row]);
        return rows;
    }
    let paste_row = item("Paste", |_, tx| clips::paste(tx));
    rows.push(shortcut(paste_row, "cmd+v").build(k, t));
    let values_row = item("Paste values", |_, tx| super::keys::paste_values(tx));
    rows.push(shortcut(values_row, "cmd+shift+v").build(k, t));
    let area = v.area();
    let sheet = v.sheet().name.clone();
    let (is_rows, is_cols) = (area.is_all_cols(), area.is_all_rows());
    let in_rows =
        |op: &str, at: u32| json!({"op": op, "sheet": sheet, "at": at + 1, "count": area.rows()});
    let in_cols =
        |op: &str, at: u32| json!({"op": op, "sheet": sheet, "at": at + 1, "count": area.cols()});
    if !v.is_text_file() || !is_cols || !is_rows {
        rows.push(base::menu_separator(t));
    }
    if !is_cols {
        let n = count(area.rows(), "row");
        rows.push(
            makes(
                format!("Insert {n} above"),
                in_rows("insert_rows", area.top),
            )
            .build(k, t),
        );
        rows.push(
            makes(
                format!("Insert {n} below"),
                in_rows("insert_rows", area.bottom + 1),
            )
            .build(k, t),
        );
    }
    if !is_rows {
        let n = count(area.cols(), "column");
        rows.push(
            makes(
                format!("Insert {n} to the left"),
                in_cols("insert_columns", area.left),
            )
            .build(k, t),
        );
        rows.push(
            makes(
                format!("Insert {n} to the right"),
                in_cols("insert_columns", area.right + 1),
            )
            .build(k, t),
        );
    }
    if !is_cols {
        let label = format!("Delete {}", count(area.rows(), "row"));
        rows.push(makes(label, in_rows("delete_rows", area.top)).build(k, t));
    }
    if !is_rows {
        let label = format!("Delete {}", count(area.cols(), "column"));
        rows.push(makes(label, in_cols("delete_columns", area.left)).build(k, t));
    }
    if (is_rows != is_cols) && !v.is_text_file() {
        let (op, key, size) = if is_rows {
            ("rows", "rows", "height")
        } else {
            ("columns", "columns", "width")
        };
        let name = v.named(area);
        rows.push(makes("Fit to content", json!({"op": op, key: name, size: "auto"})).build(k, t));
        rows.push(makes("Hide", json!({"op": op, key: name, "hidden": true})).build(k, t));
        rows.push(makes("Show hidden", json!({"op": op, key: name, "hidden": false})).build(k, t));
    }
    rows.push(base::menu_separator(t));
    rows.push(item("Clear contents", |s, _| clear_contents(s)).build(k, t));
    let named = v.named(area);
    if !v.is_text_file() {
        let op = json!({"op": "clear", "range": named, "what": "formats"});
        rows.push(makes("Clear formatting", op).build(k, t));
    }
    rows.push(item("Sort A to Z", |s, _| sort(s, false)).build(k, t));
    rows.push(item("Sort Z to A", |s, _| sort(s, true)).build(k, t));
    rows.extend(slicers::table_row(v, k, t));
    if !v.is_text_file() {
        let (row, col) = v.cursor;
        let freeze = |rows: u32, columns: u32| json!({"op": "freeze", "sheet": sheet, "rows": rows, "columns": columns});
        if (row, col) != (0, 0) {
            // A whole row or column freezes only what is before it.
            let (row, col) = (if is_cols { 0 } else { row }, if is_rows { 0 } else { col });
            rows.push(makes("Freeze above and to the left", freeze(row, col)).build(k, t));
        }
        if v.sheet().freeze != (0, 0) {
            rows.push(makes("Unfreeze", freeze(0, 0)).build(k, t));
        }
    }
    rows.extend([base::menu_separator(t), ask_row]);
    rows
}

fn tab_rows(v: &SheetView, index: usize, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let Some(sheet) = v.book.sheets.get(index) else {
        return Vec::new();
    };
    let name = sheet.name.clone();
    let shown = (v.book.sheets.iter())
        .filter(|s| s.visibility == Visibility::Visible)
        .count();
    let moves = |label: &str, to: usize| {
        let op = json!({"op": "move_sheet", "sheet": name, "position": to});
        makes(label, op)
    };
    let mut rows = vec![
        MenuRow::new("Rename")
            .on_click_tx(move |s, tx| {
                close(s);
                bars::rename(s, index, tx);
            })
            .build(k, t),
        moves("Move left", index).disabled(index == 0).build(k, t),
        moves("Move right", index + 2)
            .disabled(index + 1 == v.book.sheets.len())
            .build(k, t),
        makes(
            "Hide",
            json!({"op": "sheet_view", "sheet": name, "hidden": true}),
        )
        .disabled(shown < 2)
        .build(k, t),
    ];
    let hidden = (v.book.sheets.iter()).filter(|s| s.visibility == Visibility::Hidden);
    rows.extend(hidden.map(|s| {
        let op = json!({"op": "sheet_view", "sheet": s.name, "hidden": false});
        makes(format!("Show {}", s.name), op).build(k, t)
    }));
    if macros::needs_copy(v) {
        rows.push(base::menu_separator(t));
        rows.push(item("Add a macro…", macros::ask_first).build(k, t));
    }
    rows.push(base::menu_separator(t));
    rows.push(
        item("Delete", move |s, _| delete_sheet(s, &name))
            .danger(true)
            .disabled(shown < 2)
            .build(k, t),
    );
    rows
}

pub(super) fn delete_sheet(s: &mut AppState, name: &str) {
    let ops = vec![json!({"op": "delete_sheet", "sheet": name})];
    // Code of the workbook that listens to this runs first.
    if view_mut(s).is_some_and(|v| v.asks_before_delete(name, ops.clone())) {
        macros::go_on(s);
        return;
    }
    change(s, Change::edit(ops));
}

/// The types that the chosen chart can have.
fn kind_rows(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let own = drawings::picked_kind(v);
    let rows = drawings::KINDS.iter().map(|&(kind, name)| {
        item(name, move |s, _| drawings::set_kind(s, kind))
            .selected(own == Some(kind))
            .build(k, t)
    });
    rows.collect()
}

/// Adds the open menu of the spreadsheet editor to the window's top layer.
pub(crate) fn push_menus(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    macros::push_windows(s, k, t, layer);
    let Some(v) = view(s) else { return };
    let Some(menu) = &v.menu else { return };
    let motion = s.motion_tokens();
    let (anchor, rows) = match menu {
        Menu::Cells { x, y } => {
            let rows = cell_rows(v, k, t);
            base::push_context_menu_at("sheet-cell-menu", *x, *y, rows, close, motion, k, t, layer);
            return;
        }
        Menu::Tab { index, x, y } => {
            let rows = tab_rows(v, *index, k, t);
            base::push_context_menu_at("sheet-tab-menu", *x, *y, rows, close, motion, k, t, layer);
            return;
        }
        Menu::Drawing { x, y } => {
            let mut rows = Vec::new();
            if drawings::has_picked_chart(v) && v.can_edit {
                rows = kind_rows(v, k, t);
                rows.push(base::menu_separator(t));
            }
            let is_slicer = v.picked_slicer().is_some();
            if is_slicer && v.can_edit {
                rows = slicers::drawing_rows(v, k, t);
                rows.push(base::menu_separator(t));
            }
            let copy = item("Copy", |s, tx| clips::copy(s, false, tx));
            let copy = shortcut(copy, "cmd+c").build(k, t);
            if is_slicer && v.can_edit {
                let delete = item("Delete", |s, _| drawings::delete(s)).danger(true);
                rows.push(delete.build(k, t));
            } else if v.can_edit {
                let cut = item("Cut", |s, tx| clips::copy(s, true, tx));
                let paste = item("Paste", |_, tx| clips::paste(tx));
                let duplicate = item("Duplicate", |s, _| clips::duplicate(s));
                let delete = item("Delete", |s, _| drawings::delete(s)).danger(true);
                rows.extend([
                    shortcut(cut, "cmd+x").build(k, t),
                    copy,
                    shortcut(paste, "cmd+v").build(k, t),
                    shortcut(duplicate, "cmd+d").build(k, t),
                    base::menu_separator(t),
                    delete.build(k, t),
                ]);
            } else {
                rows.push(copy);
            }
            base::push_context_menu_at(
                "sheet-drawing-menu",
                *x,
                *y,
                rows,
                close,
                motion,
                k,
                t,
                layer,
            );
            return;
        }
        Menu::Chart => {
            let rows = drawings::KINDS
                .iter()
                .map(|&(kind, name)| item(name, move |s, _| drawings::insert(s, kind)).build(k, t));
            ("sheet-chart".to_owned(), rows.collect())
        }
        Menu::ChartKind => (chart_card::KIND.to_owned(), kind_rows(v, k, t)),
        Menu::ChartLegend => {
            let own = chart_card::picked_legend(v);
            let rows = chart_card::LEGENDS.iter().map(|&(place, name)| {
                item(name, move |s, _| drawings::set(s, "legend", json!(place)))
                    .selected(own == Some(place))
                    .build(k, t)
            });
            (chart_card::LEGEND.to_owned(), rows.collect())
        }
        Menu::ChartColor(index) => {
            let index = *index;
            let rows = palette(t, move |s, hex| chart_card::set_color(s, index, hex));
            (chart_card::color_key(index), rows)
        }
        Menu::Numbers => {
            let own = &v.style().number_format;
            let rows = FORMATS.iter().map(|&(name, code, example)| {
                look(name, json!({"number_format": code}))
                    .selected(&**own == code)
                    .trailing(Trailing::Detail(example.into()))
                    .build(k, t)
            });
            (bars::NUMBERS.to_owned(), rows.collect())
        }
        Menu::TextColor => (bars::TEXT_COLOR.to_owned(), swatches("color", k, t)),
        Menu::FillColor => (bars::FILL_COLOR.to_owned(), swatches("fill", k, t)),
        Menu::Borders => {
            let line =
                |label: &str, borders: Json| look(label, json!({"borders": borders})).build(k, t);
            let rows = vec![
                line("All borders", json!({"all": "thin"})),
                line("Outline", json!({"outline": "thin"})),
                line("Thick outline", json!({"outline": "medium"})),
                line("Top", json!({"top": "thin"})),
                line("Bottom", json!({"bottom": "thin"})),
                line("Double line at the bottom", json!({"bottom": "double"})),
                base::menu_separator(t),
                line("No borders", json!({"all": "none"})),
            ];
            (bars::BORDERS.to_owned(), rows)
        }
        Menu::Align => {
            let align = |label: &str, glyph, name: &str, value: &str| {
                look(label, json!({name: value})).icon(glyph).build(k, t)
            };
            let plain = |label: &str, value: &str| {
                look(label, json!({"valign": value})).inset().build(k, t)
            };
            let rows = vec![
                look("Automatic", json!({"align": "general"}))
                    .inset()
                    .build(k, t),
                align("Left", &icons::ALIGN_LEFT, "align", "left"),
                align("Center", &icons::ALIGN_CENTER, "align", "center"),
                align("Right", &icons::ALIGN_RIGHT, "align", "right"),
                base::menu_separator(t),
                plain("Top", "top"),
                plain("Middle", "center"),
                plain("Bottom", "bottom"),
            ];
            (bars::ALIGN.to_owned(), rows)
        }
        Menu::Pivot(choice) => pivots::menu_rows(v, *choice, k, t),
        Menu::Slicer(index, choice) => slicers::menu_rows(v, *index, *choice, k, t),
    };
    let menu = base::anchored_menu(
        "sheet-menu",
        anchor,
        Side::Bottom,
        Align::Start,
        4.0,
        rows,
        close,
        k,
        t,
    );
    layer.push(menu);
    motion.polish_pushed_popover(layer, false);
}
