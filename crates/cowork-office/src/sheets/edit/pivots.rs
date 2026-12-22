//! Creating, changing, refreshing, and deleting pivot tables, and keeping their cells their own.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::slicers::follow;
use super::{Editor, element};
use crate::sheets::formula::token::same_name;
use crate::sheets::formula::{Scope, now_serial, recalculate};
use crate::sheets::model::{
    Area, HAlign, MAX_COLS, MAX_ROWS, Sheet, VAlign, Value, Workbook, cell_name,
};
use crate::sheets::pivot::cache::{Data, Moves, from_records, from_source, moves, source_area};
use crate::sheets::pivot::change::{Wish, apply, rebase};
use crate::sheets::pivot::compute::{Layout, Placed, Role, lay_out};
use crate::sheets::pivot::values::unknown_name;
use crate::sheets::pivot::write::{self as pivot_xml, Changes};
use crate::sheets::pivot::{
    Axis, Cache, CacheField, Captions, Frame, GroupKind, Line, LineKind, Pivot, PivotField,
    PivotStyle, Source, outside, outside::WHICH_PLACE, read,
};
use crate::sheets::read as read_book;
use crate::sheets::sheet_xml::text_element;
use crate::sheets::styles::StylePatch;

const TABLE_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.pivotTable+xml";
const CACHE_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.pivotCacheDefinition+xml";
const RECORDS_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.pivotCacheRecords+xml";
/// How somebody can bring in data that is somewhere else.
const FROM_FILE: &str =
    " A workbook or CSV file with the same columns can be read instead with \"from_file\".";
/// How the message ends when other cells are in the way.
const HOW_TO_REPLACE: &str =
    "Move them away, or let the pivot table replace them with \"overwrite\": true.";
const MAX_NAME: usize = 255;

/// Whether an operation failed only because a pivot table would cover other cells, so that it works
/// once `overwrite` is allowed.
pub fn is_in_the_way(error: &str) -> bool {
    error.contains(HOW_TO_REPLACE)
}

/// Whether a chosen file could not be read only because it has several places with data.
pub fn needs_place(error: &str) -> bool {
    error.contains(WHICH_PLACE)
}

/// A pivot table on a sheet, as far as other operations need to know it.
#[derive(Debug, Clone)]
pub struct PivotPlace {
    pub part: String,
    pub name: String,
    pub frame: Frame,
}

/// A pivot table that is being changed.
struct Job {
    sheet: usize,
    /// How it was, unless it is new.
    old: Option<Arc<Pivot>>,
    new: Pivot,
    /// Where its fields and items were in the data it used before, when that is not the same as for
    /// the other pivot tables.
    renumbered: Option<(Vec<Option<usize>>, Moves)>,
}

/// A cache before and after a change.
struct Update {
    old: Arc<Cache>,
    cache: Cache,
    data: Data,
    origin: Vec<Option<usize>>,
    /// Whether the data was read from the source again.
    refreshed: bool,
}

impl Update {
    /// Takes over new fields and groups, which belong to the data that all its pivot tables share.
    fn take_fields(&mut self, pivot: &Pivot) {
        self.cache.fields.clone_from(&pivot.cache.fields);
        self.cache.calculated.clone_from(&pivot.cache.calculated);
        let count = self.cache.fields.len();
        self.origin.resize(count, None);
        self.data.columns.resize(count, Vec::new());
    }

    /// Takes out calculated fields that are no longer wanted.
    fn drop_fields(&mut self, wish: &Wish) -> Result<(), String> {
        let gone = wish
            .calculated
            .iter()
            .filter(|(_, formula)| formula.is_none());
        for (name, _) in gone {
            let own = self.cache.field(name);
            let Some(at) = own.filter(|f| self.cache.fields[*f].formula.is_some()) else {
                return Err(format!("There is no calculated field \"{name}\"."));
            };
            self.cache.fields.remove(at);
            self.data.columns.remove(at);
            self.origin.remove(at);
            for group in self
                .cache
                .fields
                .iter_mut()
                .filter_map(|f| f.group.as_mut())
            {
                group.base -= usize::from(group.base > at);
            }
            for item in &mut self.cache.calculated {
                item.field -= usize::from(item.field > at);
            }
        }
        for field in &self.cache.fields {
            let formula = field.formula.as_deref().unwrap_or_default();
            if let Some(name) = unknown_name(&self.cache, formula) {
                return Err(format!(
                    "The calculated field \"{}\" uses \"{name}\", so change or remove it as well.",
                    field.name
                ));
            }
        }
        Ok(())
    }

    fn moves(&self) -> Moves {
        moves(&self.old, &self.cache, &self.origin)
    }
}

/// A file that somebody chose for the data of a pivot table.
pub struct Chosen<'a> {
    pub file: &'a str,
    /// Its bytes as base64. Whoever has the files reads it.
    pub data: Option<&'a str>,
    /// Where the rows are in it, when that has to be said.
    pub place: Option<&'a str>,
}

impl Chosen<'_> {
    fn read(&self) -> Result<Workbook, String> {
        let file = self.file;
        let data = self.data.ok_or_else(|| {
            format!("{file} was not read. Only the files of this computer can be used.")
        })?;
        let bytes = data_encoding::BASE64
            .decode(data.trim().as_bytes())
            .map_err(|_| "\"data\" is not valid base64.")?;
        let book = read_book(&bytes, file).map_err(|e| format!("{file} cannot be used. {e}"))?;
        let mut sheets = book.sheets.iter();
        if sheets.any(|s| s.truncated) {
            return Err(format!("{file} is too large to read completely."));
        }
        Ok(book)
    }
}

/// What tells a line apart from others when its place changes.
type LineKey = (u8, Vec<String>);

fn line_key(pivot: &Pivot, line: &Line, levels: &[Axis]) -> LineKey {
    let kind = match line.kind {
        LineKind::Item => 0,
        LineKind::Subtotal(None) => 1,
        LineKind::Subtotal(Some(_)) => 2,
        LineKind::Grand => 3,
        LineKind::Blank => 4,
    };
    let part = |(level, place): (&Axis, &u32)| match level {
        Axis::Values => pivot
            .data
            .get(*place as usize)
            .map_or_else(String::new, |d| d.name.to_string()),
        Axis::Field(field) => {
            let item = pivot.fields[*field].items.get(*place as usize);
            let own = &pivot.cache.fields[*field];
            let value = item.and_then(|i| own.shown_items().get(i.item as usize));
            format!("{}={value:?}", own.name)
        }
    };
    (kind, levels.iter().zip(&line.path).map(part).collect())
}

/// What a cell of a pivot table is, for finding the look it had before.
#[derive(PartialEq, Eq, Hash, Clone)]
enum Spot {
    /// A heading, by its row and column.
    Corner(u32, u32),
    Column(u32, LineKey),
    Row(u32, LineKey),
    Value(LineKey, LineKey),
    /// Any value of one kind, for lines that were not there before.
    AnyValue(u32, u8, u8),
    AnyRow(u32, u8, usize),
    Page(String, bool),
}

/// The spot of a cell, and a less exact one.
fn spots(pivot: &Pivot, lines: &Keys, row: u32, col: u32) -> Option<(Spot, Option<Spot>)> {
    let line = row.checked_sub(pivot.first_data_row);
    let column = col.checked_sub(pivot.first_data_col);
    Some(match (line, column) {
        (None, None) => (Spot::Corner(row, col), None),
        (None, Some(column)) => (
            Spot::Column(row, lines.columns.get(column as usize)?.clone()),
            None,
        ),
        (Some(line), None) => {
            let key = lines.rows.get(line as usize)?.clone();
            let any = Spot::AnyRow(col, key.0, key.1.len());
            (Spot::Row(col, key), Some(any))
        }
        (Some(line), Some(column)) => {
            let row = pivot.row_lines.get(line as usize)?;
            let own = pivot.column_lines.get(column as usize)?;
            let (a, b) = (
                lines.rows.get(line as usize)?,
                lines.columns.get(column as usize)?,
            );
            let any = Spot::AnyValue(row.data.max(own.data), a.0, b.0);
            (Spot::Value(a.clone(), b.clone()), Some(any))
        }
    })
}

struct Keys {
    rows: Vec<LineKey>,
    columns: Vec<LineKey>,
}

impl Keys {
    fn new(pivot: &Pivot) -> Self {
        let keys = |lines: &[Line], levels: &[Axis]| {
            lines.iter().map(|l| line_key(pivot, l, levels)).collect()
        };
        Self {
            rows: keys(&pivot.row_lines, &pivot.rows),
            columns: keys(&pivot.column_lines, &pivot.columns),
        }
    }
}

fn free_name(taken: &[String], stem: &str) -> String {
    (1..)
        .map(|n| format!("{stem}{n}"))
        .find(|name| !taken.iter().any(|t| same_name(t, name)))
        .unwrap_or_default()
}

fn area_at((row, col): (u32, u32), rows: u32, cols: u32) -> Option<Area> {
    let bottom = row.checked_add(rows - 1).filter(|b| *b < MAX_ROWS)?;
    let right = col.checked_add(cols - 1).filter(|r| *r < MAX_COLS)?;
    Some(Area::new((row, col), (bottom, right)))
}

impl Editor<'_> {
    /// The pivot tables on a sheet, remembered until the sheets change as a whole.
    pub fn pivot_places(&mut self, sheet: usize) -> Result<Arc<Vec<PivotPlace>>, String> {
        if let Some(known) = self.pivots.get(&sheet) {
            return Ok(known.clone());
        }
        let owner = self.file.sheets[sheet].part.clone();
        let mut places = Vec::new();
        for link in self.file.package.relationships(&owner)? {
            if link.kind != "pivotTable" || link.external {
                continue;
            }
            let root = self.document(&link.target)?.root;
            if let Some(frame) = read::frame(&root) {
                places.push(PivotPlace {
                    part: link.target,
                    name: root.attr("name").unwrap_or_default(),
                    frame,
                });
            }
        }
        let places = Arc::new(places);
        self.pivots.insert(sheet, places.clone());
        Ok(places)
    }

    /// Refuses to change cells that a pivot table fills.
    pub fn check_no_pivot(&mut self, sheet: usize, area: Area) -> Result<(), String> {
        let places = self.pivot_places(sheet)?;
        let Some(pivot) = places.iter().find(|p| p.frame.touches(area)) else {
            return Ok(());
        };
        let what = if area.cells() == 1 {
            format!("{} is", self.name_of(sheet, area))
        } else {
            format!("{} has cells that are", self.name_of(sheet, area))
        };
        Err(format!(
            "{what} part of the pivot table \"{}\", which fills its cells itself. Change its fields or its data instead.",
            pivot.name
        ))
    }

    /// Deletes the pivot tables that lie completely in an area that is emptied.
    pub fn clear_pivots(&mut self, sheet: usize, area: Area) -> Result<Vec<String>, String> {
        self.delete_pivots(sheet, |frame| area.covers(frame.whole()))
    }

    /// Deletes some pivot tables of a sheet with their cells, and returns their names.
    pub fn delete_pivots(
        &mut self,
        sheet: usize,
        is_gone: impl Fn(Frame) -> bool,
    ) -> Result<Vec<String>, String> {
        let places = self.pivot_places(sheet)?;
        let gone: Vec<&PivotPlace> = places.iter().filter(|p| is_gone(p.frame)).collect();
        let owner = self.file.sheets[sheet].part.clone();
        for pivot in &gone {
            self.drop_from_slicers(sheet, &pivot.name)?;
            for link in self.file.package.relationships(&owner)? {
                if link.kind == "pivotTable" && link.target == pivot.part {
                    self.file.package.remove_relationship(&owner, &link.id)?;
                }
            }
            self.file.package.remove(&pivot.part);
            self.vacate(sheet, pivot.frame, None)?;
        }
        if !gone.is_empty() {
            self.pivots.remove(&sheet);
            self.drop_unused_caches()?;
        }
        Ok(gone.iter().map(|p| p.name.clone()).collect())
    }

    /// Empties the cells of a pivot table that are not in `keep`.
    fn vacate(
        &mut self,
        sheet: usize,
        frame: Frame,
        keep: Option<&HashSet<(u32, u32)>>,
    ) -> Result<(), String> {
        let areas = [Some(frame.area), frame.page_area()];
        for area in areas.into_iter().flatten() {
            for (row, col) in self.stored_cells(sheet, area)? {
                let is_own = frame.touches(Area::cell(row, col));
                if is_own && keep.is_none_or(|k| !k.contains(&(row, col))) {
                    self.xml_mut(sheet)?.remove_cell(row, col);
                }
            }
            self.touch(sheet, area);
        }
        Ok(())
    }

    /// Removes the copies of data that no pivot table uses any more.
    pub fn drop_unused_caches(&mut self) -> Result<(), String> {
        let owner = self.file.workbook_part.clone();
        let links = self.file.package.relationships(&owner)?;
        let mut used = HashSet::new();
        for part in self.file.package.part_names() {
            if part.contains("pivotTables/") && !part.contains("_rels/") {
                let links = self.file.package.relationships(&part)?;
                used.extend(links.into_iter().map(|l| l.target));
            }
        }
        for link in links {
            if link.kind != "pivotCacheDefinition" || used.contains(&link.target) {
                continue;
            }
            self.file.package.remove_relationship(&owner, &link.id)?;
            self.remove_with_children(&link.target)?;
            self.workbook_changed = true;
            let root = &mut self.file.workbook.root;
            if let Some(list) = root.child_mut("pivotCaches") {
                list.retain_elements(|e| e.rel_id("id").as_deref() != Some(&*link.id));
                if list.elements().next().is_none() {
                    root.remove_all("pivotCaches");
                }
            }
        }
        Ok(())
    }

    /// The workbook with the values it has after the operations so far.
    pub fn settled_book(&mut self) -> Result<Workbook, String> {
        self.sync_tables()?;
        let mut book = self.file.read()?;
        if !self.touched.is_empty() {
            self.mark_arrays(&mut book)?;
            recalculate(&mut book, Scope::Changed(&self.touched));
        }
        Ok(book)
    }

    pub fn find_pivot(
        book: &Workbook,
        name: &str,
        sheet: Option<usize>,
    ) -> Result<(usize, Arc<Pivot>), String> {
        let all = || {
            let sheets = book.sheets.iter().enumerate();
            sheets.flat_map(|(i, s): (usize, &Sheet)| s.pivots.iter().map(move |p| (i, p)))
        };
        let mut found =
            all().filter(|(i, p)| same_name(&p.name, name) && sheet.is_none_or(|s| s == *i));
        let Some((index, pivot)) = found.next() else {
            let names: Vec<String> = all()
                .take(40)
                .map(|(i, p)| format!("\"{}\" on \"{}\"", p.name, book.sheets[i].name))
                .collect();
            return Err(if names.is_empty() {
                "The workbook has no pivot tables.".into()
            } else {
                format!(
                    "There is no pivot table \"{name}\" there. There are {}.",
                    names.join(", ")
                )
            });
        };
        if found.next().is_some() {
            return Err(format!(
                "Several pivot tables have the name \"{name}\". Say which sheet with \"sheet\"."
            ));
        }
        Ok((index, pivot.clone()))
    }

    /// The data of a cache: the file's own copy, or the source when that is wanted or needed.
    fn load(
        &mut self,
        book: &Workbook,
        cache: &Arc<Cache>,
        source: Option<Source>,
        refresh: bool,
    ) -> Result<Update, String> {
        if let Some(reason) = &cache.obstacle {
            return Err(reason.clone());
        }
        if !refresh
            && source.is_none()
            && let Some(part) = &cache.records_part
            && let Some(xml) = self.file.package.text(part)?
        {
            let (full, data) = from_records(cache, &xml, book.date1904)?;
            let origin = (0..full.fields.len()).map(Some).collect();
            return Ok(Update {
                old: Arc::new(full.clone()),
                cache: full,
                data,
                origin,
                refreshed: false,
            });
        }
        let mut wanted = Cache::clone(cache);
        if let Some(source) = source {
            wanted.source = source;
        }
        if let Some(reason) = wanted.source.why_unread() {
            return Err(format!(
                "{reason} The file has no copy of it, so refresh the pivot table from a file with the data first."
            ));
        }
        Self::read_rows(book, cache, &wanted, book)
    }

    /// Reads the rows of a cache again, which are in `rows` where `wanted` says.
    fn read_rows(
        book: &Workbook,
        cache: &Arc<Cache>,
        wanted: &Cache,
        rows: &Workbook,
    ) -> Result<Update, String> {
        let has_items: Vec<bool> = {
            let pivots = book.sheets.iter().flat_map(|s| &s.pivots);
            let own: Vec<&Arc<Pivot>> = pivots.filter(|p| p.cache.part == cache.part).collect();
            (0..cache.fields.len())
                .map(|f| own.iter().any(|p| !p.fields[f].items.is_empty()))
                .collect()
        };
        let is_base = |field: usize| {
            cache.fields.iter().any(|f| {
                matches!(&f.group, Some(g) if g.base == field && matches!(g.kind, GroupKind::Picked(_)))
            })
        };
        let fresh = from_source(wanted, rows, &|field| has_items[field] || is_base(field))?;
        Ok(Update {
            old: cache.clone(),
            cache: fresh.cache,
            data: fresh.data,
            origin: fresh.origin,
            refreshed: true,
        })
    }

    /// Lets a pivot table use the copy of the data that another one has, so that both can be filtered
    /// together. They have to read the same cells or table.
    pub fn share_data(
        &mut self,
        book: &Workbook,
        (sheet, pivot): (usize, Arc<Pivot>),
        with: &Pivot,
    ) -> Result<(), String> {
        let (own, wanted) = (&pivot.cache, &with.cache);
        if own.part == wanted.part {
            return Ok(());
        }
        let refuse = |why: &str| {
            Err(format!(
                "\"{}\" {why}, so it cannot be filtered together with \"{}\".",
                pivot.name, with.name
            ))
        };
        if own.source != wanted.source || own.source.is_outside() {
            return refuse("reads other data");
        }
        if !pivot.sliced.is_empty() {
            return refuse("has other slicers or timelines of its own");
        }
        let has_same = |f: &CacheField| {
            let field = wanted.field(&f.name).map(|w| &wanted.fields[w]);
            field.is_some_and(|w| w.group == f.group && w.formula == f.formula)
        };
        if !own.fields.iter().all(has_same) || own.calculated != wanted.calculated {
            return refuse("has groups or calculations of its own");
        }
        let update = self.load(book, wanted, None, false)?;
        let fields = update.cache.fields.iter();
        let origin: Vec<Option<usize>> = fields.map(|f| own.field(&f.name)).collect();
        let moves = moves(own, &update.cache, &origin);
        let new = rebase(&pivot, Arc::new(update.cache.clone()), &origin, &moves).0;
        let package = &mut self.file.package;
        for link in package.relationships(&pivot.part)? {
            if link.kind == "pivotCacheDefinition" {
                package.remove_relationship(&pivot.part, &link.id)?;
            }
        }
        package.add_relationship(&pivot.part, "pivotCacheDefinition", &wanted.part)?;
        let job = Job {
            sheet,
            old: Some(pivot),
            new,
            renumbered: Some((origin, moves)),
        };
        self.store(book, update, Some(job), false)?;
        self.drop_unused_caches()
    }

    /// Whether a field has dates. Only the records say so for one that no pivot table uses yet.
    pub fn field_has_dates(
        &mut self,
        book: &Workbook,
        pivot: &Pivot,
        field: usize,
    ) -> Result<bool, String> {
        let known = self.load(book, &pivot.cache, None, false)?;
        Ok(known.cache.fields[field].has_dates())
    }

    /// Reads where the data of a pivot table is: a table, a name, or cells.
    fn read_source(&mut self, book: &Workbook, text: &str) -> Result<Source, String> {
        let is_table = |name: &str| {
            let mut tables = book.sheets.iter().flat_map(|s| &s.tables);
            tables.any(|t| same_name(&t.name, name))
        };
        let is_name = |name: &str| book.names.iter().any(|n| same_name(&n.name, name));
        let text = text.trim();
        if is_table(text) || is_name(text) {
            let source = Source::Name(text.to_owned());
            source_area(book, &source)?;
            return Ok(source);
        }
        let (sheet, area) = self.place(text, &None).map_err(|e| {
            format!("{e} The data can be cells such as \"Data!A1:F40\" or the name of a table.")
        })?;
        // A table grows with its rows, so its name is better than its cells.
        let own = &book.sheets[sheet];
        let table = own
            .tables
            .iter()
            .find(|t| t.area == area || area.cells() == 1 && t.area.contains(area.top, area.left));
        Ok(match table {
            Some(table) => Source::Name(table.name.clone()),
            None => Source::Range {
                sheet: own.name.clone(),
                area,
            },
        })
    }

    pub fn create_pivot(
        &mut self,
        source: &str,
        at: Option<&str>,
        new_sheet: Option<&str>,
        name: Option<&str>,
        wish: &Wish,
        overwrite: bool,
    ) -> Result<String, String> {
        let book = self.settled_book()?;
        let source = self.read_source(&book, source)?;
        let taken: Vec<String> = book
            .sheets
            .iter()
            .flat_map(|s| s.pivots.iter().map(|p| p.name.clone()))
            .collect();
        let name = match name {
            Some(name) => check_pivot_name(name, &taken)?,
            None => free_name(&taken, "PivotTable"),
        };
        let cache = Arc::new(Cache {
            id: 0,
            part: String::new(),
            records_part: None,
            source,
            fields: Vec::new(),
            calculated: Vec::new(),
            obstacle: None,
        });
        let mut update = self.load(&book, &cache, None, true)?;
        let (sheet, corner) = match (at, new_sheet) {
            (Some(at), None) => {
                let (sheet, area) = self.place(at, &None)?;
                self.xml(sheet)?;
                (sheet, (area.top, area.left))
            }
            (None, name) => {
                let names: Vec<String> = self.file.sheets.iter().map(|s| s.name.clone()).collect();
                let name = name.map_or_else(|| free_name(&names, "Pivot"), str::to_owned);
                self.add_sheet(&name, None)?;
                (self.find_sheet(&name)?, (2, 0))
            }
            (Some(_), Some(_)) => {
                return Err("Give \"at\" for a place on a sheet that is there, or \"sheet\" for the name of a new one, not both.".into());
            }
        };
        let count = update.cache.fields.len();
        let field = PivotField::default();
        let mut pivot = Pivot {
            name: name.clone(),
            part: String::new(),
            cache: Arc::new(update.cache.clone()),
            date1904: book.date1904,
            area: Area::cell(corner.0, corner.1),
            first_header_row: 0,
            first_data_row: 0,
            first_data_col: 0,
            fields: vec![field; count],
            sliced: Vec::new(),
            rows: Vec::new(),
            columns: Vec::new(),
            pages: Vec::new(),
            page_wrap: 0,
            page_across: false,
            data: Vec::new(),
            filters: Vec::new(),
            total_row: true,
            total_column: true,
            show_headers: true,
            indent: 0,
            merge_labels: false,
            compact: true,
            outline: true,
            fits_columns: true,
            hides_values_row: true,
            captions: Captions::default(),
            style: PivotStyle::default(),
            row_lines: Vec::new(),
            column_lines: Vec::new(),
            obstacle: None,
        };
        apply(&mut pivot, wish)?;
        // The given cell is the first one of everything, with the filters.
        if at.is_some() {
            pivot.area = Area::cell(corner.0.saturating_add(pivot.rows_above()), corner.1);
        }
        update.take_fields(&pivot);
        self.add_parts(sheet, &mut pivot, &mut update)?;
        let job = Job {
            sheet,
            old: None,
            new: pivot,
            renumbered: None,
        };
        let area = self.store(&book, update, Some(job), overwrite)?;
        Ok(format!(
            "Created the pivot table \"{name}\" in {}.",
            self.name_of(sheet, area.unwrap_or_default())
        ))
    }

    /// Adds the parts of a new pivot table, still without content.
    fn add_parts(
        &mut self,
        sheet: usize,
        pivot: &mut Pivot,
        update: &mut Update,
    ) -> Result<(), String> {
        let package = &mut self.file.package;
        let cache = package.free_name("xl/pivotCache/pivotCacheDefinition", "xml");
        let mut doc = pivot_xml::new_cache();
        pivot_xml::set_source(&mut doc.root, &update.cache.source);
        package.add_part(&cache, CACHE_TYPE, doc.to_xml())?;
        let table = package.free_name("xl/pivotTables/pivotTable", "xml");
        package.add_part(&table, TABLE_TYPE, pivot_xml::new_table().to_xml())?;
        package.add_relationship(&table, "pivotCacheDefinition", &cache)?;
        let owner = self.file.sheets[sheet].part.clone();
        package.add_relationship(&owner, "pivotTable", &table)?;
        let workbook = self.file.workbook_part.clone();
        let link = package.add_relationship(&workbook, "pivotCacheDefinition", &cache)?;
        let id_name = self.relationship_attribute();
        self.workbook_changed = true;
        let root = &mut self.file.workbook.root;
        let list = root.ensure_ordered("pivotCaches", super::sheets::WORKBOOK_ORDER);
        let last = list.elements().filter_map(|e| e.index("cacheId")).max();
        let id = last.unwrap_or(0) as u32 + 1;
        let entry = element(list.prefix(), "pivotCache")
            .with("cacheId", id)
            .with(&id_name, link);
        list.push(entry);
        update.cache.id = id;
        update.cache.part.clone_from(&cache);
        let own = Arc::make_mut(&mut pivot.cache);
        own.id = id;
        own.part = cache;
        pivot.part = table;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn change_pivot(
        &mut self,
        name: &str,
        sheet: &Option<String>,
        new_name: Option<&str>,
        source: Option<&str>,
        wish: &Wish,
        overwrite: bool,
    ) -> Result<String, String> {
        let wanted = sheet.as_ref().map(|s| self.find_sheet(s)).transpose()?;
        let book = self.settled_book()?;
        let (sheet, old) = Self::find_pivot(&book, name, wanted)?;
        if let Some(reason) = &old.obstacle {
            return Err(format!("This pivot table cannot be changed here. {reason}"));
        }
        let source = source.map(|s| self.read_source(&book, s)).transpose()?;
        let mut name = old.name.clone();
        if let Some(new) = new_name.filter(|n| *n != old.name) {
            let taken: Vec<String> = book
                .sheets
                .iter()
                .flat_map(|s| s.pivots.iter())
                .filter(|p| p.part != old.part)
                .map(|p| p.name.clone())
                .collect();
            name = check_pivot_name(new, &taken)?;
            self.repoint_slicers(sheet, &old.name, sheet, &name)?;
        }
        let (area, gone) =
            self.revise_pivot(&book, (sheet, old), source, overwrite, wish, |p| {
                p.name.clone_from(&name);
            })?;
        let mut step = format!(
            "Changed the pivot table \"{name}\", which is now in {}.",
            self.name_of(sheet, area)
        );
        step.push_str(&without(&gone));
        Ok(step)
    }

    /// Changes a pivot table, first as `prepare` does and then as wished. Returns its new area and
    /// the fields it lost.
    pub fn revise_pivot(
        &mut self,
        book: &Workbook,
        (sheet, old): (usize, Arc<Pivot>),
        source: Option<Source>,
        overwrite: bool,
        wish: &Wish,
        prepare: impl FnOnce(&mut Pivot),
    ) -> Result<(Area, Vec<String>), String> {
        let mut update = self.load(book, &old.cache, source, false)?;
        update.drop_fields(wish)?;
        let (mut pivot, gone) = rebase(
            &old,
            Arc::new(update.cache.clone()),
            &update.origin,
            &update.moves(),
        );
        prepare(&mut pivot);
        apply(&mut pivot, wish)?;
        update.take_fields(&pivot);
        let job = Job {
            sheet,
            old: Some(old),
            new: pivot,
            renumbered: None,
        };
        let area = self.store(book, update, Some(job), overwrite)?;
        Ok((area.unwrap_or_default(), gone))
    }

    pub fn refresh_pivots(
        &mut self,
        name: Option<&str>,
        sheet: &Option<String>,
        overwrite: bool,
    ) -> Result<String, String> {
        let wanted = sheet.as_ref().map(|s| self.find_sheet(s)).transpose()?;
        let mut book = self.settled_book()?;
        let targets: Vec<Arc<Pivot>> = match name {
            Some(name) => vec![Self::find_pivot(&book, name, wanted)?.1],
            None => {
                let sheets = book.sheets.iter().enumerate();
                let sheets = sheets.filter(|(i, _)| wanted.is_none_or(|w| w == *i));
                sheets.flat_map(|(_, s)| s.pivots.iter().cloned()).collect()
            }
        };
        if targets.is_empty() {
            return Err("There are no pivot tables to refresh.".into());
        }
        let mut done: Vec<String> = Vec::new();
        let mut caches = HashSet::new();
        let mut notes = String::new();
        for pivot in targets {
            // Pivot tables with the same data are refreshed together, as in Excel.
            if !caches.insert(pivot.cache.part.clone()) {
                continue;
            }
            let own = |s: &Sheet| -> Vec<Arc<Pivot>> {
                let same = s.pivots.iter().filter(|p| p.cache.part == pivot.cache.part);
                same.cloned().collect()
            };
            let pivots: Vec<Arc<Pivot>> = book.sheets.iter().flat_map(own).collect();
            let reason = pivots.iter().find_map(|p| p.why_only_excel());
            let reason = reason.map(str::to_owned);
            if let Some(reason) = reason.or_else(|| pivot.cache.source.why_unread()) {
                if name.is_some() {
                    let help = if pivot.cache.source.is_outside() {
                        FROM_FILE
                    } else {
                        ""
                    };
                    return Err(format!(
                        "The pivot table \"{}\" cannot be refreshed here. {reason}{help}",
                        pivot.name
                    ));
                }
                notes.push_str(&format!(" \"{}\" keeps its values: {reason}", pivot.name));
                continue;
            }
            let update = self.load(&book, &pivot.cache, None, true).map_err(|e| {
                format!(
                    "The pivot table \"{}\" cannot be refreshed. {e}",
                    pivot.name
                )
            })?;
            for pivot in &pivots {
                let origin = &update.origin;
                let (_, gone) = rebase(pivot, pivot.cache.clone(), origin, &Vec::new());
                notes.push_str(&without(&gone));
            }
            self.store(&book, update, None, overwrite)?;
            done.extend(pivots.iter().map(|p| format!("\"{}\"", p.name)));
            // Another pivot table can summarize this one.
            book = self.settled_book()?;
        }
        let list = done.iter().take(20).cloned().collect::<Vec<_>>().join(", ");
        Ok(match done.len() {
            0 => format!("No pivot table was refreshed.{notes}"),
            1 => format!("Refreshed the pivot table {list}.{notes}"),
            count => format!("Refreshed {count} pivot tables: {list}.{notes}"),
        })
    }

    /// Refreshes a pivot table whose data is somewhere else with the rows of a file that was chosen
    /// for it. Where Excel reads the data stays as it is.
    pub fn refresh_from_file(
        &mut self,
        name: Option<&str>,
        sheet: &Option<String>,
        chosen: &Chosen,
        overwrite: bool,
    ) -> Result<String, String> {
        let wanted = sheet.as_ref().map(|s| self.find_sheet(s)).transpose()?;
        let book = self.settled_book()?;
        let file = chosen.file;
        let pivot = match name {
            Some(name) => Self::find_pivot(&book, name, wanted)?.1,
            None => {
                let sheets = book.sheets.iter().enumerate();
                let sheets = sheets.filter(|(i, _)| wanted.is_none_or(|w| w == *i));
                let own = sheets.flat_map(|(_, s)| s.pivots.iter());
                let mut own = own.filter(|p| p.cache.source.is_outside());
                let first = own.next().cloned();
                let first =
                    first.ok_or("No pivot table there has its data outside the workbook.")?;
                if own.any(|p| p.cache.part != first.cache.part) {
                    return Err(format!(
                        "Several pivot tables have their data outside the workbook. Say with \"name\" which one {file} is for."
                    ));
                }
                first
            }
        };
        if !pivot.cache.source.is_outside() {
            return Err(format!(
                "The data of the pivot table \"{}\" is in this workbook, so it is refreshed without a file.",
                pivot.name
            ));
        }
        let same = |p: &&Arc<Pivot>| p.cache.part == pivot.cache.part;
        let pivots: Vec<Arc<Pivot>> = book
            .sheets
            .iter()
            .flat_map(|s| s.pivots.iter().filter(same).cloned())
            .collect();
        if let Some(reason) = pivots.iter().find_map(|p| p.why_only_excel()) {
            return Err(format!(
                "The pivot table \"{}\" cannot be refreshed here. {reason}",
                pivot.name
            ));
        }
        let mut other = chosen.read()?;
        let source = outside::find_rows(&other, chosen.place, &pivot.cache.source, file)?;
        let (at, area) = source_area(&other, &source)?;
        outside::align_dates(&mut other, at, area, book.date1904);
        let rows = Cache {
            source,
            ..Cache::clone(&pivot.cache)
        };
        let mut update = Self::read_rows(&book, &pivot.cache, &rows, &other).map_err(|e| {
            format!(
                "The pivot table \"{}\" cannot be refreshed. {e}",
                pivot.name
            )
        })?;
        let has = |name: &str| {
            let stored = update.cache.fields.iter().filter(|f| f.is_stored);
            stored
                .into_iter()
                .any(|f| same_name(f.name.trim(), name.trim()))
        };
        let own: Vec<&Pivot> = pivots.iter().map(|p| &**p).collect();
        outside::check_fields(&own, has, file)?;
        update.cache.source.clone_from(&pivot.cache.source);
        let records = update.data.records;
        self.store(&book, update, None, overwrite)?;
        let names: Vec<String> = pivots
            .iter()
            .take(20)
            .map(|p| format!("\"{}\"", p.name))
            .collect();
        Ok(format!(
            "Refreshed {} with {records} rows of {file}.",
            names.join(", ")
        ))
    }

    pub fn delete_pivot(&mut self, name: &str, sheet: &Option<String>) -> Result<String, String> {
        let sheets = match sheet {
            Some(sheet) => vec![self.find_sheet(sheet)?],
            None => (0..self.file.sheets.len()).collect(),
        };
        let mut found = Vec::new();
        for sheet in sheets {
            let places = self.pivot_places(sheet)?;
            let own = places.iter().filter(|p| same_name(&p.name, name));
            found.extend(own.map(|p| (sheet, p.frame)));
        }
        let [(sheet, frame)] = found[..] else {
            return Err(if found.is_empty() {
                format!("There is no pivot table \"{name}\" there.")
            } else {
                format!(
                    "Several pivot tables have the name \"{name}\". Say which sheet with \"sheet\"."
                )
            });
        };
        self.delete_pivots(sheet, |f| f == frame)?;
        Ok(format!("Deleted the pivot table \"{name}\"."))
    }

    /// Writes a changed cache and all pivot tables that depend on the change. Returns the area of
    /// the pivot table in `job`.
    fn store(
        &mut self,
        book: &Workbook,
        mut update: Update,
        job: Option<Job>,
        overwrite: bool,
    ) -> Result<Option<Area>, String> {
        let is_shared = update.refreshed
            || update.cache.fields != update.old.fields
            || update.cache.calculated != update.old.calculated;
        let moves = update.moves();
        let own_part = job.as_ref().map(|j| j.new.part.clone());
        let mut jobs: Vec<Job> = job.into_iter().collect();
        let slicers = self.slicer_links()?;
        // Pivot tables that stay as they are, for the slicers that they share with others.
        let mut others = Vec::new();
        for (sheet, own) in book.sheets.iter().enumerate() {
            for pivot in &own.pivots {
                let is_other = Some(&pivot.part) != own_part.as_ref();
                if pivot.cache.part != update.cache.part || !is_other {
                    continue;
                }
                let changed = is_shared && pivot.obstacle.is_none();
                let mut new = if changed {
                    let cache = Arc::new(update.cache.clone());
                    rebase(pivot, cache, &update.origin, &moves).0
                } else {
                    Pivot::clone(pivot)
                };
                let follows = match jobs.first().filter(|_| own_part.is_some()) {
                    Some(own) => follow(&slicers, (own.sheet, &own.new), (sheet, &mut new))?,
                    None => false,
                };
                if changed || follows {
                    jobs.push(Job {
                        sheet,
                        new,
                        old: Some(pivot.clone()),
                        renumbered: None,
                    });
                } else {
                    others.push((sheet, new));
                }
            }
        }
        // Fields that a pivot table lists need a list in the cache as well.
        let mut lists = false;
        for index in 0..update.cache.fields.len() {
            let is_listed = jobs
                .iter()
                .any(|j| j.new.is_on_axis(index) || !j.new.fields[index].items.is_empty())
                || update
                    .cache
                    .fields
                    .iter()
                    .any(|f| matches!(&f.group, Some(g) if g.base == index));
            let field = &mut update.cache.fields[index];
            if is_listed && field.is_stored && !field.lists_items {
                field.lists_items = true;
                lists = true;
            }
        }
        let cache = Arc::new(update.cache.clone());
        let mut area = None;
        let areas: Vec<(usize, Frame)> = jobs
            .iter()
            .filter_map(|j| Some((j.sheet, j.old.as_ref()?.frame())))
            .collect();
        let mut done = Vec::with_capacity(jobs.len());
        for job in jobs {
            let mut new = job.new;
            new.cache = cache.clone();
            let layout = lay_out(&mut new, &update.data)?;
            place(&mut new, &layout)?;
            self.check_room(job.sheet, &new, &areas, overwrite)?;
            self.fill(job.sheet, job.old.as_deref(), &new, &layout)?;
            let (origin, moves) = match &job.renumbered {
                Some((origin, moves)) => (origin, moves),
                None => (&update.origin, &moves),
            };
            self.store_table(job.sheet, job.old.as_deref(), &new, origin, moves)?;
            done.push((job.sheet, new.clone()));
            if Some(&new.part) == own_part.as_ref() {
                area = Some(new.frame().whole());
            }
            self.pivots.remove(&job.sheet);
        }
        done.append(&mut others);
        self.sync_slicers(&slicers, &done, &update.data)?;
        if is_shared || lists || cache.records_part.is_none() {
            self.store_cache(&update)?;
        }
        Ok(area)
    }

    /// Refuses to cover cells that belong to something else.
    fn check_room(
        &mut self,
        sheet: usize,
        pivot: &Pivot,
        old: &[(usize, Frame)],
        overwrite: bool,
    ) -> Result<(), String> {
        let frame = pivot.frame();
        let whole = frame.whole();
        let name = &pivot.name;
        for other in self.pivot_places(sheet)?.iter() {
            if other.part != pivot.part
                && (frame.touches(other.frame.area)
                    || other.frame.page_area().is_some_and(|p| frame.touches(p)))
            {
                return Err(format!(
                    "The pivot table \"{name}\" would cover the pivot table \"{}\". Leave more room between them.",
                    other.name
                ));
            }
        }
        if let Some(table) = self
            .tables_at(sheet, whole)?
            .find(|t| frame.touches(t.area))
        {
            return Err(format!(
                "The pivot table \"{name}\" would cover the table \"{}\". Leave more room between them.",
                table.name
            ));
        }
        let is_old = |cell: Area| old.iter().any(|(s, f)| *s == sheet && f.touches(cell));
        let xml = self.xml(sheet)?;
        let mut taken: Vec<(u32, u32)> = Vec::new();
        for (row, col) in self.stored_cells(sheet, whole)? {
            let cell = Area::cell(row, col);
            let is_filled = xml.cell(row, col).is_some_and(|c| !c.children.is_empty());
            if is_filled && frame.touches(cell) && !is_old(cell) {
                taken.push((row, col));
            }
        }
        if let (Some((row, col)), false) = (taken.first(), overwrite) {
            return Err(format!(
                "The pivot table \"{name}\" needs the cells {whole}, and {} of them already have something in them, such as {}. {HOW_TO_REPLACE}",
                taken.len(),
                cell_name(*row, *col)
            ));
        }
        for (row, col) in taken {
            self.set_cell(sheet, row, col, super::cells::Content::Empty)?;
        }
        let old = old.iter().filter(|o| o.0 == sheet).map(|o| Some(o.1.area));
        let areas = [Some(frame.area), frame.page_area()].into_iter().chain(old);
        for area in areas.flatten() {
            self.remove_merges(sheet, area)?;
        }
        Ok(())
    }

    /// Puts the values and labels into the cells. Lines that stay keep the look they had, also when
    /// they are at another place now.
    fn fill(
        &mut self,
        sheet: usize,
        old: Option<&Pivot>,
        new: &Pivot,
        layout: &Layout,
    ) -> Result<(), String> {
        let mut looks: HashMap<Spot, u32> = HashMap::new();
        if let Some(old) = old {
            let keys = Keys::new(old);
            for (row, col) in self.stored_cells(sheet, old.area)? {
                let style = self.style_of(sheet, row, col)?;
                let place = (row - old.area.top, col - old.area.left);
                if let Some((spot, any)) = spots(old, &keys, place.0, place.1) {
                    looks.insert(spot, style);
                    if let Some(any) = any {
                        looks.entry(any).or_insert(style);
                    }
                }
            }
            for (page, (row, col)) in old.pages.iter().zip(old.page_cells()) {
                for right in 0..2 {
                    let style = self.style_of(sheet, row, col + right)?;
                    let name = old.cache.fields[page.field].name.to_string();
                    looks.insert(Spot::Page(name, right == 1), style);
                }
            }
        }
        let keys = Keys::new(new);
        let mut cells: Vec<(u32, u32, &Placed, u32)> = Vec::with_capacity(layout.cells.len());
        for cell in &layout.cells {
            let spot = spots(new, &keys, cell.row, cell.col);
            let base =
                spot.and_then(|(spot, any)| looks.get(&spot).or_else(|| looks.get(&any?)).copied());
            let place = (new.area.top + cell.row, new.area.left + cell.col);
            cells.push((place.0, place.1, cell, base.unwrap_or(0)));
        }
        for ((page, pair), (row, col)) in new.pages.iter().zip(&layout.pages).zip(new.page_cells())
        {
            let name = new.cache.fields[page.field].name.to_string();
            for (cell, right) in [(&pair.0, 0), (&pair.1, 1)] {
                let spot = Spot::Page(name.clone(), right == 1);
                let base = looks.get(&spot).copied().unwrap_or(0);
                cells.push((row, col + right, cell, base));
            }
        }
        let kept: HashSet<(u32, u32)> = cells.iter().map(|c| (c.0, c.1)).collect();
        if let Some(old) = old {
            self.vacate(sheet, old.frame(), Some(&kept))?;
        }
        let merges: Vec<Area> = layout
            .merges
            .iter()
            .filter_map(|m| {
                let corner = (new.area.top + m.top, new.area.left + m.left);
                area_at(corner, m.rows(), m.cols())
            })
            .collect();
        let merged: HashSet<(u32, u32)> = merges.iter().map(|m| (m.top, m.left)).collect();
        let was_merged = old.is_some_and(|o| o.merge_labels);
        let mut styles = HashMap::new();
        for (row, col, cell, base) in cells {
            // Labels of merged cells stand in the middle, and go back when they no longer are.
            let is_label = matches!(cell.role, Role::RowLabel { .. } | Role::ColumnLabel);
            let is_merged = merged.contains(&(row, col));
            let centers = (is_label && (is_merged || was_merged)).then_some(is_merged);
            let key = (base, cell.format.clone(), cell.role, centers);
            let style = match styles.get(&key) {
                Some(style) => *style,
                None => {
                    let style = self.pivot_style(new, base, cell, centers)?;
                    styles.insert(key, style);
                    style
                }
            };
            self.put_value(sheet, (row, col), &cell.value, style)?;
        }
        for area in merges {
            self.add_merge(sheet, area)?;
        }
        let areas = [Some(new.area), new.page_area()];
        for area in areas.into_iter().flatten() {
            self.touch(sheet, area);
            if new.fits_columns && !new.is_empty() {
                self.fit.push((sheet, area));
            }
        }
        Ok(())
    }

    fn pivot_style(
        &mut self,
        pivot: &Pivot,
        base: u32,
        cell: &Placed,
        centers: Option<bool>,
    ) -> Result<u32, String> {
        let mut patch = StylePatch {
            number_format: cell.format.as_ref().map(ToString::to_string),
            ..StylePatch::default()
        };
        if let Some(centers) = centers {
            (patch.horizontal, patch.vertical) = if centers {
                (Some(HAlign::Center), Some(VAlign::Center))
            } else {
                (Some(HAlign::General), Some(VAlign::Bottom))
            };
        }
        if let Role::RowLabel { indent } = cell.role
            && pivot.compact
        {
            // Numbers and dates stand at the left like the other labels.
            patch.horizontal = Some(HAlign::Left);
            patch.indent = Some(indent.min(250) as u8);
        }
        let style = if patch == StylePatch::default() {
            base
        } else {
            self.styles().patched(base, &patch)?
        };
        let is_heading = cell.role == Role::Heading;
        Ok(self.styles().with_pivot_button(style, is_heading))
    }

    /// Writes a value that a pivot table worked out.
    fn put_value(
        &mut self,
        sheet: usize,
        (row, col): (u32, u32),
        value: &Value,
        style: u32,
    ) -> Result<(), String> {
        let (kind, text) = match value {
            Value::Empty => (None, None),
            Value::Number(v) => (None, Some(super::format_number(*v))),
            Value::Text(text) => (Some("s"), Some(self.string_index(text).to_string())),
            Value::Bool(v) => (Some("b"), Some(u8::from(*v).to_string())),
            Value::Error(error) => (Some("e"), Some(error.as_str().to_owned())),
        };
        let xml = self.xml_mut(sheet)?;
        let prefix = xml.prefix().to_owned();
        let mut e = element(&prefix, "c").with("r", cell_name(row, col));
        if style > 0 {
            e.set_attr("s", &style.to_string());
        }
        if let Some(kind) = kind {
            e.set_attr("t", kind);
        }
        if let Some(text) = text {
            e.push(text_element(format!("{prefix}v"), &text));
        } else if style == 0 {
            xml.remove_cell(row, col);
            return Ok(());
        }
        xml.set_cell(row, col, e);
        Ok(())
    }

    fn store_table(
        &mut self,
        sheet: usize,
        old: Option<&Pivot>,
        new: &Pivot,
        origin: &[Option<usize>],
        moves: &Moves,
    ) -> Result<(), String> {
        let mut doc = self.document(&new.part)?;
        let changes = old.map(|old| Changes {
            old,
            origin,
            moved: moves,
        });
        let dropped = pivot_xml::table(&mut doc, new, changes.as_ref(), self.styles());
        self.file.package.set(&new.part, doc.to_xml());
        if dropped.is_empty() {
            return Ok(());
        }
        // Rules that no longer belong to the pivot table stay as rules of their cells.
        let root = &mut self.xml_mut(sheet)?.doc.root;
        for rules in root.elements_mut() {
            let is_own = rules.local() == "conditionalFormatting"
                && rules
                    .elements()
                    .any(|r| r.attr("priority").is_some_and(|p| dropped.contains(&p)));
            if is_own {
                rules.remove_attr("pivot");
            }
        }
        Ok(())
    }

    fn store_cache(&mut self, update: &Update) -> Result<(), String> {
        let cache = &update.cache;
        let date1904 = self.file.date1904();
        let mut doc = self.document(&cache.part)?;
        if update.refreshed {
            pivot_xml::set_source(&mut doc.root, &cache.source);
            doc.root.set_attr("refreshedBy", "Cowork");
            let now = super::format_number(now_serial(false));
            doc.root.set_attr("refreshedDate", &now);
        }
        let (data, origin) = (&update.data, &update.origin);
        pivot_xml::cache(&mut doc, cache, data, origin, date1904, self.styles());
        let limit =
            crate::zip_guard::max_workbook_part_bytes("xl/pivotCache/pivotCacheRecords1.xml");
        let package = &mut self.file.package;
        let known = package
            .relationships(&cache.part)?
            .into_iter()
            .find(|l| l.kind == "pivotCacheRecords");
        match pivot_xml::records(cache, data, date1904, limit) {
            Some(xml) => match known {
                Some(link) => package.set(&link.target, xml),
                None => {
                    let part = package.free_name("xl/pivotCache/pivotCacheRecords", "xml");
                    package.add_part(&part, RECORDS_TYPE, xml)?;
                    let id = package.add_relationship(&cache.part, "pivotCacheRecords", &part)?;
                    let relationships = crate::sheets::package::RELATIONSHIPS;
                    doc.root.set_attr("xmlns:r", relationships);
                    doc.root.set_attr("r:id", &id);
                }
            },
            None if cache.source.is_outside() => {
                return Err("The data of the pivot table is too large to keep in the file.".into());
            }
            None => {
                // Without its own copy, the pivot table reads the source again when it changes.
                if let Some(link) = known {
                    package.remove_relationship(&cache.part, &link.id)?;
                    package.remove(&link.target);
                }
                let name = doc
                    .root
                    .attrs()
                    .find(|a| a.0.ends_with(":id"))
                    .map(|a| a.0.to_owned());
                if let Some(name) = name {
                    doc.root.remove_attr(&name);
                }
                doc.root.set_attr("saveData", "0");
            }
        }
        package.set(&cache.part, doc.to_xml());
        Ok(())
    }
}

/// Gives a pivot table its cells. It stays where it is, unless its filters need more room above.
fn place(pivot: &mut Pivot, layout: &Layout) -> Result<(), String> {
    let top = pivot.area.top.max(pivot.rows_above());
    let area = area_at((top, pivot.area.left), layout.rows, layout.cols);
    let pages_fit = |p: &Pivot| p.page_area().is_none_or(|a| a.right < MAX_COLS);
    pivot.area = area.ok_or("The pivot table would run past the edge of the sheet.")?;
    if !pages_fit(pivot) {
        return Err("The filters would run past the edge of the sheet.".into());
    }
    Ok(())
}

fn check_pivot_name(name: &str, taken: &[String]) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(format!(
            "The name of a pivot table has 1 to {MAX_NAME} characters."
        ));
    }
    if taken.iter().any(|t| same_name(t, name)) {
        return Err(format!("There already is a pivot table \"{name}\"."));
    }
    Ok(name.to_owned())
}

/// Says which fields a pivot table lost.
fn without(gone: &[String]) -> String {
    if gone.is_empty() {
        return String::new();
    }
    let names: Vec<String> = gone.iter().map(|n| format!("\"{n}\"")).collect();
    format!(
        " The data no longer has {}, so the pivot table goes on without it.",
        names.join(", ")
    )
}
