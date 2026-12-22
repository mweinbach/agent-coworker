//! The workbook that a macro reads and changes, and the operations that make the same changes to
//! the file.
//!
//! Values and looks go into the workbook in memory at once and are written down as operations
//! later, many cells in one. Everything else is an operation that is applied to the file in memory,
//! which is then read again.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};

use serde_json::{Map, Value as Json, json};

use super::fault::{Fault, Res};
use crate::sheets::edit::live::{LiveEdit, restyled};
use crate::sheets::edit::{MAX_OPS, full_name};
use crate::sheets::formula::rewrite::{Shift, copy_shift, structure_shift};
use crate::sheets::formula::{ArrayNeed, Scope, array_need, parse, recalculate};
use crate::sheets::input::{Input, parse_typed};
use crate::sheets::model::{
    Area, Cell, ColumnSpan, MAX_COLS, MAX_ROWS, Sheet, Table, Value, Workbook, cell_name,
};
use crate::sheets::numfmt::NumberFormat;
use crate::sheets::xml::Element;

/// Cells that one statement may write.
pub const MAX_WRITE: u64 = 1_000_000;
/// Cells that the macro may add in all.
const MAX_NEW_CELLS: usize = 3_000_000;
/// Areas whose looks are changed cell by cell. Larger ones go through the file.
const MAX_LOOK: u64 = 200_000;
const MAX_CHARS: usize = 32_767;

/// The areas of a range. They move when rows or columns are added before them.
pub type Areas = Rc<RefCell<Vec<Area>>>;
type WeakAreas = Weak<RefCell<Vec<Area>>>;

pub struct Book<'a> {
    bytes: &'a [u8],
    file: LiveEdit<'a>,
    pub model: Workbook,
    /// A number for each sheet that stays the same when sheets move.
    ids: Vec<u32>,
    next_id: u32,
    log: Vec<Json>,
    /// How many operations the file has seen.
    applied: usize,
    /// Whether the file has seen some that the workbook in memory has not.
    is_behind: bool,
    /// Written cells that are not in the log yet, by sheet, row, and column.
    cells: BTreeMap<(u32, u32, u32), Json>,
    /// Looks that are not in the log yet.
    looks: Vec<(u32, Area, Map<String, Json>)>,
    /// What changed since the formulas were calculated.
    stale: Vec<(usize, Area)>,
    /// Formulas that the macro wrote since then.
    typed: Vec<(usize, u32, u32)>,
    has_formulas: bool,
    /// Whether a formula may fill more or fewer cells when it is calculated.
    has_spills: bool,
    /// Areas that one formula fills, by the place of their sheet.
    arrays: Vec<(usize, Area)>,
    styles: HashMap<(u32, String, [bool; 4]), u32>,
    /// The areas of all ranges with their sheets, and how many there may be before those that are
    /// gone are taken out.
    ranges: (Vec<(u32, WeakAreas)>, usize),
    new_cells: usize,
    /// The protected sheets that this macro, or one before it, may change all the same.
    pub(super) trusted: Vec<u32>,
    /// The cells that got new contents, by sheet, while events want to know about them.
    touched: Option<Vec<(u32, Area)>>,
    /// How many cells were written.
    writes: u64,
}

/// What macros remember of a workbook while its file is changed and opened again.
#[derive(Default)]
pub struct Known {
    /// The number, the part, and the name of each sheet.
    sheets: Vec<(u32, String, String)>,
    next_id: u32,
    ranges: Vec<(u32, WeakAreas)>,
    trusted: Vec<u32>,
}

/// More changed places than this are taken as one large one.
const MAX_TOUCHED: usize = 1_000;

fn failed(text: String) -> Box<Fault> {
    Fault::excel(text)
}

impl<'a> Book<'a> {
    pub fn open(bytes: &'a [u8], known: Known) -> Result<Self, String> {
        let mut file = LiveEdit::open(bytes)?;
        let model = file.read()?;
        let (ids, next_id) = known.number(&model);
        let limit = (known.ranges.len() * 2).max(1024);
        let mut book = Self {
            bytes,
            file,
            next_id,
            ids,
            model,
            log: Vec::new(),
            applied: 0,
            is_behind: false,
            cells: BTreeMap::new(),
            looks: Vec::new(),
            stale: Vec::new(),
            typed: Vec::new(),
            has_formulas: false,
            has_spills: false,
            arrays: Vec::new(),
            styles: HashMap::new(),
            ranges: (known.ranges, limit),
            new_cells: 0,
            trusted: known.trusted,
            touched: None,
            writes: 0,
        };
        book.scan();
        Ok(book)
    }

    /// What the next book of the same workbook has to know.
    pub fn known(&mut self) -> Known {
        let sheets = self.ids.iter().zip(&self.model.sheets);
        Known {
            sheets: sheets
                .map(|(id, s)| (*id, s.part.clone(), s.name.clone()))
                .collect(),
            next_id: self.next_id,
            ranges: std::mem::take(&mut self.ranges.0),
            trusted: std::mem::take(&mut self.trusted),
        }
    }

    /// Another value after every change of cells.
    pub fn stamp(&self) -> (usize, u64) {
        (self.log.len(), self.writes)
    }

    /// Whether anything was changed, so that the file is not the same any more.
    pub fn is_changed(&self) -> bool {
        !self.log.is_empty() || !self.cells.is_empty() || !self.looks.is_empty()
    }

    /// Starts or stops to keep the cells that change.
    pub fn track(&mut self, is_on: bool) {
        self.touched = is_on.then(Vec::new);
    }

    /// The cells that changed since the last time, or none while nobody asked for them.
    pub fn take_touched(&mut self) -> Vec<(u32, Area)> {
        self.touched
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub fn has_touched(&self) -> bool {
        self.touched.as_ref().is_some_and(|t| !t.is_empty())
    }

    /// Keeps cells that change. Those next to each other become one area.
    fn remember_touched(&mut self, id: u32, area: Area) {
        let Some(touched) = &mut self.touched else {
            return;
        };
        let is_full = touched.len() >= MAX_TOUCHED;
        if let Some((sheet, last)) = touched.last_mut()
            && *sheet == id
        {
            let joined = last.union(area);
            if is_full || joined.cells() <= last.cells() + area.cells() {
                *last = joined;
                // Whole rows that are complete are joined too.
                if let [.., (sheet_before, before), (_, last)] = touched.as_mut_slice()
                    && *sheet_before == id
                    && before.union(*last).cells() == before.cells() + last.cells()
                {
                    *before = before.union(*last);
                    touched.pop();
                }
                return;
            }
        }
        touched.push((id, area));
    }

    /// The same for an operation. It is asked before the operation is applied, while its sheet
    /// still has its name.
    fn remember_operation(&mut self, op: &Json) {
        if self.touched.is_none() {
            return;
        }
        for (sheet, area) in super::changes::changed_cells(op) {
            let index = sheet.and_then(|name| self.model.sheet_index(&name));
            if let Some(index) = index {
                self.remember_touched(self.ids[index], area);
            }
        }
    }

    pub fn id(&self, index: usize) -> u32 {
        self.ids[index]
    }

    /// The place of a sheet, which can have been deleted.
    pub fn index(&self, id: u32) -> Res<usize> {
        let place = self.ids.iter().position(|i| *i == id);
        place.ok_or_else(|| Fault::with(424, "The sheet was deleted."))
    }

    pub fn sheet(&self, id: u32) -> Res<&Sheet> {
        self.index(id).map(|i| &self.model.sheets[i])
    }

    pub fn name(&self, id: u32, area: Area) -> Res<String> {
        Ok(full_name(&self.sheet(id)?.name, area))
    }

    /// Areas of a range that follow rows and columns that are added or removed.
    pub fn areas(&mut self, sheet: u32, areas: Vec<Area>) -> Areas {
        let areas = Rc::new(RefCell::new(areas));
        let (ranges, limit) = &mut self.ranges;
        if ranges.len() >= *limit {
            ranges.retain(|r| r.1.strong_count() > 0);
            *limit = (ranges.len() * 2).max(1024);
        }
        ranges.push((sheet, Rc::downgrade(&areas)));
        areas
    }

    /// Looks for formulas, and for those that fill several cells.
    fn scan(&mut self) {
        (self.has_formulas, self.has_spills) = (false, false);
        self.arrays.clear();
        for (i, sheet) in self.model.sheets.iter().enumerate() {
            for (_, cell) in sheet.rows.values().flat_map(|r| &r.cells) {
                self.has_formulas |= cell.formula.is_some();
                self.has_spills |= cell.extra.as_ref().is_some_and(|e| e.spills);
                self.arrays
                    .extend(cell.array().filter(|a| a.cells() > 1).map(|a| (i, a)));
            }
        }
    }

    pub fn write(&mut self, id: u32, row: u32, col: u32, input: Written) -> Res<()> {
        let index = self.index(id)?;
        let date1904 = self.model.date1904;
        let sheet = &self.model.sheets[index];
        // Only the first cell of merged cells holds something.
        if sheet
            .merge_at(row, col)
            .is_some_and(|m| (m.top, m.left) != (row, col))
        {
            return Ok(());
        }
        self.guard_cells(index, Area::cell(row, col))?;
        let old = sheet.cell(row, col);
        if old.is_none() {
            self.new_cells += 1;
            if self.new_cells > MAX_NEW_CELLS {
                return Err(Fault::limit("The macro fills too many cells."));
            }
        }
        if self
            .arrays
            .iter()
            .any(|(sheet, area)| *sheet == index && area.contains(row, col))
        {
            self.release(id, row, col)?;
        }
        let style = self.model.sheets[index].style_at(row, col);
        let format = self.model.style(style).number_format.clone();
        let (value, formula, new_format, json) = match input {
            Written::Empty => (Value::Empty, None, None, Json::Null),
            Written::Number(v, format) => (Value::Number(v), None, format, json!(v)),
            Written::Bool(v) => (Value::Bool(v), None, None, json!(v)),
            Written::Text(text) => (
                Value::text(&text),
                None,
                None,
                Json::String(format!("'{text}")),
            ),
            Written::Typed(text) => {
                if text.chars().count() > MAX_CHARS {
                    return Err(failed(format!(
                        "A cell can hold at most {MAX_CHARS} characters."
                    )));
                }
                match parse_typed(&text, &format, date1904) {
                    Input::Empty => (Value::Empty, None, None, Json::Null),
                    Input::Formula(formula) => {
                        parse::parse(&formula).map_err(|e| {
                            failed(format!("The formula ={formula} cannot be used. {e}"))
                        })?;
                        let json = Json::String(format!("={formula}"));
                        (Value::Empty, Some(formula), None, json)
                    }
                    Input::Value(value, format) => {
                        let json = match &value {
                            Value::Number(v) => json!(v),
                            Value::Bool(v) => json!(v),
                            _ => Json::String(text.clone()),
                        };
                        (value, None, format.map(|f| f.to_string()), json)
                    }
                    Input::Text(text) => (
                        Value::text(&text),
                        None,
                        None,
                        Json::String(format!("'{text}")),
                    ),
                }
            }
        };
        let is_general = NumberFormat::cached(&format).is_general();
        let is_formula = formula.is_some();
        let sheet = &mut self.model.sheets[index];
        let cell = sheet.cell_mut(row, col);
        *cell = Cell {
            value,
            style,
            formula: formula.map(Into::into),
            extra: None,
        };
        if is_formula {
            self.typed.push((index, row, col));
            self.has_formulas = true;
        }
        self.touch(index, Area::cell(row, col));
        self.remember_touched(id, Area::cell(row, col));
        self.writes += 1;
        self.cells.insert((id, row, col), json);
        if let Some(format) = new_format.filter(|_| is_general) {
            let look = Map::from_iter([("number_format".to_owned(), Json::String(format))]);
            self.look(id, Area::cell(row, col), look)?;
        }
        Ok(())
    }

    /// Lets the file take apart a formula that fills several cells before one of them is written.
    fn release(&mut self, id: u32, row: u32, col: u32) -> Res<()> {
        let op = json!({"op": "clear", "range": self.name(id, Area::cell(row, col))?, "what": "contents"});
        self.apply(op)
    }

    fn touch(&mut self, sheet: usize, area: Area) {
        if let Some((last_sheet, last)) = self.stale.last_mut()
            && *last_sheet == sheet
        {
            let below =
                last.left == area.left && last.right == area.right && area.top == last.bottom + 1;
            let beside =
                last.top == area.top && last.bottom == area.bottom && area.left == last.right + 1;
            if below || beside || last.covers(area) || area.covers(*last) {
                *last = last.union(area);
                return;
            }
        }
        self.stale.push((sheet, area));
    }

    /// Brings the values of formulas up to date.
    pub fn calculate(&mut self) {
        if self.stale.is_empty() && self.typed.is_empty() {
            return;
        }
        let typed = std::mem::take(&mut self.typed);
        let has_typed = !typed.is_empty();
        for (sheet, row, col) in typed {
            let formula = self.model.sheets[sheet]
                .cell(row, col)
                .and_then(|c| c.formula.clone());
            let Some(formula) = formula else { continue };
            if array_need(&self.model, (sheet, row, col), &formula) != ArrayNeed::No {
                let extra = self.model.sheets[sheet].cell_mut(row, col).extra_mut();
                extra.array = Some(Area::cell(row, col));
                extra.spills = true;
            }
        }
        let stale = std::mem::take(&mut self.stale);
        recalculate(&mut self.model, Scope::Changed(&stale));
        if has_typed {
            self.scan();
        }
    }

    /// The area that one formula fills together with a cell, and whether it grows with the result.
    pub fn array_at(&mut self, id: u32, row: u32, col: u32) -> Res<Option<(Area, bool)>> {
        self.calculate();
        let index = self.index(id)?;
        let sheet = &self.model.sheets[index];
        let own = sheet.cell(row, col).and_then(Cell::array);
        let around = || {
            let mut arrays = self.arrays.iter();
            arrays
                .find(|a| a.0 == index && a.1.contains(row, col))
                .map(|a| a.1)
        };
        Ok(own.or_else(around).map(|area| {
            let first = sheet.cell(area.top, area.left);
            let extra = first.and_then(|c| c.extra.as_ref());
            (area, extra.is_some_and(|e| e.spills))
        }))
    }

    /// A cell with its current value.
    pub fn cell(&mut self, id: u32, row: u32, col: u32) -> Res<Option<&Cell>> {
        let index = self.index(id)?;
        if !self.stale.is_empty() {
            let cell = self.model.sheets[index].cell(row, col);
            // A cell without a formula can still be filled by one next to it.
            let can_be_filled = self.has_spills || !self.typed.is_empty();
            let is_formula = cell.is_some_and(|c| c.formula.is_some());
            let is_empty = cell.is_none_or(|c| c.value.is_empty());
            if is_formula || (is_empty && can_be_filled) {
                self.calculate();
            }
        }
        Ok(self.model.sheets[index].cell(row, col))
    }

    /// Changes the looks of an area, with the keys of the "format" operation.
    pub fn look(&mut self, id: u32, area: Area, look: Map<String, Json>) -> Res<()> {
        let index = self.index(id)?;
        self.guard_part(id, "format_cells")?;
        let is_large = area.cells() > MAX_LOOK;
        let is_text = look
            .get("number_format")
            .and_then(Json::as_str)
            .is_some_and(|f| NumberFormat::cached(f).is_text());
        if is_text {
            // A formula in a cell for text is text, so formulas from before have to go first.
            self.flush();
        }
        if is_large {
            let mut op = look;
            op.insert("op".into(), "format".into());
            op.insert("range".into(), self.name(id, area)?.into());
            return self.apply(Json::Object(op));
        }
        let json = Json::Object(look.clone());
        let key = json.to_string();
        for row in area.top..=area.bottom {
            for col in area.left..=area.right {
                let edges = [
                    row == area.top,
                    row == area.bottom,
                    col == area.left,
                    col == area.right,
                ];
                let old = self.model.sheets[index].style_at(row, col);
                let cache = (old, key.clone(), edges);
                let style = match self.styles.get(&cache) {
                    Some(style) => *style,
                    None => {
                        let new = restyled(self.model.style(old), &json, edges).map_err(failed)?;
                        let known = self.model.styles.iter().position(|s| *s == new);
                        let style = known.unwrap_or_else(|| {
                            self.model.styles.push(new);
                            self.model.styles.len() - 1
                        }) as u32;
                        self.styles.insert(cache, style);
                        style
                    }
                };
                self.model.sheets[index].cell_mut(row, col).style = style;
            }
        }
        self.remember_look(id, area, look);
        Ok(())
    }

    fn remember_look(&mut self, id: u32, area: Area, look: Map<String, Json>) {
        let has_borders = look.contains_key("borders");
        if let Some((sheet, last, known)) = self.looks.last_mut()
            && (*sheet, *last) == (id, area)
            && !(has_borders && known.contains_key("borders"))
        {
            known.extend(look);
            return;
        }
        // Loops give cell after cell the same look, which is one look for all of them.
        if self.looks.len() >= 2 {
            let (sheet, last, known) = &self.looks[self.looks.len() - 1];
            let (sheet_before, before, known_before) = &self.looks[self.looks.len() - 2];
            let is_beside = (last.left == before.left
                && last.right == before.right
                && last.top == before.bottom + 1)
                || (last.top == before.top
                    && last.bottom == before.bottom
                    && last.left == before.right + 1);
            if sheet == sheet_before
                && known == known_before
                && is_beside
                && !known.contains_key("borders")
            {
                let joined = before.union(*last);
                self.looks.pop();
                if let Some(entry) = self.looks.last_mut() {
                    entry.1 = joined;
                }
            }
        }
        self.looks.push((id, area, look));
    }

    /// Writes down the values and looks that are only in the workbook in memory so far.
    fn flush(&mut self) {
        for (id, area, look) in std::mem::take(&mut self.looks) {
            // A sheet that is gone needs no looks.
            let Ok(range) = self.name(id, area) else {
                continue;
            };
            let mut op = look;
            op.insert("op".into(), "format".into());
            op.insert("range".into(), range.into());
            self.log.push(Json::Object(op));
        }
        let cells = std::mem::take(&mut self.cells);
        let mut cells = cells.into_iter().peekable();
        let mut single: BTreeMap<u32, Map<String, Json>> = BTreeMap::new();
        let mut block: Option<Block> = None;
        let mut blocks = Vec::new();
        while let Some(((id, row, col), json)) = cells.next() {
            let mut run = vec![json];
            while let Some((_, json)) =
                cells.next_if(|((i, r, c), _)| (*i, *r, *c) == (id, row, col + run.len() as u32))
            {
                run.push(json);
            }
            match &mut block {
                Some(b) if b.follows(id, row, col, run.len()) => b.rows.push(run),
                _ => {
                    blocks.extend(block.take());
                    block = Some(Block {
                        id,
                        row,
                        col,
                        rows: vec![run],
                    });
                }
            }
        }
        blocks.extend(block);
        for block in blocks {
            let Ok(sheet) = self.sheet(block.id) else {
                continue;
            };
            if block.rows.len() * block.rows[0].len() < 4 {
                let single = single.entry(block.id).or_default();
                for (r, row) in block.rows.into_iter().enumerate() {
                    for (c, json) in row.into_iter().enumerate() {
                        single.insert(cell_name(block.row + r as u32, block.col + c as u32), json);
                    }
                }
                continue;
            }
            let range = full_name(&sheet.name, Area::cell(block.row, block.col));
            self.log
                .push(json!({"op": "set", "range": range, "values": block.rows, "as_typed": true}));
        }
        for (id, cells) in single {
            let Ok(sheet) = self.sheet(id) else { continue };
            let sheet = sheet.name.clone();
            self.log
                .push(json!({"op": "set", "sheet": sheet, "cells": cells, "as_typed": true}));
        }
    }

    /// Applies the operations in the log that the file has not seen.
    fn catch_up(&mut self) -> Res<()> {
        self.flush();
        while self.applied < self.log.len() {
            let op = &self.log[self.applied];
            if !op.is_null()
                && let Err(error) = self.file.apply(op)
            {
                self.reopen()?;
                return Err(failed(error));
            }
            self.applied += 1;
        }
        if self.log.len() > MAX_OPS {
            return Err(Fault::limit("The macro makes too many changes."));
        }
        Ok(())
    }

    fn reopen(&mut self) -> Res<()> {
        self.file = LiveEdit::open(self.bytes).map_err(failed)?;
        self.applied = 0;
        Ok(())
    }

    /// Applies an operation to the file and reads the workbook again.
    pub fn apply(&mut self, op: Json) -> Res<()> {
        self.guard(&op)?;
        self.catch_up()?;
        if let Err(error) = self.file.apply(&op) {
            self.reopen()?;
            return Err(failed(error));
        }
        self.remember_operation(&op);
        self.log.push(op);
        self.applied = self.log.len();
        self.reload()?;
        // The numbers of new sheets are given by the caller.
        while self.ids.len() < self.model.sheets.len() {
            self.ids.push(self.next_id);
            self.next_id += 1;
        }
        Ok(())
    }

    /// Applies an operation to the file only. The workbook is read again when something asks for
    /// what the operation changed, as charts are given one look after the other.
    pub fn apply_behind(&mut self, op: Json) -> Res<()> {
        self.guard(&op)?;
        self.catch_up()?;
        if let Err(error) = self.file.apply(&op) {
            self.reopen()?;
            return Err(failed(error));
        }
        self.log.push(op);
        self.applied = self.log.len();
        self.is_behind = true;
        Ok(())
    }

    /// Everything that the file says about a chart.
    pub fn chart(&mut self, id: u32, name: &str, nth: usize) -> Res<Element> {
        self.catch_up()?;
        let index = self.index(id)?;
        self.file.chart(index, name, nth).map_err(failed)
    }

    /// Writes an operation down whose effect is not in the workbook in memory, and gives its place.
    /// It must not depend on values or looks that are written later.
    pub fn note(&mut self, op: Json) -> usize {
        self.log.push(op);
        self.log.len() - 1
    }

    /// Changes an operation in the log.
    pub fn revise(&mut self, at: usize, change: impl FnOnce(&mut Json)) -> Res<()> {
        change(&mut self.log[at]);
        if at < self.applied {
            self.reopen()?;
        }
        Ok(())
    }

    /// The operation at a place in the log.
    pub fn logged(&self, at: usize) -> &Json {
        &self.log[at]
    }

    /// The place of the last operation, when it can still be changed at no cost.
    pub fn last_logged(&self) -> Option<usize> {
        self.log
            .len()
            .checked_sub(1)
            .filter(|at| *at >= self.applied)
    }

    /// Whether an operation is only written down so far.
    pub fn is_waiting(&self, at: usize) -> bool {
        at >= self.applied
    }

    /// The places of all operations that fit.
    pub fn all_logged(&self, fits: impl Fn(&Json) -> bool) -> Vec<usize> {
        self.log
            .iter()
            .enumerate()
            .filter(|(_, op)| fits(op))
            .map(|(i, _)| i)
            .collect()
    }

    /// Reads the workbook again after operations that were only written down.
    pub fn refresh(&mut self) -> Res<()> {
        let is_known = self.applied == self.log.len() && !self.is_behind;
        if is_known && self.cells.is_empty() && self.looks.is_empty() {
            return Ok(());
        }
        self.catch_up()?;
        self.reload()
    }

    /// The same, but only when names or tables may have been added that way.
    pub fn refresh_for_names(&mut self) -> Res<()> {
        let is_new = |op: &Json| {
            matches!(
                op["op"].as_str(),
                Some("add_table" | "define_name" | "resize_table")
            )
        };
        if self.log[self.applied..].iter().any(is_new) {
            self.refresh()
        } else {
            Ok(())
        }
    }

    fn reload(&mut self) -> Res<()> {
        self.model = self.file.read().map_err(failed)?;
        self.is_behind = false;
        self.stale.clear();
        self.typed.clear();
        self.styles.clear();
        self.scan();
        Ok(())
    }

    /// All operations, after making sure that they can be applied.
    pub fn finish(&mut self) -> Res<Vec<Json>> {
        self.catch_up()?;
        let ops = self.log.iter().filter(|op| !op.is_null());
        let ops: Vec<Json> = ops.cloned().collect();
        if ops.len() > MAX_OPS {
            return Err(Fault::limit("The macro makes too many changes."));
        }
        Ok(ops)
    }

    /// Adds or removes whole rows or columns.
    pub fn shift(&mut self, id: u32, shift: Shift) -> Res<()> {
        let sheet = self.sheet(id)?.name.clone();
        let name = match (shift.delete, shift.columns) {
            (false, false) => "insert_rows",
            (false, true) => "insert_columns",
            (true, false) => "delete_rows",
            (true, true) => "delete_columns",
        };
        let op = json!({"op": name, "sheet": sheet, "at": shift.at + 1, "count": shift.count});
        if self.can_shift_here(id, shift)? {
            self.guard(&op)?;
            self.flush();
            self.remember_operation(&op);
            self.log.push(op);
            self.shift_here(id, shift)?;
        } else {
            self.apply(op)?;
        }
        for (sheet, areas) in &self.ranges.0 {
            if *sheet == id
                && let Some(areas) = areas.upgrade()
            {
                let mut areas = areas.borrow_mut();
                *areas = areas.iter().filter_map(|a| shift.area(*a)).collect();
            }
        }
        Ok(())
    }

    /// Whether rows can move in the workbook in memory, with the same result as in the file.
    fn can_shift_here(&self, id: u32, shift: Shift) -> Res<bool> {
        let index = self.index(id)?;
        let sheet = &self.model.sheets[index];
        let last = sheet.rows.last().map_or(0, |r| r.0);
        let fits = shift.delete || last + shift.count < MAX_ROWS;
        let has_arrays = self.arrays.iter().any(|a| a.0 == index);
        // The file refuses some changes to tables, and gives other tables new rows.
        let keeps_table = |table: &Table| {
            let data = (
                table.area.top + table.header_rows,
                (table.area.bottom + 1).saturating_sub(table.totals_rows),
            );
            shift.at > table.area.bottom
                || shift.at + shift.count <= table.area.top
                || (shift.at > data.0 && shift.at + shift.count <= data.1)
        };
        let keeps_tables = sheet.tables.iter().all(keeps_table);
        // Pivot tables move with the rows, or refuse to be split.
        let has_pivots = !sheet.pivots.is_empty();
        Ok(!shift.columns && fits && !has_arrays && !has_pivots && keeps_tables)
    }

    fn shift_here(&mut self, id: u32, shift: Shift) -> Res<()> {
        let index = self.index(id)?;
        let name = self.model.sheets[index].name.clone();
        if self.has_formulas {
            self.shift_formulas(index, &name, shift);
        }
        for known in &mut self.model.names {
            known.formula = structure_shift(&known.formula, &name, false, shift);
        }
        let sheet = &mut self.model.sheets[index];
        let below = sheet.rows.split_off(shift.at);
        // New rows look like the row above, as in the file.
        let above = sheet.rows.get(shift.at.wrapping_sub(1)).cloned();
        for (row, mut data) in below {
            if let Some(row) = shift.position(row) {
                for (_, cell) in &mut data.cells {
                    if let Some(extra) = &mut cell.extra {
                        extra.array = extra.array.and_then(|a| shift.area(a));
                    }
                }
                sheet.rows.insert(row, data);
            }
        }
        if let (false, Some(mut new)) = (shift.delete, above) {
            new.hidden = false;
            new.collapsed = false;
            let next = sheet.rows.get(shift.at + shift.count);
            new.level = new.level.min(next.map_or(0, |r| r.level));
            new.cells.retain(|c| c.1.style != 0);
            for (_, cell) in &mut new.cells {
                *cell = Cell {
                    style: cell.style,
                    ..Cell::default()
                };
            }
            for row in shift.at..shift.at + shift.count.min(10_000) {
                sheet.rows.insert(row, new.clone());
            }
        }
        let move_all = |areas: &mut Vec<Area>| {
            *areas = areas.iter().filter_map(|a| shift.area(*a)).collect();
        };
        move_all(&mut sheet.merges);
        sheet.merges.retain(|m| m.cells() > 1);
        sheet
            .conditional
            .iter_mut()
            .for_each(|c| move_all(&mut c.areas));
        sheet
            .validations
            .iter_mut()
            .for_each(|v| move_all(&mut v.areas));
        sheet.auto_filter = sheet.auto_filter.and_then(|a| shift.area(a));
        for table in &mut sheet.tables {
            table.area = shift.area(table.area).unwrap_or(table.area);
        }
        sheet.links.retain_mut(|(area, _)| {
            let new = shift.area(*area);
            *area = new.unwrap_or(*area);
            new.is_some()
        });
        sheet.comments.retain_mut(|comment| {
            let new = shift.position(comment.row);
            comment.row = new.unwrap_or(comment.row);
            new.is_some()
        });
        Ok(())
    }

    /// Lets the formulas follow rows that move, and marks what has to be calculated again.
    fn shift_formulas(&mut self, index: usize, name: &str, shift: Shift) {
        for (i, sheet) in self.model.sheets.iter_mut().enumerate() {
            sheet.rows.change_formulas(|formula| {
                let is_known = i == index || formula.contains('!');
                let new = is_known.then(|| structure_shift(formula, name, i == index, shift));
                new.filter(|new| new != formula)
            });
        }
        let place = |(sheet, area): (usize, Area)| {
            let area = if sheet == index {
                shift.area(area)
            } else {
                Some(area)
            };
            Some((sheet, area?))
        };
        let stale = std::mem::take(&mut self.stale);
        self.stale = stale.into_iter().filter_map(place).collect();
        let typed = std::mem::take(&mut self.typed);
        let typed = typed.into_iter().filter_map(|(sheet, row, col)| {
            let (_, area) = place((sheet, Area::cell(row, col)))?;
            Some((sheet, area.top, col))
        });
        self.typed = typed.collect();
        self.touch(
            index,
            Area::new((shift.at, 0), (MAX_ROWS - 1, MAX_COLS - 1)),
        );
    }

    /// Copies cells as the "copy" operation does.
    pub fn copy(&mut self, from: (u32, Area), to: (u32, Area), what: &str) -> Res<()> {
        let op = json!({
            "op": "copy", "from": self.name(from.0, from.1)?, "to": self.name(to.0, to.1)?, "what": what,
        });
        let Some(target) = self.copy_target(from, to, what)? else {
            return self.apply(op);
        };
        self.guard(&op)?;
        self.flush();
        self.remember_operation(&op);
        self.log.push(op);
        self.copy_here(from, (to.0, target), what)
    }

    /// The cells that a copy fills, or none when only the file can do it.
    fn copy_target(&self, from: (u32, Area), to: (u32, Area), what: &str) -> Res<Option<Area>> {
        let (source, target) = (from.1, to.1);
        let is_whole = |a: Area| a.is_all_rows() || a.is_all_cols();
        let size = |target: u32, source: u32| {
            if target.is_multiple_of(source) {
                target
            } else {
                source
            }
        };
        let bottom = u64::from(target.top) + u64::from(size(target.rows(), source.rows())) - 1;
        let right = u64::from(target.left) + u64::from(size(target.cols(), source.cols())) - 1;
        if is_whole(source)
            || is_whole(target)
            || bottom >= u64::from(MAX_ROWS)
            || right >= u64::from(MAX_COLS)
        {
            return Ok(None);
        }
        let filled = Area::new((target.top, target.left), (bottom as u32, right as u32));
        let (from, to) = (self.index(from.0)?, self.index(to.0)?);
        let has_array = |sheet: usize, area: Area| {
            let mut arrays = self.arrays.iter();
            arrays.any(|a| a.0 == sheet && a.1.intersect(area).is_some())
        };
        let has_merge = |sheet: usize, area: Area| {
            let mut merges = self.model.sheets[sheet].merges.iter();
            merges.any(|m| m.intersect(area).is_some())
        };
        let is_simple = filled.cells() <= MAX_LOOK
            && !(from == to && source.intersect(filled).is_some())
            && !has_array(from, source)
            && !has_array(to, filled)
            && !has_merge(to, filled)
            && !(what == "all" && has_merge(from, source));
        Ok(is_simple.then_some(filled))
    }

    fn copy_here(&mut self, from: (u32, Area), to: (u32, Area), what: &str) -> Res<()> {
        if what == "values" {
            self.calculate();
        }
        let (source, target) = (from.1, to.1);
        let (from, to) = (self.index(from.0)?, self.index(to.0)?);
        for row in target.top..=target.bottom {
            for col in target.left..=target.right {
                let old_row = source.top + (row - target.top) % source.rows();
                let old_col = source.left + (col - target.left) % source.cols();
                let sheet = &self.model.sheets[from];
                let style = sheet.style_at(old_row, old_col);
                let old = sheet.cell(old_row, old_col);
                let value = old.map_or(Value::Empty, |c| c.value.clone());
                let formula = old.and_then(|c| c.formula.as_deref()).map(|formula| {
                    let rows = i64::from(row) - i64::from(old_row);
                    copy_shift(formula, rows, i64::from(col) - i64::from(old_col))
                });
                let sheet = &mut self.model.sheets[to];
                let is_empty = value.is_empty() && formula.is_none();
                let is_new = sheet.cell(row, col).is_none();
                let keeps_style = matches!(what, "values" | "contents");
                let new_style = if keeps_style {
                    sheet.style_at(row, col)
                } else {
                    style
                };
                if is_new
                    && (is_empty || what == "formats")
                    && new_style == sheet.style_at(row, col)
                {
                    continue;
                }
                self.new_cells += usize::from(is_new);
                if self.new_cells > MAX_NEW_CELLS {
                    return Err(Fault::limit("The macro fills too many cells."));
                }
                let cell = sheet.cell_mut(row, col);
                cell.style = new_style;
                if what == "formats" {
                    continue;
                }
                let formula = formula.filter(|_| what != "values");
                if formula.is_some() {
                    self.typed.push((to, row, col));
                    self.has_formulas = true;
                }
                *cell = Cell {
                    value,
                    style: new_style,
                    formula: formula.map(Into::into),
                    extra: None,
                };
            }
        }
        if what != "formats" {
            self.touch(to, target);
        }
        Ok(())
    }

    /// Adds a sheet before the one at `position`, counted from zero.
    pub fn add_sheet(&mut self, name: &str, position: usize) -> Res<u32> {
        self.apply(json!({"op": "add_sheet", "name": name, "position": position + 1}))?;
        // The new number was put at the end.
        let id = self.ids.pop().ok_or_else(|| Fault::new(51))?;
        self.ids.insert(position.min(self.ids.len()), id);
        Ok(id)
    }

    /// Copies a sheet with everything on it. The copy goes before the one at `position`.
    pub fn copy_sheet(&mut self, id: u32, name: &str, position: usize) -> Res<u32> {
        let source = self.sheet(id)?.name.clone();
        self.apply(
            json!({"op": "copy_sheet", "sheet": source, "name": name, "position": position + 1}),
        )?;
        let id = self.ids.pop().ok_or_else(|| Fault::new(51))?;
        self.ids.insert(position.min(self.ids.len()), id);
        Ok(id)
    }

    pub fn delete_sheet(&mut self, id: u32) -> Res<()> {
        let index = self.index(id)?;
        self.apply(json!({"op": "delete_sheet", "sheet": self.model.sheets[index].name}))?;
        self.ids.remove(index);
        Ok(())
    }

    pub fn move_sheet(&mut self, id: u32, position: usize) -> Res<()> {
        let index = self.index(id)?;
        let name = self.model.sheets[index].name.clone();
        self.apply(json!({"op": "move_sheet", "sheet": name, "position": position + 1}))?;
        let id = self.ids.remove(index);
        self.ids.insert(position.min(self.ids.len()), id);
        Ok(())
    }

    /// Sets the size of columns in the workbook in memory and writes it down.
    pub fn columns(
        &mut self,
        id: u32,
        first: u32,
        last: u32,
        width: Option<f64>,
        hidden: Option<bool>,
    ) -> Res<()> {
        let mut op = json!({"op": "columns", "columns": self.name(id, Area::new((0, first), (crate::sheets::model::MAX_ROWS - 1, last)))?});
        if let Some(width) = width {
            op["width"] = json!(width);
        }
        if let Some(hidden) = hidden {
            op["hidden"] = json!(hidden);
        }
        self.guard(&op)?;
        let index = self.index(id)?;
        let sheet = &mut self.model.sheets[index];
        let mut spans = Vec::new();
        let mut next = first;
        for span in std::mem::take(&mut sheet.columns) {
            if span.last < first || span.first > last {
                spans.push(span);
                continue;
            }
            if span.first < first {
                spans.push(ColumnSpan {
                    last: first - 1,
                    ..span.clone()
                });
            }
            if span.last > last {
                spans.push(ColumnSpan {
                    first: last + 1,
                    ..span.clone()
                });
            }
            let (start, end) = (span.first.max(first), span.last.min(last));
            if start > next {
                spans.push(changed_span(None, next, start - 1, width, hidden));
            }
            spans.push(changed_span(Some(&span), start, end, width, hidden));
            next = end + 1;
        }
        if next <= last && next < MAX_COLS {
            spans.push(changed_span(None, next, last, width, hidden));
        }
        spans.sort_by_key(|s| s.first);
        sheet.columns = spans;
        self.note(op);
        Ok(())
    }

    /// The same for rows.
    pub fn rows(
        &mut self,
        id: u32,
        first: u32,
        last: u32,
        height: Option<f64>,
        hidden: Option<bool>,
    ) -> Res<()> {
        let mut op = json!({"op": "rows", "rows": self.name(id, Area::new((first, 0), (last, MAX_COLS - 1)))?});
        if let Some(height) = height {
            op["height"] = json!(height);
        }
        if let Some(hidden) = hidden {
            op["hidden"] = json!(hidden);
        }
        if u64::from(last - first) > MAX_LOOK {
            return self.apply(op);
        }
        self.guard(&op)?;
        let index = self.index(id)?;
        for row in first..=last {
            let row = self.model.sheets[index].rows.row_mut(row);
            if let Some(height) = height {
                (row.height, row.custom_height) = (Some(height as f32), true);
            }
            row.hidden = hidden.unwrap_or(row.hidden);
        }
        // Rows that are hidden one after the other are one operation.
        if let Some(at) = self
            .log
            .len()
            .checked_sub(1)
            .filter(|at| *at >= self.applied)
            && first > 0
        {
            let before = &self.log[at];
            let same = ["height", "hidden"]
                .iter()
                .all(|k| before.get(k) == op.get(k));
            let range = before["rows"]
                .as_str()
                .and_then(|r| crate::sheets::edit::split_range(r).ok());
            if before["op"] == "rows"
                && same
                && let Some((Some(sheet), area)) = range
                && sheet == self.model.sheets[index].name
                && let Some(area) = Area::parse(area)
                && area.bottom == first - 1
            {
                let joined = self.name(
                    id,
                    Area {
                        bottom: last,
                        ..area
                    },
                )?;
                self.log[at]["rows"] = joined.into();
                return Ok(());
            }
        }
        self.note(op);
        Ok(())
    }
}

impl Known {
    /// Gives the sheets of a workbook the numbers that they had before.
    fn number(&self, model: &Workbook) -> (Vec<u32>, u32) {
        let mut next = self.next_id;
        let mut left: Vec<_> = self.sheets.iter().collect();
        let mut take = |fits: &dyn Fn(&(u32, String, String)) -> bool| {
            let at = left.iter().position(|known| fits(known))?;
            Some(left.remove(at).0)
        };
        let by_part: Vec<Option<u32>> = model
            .sheets
            .iter()
            .map(|s| take(&|known| known.1 == s.part))
            .collect();
        let ids = by_part.into_iter().zip(&model.sheets).map(|(id, sheet)| {
            id.or_else(|| take(&|known| known.2 == sheet.name))
                .unwrap_or_else(|| {
                    next += 1;
                    next - 1
                })
        });
        (ids.collect(), next)
    }
}

fn changed_span(
    old: Option<&ColumnSpan>,
    first: u32,
    last: u32,
    width: Option<f64>,
    hidden: Option<bool>,
) -> ColumnSpan {
    ColumnSpan {
        first,
        last,
        width: width.or(old.and_then(|o| o.width)),
        hidden: hidden.unwrap_or(old.is_some_and(|o| o.hidden)),
        level: old.map_or(0, |o| o.level),
        collapsed: old.is_some_and(|o| o.collapsed),
        style: old.and_then(|o| o.style),
    }
}

/// What a macro puts in a cell.
pub enum Written {
    Empty,
    /// A number, and the format it gets when the cell has none.
    Number(f64, Option<String>),
    Bool(bool),
    /// Text that stays text.
    Text(String),
    /// Text that is read as if a person typed it.
    Typed(String),
}

/// Cells next to each other that are written at once.
struct Block {
    id: u32,
    row: u32,
    col: u32,
    rows: Vec<Vec<Json>>,
}

impl Block {
    fn follows(&self, id: u32, row: u32, col: u32, width: usize) -> bool {
        self.id == id
            && self.col == col
            && self.row + self.rows.len() as u32 == row
            && self.rows[0].len() == width
            && self.rows.len() * width < 100_000
    }
}
