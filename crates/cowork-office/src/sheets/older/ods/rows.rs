//! The rows of a table and their cells.

use super::Reader;
use super::looks::font_of;
use super::sheet::{Table, is_hidden, span_end};
use super::styles::{CELL, DEFAULT};
use super::text::{Text, read};
use super::values::{date, duration, points, repeat};
use crate::sheets::model::{Area, ErrorKind, MAX_COLS, MAX_ROWS};
use crate::sheets::older::cells::{Content, Formula, RowLook};
use crate::sheets::older::links::Link;
use crate::sheets::older::looks::{Color, Tone};
use crate::sheets::older::notes::Note;
use crate::sheets::older::texts::rich_text;
use crate::sheets::xml::Element;

/// Empty cells or rows that only have a look, in one repeated group.
const MAX_REPEATED_LOOKS: u64 = 20_000;
/// Different texts that are kept in the list that cells share.
const MAX_SHARED: usize = 1_000_000;
/// From this many cells up to the end of a row, their look is the one of the row.
const LONG_RUN: u32 = 256;
/// How links look that have no look of their own.
const LINK_COLOR: [u8; 3] = [0x05, 0x63, 0xC1];

#[derive(Debug, Clone)]
enum Value {
    Empty,
    Number(f64),
    Bool(bool),
    Error(&'static str),
    Shared(u32),
    Text(String),
}

struct Cell {
    col: u32,
    count: u32,
    look: Option<u32>,
    value: Value,
    formula: Option<String>,
    /// The cells that a formula for a whole matrix fills.
    matrix: Option<Area>,
}

impl Cell {
    fn is_empty(&self) -> bool {
        matches!(self.value, Value::Empty) && self.formula.is_none()
    }
}

impl Reader<'_, '_> {
    /// The number of the cell format for a style.
    pub fn look(&mut self, style: &str) -> u32 {
        self.looks.number(style, &self.styles, self.book)
    }

    pub fn read_row(&mut self, e: &Element, table: &mut Table) -> Result<(), String> {
        let first = table.next_row;
        let count = repeat(e, "table:number-rows-repeated").min(MAX_ROWS - first);
        if count == 0 {
            return Ok(());
        }
        table.next_row += count;
        let mut look = self.row_look(e, count, table);
        let row_style = e.attr("table:default-cell-style-name");
        let row_style = row_style.map(|name| self.look(&name));
        table.covers.retain(|(area, _)| area.bottom >= first);
        let mut cells = Vec::new();
        let mut next = 0u32;
        for e in e.elements() {
            let is_covered = e.local() == "covered-table-cell";
            if !is_covered && e.local() != "table-cell" {
                continue;
            }
            let columns = repeat(e, "table:number-columns-repeated").min(MAX_COLS - next);
            if columns == 0 {
                break;
            }
            let area = Area::new((first, next), (first + count - 1, next + columns - 1));
            let mut cell = self.read_cell(e, area, table)?;
            next += columns;
            cell.look = cell.look.or(row_style);
            if is_covered {
                self.spend(table.covers.len())?;
                // The lines around joined cells come from all cells at their edge.
                let cover = table
                    .covers
                    .iter()
                    .find(|(a, _)| a.contains(first, cell.col));
                cell.look = cover.map(|c| c.1).or(cell.look);
            }
            cells.push(cell);
        }
        // A look that goes on to the end of the sheet is one of the row.
        if let Some(last) = cells.last()
            && last.is_empty()
            && last.count >= LONG_RUN
            && last.col + last.count == MAX_COLS
            && let Some(own) = last.look
            && (table.last_columns.0 > last.col || table.last_columns.1 != own)
        {
            look.style = Some(own);
            cells.pop();
        }
        self.write_rows(first, count, &look, &cells, table)
    }

    fn row_look(&mut self, e: &Element, count: u32, table: &mut Table) -> RowLook {
        let style = e.attr("table:style-name").unwrap_or_default();
        let own = self.styles.find("table-row", &style);
        let own = own.and_then(|s| s.child("table-row-properties"));
        let height = own.and_then(|p| points(&p.attr("style:row-height")?));
        let follows = own.is_none_or(|p| p.flag("style:use-optimal-row-height", false));
        let breaks = own.is_some_and(|p| p.attr("fo:break-before").as_deref() == Some("page"));
        let first = table.next_row - count;
        if breaks && first > 0 {
            table.settings.page.breaks[0].push((first, None, true));
        }
        let is_hidden = is_hidden(e);
        table
            .grid
            .add_rows(count, if is_hidden { Some(0.0) } else { height });
        RowLook {
            // Excel stops at 409.5 points.
            height: height.map(|h| (h.clamp(0.0, 409.5) * 100.0).round() / 100.0),
            has_own_height: !follows && height.is_some(),
            is_hidden,
            level: table.row_groups.level() as u8,
            is_collapsed: std::mem::take(&mut table.row_groups.is_folded),
            ..RowLook::default()
        }
    }

    fn read_cell(&mut self, e: &Element, area: Area, table: &mut Table) -> Result<Cell, String> {
        let (row, col) = (area.top, area.left);
        let style = e.attr("table:style-name");
        let look = style.as_deref().map(|name| self.look(name));
        if let Some(name) = style.filter(|n| self.has_rules(n)) {
            table.ruled.entry(name).or_default().add(area);
        }
        if let Some(name) = e.attr("table:content-validation-name") {
            table.validated.entry(name).or_default().add(area);
        }
        for child in e.elements() {
            if child.name == "office:annotation" {
                let note = self.read_note(child, row, col);
                table.notes.push(note);
            } else if child.name.starts_with("draw:") {
                self.keep_shape(child, Some((row, col)), table);
            }
        }
        let text = read(e);
        if text.as_ref().is_some_and(|t| t.is_cut) {
            self.book
                .note("Some texts are cut to the 32,767 characters that a cell can hold.");
        }
        if let Some(text) = &text {
            self.read_link(text, row, col, table);
            if table.wanted.contains(&row)
                && e.attr("office:value-type").as_deref() == Some("string")
            {
                table.heads.insert((row, col), text.plain());
            }
        }
        let formula = e.attr("table:formula").and_then(|f| {
            let formula = self.formulas.formula(&f);
            self.book.unread += usize::from(formula.is_none());
            formula
        });
        let span = |rows: &str, cols: &str| {
            let bottom = span_end(row, repeat(e, rows), MAX_ROWS);
            Area::new(
                (row, col),
                (bottom, span_end(col, repeat(e, cols), MAX_COLS)),
            )
        };
        let joined = span("table:number-rows-spanned", "table:number-columns-spanned");
        if joined.cells() > 1 && area.cols() == 1 {
            // Rows that are the same are written once, with the joined cells of each.
            for i in 0..if joined.rows() == 1 { area.rows() } else { 1 } {
                self.spend(1)?;
                table
                    .settings
                    .merges
                    .push(Area::new((row + i, col), (joined.bottom + i, joined.right)));
            }
            let look = look.unwrap_or_else(|| table.column_look(col));
            table.covers.push((joined, look));
        }
        let is_matrix = e.attr("table:number-matrix-columns-spanned").is_some();
        let matrix = (is_matrix && formula.is_some()).then(|| {
            span(
                "table:number-matrix-rows-spanned",
                "table:number-matrix-columns-spanned",
            )
        });
        let value = self.read_value(e, text, look.unwrap_or(0), formula.is_some())?;
        Ok(Cell {
            col,
            count: area.cols(),
            look,
            value,
            formula,
            matrix,
        })
    }

    fn read_value(
        &mut self,
        e: &Element,
        text: Option<Text>,
        look: u32,
        is_result: bool,
    ) -> Result<Value, String> {
        let kind = e.attr("office:value-type");
        let is_error = e.attr("calcext:value-type").as_deref() == Some("error");
        let value = match kind.as_deref() {
            _ if is_error => {
                let text = text.as_ref().map(Text::plain).unwrap_or_default();
                Some(Value::Error(
                    ErrorKind::parse(&text).map_or("#VALUE!", ErrorKind::as_str),
                ))
            }
            Some("float" | "percentage" | "currency") => {
                e.number("office:value").map(Value::Number)
            }
            Some("date") => e
                .attr("office:date-value")
                .and_then(|d| date(&d, self.date1904))
                .map(Value::Number),
            Some("time") => e
                .attr("office:time-value")
                .and_then(|t| duration(&t))
                .map(Value::Number),
            Some("boolean") => Some(Value::Bool(e.flag("office:boolean-value", false))),
            _ => None,
        };
        if let Some(value) = value {
            return Ok(value);
        }
        let stored = e
            .attr("office:string-value")
            .filter(|_| kind.as_deref() == Some("string"));
        let Some(text) = text.filter(|t| !t.parts.is_empty()) else {
            return Ok(match stored.filter(|s| !s.is_empty()) {
                Some(text) if is_result => Value::Text(text),
                Some(text) => self.shared(text),
                None if is_result && kind.is_some() => Value::Text(String::new()),
                None => Value::Empty,
            });
        };
        let plain = text.plain();
        if let Some(error) = ErrorKind::parse(&plain).filter(|_| is_result || kind.is_none()) {
            return Ok(Value::Error(error.as_str()));
        }
        if is_result {
            return Ok(Value::Text(stored.unwrap_or(plain)));
        }
        if text.has_looks() {
            return Ok(self.rich(e, &text, look));
        }
        Ok(self.shared(plain))
    }

    /// Puts a text on the list that cells share.
    fn shared(&mut self, text: String) -> Value {
        if let Some(number) = self.strings.get(&text) {
            return Value::Shared(*number);
        }
        if self.strings.len() >= MAX_SHARED {
            return Value::Text(text);
        }
        let number = self.book.strings.count() as u32;
        self.book.strings.add(&text);
        self.strings.insert(text, number);
        Value::Shared(number)
    }

    fn rich(&mut self, cell: &Element, text: &Text, look: u32) -> Value {
        let style = cell.attr("table:style-name");
        let base = self.styles.props(CELL, style.as_deref().unwrap_or(DEFAULT));
        let parts: Vec<(String, Option<Element>)> = text
            .parts
            .iter()
            .map(|part| {
                let own = part.style.as_deref().map(|s| self.styles.props("text", s));
                if own.is_none() && part.link.is_none() {
                    return (part.text.clone(), None);
                }
                let own = own.unwrap_or_default();
                let mut font = font_of(&base.with(&own), &self.styles);
                if part.link.is_some() && own.get("fo:color").is_none() {
                    font.color = Some(Color::new(Tone::Rgb(LINK_COLOR)));
                    font.underline = 1;
                }
                (part.text.clone(), Some(font.element("rPr", "rFont")))
            })
            .collect();
        let item = rich_text("si", &parts);
        // The same text can look different in another cell.
        let key = format!("\u{1}{look}\u{1}{}", item.to_xml());
        if let Some(number) = self.strings.get(&key) {
            return Value::Shared(*number);
        }
        let number = self.book.strings.count() as u32;
        self.book.strings.add_element(&item);
        if self.strings.len() < MAX_SHARED {
            self.strings.insert(key, number);
        }
        Value::Shared(number)
    }

    fn read_link(&mut self, text: &Text, row: u32, col: u32, table: &mut Table) {
        let mut links = text.parts.iter().filter_map(|p| p.link.as_deref());
        let Some(first) = links.next() else { return };
        if links.any(|l| l != first) {
            self.book
                .note("Cells with several links keep only the first one.");
        }
        let (address, place) = self.link_target(first);
        table.settings.links.push(Link {
            area: Area::cell(row, col),
            address,
            place,
            shown: None,
            tip: None,
        });
    }

    /// The address of a link, and its place in this workbook when it is in it.
    pub fn link_target(&mut self, link: &str) -> (Option<String>, Option<String>) {
        let Some(place) = link.strip_prefix('#') else {
            // Addresses count from inside of the file, which is a folder to them.
            let address = link.strip_prefix("../").unwrap_or(link);
            return (Some(address.to_owned()), None);
        };
        let place = place.strip_suffix(".range").unwrap_or(place);
        let own = self.formulas.reference(place).unwrap_or_else(|| {
            // A sheet without a cell, or a name.
            let name = place.trim_start_matches('$').trim_matches('\'');
            let new = self.formulas.renamed.get(name).map_or(name, String::as_str);
            if self.names.iter().any(|n| n == new) {
                format!("{}!A1", crate::sheets::formula::rewrite::quote_sheet(new))
            } else {
                name.to_owned()
            }
        });
        (None, Some(own))
    }

    fn read_note(&mut self, e: &Element, row: u32, col: u32) -> (Note, Option<(f64, f64)>) {
        let author = e.child("creator").map(Element::text).unwrap_or_default();
        let text = read(e).unwrap_or_default();
        let style = e.attr("draw:style-name").unwrap_or_default();
        let look = self.styles.props("graphic", &style);
        let parts = text.parts.iter().map(|part| {
            let own = part.style.as_deref().map(|s| self.styles.props("text", s));
            let font = own.map(|own| font_of(&look.with(&own), &self.styles));
            (part.text.clone(), font.map(|f| f.element("rPr", "rFont")))
        });
        let size = |name: &str| e.attr(name).and_then(|v| points(&v)).filter(|v| *v > 0.0);
        let note = Note {
            row,
            col,
            author,
            text: parts.collect(),
            is_shown: e.flag("office:display", false),
            place: None,
            fill: look.color("draw:fill-color"),
        };
        (note, size("svg:width").zip(size("svg:height")))
    }

    fn write_rows(
        &mut self,
        first: u32,
        count: u32,
        look: &RowLook,
        cells: &[Cell],
        table: &mut Table,
    ) -> Result<(), String> {
        // Cells without content only matter when they look other than their column.
        let has_look = |cell: &Cell, col: u32, table: &Table| match cell.look {
            _ if look.style.is_some() => true,
            Some(own) => own != table.column_look(col),
            None => false,
        };
        let has_content = cells.iter().any(|c| !c.is_empty());
        let mut looks = 0u64;
        for cell in cells
            .iter()
            .filter(|c| c.is_empty() && (c.look.is_some() || look.style.is_some()))
        {
            self.spend(cell.count as usize)?;
            let seen = (cell.col..cell.col + cell.count).filter(|c| has_look(cell, *c, table));
            looks += seen.count() as u64 * u64::from(count);
        }
        let shows_looks = looks <= MAX_REPEATED_LOOKS;
        let has_own_look = look.has_own_height
            || look.is_hidden
            || look.level > 0
            || look.is_collapsed
            || look.style.is_some();
        if looks > 0 && !shows_looks
            || has_own_look && !has_content && u64::from(count) > MAX_REPEATED_LOOKS
        {
            self.book
                .note("Some looks of many empty rows are left out.");
        }
        let is_needed = has_content
            || looks > 0 && shows_looks
            || has_own_look && u64::from(count) <= MAX_REPEATED_LOOKS;
        if !is_needed {
            return Ok(());
        }
        for i in 0..count {
            self.spend(1)?;
            let own = RowLook {
                is_collapsed: look.is_collapsed && i == 0,
                ..look.clone()
            };
            table.sheet.cells.row(first + i, &own);
            for cell in cells {
                if cell.is_empty() && !shows_looks {
                    continue;
                }
                self.spend(cell.count as usize)?;
                for col in cell.col..cell.col + cell.count {
                    if cell.is_empty() && !has_look(cell, col, table) {
                        continue;
                    }
                    if self.left == 0 {
                        self.book
                            .note("The workbook is too large, so part of it was not read.");
                        return Ok(());
                    }
                    self.left -= 1;
                    let look = cell.look.unwrap_or_else(|| table.column_look(col));
                    let is_first = i == 0 && col == cell.col;
                    let formula = cell.formula.as_deref();
                    let formula = match cell.matrix {
                        Some(area) => formula
                            .filter(|_| is_first)
                            .map(|text| Formula::Array { text, area }),
                        None => formula.map(Formula::Own),
                    };
                    let content = match &cell.value {
                        Value::Empty => Content::Empty,
                        Value::Number(v) => Content::Number(*v),
                        Value::Bool(v) => Content::Bool(*v),
                        Value::Error(name) => Content::Error(name),
                        Value::Shared(number) => Content::Shared(*number),
                        Value::Text(text) => Content::Text(text),
                    };
                    table.sheet.cells.cell(col, look, content, formula);
                }
            }
        }
        Ok(())
    }
}
