//! Fixtures for `blood/sheet_parts`.
//!
//! Parts are read as they are, and with random changes that both sides make in the same way. Of the
//! changed ones only hashes are kept.

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256, Sha384, Sha512};

use super::expect;
use crate::progress::Progress;
use crate::sheets::charts::{Axis, Chart, PlotKind};
use crate::sheets::csv::{decode, dialect, write_csv};
use crate::sheets::edit::{edit_xlsx, parse_ops};
use crate::sheets::model::{
    Alignment, Anchor, Area, Borders, CellFill, Comment, CondKind, CondRule, Drawing, DrawingKind,
    Edge, ErrorKind, FileKind, Font, HAlign, LineStyle, Rgb, Shape, Sheet, Style, StyleChange,
    Table, VAlign, Validation, Value, Workbook,
};
use crate::sheets::numfmt::full_precision;
use crate::sheets::protection::{
    PARTS, Password, Protection, WorkbookLock, write_edit_range, write_lock, write_protection,
};
use crate::sheets::styles::{Change, PATTERNS, StylePatch, StyleSheet, read_theme, to_hex};
use crate::sheets::text::{Show, grid, workbook_text};
use crate::sheets::xml::{Document, Element};
use crate::sheets::{describe, find, part_bytes, read, write};

const AREA: &str = "sheet_parts";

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

    /// Yes once in so many times.
    fn one_in(&mut self, count: usize) -> bool {
        self.below(count) == 0
    }

    fn color(&mut self) -> Rgb {
        let bits = self.next();
        [bits as u8, (bits >> 8) as u8, (bits >> 16) as u8]
    }
}

/// FNV-1a.
fn hash(text: &str) -> Json {
    let state = text.bytes().fold(0xcbf2_9ce4_8422_2325, |state: u64, b| {
        (state ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    json!(format!("{state:016x}"))
}

/// What attributes and texts of a part are replaced with.
const VALUES: [&str; 26] = [
    "",
    "0",
    "1",
    "true",
    "x",
    "-1",
    "2",
    "5400000",
    "FF00FF",
    "accent2",
    "90",
    "150",
    "none",
    "b",
    "9999",
    "0.5",
    "val 30000",
    "t",
    "solid",
    "dash",
    "ctr",
    "stacked",
    "A1:B2",
    "7",
    "rId2",
    "é",
];

/// Changes one attribute, text, or empty element of an XML text.
fn change(source: &str, random: &mut Random) -> String {
    let mut pieces: Vec<String> = source.split('<').map(str::to_owned).collect();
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

fn small(v: f32) -> String {
    format!("{:.3}", f64::from(v))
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

fn font(f: &Font) -> String {
    let flags = bits(&[f.bold, f.italic, f.underline, f.strike]);
    format!(
        "{} {} {flags} {} {}",
        f.name,
        small(f.size),
        f.script,
        color(f.color)
    )
}

fn fill(f: Option<&CellFill>) -> String {
    opt(f, |f| match f {
        CellFill::Solid(c) => to_hex(*c),
        CellFill::Gradient(degrees, stops) => {
            let stops = stops
                .iter()
                .map(|s| format!("{}{}", small(s.0), to_hex(s.1)));
            format!(
                "{}:{}",
                small(*degrees),
                stops.collect::<Vec<_>>().join(",")
            )
        }
    })
}

fn borders(b: &Borders) -> String {
    [
        b.left,
        b.right,
        b.top,
        b.bottom,
        b.diagonal_up,
        b.diagonal_down,
    ]
    .map(|e| {
        opt(e, |e| {
            let name = LineStyle::NAMES.iter().find(|n| n.1 == e.style).unwrap().0;
            format!("{name}{}", to_hex(e.color))
        })
    })
    .join(",")
}

fn align(a: &Alignment) -> String {
    let flags = bits(&[a.wrap, a.shrink]);
    let sides = format!("{:?} {:?}", a.horizontal, a.vertical).to_lowercase();
    format!("{sides} {flags} {} {}", a.indent, a.rotation)
}

fn style(s: &Style) -> String {
    format!(
        "{} | {} | {} | {} | {} | {} | {}",
        font(&s.font),
        fill(s.fill.as_ref()),
        borders(&s.borders),
        align(&s.align),
        s.number_format,
        bits(&[s.unlocked, s.hides_formula]),
        s.cell_style.as_deref().unwrap_or("-")
    )
}

fn style_change(c: &StyleChange) -> String {
    let flags = [c.bold, c.italic, c.underline, c.strike].map(|f| opt(f, |f| bits(&[f])));
    format!(
        "{} {} | {} | {} | {}",
        flags.concat(),
        color(c.color),
        fill(c.fill.as_ref()),
        borders(&c.borders),
        c.number_format.as_deref().unwrap_or("-")
    )
}

/// Everything that is read from `styles.xml`.
fn style_lines(sheet: &StyleSheet) -> Vec<String> {
    let mut out: Vec<String> = sheet.cell_styles().iter().map(style).collect();
    for n in sheet.named_styles() {
        let has = [
            n.has.number,
            n.has.font,
            n.has.fill,
            n.has.border,
            n.has.alignment,
        ];
        out.push(format!("{}: {} {}", n.name, bits(&has), style(&n.style)));
    }
    out.extend(sheet.changes().iter().map(style_change));
    for id in 0..4 {
        let colors = [true, false].map(|is_fill| color(sheet.filter_color(id, is_fill)));
        out.push(format!(
            "{} {}",
            colors.join(" "),
            sheet.format_of(id as u32)
        ));
    }
    out
}

fn edge(random: &mut Random) -> Change<Edge> {
    match random.below(6) {
        0 => Change::Clear,
        1 => Change::Set(Edge {
            style: LineStyle::NAMES[random.below(13)].1,
            color: random.color(),
        }),
        _ => Change::Keep,
    }
}

fn paint(random: &mut Random) -> Change<Rgb> {
    match random.below(5) {
        0 => Change::Clear,
        1 => Change::Set(random.color()),
        _ => Change::Keep,
    }
}

fn some<T>(random: &mut Random, make: impl Fn(&mut Random) -> T) -> Option<T> {
    random.one_in(5).then(|| make(random))
}

const FORMATS: [&str; 6] = [
    "General",
    "0.00",
    "0.000",
    "0 \"<kr>\"",
    "yyyy-mm-dd",
    "[Red]0",
];
const FONTS: [&str; 3] = ["Arial", "A & B", "Calibri"];
const HALIGNS: [HAlign; 7] = [
    HAlign::General,
    HAlign::Left,
    HAlign::Center,
    HAlign::Right,
    HAlign::Fill,
    HAlign::Justify,
    HAlign::CenterAcross,
];
const VALIGNS: [VAlign; 3] = [VAlign::Top, VAlign::Center, VAlign::Bottom];

fn patch(random: &mut Random) -> StylePatch {
    let is_on = |r: &mut Random| r.one_in(2);
    StylePatch {
        bold: some(random, is_on),
        italic: some(random, is_on),
        underline: some(random, is_on),
        strike: some(random, is_on),
        font: some(random, |r| FONTS[r.below(3)].to_owned()),
        size: some(random, |r| r.below(40) as f64 / 2.0 + 1.0),
        color: paint(random),
        fill: paint(random),
        number_format: some(random, |r| FORMATS[r.below(6)].to_owned()),
        horizontal: some(random, |r| HALIGNS[r.below(7)]),
        vertical: some(random, |r| VALIGNS[r.below(3)]),
        wrap: some(random, is_on),
        shrink: some(random, is_on),
        indent: some(random, |r| r.below(4) as u8),
        rotation: some(random, |r| r.below(181) as i16 - 90),
        script: some(random, |r| r.below(3) as i8 - 1),
        locked: some(random, is_on),
        hides_formula: some(random, is_on),
        pattern: random
            .one_in(12)
            .then(|| (PATTERNS[random.below(17)].to_owned(), random.color())),
        gradient: random
            .one_in(12)
            .then(|| (45.0, vec![random.color(), random.color(), random.color()])),
        left: edge(random),
        right: edge(random),
        top: edge(random),
        bottom: edge(random),
    }
}

const STYLES: &str = include_str!("../../tests/fixtures/interop/sheet_parts/styles.xml");

fn open_styles(xml: &str) -> StyleSheet {
    let theme = include_str!("../../tests/fixtures/interop/sheet_parts/theme.xml");
    let theme = read_theme(&Document::parse(theme).unwrap());
    StyleSheet::new(Document::parse(xml).unwrap(), theme)
}

#[test]
fn styles_are_read() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut all = vec![json!(style_lines(&open_styles(STYLES)))];
    for _ in 0..60 {
        let mut said = String::new();
        for _ in 0..10 {
            let xml = change(STYLES, &mut random);
            said.push_str(&style_lines(&open_styles(&xml)).join("\n"));
        }
        all.push(hash(&said));
    }
    expect(AREA, "styles.json", lines(&all));
}

/// Blood writes this for an underline that a conditional format takes away, and Rust nothing.
fn without_no_line(sheet: &StyleSheet) -> String {
    sheet.doc.to_xml().replace("<u val=\"none\"/>", "")
}

#[test]
fn styles_are_changed() {
    let mut random = Random(42);
    // With the newer names of the sides, this crate would add a second one to them.
    let source = STYLES.replace("start", "left").replace("<end", "<right");
    let mut sheet = open_styles(&source);
    let mut all = Vec::new();
    for round in 0..120 {
        let patch = patch(&mut random);
        let base = random.below(sheet.cell_styles().len() + 1) as u32;
        let id = match round % 6 {
            4 => sheet.add_change(&patch),
            5 => sheet.with_pivot_button(base, random.one_in(2)),
            _ => sheet.patched(base, &patch).unwrap(),
        };
        let run = sheet.run_font(base, None, &patch).to_xml();
        all.push(json!([id, run, hash(&without_no_line(&sheet))]));
    }
    all.push(json!(without_no_line(&sheet)));
    expect(AREA, "style_changes.json", lines(&all));
}

/// Texts with their places, as most lists have gaps.
fn points<T>(all: &[T], say: impl Fn(&T) -> Option<String>) -> String {
    let mut out = format!("{}[", all.len());
    for (i, item) in all.iter().enumerate() {
        if let Some(text) = say(item) {
            let _ = write!(out, "{i}={text};");
        }
    }
    out + "]"
}

fn text(t: &Option<String>) -> &str {
    t.as_deref().unwrap_or("-")
}

fn axis(a: &Axis) -> String {
    let numbers = [a.min, a.max, a.step, a.log].map(|n| opt(n, full_precision));
    let flags = bits(&[a.hidden, a.bare, a.gridlines, a.reversed]);
    format!("{} {} {} {flags}", a.title, numbers.join(","), a.format)
}

fn chart(c: &Chart) -> String {
    let mut out = format!("{} | {} | {:?}\n", c.part, c.title, c.legend);
    for a in [&c.category_axis, &c.value_axis, &c.second_axis] {
        let _ = writeln!(out, "axis {}", axis(a));
    }
    for plot in &c.plots {
        let kind = match plot.kind {
            PlotKind::Pie(hole) => format!("Pie({})", small(hole)),
            kind => format!("{kind:?}"),
        };
        let _ = writeln!(out, "{kind} {} {}", plot.secondary, small(plot.gap));
        for s in &plot.series {
            let number = |n: &Option<f64>| n.map(full_precision);
            let _ = writeln!(
                out,
                "{} {} {} {} {} {} {} {} {} {} {} {}",
                s.name,
                text(&s.name_ref),
                points(&s.categories, |c| (!c.is_empty()).then(|| c.clone())),
                text(&s.categories_ref),
                points(&s.xs, number),
                points(&s.values, number),
                text(&s.values_ref),
                s.format,
                color(s.color),
                points(&s.point_colors, |c| Some(format!("{}{}", c.0, to_hex(c.1)))),
                bits(&[s.markers, s.smooth, s.labels, s.percent_labels]),
                opt(s.width, small)
            );
        }
    }
    out + &c.missing.join(",")
}

fn shape(s: &Shape) -> String {
    format!(
        "{} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        s.outline,
        points(&s.handles, |h| Some(format!(
            "{}:{}",
            h.0,
            full_precision(h.1)
        ))),
        bits(&[s.is_text_box, s.is_line, s.bold, s.italic, s.underline]),
        s.text,
        text(&s.font),
        opt(s.size, small),
        color(s.color),
        format!("{:?}", s.align).to_lowercase(),
        bits(&[s.is_centered, s.is_at_bottom, s.arrows[0], s.arrows[1]]),
        color(s.fill),
        small(s.transparency),
        color(s.line),
        small(s.weight),
        text(&s.dash)
    )
}

fn anchor(a: &Anchor) -> String {
    let point = |p: crate::sheets::model::AnchorPoint| {
        format!("{},{}+{},{}", p.row, p.col, small(p.dx), small(p.dy))
    };
    let size = |s: (f32, f32)| format!("{}x{}", small(s.0), small(s.1));
    format!(
        "{} {} {}",
        point(a.from),
        opt(a.to, point),
        opt(a.size, size)
    )
}

fn drawing(d: &Drawing) -> String {
    let what = match &d.kind {
        DrawingKind::Picture { part, crop } => {
            let crop = opt(*crop, |c| c.map(small).join(","));
            format!("picture {part} {crop}")
        }
        DrawingKind::Chart(c) => format!("chart {}", chart(c)),
        DrawingKind::Shape(s) => format!("shape {}", shape(s)),
        DrawingKind::Slicer(s) => format!("slicer {}", s.name),
        DrawingKind::Other(what) => format!("other {what}"),
    };
    let s = &d.setup;
    format!(
        "{} at {}: {} {} {} {:?} {} {} {what}",
        d.name,
        anchor(&d.anchor),
        small(s.rotation),
        bits(&[s.flips[0], s.flips[1], s.keeps_ratio]),
        s.alt_text,
        s.placement,
        text(&s.macro_name),
        opt(s.link.as_ref(), |l| format!("{}>{}", l.0, l.1))
    )
}

fn password(p: Option<&Password>) -> String {
    opt(p, |p| match p {
        Password::Short(check) => check.to_string(),
        Password::Salted {
            algorithm,
            hash,
            salt,
            spins,
        } => format!("{algorithm} {} {} {spins}", hash.len(), salt.len()),
    })
}

fn protection(p: &Protection) -> String {
    format!("{} {}", password(p.password.as_ref()), p.allowed.join(","))
}

fn comment(c: &Comment) -> String {
    let talk = c.talk.iter();
    let talk = talk.map(|t| format!("{} {} {} {}", t.author, t.text, t.date, t.is_done));
    format!(
        "{},{} {} {} {} {} [{}]",
        c.row,
        c.col,
        c.author,
        c.text,
        c.is_shown,
        opt(c.size, |s| format!("{}x{}", small(s.0), small(s.1))),
        talk.collect::<Vec<_>>().join(";")
    )
}

/// What a sheet has beside its cells.
fn sheet_lines(book: &Workbook) -> Vec<String> {
    let sheet = &book.sheets[0];
    let mut out: Vec<String> = sheet.drawings.iter().map(drawing).collect();
    out.extend(
        sheet
            .hidden_drawings
            .iter()
            .map(|d| format!("hidden {}", drawing(d))),
    );
    out.extend(sheet.comments.iter().map(comment));
    out.push(opt(sheet.protection.as_ref(), protection));
    for r in &sheet.edit_ranges {
        let areas: Vec<String> = r.areas.iter().map(Area::to_string).collect();
        out.push(format!("{} {} {}", r.name, areas.join(" "), r.has_password));
    }
    out.push(format!(
        "{} {}",
        book.lock.structure,
        password(book.lock.password.as_ref())
    ));
    out.extend(
        sheet
            .filter_rules
            .iter()
            .map(|r| format!("{} {:?}", r.0, r.1)),
    );
    out
}

const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn links(all: &[(&str, &str)]) -> String {
    let mut out = String::from(
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    );
    for (i, (kind, target)) in all.iter().enumerate() {
        let id = i + 1;
        let _ = write!(
            out,
            "<Relationship Id=\"rId{id}\" Type=\"{TYPES}/{kind}\" Target=\"{target}\"/>"
        );
    }
    out + "</Relationships>"
}

/// The parts of a workbook with everything that this area reads.
fn parts() -> Vec<(&'static str, String)> {
    macro_rules! part {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/interop/sheet_parts/", $name)).to_owned()
        };
    }
    vec![
        ("xl/worksheets/sheet1.xml", part!("sheet.xml")),
        ("xl/drawings/drawing1.xml", part!("drawing.xml")),
        ("xl/charts/chart1.xml", part!("chart1.xml")),
        ("xl/charts/chart2.xml", part!("chart2.xml")),
        ("xl/comments1.xml", part!("comments.xml")),
        ("xl/drawings/vmlDrawing1.vml", part!("boxes.xml")),
        (
            "xl/threadedComments/threadedComment1.xml",
            part!("talks.xml"),
        ),
        ("xl/persons/person.xml", part!("people.xml")),
        ("xl/workbook.xml", part!("workbook.xml")),
        ("xl/styles.xml", STYLES.to_owned()),
        ("xl/theme/theme1.xml", part!("theme.xml")),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            links(&[
                ("drawing", "../drawings/drawing1.xml"),
                ("comments", "../comments1.xml"),
                ("vmlDrawing", "../drawings/vmlDrawing1.vml"),
                (
                    "threadedComment",
                    "../threadedComments/threadedComment1.xml",
                ),
            ]),
        ),
        (
            "xl/drawings/_rels/drawing1.xml.rels",
            links(&[
                ("image", "../media/image1.png"),
                ("chart", "../charts/chart1.xml"),
                ("chart", "../charts/chart2.xml"),
                ("hyperlink", "#Data!A1"),
            ]),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            links(&[
                ("worksheet", "worksheets/sheet1.xml"),
                ("styles", "styles.xml"),
                ("theme", "theme/theme1.xml"),
                ("person", "persons/person.xml"),
            ]),
        ),
        (
            "_rels/.rels",
            links(&[("officeDocument", "xl/workbook.xml")]),
        ),
        (
            "[Content_Types].xml",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>"
                .into(),
        ),
    ]
}

fn pack(parts: &[(&str, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn parts_of_a_sheet_are_read() {
    let parts = parts();
    let mut all = vec![
        json!(parts.iter().map(|p| json!([p.0, p.1])).collect::<Vec<_>>()),
        json!(sheet_lines(&read(&pack(&parts), "a.xlsx").unwrap())),
    ];
    let mut random = Random(7);
    // The parts that this area reads itself.
    for part in 0..9 {
        let mut hashes = Vec::new();
        for _ in 0..12 {
            let mut said = String::new();
            for _ in 0..10 {
                let mut changed = parts.clone();
                changed[part].1 = change(&parts[part].1, &mut random);
                said.push_str(&match read(&pack(&changed), "a.xlsx") {
                    Ok(book) => sheet_lines(&book).join("\n"),
                    Err(_) => "refused".into(),
                });
            }
            hashes.push(hash(&said));
        }
        all.push(json!(hashes));
    }
    expect(AREA, "parts.json", lines(&all));
}

/// A table with numbers, texts, dates, blanks, and truths.
fn filter_book() -> Workbook {
    let mut book = Workbook::new(FileKind::Xlsx);
    book.styles.push(Style {
        number_format: "yyyy-mm-dd".into(),
        ..Style::default()
    });
    book.styles.push(Style {
        number_format: "0.0".into(),
        fill: Some(CellFill::Solid([255, 0, 0])),
        ..Style::default()
    });
    book.styles.push(Style {
        font: Font {
            color: Some([0, 0, 255]),
            ..Font::default()
        },
        ..Style::default()
    });
    let mut sheet = Sheet {
        name: "Data".into(),
        ..Sheet::default()
    };
    sheet.cell_mut(0, 0).value = Value::text("Head");
    let mut random = Random(5);
    for row in 1..60 {
        let kind = random.below(8);
        let number = random.below(400);
        let cell = sheet.cell_mut(row, 0);
        (cell.value, cell.style) = match kind {
            0 => (Value::Number(number as f64), 0),
            1 => (Value::Number(45_000.0 + number as f64), 1),
            2 => (Value::Number(number as f64 / 8.0), 2),
            3 => (
                Value::text(["North", "south ", "NORTH-WEST", "é*"][number % 4]),
                0,
            ),
            4 => (Value::text("North"), 3),
            5 => (Value::Bool(number.is_multiple_of(2)), 0),
            6 => (Value::Error(ErrorKind::Na), 2),
            _ => continue,
        };
    }
    book.sheets.push(sheet);
    book
}

#[test]
fn filters_choose_rows() {
    let book = filter_book();
    let bytes = write::to_xlsx(&book).unwrap();
    let rules = [
        json!({"values": ["north", "12.5", "TRUE", "#N/A"], "blanks": true}),
        json!({"dates": ["2023", "2024-02", "2024-03-01"]}),
        json!({"blanks": true}),
        json!({"where": [">=100", "<45100"]}),
        json!({"where": ["=n*", "<>North"], "any": true}),
        json!({"where": ["<>"]}),
        json!({"where": ["=é~*"]}),
        json!({"where": ["<=2023-06-30"]}),
        json!({"where": [">north"]}),
        json!({"top": 5}),
        json!({"bottom": 30, "percent": true}),
        json!({"fill": "#FF0000"}),
        json!({"fill": "none"}),
        json!({"font_color": "#0000FF"}),
        json!({"font_color": "none"}),
        json!({"average": "above"}),
        json!({"average": "below"}),
        json!({"period": "march"}),
        json!({"period": "quarter_4"}),
    ];
    let mut all = Vec::new();
    for rule in rules {
        let mut column = rule.clone();
        column["column"] = json!("A");
        let ops = json!([{"op": "auto_filter", "range": "Data!A1:A60", "columns": [column]}]);
        let made = edit_xlsx(&bytes, &parse_ops(&ops).unwrap()).unwrap().bytes;
        let sheet = part_bytes(&made, "xl/worksheets/sheet1.xml").unwrap();
        let sheet = String::from_utf8(sheet).unwrap();
        let start = sheet.find("<filterColumn").unwrap();
        let end = sheet.find("</filterColumn>").unwrap();
        let read = read(&made, "a.xlsx").unwrap();
        let shows = (1..60)
            .map(|row| !read.sheets[0].rows.get(row).is_some_and(|r| r.hidden))
            .collect::<Vec<_>>();
        let said = format!("{:?}", read.sheets[0].filter_rules[0].1);
        all.push(json!([said, &sheet[start..end], bits(&shows)]));
    }
    expect(AREA, "filters.json", lines(&all));
}

/// Pieces of text files.
const PIECES: [&str; 28] = [
    ",",
    ",",
    ",",
    ";",
    "\t",
    "|",
    "\n",
    "\n",
    "\r\n",
    "\r",
    "\"",
    "\"",
    "\"\"",
    " ",
    "a",
    "Tea",
    "1.50",
    "-0.5",
    "007",
    "12",
    ".",
    "é",
    "😀",
    "1e3",
    "2024-05-17",
    "=1+1",
    "\u{feff}",
    "sep=;\n",
];

fn show_csv(source: &str, is_tabbed: bool) -> String {
    let name = if is_tabbed { "a.TSV" } else { "a.csv" };
    let book = crate::sheets::csv::read_values(source.as_bytes(), name);
    let sheet = &book.sheets[0];
    let formats: Vec<&str> = book.styles.iter().map(|s| &*s.number_format).collect();
    let files = [false, true].map(|exact| {
        String::from_utf8(write_csv(
            &book,
            sheet,
            if exact { "b.tsv" } else { "b.csv" },
            exact,
        ))
        .unwrap()
    });
    let mut out = format!(
        "{}\n{}\n{}\n{}\n",
        workbook_text(&book),
        formats.join(" "),
        files[0],
        files[1]
    );
    for word in ["a", "É", "5", "t"] {
        let found = find::find(&book, 0, word, &Progress::default());
        let _ = writeln!(out, "{:?}", found.cells);
    }
    out
}

#[test]
fn text_files_are_read_and_written() {
    let sources = [
        "",
        "a",
        "\n",
        "\"",
        "\"\"",
        "name;n\r\n\r\nAda;1.50\r\n007;\"a;\"\"b\"\"\"",
        "\u{feff}sep=|\na|b,c\n",
        "a,\"b\nc\",d\r\"x\"\"y\",z\"w\"v\r\n\"open,\n1",
        "0.10,0.1,-0,-0.0,0.0,99999999999,100000000000,1.23456789012,123456.1234,1234567.12345",
        " a, b ,c \n,,,\n,x,\n",
    ];
    let mut all: Vec<Json> = sources
        .iter()
        .map(|s| {
            let d = dialect(s, "a.csv");
            json!([
                s,
                u32::from(d.delimiter),
                s.len() - d.content.len(),
                show_csv(s, false)
            ])
        })
        .collect();
    let mut random = Random(99);
    for _ in 0..150 {
        // One for each file, as Blood reads quotes in the middle of a field like Excel.
        let mut said = Vec::new();
        for _ in 0..20 {
            let mut source = String::new();
            for _ in 0..random.below(40) {
                source.push_str(PIECES[random.below(28)]);
            }
            said.push(hash(&show_csv(&source, random.one_in(4))));
        }
        all.push(json!(said));
    }
    let every: Vec<u8> = (0..=255).collect();
    all.push(json!(decode(&every)));
    expect(AREA, "text_files.json", lines(&all));
}

/// A workbook with all that the descriptions name.
fn big_book(random: &mut Random) -> Workbook {
    let mut book = Workbook::new(FileKind::Xlsx);
    for code in [
        "0.00",
        "yyyy-mm-dd",
        "0%",
        "\"no \"@",
        "#,##0 \"\\kr\"",
        "General",
    ] {
        let mut own = Style {
            number_format: code.into(),
            ..Style::default()
        };
        own.font.bold = random.one_in(2);
        own.font.strike = random.one_in(3);
        own.font.size = random.below(20) as f32 / 2.0 + 6.0;
        own.font.color = random.one_in(2).then(|| random.color());
        own.fill = random.one_in(2).then(|| CellFill::Solid(random.color()));
        own.align.horizontal = HALIGNS[random.below(7)];
        own.align.vertical = VALIGNS[random.below(3)];
        own.align.indent = random.below(3) as u8;
        own.align.rotation = random.below(3) as i16 * 45 - 45;
        own.borders.top = random.one_in(2).then(|| Edge {
            style: LineStyle::NAMES[random.below(13)].1,
            color: random.color(),
        });
        book.styles.push(own);
    }
    for name in ["Data", "It's 2"] {
        let mut sheet = Sheet {
            name: name.into(),
            ..Sheet::default()
        };
        for _ in 0..random.below(60) {
            let (row, col) = (random.below(14) as u32, random.below(9) as u32);
            let number = random.below(100_000) as f64 / 64.0;
            let kind = random.below(6);
            let style = random.below(8) as u32;
            let cell = sheet.cell_mut(row, col);
            cell.style = if style > 6 { 0 } else { style };
            match kind {
                0 => cell.value = Value::text("Tea\r\nand\tMilk"),
                1 => cell.value = Value::text(format!("É {number}")),
                2 => cell.value = Value::Bool(number > 700.0),
                3 => cell.value = Value::Error(ErrorKind::Div0),
                4 => {}
                _ => cell.value = Value::Number(number),
            }
            if (number as u32).is_multiple_of(5) {
                cell.formula = Some(format!("A1*{}", number as u32).into());
            }
        }
        sheet.freeze = (random.below(2) as u32, 0);
        for i in 0..random.below(50) as u32 {
            sheet.merges.push(Area::cell(i, 3));
        }
        sheet.comments.push(Comment {
            row: 2,
            col: 1,
            text: "One\ntwo".into(),
            ..Comment::default()
        });
        sheet.tables.push(Table {
            name: "T".into(),
            area: Area::new((0, 0), (4, 2)),
            columns: vec!["x\ny".into(), "z".into()],
            ..Table::default()
        });
        sheet.validations.push(Validation {
            areas: vec![Area::cell(1, 1), Area::cell(3, 3)],
            kind: "list".into(),
            formula1: Some("\"a,b\"".into()),
            ..Validation::default()
        });
        for kind in [
            CondKind::CellIs("between".into(), vec!["1".into(), "2".into()]),
            CondKind::Expression("A1>2".into()),
            CondKind::ColorScale(Vec::new()),
            CondKind::Top {
                rank: 10,
                percent: true,
                bottom: false,
            },
            CondKind::AboveAverage {
                above: false,
                or_equal: false,
                deviations: 0,
            },
            CondKind::Duplicates { unique: false },
            CondKind::Text("contains".into(), "x".into()),
            CondKind::Blanks(true),
            CondKind::Errors(false),
            CondKind::Other("timePeriod".into()),
        ] {
            sheet.conditional.push(CondRule {
                areas: vec![Area::new((0, 0), (9, 1))],
                kind,
                priority: 1,
                stop: false,
                change: StyleChange::default(),
            });
        }
        sheet.auto_filter = random.one_in(2).then(|| Area::new((0, 0), (9, 3)));
        book.sheets.push(sheet);
    }
    book.notes.push("Something was not read.".into());
    book
}

#[test]
fn workbooks_become_text() {
    let mut random = Random(1234);
    let mut all = Vec::new();
    for round in 0..60 {
        let book = big_book(&mut random);
        let sheet = &book.sheets[0];
        let area = Area::parse("B2:H12").unwrap();
        let most = 40 + random.below(600);
        let mut said = vec![
            workbook_text(&book),
            describe::overview(&book),
            describe::formats(&book, sheet, area),
            describe::find(&book, "TEA", None, 5),
            describe::find(&book, "1", Some((1, area)), 5),
        ];
        for show in [Show::Values, Show::Formulas, Show::Raw] {
            let g = grid(&book, sheet, area, show, most);
            let shown = opt(g.shown, |a| a.to_string());
            said.push(format!("{}{shown} {}", g.text, g.complete));
        }
        for sheet in &book.sheets {
            for exact in [false, true] {
                let bytes = write_csv(&book, sheet, "a.csv", exact);
                said.push(String::from_utf8(bytes).unwrap());
            }
        }
        all.push(match round {
            0..3 => json!(said),
            _ => json!(said.iter().map(|s| hash(s)).collect::<Vec<_>>()),
        });
    }
    expect(AREA, "texts.json", lines(&all));
}

fn spin<D: Digest>(text: &str, salt: &[u8], spins: u32) -> Vec<u8> {
    let text: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut hash = D::digest([salt, &text].concat()).to_vec();
    for round in 0..spins {
        hash = D::digest([&hash[..], &round.to_le_bytes()].concat()).to_vec();
    }
    hash
}

#[test]
fn passwords_and_protection_are_written() {
    let mut all = Vec::new();
    let salt: Vec<u8> = (1..=16).collect();
    for text in [
        "",
        "a",
        "test",
        "Sommer \u{e4}",
        "\u{1f600} long password 123",
    ] {
        let short = (0..=u16::MAX).find(|h| Password::Short(*h).fits(text).unwrap());
        let mut hashes = Vec::new();
        for (algorithm, spins) in [("SHA-512", 100_000), ("SHA-384", 1_000), ("SHA-256", 7)] {
            let hash = match algorithm {
                "SHA-512" => spin::<Sha512>(text, &salt, spins),
                "SHA-384" => spin::<Sha384>(text, &salt, spins),
                _ => spin::<Sha256>(text, &salt, spins),
            };
            hashes.push(json!([
                algorithm,
                spins,
                data_encoding::HEXLOWER.encode(&hash)
            ]));
            let own = Password::Salted {
                algorithm: algorithm.into(),
                hash,
                salt: salt.clone(),
                spins,
            };
            assert!(own.fits(text).unwrap());
        }
        all.push(json!([text, short, hashes]));
    }
    let mut random = Random(31);
    for _ in 0..60 {
        let password = match random.below(3) {
            0 => None,
            1 => Some(Password::Short(random.below(65_536) as u16)),
            _ => Some(Password::Salted {
                algorithm: "SHA-512".into(),
                hash: (0..random.below(9)).map(|b| b as u8 * 31).collect(),
                salt: salt.clone(),
                spins: random.below(4_000_000_000) as u32,
            }),
        };
        let allowed = PARTS.iter().filter(|_| random.one_in(2)).map(|p| p.0);
        let own = Protection {
            allowed: allowed.collect(),
            password: password.clone(),
        };
        let area = Area::new((1, 2), (random.below(9) as u32, 5));
        let range = write_edit_range("", "A & \"b\"", area, password.as_ref());
        let mut lock = Element::new("workbookProtection").with("lockWindows", 1);
        let structure = random.one_in(2);
        write_lock(
            &mut lock,
            &WorkbookLock {
                structure,
                password,
            },
        );
        all.push(json!([
            write_protection("x:", &own).to_xml(),
            range.to_xml(),
            lock.to_xml()
        ]));
    }
    expect(AREA, "protection.json", lines(&all));
}
