//! Reads OpenDocument spreadsheets.
//!
//! These files store the text of every cell as the author saw it, which is shown as it is. Rows are
//! read one at a time, and repeated ones are only copied as far as they have content.

use std::collections::HashMap;
use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::events::Event;
use quick_xml::name::QName;

use super::binary::PASSWORD_PROTECTED;
use super::formula::parse::parse;
use super::formula::rewrite::quote_sheet;
use super::input::parse_date_time;
use super::model::{
    Area, CellFill, ColumnSpan, DefinedName, Edge, FileKind, HAlign, LineStyle, MAX_COLS, MAX_ROWS,
    Sheet, Style, VAlign, Value, Visibility, Workbook,
};
use super::package::Package;
use super::styles::hex;
use super::xlsx::MAX_CELLS;
use super::xml::{Document, Element, Node};

/// Room for the 32,767 characters a cell can hold.
const MAX_CELL_TEXT_BYTES: usize = 128 * 1024;
/// Empty cells that only have a look, in one repeated group.
const MAX_REPEATED_LOOKS: u64 = 2_000;
const MAX_STYLES: usize = 60_000;

pub fn is_ods(package: &mut Package<'_>) -> bool {
    package.contains("content.xml") && !package.contains("[Content_Types].xml")
}

pub fn read_ods(mut package: Package<'_>) -> Result<Workbook, String> {
    if let Some(manifest) = package.document("META-INF/manifest.xml")? {
        let mut encrypted = false;
        manifest
            .root
            .walk(&mut |e| encrypted |= e.local() == "encryption-data");
        if encrypted {
            return Err(PASSWORD_PROTECTED.to_owned());
        }
    }
    package.expect_cells();
    let content = package
        .text("content.xml")?
        .ok_or("The file has no spreadsheet in it.")?;
    let mut reader = OdsReader {
        book: Workbook::new(FileKind::Ods),
        styles: StyleNames::default(),
        numbers: HashMap::new(),
        left: MAX_CELLS,
        unread: 0,
    };
    if let Some(styles) = package.document("styles.xml")? {
        for list in ["styles", "automatic-styles"] {
            if let Some(list) = styles.root.child(list) {
                reader.styles.add(list);
            }
        }
    }
    reader.read(&content)?;
    let mut book = reader.book;
    if reader.unread > 0 {
        book.notes.push(format!(
            "{} formulas could not be read. Their cells show the last value.",
            reader.unread
        ));
    }
    if book.sheets.iter().any(|s| s.truncated) {
        book.notes
            .push("The workbook is too large, so part of it was not read.".into());
    }
    if book.sheets.is_empty() {
        return Err("The workbook has no sheets.".into());
    }
    Ok(book)
}

/// The named styles of the file, as they are written.
#[derive(Default)]
struct StyleNames {
    cells: HashMap<String, Element>,
    columns: HashMap<String, (Option<f64>,)>,
    rows: HashMap<String, (Option<f32>, bool)>,
    /// Number formats as Excel writes them.
    formats: HashMap<String, String>,
    raw_formats: HashMap<String, Element>,
    hidden_tables: Vec<String>,
}

/// A length such as `2.54cm` in points.
fn points(text: &str) -> Option<f64> {
    let text = text.trim();
    let unit = text.find(|c: char| c.is_ascii_alphabetic())?;
    let value: f64 = text[..unit].parse().ok()?;
    let factor = match &text[unit..] {
        "pt" => 1.0,
        "in" => 72.0,
        "cm" => 72.0 / 2.54,
        "mm" => 7.2 / 2.54,
        "px" => 0.75,
        _ => return None,
    };
    Some(value * factor)
}

fn on(e: &Element, name: &str) -> bool {
    e.attr(name).is_some_and(|v| v != "none" && !v.is_empty())
}

impl StyleNames {
    fn add(&mut self, list: &Element) {
        for e in list.elements() {
            let Some(name) = e.attr("style:name") else {
                continue;
            };
            if self.cells.len() + self.raw_formats.len() + self.columns.len() + self.rows.len()
                > MAX_STYLES
            {
                return;
            }
            if e.name.starts_with("number:") {
                self.raw_formats.insert(name, e.clone());
                continue;
            }
            match e.attr("style:family").as_deref() {
                Some("table-cell") => {
                    self.cells.insert(name, e.clone());
                }
                Some("table-column") => {
                    let width = e
                        .child("table-column-properties")
                        .and_then(|p| points(&p.attr("style:column-width")?));
                    self.columns.insert(name, (width,));
                }
                Some("table-row") => {
                    let own = e.child("table-row-properties");
                    let height = own
                        .and_then(|p| points(&p.attr("style:row-height")?))
                        .map(|h| h as f32);
                    let follows = own.is_some_and(|p| {
                        p.attr("style:use-optimal-row-height").as_deref() == Some("true")
                    });
                    self.rows.insert(name, (height, !follows));
                }
                Some("table") => {
                    let shown = e
                        .child("table-properties")
                        .and_then(|p| p.attr("table:display"));
                    if shown.as_deref() == Some("false") {
                        self.hidden_tables.push(name);
                    }
                }
                _ => {}
            }
        }
        let names: Vec<String> = self.raw_formats.keys().cloned().collect();
        for name in names {
            let code = self.format_code(&name);
            self.formats.insert(name, code);
        }
    }

    /// Writes a number style as an Excel format code.
    fn format_code(&self, name: &str) -> String {
        let Some(e) = self.raw_formats.get(name) else {
            return "General".into();
        };
        let own = section(e);
        let mut sections: Vec<String> = Vec::new();
        for map in e.all("map") {
            let part = map
                .attr("style:apply-style-name")
                .and_then(|n| self.raw_formats.get(&n));
            let condition = map
                .attr("style:condition")
                .unwrap_or_default()
                .replace("value()", "");
            if let Some(part) = part {
                let part = section(part);
                sections.push(match condition.trim() {
                    ">=0" | ">0" => part,
                    other => format!("[{other}]{part}"),
                });
            }
        }
        sections.truncate(2);
        sections.push(own);
        sections.join(";")
    }

    fn style(&self, name: &str) -> Style {
        // The style itself comes last, so that it wins over the ones it builds on.
        let mut chain = Vec::new();
        let mut next = Some(name.to_owned());
        while let Some(e) = next
            .and_then(|n| self.cells.get(&n))
            .filter(|_| chain.len() < 16)
        {
            chain.push(e);
            next = e.attr("style:parent-style-name");
        }
        let mut style = Style::default();
        style.font.name = "Liberation Sans".into();
        style.font.size = 10.0;
        for e in chain.into_iter().rev() {
            if let Some(code) = e
                .attr("style:data-style-name")
                .and_then(|n| self.formats.get(&n))
            {
                style.number_format = code.as_str().into();
            }
            if let Some(p) = e.child("table-cell-properties") {
                read_cell_properties(p, &mut style);
            }
            if let Some(p) = e.child("paragraph-properties") {
                style.align.horizontal = match p.attr("fo:text-align").as_deref() {
                    Some("start" | "left") => HAlign::Left,
                    Some("center") => HAlign::Center,
                    Some("end" | "right") => HAlign::Right,
                    Some("justify") => HAlign::Justify,
                    _ => style.align.horizontal,
                };
                if let Some(indent) = p.attr("fo:margin-left").and_then(|m| points(&m)) {
                    style.align.indent = (indent / 9.0).round().clamp(0.0, 15.0) as u8;
                }
            }
            if let Some(p) = e.child("text-properties") {
                let font = &mut style.font;
                if let Some(name) = p
                    .attr("style:font-name")
                    .or_else(|| p.attr("fo:font-family"))
                {
                    font.name = name.trim_matches('\'').into();
                }
                if let Some(size) = p.attr("fo:font-size").and_then(|s| points(&s)) {
                    font.size = size as f32;
                }
                if let Some(weight) = p.attr("fo:font-weight") {
                    font.bold = weight == "bold" || weight.parse::<u32>().is_ok_and(|w| w >= 600);
                }
                if let Some(slope) = p.attr("fo:font-style") {
                    font.italic = slope != "normal";
                }
                if p.attr("style:text-underline-style").is_some() {
                    font.underline = on(p, "style:text-underline-style");
                }
                if p.attr("style:text-line-through-style").is_some() {
                    font.strike = on(p, "style:text-line-through-style");
                }
                if let Some(color) = p.attr("fo:color") {
                    font.color = hex(&color).filter(|c| *c != [0, 0, 0]);
                }
            }
        }
        style
    }
}

fn read_cell_properties(p: &Element, style: &mut Style) {
    if let Some(color) = p.attr("fo:background-color") {
        style.fill = hex(&color).map(CellFill::Solid);
    }
    let edge = |text: &str| {
        let mut words = text.split_whitespace();
        let width = points(words.next()?)?;
        let kind = words.next()?;
        let color = words.next().and_then(hex).unwrap_or_default();
        let line = match kind {
            "none" | "hidden" => return None,
            "double" | "double-thin" => LineStyle::Double,
            "dotted" => LineStyle::Dotted,
            "dashed" | "fine-dashed" => LineStyle::Dashed,
            "dash-dot" => LineStyle::DashDot,
            "dash-dot-dot" => LineStyle::DashDotDot,
            _ if width >= 2.0 => LineStyle::Thick,
            _ if width >= 1.2 => LineStyle::Medium,
            _ => LineStyle::Thin,
        };
        Some(Edge { style: line, color })
    };
    let borders = &mut style.borders;
    if let Some(all) = p.attr("fo:border") {
        let all = edge(&all);
        (borders.left, borders.right, borders.top, borders.bottom) = (all, all, all, all);
    }
    for (name, side) in [
        ("fo:border-left", &mut borders.left),
        ("fo:border-right", &mut borders.right),
        ("fo:border-top", &mut borders.top),
        ("fo:border-bottom", &mut borders.bottom),
    ] {
        if let Some(own) = p.attr(name) {
            *side = edge(&own);
        }
    }
    let align = &mut style.align;
    match p.attr("style:vertical-align").as_deref() {
        Some("top") => align.vertical = VAlign::Top,
        Some("middle") => align.vertical = VAlign::Center,
        Some("bottom" | "automatic") => align.vertical = VAlign::Bottom,
        _ => {}
    }
    if let Some(wrap) = p.attr("fo:wrap-option") {
        align.wrap = wrap == "wrap";
    }
    align.shrink = p.flag("style:shrink-to-fit", align.shrink);
    if let Some(angle) = p.number("style:rotation-angle") {
        let angle = angle.rem_euclid(360.0) as i16;
        align.rotation = if angle > 180 {
            (angle - 360).max(-90)
        } else {
            angle.min(90)
        };
    }
}

/// One section of a number format.
fn section(e: &Element) -> String {
    let quote = |text: &str| {
        let plain = text
            .chars()
            .all(|c| matches!(c, ' ' | '-' | '/' | ':' | '(' | ')' | '$' | '%' | ',' | '.'));
        if plain {
            text.to_owned()
        } else {
            format!("\"{}\"", text.replace('"', ""))
        }
    };
    let mut out = String::new();
    let is_long = |e: &Element| e.attr("number:style").as_deref() == Some("long");
    for part in e.elements() {
        match part.local() {
            "text" => out.push_str(&quote(&part.text())),
            "currency-symbol" => out.push_str(&quote(&part.text())),
            "text-content" => out.push('@'),
            "boolean" => out.push_str("General"),
            "number" | "scientific-number" => {
                let count = |name: &str| part.index(name).unwrap_or(0).min(20);
                let places = count("number:decimal-places");
                let fixed = part
                    .index("number:min-decimal-places")
                    .unwrap_or(places)
                    .min(places);
                let whole = "0".repeat(count("number:min-integer-digits"));
                if part.attr("number:decimal-places").is_none()
                    && part.local() == "number"
                    && whole.len() < 2
                {
                    out.push_str("General");
                    continue;
                }
                if part.flag("number:grouping", false) {
                    let digits = format!("{whole:#>4}");
                    let at = digits.len() - 3;
                    out.push_str(&format!("{},{}", &digits[..at], &digits[at..]));
                } else {
                    out.push_str(if whole.is_empty() { "#" } else { &whole });
                }
                if places > 0 {
                    out.push('.');
                    out.push_str(&"0".repeat(fixed));
                    out.push_str(&"#".repeat(places - fixed));
                }
                if part.local() == "scientific-number" {
                    out.push_str("E+");
                    out.push_str(&"0".repeat(count("number:min-exponent-digits").max(1)));
                }
            }
            "fraction" => out.push_str("# ?/?"),
            "day" => out.push_str(if is_long(part) { "dd" } else { "d" }),
            "month" => out.push_str(match (part.flag("number:textual", false), is_long(part)) {
                (true, true) => "mmmm",
                (true, false) => "mmm",
                (false, true) => "mm",
                (false, false) => "m",
            }),
            "year" => out.push_str(if is_long(part) { "yyyy" } else { "yy" }),
            "day-of-week" => out.push_str(if is_long(part) { "dddd" } else { "ddd" }),
            "hours" => {
                let hours = if is_long(part) { "hh" } else { "h" };
                let is_duration = e.attr("number:truncate-on-overflow").as_deref() == Some("false");
                out.push_str(&if is_duration {
                    format!("[{hours}]")
                } else {
                    hours.to_owned()
                });
            }
            "minutes" => out.push_str(if is_long(part) { "mm" } else { "m" }),
            "seconds" => {
                out.push_str(if is_long(part) { "ss" } else { "s" });
                let places = part.index("number:decimal-places").unwrap_or(0).min(3);
                if places > 0 {
                    out.push('.');
                    out.push_str(&"0".repeat(places));
                }
            }
            "am-pm" => out.push_str("AM/PM"),
            _ => {}
        }
    }
    let red = e
        .child("text-properties")
        .and_then(|p| p.attr("fo:color"))
        .and_then(|c| hex(&c));
    if red == Some([255, 0, 0]) {
        out.insert_str(0, "[Red]");
    }
    if out.is_empty() {
        "General".into()
    } else {
        out
    }
}

/// Turns an OpenFormula expression into the way Excel writes it.
fn convert_formula(text: &str) -> Option<String> {
    let (_, text) = text.split_once('=')?;
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices();
    let mut braces = 0u32;
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                for (_, c) in chars.by_ref() {
                    out.push(c);
                    if c == '"' {
                        break;
                    }
                }
            }
            '[' => {
                let mut quoted = false;
                let end = text[i..].find(|c: char| {
                    quoted ^= c == '\'';
                    c == ']' && !quoted
                })?;
                out.push_str(&convert_reference(&text[i + 1..i + end])?);
                while chars.clone().next().is_some_and(|(j, _)| j <= i + end) {
                    chars.next();
                }
            }
            '{' | '}' => {
                braces = if c == '{' {
                    braces + 1
                } else {
                    braces.saturating_sub(1)
                };
                out.push(c);
            }
            ';' => out.push(','),
            '|' if braces > 0 => out.push(';'),
            '~' => out.push(','),
            _ => out.push(c),
        }
    }
    let out = out.replace("COM.MICROSOFT.", "");
    parse(&out).ok()?;
    Some(out)
}

/// `$Sheet1.A1:.B2` as `Sheet1!A1:B2`.
fn convert_reference(text: &str) -> Option<String> {
    let mut quoted = false;
    let colon = text.find(|c: char| {
        quoted ^= c == '\'';
        c == ':' && !quoted
    });
    let split = |part: &str| -> Option<(String, String)> {
        let at = part.rfind('.')?;
        let sheet = part[..at].trim_start_matches('$');
        let sheet = match sheet.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            Some(name) => name.replace("''", "'"),
            None => sheet.to_owned(),
        };
        Some((sheet, part[at + 1..].to_owned()))
    };
    let (first, last) = match colon {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let (sheet, first) = split(first)?;
    let mut out = if sheet.is_empty() {
        String::new()
    } else {
        format!("{}!", quote_sheet(&sheet))
    };
    out.push_str(&first);
    if let Some(last) = last {
        out.push(':');
        out.push_str(&split(last)?.1);
    }
    Some(out)
}

/// Seconds of a duration such as `PT10H30M00S`, as a part of a day.
fn duration(text: &str) -> Option<f64> {
    let (sign, text) = text.strip_prefix('-').map_or((1.0, text), |t| (-1.0, t));
    let text = text.strip_prefix('P')?;
    let (days, time) = text.split_once('T').unwrap_or((text, ""));
    let mut total = 0.0;
    let mut number = String::new();
    for (part, units) in [
        (days, [('D', 86_400.0), ('D', 0.0), ('D', 0.0)]),
        (time, [('H', 3600.0), ('M', 60.0), ('S', 1.0)]),
    ] {
        for c in part.chars() {
            if c.is_ascii_digit() || matches!(c, '.' | ',') {
                number.push(if c == ',' { '.' } else { c });
                continue;
            }
            let unit = units.iter().find(|u| u.0 == c)?;
            total += number.parse::<f64>().ok()? * unit.1;
            number.clear();
        }
    }
    Some(sign * total / 86_400.0)
}

struct OdsReader {
    book: Workbook,
    styles: StyleNames,
    /// The number of each style that is in use.
    numbers: HashMap<String, u32>,
    left: usize,
    unread: usize,
}

struct OdsTable {
    sheet: Sheet,
    next_row: u32,
    next_col: u32,
    column_styles: Vec<(u32, u32, String)>,
    /// A saved copy of a sheet from another file, which the author does not see.
    is_external_copy: bool,
}

fn repeat(e: &Element, name: &str) -> u32 {
    e.attr(name)
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(1)
        .max(1)
}

impl OdsReader {
    fn read(&mut self, content: &str) -> Result<(), String> {
        let mut reader = Reader::from_str(content);
        let failed = |e: quick_xml::Error| format!("The spreadsheet cannot be read. {e}");
        let mut table: Option<OdsTable> = None;
        loop {
            let start = reader.buffer_position() as usize;
            let (tag, is_empty) = match reader.read_event().map_err(failed)? {
                Event::Eof => break,
                Event::DocType(_) => {
                    return Err("The spreadsheet has a document type declaration.".into());
                }
                Event::End(e) => {
                    if e.name().as_ref() == "table:table"
                        && let Some(done) = table.take().filter(|t| !t.is_external_copy)
                    {
                        self.book.sheets.push(done.sheet);
                    }
                    continue;
                }
                Event::Start(e) => (e, false),
                Event::Empty(e) => (e, true),
                _ => continue,
            };
            let name = tag.name().as_ref().to_owned();
            // Links to other files carry whole tables, and shapes and forms text that is not in cells.
            let is_skipped = name.starts_with("draw:")
                || matches!(
                    name.as_str(),
                    "table:shapes" | "table:dde-links" | "table:tracked-changes" | "office:forms"
                );
            let is_whole = matches!(
                name.as_str(),
                "office:automatic-styles" | "table:table-row" | "table:named-expressions"
            );
            if (is_skipped || is_whole) && !is_empty {
                reader.read_to_end(QName(&name)).map_err(failed)?;
            }
            if is_skipped {
                continue;
            }
            if is_whole {
                let end = reader.buffer_position() as usize;
                crate::progress::add(end - start)?;
                let e = Document::parse(&content[start..end])?.root;
                match (name.as_str(), &mut table) {
                    ("office:automatic-styles", _) => self.styles.add(&e),
                    ("table:named-expressions", _) => self.read_names(&e),
                    ("table:table-row", Some(table)) => self.read_row(&e, table),
                    _ => {}
                }
                continue;
            }
            let e = Element::from_tag(&tag)?;
            match (name.as_str(), &mut table) {
                ("table:table", None) if !is_empty => {
                    let hidden = e
                        .attr("table:style-name")
                        .is_some_and(|s| self.styles.hidden_tables.contains(&s));
                    table = Some(OdsTable {
                        sheet: Sheet {
                            name: e.attr("table:name").unwrap_or_default(),
                            visibility: if hidden {
                                Visibility::Hidden
                            } else {
                                Visibility::Visible
                            },
                            ..Sheet::default()
                        },
                        next_row: 0,
                        next_col: 0,
                        column_styles: Vec::new(),
                        is_external_copy: false,
                    });
                }
                ("table:table-source", Some(table)) => table.is_external_copy = true,
                ("table:table-column", Some(table)) => self.read_column(&e, table),
                _ => {}
            }
        }
        Ok(())
    }

    fn read_names(&mut self, e: &Element) {
        for name in e.all("named-range").take(10_000) {
            let range = name
                .attr("table:cell-range-address")
                .and_then(|r| convert_reference(&r));
            if let (Some(name), Some(formula)) = (name.attr("table:name"), range) {
                self.book.names.push(DefinedName {
                    name,
                    sheet: None,
                    formula,
                    hidden: false,
                    comment: String::new(),
                });
            }
        }
    }

    fn style_number(&mut self, name: &str) -> u32 {
        if let Some(number) = self.numbers.get(name) {
            return *number;
        }
        let style = self.styles.style(name);
        let number = self
            .book
            .styles
            .iter()
            .position(|s| *s == style)
            .unwrap_or_else(|| {
                self.book.styles.push(style);
                self.book.styles.len() - 1
            }) as u32;
        self.numbers.insert(name.to_owned(), number);
        number
    }

    fn read_column(&mut self, e: &Element, table: &mut OdsTable) {
        let first = table.next_col;
        let count = repeat(e, "table:number-columns-repeated").min(MAX_COLS - first.min(MAX_COLS));
        if count == 0 {
            return;
        }
        table.next_col += count;
        let width = e
            .attr("table:style-name")
            .and_then(|s| self.styles.columns.get(&s)?.0);
        let hidden = matches!(
            e.attr("table:visibility").as_deref(),
            Some("collapse" | "filter")
        );
        if let Some(style) = e.attr("table:default-cell-style-name") {
            table.column_styles.push((first, first + count - 1, style));
        }
        table.sheet.columns.push(ColumnSpan {
            first,
            last: first + count - 1,
            // Seven pixels a character, as Excel counts.
            width: width.map(|w| (w / 0.75 / 7.0 * 256.0).round() / 256.0),
            hidden,
            level: 0,
            collapsed: false,
            style: None,
        });
    }

    fn read_row(&mut self, e: &Element, table: &mut OdsTable) {
        let first = table.next_row;
        let count = repeat(e, "table:number-rows-repeated").min(MAX_ROWS - first.min(MAX_ROWS));
        table.next_row += count;
        let hidden = matches!(
            e.attr("table:visibility").as_deref(),
            Some("collapse" | "filter")
        );
        let (height, custom) = e
            .attr("table:style-name")
            .and_then(|s| self.styles.rows.get(&s).copied())
            .unwrap_or_default();
        let row_style = e.attr("table:default-cell-style-name");
        let mut cells = Vec::new();
        let mut next = 0u32;
        for cell in e.elements() {
            if !matches!(cell.local(), "table-cell" | "covered-table-cell") {
                continue;
            }
            let columns =
                repeat(cell, "table:number-columns-repeated").min(MAX_COLS - next.min(MAX_COLS));
            if columns == 0 {
                break;
            }
            let col = next;
            next += columns;
            if cell.local() == "covered-table-cell" {
                continue;
            }
            let style = cell
                .attr("table:style-name")
                .or_else(|| row_style.clone())
                .or_else(|| {
                    let own = table
                        .column_styles
                        .iter()
                        .find(|c| (c.0..=c.1).contains(&col));
                    own.map(|c| c.2.clone())
                });
            let style = style.map_or(0, |s| self.style_number(&s));
            let (value, text) = read_cell_value(cell);
            let formula = cell.attr("table:formula").and_then(|f| {
                let formula = convert_formula(&f);
                self.unread += usize::from(formula.is_none());
                formula
            });
            // A formula for a whole matrix says how many cells it fills.
            let matrix = cell
                .attr("table:number-matrix-columns-spanned")
                .filter(|_| formula.is_some())
                .map(|_| {
                    let rows = repeat(cell, "table:number-matrix-rows-spanned");
                    let cols = repeat(cell, "table:number-matrix-columns-spanned");
                    let bottom = (first + rows - 1).min(MAX_ROWS - 1);
                    let right = (col + cols - 1).min(MAX_COLS - 1);
                    Area::new((first, col), (bottom, right))
                });
            let spans = (
                repeat(cell, "table:number-rows-spanned"),
                repeat(cell, "table:number-columns-spanned"),
            );
            if spans != (1, 1) && count == 1 {
                let bottom = (first + spans.0 - 1).min(MAX_ROWS - 1);
                let right = (col + spans.1 - 1).min(MAX_COLS - 1);
                table
                    .sheet
                    .merges
                    .push(Area::new((first, col), (bottom, right)));
            }
            cells.push((col, columns, style, value, text, formula, matrix));
        }
        let has_looks = hidden || custom;
        for i in 0..count {
            let row = first + i;
            let mut is_done = true;
            for (col, columns, style, value, text, formula, matrix) in &cells {
                let is_empty = value.is_empty() && formula.is_none();
                if is_empty
                    && (*style == 0 || u64::from(count) * u64::from(*columns) > MAX_REPEATED_LOOKS)
                {
                    continue;
                }
                is_done = false;
                for c in *col..col + columns {
                    if self.left == 0 {
                        table.sheet.truncated = true;
                        return;
                    }
                    self.left -= 1;
                    let cell = table.sheet.cell_mut(row, c);
                    cell.style = *style;
                    cell.value = value.clone();
                    if i == 0 && c == *col {
                        cell.formula = formula.as_deref().map(Arc::from);
                        if let Some(area) = matrix {
                            cell.extra_mut().array = Some(*area);
                        }
                    }
                    let shown = text.as_ref().filter(|t| self.book.shown(cell).text != **t);
                    if let Some(shown) = shown {
                        cell.extra_mut().shown = Some(shown.clone());
                    }
                }
            }
            if is_done && !(has_looks && count <= 10_000) {
                break;
            }
            let data = table.sheet.rows.row_mut(row);
            data.height = height;
            data.custom_height = custom && height.is_some();
            data.hidden = hidden;
        }
    }
}

/// The value of a cell, and its text as the author saw it when the file has it.
fn read_cell_value(e: &Element) -> (Value, Option<String>) {
    let text = read_text(e);
    let stored = |name: &str| e.attr(name);
    let number = |name: &str| {
        stored(name)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let value = match stored("office:value-type").as_deref() {
        Some("float" | "percentage" | "currency") => number("office:value").map(Value::Number),
        Some("date") => stored("office:date-value")
            .and_then(|d| parse_date_time(&d.replace('T', " "), false))
            .map(|d| Value::Number(d.0)),
        Some("time") => stored("office:time-value")
            .and_then(|t| duration(&t))
            .map(Value::Number),
        Some("boolean") => stored("office:boolean-value").map(|b| Value::Bool(b == "true")),
        Some("string") => stored("office:string-value").map(Value::text),
        _ => None,
    };
    if let Some(value) = value {
        let text = text.filter(|_| !matches!(value, Value::Text(_)));
        return (value, text);
    }
    match text.filter(|t| !t.is_empty()) {
        Some(text) => match super::model::ErrorKind::parse(&text) {
            Some(error) => (Value::Error(error), None),
            None => (Value::text(text), None),
        },
        None => (Value::Empty, None),
    }
}

/// The paragraphs of a cell, one line each, or none when it has no text at all.
fn read_text(cell: &Element) -> Option<String> {
    let mut text: Option<String> = None;
    for paragraph in cell
        .elements()
        .filter(|e| matches!(e.name.as_str(), "text:p" | "text:h"))
    {
        let out = match &mut text {
            Some(text) => {
                text.push('\n');
                text
            }
            none => none.insert(String::new()),
        };
        let start = out.len();
        push_text(paragraph, out, start);
    }
    text
}

/// A line break in the XML is only layout and reads as one space. Repeated spaces are kept:
/// LibreOffice writes them as they are, not as `text:s`.
fn push_text(e: &Element, out: &mut String, start: usize) {
    for node in &e.children {
        if out.len() >= MAX_CELL_TEXT_BYTES {
            return;
        }
        match node {
            Node::Text(raw) => {
                let plain = crate::zip_guard::unescape_xml_str(raw);
                let is_space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
                let mut rest = plain.as_str();
                while !rest.is_empty() {
                    let starts_with_space = rest.starts_with(is_space);
                    let end = rest
                        .find(|c| is_space(c) != starts_with_space)
                        .unwrap_or(rest.len());
                    let (run, tail) = rest.split_at(end);
                    rest = tail;
                    if !starts_with_space || !run.contains(['\t', '\r', '\n']) {
                        out.push_str(run);
                    } else if out.len() > start && !out.ends_with(' ') {
                        out.push(' ');
                    }
                }
            }
            Node::Element(child) => match child.name.as_str() {
                "text:s" => {
                    let count = repeat(child, "text:c") as usize;
                    let room = MAX_CELL_TEXT_BYTES.saturating_sub(out.len());
                    out.extend(std::iter::repeat_n(' ', count.min(room)));
                }
                "text:tab" => out.push('\t'),
                "text:line-break" => out.push('\n'),
                // Comments and pictures carry text that is not cell content.
                "office:annotation" | "text:ruby-text" => {}
                name if name.starts_with("draw:") => {}
                _ => push_text(child, out, start),
            },
            Node::Raw(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(tables: &str) -> Workbook {
        let content = format!(
            r##"<office:document-content><office:automatic-styles>
<number:currency-style style:name="N1P0"><number:currency-symbol>$</number:currency-symbol><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:currency-style>
<number:currency-style style:name="N1"><style:text-properties fo:color="#ff0000"/><number:text>-</number:text><number:currency-symbol>$</number:currency-symbol><number:number number:decimal-places="2" number:min-integer-digits="1" number:grouping="true"/><style:map style:condition="value()>=0" style:apply-style-name="N1P0"/></number:currency-style>
<style:style style:name="base" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style>
<style:style style:name="money" style:family="table-cell" style:parent-style-name="base" style:data-style-name="N1"><style:table-cell-properties fo:background-color="#ffff00" fo:border="0.74pt solid #000000"/><style:paragraph-properties fo:text-align="center"/></style:style>
<style:style style:name="wide" style:family="table-column"><style:table-column-properties style:column-width="1in"/></style:style>
</office:automatic-styles><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"##
        );
        let mut package = Package::empty();
        package.set("content.xml", content);
        let bytes = package.save().unwrap();
        read_ods(Package::open(&bytes).unwrap()).unwrap()
    }

    #[test]
    fn looks_values_and_formulas_are_read() {
        let book = book(
            r#"<table:table table:name="A"><table:table-column table:style-name="wide" table:number-columns-repeated="2"/>
<table:table-row><table:table-cell table:style-name="money" office:value-type="currency" office:value="-1234.5"><text:p>-$1,234.50</text:p></table:table-cell><table:table-cell office:value-type="date" office:date-value="2024-03-01"><text:p>1 March</text:p></table:table-cell>
<table:table-cell table:formula="of:=SUM([.A1:.B1];[$'My Sheet'.C$3])+{1;2|3;4}" office:value-type="float" office:value="7"/></table:table-row>
<table:table-row><table:table-cell table:number-columns-spanned="2" table:number-rows-spanned="1" office:value-type="string"><text:p>a<text:s text:c="2"/>b</text:p><text:p>c</text:p></table:table-cell><table:covered-table-cell/></table:table-row></table:table>"#,
        );
        let sheet = &book.sheets[0];
        let cell = |r, c| sheet.cell(r, c).unwrap();
        let style = book.style(cell(0, 0).style);
        assert_eq!(&*style.number_format, "$#,##0.00;[Red]-$#,##0.00");
        assert!(
            style.font.bold
                && style.borders.left.is_some()
                && style.align.horizontal == HAlign::Center
        );
        assert_eq!(book.shown(cell(0, 0)).text, "-$1,234.50");
        assert_eq!(
            (cell(0, 1).value.clone(), book.shown(cell(0, 1)).text),
            (Value::Number(45352.0), "1 March".into())
        );
        assert_eq!(
            cell(0, 2).formula.as_deref(),
            Some("SUM(A1:B1,'My Sheet'!C$3)+{1,2;3,4}")
        );
        assert_eq!(cell(1, 0).value, Value::text("a  b\nc"));
        assert_eq!(sheet.merges[0].to_string(), "A2:B2");
        assert!((sheet.column_points(1) - 72.0).abs() < 1.0);
    }

    #[test]
    fn matrix_formulas_stay_array_formulas() {
        let book = book(
            r#"<table:table table:name="A"><table:table-row><table:table-cell office:value-type="float" office:value="3"/><table:table-cell office:value-type="float" office:value="3"/>
<table:table-cell table:formula="of:=SUM([.A1:.B1]*[.A1:.B1])" table:number-matrix-columns-spanned="1" table:number-matrix-rows-spanned="1" office:value-type="float" office:value="18"/>
<table:table-cell table:formula="of:=[.A1:.B1]*2" table:number-matrix-columns-spanned="2" table:number-matrix-rows-spanned="1" office:value-type="float" office:value="6"/><table:table-cell office:value-type="float" office:value="6"/></table:table-row></table:table>"#,
        );
        let bytes = crate::sheets::write::to_xlsx(&book).unwrap();
        let ops = serde_json::json!([{"op": "set", "range": "A!A1", "value": 1}]);
        let ops = crate::sheets::edit::parse_ops(&ops).unwrap();
        let edited = crate::sheets::edit::edit_xlsx(&bytes, &ops).unwrap();
        let book = crate::sheets::read(&edited.bytes, "a.xlsx").unwrap();
        let cell = |col| book.sheets[0].cell(0, col).unwrap();
        assert_eq!(cell(2).array().unwrap().to_string(), "C1");
        assert_eq!(cell(3).array().unwrap().to_string(), "D1:E1");
        let values: Vec<_> = (2..5).map(|col| cell(col).value.clone()).collect();
        assert_eq!(values, [10.0, 2.0, 6.0].map(Value::Number));
    }

    #[test]
    fn a_file_from_libreoffice_is_read() {
        let bytes = include_bytes!("../../tests/fixtures/workbook.ods");
        let book = crate::sheets::read(bytes, "workbook.ods").unwrap();
        let sheet = &book.sheets[0];
        let total = sheet.cell(5, 2).unwrap();
        assert_eq!(total.formula.as_deref(), Some("SUM(C2:C5)"));
        let shown = |row, col| book.shown(sheet.cell(row, col).unwrap()).text;
        let row: Vec<_> = (0..4).map(|c| shown(1, c)).collect();
        assert_eq!(row, ["North", "2026-01-15", "$1,234.50", "25.0%"]);
        let format = &book.style(total.style).number_format;
        assert_eq!(
            crate::sheets::numfmt::format_value(format, &total.value, false).text,
            "$99,579.93"
        );
    }

    #[test]
    fn repeats_are_bounded_and_hidden_content_is_left_out() {
        let book = book(
            r#"<table:dde-links><table:table table:name="no"><table:table-row/></table:table></table:dde-links>
<table:table table:name="A"><table:table-row table:number-rows-repeated="3"><table:table-cell table:number-columns-repeated="2" office:value-type="float" office:value="5"/><table:table-cell table:number-columns-repeated="16382" table:style-name="money"/></table:table-row>
<table:table-row table:number-rows-repeated="1048570"><table:table-cell table:number-columns-repeated="16384" table:style-name="money"/></table:table-row>
<table:table-row><table:table-cell><office:annotation><text:p>note</text:p></office:annotation><text:p>x<draw:frame><text:p>y</text:p></draw:frame></text:p></table:table-cell></table:table-row></table:table>
<table:table table:name="copy"><table:table-source/><table:table-row/></table:table>"#,
        );
        assert_eq!(book.sheets.len(), 1);
        let sheet = &book.sheets[0];
        assert_eq!(sheet.used_area().unwrap().to_string(), "A1:B1048574");
        assert_eq!(sheet.rows.values().map(|r| r.cells.len()).sum::<usize>(), 7);
        assert_eq!(sheet.cell(1_048_573, 0).unwrap().value, Value::text("x"));
    }

    #[test]
    fn times_and_durations_are_parts_of_a_day() {
        assert_eq!(duration("PT12H00M00S"), Some(0.5));
        assert_eq!(duration("-P1DT6H"), Some(-1.25));
        assert_eq!(duration("PTxS"), None);
    }
}
