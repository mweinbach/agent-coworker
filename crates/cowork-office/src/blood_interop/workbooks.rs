//! Fixtures for `blood/workbooks`.
//!
//! The older workbooks of the other areas, also the damaged ones, become new ones, which are read, calculated,
//! drawn and saved as text here. Both sides make the files in the same way, and only hashes of what is
//! in them are kept.

use std::collections::BTreeMap;
use std::io::{Cursor, Read as _, Write as _};

use serde_json::{Value as Json, json};

use super::expect;
use crate::render::{Color, LaidOut, Op, PageSelection, Path, Transform};
use crate::sheets::convert::edit_file;
use crate::sheets::formula::{Scope, recalculate};
use crate::sheets::model::{
    Area, Cell, CondKind, CondRule, CondValue, DrawingKind, ErrorKind, MAX_COLS, Rgb, Sheet, Table,
    Value, Workbook,
};
use crate::sheets::older::convert_for;
use crate::sheets::slicers::{Face, Slicer, Targets};
use crate::sheets::styles::to_hex;

const AREA: &str = "workbooks";
const XLS: &str = include_str!("../../tests/fixtures/interop/sheet_xls/workbooks.json");
const XLS_PLACES: &str = include_str!("../../tests/fixtures/interop/sheet_xls/damaged.json");
const XLSB: &str = include_str!("../../tests/fixtures/interop/sheet_older/workbooks.json");
const CASES: &str = include_str!("../../tests/fixtures/interop/sheet_ods/cases.txt");
/// The font that the app brings along. All others are different on other computers.
const OWN_FONT: &str = "Noto Sans";
/// Of a workbook with more cells only their number is compared.
const MAX_CELLS: usize = 100_000;
/// How many damaged files there are of each format. The other areas have more of them.
const DAMAGED: usize = 600;

/// Texts that are put where they do not belong.
const PIECES: [&str; 32] = [
    "0",
    "-1",
    "1",
    "99999999999",
    "1e308",
    "NaN",
    "'",
    "[",
    "]",
    "#REF!",
    ";",
    "(",
    ")",
    "é",
    "",
    " ",
    "A",
    "A.A1:A.C9",
    "$A.$B$2",
    ".",
    ":",
    "true",
    "false",
    "1cm",
    "-5in",
    "#00ff00",
    "of:=",
    "\"\"",
    "{",
    "|",
    "..",
    "&#10;",
];

/// FNV-1a.
fn hash(text: &str) -> String {
    let state = text.bytes().fold(0xcbf2_9ce4_8422_2325, |state: u64, b| {
        (state ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{state:016x}")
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

/// A text with its breaks and quotation marks as in JSON.
fn quoted(text: &str) -> String {
    json!(text).to_string()
}

fn error(e: ErrorKind) -> String {
    e.as_str().to_owned()
}

fn value(v: &Value) -> String {
    match v {
        Value::Empty => "-".into(),
        Value::Number(n) => format!("n{}", number(*n)),
        Value::Text(t) => format!("t{}", quoted(t)),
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
        "page {} {} {} {} {} {} {} {} {} {} {}",
        p.paper,
        p.scale,
        opt(p.fit, |f| format!("{}x{}", f.0, f.1)),
        p.margins.map(small).join(","),
        p.edges.map(small).join(","),
        bits(&flags),
        opt(p.first_page, |n| n.to_string()),
        list(&p.row_breaks),
        list(&p.col_breaks),
        quoted(&p.header),
        quoted(&p.footer)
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
            "validation {} {} {} {} {} {} {} | {} {} {} {}",
            areas(&v.areas),
            v.kind,
            v.operator,
            opt(v.formula1.clone(), |f| f),
            opt(v.formula2.clone(), |f| f),
            v.alert,
            bits(&flags),
            quoted(&v.title),
            quoted(&v.message),
            quoted(&v.error_title),
            quoted(&v.error)
        ));
    }
    for d in s.drawings.iter().chain(&s.hidden_drawings) {
        let kind = match &d.kind {
            DrawingKind::Picture { part, .. } => format!("picture {part}"),
            DrawingKind::Chart(chart) => format!("chart {}", chart.plots.len()),
            DrawingKind::Shape(shape) => format!("shape {} {}", shape.outline, quoted(&shape.text)),
            DrawingKind::Slicer(own) => format!("slicer {}", slicer(own)),
            DrawingKind::Other(what) => format!("other {what}"),
        };
        let at = &d.anchor.from;
        out.push(format!("drawing {} {} {} {kind}", d.name, at.row, at.col));
    }
    for b in &s.buttons {
        let at = &b.anchor.from;
        out.push(format!(
            "button {} {} {} {} {}",
            b.macro_name,
            quoted(&b.text),
            at.row,
            at.col,
            b.is_drawing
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
            "comment {} {} {} {} {} {} | {}",
            c.row,
            c.col,
            c.author,
            quoted(&c.text),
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
    out.push(format!(
        "texts {}",
        quoted(&book.properties.texts.join("|"))
    ));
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

/// The files of `cases.txt`: the name of each, the tables and the parts.
type Case = (
    &'static str,
    &'static str,
    Vec<(&'static str, &'static str)>,
);

fn cases() -> Vec<Case> {
    CASES
        .strip_prefix("=== ")
        .expect("a case")
        .strip_suffix('\n')
        .expect("an end")
        .split("\n=== ")
        .map(|case| {
            let mut parts = case.split("\n--- ").map(|part| {
                let (name, text) = part.split_once('\n').expect("a name");
                (name, text)
            });
            let (name, tables) = parts.next().expect("the tables");
            (name, tables, parts.collect())
        })
        .collect()
}

/// The parts of an OpenDocument file.
fn file_parts(all: &[Case], case: &Case) -> Vec<(String, String)> {
    let mut automatic = all[1].1.to_owned();
    let mut parts = vec![("styles.xml".to_owned(), all[0].1.to_owned())];
    for (name, text) in &case.2 {
        match *name {
            "automatic" => {
                let end = "</office:automatic-styles>";
                automatic = automatic.replace(end, &format!("{text}{end}"));
            }
            "styles.xml" => parts[0].1 = (*text).to_owned(),
            _ => parts.push(((*name).to_owned(), (*text).to_owned())),
        }
    }
    let tables = case.1;
    parts.push((
        "content.xml".to_owned(),
        format!(
            "<office:document-content>{automatic}<office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"
        ),
    ));
    parts
}

fn file_of(parts: &[(String, String)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .last_modified_time(zip::DateTime::default())
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in parts {
        writer.start_file(name.as_str(), options).unwrap();
        let content = match text.strip_prefix("hex:") {
            Some(picture) => (0..picture.len() / 2)
                .map(|i| u8::from_str_radix(&picture[2 * i..2 * i + 2], 16).expect("hex"))
                .collect(),
            None => text.clone().into_bytes(),
        };
        writer.write_all(&content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn parts_of(file: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut parts: Vec<_> = (0..archive.len())
        .map(|i| {
            let mut entry = archive.by_index(i).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            (entry.name().unwrap().into_owned(), content)
        })
        .collect();
    parts.sort();
    parts
}

fn zip_of(parts: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .last_modified_time(zip::DateTime::default())
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, content) in parts {
        writer.start_file(name.as_str(), options).unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// Damages the records of an .xls where they are in the file.
fn damage_in_place(noise: &mut Noise, records: &mut [u8]) {
    let length = records.len();
    match noise.pick(6) {
        0 => {
            // A stretch that is missing.
            let at = noise.pick(length);
            let size = noise.pick(200).min(length - at);
            records.copy_within(at + size.., at);
            records[length - size..].fill(0);
        }
        1 => {
            let at = noise.pick(length - 4);
            records[at..at + 4].fill(255);
        }
        2 => {
            // A stretch that is there twice.
            let at = noise.pick(length);
            let size = noise.pick(200).min(length - at);
            records.copy_within(at..length - size, at + size);
        }
        _ => {
            for _ in 0..=noise.pick(8) {
                let at = noise.pick(length);
                records[at] = noise.pick(256) as u8;
            }
        }
    }
}

/// Damages one binary part of an .xlsb.
fn damage_binary(noise: &mut Noise, content: &mut Vec<u8>) {
    let length = content.len();
    match noise.pick(5) {
        0 => content.truncate(noise.pick(length)),
        1 => {
            let at = noise.pick(length - 4);
            content[at..at + 4].fill(255);
        }
        2 => {
            // A stretch that is there twice.
            let at = noise.pick(length);
            let end = (at + noise.pick(200)).min(content.len());
            let stretch = content[at..end].to_vec();
            content.splice(at..at, stretch);
        }
        _ => {
            for _ in 0..=noise.pick(6) {
                let at = noise.pick(length);
                content[at] = noise.pick(256) as u8;
            }
        }
    }
}

/// Where the values of attributes are, and where elements begin.
fn places(text: &str) -> (Vec<(usize, usize)>, Vec<usize>) {
    let (mut values, mut elements) = (Vec::new(), Vec::new());
    let mut open = None;
    for (at, byte) in text.bytes().enumerate() {
        match (byte, open) {
            (b'"', None) if at > 0 && text.as_bytes()[at - 1] == b'=' => open = Some(at + 1),
            (b'"', Some(from)) => {
                values.push((from, at));
                open = None;
            }
            (b'<', None) => elements.push(at),
            _ => {}
        }
    }
    (values, elements)
}

/// Damages the text of a part.
fn damage_text(n: &mut Noise, text: &mut String) {
    let (values, elements) = places(text);
    if values.is_empty() || elements.is_empty() {
        return;
    }
    match n.pick(12) {
        // Values that are something else, which keeps the XML whole.
        0..=4 => {
            let (from, to) = values[n.pick(values.len())];
            text.replace_range(from..to, PIECES[n.pick(PIECES.len())]);
        }
        5..=7 => {
            let (from, to) = values[n.pick(values.len())];
            let (other, end) = values[n.pick(values.len())];
            let other = text[other..end].to_owned();
            text.replace_range(from..to, &other);
        }
        8 => {
            let (from, to) = values[n.pick(values.len())];
            text.insert_str(if n.pick(2) == 0 { from } else { to }, PIECES[n.pick(12)]);
        }
        // An attribute with another name.
        9 => {
            let (from, _) = values[n.pick(values.len())];
            text.insert(from - 2, 'x');
        }
        // A part of the text again, or missing.
        10 => {
            let first = n.pick(elements.len());
            let last = (first + 2 * n.pick(3)).min(elements.len() - 1);
            let part = text[elements[first]..elements[last]].to_owned();
            if n.pick(2) == 0 {
                text.insert_str(elements[first], &part);
            } else {
                text.replace_range(elements[first]..elements[last], "");
            }
        }
        _ if n.pick(4) == 0 => text.truncate(elements[n.pick(elements.len())]),
        _ => text.insert(values[n.pick(values.len())].0, 'é'),
    }
}

/// Numbers that look random and are the same in Blood.
struct Noise(u64);

impl Noise {
    fn pick(&mut self, limit: usize) -> usize {
        self.0 = (self.0 * 1_103_515_245 + 12_345) & 0xFFFF_FFFF;
        ((self.0 >> 8) % limit as u64) as usize
    }
}

/// The text of a file in the fixtures of another area. Long runs of zeros and ones are short there.
fn unpacked(text: &str) -> Vec<u8> {
    let text = text
        .replace('*', &"A".repeat(64))
        .replace('-', &"/".repeat(64));
    data_encoding::BASE64.decode(text.as_bytes()).unwrap()
}

/// An old file with the end of its name.
struct Old {
    name: String,
    bytes: Vec<u8>,
}

fn xls_files() -> Vec<Vec<u8>> {
    let all: Vec<Json> = serde_json::from_str(XLS).unwrap();
    let mut files = vec![
        include_bytes!("../../tests/fixtures/workbook.xls").to_vec(),
        include_bytes!("../../tests/fixtures/macros.xls").to_vec(),
    ];
    files.extend(all[2..].iter().map(|c| unpacked(c[0].as_str().unwrap())));
    files
}

fn xlsb_files() -> Vec<Vec<u8>> {
    let all: Vec<Json> = serde_json::from_str(XLSB).unwrap();
    let mut files = vec![include_bytes!("../../tests/fixtures/macros.xlsb").to_vec()];
    files.extend(all[1..].iter().map(|c| unpacked(c[0].as_str().unwrap())));
    files
}

/// Every whole file, in the order of the fixture.
fn old_files() -> Vec<Old> {
    let mut out = Vec::new();
    for (i, bytes) in xls_files().into_iter().enumerate() {
        out.push(Old {
            name: format!("{i}.xls"),
            bytes,
        });
    }
    for (i, bytes) in xlsb_files().into_iter().enumerate() {
        out.push(Old {
            name: format!("{i}.xlsb"),
            bytes,
        });
    }
    let bytes = include_bytes!("../../tests/fixtures/workbook.ods").to_vec();
    out.push(Old {
        name: "workbook.ods".into(),
        bytes,
    });
    let all = cases();
    // The last one repeats cells without an end.
    for case in &all[2..all.len() - 1] {
        let bytes = file_of(&file_parts(&all, case));
        out.push(Old {
            name: format!("{}.ods", case.0),
            bytes,
        });
    }
    out
}

/// Puts the own font in the place of all others that the new files name.
fn with_own_font(bytes: &[u8]) -> Vec<u8> {
    let parts: Vec<_> = parts_of(bytes)
        .into_iter()
        .map(|(name, content)| match String::from_utf8(content) {
            Ok(text) if name.ends_with(".xml") => (name, own_font_text(&text).into_bytes()),
            Ok(text) => (name, text.into_bytes()),
            Err(e) => (name, e.into_bytes()),
        })
        .collect();
    zip_of(&parts)
}

fn own_font_text(text: &str) -> String {
    // The own font has no letters of Asia.
    let kept = |c: char| if c > '\u{2fff}' { 'x' } else { c };
    let text: String = text.chars().map(kept).collect();
    // What is around a page has a font that no file names.
    let mut text = text
        .replace("oddHeader", "evenHeader")
        .replace("oddFooter", "evenFooter")
        .replace(" headings=\"1\"", "");
    for start in ["<name val=\"", "<rFont val=\"", " typeface=\""] {
        let mut pieces = text.split(start);
        let mut out = pieces.next().unwrap_or_default().to_owned();
        for piece in pieces {
            out += start;
            // Names such as `+mn-lt` stand for a font of the theme.
            let end = if piece.starts_with('+') {
                0
            } else {
                piece.find('"').unwrap_or(0)
            };
            if end > 0 {
                out += OWN_FONT;
            }
            out += &piece[end..];
        }
        text = out;
    }
    text
}

/// What is on some pages: a hash of everything but numbers, and the sums of the places.
fn drawn(all: &LaidOut) -> Json {
    let pages = all.pages.iter().map(|p| {
        let mut own = Summary::default();
        own.add(&p.page.ops, Transform::identity());
        let size = (p.page.width * p.page.height).round();
        json!([
            p.label,
            size,
            own.steps,
            hash(&own.words),
            own.x.round(),
            own.y.round()
        ])
    });
    json!([
        all.total,
        pages.collect::<Vec<_>>(),
        hash(&all.notes.join("\n"))
    ])
}

#[derive(Default)]
struct Summary {
    steps: usize,
    words: String,
    x: f64,
    y: f64,
}

impl Summary {
    fn color(&mut self, c: Color) {
        self.words += &format!("{} {};", to_hex([c.r, c.g, c.b]), c.a);
    }

    fn point(&mut self, t: Transform, x: f32, y: f32) {
        let mut p = tiny_skia::Point::from_xy(x, y);
        t.map_point(&mut p);
        self.x += f64::from(p.x);
        self.y += f64::from(p.y);
    }

    fn path(&mut self, t: Transform, path: &Path) {
        // The first point is enough. Circles have other curves in Blood.
        if let Some(p) = path.points().first() {
            self.point(t, p.x, p.y);
        }
        self.words += &format!("path {};", path.points().len().min(20));
    }

    fn add(&mut self, ops: &[Op], t: Transform) {
        for op in ops {
            self.steps += 1;
            match op {
                Op::Group { transform, ops, .. } => {
                    self.steps -= 1;
                    self.add(ops, t.pre_concat(*transform));
                }
                Op::Path {
                    fill: None,
                    stroke: None,
                    ..
                } => self.steps -= 1,
                Op::Path {
                    path, fill, stroke, ..
                } => {
                    self.path(t, path);
                    if let Some(crate::render::Fill::Solid(c)) = fill {
                        self.color(*c);
                    }
                    if let Some(s) = stroke {
                        self.color(s.color);
                    }
                }
                Op::Glyphs(run) => {
                    self.point(t, run.x, run.y);
                    self.words += &format!("text {};", run.text);
                    self.color(run.color);
                }
                Op::Image { rect, .. } => {
                    self.point(t, rect.x, rect.y);
                    self.words += "picture;";
                }
                Op::Shadow { .. } => self.words += "shadow;",
                Op::Link { rect, url } => {
                    self.point(t, rect.x, rect.y);
                    self.words += &format!("link {url};");
                }
            }
        }
    }
}

/// Whether an array fills so many cells that Rust needs many gigabytes for it.
fn has_large_array(book: &Workbook) -> bool {
    let rows = book.sheets.iter().flat_map(|s| s.rows.iter());
    let mut arrays = rows.flat_map(|(_, r)| r.cells.iter().filter_map(|c| c.1.array()));
    arrays.any(|a| {
        let (rows, cols) = (a.bottom - a.top + 1, a.right - a.left + 1);
        rows as usize * cols as usize > MAX_CELLS
    })
}

/// Whether a formula is in the middle of an array, and nobody can say which of the two wins.
fn has_formula_in_array(book: &Workbook) -> bool {
    book.sheets.iter().any(|s| {
        let cells = || (s.rows.iter()).flat_map(|(row, r)| r.cells.iter().map(move |c| (row, c)));
        let arrays: Vec<(Area, u32, u32)> = cells()
            .filter_map(|(row, c)| c.1.array().map(|a| (a, row, c.0)))
            .collect();
        cells().any(|(row, c)| {
            c.1.formula.is_some()
                && (arrays.iter()).any(|a| a.0.contains(row, c.0) && (row, c.0) != (a.1, a.2))
        })
    })
}

/// Whether a result can be another one tomorrow.
fn changes_by_itself(book: &Workbook) -> bool {
    let rows = book.sheets.iter().flat_map(|s| s.rows.iter());
    let mut formulas = rows.flat_map(|(_, r)| r.cells.iter().filter_map(|c| c.1.formula.as_ref()));
    formulas.any(|f| ["NOW(", "TODAY(", "RAND"].iter().any(|n| f.contains(n)))
}

/// The values of formulas that are an area with several rows and columns around their own cell. As in
/// Excel they mean that cell itself and keep the value they have, where Rust says `#VALUE!`.
fn own_cells(book: &Workbook) -> BTreeMap<(usize, u32, u32), String> {
    let sheets = book.sheets.iter().enumerate();
    let cells = sheets.flat_map(|(i, s)| {
        (s.rows.iter()).flat_map(move |(row, r)| r.cells.iter().map(move |c| ((i, row, c.0), &c.1)))
    });
    cells
        .filter(|(at, cell)| {
            let formula = cell.formula.as_ref().filter(|_| cell.array().is_none());
            let area = formula.and_then(|f| Area::parse(&f.replace('$', "")));
            area.is_some_and(|a| a.top < a.bottom && a.left < a.right && a.contains(at.1, at.2))
        })
        .map(|(at, cell)| (at, value(&cell.value)))
        .collect()
}

/// All values after everything was calculated.
fn calculated(mut book: Workbook) -> Json {
    if changes_by_itself(&book) || has_large_array(&book) || has_formula_in_array(&book) {
        return Json::Null;
    }
    let own = own_cells(&book);
    recalculate(&mut book, Scope::All);
    let mut out = String::new();
    for (i, sheet) in book.sheets.iter().enumerate() {
        for (row, data) in sheet.rows.iter() {
            for (col, cell) in &data.cells {
                let kept = own.get(&(i, row, *col)).cloned();
                let shown = kept.unwrap_or_else(|| value(&cell.value));
                out += &format!("{} {shown}\n", Area::cell(row, *col));
            }
        }
    }
    json!(hash(&out))
}

/// Everything about one file: what is read, its text, its values after they were calculated.
/// Whether a note is about something that Blood keeps in files of older formats, so that only one
/// side has it. The packages that read these formats compare all of them.
fn is_own_note(note: &str) -> bool {
    [
        "ivot table",
        "before Excel 97",
        "Pictures behind the cells",
        "Pictures in headers and footers",
        "scenarios of sheets",
        "left out because they cannot be read",
        "as a cell or a value.",
        "as cells or values.",
    ]
    .iter()
    .any(|own| note.contains(own))
}

/// The lines without those about pivot tables, and without what a file says about itself.
fn common_lines(book: &Workbook) -> String {
    let mut all = book_lines(book);
    all.retain(|l| {
        let own = l.strip_prefix("note ").is_some_and(is_own_note);
        !own && !["pivot ", "texts ", "property "]
            .iter()
            .any(|start| l.starts_with(start))
    });
    all.join("\n")
}

fn common_text(text: &str) -> String {
    let own = |l: &&str| !l.strip_prefix("Note: ").is_some_and(is_own_note);
    text.split('\n').filter(own).collect::<Vec<_>>().join("\n")
}

fn common_notes(notes: &[String]) -> String {
    let all: Vec<&str> = notes.iter().map(String::as_str).collect();
    let all: Vec<&str> = all.into_iter().filter(|n| !is_own_note(n)).collect();
    all.join("\n")
}

fn facts(bytes: &[u8], name: &str) -> Result<Vec<Json>, String> {
    let book = crate::sheets::read(bytes, name)?;
    let rows = book.sheets.iter().flat_map(|s| s.rows.iter());
    let cells: usize = rows.map(|(_, r)| r.cells.len()).sum();
    // Their text would take a lot of room.
    if cells > MAX_CELLS {
        return Ok(vec![json!(cells)]);
    }
    let read = hash(&common_lines(&book));
    let text = hash(&common_text(&crate::sheets::to_text(bytes, name)?));
    Ok(vec![json!(read), json!(text), calculated(book)])
}

fn lines(name: &str, cases: &[Json]) {
    let lines: Vec<String> = cases.iter().map(Json::to_string).collect();
    expect(AREA, name, format!("[\n{}\n]\n", lines.join(",\n")));
}

fn book_font_is_here() -> bool {
    let book = crate::render::fonts::FontBook::shared();
    book.face(OWN_FONT, false, false).family == OWN_FONT
}

fn has_other_font(book: &Workbook) -> bool {
    (book.styles.iter()).any(|style| *style.font.name != *OWN_FONT)
}

/// Files of older formats: what is in them, and one sheet of each as text.
#[test]
fn old_workbooks_are_read() {
    let made = old_files().into_iter().map(|old| {
        let mut out = vec![json!(old.name)];
        match facts(&old.bytes, &old.name) {
            Ok(facts) => out.extend(facts),
            Err(message) => out.push(json!(message)),
        }
        if let Ok(saved) = edit_file(&old.bytes, &old.name, "out.csv", &[], None) {
            out.push(json!(hash(&String::from_utf8(saved.bytes).unwrap())));
            out.push(json!(hash(&common_notes(&saved.notes))));
        }
        Json::Array(out)
    });
    lines("read.json", &made.collect::<Vec<_>>());
}

/// The first pages of the new workbooks.
#[test]
fn old_workbooks_are_drawn() {
    if !book_font_is_here() {
        return;
    }
    let made = old_files().into_iter().map(|old| {
        let Some(Ok(new)) = convert_for(&old.bytes, &old.name, true) else {
            return Json::Null;
        };
        let new = with_own_font(&new.bytes);
        // A font without a name is that of the theme, and then the place of the text depends on the
        // fonts of the computer.
        if crate::sheets::read(&new, "a.xlsx").is_ok_and(|b| has_other_font(&b)) {
            return json!([old.name, null]);
        }
        let some = PageSelection { first: 0, count: 3 };
        // Rust stops at a scatter chart without values.
        match std::panic::catch_unwind(|| crate::sheets::layout(&new, "a.xlsx", some)) {
            Ok(Ok(all)) => json!([old.name, drawn(&all)]),
            Ok(Err(message)) => json!([old.name, message]),
            Err(_) => json!([old.name, null]),
        }
    });
    lines("drawn.json", &made.collect::<Vec<_>>());
}

/// Damaged files with names that Excel would repair, which Blood changes and Rust keeps, and one with a
/// shape from before Excel 97, which only Blood has a note about.
const OTHER_NOTES: [&str; 3] = ["d18.xls", "d63.xls", "d378.xlsb"];

/// What Rust makes of a damaged file. Nothing where it stops in tests.
fn damaged_facts(bytes: &[u8], name: &str) -> Json {
    match std::panic::catch_unwind(|| facts(bytes, name)) {
        Ok(Ok(facts)) if OTHER_NOTES.contains(&name) => json!([null, null, facts[2]]),
        Ok(Ok(facts)) => json!(facts),
        Ok(Err(message)) => json!(message),
        Err(_) => Json::Null,
    }
}

#[test]
fn damaged_xls_are_read() {
    let files = xls_files();
    let all: Vec<Json> = serde_json::from_str(XLS_PLACES).unwrap();
    let place = |file: usize, i: usize| all[0][file][i].as_u64().unwrap() as usize;
    let made = (0..DAMAGED).map(|seed| {
        let noise = &mut Noise(seed as u64 * 48_271 + 11);
        let number = seed % files.len();
        let mut file = files[number].clone();
        let (at, length) = (place(number, 0), place(number, 1));
        for _ in 0..=noise.pick(3) {
            damage_in_place(noise, &mut file[at..at + length]);
        }
        damaged_facts(&file, &format!("d{seed}.xls"))
    });
    lines("damaged_xls.json", &made.collect::<Vec<_>>());
}

#[test]
fn damaged_xlsb_are_read() {
    let packages: Vec<_> = xlsb_files().iter().map(|f| parts_of(f)).collect();
    let made = (0..DAMAGED).map(|seed| {
        let noise = &mut Noise(seed as u64 * 48_271 + 11);
        let mut parts = packages[seed % packages.len()].clone();
        let is_binary = |name: &str| name.ends_with(".bin") && !name.contains("vbaProject");
        let binary: Vec<usize> = (0..parts.len())
            .filter(|i| is_binary(&parts[*i].0))
            .collect();
        for _ in 0..=noise.pick(2) {
            let part = binary[noise.pick(binary.len())];
            if parts[part].1.len() > 4 {
                damage_binary(noise, &mut parts[part].1);
            }
        }
        damaged_facts(&zip_of(&parts), &format!("d{seed}.xlsb"))
    });
    lines("damaged_xlsb.json", &made.collect::<Vec<_>>());
}

#[test]
fn damaged_ods_are_read() {
    let all = cases();
    let made = (0..DAMAGED).map(|seed| {
        let mut noise = Noise(seed as u64 * 48_271 + 11);
        // The last one is slow, because it repeats cells without an end.
        let case = &all[2 + seed % (all.len() - 3)];
        let mut parts = file_parts(&all, case);
        for _ in 0..noise.pick(5) + 1 {
            let part = noise.pick(parts.len() + 2).min(parts.len() - 1);
            damage_text(&mut noise, &mut parts[part].1);
        }
        damaged_facts(&file_of(&parts), &format!("d{seed}.ods"))
    });
    lines("damaged_ods.json", &made.collect::<Vec<_>>());
}

/// Prints how long a file takes to be read, to become text, and to be drawn. `COWORK_WORKBOOK=<file> cargo test --release
/// -p cowork-office --lib blood_interop::workbooks::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    use crate::render::{PdfMetadata, write_pdf};
    use crate::sheets;

    fn step<T>(name: &str, run: impl FnOnce() -> T) -> T {
        let start = std::time::Instant::now();
        let result = run();
        println!("{name}: {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
        result
    }

    let name = std::env::var("COWORK_WORKBOOK").expect("a file");
    let bytes = std::fs::read(&name).unwrap();
    step("read", || sheets::read(&bytes, &name)).unwrap();
    step("to_text", || sheets::to_text(&bytes, &name)).unwrap();
    for first in [0, 499] {
        let pages = PageSelection { first, count: 3 };
        let made = step("open and draw 3 pages", || {
            sheets::layout(&bytes, &name, pages)
        });
        println!("from page {} of {}", first + 1, made.unwrap().total);
    }
    let all = step("open and draw all", || {
        sheets::layout(&bytes, &name, PageSelection::ALL)
    });
    let all = all.unwrap();
    let pages: Vec<_> = all.pages.iter().map(|p| &p.page).collect();
    let metadata = PdfMetadata {
        title: None,
        author: None,
    };
    let pdf = step("write the PDF", || write_pdf(&pages, &metadata)).unwrap();
    println!("{} pages, {} bytes", pages.len(), pdf.len());
}
