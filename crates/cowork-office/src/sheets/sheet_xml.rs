//! A worksheet part split into its cells and everything else, for reading and lossless editing.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

use quick_xml::Reader;
use quick_xml::events::Event;

use super::model::{Area, MAX_COLS, MAX_ROWS, cell_name, parse_row};
use super::xml::{Document, Element, Node, local};

/// The order the format prescribes for the parts of a worksheet.
pub const ORDER: &[&str] = &[
    "sheetPr",
    "dimension",
    "sheetViews",
    "sheetFormatPr",
    "cols",
    "sheetData",
    "sheetCalcPr",
    "sheetProtection",
    "protectedRanges",
    "scenarios",
    "autoFilter",
    "sortState",
    "dataConsolidate",
    "customSheetViews",
    "mergeCells",
    "phoneticPr",
    "conditionalFormatting",
    "dataValidations",
    "hyperlinks",
    "printOptions",
    "pageMargins",
    "pageSetup",
    "headerFooter",
    "rowBreaks",
    "colBreaks",
    "customProperties",
    "cellWatches",
    "ignoredErrors",
    "smartTags",
    "drawing",
    "legacyDrawing",
    "legacyDrawingHF",
    "drawingHF",
    "picture",
    "oleObjects",
    "controls",
    "webPublishItems",
    "tableParts",
    "extLst",
];

#[derive(Debug, Clone)]
enum Source {
    /// A piece of the text the sheet was read from.
    Read(Range<usize>),
    New(Element),
}

#[derive(Debug, Clone)]
pub struct RawCell {
    source: Source,
    /// The address inside the source.
    at: (u32, u32),
}

#[derive(Debug, Clone)]
pub struct RawRow {
    /// The row's own attributes.
    pub element: Element,
    pub cells: BTreeMap<u32, RawCell>,
    /// What follows the cells, such as extensions.
    rest: String,
}

impl RawRow {
    fn new(prefix: &str) -> Self {
        Self {
            element: Element::new(format!("{prefix}row")),
            cells: BTreeMap::new(),
            rest: String::new(),
        }
    }
}

/// A worksheet part. `doc` holds everything but the rows.
#[derive(Debug, Clone)]
pub struct SheetXml {
    text: String,
    pub doc: Document,
    pub rows: BTreeMap<u32, RawRow>,
}

impl SheetXml {
    /// Splits a worksheet. Reading stops at `max_cells`, and the flag says whether that happened.
    pub fn parse(text: String, max_cells: usize) -> Result<(Self, bool), String> {
        let (start, end) = match find_rows(&text)? {
            Some(range) => (range.start, range.end),
            None => (text.len(), text.len()),
        };
        let mut frame = String::with_capacity(text.len() - (end - start));
        frame.push_str(&text[..start]);
        frame.push_str(&text[end..]);
        let doc = Document::parse(&frame)?;
        let mut sheet = Self {
            text,
            doc,
            rows: BTreeMap::new(),
        };
        let truncated = sheet.read_rows(start..end, max_cells)?;
        Ok((sheet, truncated))
    }

    pub fn prefix(&self) -> &str {
        self.doc.root.prefix()
    }

    fn read_rows(&mut self, range: Range<usize>, max_cells: usize) -> Result<bool, String> {
        let base = range.start;
        let text = &self.text[range];
        let mut reader = Reader::from_str(text);
        reader.config_mut().check_end_names = false;
        let bad = |e| format!("The sheet's cells cannot be read. {e}");
        let mut count = 0usize;
        let mut next_row = 0u32;
        let mut current: Option<(u32, RawRow)> = None;
        let mut rows = BTreeMap::new();
        let mut next_col = 0u32;
        let mut keep = |row: Option<(u32, RawRow)>| {
            let Some((index, row)) = row else { return };
            match rows.entry(index) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(row);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    let old: &mut RawRow = slot.get_mut();
                    old.cells.extend(row.cells);
                    old.rest.push_str(&row.rest);
                }
            }
        };
        let mut truncated = false;
        loop {
            let start = reader.buffer_position() as usize;
            let event = reader.read_event().map_err(|e| bad(e.to_string()))?;
            let (tag, is_empty) = match &event {
                Event::Eof => break,
                Event::Start(e) => (e, false),
                Event::Empty(e) => (e, true),
                Event::End(e) => {
                    if local(e.name().as_ref()) == "row" {
                        keep(current.take());
                    }
                    continue;
                }
                Event::DocType(_) => return Err(bad("It has a document type declaration.".into())),
                _ => continue,
            };
            let name = tag.name();
            let is_cell = local(name.as_ref()) == "c";
            if current.is_none() {
                if local(name.as_ref()) != "row" {
                    continue;
                }
                let element = Element::from_tag(tag)?;
                let index = element.attr("r").and_then(|r| parse_row(r.trim()));
                let index = index.unwrap_or(next_row);
                if index >= MAX_ROWS {
                    return Err(bad("It has too many rows.".into()));
                }
                next_row = index + 1;
                next_col = 0;
                let row = RawRow {
                    element,
                    cells: BTreeMap::new(),
                    rest: String::new(),
                };
                if is_empty {
                    keep(Some((index, row)));
                } else {
                    current = Some((index, row));
                }
                continue;
            }
            let address = is_cell
                .then(|| tag.attributes().flatten().find(|a| a.key.as_ref() == "r"))
                .flatten()
                .and_then(|a| Area::parse(&a.value));
            let is_placed = address.is_some();
            if !is_empty {
                skip_to_end(&mut reader)?;
            }
            let end = reader.buffer_position() as usize;
            let Some((row, data)) = &mut current else {
                continue;
            };
            if !is_cell {
                data.rest.push_str(&text[start..end]);
                continue;
            }
            count += 1;
            if count > max_cells {
                truncated = true;
                break;
            }
            // The row element decides the row, whatever the cell says.
            let col = address.map_or(next_col, |a| a.left);
            if col >= MAX_COLS {
                return Err(bad("A row has too many cells.".into()));
            }
            next_col = col + 1;
            let mut cell = RawCell {
                source: Source::Read(base + start..base + end),
                at: address.map_or((*row, col), |a| (a.top, a.left)),
            };
            if !is_placed {
                let mut element = parse_cell(&text[start..end])?;
                element.set_attr("r", &cell_name(*row, col));
                cell.source = Source::New(element);
            }
            data.cells.insert(col, cell);
        }
        keep(current.take());
        self.rows = rows;
        Ok(truncated)
    }

    /// A cell as an element with its current address.
    pub fn cell(&self, row: u32, col: u32) -> Option<Element> {
        self.element(row, col, self.rows.get(&row)?.cells.get(&col)?)
    }

    fn element(&self, row: u32, col: u32, cell: &RawCell) -> Option<Element> {
        let mut element = match &cell.source {
            Source::Read(range) => parse_cell(&self.text[range.clone()]).ok()?,
            Source::New(element) => element.clone(),
        };
        if cell.at != (row, col) {
            element.set_attr("r", &cell_name(row, col));
        }
        Some(element)
    }

    /// Whether a cell has a formula, without reading all of it.
    pub fn has_formula(&self, cell: &RawCell) -> bool {
        match &cell.source {
            Source::Read(range) => {
                let text = &self.text[range.clone()];
                text.contains("<f") || text.contains(":f")
            }
            Source::New(element) => element.child("f").is_some(),
        }
    }

    /// Whether a cell has a formula that is more than a text: a shared one, or one that fills an
    /// area.
    fn has_special_formula(&self, cell: &RawCell) -> bool {
        match &cell.source {
            Source::Read(range) => {
                let text = &self.text[range.clone()];
                let mut starts = text.match_indices("<f").chain(text.match_indices(":f"));
                starts.any(|(at, found)| !text[at + found.len()..].starts_with('>'))
            }
            Source::New(element) => {
                let formula = element.child("f");
                formula.is_some_and(|f| f.attrs().next().is_some())
            }
        }
    }

    /// The formula of a cell, without copying the rest of the cell.
    pub fn formula(&self, row: u32, col: u32) -> Option<Cow<'_, Element>> {
        match &self.rows.get(&row)?.cells.get(&col)?.source {
            Source::Read(range) => {
                let cell = parse_cell(&self.text[range.clone()]).ok()?;
                cell.child("f").cloned().map(Cow::Owned)
            }
            Source::New(element) => element.child("f").map(Cow::Borrowed),
        }
    }

    fn cells_where(&self, fits: impl Fn(&RawCell) -> bool) -> Vec<(u32, u32)> {
        let mut found = Vec::new();
        for (&row, data) in &self.rows {
            let cells = data.cells.iter().filter(|c| fits(c.1));
            found.extend(cells.map(|(&col, _)| (row, col)));
        }
        found
    }

    /// The addresses of all cells that have a formula.
    pub fn formula_cells(&self) -> Vec<(u32, u32)> {
        self.cells_where(|c| self.has_formula(c))
    }

    /// The addresses of the cells with shared formulas and with formulas that fill an area.
    pub fn special_formula_cells(&self) -> Vec<(u32, u32)> {
        self.cells_where(|c| self.has_special_formula(c))
    }

    pub fn row_mut(&mut self, row: u32) -> &mut RawRow {
        let prefix = self.doc.root.prefix();
        self.rows.entry(row).or_insert_with(|| RawRow::new(prefix))
    }

    pub fn set_cell(&mut self, row: u32, col: u32, mut element: Element) {
        element.set_attr("r", &cell_name(row, col));
        let cell = RawCell {
            source: Source::New(element),
            at: (row, col),
        };
        self.row_mut(row).cells.insert(col, cell);
    }

    /// The element for a cell, new when there is none yet.
    pub fn cell_or_new(&self, row: u32, col: u32) -> Element {
        self.cell(row, col)
            .unwrap_or_else(|| Element::new(format!("{}c", self.prefix())))
    }

    pub fn remove_cell(&mut self, row: u32, col: u32) {
        if let Some(data) = self.rows.get_mut(&row) {
            data.cells.remove(&col);
        }
    }

    /// Writes the part.
    pub fn to_xml(&self) -> String {
        let prefix = self.prefix();
        let mut out = String::with_capacity(self.text.len() + 256);
        let frame = self.doc.to_xml();
        let open = format!("<{prefix}sheetData");
        let Some(start) = frame.find(&open) else {
            return frame;
        };
        let tag_end = frame[start..]
            .find('>')
            .map_or(frame.len(), |i| start + i + 1);
        let close = format!("</{prefix}sheetData>");
        let tag = &frame[start..tag_end];
        let rest = match tag.strip_suffix("/>") {
            Some(tag) => {
                out.push_str(&frame[..start]);
                out.push_str(tag);
                out.push('>');
                &frame[tag_end..]
            }
            None => {
                let end = frame[tag_end..]
                    .find(&close)
                    .map_or(frame.len(), |i| tag_end + i + close.len());
                out.push_str(&frame[..tag_end]);
                &frame[end..]
            }
        };
        for (&row, data) in &self.rows {
            self.write_row(row, data, &mut out);
        }
        out.push_str(&close);
        out.push_str(rest);
        out
    }

    fn write_row(&self, row: u32, data: &RawRow, out: &mut String) {
        let mut element = data.element.clone();
        let number = (row + 1).to_string();
        if element.attr("r").as_ref() != Some(&number) {
            element.set_attr("r", &number);
        }
        // A hint of the first and last column that is wrong once cells were added or removed.
        let changed = data
            .cells
            .values()
            .any(|c| matches!(c.source, Source::New(_)));
        if changed {
            element.remove_attr("spans");
        }
        if data.cells.is_empty() && data.rest.is_empty() {
            element.write(out);
            return;
        }
        let mut tag = element.to_xml();
        tag.truncate(tag.len() - 2);
        out.push_str(&tag);
        out.push('>');
        for (&col, cell) in &data.cells {
            match &cell.source {
                Source::Read(range) if cell.at == (row, col) => {
                    out.push_str(&self.text[range.clone()])
                }
                _ => {
                    if let Some(element) = self.element(row, col, cell) {
                        element.write(out);
                    }
                }
            }
        }
        out.push_str(&data.rest);
        out.push_str(&format!("</{}>", element.name));
    }

    /// Moves whole rows. Rows for which `place` returns none are dropped.
    pub fn move_rows(&mut self, place: impl Fn(u32) -> Option<u32>) {
        let rows = std::mem::take(&mut self.rows);
        self.rows = rows
            .into_iter()
            .filter_map(|(row, data)| Some((place(row)?, data)))
            .map(|(row, mut data)| {
                data.element.set_attr("r", &(row + 1).to_string());
                (row, data)
            })
            .collect();
    }

    /// Moves whole columns. Columns for which `place` returns none are dropped.
    pub fn move_columns(&mut self, place: impl Fn(u32) -> Option<u32>) {
        for data in self.rows.values_mut() {
            let cells = std::mem::take(&mut data.cells);
            data.cells = cells
                .into_iter()
                .filter_map(|(col, cell)| Some((place(col)?, cell)))
                .collect();
            data.element.remove_attr("spans");
        }
    }
}

/// Finds the content of `sheetData`.
fn find_rows(text: &str) -> Result<Option<Range<usize>>, String> {
    let mut reader = Reader::from_str(text);
    let bad = |e: quick_xml::Error| format!("The sheet cannot be read. {e}");
    let mut depth = 0u32;
    loop {
        match reader.read_event().map_err(bad)? {
            Event::Eof => return Ok(None),
            Event::Start(e) => {
                if depth == 1 && local(e.name().as_ref()) == "sheetData" {
                    let name = e.name().as_ref().to_owned();
                    let start = reader.buffer_position() as usize;
                    let close = format!("</{name}");
                    let end = text[start..].find(&close).map(|i| start + i);
                    let end = end.ok_or("The sheet's cells do not end.")?;
                    return Ok(Some(start..end));
                }
                depth += 1;
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
}

fn skip_to_end(reader: &mut Reader<&[u8]>) -> Result<(), String> {
    let mut depth = 1u32;
    while depth > 0 {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            Event::Eof => return Err("A cell does not end.".into()),
            _ => {}
        }
        if depth > 64 {
            return Err("A cell is nested too deeply.".into());
        }
    }
    Ok(())
}

fn parse_cell(text: &str) -> Result<Element, String> {
    Document::parse(text).map(|doc| doc.root)
}

/// Text as files store it. What looks like the code of a control character gets a code itself.
pub fn escape_text(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("_x") {
        return text.into();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for (i, c) in text.char_indices() {
        let code = text
            .get(i + 2..i + 7)
            .filter(|_| text[i..].starts_with("_x"));
        let is_code = code.is_some_and(|code| {
            code.ends_with('_') && code[..4].bytes().all(|b| b.is_ascii_hexdigit())
        });
        if is_code {
            out.push_str("_x005F");
        }
        out.push(c);
    }
    out.into()
}

/// Text for a `t` or `v` element, which loses spaces at its ends unless it says otherwise.
pub fn text_element(name: String, text: &str) -> Element {
    let mut element = Element::new(name);
    if text.starts_with(|c: char| c.is_whitespace())
        || text.ends_with(|c: char| c.is_whitespace())
        || text.contains('\n')
    {
        element.set_attr("xml:space", "preserve");
    }
    element
        .children
        .push(Node::Text(super::xml::escape(&escape_text(text))));
    element
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = r#"<?xml version="1.0"?>
<worksheet xmlns="m" xmlns:x14ac="a"><cols><col min="1" max="2"/></cols><sheetData><row r="1" spans="1:3" x14ac:dyDescent="0.25"><c r="A1" s="1"><v>1</v></c><c r="C1" t="s"><v>0</v></c></row><row r="4"><c r="B4"><f>A1&amp;"x"</f><v/></c><extLst><ext uri="u"/></extLst></row></sheetData><mergeCells count="1"><mergeCell ref="A1:B1"/></mergeCells></worksheet>"#;

    #[test]
    fn an_unchanged_sheet_is_written_as_it_was() {
        let (sheet, truncated) = SheetXml::parse(SHEET.into(), 100).unwrap();
        assert!(!truncated);
        assert_eq!(sheet.to_xml(), SHEET);
        assert_eq!(sheet.formula_cells(), [(3, 1)]);
    }

    #[test]
    fn moved_and_new_cells_get_their_address() {
        let (mut sheet, _) = SheetXml::parse(SHEET.into(), 100).unwrap();
        sheet.move_rows(|r| Some(if r > 1 { r + 1 } else { r }));
        sheet.move_columns(|c| (c != 0).then(|| c - 1));
        sheet.set_cell(
            0,
            5,
            Element::new("c").with_child(Element::new("v").with_text("7")),
        );
        let xml = sheet.to_xml();
        assert!(
            xml.contains(r#"<c r="B1" t="s"><v>0</v></c><c r="F1"><v>7</v></c></row>"#),
            "{xml}"
        );
        assert!(
            xml.contains(r#"<row r="5"><c r="A5"><f>A1&amp;"x"</f>"#),
            "{xml}"
        );
    }

    #[test]
    fn cells_without_addresses_follow_each_other() {
        let xml = "<worksheet><sheetData><row><c><v>1</v></c><c r=\"D1\"/><c/></row><row r=\"9\"/><row><c/></row></sheetData></worksheet>";
        let (sheet, _) = SheetXml::parse(xml.into(), 100).unwrap();
        let cells: Vec<_> = sheet
            .rows
            .iter()
            .flat_map(|(r, d)| d.cells.keys().map(|c| (*r, *c)))
            .collect();
        assert_eq!(cells, [(0, 0), (0, 3), (0, 4), (9, 0)]);
        assert!(sheet.to_xml().contains(r#"<c r="E1"/>"#));
        let (_, truncated) = SheetXml::parse(xml.into(), 2).unwrap();
        assert!(truncated);
    }

    #[test]
    fn an_empty_sheet_can_take_cells() {
        let (mut sheet, _) =
            SheetXml::parse("<x:worksheet><x:sheetData/></x:worksheet>".into(), 9).unwrap();
        sheet.set_cell(1, 1, sheet.cell_or_new(1, 1));
        assert_eq!(
            sheet.to_xml(),
            r#"<x:worksheet><x:sheetData><x:row r="2"><x:c r="B2"/></x:row></x:sheetData></x:worksheet>"#
        );
    }
}
