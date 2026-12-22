//! Groups of rows and columns that can be closed.

use std::collections::BTreeSet;

use serde_json::{Value as Json, json};

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::{By, Range, no_member};
use crate::sheets::formula::cells_used;
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, Sheet};

const RIGHT: i32 = -4152;
const LEFT: i32 = -4131;
/// The deepest level as Excel counts, where lines without a group are 1.
const MAX_LEVEL: i32 = 8;

/// Rows or columns next to each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Lines {
    is_columns: bool,
    first: u32,
    last: u32,
}

impl Lines {
    fn area(self) -> Area {
        if self.is_columns {
            Area::new((0, self.first), (MAX_ROWS - 1, self.last))
        } else {
            Area::new((self.first, 0), (self.last, MAX_COLS - 1))
        }
    }

    fn key(self) -> &'static str {
        if self.is_columns { "columns" } else { "rows" }
    }
}

fn lines_of(range: &Range) -> Res<Vec<Lines>> {
    let line = |area: Area| {
        let is_columns = range.by == By::Columns || area.is_all_rows() && !area.is_all_cols();
        Lines {
            is_columns,
            first: if is_columns { area.left } else { area.top },
            last: if is_columns { area.right } else { area.bottom },
        }
    };
    Ok(range.all()?.into_iter().map(line).collect())
}

/// How deep a row or column is in groups, from 0.
fn level(sheet: &Sheet, is_columns: bool, at: u32) -> u8 {
    if is_columns {
        sheet.column(at).map_or(0, |c| c.level)
    } else {
        sheet.rows.get(at).map_or(0, |r| r.level)
    }
}

/// The lines of the group that a total closes, or of the one that the line itself is in.
fn group_at(sheet: &Sheet, is_columns: bool, at: u32) -> Option<Lines> {
    let is_before = if is_columns {
        sheet.summary_left
    } else {
        sheet.summary_above
    };
    let own = level(sheet, is_columns, at);
    let edge = if is_columns { MAX_COLS } else { MAX_ROWS };
    let beside = if is_before {
        at.checked_add(1).filter(|n| *n < edge)
    } else {
        at.checked_sub(1)
    };
    let beside = beside.filter(|n| level(sheet, is_columns, *n) > own);
    let (start, least) = match beside {
        Some(beside) => (beside, own + 1),
        None if own > 0 => (at, own),
        None => return None,
    };
    let (mut first, mut last) = (start, start);
    while first > 0 && level(sheet, is_columns, first - 1) >= least {
        first -= 1;
    }
    while last + 1 < edge && level(sheet, is_columns, last + 1) >= least {
        last += 1;
    }
    Some(Lines {
        is_columns,
        first,
        last,
    })
}

impl Machine<'_> {
    pub(super) fn outline_do(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        args.all();
        match name {
            "group" => self.change_level(range, |level| level + 1)?,
            "ungroup" => {
                let sheet = self.excel.book.sheet(range.sheet)?;
                let is_grouped = lines_of(range)?.iter().any(|lines| {
                    let mut all = lines.first..=lines.last;
                    all.any(|at| level(sheet, lines.is_columns, at) > 0)
                });
                if !is_grouped {
                    return Err(Fault::excel("These rows or columns are in no group."));
                }
                self.change_level(range, |level| (level - 1).max(0))?;
            }
            "clearoutline" => {
                let area = range.first()?;
                if area.cells() == 1 || area.is_all_rows() && area.is_all_cols() {
                    let sheet = self.excel.book.sheet(range.sheet)?.name.clone();
                    let op = json!({"op": "outline", "sheet": sheet, "clear": true});
                    self.excel.book.apply(op)?;
                } else {
                    let whole = [false, true].map(|is_columns| Lines {
                        is_columns,
                        first: if is_columns { area.left } else { area.top },
                        last: if is_columns { area.right } else { area.bottom },
                    });
                    for lines in whole {
                        // Whole rows say nothing about columns, and the other way round.
                        let is_all = if lines.is_columns {
                            area.is_all_cols()
                        } else {
                            area.is_all_rows()
                        };
                        if !is_all {
                            self.set_level(range.sheet, lines, 0)?;
                        }
                    }
                }
            }
            _ => self.auto_outline(range)?,
        }
        Ok(Value::Bool(true))
    }

    /// Gives lines a new level, where lines next to each other with the same one go at once.
    fn change_level(&mut self, range: &Range, new: impl Fn(i32) -> i32) -> Res<()> {
        for lines in lines_of(range)? {
            if !lines.is_columns && lines.last - lines.first > 1_000_000 {
                return Err(Fault::excel("Select only the rows that should be grouped."));
            }
            self.charge_steps((lines.last - lines.first) as usize)?;
            let sheet = self.excel.book.sheet(range.sheet)?;
            let mut runs: Vec<(Lines, i32)> = Vec::new();
            for at in lines.first..=lines.last {
                let level = new(level(sheet, lines.is_columns, at).into());
                if level >= MAX_LEVEL {
                    return Err(Fault::excel("Groups can be at most 8 levels deep."));
                }
                match runs.last_mut() {
                    Some((run, known)) if *known == level => run.last = at,
                    _ => runs.push((
                        Lines {
                            first: at,
                            last: at,
                            ..lines
                        },
                        level,
                    )),
                }
            }
            for (run, level) in runs {
                self.set_level(range.sheet, run, level as u8)?;
            }
        }
        Ok(())
    }

    /// Sets the level of rows in the workbook in memory and writes it down. Loops that set row
    /// after row make one operation.
    fn set_level(&mut self, id: u32, lines: Lines, new: u8) -> Res<()> {
        let book = &mut self.excel.book;
        // Nothing that a protected sheet can allow lets this through.
        book.guard_part(id, "")?;
        let mut op = json!({"op": "outline", "level": new});
        op[lines.key()] = book.name(id, lines.area())?.into();
        let index = book.index(id)?;
        let sheet = &book.model.sheets[index];
        // Lines that leave a closed group are shown again, which changes the lines beside them too.
        let is_simple = !lines.is_columns
            && lines.last - lines.first < 10_000
            && (new > 0
                || !(lines.first..=lines.last)
                    .any(|r| sheet.rows.get(r).is_some_and(|r| r.hidden)));
        if !is_simple {
            return book.apply(op);
        }
        for row in lines.first..=lines.last {
            book.model.sheets[index].rows.row_mut(row).level = new;
        }
        if let Some(at) = book.last_logged()
            && lines.first > 0
            && let Some(joined) = joined(book.logged(at), &op, lines.first)
        {
            let name = book.name(
                id,
                Lines {
                    first: joined,
                    ..lines
                }
                .area(),
            )?;
            let same_sheet = book.logged(at)["rows"]
                .as_str()
                .and_then(|r| r.rsplit_once('!'));
            if same_sheet.map(|s| s.0) == name.rsplit_once('!').map(|s| s.0) {
                return book.revise(at, |op| op["rows"] = name.into());
            }
        }
        book.note(op);
        Ok(())
    }

    pub(super) fn outline_level(&self, range: &Range) -> Res {
        let sheet = self.excel.book.sheet(range.sheet)?;
        let mut found = None;
        for lines in lines_of(range)? {
            for at in (lines.first..=lines.last).take(10_000) {
                let level = level(sheet, lines.is_columns, at);
                if *found.get_or_insert(level) != level {
                    return Ok(Value::Null);
                }
            }
        }
        Ok(Value::Long(i32::from(found.unwrap_or(0)) + 1))
    }

    pub(super) fn set_outline_level(&mut self, range: &Range, value: &Value) -> Res<()> {
        let level = to_long(value)?;
        if !(1..=MAX_LEVEL).contains(&level) {
            return Err(Fault::excel("An outline level is between 1 and 8."));
        }
        self.change_level(range, |_| level - 1)
    }

    /// Whether the group that belongs to a line is open.
    pub(super) fn detail_shown(&self, range: &Range) -> Res {
        let sheet = self.excel.book.sheet(range.sheet)?;
        let lines = lines_of(range)?[0];
        let group = group_at(sheet, lines.is_columns, lines.first);
        let is_hidden = |at: u32| {
            if lines.is_columns {
                sheet.column(at).is_some_and(|c| c.hidden)
            } else {
                sheet.rows.get(at).is_some_and(|r| r.hidden)
            }
        };
        Ok(Value::Bool(
            group.is_none_or(|g| !(g.first..=g.last).all(is_hidden)),
        ))
    }

    pub(super) fn show_detail(&mut self, range: &Range, shows: bool) -> Res<()> {
        for lines in lines_of(range)? {
            let sheet = self.excel.book.sheet(range.sheet)?;
            let Some(group) = group_at(sheet, lines.is_columns, lines.first) else {
                return Err(Fault::excel(
                    "There is no group that belongs to this row or column.",
                ));
            };
            let mut op = json!({"op": "outline", "collapsed": !shows});
            op[group.key()] = self.excel.book.name(range.sheet, group.area())?.into();
            self.excel.book.apply(op)?;
        }
        Ok(())
    }

    /// The Outline object of a sheet.
    pub(super) fn outline_get(&mut self, id: u32, name: &str, args: &Args) -> Res {
        let sheet = self.excel.book.sheet(id)?;
        match name {
            "showlevels" => {
                let sheet = sheet.name.clone();
                let [rows, columns] = args.bind(["rowlevels", "columnlevels"])?;
                let mut op = json!({"op": "outline", "sheet": sheet});
                for (key, value) in [("show_rows", &rows), ("show_columns", &columns)] {
                    let level = self.long(value, 0)?;
                    if level != 0 {
                        op[key] = level.clamp(1, MAX_LEVEL).into();
                    }
                }
                if op.get("show_rows").or(op.get("show_columns")).is_some() {
                    self.excel.book.apply(op)?;
                }
                Ok(Value::Bool(true))
            }
            "summaryrow" => Ok(Value::Long(i32::from(!sheet.summary_above))),
            "summarycolumn" => Ok(Value::Long(if sheet.summary_left { LEFT } else { RIGHT })),
            "automaticstyles" => Ok(Value::Bool(false)),
            _ => no_member(),
        }
    }

    pub(super) fn outline_put(&mut self, id: u32, name: &str, value: &Value) -> Res<()> {
        let sheet = self.excel.book.sheet(id)?;
        let (key, now, new) = match name {
            "summaryrow" => ("summary_below", !sheet.summary_above, to_long(value)? != 0),
            "summarycolumn" => (
                "summary_right",
                !sheet.summary_left,
                to_long(value)? != LEFT,
            ),
            "automaticstyles" => return Ok(()),
            _ => return no_member(),
        };
        if now == new {
            return Ok(());
        }
        let mut op = json!({"op": "outline", "sheet": sheet.name});
        op[key] = new.into();
        self.excel.book.apply(op)
    }

    /// Groups the rows and columns that formulas next to them add up.
    fn auto_outline(&mut self, range: &Range) -> Res<()> {
        let id = range.sheet;
        let index = self.excel.book.index(id)?;
        let model = &self.excel.book.model;
        let sheet = &model.sheets[index];
        let area = range.first()?;
        let used = sheet.used_area();
        let area = if area.cells() == 1 {
            used
        } else {
            used.and_then(|u| u.intersect(area))
        };
        let mut groups: BTreeSet<Lines> = BTreeSet::new();
        let mut above = [0usize; 2];
        let mut below = [0usize; 2];
        let mut count = 0;
        if let Some(area) = area {
            for (row, data) in sheet.rows.range(area.top..=area.bottom) {
                for (col, cell) in data.cells_in(area.left, area.right) {
                    let Some(formula) = &cell.formula else {
                        continue;
                    };
                    count += 1;
                    let used = cells_used(model, (index, row, *col), formula);
                    for (_, found) in used.into_iter().filter(|u| u.0 == index) {
                        let Some((group, is_before)) = summed(found, row, *col) else {
                            continue;
                        };
                        let side = usize::from(group.is_columns);
                        *(if is_before {
                            &mut above[side]
                        } else {
                            &mut below[side]
                        }) += 1;
                        groups.insert(group);
                    }
                }
            }
        }
        self.charge_steps(count * 8)?;
        if groups.is_empty() {
            return Err(Fault::excel(
                "No outline can be made, since no formulas add up rows or columns next to them.",
            ));
        }
        if groups.len() > 10_000 {
            return Err(Fault::excel("There are too many groups for an outline."));
        }
        // Totals above their rows need the setting that says so.
        for (side, name) in ["summaryrow", "summarycolumn"].into_iter().enumerate() {
            if above[side] + below[side] > 0 {
                let is_after = above[side] >= below[side];
                let place = match (side, is_after) {
                    (0, is_after) => i32::from(is_after),
                    (_, true) => RIGHT,
                    (_, false) => LEFT,
                };
                self.outline_put(id, name, &Value::Long(place))?;
            }
        }
        for group in groups {
            let by = if group.is_columns {
                By::Columns
            } else {
                By::Rows
            };
            let lines = self.excel.new_range(id, vec![group.area()], by);
            self.change_level(&lines, |level| (level + 1).min(MAX_LEVEL - 1))?;
        }
        Ok(())
    }
}

/// The rows or columns that a reference in a cell adds up, when they end right next to it. Also
/// tells whether they come before the cell.
fn summed(area: Area, row: u32, col: u32) -> Option<(Lines, bool)> {
    let lines = |is_columns, first, last| Lines {
        is_columns,
        first,
        last,
    };
    if area.left == col && area.right == col && area.rows() > 1 {
        let is_before = area.bottom + 1 == row;
        return (is_before || area.top == row + 1)
            .then(|| (lines(false, area.top, area.bottom), is_before));
    }
    if area.top == row && area.bottom == row && area.cols() > 1 {
        let is_before = area.right + 1 == col;
        return (is_before || area.left == col + 1)
            .then(|| (lines(true, area.left, area.right), is_before));
    }
    None
}

/// Where an operation starts that the new one can become a part of.
fn joined(old: &Json, new: &Json, first: u32) -> Option<u32> {
    if old["op"] != "outline" || old["level"] != new["level"] || old.as_object()?.len() != 3 {
        return None;
    }
    let (_, cells) = old["rows"].as_str()?.rsplit_once('!')?;
    let area = Area::parse(cells)?;
    (area.bottom + 1 == first).then_some(area.top)
}
