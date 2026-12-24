//! Fixtures for `blood/sheet_files`.
//!
//! Workbooks are read as they are, and with random changes that both sides make in the same way. Of
//! the changed ones only hashes are kept.

use std::io::{Cursor, Read as _, Write as _};

use serde_json::{Value as Json, json};

use super::expect;
use crate::sheets::chart_data;
use crate::sheets::charts::{Chart, Plot, PlotKind, Series};
use crate::sheets::edit::{edit_xlsx, parse_ops};
use crate::sheets::model::{
    Area, Cell, CondKind, CondRule, CondValue, DrawingKind, ErrorKind, MAX_COLS, Rgb, Sheet, Table,
    Value, Workbook,
};
use crate::sheets::older::modern;
use crate::sheets::slicers::write::{self as slicer_parts, Item, Kind, State};
use crate::sheets::slicers::{Face, PivotName, Slicer, Targets};
use crate::sheets::styles::to_hex;
use crate::sheets::write::{blank_xlsx, to_xlsx};
use crate::sheets::xml::Document;

const AREA: &str = "sheet_files";

/// Workbooks as the texts of their parts.
const BOOKS: [(&str, &str); 2] = [
    (
        "features",
        include_str!("../../tests/fixtures/interop/sheet_files/books/features.txt"),
    ),
    (
        "messy",
        include_str!("../../tests/fixtures/interop/sheet_files/books/messy.txt"),
    ),
];

/// One line for each entry, which keeps differences readable.
fn lines(all: &[Json]) -> String {
    let rows: Vec<String> = all.iter().map(Json::to_string).collect();
    format!("[\n{}\n]\n", rows.join(",\n"))
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, count: usize) -> usize {
        (self.next() % count as u64) as usize
    }
}

/// FNV-1a.
fn hash(text: &str) -> String {
    let state = text.bytes().fold(0xcbf2_9ce4_8422_2325, |state: u64, b| {
        (state ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{state:016x}")
}

/// The parts in a text, where each starts with a line such as `@@ xl/workbook.xml`.
fn parts_of(text: &str) -> Vec<(String, String)> {
    let own = |part: &str| {
        let (name, content) = part.split_once('\n').unwrap();
        (name.to_owned(), content.trim_end_matches('\n').to_owned())
    };
    text.split("@@ ").skip(1).map(own).collect()
}

fn pack(parts: &[(String, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn small(v: impl Into<f64>) -> String {
    format!("{:.3}", v.into() as f32)
}

fn opt<T>(value: Option<T>, say: impl Fn(T) -> String) -> String {
    value.map_or_else(|| "-".to_owned(), say)
}

fn color(c: Option<Rgb>) -> String {
    opt(c, to_hex)
}

fn bits(all: &[bool]) -> String {
    all.iter().map(|b| if *b { '1' } else { '0' }).collect()
}

fn number(v: f64) -> String {
    format!("{:016x}", v.to_bits())
}

fn areas(all: &[Area]) -> String {
    all.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ")
}

fn error(e: ErrorKind) -> String {
    e.as_str().to_owned()
}

fn value(v: &Value) -> String {
    match v {
        Value::Empty => "-".into(),
        Value::Number(n) => format!("n{}", number(*n)),
        Value::Text(t) => format!("t{t:?}", t = &**t).replace("\\'", "'"),
        Value::Bool(b) => format!("b{b}"),
        Value::Error(e) => error(*e),
    }
}

fn cell(c: &Cell) -> String {
    let mut out = format!("{} {}", c.style, value(&c.value));
    if let Some(formula) = &c.formula {
        out += &format!(" ={formula}");
    }
    let Some(extra) = &c.extra else { return out };
    if let Some(array) = extra.array {
        out += &format!(" array {array} {}", extra.spills);
    }
    for run in &extra.rich {
        let font = opt(run.font.as_ref(), |f| {
            let flags = bits(&[f.bold, f.italic, f.underline, f.strike]);
            format!("{} {} {flags} {}", f.name, small(f.size), color(f.color))
        });
        out += &format!(" [{} {font}]", run.text.chars().count());
    }
    out
}

fn limit(v: &CondValue) -> String {
    match v {
        CondValue::Min => "min".into(),
        CondValue::Max => "max".into(),
        CondValue::Number(n) => format!("num {}", number(*n)),
        CondValue::Percent(n) => format!("percent {}", number(*n)),
        CondValue::Percentile(n) => format!("percentile {}", number(*n)),
        CondValue::Formula(f) => format!("formula {f}"),
    }
}

fn limits(all: &[CondValue]) -> String {
    all.iter().map(limit).collect::<Vec<_>>().join(", ")
}

fn condition(kind: &CondKind) -> String {
    match kind {
        CondKind::CellIs(operator, formulas) => format!("is {operator} {}", formulas.join(" ; ")),
        CondKind::Expression(formula) => format!("formula {formula}"),
        CondKind::ColorScale(stops) => {
            let stops = stops
                .iter()
                .map(|s| format!("{} {}", limit(&s.0), to_hex(s.1)));
            format!("scale {}", stops.collect::<Vec<_>>().join(", "))
        }
        CondKind::DataBar {
            low,
            high,
            color,
            show_value,
        } => format!(
            "bar {}, {} {} {show_value}",
            limit(low),
            limit(high),
            to_hex(*color)
        ),
        CondKind::IconSet {
            name,
            thresholds,
            reverse,
            show_value,
        } => format!("icons {name} {} {reverse} {show_value}", limits(thresholds)),
        CondKind::Top {
            rank,
            percent,
            bottom,
        } => format!("top {rank} {percent} {bottom}"),
        CondKind::AboveAverage {
            above,
            or_equal,
            deviations,
        } => format!("average {above} {or_equal} {deviations}"),
        CondKind::Duplicates { unique } => format!("duplicates {unique}"),
        CondKind::Text(operator, text) => format!("text {operator} {text}"),
        CondKind::Blanks(yes) => format!("blanks {yes}"),
        CondKind::Errors(yes) => format!("errors {yes}"),
        CondKind::Other(name) => format!("other {name}"),
    }
}

fn rule(r: &CondRule) -> String {
    let c = &r.change;
    let flags = [c.bold, c.italic, c.underline, c.strike].map(|f| opt(f, |f| bits(&[f])));
    let priority = r.priority.min(1_000_000_000_000_000_000);
    format!(
        "rule {} {} {priority} {} {} {}",
        areas(&r.areas),
        condition(&r.kind),
        r.stop,
        flags.concat(),
        color(c.color)
    )
}

fn filters(all: impl Iterator<Item = String>) -> String {
    all.collect::<Vec<_>>().join("; ")
}

fn table(t: &Table) -> String {
    let flags = [
        t.row_stripes,
        t.col_stripes,
        t.first_column,
        t.last_column,
        t.shows_filter,
    ];
    let ids = t.column_ids.iter().map(ToString::to_string);
    format!(
        "table {} {} {} {} {} {} {} {} | {} | {} | {} | {}",
        t.name,
        t.id,
        t.area,
        t.header_rows,
        t.totals_rows,
        opt(t.style.clone(), |s| s),
        bits(&flags),
        t.part,
        t.columns.join(","),
        t.totals.join(","),
        ids.collect::<Vec<_>>().join(","),
        filters(
            t.filter_rules
                .iter()
                .filter(|r| r.0 < MAX_COLS)
                .map(|(col, r)| format!("{col}: {r:?}"))
        )
    )
}

fn slicer(s: &Slicer) -> String {
    let targets = match &s.targets {
        Targets::None => "nothing".to_owned(),
        Targets::Table(name) => format!("table {name}"),
        Targets::Pivots(all) => {
            let all = all.iter().map(|p| format!("{}!{}", p.sheet, p.name));
            all.collect::<Vec<_>>().join(", ")
        }
    };
    let face = match &s.face {
        Face::Buttons(own) => {
            let items = own
                .items
                .iter()
                .map(|i| format!("{}{}", i.text, bits(&[i.chosen, i.empty])));
            let items = items.collect::<Vec<_>>().join("|");
            format!("{} {} {items}", own.columns, small(own.row_height))
        }
        Face::Timeline(t) => format!(
            "{} {} {} {} {} {}",
            t.level.name(),
            opt(t.chosen, |c| format!("{}-{}", number(c.0), number(c.1))),
            number(t.first),
            number(t.end),
            number(t.scroll),
            t.date1904
        ),
    };
    format!(
        "{} {} {} {} {} [{targets}] [{face}] {} {} {}",
        s.name,
        s.caption,
        s.shows_caption,
        opt(s.style.clone(), |s| s),
        s.field,
        s.part,
        s.cache_part,
        opt(s.obstacle.clone(), |o| o)
    )
}

fn sheet_lines(s: &Sheet, out: &mut Vec<String>) {
    out.push(format!(
        "sheet {} {} {:?} {}",
        s.name,
        opt(s.code_name.clone(), |n| n),
        s.visibility,
        // Both sides give a place without a file another name.
        if s.part.contains('/') && !s.part.contains('#') {
            &s.part
        } else {
            "-"
        }
    ));
    let flags = [
        s.summary_above,
        s.summary_left,
        s.hide_gridlines,
        s.right_to_left,
        s.truncated,
    ];
    out.push(format!(
        "sizes {} {} freeze {} {} {} {} filter {} {}",
        opt(s.default_col_width, small),
        opt(s.default_row_height, small),
        s.freeze.0,
        s.freeze.1,
        bits(&flags),
        color(s.tab_color),
        opt(s.auto_filter, |a| a.to_string()),
        filters(
            s.filter_rules
                .iter()
                .filter(|r| r.0 < MAX_COLS)
                .map(|(col, r)| format!("{col}: {r:?}"))
        )
    ));
    for c in &s.columns {
        out.push(format!(
            "columns {} {} {} {} {} {} {}",
            c.first,
            c.last,
            opt(c.width, small),
            c.hidden,
            c.level,
            c.collapsed,
            opt(c.style, |s| s.to_string())
        ));
    }
    let v = &s.view;
    out.push(format!(
        "view {} {} {} {} {}",
        opt(v.zoom, |z| z.to_string()),
        bits(&[v.hide_headings, v.hide_zeros, v.show_formulas]),
        opt(v.mode.clone(), |m| m),
        v.corner.0,
        v.corner.1
    ));
    let p = &s.page;
    let flags = [
        p.landscape,
        p.gridlines,
        p.headings,
        p.center_horizontally,
        p.center_vertically,
        p.over_then_down,
        p.black_and_white,
        p.draft,
    ];
    let list = |all: &[u32]| {
        let all = all.iter().map(ToString::to_string);
        all.collect::<Vec<_>>().join(",")
    };
    out.push(format!(
        "page {} {} {} {} {} {} {} {} {} {:?} {:?}",
        p.paper,
        p.scale,
        opt(p.fit, |f| format!("{}x{}", f.0, f.1)),
        p.margins.map(small).join(","),
        p.edges.map(small).join(","),
        bits(&flags),
        opt(p.first_page, |n| n.to_string()),
        list(&p.row_breaks),
        list(&p.col_breaks),
        p.header,
        p.footer
    ));
    if !s.merges.is_empty() {
        out.push(format!("merges {}", areas(&s.merges)));
    }
    if let Some(p) = &s.protection {
        out.push(format!(
            "protection {} {}",
            p.password.is_some(),
            p.allowed.join(",")
        ));
    }
    for r in &s.edit_ranges {
        out.push(format!(
            "range {} {} {}",
            r.name,
            areas(&r.areas),
            r.has_password
        ));
    }
    out.extend(s.tables.iter().map(table));
    for p in &s.pivots {
        out.push(format!("pivot {} {} {}", p.name, p.area, p.part));
    }
    out.extend(s.conditional.iter().map(rule));
    for v in &s.validations {
        let flags = [
            v.ignore_blank,
            v.hide_dropdown,
            v.show_message,
            v.show_error,
        ];
        out.push(format!(
            "validation {} {} {} {} {} {} {} | {:?} {:?} {:?} {:?}",
            areas(&v.areas),
            v.kind,
            v.operator,
            opt(v.formula1.clone(), |f| f),
            opt(v.formula2.clone(), |f| f),
            v.alert,
            bits(&flags),
            v.title,
            v.message,
            v.error_title,
            v.error
        ));
    }
    for d in s.drawings.iter().chain(&s.hidden_drawings) {
        let kind = match &d.kind {
            DrawingKind::Picture { part, .. } => format!("picture {part}"),
            DrawingKind::Chart(chart) => format!("chart {}", chart.plots.len()),
            DrawingKind::Shape(shape) => format!("shape {} {:?}", shape.outline, shape.text),
            DrawingKind::Slicer(own) => format!("slicer {}", slicer(own)),
            DrawingKind::Other(what) => format!("other {what}"),
        };
        let at = &d.anchor.from;
        out.push(format!("drawing {} {} {} {kind}", d.name, at.row, at.col));
    }
    for b in &s.buttons {
        let at = &b.anchor.from;
        out.push(format!(
            "button {} {:?} {} {} {}",
            b.macro_name, b.text, at.row, at.col, b.is_drawing
        ));
    }
    for (area, text) in &s.links {
        out.push(format!("link {area} {text}"));
    }
    for (area, text) in &s.link_tips {
        out.push(format!("tip {area} {text}"));
    }
    for c in &s.comments {
        let talk = c
            .talk
            .iter()
            .map(|r| format!("{}: {} {} {}", r.author, r.text, r.date, r.is_done));
        out.push(format!(
            "comment {} {} {} {:?} {} {} | {}",
            c.row,
            c.col,
            c.author,
            c.text,
            c.is_shown,
            opt(c.size, |s| format!("{}x{}", small(s.0), small(s.1))),
            talk.collect::<Vec<_>>().join(" / ")
        ));
    }
    for (number, row) in s.rows.iter() {
        let flags = [row.custom_height, row.hidden, row.collapsed];
        out.push(format!(
            "row {} {} {} {} {}",
            number + 1,
            opt(row.height, small),
            bits(&flags),
            row.level,
            opt(row.style, |s| s.to_string())
        ));
        let cells = row.cells.iter();
        out.extend(cells.map(|(col, c)| format!("{} {}", Area::cell(number, *col), cell(c))));
    }
}

/// Everything about a workbook that is read here, and not in the packages below.
fn book_lines(book: &Workbook) -> Vec<String> {
    let mut out = vec![format!(
        "book {} {} {} styles {} {} theme {} {} {}",
        book.date1904,
        book.active,
        opt(book.code_name.clone(), |n| n),
        book.styles.len(),
        book.named_styles.len(),
        book.theme.major_font,
        book.theme.minor_font,
        book.theme
            .colors
            .iter()
            .map(|c| to_hex(*c))
            .collect::<String>()
    )];
    out.push(format!(
        "lock {} {}",
        book.lock.structure,
        book.lock.password.is_some()
    ));
    out.push(format!("texts {:?}", book.properties.texts.join("|")));
    for (name, own) in &book.properties.custom {
        out.push(format!("property {name} {}", value(own)));
    }
    for n in &book.names {
        out.push(format!(
            "name {} {} {} {} {}",
            n.name,
            opt(n.sheet, |s| s.to_string()),
            n.formula,
            n.hidden,
            n.comment
        ));
    }
    for sheet in &book.sheets {
        sheet_lines(sheet, &mut out);
    }
    out.extend(book.notes.iter().map(|n| format!("note {n}")));
    out
}

fn read_lines(bytes: &[u8]) -> Vec<String> {
    match crate::sheets::read(bytes, "a.xlsx") {
        Ok(book) => book_lines(&book),
        Err(_) => vec!["error".to_owned()],
    }
}

#[test]
fn workbooks_are_read() {
    for (name, text) in BOOKS {
        let made = read_lines(&pack(&parts_of(text)));
        let made: Vec<Json> = made.into_iter().map(|line| json!(line)).collect();
        expect(AREA, &format!("read_{name}.json"), lines(&made));
    }
}

/// What attributes and texts of a part are replaced with.
const VALUES: [&str; 40] = [
    "",
    "0",
    "1",
    "true",
    "x",
    "-1",
    "2",
    "17",
    "4294967296",
    "1048576",
    "1048577",
    "16384",
    "A1",
    "B2:C3",
    "XFD1048576",
    "C5",
    "A1:B2 D4",
    "s",
    "str",
    "b",
    "e",
    "inlineStr",
    "d",
    "n",
    "shared",
    "array",
    "dataTable",
    "0.5",
    "1e999",
    "-0",
    " 7 ",
    "A1+1",
    "=B2",
    "#REF!",
    "rId2",
    "rId1",
    "é",
    "_x0041_",
    "off",
    "99999999999999999999",
];

/// Changes one attribute, text, or empty element of an XML text.
fn change(source: &str, random: &mut Random) -> String {
    let mut pieces: Vec<String> = source.split('<').map(str::to_owned).collect();
    if pieces.len() < 2 {
        return source.to_owned();
    }
    let at = 1 + random.below(pieces.len() - 1);
    let value = VALUES[random.below(VALUES.len())];
    let kind = random.below(6);
    let piece = pieces[at].clone();
    if kind == 0 && piece.ends_with("/>") {
        pieces.remove(at);
    } else if kind == 1 && piece.ends_with("/>") {
        pieces.insert(at, piece);
    } else if kind == 2 && piece.contains('>') && !piece.ends_with('>') {
        pieces[at] = format!("{}>{value}", &piece[..piece.find('>').unwrap()]);
    } else if !piece.contains("xmlns") && piece.contains("=\"") {
        let starts: Vec<usize> = piece.match_indices("=\"").map(|m| m.0 + 2).collect();
        let start = starts[random.below(starts.len())];
        let end = start + piece[start..].find('"').unwrap();
        pieces[at] = format!("{}{value}{}", &piece[..start], &piece[end..]);
    }
    pieces.join("<")
}

/// Mostly a sheet, since it has the most to read.
fn changed_parts(parts: &[(String, String)], random: &mut Random) -> Vec<(String, String)> {
    let mut parts = parts.to_vec();
    for _ in 0..1 + random.below(3) {
        let mut at = random.below(parts.len());
        for _ in 0..3 {
            if !parts[at].0.contains("/worksheets/") {
                at = random.below(parts.len());
            }
        }
        if !parts[at].0.starts_with('[') {
            parts[at].1 = change(&parts[at].1, random);
        }
    }
    parts
}

#[test]
fn changed_workbooks_are_read() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut all = Vec::new();
    for (_, text) in BOOKS {
        let parts = parts_of(text);
        for _ in 0..1500 {
            let made = read_lines(&pack(&changed_parts(&parts, &mut random)));
            all.push(json!(hash(&made.join("\n"))));
        }
    }
    expect(AREA, "changed.json", lines(&all));
}

fn folder() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Everything as text, for finding out why a hash differs. Nothing without `COWORK_SHEETS_DETAIL`.
fn detail(name: &str, text: &str) {
    if let Some(folder) = std::env::var_os("COWORK_SHEETS_DETAIL") {
        std::fs::write(std::path::Path::new(&folder).join(name), text).unwrap();
    }
}

fn edited(bytes: &[u8], ops: Json) -> Vec<u8> {
    let ops = parse_ops(&ops).unwrap();
    edit_xlsx(bytes, &ops).unwrap().bytes
}

fn new_book(sheets: &[&str]) -> Vec<u8> {
    let sheets: Vec<String> = sheets.iter().map(|s| (*s).to_owned()).collect();
    blank_xlsx(&sheets).unwrap()
}

/// Books that the editor and the converters of Rust write.
fn make_books() -> Vec<(&'static str, Vec<u8>)> {
    let sales = json!({"op": "set", "range": "Data!A1", "as_typed": true, "values": [
        ["Region", "Product", "Day", "Sales", "Units"],
        ["North", "Desk", "2024-01-05", 100, 1],
        ["South", "Desk", "2024-01-20", 200, 2],
        ["North", "Lamp", "2024-02-03", 30, 3],
        ["South", "Lamp", "2024-04-11", 40, 4],
        ["", "Desk", "2025-04-12", 50, "=B2&\" x\""]
    ]});
    let table = edited(
        &new_book(&["Data", "Notes"]),
        json!([sales,
            {"op": "add_table", "range": "Data!A1:E6", "name": "Sales"},
            {"op": "add_slicer", "table": "Sales", "field": "Product", "caption": "What & why", "columns": 2},
            {"op": "add_slicer", "table": "Sales", "field": "Day", "at": "H12", "style": "SlicerStyleDark3"},
            {"op": "add_slicer", "table": "Sales", "field": "Region", "at": "M2"},
            {"op": "slice", "slicer": "Product", "select": ["Desk"]}
        ]),
    );
    let pivots = edited(
        &new_book(&["Data", "Notes"]),
        json!([sales,
            {"op": "create_pivot", "source": "Data!A1:E6", "sheet": "Pivot", "rows": ["Region"], "columns": ["Product"], "values": ["Sales"]},
            {"op": "create_pivot", "source": "Data!A1:E6", "at": "Pivot!H1", "name": "Second", "rows": ["Product"], "values": ["Units"]},
            {"op": "add_slicer", "pivot": "PivotTable1", "field": "Region", "at": "A12"},
            {"op": "add_slicer", "pivot": "PivotTable1", "field": "Product", "caption": "What", "columns": 2, "at": "F12"},
            {"op": "add_slicer", "pivot": "PivotTable1", "field": "Day", "timeline": true, "at": "K12"},
            {"op": "change_slicer", "slicer": "Region", "pivots": ["PivotTable1", "Second"]},
            {"op": "slice", "slicer": "Region", "select": ["North"]},
            {"op": "slice", "slicer": "Day", "from": "2024-02-01", "to": "2024-04-30"}
        ]),
    );
    let budget = edited(
        &new_book(&["Budget", "Notes & more"]),
        json!([
            {"op": "set", "range": "Budget!A1", "values": [
                ["Item", "Plan", "Actual", "Rest"], ["Desk", 12.5, 11, "=B2-C2"], ["  Lamp ", 7, 9, "=B3-C3"],
                ["Chair_x0041_", 1e20, true, "=SUM(B2:B4)"]]},
            {"op": "format", "range": "Budget!A1:D1", "bold": true, "locked": false},
            {"op": "add_chart", "sheet": "Budget", "type": "column", "range": "A1:C4", "title": "Costs", "at": "F2"},
            {"op": "add_shape", "sheet": "Budget", "type": "oval", "at": "F22", "name": "A", "text": "x"},
            {"op": "conditional_format", "range": "Budget!D2:D4", "rule": {"type": "cell", "operator": ">", "value": "=$B$4"}, "format": {"fill": "#FFC7CE"}},
            {"op": "validation", "range": "Budget!B2:B4", "type": "whole", "operator": ">=", "value": 0},
            {"op": "define_name", "name": "Rate", "refers_to": "=Budget!$B$2", "comment": "All"},
            {"op": "link", "range": "Budget!A3", "address": "https://example.com/a?b=1&c=2"},
            {"op": "note", "range": "Budget!B2", "text": "Two desks", "author": "Ann"},
            {"op": "merge", "range": "Budget!A7:C8"},
            {"op": "rows", "rows": "Budget!1", "height": 30},
            {"op": "columns", "columns": "Budget!A:B", "width": 22},
            {"op": "freeze", "sheet": "Budget", "rows": 1, "columns": 1},
            {"op": "page_setup", "sheet": "Budget", "print_area": "A1:D4"},
            {"op": "auto_filter", "range": "Budget!A1:D4"},
            {"op": "document_properties", "title": "Plan", "custom": {"Version": 3, "Done": false}},
            {"op": "protect_sheet", "sheet": "Budget", "allow": ["sort"]},
            {"op": "sheet_view", "sheet": "Notes & more", "hidden": true, "very_hidden": true}
        ]),
    );
    let mut all = vec![("table", table), ("pivots", pivots), ("budget", budget)];
    for (name, file) in [
        ("ods", "workbook.ods"),
        ("xls", "workbook.xls"),
        ("xls_macros", "macros.xls"),
        ("xlsb", "macros.xlsb"),
    ] {
        let bytes = std::fs::read(folder().join(file)).unwrap();
        all.push((name, modern(&bytes, file).unwrap().0.into_owned()));
    }
    all
}

/// The same from the fixtures, since the files have a time in them.
fn made_books() -> Vec<(&'static str, Vec<u8>)> {
    let own = |name: &str| folder().join(format!("interop/{AREA}/made/{name}.xlsx"));
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            for (name, bytes) in make_books() {
                std::fs::create_dir_all(own(name).parent().unwrap()).unwrap();
                std::fs::write(own(name), bytes).unwrap();
            }
        });
    }
    [
        "table",
        "pivots",
        "budget",
        "ods",
        "xls",
        "xls_macros",
        "xlsb",
    ]
    .map(|name| (name, std::fs::read(own(name)).unwrap()))
    .into()
}

/// The parts of a file that are text.
fn text_parts(bytes: &[u8]) -> Vec<(String, String)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut parts = Vec::new();
    for i in 0..zip.len() {
        let mut own = zip.by_index(i).unwrap();
        let mut bytes = Vec::new();
        own.read_to_end(&mut bytes).unwrap();
        if let Ok(text) = String::from_utf8(bytes) {
            parts.push((own.name().unwrap().into_owned(), text));
        }
    }
    parts
}

fn part(bytes: &[u8], name: &str) -> String {
    let own = text_parts(bytes).into_iter().find(|p| p.0 == name);
    own.map_or_else(|| "(none)".into(), |p| p.1)
}

#[test]
fn books_of_rust_are_read() {
    let mut all = Vec::new();
    for (name, bytes) in made_books() {
        let made = read_lines(&bytes).join("\n");
        detail(&format!("made_{name}.txt"), &made);
        all.push(json!([name, hash(&made)]));
    }
    expect(AREA, "made.json", lines(&all));
}

/// Changes bytes anywhere in an XML text, also in its tags. None when it is no text anymore.
fn scramble(source: &str, random: &mut Random) -> Option<String> {
    let mut bytes = source.as_bytes().to_vec();
    if bytes.is_empty() {
        return None;
    }
    let at = random.below(bytes.len());
    match random.below(3) {
        0 => bytes[at] = b"<>/=\"' &;c1rvf"[random.below(14)],
        1 => drop(bytes.remove(at)),
        _ => {
            let end = (at + random.below(40)).min(bytes.len());
            let piece = bytes[at..end].to_vec();
            let to = random.below(bytes.len());
            bytes.splice(to..to, piece);
        }
    }
    String::from_utf8(bytes).ok()
}

fn damaged_parts(parts: &[(String, String)], random: &mut Random) -> Vec<(String, String)> {
    let mut parts = parts.to_vec();
    for _ in 0..1 + random.below(2) {
        let at = random.below(parts.len());
        if random.below(2) == 0 {
            parts[at].1 = change(&parts[at].1, random);
        } else if let Some(new) = scramble(&parts[at].1, random) {
            parts[at].1 = new;
        }
    }
    parts
}

/// What differs between two versions of the parts.
fn damage(old: &[(String, String)], new: &[(String, String)]) -> String {
    let mut out = String::new();
    for ((name, a), (_, b)) in old.iter().zip(new).filter(|(a, b)| a != b) {
        let same = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
        let around = |text: &str| {
            let bytes = &text.as_bytes()[same.saturating_sub(50)..(same + 70).min(text.len())];
            String::from_utf8_lossy(bytes).into_owned()
        };
        out += &format!("{name}\n  old {}\n  new {}\n", around(a), around(b));
    }
    out
}

#[test]
fn damaged_workbooks_are_read() {
    let mut random = Random(0x1234_5678_9abc_def1);
    let mut all = Vec::new();
    let books = BOOKS
        .iter()
        .map(|b| (b.0, parts_of(b.1)))
        .chain(made_books().into_iter().map(|b| (b.0, text_parts(&b.1))));
    for (name, parts) in books {
        for round in 0..500 {
            let own = damaged_parts(&parts, &mut random);
            let made = read_lines(&pack(&own)).join("\n");
            detail(&format!("damaged_{name}_{round}.txt"), &made);
            detail(&format!("damage_{name}_{round}.txt"), &damage(&parts, &own));
            all.push(json!(hash(&made)));
        }
    }
    expect(AREA, "damaged.json", lines(&all));
}

#[test]
fn new_workbooks_are_written() {
    let mut all = Vec::new();
    let mut add = |name: &str, bytes: Vec<u8>| {
        for (part, text) in text_parts(&bytes) {
            detail(&format!("written_{name}_{}", part.replace('/', "_")), &text);
            // Rust forgets the margins of headers and footers.
            let margins = text.find("<pageMargins ").unwrap_or(text.len());
            let rest = text[margins..]
                .find("/>")
                .map_or(text.len(), |e| margins + e);
            let text = format!("{}{}", &text[..margins], &text[rest..]);
            all.push(json!([name, part, hash(&text)]));
        }
    };
    add("blank", new_book(&["Sheet1", "B & \"C\""]));
    for (name, text) in BOOKS {
        let book = crate::sheets::read(&pack(&parts_of(text)), "a.xlsx").unwrap();
        add(name, to_xlsx(&book).unwrap());
    }
    for (name, bytes) in made_books() {
        let book = crate::sheets::read(&bytes, "a.xlsx").unwrap();
        add(name, to_xlsx(&book).unwrap());
    }
    expect(AREA, "written.json", lines(&all));
}

/// A sheet with random numbers, texts, dates, and holes.
fn grid(random: &mut Random) -> Vec<u8> {
    let mut rows = String::new();
    let holes = 2 + random.below(6);
    for r in 1..=9 {
        rows += &format!("<row r=\"{r}\">");
        for c in "ABCDEFG".chars() {
            rows += &match random.below(holes + 4) {
                0 => format!("<c r=\"{c}{r}\" t=\"inlineStr\"><is><t>t{r}</t></is></c>"),
                1 => format!("<c r=\"{c}{r}\" s=\"1\"><v>{}</v></c>", 45000 + r),
                2 => format!("<c r=\"{c}{r}\" t=\"inlineStr\"><is><t> </t></is></c>"),
                n if n < holes => format!("<c r=\"{c}{r}\"><v>{r}</v></c>"),
                _ => String::new(),
            };
        }
        rows += "</row>";
    }
    let part = |name: &str, text: String| (name.to_owned(), text);
    pack(&[
        part(
            "xl/workbook.xml",
            "<workbook><sheets><sheet name=\"My data\"/><sheet name=\"B\"/></sheets></workbook>"
                .into(),
        ),
        part(
            "xl/styles.xml",
            "<styleSheet><cellXfs><xf/><xf numFmtId=\"14\"/></cellXfs></styleSheet>".into(),
        ),
        part(
            "xl/worksheets/sheet1.xml",
            format!("<worksheet><sheetData>{rows}</sheetData></worksheet>"),
        ),
        part("xl/worksheets/sheet2.xml", "<worksheet/>".into()),
    ])
}

const RANGES: [&str; 14] = [
    "A1:C5",
    "A1:G9",
    "B2:B7",
    "A1:A4, C1:C4",
    "A1:D1, A3:D3",
    "A:D",
    "2:4",
    "C3",
    "B1:F2",
    "A1:B2, D1:D3",
    "'My data'!A1:B3, D1:D3",
    "A2:G2",
    "J1:K9",
    "D4:E9",
];

#[test]
fn chart_data_is_found() {
    let mut random = Random(77);
    let mut all = Vec::new();
    for _ in 0..400 {
        let book = crate::sheets::read(&grid(&mut random), "a.xlsx").unwrap();
        let mut said = Vec::new();
        for ranges in RANGES {
            let own = chart_data::parts(ranges).into_iter();
            let areas: Vec<Area> = own
                .map(|p| Area::parse(p.split('!').next_back().unwrap()).unwrap())
                .collect();
            let shape = random.below(6);
            let in_columns = [None, Some(true), Some(false)][shape % 3];
            let is_scatter = shape > 2;
            let data = match chart_data::read_block_by(&book, 0, &areas, is_scatter, in_columns) {
                Ok(data) => data,
                Err(message) => {
                    said.push(message);
                    continue;
                }
            };
            let area = |a: Option<Area>| opt(a, |a| a.to_string());
            let series = data.series.iter().map(|s| format!("{}={}", area(s.0), s.1));
            let series: Vec<String> = series.collect();
            said.push(format!("{}; {}", area(data.categories), series.join(", ")));

            // The chart of this data leads back to it, mostly.
            let absolute = |a: Area| format!("'My data'!{a}");
            let series = data.series.iter().map(|s| Series {
                name_ref: s.0.map(absolute),
                categories_ref: data.categories.map(absolute),
                values_ref: Some(absolute(s.1)),
                ..Series::default()
            });
            let mut series: Vec<Series> = series.collect();
            match random.below(8) {
                0 => series.reverse(),
                1 => series[0].values_ref = Some("B!A1:A3".into()),
                2 => series[0].name_ref = None,
                _ => {}
            }
            let kind = if is_scatter {
                PlotKind::Scatter(true)
            } else {
                PlotKind::Pie(0.0)
            };
            let chart = Chart {
                plots: vec![Plot {
                    kind,
                    series,
                    secondary: false,
                    gap: 0.0,
                }],
                ..Chart::default()
            };
            for name in ["My data", "B"] {
                said.push(opt(chart_data::range_of(&book, name, &chart), |r| r));
            }
            said.push(opt(chart_data::blocks_of(&book, &chart), |b| {
                format!("{} {}", b.0, areas_text(&b.1))
            }));
        }
        for _ in 0..12 {
            let at = (random.below(12) as u32, random.below(9) as u32);
            said.push(chart_data::block_around(&book.sheets[0], at).to_string());
        }
        all.push(json!(hash(&said.join("\n"))));
        detail(&format!("chart_{}.txt", all.len() - 1), &said.join("\n"));
    }
    expect(AREA, "charts.json", lines(&all));
}

fn areas_text(all: &[Area]) -> String {
    areas(all)
}

#[test]
fn slicer_parts_are_written() {
    let mut all = Vec::new();
    let mut add = |name: String, doc: &Document| all.push(json!([name, doc.to_xml()]));
    let pivots: Vec<(String, PivotName)> = [("4", "A & B"), ("7", "x_x0041_")]
        .iter()
        .map(|(id, name)| {
            let own = PivotName {
                sheet: String::new(),
                name: (*name).to_owned(),
            };
            ((*id).to_owned(), own)
        })
        .collect();
    let old = "<x:worksheet xmlns:x=\"m\"><x:sheetData/><x:extLst><x:ext uri=\"other\"><a/></x:ext></x:extLst></x:worksheet>";
    for (name, kind) in [
        ("pivot", Kind::Pivot),
        ("table", Kind::Table),
        ("timeline", Kind::Timeline),
    ] {
        for (about, link) in [
            ("types", kind.cache_type()),
            ("types", kind.view_type()),
            ("links", kind.cache_link()),
            ("links", kind.view_link()),
            ("stems", kind.cache_stem()),
            ("stems", kind.view_stem()),
        ] {
            all_push_text(&mut add, format!("{name} {about}"), link);
        }
        for (about, text) in [
            ("new", "<worksheet xmlns=\"m\"><sheetData/></worksheet>"),
            ("old", old),
        ] {
            let mut doc = Document::parse(text).unwrap();
            slicer_parts::add_cache_entry(&mut doc.root, kind, "r:id", "rId1");
            slicer_parts::add_cache_entry(&mut doc.root, kind, "r:id", "rId2");
            slicer_parts::add_view_entry(&mut doc.root, kind, "r:id", "rId3");
            add(format!("{name} {about} added"), &doc);
            assert!(slicer_parts::has_view_entry(&doc.root, kind, "rId3"));
            slicer_parts::remove_entries(&mut doc.root, "rId2");
            slicer_parts::remove_entries(&mut doc.root, "rId3");
            add(format!("{name} {about} without two"), &doc);
            slicer_parts::remove_entries(&mut doc.root, "rId1");
            add(format!("{name} {about} without all"), &doc);
            let number = slicer_parts::cache_number(&mut doc.root, 12);
            assert_eq!(
                (number, slicer_parts::cache_number(&mut doc.root, 13)),
                (12, 12)
            );
            add(format!("{name} {about} number"), &doc);
        }
        let mut doc = slicer_parts::new_cache(kind, "Slicer_A", "My \"field\" _x0041_", 5);
        add(format!("{name} cache"), &doc);
        slicer_parts::set_pivots(&mut doc.root, &pivots);
        let item = |number, chosen, empty| Item {
            number,
            chosen,
            empty,
        };
        slicer_parts::set_items(
            &mut doc.root,
            &[
                item(0, true, false),
                item(3, false, true),
                item(1, true, true),
            ],
        );
        let mut state = State {
            chosen: Some((45000.0, 45030.0)),
            filter: Some((3, "A & B", "4")),
            bounds: Some((44000.0, 46000.0)),
            date1904: false,
        };
        slicer_parts::set_state(&mut doc.root, &state);
        add(format!("{name} cache with all"), &doc);
        state.chosen = None;
        state.bounds = None;
        slicer_parts::set_state(&mut doc.root, &state);
        slicer_parts::set_pivots(&mut doc.root, &pivots[1..]);
        slicer_parts::set_items(&mut doc.root, &[]);
        add(format!("{name} cache with less"), &doc);
        let mut doc = slicer_parts::new_views(kind);
        let view = slicer_parts::new_view(kind, "", "One <1>", "Slicer_A", "Caption & more");
        doc.root.push(view);
        add(format!("{name} views"), &doc);
        add(
            format!("{name} drawing"),
            &Document::new(slicer_parts::drawing(kind, "One <1>")),
        );
    }
    add(
        "table cache".into(),
        &slicer_parts::new_table_cache("Slicer_B", "A & B", 3, 2),
    );
    expect(AREA, "slicers.json", lines(&all));
}

fn all_push_text(add: &mut impl FnMut(String, &Document), name: String, text: &str) {
    add(
        name,
        &Document::new(crate::sheets::xml::Element::new("text").with("is", text)),
    );
}

/// A sheet without formulas, where the text after a change depends only on that change.
fn plain_sheet(random: &mut Random) -> Vec<u8> {
    let mut rows = String::new();
    let mut row = 0;
    for i in 0..60 {
        row += 1 + if random.below(4) == 0 {
            random.below(4)
        } else {
            0
        };
        let look = ["", " y=\"30\" w=\"1\"", " z=\"1\"", " x=\"&amp;\""][random.below(4)];
        rows += &format!(
            "<row r=\"{row}\"{look}><c r=\"A{row}\"><v>{}</v></c>",
            (i * 37) % 60
        );
        for c in "BCDE".chars() {
            rows += &match random.below(5) {
                0 => format!("<c r=\"{c}{row}\" t=\"inlineStr\"><is><t>t&lt;{row}</t></is></c>"),
                1 => format!("<c r=\"{c}{row}\" cm=\"1\"/>"),
                2 => format!(
                    "<c r=\"{c}{row}\" cm=\"1\"><v>{i}</v><extLst><ext uri=\"u\"/></extLst></c>"
                ),
                _ => String::new(),
            };
        }
        rows += "</row>";
    }
    let part = |name: &str, text: String| (name.to_owned(), text);
    pack(&[
        part(
            "xl/workbook.xml",
            "<workbook><sheets><sheet name=\"A\"/></sheets></workbook>".into(),
        ),
        part(
            "xl/styles.xml",
            "<styleSheet><cellXfs><xf/><xf numFmtId=\"2\"/></cellXfs></styleSheet>".into(),
        ),
        part(
            "xl/worksheets/sheet1.xml",
            format!("<worksheet><sheetData>{rows}</sheetData></worksheet>"),
        ),
    ])
}

#[test]
fn sheets_are_changed() {
    let mut random = Random(99);
    let mut all = Vec::new();
    for book in 0..40 {
        let mut bytes = plain_sheet(&mut random);
        for step in 0..12 {
            let kind = random.below(6);
            let at = random.below(70);
            let count = 1 + random.below(5);
            let ops = match kind {
                0 => json!([{"op": "insert_rows", "sheet": "A", "at": at + 1, "count": count}]),
                1 => json!([{"op": "delete_rows", "sheet": "A", "at": at + 1, "count": count}]),
                2 => json!([{"op": "insert_columns", "sheet": "A", "at": "C", "count": count}]),
                3 => json!([{"op": "delete_columns", "sheet": "A", "at": "D", "count": 1}]),
                _ => {
                    let col = ["B", "C", "F", "H"][random.below(4)];
                    json!([{"op": "set", "range": format!("A!{col}{}", at + 1), "value": count}])
                }
            };
            let ops = parse_ops(&ops).unwrap();
            if let Ok(new) = edit_xlsx(&bytes, &ops) {
                bytes = new.bytes;
            }
            let text = part(&bytes, "xl/worksheets/sheet1.xml");
            detail(&format!("sheet_{book}_{step}.xml"), &text);
            all.push(json!(hash(&text)));
        }
    }
    expect(AREA, "edits.json", lines(&all));
}

/// Prints how long the editor takes to open a large file and to change it, as the median of several runs (`COWORK_RUNS`, 5
/// if not given). A change gives the bytes of the new file, so it covers what the editor in Blood does in `edit` and `save`:
/// `COWORK_SHEETS_FILE=<file> cargo test --release -p cowork-office --lib sheet_files::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    use crate::sheets::edit::Known;

    fn step<T>(name: &str, runs: usize, mut run: impl FnMut() -> T) -> T {
        let mut times = Vec::new();
        let mut last = None;
        for _ in 0..runs {
            drop(last.take());
            let start = std::time::Instant::now();
            last = Some(run());
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        println!(
            "{name}: {:.1} ms (from {:.1} to {:.1})",
            times[runs / 2],
            times[0],
            times[runs - 1]
        );
        last.unwrap()
    }

    let runs = std::env::var("COWORK_RUNS").map_or(5, |runs| runs.parse().expect("a number"));
    let bytes = std::fs::read(std::env::var("COWORK_SHEETS_FILE").expect("a file")).unwrap();
    let known = step("open", runs, || Known::read(&bytes)).unwrap();
    let sheet = known.book.sheets[0].name.clone();
    let cases = [
        json!([{"op": "set", "range": format!("{sheet}!D3"), "value": 5}]),
        json!([{"op": "insert_rows", "sheet": sheet, "at": 1}]),
        json!([{"op": "format", "range": format!("{sheet}!B:B"), "bold": true}]),
    ];
    for ops in cases {
        let parsed = parse_ops(&ops).unwrap();
        step(&ops[0]["op"].to_string(), runs, || {
            known.edit(&bytes, &parsed)
        })
        .unwrap();
    }
}
