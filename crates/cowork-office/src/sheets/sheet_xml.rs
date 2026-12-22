//! A worksheet part split into its cells and everything else, for reading and lossless editing.
//!
//! The rows are kept in blocks of text, and only the blocks an edit works on are taken apart. The
//! others are neither parsed, nor written, nor compressed again.

mod order;
mod room;

use std::collections::BTreeMap;
use std::ops::{Range, RangeInclusive};
use std::sync::{Arc, OnceLock};

use memchr::{memchr, memchr_iter, memmem};

use quick_xml::Reader;
use quick_xml::events::Event;

use super::model::{Area, MAX_COLS, MAX_ROWS, Table, cell_name, parse_row};
use super::packed::Packed;
use super::read_cells::{Collector, Context, ReadRows, Scan, Tags, finish, read_text};
use super::rows::Rows;
use super::xml::{Document, Element, Node, escape, local};
use crate::zip_guard::unescape_xml_str;
pub use order::Order;
use room::{Room, Slot};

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

/// How much text goes in a block. Larger blocks compress better, and smaller ones make a change to
/// one cell faster.
const BLOCK_BYTES: usize = 256 << 10;
/// Rows in a block that was built cell by cell.
const BLOCK_ROWS: usize = 1024;
/// Rows added to one block before it is divided.
const LARGE_BLOCK_ROWS: usize = 16 * BLOCK_ROWS;
/// Blocks read before the number of their cells is checked.
const BLOCKS_AT_ONCE: usize = 64;

#[derive(Debug, Clone)]
enum Source {
    /// A piece of the text the block was read from.
    Read(Range<usize>),
    /// A piece of the text of another block.
    From(Arc<String>, Range<usize>),
    /// A new or changed cell. Text takes far less memory than a tree.
    Written(Box<str>),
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

/// Where the text of a block is.
#[derive(Debug, Clone)]
enum Text {
    /// A piece of the part as it was read.
    Plain(Arc<String>, Range<usize>),
    Packed(Arc<Packed>),
    /// Compressed only to take less memory, and once more before it is saved.
    Draft(Arc<Packed>),
    /// A piece of the part in the file, for [`SheetXml::load_text`].
    Stored(Range<usize>),
}

impl Text {
    fn with<T>(&self, run: impl FnOnce(&str) -> T) -> T {
        match self {
            Self::Plain(text, range) => run(&text[range.clone()]),
            Self::Packed(packed) | Self::Draft(packed) => run(&unpacked(packed)),
            // The rows of such a sheet are all read, and its text is loaded before it changes.
            Self::Stored(_) => run(""),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Plain(_, range) | Self::Stored(range) => range.len(),
            Self::Packed(packed) | Self::Draft(packed) => packed.len(),
        }
    }

    fn whole(&self) -> (Arc<String>, Range<usize>) {
        match self {
            Self::Plain(text, range) => (text.clone(), range.clone()),
            _ => {
                let text = Arc::new(self.with(str::to_owned));
                let range = 0..text.len();
                (text, range)
            }
        }
    }

    fn of(text: String) -> Self {
        let range = 0..text.len();
        Self::Plain(Arc::new(text), range)
    }
}

fn unpacked(packed: &Packed) -> String {
    String::from_utf8(packed.unpack()).unwrap_or_default()
}

/// Rows taken apart for changes.
#[derive(Debug, Clone, Default)]
struct Opened {
    text: Arc<String>,
    rows: BTreeMap<u32, RawRow>,
}

impl Opened {
    fn text_of<'t>(&'t self, cell: &'t RawCell) -> &'t str {
        match &cell.source {
            Source::Read(range) => &self.text[range.clone()],
            Source::From(text, range) => &text[range.clone()],
            Source::Written(text) => text,
        }
    }

    fn element(&self, row: u32, col: u32, cell: &RawCell) -> Option<Element> {
        let mut element = parse_cell(self.text_of(cell)).ok()?;
        if cell.at != (row, col) {
            element.set_attr("r", &cell_name(row, col));
        }
        Some(element)
    }

    fn cell(&self, row: u32, col: u32) -> Option<Element> {
        self.element(row, col, self.rows.get(&row)?.cells.get(&col)?)
    }

    fn has_formula(&self, cell: &RawCell) -> bool {
        let text = self.text_of(cell);
        text.contains("<f") || text.contains(":f")
    }

    /// A cell with another formula, or none when `change` leaves it alone.
    fn with_formula(
        &self,
        (row, col): (u32, u32),
        cell: &RawCell,
        change: impl Fn(&str) -> Option<String>,
    ) -> Option<RawCell> {
        let text = self.text_of(cell);
        let at_home = cell.at == (row, col);
        let changed = match formula_in(text).filter(|_| at_home) {
            Some(range) => {
                let new = change(&unescape_xml_str(&text[range.clone()]))?;
                format!(
                    "{}{}{}",
                    &text[..range.start],
                    escape(&new),
                    &text[range.end..]
                )
            }
            None => {
                let mut e = self.element(row, col, cell)?;
                let f = e.child_mut("f")?;
                let new = change(&f.text())?;
                f.set_text(&new);
                e.to_xml()
            }
        };
        Some(RawCell {
            source: Source::Written(changed.into()),
            at: (row, col),
        })
    }

    fn write(&self) -> String {
        let mut out = String::with_capacity(self.text.len().min(4 * BLOCK_BYTES));
        for (&row, data) in &self.rows {
            self.write_row(row, data, &mut out);
        }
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
            .any(|c| !matches!(c.source, Source::Read(_)));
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
            let text = self.text_of(cell);
            if cell.at == (row, col) {
                out.push_str(text);
            } else if !write_moved(text, cell.at, (row, col), out)
                && let Some(element) = self.element(row, col, cell)
            {
                element.write(out);
            }
        }
        out.push_str(&data.rest);
        out.push_str(&format!("</{}>", element.name));
    }
}

/// Writes the text of a cell with a new address. False when its address is not where it usually is.
fn write_moved(text: &str, from: (u32, u32), to: (u32, u32), out: &mut String) -> bool {
    let old = format!(" r=\"{}\"", cell_name(from.0, from.1));
    let Some(start) = text.find(' ').filter(|at| text[*at..].starts_with(&old)) else {
        return false;
    };
    out.push_str(&text[..start]);
    out.push_str(&format!(" r=\"{}\"", cell_name(to.0, to.1)));
    out.push_str(&text[start + old.len()..]);
    true
}

/// Where the text of the formula is in the text of a cell. None when anything about the cell is not
/// as it is usually written, so that it takes the tree to change it.
fn formula_in(text: &str) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let mut found = None;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'<' {
            at += 1;
            continue;
        }
        let end = at + memchr(b'>', &bytes[at..])?;
        let tag = &bytes[at + 1..end];
        // Attributes with one space before them and double quotes around their value.
        let is_plain = !tag.starts_with(b"!")
            && !tag.contains(&b'\'')
            && !tag.ends_with(b" ")
            && !tag.ends_with(b" /")
            && !tag.iter().any(|b| matches!(b, b'\t' | b'\n' | b'\r'))
            && memmem::find(tag, b"  ").is_none()
            && memmem::find(tag, b" =").is_none()
            && memmem::find(tag, b"= ").is_none()
            && tag.iter().filter(|b| **b == b'"').count() % 2 == 0;
        if !is_plain || bytes[end..].starts_with(b"></") {
            return None;
        }
        let name = tag.split(|b| *b == b' ').next()?;
        let is_formula = name == b"f" || name.ends_with(b":f") && !name.starts_with(b"/");
        if is_formula && !tag.ends_with(b"/") {
            let close = end + 1 + memchr(b'<', &bytes[end + 1..])?;
            if found.is_some() || !bytes[close..].starts_with(b"</") {
                return None;
            }
            found = Some(end + 1..close);
        }
        at = end + 1;
    }
    found
}

/// Some rows in a row.
#[derive(Debug, Clone)]
struct Block {
    /// The row it starts with. It ends before the first row of the next block.
    first: u32,
    text: Text,
    /// How far its rows moved since the text was written.
    moved: i64,
    opened: Slot,
    /// Whether `opened` says more than the text.
    edited: bool,
    read: OnceLock<Arc<ReadRows>>,
    failed: OnceLock<String>,
}

impl Block {
    fn new(first: u32, text: Text) -> Self {
        Self {
            first,
            text,
            moved: 0,
            opened: Slot::default(),
            edited: false,
            read: OnceLock::new(),
            failed: OnceLock::new(),
        }
    }

    fn from_rows(first: u32, opened: Opened) -> Self {
        let mut block = Self::new(first, Text::Plain(Arc::default(), 0..0));
        block.opened.set(opened);
        block.edited = true;
        block
    }

    /// Takes the rows apart.
    fn take_apart(&self) -> Opened {
        let (text, range) = self.text.whole();
        let place = |row: u32| (i64::from(row) + self.moved) as u32;
        match read_rows(&text, range, usize::MAX) {
            Ok((rows, _)) => {
                let rows = rows.into_iter().map(|(r, row)| (place(r), row));
                let rows = rows.collect();
                Opened { text, rows }
            }
            Err(e) => {
                let _ = self.failed.set(e);
                Opened::default()
            }
        }
    }

    /// The rows taken apart, which stay so for the next cells that are asked for.
    fn open(&self) -> Arc<Opened> {
        self.opened.get_or_set(|| self.take_apart())
    }

    /// The same for something that is done once with all of them.
    fn look(&self) -> Arc<Opened> {
        let opened = self.opened.get();
        opened.unwrap_or_else(|| Arc::new(self.take_apart()))
    }

    fn open_mut(&mut self) -> &mut Opened {
        self.open();
        self.edited = true;
        self.read = OnceLock::new();
        self.opened.get_mut().expect("just opened")
    }

    /// Whether the text is not what goes into the file.
    fn is_ahead(&self) -> bool {
        self.edited || self.moved != 0
    }

    fn write(&self) -> String {
        self.look().write()
    }

    /// Puts other rows in place of what is in the block.
    fn replace(&mut self, text: Text) {
        self.text = text;
        (self.edited, self.moved) = (false, 0);
        self.opened.clear();
        self.read = OnceLock::new();
    }

    /// The text as it goes into the file.
    fn with_text<T>(&self, run: impl FnOnce(&str) -> T) -> T {
        if self.is_ahead() {
            run(&self.write())
        } else {
            self.text.with(run)
        }
    }

    fn check(&self) -> Result<(), String> {
        self.failed.get().map_or(Ok(()), |e| Err(e.clone()))
    }

    fn read(&self, tags: &Tags, context: Context) -> Result<&Arc<ReadRows>, String> {
        if self.read.get().is_none() {
            let read = self.with_text(|text| {
                crate::progress::add(text.len())?;
                Ok::<_, String>(read_text(text, tags, context))
            })?;
            let read = read.unwrap_or_else(|| self.read_tree(context));
            self.check()?;
            let _ = self.read.set(Arc::new(read));
        }
        Ok(self.read.get().expect("just set"))
    }

    /// Reads the rows one element at a time, whatever is in them.
    fn read_tree(&self, context: Context) -> ReadRows {
        let mut rows = Collector::new(context);
        let opened = self.look();
        for (&row, data) in &opened.rows {
            rows.add_row(row, data.element.attrs());
            for &col in data.cells.keys() {
                if let Some(e) = opened.cell(row, col) {
                    rows.add_element(col, &e);
                }
            }
        }
        rows.done()
    }

    fn last(&self) -> Option<u32> {
        match self.read.get() {
            Some(read) => read.block().map(|b| b.last()),
            None => self.look().rows.keys().next_back().copied(),
        }
    }

    fn formula_cells(&self) -> Vec<(u32, u32)> {
        if let Some(read) = self.read.get() {
            return read.formula_cells();
        }
        let opened = self.look();
        let mut found = Vec::new();
        for (&row, data) in &opened.rows {
            let cells = data.cells.iter().filter(|c| opened.has_formula(c.1));
            found.extend(cells.map(|(&col, _)| (row, col)));
        }
        found
    }
}

/// A worksheet part. `doc` holds everything but the rows.
#[derive(Debug, Clone)]
pub struct SheetXml {
    pub doc: Document,
    blocks: Vec<Block>,
    /// Keeps the number of blocks low that are taken apart.
    room: Room,
}

impl SheetXml {
    /// Splits a worksheet. Reading stops at `max_cells`, and the flag says whether that happened.
    pub fn parse(text: String, max_cells: usize) -> Result<(Self, bool), String> {
        let range = find_rows(&text)?.unwrap_or(text.len()..text.len());
        let mut frame = String::with_capacity(text.len() - range.len());
        frame.push_str(&text[..range.start]);
        frame.push_str(&text[range.end..]);
        let doc = Document::parse(&frame)?;
        let text = Arc::new(text);
        let mut sheet = Self {
            doc,
            blocks: Vec::new(),
            room: Room::default(),
        };
        let truncated;
        match split(&text, range.clone(), &Tags::new(sheet.prefix()), max_cells)? {
            Some((blocks, cut)) => {
                truncated = cut;
                let blocks = blocks.into_iter();
                sheet.blocks = blocks
                    .map(|(first, range)| Block::new(first, Text::Plain(text.clone(), range)))
                    .collect();
            }
            None => {
                let rows;
                (rows, truncated) = read_rows(&text, range, max_cells)?;
                sheet.add_rows(rows, &text);
            }
        }
        if truncated {
            sheet.cut(max_cells)?;
        }
        Ok((sheet, truncated))
    }

    /// Adds blocks at the end.
    fn add_rows(&mut self, mut rows: BTreeMap<u32, RawRow>, text: &Arc<String>) {
        while let Some((&first, _)) = rows.first_key_value() {
            let end = rows.keys().nth(BLOCK_ROWS).copied();
            let rest = end.map_or_else(BTreeMap::new, |end| rows.split_off(&end));
            let text = text.clone();
            self.blocks
                .push(Block::from_rows(first, Opened { text, rows }));
            rows = rest;
        }
    }

    /// Leaves out the cells past a number of them.
    fn cut(&mut self, max_cells: usize) -> Result<(), String> {
        let mut left = max_cells;
        for block in &mut self.blocks {
            let opened = block.open_mut();
            for row in opened.rows.values_mut() {
                if let Some((&col, _)) = row.cells.iter().nth(left) {
                    row.cells.split_off(&col);
                }
                left -= row.cells.len();
            }
            block.check()?;
        }
        Ok(())
    }

    pub fn prefix(&self) -> &str {
        self.doc.root.prefix()
    }

    /// Reads all rows that were not read since they changed.
    pub fn read(&self, context: Context) -> Result<(), String> {
        let tags = Tags::new(self.prefix());
        let new: Vec<&Block> = self
            .blocks
            .iter()
            .filter(|b| b.read.get().is_none())
            .collect();
        crate::parallel::map(&new, |b| b.read(&tags, context).map(|_| ()))
            .into_iter()
            .collect()
    }

    /// The rows for the model, after [`Self::read`]. The flag says whether formulas are missing.
    pub fn rows(&self, tables: &[Table]) -> (Rows, bool) {
        let read = self.blocks.iter().filter_map(|b| b.read.get().cloned());
        let (blocks, is_cut) = finish(&read.collect::<Vec<_>>(), tables);
        (Rows::from_blocks(blocks), is_cut)
    }

    pub fn cell_count(&self) -> usize {
        let blocks = self.blocks.iter();
        blocks
            .map(|block| match block.read.get() {
                Some(read) => read.block().map_or(0, |b| b.facts().cells),
                None => block.look().rows.values().map(|r| r.cells.len()).sum(),
            })
            .sum()
    }

    fn block_of(&self, row: u32) -> usize {
        self.blocks
            .partition_point(|b| b.first <= row)
            .saturating_sub(1)
    }

    fn blocks_in(&self, range: &RangeInclusive<u32>) -> Range<usize> {
        if self.blocks.is_empty() {
            return 0..0;
        }
        self.block_of(*range.start())..self.block_of(*range.end()) + 1
    }

    /// The block a row belongs to, taken apart.
    fn opened(&self, row: u32) -> Option<Arc<Opened>> {
        let at = self.block_of(row);
        self.make_room(at);
        Some(self.blocks.get(at)?.open())
    }

    /// The attributes of a row.
    pub fn row_element(&self, row: u32) -> Option<Element> {
        Some(self.opened(row)?.rows.get(&row)?.element.clone())
    }

    pub fn row_numbers(&self) -> Vec<u32> {
        let numbers = crate::parallel::map(&self.blocks, |block| match block.read.get() {
            Some(read) => {
                let rows = read.block().into_iter().flat_map(|b| b.rows());
                rows.map(|r| r.0).collect::<Vec<_>>()
            }
            None => block.look().rows.keys().copied().collect(),
        });
        numbers.concat()
    }

    /// Changes the rows in a range.
    pub fn change_rows(
        &mut self,
        range: RangeInclusive<u32>,
        mut change: impl FnMut(u32, &mut RawRow),
    ) {
        let mut next = Some(*range.start());
        while let Some(row) = next.filter(|row| range.contains(row)) {
            // This can divide blocks.
            self.make_room_mut(self.block_of(row));
            let at = self.block_of(row);
            let Some(block) = self.blocks.get_mut(at) else {
                return;
            };
            let rows = block.open_mut().rows.range_mut(range.clone());
            rows.for_each(|(row, data)| change(*row, data));
            next = self.blocks.get(at + 1).map(|b| b.first);
        }
    }

    /// The addresses of the cells in an area.
    pub fn cells_in(&self, area: Area) -> Vec<(u32, u32)> {
        let mut found = Vec::new();
        for block in &self.blocks[self.blocks_in(&(area.top..=area.bottom))] {
            if let Some(read) = block.read.get() {
                let rows = read.block().into_iter().flat_map(|b| b.rows());
                for (row, data) in rows.filter(|r| (area.top..=area.bottom).contains(&r.0)) {
                    let cells = data.cells_in(area.left, area.right);
                    found.extend(cells.iter().map(|c| (row, c.0)));
                }
                continue;
            }
            for (&row, data) in block.look().rows.range(area.top..=area.bottom) {
                let cells = data.cells.range(area.left..=area.right);
                found.extend(cells.map(|c| (row, *c.0)));
            }
        }
        found
    }

    /// The smallest area with all cells.
    pub fn bounds(&self) -> Option<Area> {
        let blocks = self.blocks.iter();
        let areas = blocks.filter_map(|block| {
            if let Some(read) = block.read.get() {
                return read.block()?.facts().stored;
            }
            let opened = block.look();
            let areas = opened.rows.iter().filter_map(|(&row, data)| {
                let (first, last) = (data.cells.first_key_value()?, data.cells.last_key_value()?);
                Some(Area::new((row, *first.0), (row, *last.0)))
            });
            areas.reduce(Area::union)
        });
        areas.reduce(Area::union)
    }

    /// A cell as an element with its current address.
    pub fn cell(&self, row: u32, col: u32) -> Option<Element> {
        self.opened(row)?.cell(row, col)
    }

    /// The addresses of all cells that have a formula.
    pub fn formula_cells(&self) -> Vec<(u32, u32)> {
        self.formulas_in(|_| true)
    }

    /// Those whose formula may have settings: shared formulas, arrays, and what-if tables.
    pub fn marked_formula_cells(&self) -> Vec<(u32, u32)> {
        self.formulas_in(|read| read.has_marked_formulas)
    }

    fn formulas_in(&self, wanted: impl Fn(&ReadRows) -> bool) -> Vec<(u32, u32)> {
        let blocks = self.blocks.iter();
        let blocks = blocks.filter(|block| block.read.get().is_none_or(|read| wanted(read)));
        blocks.flat_map(Block::formula_cells).collect()
    }

    pub fn row_mut(&mut self, row: u32) -> &mut RawRow {
        if self.blocks.is_empty() {
            self.blocks.push(Block::from_rows(row, Opened::default()));
        }
        self.make_room_mut(self.block_of(row));
        let prefix = self.doc.root.prefix();
        let at = self.block_of(row);
        let block = &mut self.blocks[at];
        block.first = block.first.min(row);
        let rows = &mut block.open_mut().rows;
        rows.entry(row).or_insert_with(|| RawRow::new(prefix))
    }

    pub fn set_cell(&mut self, row: u32, col: u32, mut element: Element) {
        element.set_attr("r", &cell_name(row, col));
        let cell = RawCell {
            source: Source::Written(element.to_xml().into()),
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
        self.make_room_mut(self.block_of(row));
        let at = self.block_of(row);
        if let Some(block) = self.blocks.get_mut(at)
            && let Some(data) = block.open_mut().rows.get_mut(&row)
        {
            data.cells.remove(&col);
        }
    }

    /// Changes the text of formulas, as the file has it, and returns the cells that are different.
    pub fn change_formulas(
        &mut self,
        change: impl Fn(&str) -> Option<String> + Sync,
    ) -> Vec<(u32, u32)> {
        let change = |old: &str| {
            let new = (!old.trim().is_empty()).then(|| change(old)).flatten();
            new.filter(|new| new != old)
        };
        let changed = crate::parallel::map_mut(&mut self.blocks, |block| {
            let cells = block.formula_cells();
            if cells.is_empty() {
                return cells;
            }
            let mut opened = block.look();
            let mut new = Vec::new();
            for (row, col) in cells {
                let cell = opened.rows.get(&row).and_then(|r| r.cells.get(&col));
                let cell = cell.and_then(|c| opened.with_formula((row, col), c, change));
                new.extend(cell.map(|cell| (row, col, cell)));
            }
            if new.is_empty() {
                return Vec::new();
            }
            let mut places = Vec::with_capacity(new.len());
            let rows = &mut Arc::make_mut(&mut opened).rows;
            for (row, col, cell) in new {
                let data = rows.get_mut(&row).expect("the cell was read from it");
                data.cells.insert(col, cell);
                places.push((row, col));
            }
            block.replace(Text::draft(&opened.write()));
            places
        });
        changed.into_iter().flatten().collect()
    }

    /// What comes before and after the rows.
    fn frame(&self) -> (String, String) {
        let mut frame = self.doc.to_xml();
        let name = format!("{}sheetData", self.prefix());
        let Some(start) = frame.find(&format!("<{name}")) else {
            return (frame, String::new());
        };
        let tag_end = frame[start..]
            .find('>')
            .map_or(frame.len(), |i| start + i + 1);
        if frame[start..tag_end].ends_with("/>") {
            frame.replace_range(tag_end - 2..tag_end, &format!("></{name}>"));
            let rest = frame.split_off(tag_end - 1);
            return (frame, rest);
        }
        let rest = frame.split_off(tag_end);
        (frame, rest)
    }

    /// Writes the part.
    #[cfg(test)]
    pub fn to_xml(&self) -> String {
        let (mut out, rest) = self.frame();
        for block in &self.blocks {
            block.with_text(|text| out.push_str(text));
        }
        out + &rest
    }

    /// Splits blocks that many rows were added to.
    fn split_large(&mut self) {
        let is_large = |b: &Block| b.edited && b.look().rows.len() > LARGE_BLOCK_ROWS;
        if !self.blocks.iter().any(is_large) {
            return;
        }
        for mut block in std::mem::take(&mut self.blocks) {
            match block.opened.take().filter(|_| block.edited) {
                Some(opened) => self.add_rows(opened.rows, &opened.text),
                None => self.blocks.push(block),
            }
        }
    }

    /// Writes and compresses the part. Blocks that did not change since the last time are used
    /// again.
    pub fn pack(&mut self, context: Context) -> Result<Packed, String> {
        let blocks = self.compress(context)?;
        let (head, tail) = self.frame();
        Ok(Packed::join(&head, blocks.iter().map(|p| &**p), &tail))
    }

    /// Compresses all blocks. Rows that changed are read once more, and what was taken apart is
    /// dropped.
    pub fn compress(&mut self, context: Context) -> Result<Vec<Arc<Packed>>, String> {
        self.split_large();
        let tags = Tags::new(self.prefix());
        let packed = crate::parallel::map_mut(&mut self.blocks, |block| {
            if block.is_ahead() || matches!(block.text, Text::Draft(_)) {
                let text = block.with_text(str::to_owned);
                block.check()?;
                let read = std::mem::take(&mut block.read);
                block.replace(Text::of(text));
                block.read = read;
                block.read(&tags, context)?;
            }
            block.opened.clear();
            block.pack()
        });
        packed.into_iter().collect()
    }

    /// Moves whole rows. Rows for which `place` returns none are dropped. It has to keep the order,
    /// and drop only rows that follow each other.
    pub fn move_rows(&mut self, place: impl Fn(u32) -> Option<u32>) {
        let ends: Vec<Option<u32>> = (0..self.blocks.len())
            .map(|i| match self.blocks.get(i + 1) {
                Some(next) => Some(next.first - 1),
                None => self.blocks[i].last(),
            })
            .collect();
        for (block, end) in self.blocks.iter_mut().zip(ends) {
            let Some(end) = end else { continue };
            let by = |row: u32| Some(i64::from(place(row)?) - i64::from(row));
            let (first, last) = (by(block.first), by(end));
            if first == last {
                match first {
                    Some(0) => {}
                    Some(by) => {
                        block.first = (i64::from(block.first) + by) as u32;
                        if let Some(read) = block.read.take() {
                            block.read = OnceLock::from(Arc::new(read.moved(by)));
                        }
                        match block.opened.take().filter(|_| block.edited) {
                            Some(mut opened) => {
                                let rows = opened.rows.into_iter();
                                let rows = rows.map(|(r, d)| ((i64::from(r) + by) as u32, d));
                                opened.rows = rows.collect();
                                block.opened.set(opened);
                            }
                            None => block.moved += by,
                        }
                    }
                    None => *block = Block::from_rows(block.first, Opened::default()),
                }
                continue;
            }
            let opened = block.open_mut();
            let rows = std::mem::take(&mut opened.rows).into_iter();
            opened.rows = rows
                .filter_map(|(row, data)| Some((place(row)?, data)))
                .collect();
            if let Some((&first, _)) = opened.rows.first_key_value() {
                block.first = first;
            }
        }
        self.blocks
            .retain(|b| !b.edited || !b.look().rows.is_empty());
    }

    /// Moves whole columns. Columns for which `place` returns none are dropped.
    pub fn move_columns(&mut self, place: impl Fn(u32) -> Option<u32> + Sync) {
        crate::parallel::map_mut(&mut self.blocks, |block| {
            for data in block.open_mut().rows.values_mut() {
                let cells = std::mem::take(&mut data.cells);
                data.cells = cells
                    .into_iter()
                    .filter_map(|(col, cell)| Some((place(col)?, cell)))
                    .collect();
                data.element.remove_attr("spans");
            }
            if block.failed.get().is_none() {
                block.replace(Text::draft(&block.write()));
            }
        });
    }
}

/// The first row and the text of each block, and whether there are more cells than wanted.
type Split = (Vec<(u32, Range<usize>)>, bool);

/// Cuts the rows into blocks. None when they are not simply one after the other with their numbers.
fn split(
    text: &str,
    range: Range<usize>,
    tags: &Tags,
    max_cells: usize,
) -> Result<Option<Split>, String> {
    let bytes = text[range.clone()].as_bytes();
    if memmem::find(bytes, b"<!").is_some() || memmem::find(bytes, b"<?").is_some() {
        return Ok(None);
    }
    let open = format!("<{}", tags.row);
    let row = memmem::Finder::new(&open);
    let find = |from: usize| {
        let mut at = range.start + from.min(bytes.len());
        loop {
            at += row.find(&text.as_bytes()[at..range.end])?;
            let mut scan = Scan::new(&text[..range.end]);
            scan.at = at;
            if scan.open(&tags.row) {
                return Some(at);
            }
            at += open.len();
        }
    };
    let mut starts = Vec::new();
    let mut next = find(0);
    if let Some(first) = next
        && !text[range.start..first].trim().is_empty()
    {
        return Ok(None);
    }
    while let Some(start) = next {
        starts.push(start);
        next = find(start - range.start + BLOCK_BYTES);
    }
    let ends = starts.iter().skip(1).copied().chain([range.end]);
    let pieces: Vec<Range<usize>> = starts.iter().zip(ends).map(|(s, e)| *s..e).collect();
    let mut blocks = Vec::with_capacity(pieces.len());
    let mut last = None;
    let mut cells = 0;
    for some in pieces.chunks(BLOCKS_AT_ONCE) {
        let counts = crate::parallel::map(some, |piece| count(&text[piece.clone()], tags));
        for (piece, count) in some.iter().zip(counts) {
            let Some(count) = count.filter(|c| last.is_none_or(|l| l < c.first)) else {
                return Ok(None);
            };
            last = Some(count.last);
            blocks.push((count.first, piece.clone()));
            cells += count.cells;
            if cells > max_cells {
                return Ok(Some((blocks, true)));
            }
        }
    }
    Ok(Some((blocks, false)))
}

struct Count {
    first: u32,
    last: u32,
    cells: usize,
}

/// Counts the rows and cells of a block. None when a row has no number or they are out of order.
fn count(text: &str, tags: &Tags) -> Option<Count> {
    let mut found: Option<Count> = None;
    let mut scan = Scan::new(text);
    for at in memchr_iter(b'<', text.as_bytes()) {
        scan.at = at;
        if scan.open(&tags.cell) {
            found.as_mut()?.cells += 1;
        } else if scan.open(&tags.row) {
            let mut row = None;
            scan.attributes(|name, value| {
                if name == "r" {
                    row = parse_row(value.trim());
                }
            })?;
            let row = row.filter(|r| *r < MAX_ROWS)?;
            match &mut found {
                Some(count) if row > count.last => count.last = row,
                Some(_) => return None,
                None => {
                    found = Some(Count {
                        first: row,
                        last: row,
                        cells: 0,
                    });
                }
            }
        }
    }
    found
}

/// Takes rows apart. Reading stops at `max_cells`, and the flag says whether that happened.
fn read_rows(
    text: &str,
    range: Range<usize>,
    max_cells: usize,
) -> Result<(BTreeMap<u32, RawRow>, bool), String> {
    let base = range.start;
    let text = &text[range];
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
            cell.source = Source::Written(element.to_xml().into());
        }
        data.cells.insert(col, cell);
    }
    keep(current.take());
    Ok((rows, truncated))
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
                    let end = memmem::find(&text.as_bytes()[start..], close.as_bytes());
                    let end = end.map(|i| start + i);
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
    use crate::sheets::read_cells::SharedText;
    use crate::sheets::styles::StyleSheet;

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
        let cells = sheet.cells_in(Area::new((0, 0), (MAX_ROWS - 1, MAX_COLS - 1)));
        assert_eq!(cells, [(0, 0), (0, 3), (0, 4), (9, 0)]);
        assert!(sheet.to_xml().contains(r#"<c r="E1"/>"#));
        let (_, truncated) = SheetXml::parse(xml.into(), 2).unwrap();
        assert!(truncated);
    }

    /// A sheet of several blocks with a number, a text, and a formula in each row.
    fn long_sheet(rows: u32) -> SheetXml {
        let row = |r: u32| {
            let height = if r.is_multiple_of(7) {
                r#" ht="30""#
            } else {
                ""
            };
            format!(
                r#"<row r="{r}"{height}><c r="A{r}"><v>{}</v></c><c r="B{r}" t="str"><v>t{r}</v></c><c r="D{r}"><f>A{r}*2</f><v>0</v></c></row>"#,
                r * 3
            )
        };
        let rows: String = (1..=rows).map(row).collect();
        SheetXml::parse(sheet_with(&rows), usize::MAX).unwrap().0
    }

    fn texts(sheet: &SheetXml) -> BTreeMap<(u32, u32), String> {
        let all = Area::new((0, 0), (MAX_ROWS - 1, MAX_COLS - 1));
        let cells = sheet.cells_in(all).into_iter();
        cells
            .map(|(r, c)| ((r, c), sheet.cell(r, c).unwrap().to_xml()))
            .collect()
    }

    #[test]
    fn changes_all_over_a_long_sheet_are_kept_when_its_blocks_go_back_to_text() {
        let mut sheet = long_sheet(12_000);
        assert!(sheet.blocks.len() > 4);
        let mut known = texts(&sheet);
        let mut seed = 3u32;
        for i in 0..4000 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let (row, col) = ((seed >> 8) % 13_000, i % 6);
            if i % 5 == 0 {
                sheet.remove_cell(row, col);
                known.remove(&(row, col));
                continue;
            }
            let mut cell = sheet.cell_or_new(row, col);
            let old = known.get(&(row, col));
            assert_eq!(old.cloned(), sheet.cell(row, col).map(|c| c.to_xml()));
            cell.set_attr("s", &i.to_string());
            cell.set_attr("r", &cell_name(row, col));
            known.insert((row, col), cell.to_xml());
            sheet.set_cell(row, col, cell);
        }
        assert!(texts(&sheet) == known);
        let (again, _) = SheetXml::parse(sheet.to_xml(), usize::MAX).unwrap();
        assert!(texts(&again) == known);
        assert_eq!(sheet.row_element(6).unwrap().attr("ht").unwrap(), "30");
    }

    #[test]
    fn sorting_moves_the_cells_of_an_area_and_leaves_the_rest() {
        for (left, right) in [(0, 5), (0, 1), (3, 3)] {
            let mut sheet = long_sheet(9_000);
            let old = texts(&sheet);
            // Every row goes far away, but for the first and the last ones.
            let (top, bottom) = (10, 8_900);
            let count = bottom - top + 1;
            let rows: Vec<u32> = (0..count).map(|i| top + i * 1_009 % count).collect();
            let order = Order::new(top, &rows);
            let area = Area::new((top, left), (bottom, right));
            let shift = |f: &str, by: i64| format!("{f}+{by}");
            sheet.reorder(area, &order, shift).unwrap();
            let new = texts(&sheet);
            assert_eq!(new.len(), old.len());
            for ((row, col), text) in &old {
                let to = match (left..=right).contains(col) {
                    true => order.place(*row),
                    false => *row,
                };
                let at = |row| format!("r=\"{}\"", cell_name(row, *col));
                let mut moved = text.replace(&at(*row), &at(to));
                if to != *row {
                    let by = i64::from(to) - i64::from(*row);
                    moved = moved.replace("*2<", &format!("*2+{by}<"));
                }
                assert_eq!(new[&(to, *col)], moved);
            }
            assert_eq!(sheet.row_element(13).unwrap().attr("ht").unwrap(), "30");
        }
    }

    #[test]
    fn formulas_change_in_the_text_as_they_do_in_the_tree() {
        for (cell, new) in [
            (r#"<c r="A1"><f>B1&amp;"&lt;"</f><v>1</v></c>"#, true),
            (r#"<c r="A1" s="2"><f t="array" ref="A1">B1</f></c>"#, true),
            (r#"<c r='A1'><f>B1</f></c>"#, true),
            (r#"<c r="A1"><f>B1</f ><v>2</v></c>"#, true),
            (r#"<c r="A1"><f><![CDATA[B1<2]]></f></c>"#, true),
            (r#"<c r="A1"><!-- <f>B1</f> --><f>B1</f></c>"#, true),
            (r#"<c r="A1"><f t="shared" si="1"/><v>2</v></c>"#, false),
            (r#"<c r="A1"><f></f><v>2</v></c>"#, false),
        ] {
            let row = format!(r#"<row r="1">{cell}</row>"#);
            let (mut sheet, _) = SheetXml::parse(sheet_with(&row), 9).unwrap();
            let mut tree = sheet.cell(0, 0).unwrap();
            let change = |f: &str| f.contains("B1").then(|| f.replace("B1", "C9&\">\""));
            let changed = sheet.change_formulas(change);
            assert_eq!(changed.len(), usize::from(new), "{cell}");
            if let Some(f) = tree.child_mut("f").filter(|_| new) {
                f.set_text(&change(&f.text()).unwrap());
            }
            assert_eq!(sheet.cell(0, 0).unwrap(), tree, "{cell}");
        }
    }

    const ROWS: &str = r#"<row r="1" ht="20" customHeight="1"><c r="A1" s="1"><v>1</v></c><c r="B1" t="s"><v>0</v></c><c r="C1" t="b"><v>1</v></c><c r="D1" t="e"><v>#N/A</v></c></row>
<row r="2" s="3" customFormat="1"><c r="A2"><f t="shared" ref="A2:A4" si="0">B2*2</f><v>4</v></c><c r="C2" t="str"><f>"a"&amp;B1</f><v>a_x000D_b &lt;</v></c><c r="D2" t="inlineStr"><is><r><rPr><b/></rPr><t>bold</t></r><t> not</t></is></c></row>
<row r="3" hidden="true"/><row r="4"><c r="A4"><f t="shared" si="0"/><v>8</v></c><c r="B4" cm="1"><f t="array" ref="B4:B5">C1:C2</f><v></v></c><c r="E4" t="d"><v>2026-01-31</v></c><c r="F4"><f>_xlfn.CONCAT(T[[#This Row],[x]])</f><v>1e3</v></c></row>"#;

    fn sheet_with(rows: &str) -> String {
        format!("<worksheet><sheetData>{rows}</sheetData></worksheet>")
    }

    fn with_context<T>(run: impl FnOnce(Context) -> T) -> T {
        let strings = [SharedText {
            text: "first".into(),
            runs: Vec::new(),
        }];
        run(Context {
            strings: &strings,
            styles: &StyleSheet::blank(Default::default()),
            date1904: false,
        })
    }

    #[test]
    fn plain_and_unusual_text_give_the_same_cells() {
        with_context(|context| {
            let tags = Tags::new("");
            assert!(read_text(ROWS, &tags, context).is_some());
            let bytes = ROWS.as_bytes();
            let mut seed = 5u64;
            let mut next = |below: usize| {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(11);
                (seed >> 33) as usize % below
            };
            let mut compared = 0;
            for round in 0..20_000 {
                let mut changed = bytes.to_vec();
                for _ in 0..round % 4 {
                    let at = next(changed.len());
                    match next(3) {
                        0 => changed[at] = b"<>/=\"' &;c1rvf"[next(14)],
                        1 => drop(changed.remove(at)),
                        _ => {
                            let end = (at + next(40)).min(changed.len());
                            let piece = changed[at..end].to_vec();
                            let to = next(changed.len());
                            changed.splice(to..to, piece);
                        }
                    }
                }
                let Ok(text) = String::from_utf8(changed) else {
                    continue;
                };
                let fast = read_text(&text, &tags, context);
                let len = text.len();
                let block = Block::new(0, Text::Plain(Arc::new(text), 0..len));
                let slow = block.read_tree(context);
                // The tree refuses a few things that make no difference here, such as an
                // attribute that is there twice.
                let opened = block.open();
                let mut cells = opened
                    .rows
                    .iter()
                    .flat_map(|(r, d)| d.cells.keys().map(move |c| (*r, *c)));
                if let Some(fast) = fast
                    && block.check().is_ok()
                    && cells.all(|(row, col)| opened.cell(row, col).is_some())
                {
                    compared += 1;
                    let (fast, slow) = (Arc::new(fast), Arc::new(slow));
                    let rows = |read| Rows::from_blocks(finish(&[read], &[]).0);
                    let text = block.with_text(str::to_owned);
                    assert_eq!(rows(fast), rows(slow), "{text}");
                }
            }
            assert!(compared > 5_000, "{compared}");
        });
    }

    #[test]
    fn broken_sheets_never_panic_and_stay_as_they_are() {
        with_context(|context| {
            let whole = sheet_with(ROWS);
            for cut in 0..whole.len() {
                for text in [&whole[..cut], &whole[cut..]] {
                    if let Ok((mut sheet, _)) = SheetXml::parse(text.into(), 100)
                        && sheet.read(context).is_ok()
                    {
                        let packed = sheet.pack(context).unwrap();
                        assert_eq!(packed.unpack(), sheet.to_xml().as_bytes());
                    }
                }
            }
        });
    }

    #[test]
    fn a_change_leaves_all_other_blocks_alone() {
        with_context(|context| {
            let row = |r: u32| {
                format!(
                    "<row r=\"{r}\"><c r=\"A{r}\"><v>{r}</v></c><c r=\"B{r}\"><f>A{r}</f><v>{r}</v></c></row>"
                )
            };
            let rows: String = (1..=20_000).map(row).collect();
            let (mut sheet, _) = SheetXml::parse(sheet_with(&rows), usize::MAX).unwrap();
            assert!(sheet.blocks.len() > 4);
            sheet.read(context).unwrap();
            let old = sheet.compress(context).unwrap();
            let value = Element::new("c").with_child(Element::new("v").with_text("7"));
            sheet.set_cell(9_000, 0, value);
            let new = sheet.compress(context).unwrap();
            let same = old.iter().zip(&new).filter(|(a, b)| Arc::ptr_eq(a, b));
            assert_eq!(same.count(), old.len() - 1);
            let wanted = rows.replace("<c r=\"A9001\"><v>9001</v>", "<c r=\"A9001\"><v>7</v>");
            assert_eq!(sheet.to_xml(), sheet_with(&wanted));

            // Rows below a new one move without being taken apart.
            sheet.move_rows(|r| Some(if r < 10 { r } else { r + 5 }));
            assert_eq!(sheet.blocks.iter().filter(|b| b.edited).count(), 1);
            let (model, _) = sheet.rows(&[]);
            assert_eq!(model.last().unwrap().0, 20_004);
            sheet.compress(context).unwrap();
            assert!(sheet.to_xml().ends_with(
                "<row r=\"20005\"><c r=\"A20005\"><v>20000</v></c><c r=\"B20005\"><f>A20000</f><v>20000</v></c></row></sheetData></worksheet>"
            ));
        });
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
