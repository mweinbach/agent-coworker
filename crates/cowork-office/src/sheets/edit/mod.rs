//! Changes to an .xlsx that leave everything else in the file as it was.
//!
//! Each operation works on the XML of the parts it touches. Afterwards the workbook is read again,
//! the formulas that depend on a change are calculated, and their new values are stored.

mod arrays;
mod cells;
mod chart;
mod chart_font;
mod chart_look;
mod chart_parts;
pub mod chart_plots;
mod checks;
mod clip;
mod comments;
mod copy_sheet;
mod drawings;
mod filter;
mod letters;
mod links;
pub mod live;
mod macros;
mod names;
mod notes;
mod objects;
mod ops;
mod outline;
pub mod page;
mod pivots;
mod properties;
mod protect;
mod relocate;
mod shapes;
mod sheets;
mod slicers;
mod sort;
mod structure;
mod table_filter;
mod tables;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use super::formula::rewrite::quote_sheet;
use super::formula::{ArrayNeed, MAX_OLD, Scope, array_need, recalculate};
use super::model::{Area, Cell, ErrorKind, Value, Workbook, cell_name, col_name};
use super::sheet_xml::{SheetXml, text_element};
use super::styles::StyleSheet;
use super::xlsx::{KnownParts, XlsxFile};
use super::xml::{Document, Element};
pub use clip::{DrawingClip, Which, file_name, link_address};
pub use macros::{allow_macros, gets_macros, has_signed_macros};
use objects::TableFile;
pub use objects::absolute;
pub use ops::{CHANGE_MACROS, EditOp, USAGE, parse_ops};
pub use pivots::{is_in_the_way, needs_place};
pub use sheets::check_sheet_name;

/// Operations in one call.
pub const MAX_OPS: usize = 50_000;
/// Cells one operation may touch.
const MAX_AREA: u64 = 12_000_000;
const MAX_LISTED: usize = MAX_OLD;

#[derive(Debug, Clone, PartialEq)]
pub struct ValueChange {
    /// With the sheet name, as in `Budget!B7`.
    pub cell: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Default)]
pub struct EditReport {
    /// What each operation did.
    pub steps: Vec<String>,
    /// Formulas whose value changed, at most a couple of hundred.
    pub recalculated: Vec<ValueChange>,
    pub recalculated_total: usize,
    /// Formulas that kept their old value, with the reason.
    pub kept: Vec<(String, String)>,
    pub kept_total: usize,
    /// Cells that show an error now and did not before.
    pub new_errors: Vec<(String, String)>,
}

pub struct Edited {
    pub bytes: Vec<u8>,
    pub report: EditReport,
}

/// What is known about the contents of a file, so that changing it again is faster.
#[derive(Debug, Clone)]
pub struct Known {
    pub book: Arc<Workbook>,
    pub(super) parts: KnownParts,
}

/// Applies all operations, or none when one of them fails.
pub fn edit_xlsx(bytes: &[u8], ops: &[EditOp]) -> Result<Edited, String> {
    let (edited, _known) = edit_known_xlsx(bytes, &KnownParts::default(), ops, false)?;
    #[cfg(test)]
    if let Some(known) = &_known {
        assert_eq!(*known.book, super::read(&edited.bytes, "a.xlsx")?);
    }
    Ok(edited)
}

/// The same for a file that is already known, or that will change again. `keep` asks for what is
/// known about the result.
fn edit_known_xlsx(
    bytes: &[u8],
    parts: &KnownParts,
    ops: &[EditOp],
    keep: bool,
) -> Result<(Edited, Option<Known>), String> {
    super::formula::on_large_stack(|| {
        let mut editor = Editor::open(bytes, parts)?;
        let edited = editor.run(ops)?;
        let known = match keep || cfg!(test) {
            true => Some(editor.file.into_known()?),
            false => None,
        };
        Ok((edited, known))
    })
}

impl Known {
    /// Reads an .xlsx.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        XlsxFile::open(bytes)?.into_known()
    }

    /// Reads an .xlsx that may only be looked at.
    pub fn show(bytes: &[u8]) -> Result<Self, String> {
        XlsxFile::open(bytes)?.into_shown()
    }

    /// Changes the file that this describes, and describes the result.
    pub fn edit(&self, bytes: &[u8], ops: &[EditOp]) -> Result<(Edited, Self), String> {
        let (edited, known) = edit_known_xlsx(bytes, &self.parts, ops, true)?;
        Ok((edited, known.ok_or("The change is lost.")?))
    }
}

/// An area filled by one formula, and the cell that holds the formula.
type FormulaArea = (Area, (u32, u32));

/// The areas of a sheet that are filled by one formula. Most formulas marked that way fill only
/// their own cell, so those are kept apart and found at once.
#[derive(Default)]
struct FormulaAreas {
    single: BTreeSet<(u32, u32)>,
    large: Vec<FormulaArea>,
}

impl FormulaAreas {
    fn at(&self, row: u32, col: u32) -> Option<FormulaArea> {
        if self.single.contains(&(row, col)) {
            return Some((Area::cell(row, col), (row, col)));
        }
        let mut large = self.large.iter();
        large.find(|(area, _)| area.contains(row, col)).copied()
    }

    fn all(&self) -> Vec<FormulaArea> {
        let single = self.single.iter().map(|&(r, c)| (Area::cell(r, c), (r, c)));
        single.chain(self.large.iter().copied()).collect()
    }

    /// Forgets the formula in a cell.
    fn remove(&mut self, at: (u32, u32)) {
        if !self.single.remove(&at) {
            self.large.retain(|(_, first)| *first != at);
        }
    }
}

/// The cells of each group of shared formulas on a sheet.
type SharedCells = HashMap<Option<String>, Vec<(u32, u32)>>;

struct Editor<'a> {
    file: XlsxFile<'a>,
    /// Sheets whose XML changed.
    dirty_sheets: BTreeSet<usize>,
    /// Cells with a new value or formula, by the current sheet order.
    touched: Vec<(usize, Area)>,
    /// Formulas typed in this call, which can fill several cells.
    typed: BTreeSet<(usize, u32, u32)>,
    workbook_changed: bool,
    strings: cells::NewStrings,
    formula_areas: HashMap<usize, FormulaAreas>,
    /// Where each group of shared formulas was written, by sheet and group.
    shared: HashMap<usize, HashMap<String, (u32, u32, String)>>,
    shared_cells: HashMap<usize, SharedCells>,
    /// The number formats of cell styles.
    formats: HashMap<u32, Arc<str>>,
    merge_areas: HashMap<usize, Vec<Area>>,
    tables: HashMap<usize, Vec<TableFile>>,
    pivots: HashMap<usize, std::sync::Arc<Vec<pivots::PivotPlace>>>,
    /// Columns that take the width of their content once that is calculated.
    fit: Vec<(usize, Area)>,
}

pub fn full_name(sheet: &str, area: Area) -> String {
    format!("{}!{area}", quote_sheet(sheet))
}

impl<'a> Editor<'a> {
    fn open(bytes: &'a [u8], known: &KnownParts) -> Result<Self, String> {
        let file = XlsxFile::open_with(bytes, known)?;
        if file.truncated {
            return Err(format!(
                "The workbook has more than {} cells, which is too large to edit here.",
                super::xlsx::MAX_CELLS
            ));
        }
        Ok(Self {
            file,
            dirty_sheets: BTreeSet::new(),
            touched: Vec::new(),
            typed: BTreeSet::new(),
            workbook_changed: false,
            strings: cells::NewStrings::default(),
            formula_areas: HashMap::new(),
            shared: HashMap::new(),
            shared_cells: HashMap::new(),
            formats: HashMap::new(),
            merge_areas: HashMap::new(),
            tables: HashMap::new(),
            pivots: HashMap::new(),
            fit: Vec::new(),
        })
    }

    fn run(&mut self, ops: &[EditOp]) -> Result<Edited, String> {
        if ops.is_empty() {
            return Err("There are no operations. Give at least one.".into());
        }
        if ops.len() > MAX_OPS {
            return Err(format!("At most {MAX_OPS} operations fit in one call."));
        }
        let before = self.file.read()?;
        let mut report = EditReport::default();
        for (index, op) in ops.iter().enumerate() {
            let step = self.apply(op).map_err(|e| {
                format!(
                    "Operation {} ({}): {e} Nothing was changed.",
                    index + 1,
                    op.name()
                )
            })?;
            report.steps.push(step);
        }
        self.sync_tables()
            .map_err(|e| format!("{e} Nothing was changed."))?;
        self.settle_slicers(&before)
            .map_err(|e| format!("{e} Nothing was changed."))?;
        self.recalculate(&before, &mut report)?;
        let bytes = self.save()?;
        Ok(Edited { bytes, report })
    }

    /// Drops what was remembered about the sheets, after they changed as a whole.
    fn forget(&mut self) {
        self.formula_areas.clear();
        self.shared.clear();
        self.shared_cells.clear();
        self.merge_areas.clear();
        self.tables.clear();
        self.pivots.clear();
    }

    fn sheet_name(&self, sheet: usize) -> &str {
        &self.file.sheets[sheet].name
    }

    fn name_of(&self, sheet: usize, area: Area) -> String {
        full_name(self.sheet_name(sheet), area)
    }

    fn xml(&self, sheet: usize) -> Result<&SheetXml, String> {
        let file = &self.file.sheets[sheet];
        file.xml
            .as_ref()
            .ok_or_else(|| format!("Sheet \"{}\" is a chart, not a grid of cells.", file.name))
    }

    fn xml_mut(&mut self, sheet: usize) -> Result<&mut SheetXml, String> {
        self.dirty_sheets.insert(sheet);
        let file = &mut self.file.sheets[sheet];
        file.xml
            .as_mut()
            .ok_or_else(|| format!("Sheet \"{}\" is a chart, not a grid of cells.", file.name))
    }

    fn find_sheet(&self, name: &str) -> Result<usize, String> {
        let sheets = &self.file.sheets;
        let lower = name.to_lowercase();
        sheets
            .iter()
            .position(|s| s.name == name)
            .or_else(|| sheets.iter().position(|s| s.name.to_lowercase() == lower))
            .ok_or_else(|| unknown_sheet(name, sheets.iter().map(|s| s.name.as_str())))
    }

    /// The sheet an operation means when it does not have to name a range.
    fn sheet(&self, name: &Option<String>) -> Result<usize, String> {
        match name {
            Some(name) => self.find_sheet(name),
            None if self.file.sheets.len() == 1 => Ok(0),
            None => Err("Say which sheet with \"sheet\".".into()),
        }
    }

    /// Reads `Budget!A1:C9`, or `A1:C9` with the sheet given apart.
    fn place(&self, range: &str, sheet: &Option<String>) -> Result<(usize, Area), String> {
        let (prefix, address) = split_range(range)?;
        let sheet = match prefix {
            Some(name) => self.find_sheet(&name)?,
            None if sheet.is_none() && self.file.sheets.len() > 1 => {
                return Err(format!(
                    "Say which sheet \"{range}\" is on, as in \"{}\".",
                    full_name(self.sheet_name(0), Area::cell(0, 0))
                ));
            }
            None => self.sheet(sheet)?,
        };
        let area = Area::parse(address)
            .ok_or_else(|| format!("\"{address}\" is not a range. Write it like \"A1:C9\"."))?;
        Ok((sheet, area))
    }

    fn limited(&self, area: Area) -> Result<(), String> {
        if area.cells() > MAX_AREA {
            return Err(format!(
                "{area} has too many cells for one operation. Give the exact range."
            ));
        }
        Ok(())
    }

    fn touch(&mut self, sheet: usize, area: Area) {
        // Neighbors in a column or row are one area, so long lists stay short.
        if let Some((last_sheet, last)) = self.touched.last_mut()
            && *last_sheet == sheet
        {
            let below =
                last.left == area.left && last.right == area.right && area.top == last.bottom + 1;
            let beside =
                last.top == area.top && last.bottom == area.bottom && area.left == last.right + 1;
            if below || beside || last.covers(area) {
                *last = last.union(area);
                return;
            }
        }
        // Several columns that change row by row become one area too.
        if let [.., (first_sheet, first), (next_sheet, next)] = self.touched.as_mut_slice()
            && first_sheet == next_sheet
            && (first.left, first.right, first.bottom + 1) == (next.left, next.right, next.top)
        {
            *first = first.union(*next);
            self.touched.pop();
        }
        self.touched.push((sheet, area));
    }

    /// The workbook with the values its formulas have after the operations so far, when those of
    /// `area` may differ from the stored ones.
    fn current_values(&mut self, sheet: usize, area: Area) -> Result<Option<Workbook>, String> {
        if self.touched.is_empty() {
            return Ok(None);
        }
        let xml = self.xml(sheet)?;
        let has_formulas = xml
            .formula_cells()
            .into_iter()
            .any(|(r, c)| area.contains(r, c));
        if !has_formulas
            && !self.typed.iter().any(|t| t.0 == sheet)
            && self.formula_areas(sheet)?.is_empty()
        {
            return Ok(None);
        }
        let mut book = self.file.read()?;
        self.mark_arrays(&mut book)?;
        recalculate(&mut book, Scope::Changed(&self.touched));
        Ok(Some(book))
    }

    /// Calculates what depends on the changes and stores the new values.
    fn recalculate(&mut self, before: &Workbook, report: &mut EditReport) -> Result<(), String> {
        let mut book = self.file.read()?;
        self.mark_arrays(&mut book)?;
        let touched = std::mem::take(&mut self.touched);
        let sheets = self.file.sheets.iter_mut();
        let sheets = sheets.map(|s| s.xml.as_mut().map(SheetXml::lend_rows));
        let lent: Vec<_> = sheets.collect();
        let outcome = recalculate(&mut book, Scope::Changed(&touched));
        for ((file, sheet), lent) in self.file.sheets.iter_mut().zip(&book.sheets).zip(lent) {
            if let (Some(xml), Some(lent)) = (&mut file.xml, lent) {
                xml.take_back(lent, &sheet.rows);
            }
        }
        self.settle_arrays(&mut book)?;
        for &(sheet, row, col) in &outcome.changed {
            self.store_value(&book, sheet, row, col)?;
        }
        self.refresh_charts(&book)?;
        self.fit_columns(&book, report)?;
        let name = |sheet: usize, row: u32, col: u32| {
            full_name(&book.sheets[sheet].name, Area::cell(row, col))
        };
        let show = |cell: Option<&Cell>| cell.map(|c| book.shown(c).text).unwrap_or_default();
        report.recalculated_total = outcome.changed.len();
        report.recalculated = outcome
            .changed
            .iter()
            .take(MAX_LISTED)
            .map(|key @ &(sheet, row, col)| ValueChange {
                cell: name(sheet, row, col),
                before: show(outcome.old.get(key).and_then(Option::as_ref)),
                after: show(book.sheets[sheet].cell(row, col)),
            })
            .collect();
        report.kept_total = outcome.kept.len();
        report.kept = outcome
            .kept
            .iter()
            .take(MAX_LISTED)
            .map(|k| (name(k.sheet, k.row, k.col), k.reason.clone()))
            .collect();
        report.new_errors = new_errors(before, &book);
        if !outcome.kept.is_empty() {
            self.ask_for_recalculation();
        }
        Ok(())
    }

    /// Typed formulas that work on whole areas are stored as array formulas.
    fn mark_arrays(&mut self, book: &mut Workbook) -> Result<(), String> {
        for &(sheet, row, col) in &self.typed {
            let Some(formula) = book.sheets[sheet]
                .cell(row, col)
                .and_then(|c| c.formula.clone())
            else {
                continue;
            };
            let need = array_need(book, (sheet, row, col), &formula);
            if need != ArrayNeed::No {
                let extra = book.sheets[sheet].cell_mut(row, col).extra_mut();
                extra.array = Some(Area::cell(row, col));
                extra.spills = true;
            }
        }
        Ok(())
    }

    fn settle_arrays(&mut self, book: &mut Workbook) -> Result<(), String> {
        for (sheet, row, col) in std::mem::take(&mut self.typed) {
            let Some(cell) = book.sheets[sheet].cell(row, col) else {
                continue;
            };
            let (Some(area), Some(formula)) = (cell.array(), cell.formula.clone()) else {
                continue;
            };
            let need = array_need(book, (sheet, row, col), &formula);
            let is_blocked = cell.value == Value::Error(ErrorKind::Spill);
            if area.cells() == 1 && need != ArrayNeed::Yes && !is_blocked {
                book.sheets[sheet].cell_mut(row, col).extra_mut().array = None;
                continue;
            }
            self.store_array(sheet, row, col, area)?;
        }
        Ok(())
    }

    /// Writes a calculated value next to its formula.
    fn store_value(
        &mut self,
        book: &Workbook,
        sheet: usize,
        row: u32,
        col: u32,
    ) -> Result<(), String> {
        let cell = book.sheets[sheet]
            .cell(row, col)
            .cloned()
            .unwrap_or_default();
        let area = cell.array();
        let xml = self.xml_mut(sheet)?;
        let mut e = xml.cell_or_new(row, col);
        let prefix = xml.prefix().to_owned();
        e.retain_elements(|c| c.local() == "f");
        let (kind, text) = match &cell.value {
            Value::Empty => (None, None),
            Value::Number(v) => (None, Some(format_number(*v))),
            Value::Text(text) => (Some("str"), Some(text.to_string())),
            Value::Bool(v) => (Some("b"), Some(u8::from(*v).to_string())),
            Value::Error(error) => (Some("e"), Some(error.as_str().to_owned())),
        };
        match kind {
            Some(kind) => e.set_attr("t", kind),
            None => e.remove_attr("t"),
        }
        if let Some(text) = text {
            e.push(text_element(format!("{prefix}v"), &text));
        }
        if let (Some(area), Some(f)) = (area, e.child_mut("f"))
            && f.attr("t").as_deref() == Some("array")
        {
            f.set_attr("ref", &area.to_string());
        }
        xml.set_cell(row, col, e);
        Ok(())
    }

    /// Charts keep a copy of the values they show, for programs that cannot calculate.
    fn refresh_charts(&mut self, book: &Workbook) -> Result<(), String> {
        for part in self.file.package.part_names() {
            if !part.contains("/charts/chart") || !part.ends_with(".xml") {
                continue;
            }
            let mut doc = self.document(&part)?;
            let mut changed = false;
            doc.root.walk_mut(&mut |e| {
                if matches!(e.local(), "numRef" | "strRef") {
                    changed |= chart::refresh(e, book);
                }
            });
            if changed {
                self.file.package.set(&part, doc.to_xml());
            }
        }
        Ok(())
    }

    fn fit_columns(&mut self, book: &Workbook, report: &mut EditReport) -> Result<(), String> {
        for (sheet, area) in std::mem::take(&mut self.fit) {
            let widths = crate::sheets::measure::fitting_widths(book, sheet, area);
            for (&col, &width) in &widths {
                self.split_columns(sheet, col, col)?;
                let e = self.column_mut(sheet, col)?;
                e.set_attr("width", &width.to_string());
                e.set_attr("customWidth", "1");
            }
            let list: Vec<String> = widths
                .iter()
                .take(30)
                .map(|(c, w)| format!("{} {w}", col_name(*c)))
                .collect();
            if !list.is_empty() {
                let name = self.name_of(sheet, area);
                report
                    .steps
                    .push(format!("Widths in {name}: {}.", list.join(", ")));
            }
        }
        Ok(())
    }

    /// Tells Excel to calculate everything when it opens the file.
    fn ask_for_recalculation(&mut self) {
        let root = &mut self.file.workbook.root;
        root.ensure_ordered("calcPr", sheets::WORKBOOK_ORDER)
            .set_attr("fullCalcOnLoad", "1");
        self.workbook_changed = true;
    }

    fn save(&mut self) -> Result<Vec<u8>, String> {
        self.save_strings()?;
        for sheet in std::mem::take(&mut self.dirty_sheets) {
            let Some(mut xml) = self.file.sheets[sheet].xml.take() else {
                continue;
            };
            update_dimension(&mut xml);
            let packed = xml.pack(self.file.context())?;
            let file = &mut self.file.sheets[sheet];
            self.file.package.set_packed(&file.part, packed);
            file.xml = Some(xml);
        }
        if self.file.styles.changed {
            self.save_styles()?;
        }
        // The list of formulas in calculation order is optional, and wrong once formulas change.
        let owner = self.file.workbook_part.clone();
        for link in self.file.package.relationships(&owner)? {
            if link.kind == "calcChain" {
                self.file.package.remove(&link.target);
                self.file.package.remove_relationship(&owner, &link.id)?;
            }
        }
        if self.file.package.contains("xl/calcChain.xml") {
            self.file.package.remove("xl/calcChain.xml");
        }
        if self.workbook_changed {
            self.file.package.set(&owner, self.file.workbook.to_xml());
        }
        self.file.package.save()
    }

    fn save_styles(&mut self) -> Result<(), String> {
        let part = self.file.styles_part.clone();
        let xml = self.file.styles.doc.to_xml();
        if self.file.package.contains(&part) {
            self.file.package.set(&part, xml);
            return Ok(());
        }
        const TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml";
        self.file.package.add_part(&part, TYPE, xml)?;
        let owner = self.file.workbook_part.clone();
        self.file
            .package
            .add_relationship(&owner, "styles", &part)?;
        Ok(())
    }

    fn styles(&mut self) -> &mut StyleSheet {
        &mut self.file.styles
    }

    fn document(&mut self, part: &str) -> Result<Document, String> {
        self.file
            .package
            .document(part)?
            .ok_or_else(|| format!("The file is missing its part {part}."))
    }
}

pub fn unknown_sheet<'a>(name: &str, sheets: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<String> = sheets.take(30).map(|s| format!("\"{s}\"")).collect();
    format!(
        "There is no sheet \"{name}\". The sheets are {}.",
        names.join(", ")
    )
}

/// Splits `'My Sheet'!A1` into the sheet's name and the address.
pub fn split_range(range: &str) -> Result<(Option<String>, &str), String> {
    let range = range.trim();
    let Some(at) = range.rfind('!') else {
        return Ok((None, range));
    };
    let (name, address) = (&range[..at], &range[at + 1..]);
    let name = match name.strip_prefix('\'').and_then(|n| n.strip_suffix('\'')) {
        Some(quoted) => quoted.replace("''", "'"),
        None => name.to_owned(),
    };
    if name.is_empty() {
        return Err(format!(
            "\"{range}\" has no sheet name before the exclamation mark."
        ));
    }
    Ok((Some(name), address))
}

/// A number as files store it: the shortest text that reads back the same.
pub fn format_number(value: f64) -> String {
    let size = value.abs();
    if size != 0.0 && !(1e-5..1e16).contains(&size) {
        format!("{value:E}")
    } else {
        value.to_string()
    }
}

fn update_dimension(xml: &mut SheetXml) {
    let area = xml.bounds();
    if let Some(dimension) = xml.doc.root.child_mut("dimension") {
        dimension.set_attr("ref", &area.unwrap_or_default().to_string());
    }
}

/// Cells that show an error and did not show one at the same place before. After rows moved, the
/// formula decides.
fn new_errors(before: &Workbook, after: &Workbook) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for sheet in &after.sheets {
        let old = before.sheets.iter().find(|s| s.name == sheet.name);
        let known: std::collections::HashSet<&str> = old
            .into_iter()
            .flat_map(|s| s.rows.blocks())
            .filter(|b| b.facts().has_errors)
            .flat_map(|b| b.rows().flat_map(|r| &r.1.cells))
            .filter(|(_, c)| matches!(c.value, Value::Error(_)))
            .filter_map(|(_, c)| c.formula.as_deref())
            .collect();
        let blocks = sheet.rows.blocks().iter();
        let blocks = blocks.filter(|b| b.facts().has_errors);
        for (row, data) in blocks.flat_map(|b| b.rows()) {
            for (col, cell) in &data.cells {
                let Value::Error(error) = cell.value else {
                    continue;
                };
                let was = old.and_then(|s| s.cell(row, *col)).map(|c| &c.value);
                let is_known = cell.formula.as_deref().is_some_and(|f| known.contains(f));
                if was != Some(&cell.value) && !is_known && found.len() < MAX_LISTED {
                    let name = format!("{}!{}", quote_sheet(&sheet.name), cell_name(row, *col));
                    found.push((name, error.as_str().to_owned()));
                }
            }
        }
    }
    found
}

fn element(prefix: &str, name: &str) -> Element {
    Element::new(format!("{prefix}{name}"))
}
