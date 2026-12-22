//! Turns the rows of a worksheet part into cells of the model.
//!
//! Nearly all cells look the same, and a sheet can have millions, so those are read straight from
//! the text. A cell with anything unusual goes through the XML tree instead.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use memchr::{memchr, memmem};

use super::formula::rewrite::{copy_shift, from_file, inside_table};
use super::model::{
    Area, Cell, ErrorKind, MAX_COLS, MAX_ROWS, RichRun, Row, Table, Value, parse_col, parse_row,
};
use super::rows::Block;
use super::styles::StyleSheet;
use super::xml::{Document, Element};
use crate::zip_guard::unescape_xml_str;

/// Shared formulas are short in the file and long once each cell has its own.
const MAX_SHARED_FORMULA_BYTES: usize = 256 << 20;

#[derive(Debug, Clone, Default)]
pub struct SharedText {
    pub text: Arc<str>,
    pub runs: Vec<RichRun>,
}

/// What cells refer to.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub strings: &'a [SharedText],
    pub styles: &'a StyleSheet,
    pub date1904: bool,
}

/// Turns `_x000D_` and its like back into the characters XML cannot hold.
pub fn unescape_text(text: String) -> String {
    if !text.contains("_x") {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find("_x") {
        out.push_str(&rest[..at]);
        let code = rest.get(at + 2..at + 7).filter(|c| c.ends_with('_'));
        let c = code
            .and_then(|c| u32::from_str_radix(&c[..4], 16).ok())
            .and_then(char::from_u32);
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[at + 7..];
            }
            None => {
                out.push_str("_x");
                rest = &rest[at + 2..];
            }
        }
    }
    out + rest
}

/// The text of a string item, and its runs when parts of it look different.
pub fn read_text_item(e: &Element, styles: &StyleSheet) -> SharedText {
    let mut runs = Vec::new();
    let mut plain = String::new();
    for child in e.elements() {
        match child.local() {
            "t" => plain.push_str(&child.text()),
            "r" => {
                let text = unescape_text(child.child("t").map(Element::text).unwrap_or_default());
                plain.push_str(&text);
                runs.push(RichRun {
                    text,
                    font: child.child("rPr").map(|f| styles.read_font(f)),
                });
            }
            _ => {}
        }
    }
    if runs.is_empty() {
        plain = unescape_text(plain);
    }
    if runs.iter().all(|r: &RichRun| r.font.is_none()) {
        runs.clear();
    }
    SharedText {
        text: plain.into(),
        runs,
    }
}

/// Where each shared formula was written, and its text.
type Masters = HashMap<String, (u32, u32, String)>;

/// What the formulas of a block depend on besides their own text.
#[derive(Debug, Default, PartialEq)]
pub struct Surroundings {
    masters: Masters,
    tables: Vec<(Area, String)>,
}

/// The rows of one block of a sheet.
#[derive(Debug, Default)]
pub struct ReadRows {
    block: Option<Arc<Block>>,
    masters: Vec<(String, (u32, u32, String))>,
    /// Cells that name a shared formula by its id.
    followers: Vec<(u32, u32, String)>,
    /// Whether a formula leaves out the name of its table.
    has_short_names: bool,
    /// Whether a formula has settings of its own, such as those of an array.
    pub has_marked_formulas: bool,
    /// The rows with their formulas complete, and what those depended on.
    finished: Mutex<Option<(Arc<Surroundings>, Arc<Block>)>>,
}

impl ReadRows {
    pub fn block(&self) -> Option<&Arc<Block>> {
        self.block.as_ref()
    }

    /// Gives away its hold on the rows, when they are the same in the model and nothing else needs
    /// them. [`Self::take_back`] has to follow.
    pub fn lend(&mut self) -> Option<Arc<Block>> {
        let is_whole = self.followers.is_empty() && !self.has_short_names;
        self.block.take_if(|_| is_whole)
    }

    pub fn take_back(&mut self, block: Arc<Block>) {
        self.block = Some(block);
    }

    /// The cells that have a formula.
    pub fn formula_cells(&self) -> Vec<(u32, u32)> {
        let rows = self.block.iter().flat_map(|b| b.rows());
        let written = rows.flat_map(|(row, data)| {
            let cells = data.cells.iter().filter(|c| c.1.formula.is_some());
            cells.map(move |c| (row, c.0))
        });
        let mut cells: Vec<_> = written
            .chain(self.followers.iter().map(|f| (f.0, f.1)))
            .collect();
        cells.sort_unstable();
        cells
    }

    /// The rows after they moved up or down. Their formulas stay as they are.
    pub fn moved(&self, by: i64) -> Self {
        let place = |row: u32| (i64::from(row) + by) as u32;
        let masters = self.masters.iter();
        let followers = self.followers.iter();
        Self {
            block: self.block.as_ref().map(|b| Arc::new(b.moved(by))),
            masters: masters
                .map(|(id, (r, c, text))| (id.clone(), (place(*r), *c, text.clone())))
                .collect(),
            followers: followers
                .map(|(r, c, id)| (place(*r), *c, id.clone()))
                .collect(),
            has_short_names: self.has_short_names,
            has_marked_formulas: self.has_marked_formulas,
            finished: Mutex::default(),
        }
    }

    /// Completes the formulas that depend on other cells and on tables. `bytes` counts the text of
    /// shared formulas on the sheet, and past the limit cells keep only their value.
    fn finish(&self, around: &Arc<Surroundings>, bytes: &AtomicUsize) -> Option<Arc<Block>> {
        let block = self.block.as_ref()?;
        if self.followers.is_empty() && !self.has_short_names {
            return Some(block.clone());
        }
        let mut finished = self
            .finished
            .lock()
            .expect("nothing panics while it is held");
        if let Some((with, block)) = &*finished
            && (Arc::ptr_eq(with, around) || with == around)
        {
            return Some(block.clone());
        }
        let mut new = Block::clone(block);
        let rows = new.rows_mut();
        for (row, col, id) in &self.followers {
            let Some((top, left, text)) = around.masters.get(id) else {
                continue;
            };
            if bytes.fetch_add(text.len(), Ordering::Relaxed) > MAX_SHARED_FORMULA_BYTES {
                break;
            }
            let shift = |a: u32, b: u32| i64::from(a) - i64::from(b);
            let formula = copy_shift(text, shift(*row, *top), shift(*col, *left));
            if let Ok(at) = rows.binary_search_by_key(row, |r| r.0) {
                rows[at].1.cell_mut(*col).formula = Some(formula.into());
            }
        }
        for (area, name) in &around.tables {
            for (row, data) in rows.iter_mut() {
                if !(area.top..=area.bottom).contains(row) {
                    continue;
                }
                for (col, cell) in &mut data.cells {
                    if (area.left..=area.right).contains(col)
                        && let Some(formula) = cell.formula.as_mut().filter(|f| f.contains("[@"))
                    {
                        *formula = inside_table(formula, name).into();
                    }
                }
            }
        }
        let new = Arc::new(new);
        *finished = Some((around.clone(), new.clone()));
        Some(new)
    }
}

/// Completes the blocks of a sheet. Formulas inside a table leave out its name when they mean
/// their own row, as in `[@Price]`. The flag says whether some formulas were left out.
pub fn finish(blocks: &[Arc<ReadRows>], tables: &[Table]) -> (Vec<Arc<Block>>, bool) {
    let mut around = Surroundings::default();
    if blocks.iter().any(|b| !b.followers.is_empty()) {
        for block in blocks {
            around.masters.extend(block.masters.iter().cloned());
        }
    }
    around.tables = tables.iter().map(|t| (t.area, t.name.clone())).collect();
    let around = Arc::new(around);
    let bytes = AtomicUsize::new(0);
    let finished = if blocks
        .iter()
        .all(|b| b.followers.is_empty() && !b.has_short_names)
    {
        blocks.iter().filter_map(|b| b.block.clone()).collect()
    } else {
        let blocks = crate::parallel::map(blocks, |b| b.finish(&around, &bytes));
        blocks.into_iter().flatten().collect()
    };
    (finished, bytes.into_inner() > MAX_SHARED_FORMULA_BYTES)
}

/// Collects rows with what their formulas need from elsewhere.
pub struct Collector<'a> {
    context: Context<'a>,
    rows: Vec<(u32, Row)>,
    found: ReadRows,
}

/// The attributes of a row that matter.
pub fn set_row_attribute(
    row: &mut Row,
    custom_style: &mut (bool, Option<u32>),
    name: &str,
    value: &str,
) {
    let value = value.trim();
    let flag = || matches!(value, "1" | "true" | "on");
    match name {
        "ht" => {
            let points = value.parse::<f64>().ok().filter(|v| v.is_finite());
            row.height = points.map(|v| v.clamp(0.0, 409.5) as f32);
        }
        "customHeight" => row.custom_height = flag(),
        "hidden" => row.hidden = flag(),
        "outlineLevel" => row.level = value.parse::<u8>().map_or(0, |v| v.min(7)),
        "collapsed" => row.collapsed = flag(),
        "customFormat" => custom_style.0 = flag(),
        "s" => custom_style.1 = value.parse::<usize>().ok().map(|s| s as u32),
        _ => {}
    }
}

impl<'a> Collector<'a> {
    pub fn new(context: Context<'a>) -> Self {
        Self {
            context,
            rows: Vec::new(),
            found: ReadRows::default(),
        }
    }

    pub fn done(self) -> ReadRows {
        ReadRows {
            block: Block::new(self.rows).map(Arc::new),
            ..self.found
        }
    }

    pub fn add_row<'n>(&mut self, index: u32, attributes: impl Iterator<Item = (&'n str, String)>) {
        let mut row = Row::default();
        let mut style = (false, None);
        for (name, value) in attributes {
            set_row_attribute(&mut row, &mut style, name, &value);
        }
        row.style = style.1.filter(|_| style.0);
        self.rows.push((index, row));
    }

    /// Adds a cell to the last row.
    pub fn add_element(&mut self, col: u32, e: &Element) {
        let mut cell = Cell {
            style: e.index("s").unwrap_or(0) as u32,
            ..Cell::default()
        };
        let kind = e.attr("t");
        if kind.as_deref() == Some("inlineStr") {
            if let Some(text) = e.child("is") {
                show(&read_text_item(text, self.context.styles), &mut cell);
            }
        } else {
            let raw = e.child("v").map(Element::text);
            let has_formula = e.child("f").is_some();
            self.set_value(kind.as_deref(), raw.as_deref(), has_formula, &mut cell);
        }
        if let Some(f) = e.child("f") {
            self.found.has_marked_formulas |= f.attrs().next().is_some();
            self.read_formula(f, e, col, &mut cell);
        }
        self.push(col, cell);
    }

    fn push(&mut self, col: u32, cell: Cell) {
        if let Some((_, row)) = self.rows.last_mut() {
            row.cells.push((col, cell));
        }
    }

    fn set_value(&self, kind: Option<&str>, raw: Option<&str>, has_formula: bool, cell: &mut Cell) {
        let trimmed = raw.map(str::trim);
        cell.value = match (kind, trimmed) {
            (Some("str"), None) if has_formula => Value::text(""),
            (_, None) => return,
            (Some("s"), Some(index)) => {
                let item = index.parse::<usize>().ok();
                if let Some(item) = item.and_then(|i| self.context.strings.get(i)) {
                    show(item, cell);
                }
                return;
            }
            (Some("str"), _) => Value::text(unescape_text(raw.unwrap_or_default().to_owned())),
            (Some("b"), Some(value)) => Value::Bool(matches!(value, "1" | "true")),
            (Some("e"), Some(value)) => match ErrorKind::parse(value) {
                Some(error) => Value::Error(error),
                None => Value::text(raw.unwrap_or_default()),
            },
            (Some("d"), Some(value)) => {
                let text = value.trim_end_matches('Z');
                match super::input::parse_date_time(text, self.context.date1904) {
                    Some((serial, _)) => Value::Number(serial),
                    None => Value::text(raw.unwrap_or_default()),
                }
            }
            (_, Some(value)) => match value.parse::<f64>() {
                Ok(number) if number.is_finite() => Value::Number(number),
                _ if value.is_empty() => Value::Empty,
                _ => Value::text(value),
            },
        };
    }

    fn row(&self) -> u32 {
        self.rows.last().map_or(0, |r| r.0)
    }

    fn follow(&mut self, col: u32, id: String) {
        self.found.followers.push((self.row(), col, id));
    }

    fn set_formula(&mut self, text: String, cell: &mut Cell) {
        if !text.is_empty() {
            self.found.has_short_names |= text.contains("[@");
            cell.formula = Some(text.into());
        }
    }

    fn read_formula(&mut self, f: &Element, e: &Element, col: u32, cell: &mut Cell) {
        let row = self.row();
        let text = formula_text(&f.text());
        let area = f.attr("ref").and_then(|r| Area::parse(&r));
        match f.attr("t").as_deref() {
            Some("shared") => {
                let id = f.attr("si").unwrap_or_default();
                if text.is_empty() {
                    self.follow(col, id);
                    return;
                }
                self.found.masters.push((id, (row, col, text.clone())));
            }
            Some("array") => {
                let extra = cell.extra_mut();
                extra.array = Some(
                    area.filter(|a| a.contains(row, col))
                        .unwrap_or(Area::cell(row, col)),
                );
                extra.spills = e.attr("cm").is_some();
            }
            Some("dataTable") => {
                let input = |name: &str| f.attr(name).unwrap_or_default();
                let (first, second) = (input("r1"), input("r2"));
                let formula = if f.flag("dt2D", false) {
                    format!("TABLE({first},{second})")
                } else if f.flag("dtr", false) {
                    format!("TABLE({first},)")
                } else {
                    format!("TABLE(,{first})")
                };
                cell.formula = Some(formula.into());
                return;
            }
            _ => {}
        }
        self.set_formula(text, cell);
    }
}

fn show(item: &SharedText, cell: &mut Cell) {
    if !item.runs.is_empty() {
        cell.extra_mut().rich = item.runs.clone();
    }
    cell.value = Value::Text(item.text.clone());
}

fn formula_text(text: &str) -> String {
    from_file(text.trim().trim_start_matches('='))
}

/// Walks over text that has only plain tags: no comments, no CDATA.
pub struct Scan<'t> {
    text: &'t str,
    pub at: usize,
}

impl<'t> Scan<'t> {
    pub fn new(text: &'t str) -> Self {
        Self { text, at: 0 }
    }

    fn rest(&self) -> &'t [u8] {
        &self.text.as_bytes()[self.at..]
    }

    pub fn skip_space(&mut self) {
        let rest = self.rest();
        let end = rest.iter().position(|b| !b.is_ascii_whitespace());
        self.at += end.unwrap_or(rest.len());
    }

    /// Steps over an opening tag with this name, up to its attributes.
    pub fn open(&mut self, name: &str) -> bool {
        let is_it = self
            .rest()
            .strip_prefix(b"<")
            .and_then(|r| r.strip_prefix(name.as_bytes()))
            .and_then(<[u8]>::first)
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'));
        if is_it {
            self.at += name.len() + 1;
        }
        is_it
    }

    pub fn close(&mut self, name: &str) -> Option<()> {
        let rest = self
            .rest()
            .strip_prefix(b"</")?
            .strip_prefix(name.as_bytes())?;
        self.at = self.text.len() - rest.len();
        self.skip_space();
        (self.rest().first() == Some(&b'>')).then(|| self.at += 1)
    }

    /// Reads attributes to the end of a tag, and says whether the tag also closes its element.
    pub fn attributes(&mut self, mut each: impl FnMut(&'t str, &'t str)) -> Option<bool> {
        loop {
            self.skip_space();
            let rest = self.rest();
            match rest.first()? {
                b'>' => {
                    self.at += 1;
                    return Some(false);
                }
                b'/' if rest.get(1) == Some(&b'>') => {
                    self.at += 2;
                    return Some(true);
                }
                _ => {}
            }
            let equals = rest
                .iter()
                .position(|b| matches!(b, b'=' | b'>' | b'/' | b'<' | b'"' | b'\''))
                .filter(|at| *at > 0 && rest[*at] == b'=')?;
            let quote = *rest.get(equals + 1).filter(|q| matches!(q, b'"' | b'\''))?;
            let start = self.at + equals + 2;
            let len = memchr(quote, &self.text.as_bytes()[start..])?;
            let name = self.text[self.at..self.at + equals].trim_ascii_end();
            each(name, &self.text[start..start + len]);
            self.at = start + len + 1;
        }
    }

    /// The text up to the closing tag of an element that has only text.
    pub fn text_of(&mut self, name: &str) -> Option<Cow<'t, str>> {
        let len = memchr(b'<', self.rest())?;
        let raw = &self.text[self.at..self.at + len];
        self.at += len;
        self.close(name)?;
        Some(match raw.contains('&') {
            true => unescape_xml_str(raw).into(),
            false => raw.into(),
        })
    }
}

/// The names of the tags in the rows of a sheet, with the prefix the sheet uses.
pub struct Tags {
    pub row: String,
    pub cell: String,
    value: String,
    formula: String,
}

impl Tags {
    pub fn new(prefix: &str) -> Self {
        let name = |name: &str| format!("{prefix}{name}");
        Self {
            row: name("row"),
            cell: name("c"),
            value: name("v"),
            formula: name("f"),
        }
    }
}

fn column_of(address: &str) -> Option<u32> {
    let letters = address.bytes().take_while(u8::is_ascii_uppercase).count();
    let (letters, digits) = address.split_at(letters);
    let is_plain = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    match is_plain {
        true => parse_col(letters),
        false => Area::parse(address).map(|a| a.left),
    }
}

/// Reads rows from text. None when something in it is not as usual, and the text has to be read
/// with [`Collector::add_element`].
pub fn read_text(text: &str, tags: &Tags, context: Context) -> Option<ReadRows> {
    let mut scan = Scan::new(text);
    let mut out = Collector::new(context);
    let mut last_row = None;
    loop {
        scan.skip_space();
        if scan.at == text.len() {
            return Some(out.done());
        }
        if !scan.open(&tags.row) {
            return None;
        }
        let mut row = Row::default();
        let mut style = (false, None);
        let mut index = None;
        let is_empty = scan.attributes(|name, value| match name {
            "r" => index = parse_row(value.trim()),
            name => set_row_attribute(&mut row, &mut style, name, value),
        })?;
        let index = index.filter(|i| *i < MAX_ROWS && last_row.is_none_or(|l| l < *i))?;
        last_row = Some(index);
        row.style = style.1.filter(|_| style.0);
        // Rows of one sheet mostly have the same number of cells.
        let usual = out.rows.last().map_or(0, |r| r.1.cells.len());
        row.cells.reserve_exact(usual);
        out.rows.push((index, row));
        if is_empty {
            continue;
        }
        let mut next_col = 0;
        loop {
            scan.skip_space();
            let start = scan.at;
            if !scan.open(&tags.cell) {
                scan.close(&tags.row)?;
                break;
            }
            let col = read_cell(&mut scan, start, tags, &mut out)?;
            if col < next_col {
                return None;
            }
            next_col = col + 1;
        }
        if let Some((_, row)) = out.rows.last_mut() {
            row.cells.shrink_to_fit();
        }
    }
}

/// Reads one cell, whose tag starts at `start`, and returns its column.
fn read_cell(scan: &mut Scan, start: usize, tags: &Tags, out: &mut Collector) -> Option<u32> {
    let mut col = None;
    let mut style = 0;
    let mut kind = None;
    let mut is_plain = true;
    let is_empty = scan.attributes(|name, value| match name {
        "r" => col = column_of(value),
        "s" => style = value.trim().parse::<usize>().unwrap_or(0) as u32,
        "t" => {
            is_plain &= value != "inlineStr" && !value.contains('&');
            kind = Some(value);
        }
        _ => {}
    })?;
    let col = col.filter(|c| *c < MAX_COLS)?;
    let mut cell = Cell {
        style,
        ..Cell::default()
    };
    if is_empty {
        out.set_value(kind, None, false, &mut cell);
        out.push(col, cell);
        return Some(col);
    }
    let mut value = None;
    let mut formula = None;
    let inside = scan.at;
    let mut read = || -> Option<()> {
        // Anything but one plain formula and one value is for the tree.
        if !is_plain {
            return None;
        }
        scan.skip_space();
        if scan.open(&tags.formula) {
            let mut shared = false;
            let mut id = None;
            let mut is_known = true;
            let is_empty = scan.attributes(|name, value| match name {
                "t" => {
                    shared = value == "shared";
                    is_known &= shared;
                }
                "si" => id = Some(value),
                "ref" => {}
                _ => is_known = false,
            })?;
            if !is_known || id.is_some_and(|id| id.contains('&')) || shared != id.is_some() {
                return None;
            }
            let text = if is_empty {
                "".into()
            } else {
                scan.text_of(&tags.formula)?
            };
            formula = Some((id, text));
            scan.skip_space();
        }
        if scan.open(&tags.value) {
            value = Some(match scan.attributes(|_, _| {})? {
                true => "".into(),
                false => scan.text_of(&tags.value)?,
            });
            scan.skip_space();
        }
        scan.close(&tags.cell)
    };
    if read().is_none() {
        let close = format!("</{}>", tags.cell);
        let end = memmem::find(&scan.text.as_bytes()[inside..], close.as_bytes())?;
        scan.at = inside + end + close.len();
        let doc = Document::parse(&scan.text[start..scan.at]).ok()?;
        out.add_element(col, &doc.root);
        return Some(col);
    }
    out.set_value(kind, value.as_deref(), formula.is_some(), &mut cell);
    if let Some((id, text)) = formula {
        let text = formula_text(&text);
        out.found.has_marked_formulas |= id.is_some();
        match id {
            Some(id) if text.is_empty() => out.follow(col, id.to_owned()),
            id => {
                if let Some(id) = id {
                    let place = (out.row(), col, text.clone());
                    out.found.masters.push((id.to_owned(), place));
                }
                out.set_formula(text, &mut cell);
            }
        }
    }
    out.push(col, cell);
    Some(col)
}
