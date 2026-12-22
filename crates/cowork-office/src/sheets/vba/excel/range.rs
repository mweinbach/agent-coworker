//! What a range tells about itself: its place, its values, and the ranges around it.

use serde_json::{Map, Value as Json};

use super::super::book::{MAX_WRITE, Written};
use super::super::convert::{to_double, to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::r1c1;
use super::super::value::{Array, Value};
use super::worksheet_function::{count, rows_of};
use super::{By, CellPart, Range, Thing, error_of, from_model, no_member, object};
use crate::sheets::model::{Area, Cell, MAX_COLS, MAX_ROWS, Sheet, Style, col_name};
use crate::sheets::numfmt::{NumberFormat, general};

const LEFT: i32 = -4159;
const RIGHT: i32 = -4161;
const UP: i32 = -4162;
const DOWN: i32 = -4121;
/// Cells that are looked at to tell whether all of them look the same.
const MAX_SAME: u64 = 20_000;
/// Days between the two ways to count dates.
const DAYS_1904: f64 = 1462.0;

/// An address such as `$A$1:$B$2`.
pub(super) fn address(area: Area, rows_fixed: bool, cols_fixed: bool) -> String {
    let row = |v: u32| format!("{}{}", if rows_fixed { "$" } else { "" }, v + 1);
    let col = |v: u32| format!("{}{}", if cols_fixed { "$" } else { "" }, col_name(v));
    if area.is_all_cols() {
        return format!("{}:{}", row(area.top), row(area.bottom));
    }
    if area.is_all_rows() {
        return format!("{}:{}", col(area.left), col(area.right));
    }
    let first = format!("{}{}", col(area.left), row(area.top));
    if area.cells() == 1 {
        return first;
    }
    format!("{first}:{}{}", col(area.right), row(area.bottom))
}

fn rows_area(area: Area) -> Area {
    Area {
        left: 0,
        right: MAX_COLS - 1,
        ..area
    }
}

fn columns_area(area: Area) -> Area {
    Area {
        top: 0,
        bottom: MAX_ROWS - 1,
        ..area
    }
}

fn moved(area: Area, rows: i64, cols: i64) -> Res<Area> {
    let shift = |v: u32, by: i64, limit: u32| {
        let v = i64::from(v) + by;
        u32::try_from(v)
            .ok()
            .filter(|v| *v < limit)
            .ok_or_else(|| Fault::excel("The range would be outside of the sheet."))
    };
    Ok(Area {
        top: shift(area.top, rows, MAX_ROWS)?,
        bottom: shift(area.bottom, rows, MAX_ROWS)?,
        left: shift(area.left, cols, MAX_COLS)?,
        right: shift(area.right, cols, MAX_COLS)?,
    })
}

impl Machine<'_> {
    pub(super) fn range_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let id = range.sheet;
        match name {
            "" if !args.is_empty() => self.range_get(range, "item", args),
            "" | "value" | "value2" => self.values(range, name != "value2"),
            "formula" | "formulalocal" | "formula2" | "formulaarray" => self.formulas(range, false),
            "formular1c1" | "formula2r1c1" | "formular1c1local" => self.formulas(range, true),
            "text" | "phonetic" => {
                let area = range.first()?;
                self.excel.book.cell(id, area.top, area.left)?;
                let book = &self.excel.book;
                let cell = book.sheet(id)?.cell(area.top, area.left);
                Ok(cell
                    .map(|c| book.model.shown(c).text)
                    .unwrap_or_default()
                    .into())
            }
            "row" => Ok((range.first()?.top + 1).into()),
            "column" => Ok((range.first()?.left + 1).into()),
            "count" | "countlarge" => {
                let count = count(range)?;
                match i32::try_from(count) {
                    Ok(count) => Ok(Value::Long(count)),
                    Err(_) if name == "countlarge" => Ok(Value::LongLong(count as i64)),
                    Err(_) => Err(Fault::new(6)),
                }
            }
            "address" | "addresslocal" => self.address_text(range, args),
            "worksheet" | "parent" => object(Thing::Sheet(id)),
            "areas" => object(Thing::Areas(range.clone())),
            "cells" if args.is_empty() => {
                let all = range.all()?;
                Ok(self.excel.range(id, all, By::Cells))
            }
            // The cells of a row count along it, and not from row to row.
            "cells" if range.by != By::Cells => {
                let cells = Range {
                    by: By::Cells,
                    ..range.clone()
                };
                self.item(&cells, args)
            }
            "cells" | "item" | "_default" => self.item(range, args),
            "rows" | "columns" => self.lines(range, name == "rows", args),
            "range" => {
                let [first, last] = args.bind(["cell1", "cell2"])?;
                self.inner_range(range, &first, &last)
            }
            "offset" => {
                let [rows, cols] = args.bind(["rowoffset", "columnoffset"])?;
                let (rows, cols) = (self.long(&rows, 0)?, self.long(&cols, 0)?);
                let areas = range
                    .all()?
                    .into_iter()
                    .map(|a| moved(a, rows.into(), cols.into()));
                let areas = areas.collect::<Res<Vec<_>>>()?;
                Ok(self.excel.range(id, areas, range.by))
            }
            "resize" => {
                let [rows, cols] = args.bind(["rowsize", "columnsize"])?;
                let area = range.first()?;
                let rows = self.long(&rows, area.rows() as i32)?;
                let cols = self.long(&cols, area.cols() as i32)?;
                if rows < 1 || cols < 1 {
                    return Err(Fault::excel(
                        "A range needs at least one row and one column.",
                    ));
                }
                let end = (
                    u64::from(area.top) + rows as u64 - 1,
                    u64::from(area.left) + cols as u64 - 1,
                );
                if end.0 >= u64::from(MAX_ROWS) || end.1 >= u64::from(MAX_COLS) {
                    return Err(Fault::excel("The range would be outside of the sheet."));
                }
                let area = Area {
                    bottom: end.0 as u32,
                    right: end.1 as u32,
                    ..area
                };
                Ok(self.excel.cells(id, area))
            }
            "end" => {
                let [direction] = args.bind(["direction"])?;
                let direction = self.long(&direction, 0)?;
                let area = range.first()?;
                let (row, col) =
                    end_of(self.excel.book.sheet(id)?, area.top, area.left, direction)?;
                Ok(self.excel.cells(id, Area::cell(row, col)))
            }
            "currentregion" => {
                let area = region(self.excel.book.sheet(id)?, range.first()?);
                self.charge_steps(area.cells().min(1_000_000) as usize / 16)?;
                Ok(self.excel.cells(id, area))
            }
            "entirerow" | "entirecolumn" => {
                let is_rows = name == "entirerow";
                let areas = range.all()?.into_iter();
                let areas = areas
                    .map(|a| {
                        if is_rows {
                            rows_area(a)
                        } else {
                            columns_area(a)
                        }
                    })
                    .collect();
                Ok(self
                    .excel
                    .range(id, areas, if is_rows { By::Rows } else { By::Columns }))
            }
            "next" | "previous" => {
                let area = moved(
                    Area::cell(range.first()?.top, range.first()?.left),
                    0,
                    if name == "next" { 1 } else { -1 },
                )?;
                Ok(self.excel.cells(id, area))
            }
            "mergecells" => {
                let area = range.first()?;
                let merges = &self.excel.book.sheet(id)?.merges;
                let inside = merges.iter().any(|m| m.covers(area));
                let touches = merges.iter().any(|m| m.intersect(area).is_some());
                Ok(if touches && !inside {
                    Value::Null
                } else {
                    Value::Bool(inside)
                })
            }
            "mergearea" => {
                let area = range.first()?;
                let merged = self.excel.book.sheet(id)?.merge_at(area.top, area.left);
                Ok(self
                    .excel
                    .cells(id, merged.unwrap_or(Area::cell(area.top, area.left))))
            }
            "pivottable" | "pivotfield" | "pivotitem" => self.pivot_of_range(range, name),
            "hasformula" => self.common(range, |_, cell| {
                Value::Bool(cell.is_some_and(|c| c.formula.is_some()))
            }),
            "hasarray" | "hasspill" | "currentarray" | "spillingtorange" | "spillparent" => {
                self.array_get(range, name)
            }
            "precedents" | "directprecedents" | "dependents" | "directdependents" => {
                self.related(range, name)
            }
            "characters" => self.letters_of(range, args),
            "displayformat" => object(Thing::CellPart(range.clone(), CellPart::Shown)),
            "errors" => object(Thing::CellPart(range.clone(), CellPart::Errors)),
            "id" => {
                let key = self.id_key(range)?;
                let known = self.excel.settings.get(&key).cloned();
                Ok(known.unwrap_or_else(|| "".into()))
            }
            "phonetics" => object(Thing::Decoration),
            "hidden" => {
                let area = range.first()?;
                let sheet = self.excel.book.sheet(id)?;
                Ok(Value::Bool(if area.is_all_rows() {
                    sheet.column(area.left).is_some_and(|c| c.hidden)
                } else {
                    sheet.rows.get(area.top).is_some_and(|r| r.hidden)
                }))
            }
            "columnwidth" => {
                let sheet = self.excel.book.sheet(id)?;
                let area = range.first()?;
                let width = |col: u32| {
                    let own = sheet.column(col).and_then(|c| c.width);
                    // The file counts the space around the text, which people do not.
                    (own.or(sheet.default_col_width).unwrap_or(9.140_625) - 0.710_937_5).max(0.0)
                };
                let first = width(area.left);
                let is_same = (area.left..=area.right)
                    .take(1000)
                    .all(|c| width(c) == first);
                Ok(if is_same {
                    Value::Double((first * 100.0).round() / 100.0)
                } else {
                    Value::Null
                })
            }
            "rowheight" => {
                let sheet = self.excel.book.sheet(id)?;
                let area = range.first()?;
                let first = row_height(sheet, area.top);
                let is_same = (area.top..=area.bottom)
                    .take(10_000)
                    .all(|r| row_height(sheet, r) == first);
                Ok(if is_same {
                    Value::Double(first)
                } else {
                    Value::Null
                })
            }
            "left" | "top" | "width" | "height" => {
                let sheet = self.excel.book.sheet(id)?;
                let area = range.first()?;
                let columns = |from: u32, to: u32| {
                    (from..to)
                        .map(|c| f64::from(sheet.column_points(c)))
                        .sum::<f64>()
                };
                let rows =
                    |from: u32, to: u32| (from..to).map(|r| row_height(sheet, r)).sum::<f64>();
                Ok(Value::Double(match name {
                    "left" => columns(0, area.left),
                    "width" => columns(area.left, area.right + 1),
                    "top" => rows(0, area.top),
                    _ => rows(area.top, area.bottom + 1),
                }))
            }
            "numberformat" | "numberformatlocal" => {
                self.common(range, |style, _| (&*style.number_format).into())
            }
            "horizontalalignment"
            | "verticalalignment"
            | "wraptext"
            | "shrinktofit"
            | "indentlevel"
            | "orientation" => self.alignment_get(range, name),
            "font" => object(Thing::Font(range.clone())),
            "interior" => object(Thing::Interior(range.clone())),
            "borders" => {
                if args.is_empty() {
                    return object(Thing::Borders(range.clone(), None));
                }
                let [side] = args.bind(["index"])?;
                let side = self.long(&side, 0)?;
                object(Thing::Borders(range.clone(), Some(side)))
            }
            "validation" => object(Thing::Validation(range.clone())),
            "formatconditions" => object(Thing::Conditions(range.clone())),
            "hyperlinks" if args.is_empty() => object(Thing::Links(id, Some(range.clone()))),
            "hyperlinks" => self.links_get(id, Some(range), "item", args),
            "comment" | "commentthreaded" => self.comment_of(range, name != "comment"),
            "pagebreak" => self.page_break_get(range),
            "style" => self.cell_style_get(range),
            "listobject" => {
                let area = range.first()?;
                let tables = &self.excel.book.sheet(id)?.tables;
                let table = tables.iter().find(|t| t.area.contains(area.top, area.left));
                Ok(match table {
                    Some(table) => super::Object::excel(Thing::Table(table.name.clone())),
                    None => Value::Nothing,
                })
            }
            "name" => {
                let own = format!("={}", self.full_address(range)?);
                self.excel.book.refresh_for_names()?;
                let mut names = self.excel.book.model.names.iter();
                let found = names.find(|n| !n.name.starts_with("_xlnm.") && own[1..] == n.formula);
                let found = found.ok_or_else(|| Fault::excel("The range has no name."))?;
                let sheet = found.sheet.map(|index| self.excel.book.id(index));
                object(Thing::Name(found.name.clone(), sheet))
            }
            "locked" => self.common(range, |s, _| (!s.unlocked).into()),
            "formulahidden" => self.common(range, |s, _| s.hides_formula.into()),
            "outlinelevel" => self.outline_level(range),
            "showdetail" => self.detail_shown(range),
            _ => self.range_do(range, name, args),
        }
    }

    pub(super) fn areas_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let areas = range.all()?;
        match name {
            "count" => Ok(areas.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let at = usize::try_from(self.long(&index, 0)? - 1).ok();
                let area = at
                    .and_then(|at| areas.get(at))
                    .ok_or_else(|| Fault::new(9))?;
                Ok(self.excel.range(range.sheet, vec![*area], range.by))
            }
            _ => no_member(),
        }
    }

    fn address_text(&mut self, range: &Range, args: &Args) -> Res {
        let [rows, cols, style, external, _] = args.bind([
            "rowabsolute",
            "columnabsolute",
            "referencestyle",
            "external",
            "relativeto",
        ])?;
        let (rows, cols) = (self.truth(&rows, true)?, self.truth(&cols, true)?);
        let is_r1c1 = self.long(&style, 1)? == -4150;
        let parts: Vec<String> = range
            .all()?
            .into_iter()
            .map(|a| {
                let text = address(a, rows, cols);
                if is_r1c1 {
                    r1c1::from_a1(&text, 0, 0)
                } else {
                    text
                }
            })
            .collect();
        let text = parts.join(",");
        if self.truth(&external, false)? {
            let sheet = self.excel.book.sheet(range.sheet)?.name.clone();
            let file = &self.excel.file_name;
            return Ok(format!("'[{file}]{}'!{text}", sheet.replace('\'', "''")).into());
        }
        Ok(text.into())
    }

    /// `range(3)` counts along the rows, and `range(2, 3)` names a row and a column. Both can lie
    /// outside of the range.
    fn item(&mut self, range: &Range, args: &Args) -> Res {
        let [row, col] = args.bind(["rowindex", "columnindex"])?;
        let area = range.first()?;
        let row_number = i64::from(self.long(&row, 1)?);
        if col.is_missing() {
            if range.by == By::Rows {
                let line = moved(
                    Area {
                        bottom: area.top,
                        ..area
                    },
                    row_number - 1,
                    0,
                )?;
                return Ok(self.excel.range(range.sheet, vec![line], By::Rows));
            }
            if range.by == By::Columns {
                let line = moved(
                    Area {
                        right: area.left,
                        ..area
                    },
                    0,
                    row_number - 1,
                )?;
                return Ok(self.excel.range(range.sheet, vec![line], By::Columns));
            }
            let cols = i64::from(area.cols());
            let first = Area::cell(area.top, area.left);
            let cell = moved(
                first,
                (row_number - 1).div_euclid(cols),
                (row_number - 1).rem_euclid(cols),
            )?;
            return Ok(self.excel.cells(range.sheet, cell));
        }
        let col = self.plain(col)?;
        let col = match &col {
            Value::Text(letters) => {
                i64::from(crate::sheets::model::parse_col(letters).ok_or_else(|| Fault::new(13))?)
            }
            col => i64::from(to_long(col)?) - 1,
        };
        let cell = moved(Area::cell(area.top, area.left), row_number - 1, col)?;
        Ok(self.excel.cells(range.sheet, cell))
    }

    fn lines(&mut self, range: &Range, is_rows: bool, args: &Args) -> Res {
        let by = if is_rows { By::Rows } else { By::Columns };
        if args.is_empty() {
            let all = range.all()?;
            return Ok(self.excel.range(range.sheet, all, by));
        }
        let [index] = args.bind(["index"])?;
        let index = self.plain(index)?;
        let area = range.first()?;
        let (first, last) = match &index {
            // `Rows("2:5")` and `Columns("A:C")`
            Value::Text(text) => {
                let text = text.replace('$', "");
                let full = if text.contains(':') {
                    text
                } else {
                    format!("{text}:{text}")
                };
                let lines = Area::parse(&full)
                    .ok_or_else(|| Fault::excel(format!("\"{full}\" are no rows or columns.")))?;
                if is_rows {
                    (lines.top, lines.bottom)
                } else {
                    (lines.left, lines.right)
                }
            }
            index => {
                let at = u32::try_from(to_long(index)? - 1)
                    .map_err(|_| Fault::excel("Rows and columns count from 1."))?;
                (at, at)
            }
        };
        let line = if is_rows {
            moved(
                Area {
                    bottom: area.top + (last - first),
                    ..area
                },
                first.into(),
                0,
            )?
        } else {
            moved(
                Area {
                    right: area.left + (last - first),
                    ..area
                },
                0,
                first.into(),
            )?
        };
        Ok(self.excel.range(range.sheet, vec![line], by))
    }

    /// `range.Range("B2")` counts from the first cell of the range.
    fn inner_range(&mut self, range: &Range, first: &Value, last: &Value) -> Res {
        let found = self.range_between(range.sheet, first, last)?;
        let is_address = !matches!(first, Value::Object(_));
        let Value::Object(object) = &found else {
            return Err(Fault::new(13));
        };
        match object.as_excel() {
            Some(Thing::Range(inner)) if is_address => {
                let own = range.first()?;
                let areas = inner.all()?.into_iter();
                let areas = areas
                    .map(|a| moved(a, own.top.into(), own.left.into()))
                    .collect::<Res<Vec<_>>>()?;
                Ok(self.excel.range(range.sheet, areas, By::Cells))
            }
            _ => Ok(found),
        }
    }

    /// The value of one cell.
    pub(super) fn cell_value(&mut self, id: u32, row: u32, col: u32, reads_dates: bool) -> Res {
        let date1904 = self.excel.book.model.date1904;
        let Some(cell) = self.excel.book.cell(id, row, col)? else {
            return Ok(Value::Empty);
        };
        let value = from_model(&cell.value);
        let style = cell.style;
        if let (true, Value::Double(v)) = (reads_dates, &value) {
            let format = &self.excel.book.model.style(style).number_format;
            if NumberFormat::cached(format).is_date() {
                return Ok(Value::Date(v + if date1904 { DAYS_1904 } else { 0.0 }));
            }
        }
        Ok(value)
    }

    fn values(&mut self, range: &Range, reads_dates: bool) -> Res {
        let id = range.sheet;
        let area = range.first()?;
        if area.cells() == 1 {
            return self.cell_value(id, area.top, area.left, reads_dates);
        }
        self.table_of(area, |m, row, col| m.cell_value(id, row, col, reads_dates))
    }

    /// An array with a value for each cell of an area.
    fn table_of(&mut self, area: Area, mut read: impl FnMut(&mut Self, u32, u32) -> Res) -> Res {
        if area.cells() > 2 * MAX_WRITE {
            return Err(Fault::excel(
                "The range has too many cells to read at once.",
            ));
        }
        let (rows, cols) = (area.rows() as usize, area.cols() as usize);
        super::super::value::check_memory(rows * cols * size_of::<Value>())?;
        self.charge_steps(rows * cols / 8)?;
        let mut table = Vec::with_capacity(rows * cols);
        for row in area.top..=area.bottom {
            for col in area.left..=area.right {
                table.push(read(self, row, col)?);
            }
        }
        Array::table(rows, cols, |r, c| table[r * cols + c].clone()).map(|t| Value::Array(t.into()))
    }

    fn formula_of(&mut self, id: u32, row: u32, col: u32, is_r1c1: bool) -> Res {
        let sheet = self.excel.book.sheet(id)?;
        let Some(cell) = sheet.cell(row, col) else {
            return Ok("".into());
        };
        if let Some(formula) = &cell.formula {
            let text = if is_r1c1 {
                r1c1::from_a1(formula, row, col)
            } else {
                formula.to_string()
            };
            return Ok(format!("={text}").into());
        }
        Ok(match from_model(&cell.value) {
            Value::Double(v) => general(v).into(),
            Value::Bool(v) => if v { "TRUE" } else { "FALSE" }.into(),
            Value::Error(code) => error_of(code).map_or("", |e| e.as_str()).into(),
            Value::Empty => "".into(),
            value => value,
        })
    }

    fn formulas(&mut self, range: &Range, is_r1c1: bool) -> Res {
        let id = range.sheet;
        let area = range.first()?;
        if area.cells() == 1 {
            return self.formula_of(id, area.top, area.left, is_r1c1);
        }
        self.table_of(area, |m, row, col| m.formula_of(id, row, col, is_r1c1))
    }

    /// What all cells of a range have in common, or Null when they differ.
    pub(super) fn common(
        &mut self,
        range: &Range,
        read: impl Fn(&Style, Option<&Cell>) -> Value,
    ) -> Res {
        let book = &self.excel.book;
        let sheet = book.sheet(range.sheet)?;
        let mut found: Option<Value> = None;
        let mut left = MAX_SAME;
        for area in range.all()? {
            for row in area.top..=area.bottom {
                for col in area.left..=area.right {
                    let style = book.model.style(sheet.style_at(row, col));
                    let value = read(style, sheet.cell(row, col));
                    match &found {
                        None => found = Some(value),
                        Some(first) if !is_equal(first, &value) => return Ok(Value::Null),
                        Some(_) => {}
                    }
                    left -= 1;
                    if left == 0 {
                        return Ok(found.unwrap_or(Value::Null));
                    }
                }
            }
        }
        Ok(found.unwrap_or(Value::Null))
    }

    /// Gives all cells of a range a look, with a key of the "format" operation.
    pub(super) fn look(&mut self, range: &Range, key: &str, value: Json) -> Res<()> {
        for area in range.all()? {
            self.charge_steps(area.cells().min(200_000) as usize / 8)?;
            let look = Map::from_iter([(key.to_owned(), value.clone())]);
            self.excel.book.look(range.sheet, area, look)?;
        }
        Ok(())
    }

    pub(super) fn range_put(
        &mut self,
        range: &Range,
        name: &str,
        args: &Args,
        value: Value,
    ) -> Res<()> {
        if !args.is_empty() && matches!(name, "" | "item" | "cells" | "_default") {
            // `range(1, 2) = 5`
            let name = if name.is_empty() { "item" } else { name };
            let cell = self.range_get(range, name, args)?;
            if let Value::Object(cell) = cell
                && let Some(Thing::Range(cell)) = cell.as_excel()
            {
                return self.range_put(cell, "value", &Args::default(), value);
            }
            return Err(Fault::new(13));
        }
        match name {
            "" | "value" | "value2" | "cells" => {
                self.write_values(range, value, |m, value| m.written(value))
            }
            "formula" | "formula2" | "formulalocal" => self.write_formulas(range, value, false),
            "formulaarray" => self.put_array(range, &value),
            "id" => {
                let (key, text) = (self.id_key(range)?, self.text(&value)?);
                self.excel.settings.insert(key, text.into());
                Ok(())
            }
            "formular1c1" | "formula2r1c1" | "formular1c1local" => {
                self.write_formulas(range, value, true)
            }
            "numberformat" | "numberformatlocal" => {
                let format = self.text(&value)?;
                self.look(range, "number_format", format.into())
            }
            "outlinelevel" => self.set_outline_level(range, &value),
            "showdetail" => {
                let shows = self.truth(&value, true)?;
                self.show_detail(range, shows)
            }
            "horizontalalignment"
            | "verticalalignment"
            | "wraptext"
            | "shrinktofit"
            | "indentlevel"
            | "orientation" => self.alignment_put(range, name, value),
            "style" => self.cell_style_put(range, value),
            "columnwidth" | "usestandardwidth" => {
                let width = if name == "columnwidth" {
                    self.number(&value)?
                } else {
                    8.43
                };
                if !(0.0..=255.0).contains(&width) {
                    return Err(Fault::excel("A column width is between 0 and 255."));
                }
                for area in range.all()? {
                    let stored = (width + 0.710_937_5).min(255.0);
                    self.excel.book.columns(
                        range.sheet,
                        area.left,
                        area.right,
                        Some(stored),
                        None,
                    )?;
                }
                Ok(())
            }
            "rowheight" => {
                let height = self.number(&value)?;
                if !(0.0..=409.5).contains(&height) {
                    return Err(Fault::excel("A row height is between 0 and 409."));
                }
                for area in range.all()? {
                    self.excel
                        .book
                        .rows(range.sheet, area.top, area.bottom, Some(height), None)?;
                }
                Ok(())
            }
            "hidden" => {
                let is_hidden = self.truth(&value, false)?;
                for area in range.all()? {
                    if area.is_all_rows() {
                        self.excel.book.columns(
                            range.sheet,
                            area.left,
                            area.right,
                            None,
                            Some(is_hidden),
                        )?;
                    } else if area.is_all_cols() {
                        self.excel.book.rows(
                            range.sheet,
                            area.top,
                            area.bottom,
                            None,
                            Some(is_hidden),
                        )?;
                    } else {
                        return Err(Fault::excel("Only whole rows and columns can be hidden."));
                    }
                }
                Ok(())
            }
            "mergecells" => {
                let merges = self.truth(&value, false)?;
                self.range_do(
                    range,
                    if merges { "merge" } else { "unmerge" },
                    &Args::default(),
                )?;
                Ok(())
            }
            "name" => {
                let name = self.text(&value)?;
                let formula = format!("={}", self.full_address(range)?);
                self.define_name(&name, &formula, None, false).map(|_| ())
            }
            "locked" | "formulahidden" => {
                let is_on = self.truth(&value, false)?;
                let key = if name == "locked" {
                    "locked"
                } else {
                    "hide_formula"
                };
                self.look(range, key, is_on.into())
            }
            "pagebreak" => self.page_break_put(range, &value),
            "font" | "interior" | "borders" => Err(Fault::new(450)),
            _ => no_member(),
        }
    }

    /// A value as a cell takes it.
    pub(super) fn written(&mut self, value: &Value) -> Res<Written> {
        Ok(match value {
            Value::Empty | Value::Null | Value::Missing => Written::Empty,
            Value::Text(text) => Written::Typed(text.to_string()),
            Value::Bytes(_) => Written::Typed(to_text(value)?.to_string()),
            Value::Bool(v) => Written::Bool(*v),
            Value::Error(code) => {
                let error = error_of(*code).ok_or_else(|| Fault::new(13))?;
                Written::Typed(error.as_str().to_owned())
            }
            Value::Date(v) => {
                let serial = v - if self.excel.book.model.date1904 {
                    DAYS_1904
                } else {
                    0.0
                };
                let format = if *v < 1.0 && *v >= 0.0 {
                    "h:mm:ss AM/PM"
                } else if v.fract() == 0.0 {
                    "m/d/yyyy"
                } else {
                    "m/d/yyyy h:mm"
                };
                Written::Number(serial, Some(format.to_owned()))
            }
            Value::Currency(_) => Written::Number(to_double(value)?, Some("$#,##0.00".to_owned())),
            value if value.is_number() => Written::Number(to_double(value)?, None),
            Value::Object(_) => {
                let value = self.plain(value.clone())?;
                if matches!(value, Value::Object(_)) {
                    return Err(Fault::new(13));
                }
                return self.written(&value);
            }
            _ => return Err(Fault::new(13)),
        })
    }

    /// Puts a value in every cell, or the values of an array in the cells they belong to.
    fn write_values(
        &mut self,
        range: &Range,
        value: Value,
        mut convert: impl FnMut(&mut Self, &Value) -> Res<Written>,
    ) -> Res<()> {
        let value = self.plain(value)?;
        for area in range.all()? {
            if area.cells() > MAX_WRITE {
                return Err(Fault::excel(
                    "Too many cells at once. Name the cells that need a value.",
                ));
            }
            self.charge_steps(area.cells() as usize / 4)?;
            let rows = match &value {
                Value::Array(array) => Some(rows_of(array)?),
                _ => None,
            };
            for row in area.top..=area.bottom {
                for col in area.left..=area.right {
                    let input = match &rows {
                        None => convert(self, &value)?,
                        Some(rows) => {
                            let at = |list: usize, at: u32| if list == 1 { 0 } else { at as usize };
                            let line = rows.get(at(rows.len(), row - area.top));
                            let item = line.and_then(|l| l.get(at(l.len(), col - area.left)));
                            match item {
                                Some(item) => convert(self, item)?,
                                // Cells that the array does not reach say so.
                                None => Written::Typed("#N/A".into()),
                            }
                        }
                    };
                    self.excel.book.write(range.sheet, row, col, input)?;
                }
            }
        }
        Ok(())
    }

    /// Where the name that a web page would give a cell is kept while the macro runs.
    fn id_key(&self, range: &Range) -> Res<String> {
        let area = range.first()?;
        Ok(format!("id {} {} {}", range.sheet, area.top, area.left))
    }

    fn write_formulas(&mut self, range: &Range, value: Value, is_r1c1: bool) -> Res<()> {
        let value = self.plain(value)?;
        if matches!(value, Value::Array(_)) {
            return self.write_values(range, value, |m, value| m.written(value));
        }
        let formula = match &value {
            Value::Text(text) if text.starts_with('=') && text.len() > 1 => text[1..].to_owned(),
            _ => return self.write_values(range, value, |m, value| m.written(value)),
        };
        let origin = range.first()?;
        for area in range.all()? {
            if area.cells() > MAX_WRITE {
                return Err(Fault::excel(
                    "Too many cells at once. Name the cells that need a formula.",
                ));
            }
            self.charge_steps(area.cells() as usize)?;
            for row in area.top..=area.bottom {
                for col in area.left..=area.right {
                    let text = if is_r1c1 {
                        r1c1::to_a1(&formula, row, col)
                    } else {
                        // One formula for many cells is that of the first one.
                        crate::sheets::formula::rewrite::copy_shift(
                            &formula,
                            i64::from(row) - i64::from(origin.top),
                            i64::from(col) - i64::from(origin.left),
                        )
                    };
                    self.excel.book.write(
                        range.sheet,
                        row,
                        col,
                        Written::Typed(format!("={text}")),
                    )?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn is_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (a, b) => super::super::convert::compare(a, b, false, super::super::convert::Mixed::ByKind)
            .ok()
            .flatten()
            .is_some_and(|o| o.is_eq()),
    }
}

pub(super) fn row_height(sheet: &Sheet, row: u32) -> f64 {
    let data = sheet.rows.get(row);
    if data.is_some_and(|r| r.hidden) {
        return 0.0;
    }
    let own = data.and_then(|r| r.height).or(sheet.default_row_height);
    f64::from(own.unwrap_or(15.0))
}

fn has_content(sheet: &Sheet, row: u32, col: u32) -> bool {
    sheet.cell(row, col).is_some_and(Cell::has_content)
}

/// Where Ctrl and an arrow key lead: to the end of the filled cells, or to the next filled one.
fn end_of(sheet: &Sheet, row: u32, col: u32, direction: i32) -> Res<(u32, u32)> {
    let filled: Vec<u32>;
    let (at, last, forward) = match direction {
        DOWN | UP => {
            let is_down = direction == DOWN;
            let rows = |range: std::ops::RangeInclusive<u32>| {
                sheet
                    .rows
                    .range(range)
                    .filter(move |(_, r)| r.cell(col).is_some_and(Cell::has_content))
                    .map(|r| r.0)
            };
            filled = if is_down {
                rows(row..=MAX_ROWS - 1).collect()
            } else {
                rows(0..=row).collect()
            };
            (row, MAX_ROWS - 1, is_down)
        }
        LEFT | RIGHT => {
            let is_right = direction == RIGHT;
            let cells = sheet.rows.get(row).map_or(&[][..], |r| &r.cells);
            let cells = cells.iter().filter(|c| c.1.has_content()).map(|c| c.0);
            filled = cells
                .filter(|c| if is_right { *c >= col } else { *c <= col })
                .collect();
            (col, MAX_COLS - 1, is_right)
        }
        _ => return Err(Fault::new(5)),
    };
    // From the cell on in the direction, without the cell itself.
    let mut ahead: Box<dyn Iterator<Item = u32>> = if forward {
        Box::new(filled.iter().copied().filter(|v| *v > at))
    } else {
        Box::new(filled.iter().rev().copied().filter(|v| *v < at))
    };
    let edge = if forward { last } else { 0 };
    let step = |v: u32| if forward { v + 1 } else { v.wrapping_sub(1) };
    let is_filled = has_content(sheet, row, col);
    let found = match ahead.next() {
        None => edge,
        Some(next) if is_filled && next == step(at) => {
            let mut end = next;
            for next in ahead {
                if next != step(end) {
                    break;
                }
                end = next;
            }
            end
        }
        Some(next) => next,
    };
    Ok(match direction {
        DOWN | UP => (found, col),
        _ => (row, found),
    })
}

/// The filled cells around an area, up to empty rows and columns.
pub(super) fn region(sheet: &Sheet, start: Area) -> Area {
    let mut area = Area::cell(start.top, start.left);
    let filled_row = |row: u32, left: u32, right: u32| {
        let data = sheet.rows.get(row);
        data.is_some_and(|r| r.cells_in(left, right).iter().any(|c| c.1.has_content()))
    };
    loop {
        let before = area;
        let (left, right) = (
            area.left.saturating_sub(1),
            (area.right + 1).min(MAX_COLS - 1),
        );
        while area.top > 0 && filled_row(area.top - 1, left, right) {
            area.top -= 1;
        }
        while area.bottom + 1 < MAX_ROWS && filled_row(area.bottom + 1, left, right) {
            area.bottom += 1;
        }
        // The rows at the edges count too, since cells can touch at their corners.
        let (top, bottom) = (
            area.top.saturating_sub(1),
            (area.bottom + 1).min(MAX_ROWS - 1),
        );
        for (_, row) in sheet.rows.range(top..=bottom) {
            while area.left > 0 && row.cell(area.left - 1).is_some_and(Cell::has_content) {
                area.left -= 1;
            }
            while area.right + 1 < MAX_COLS
                && row.cell(area.right + 1).is_some_and(Cell::has_content)
            {
                area.right += 1;
            }
        }
        if area == before {
            return area;
        }
    }
}
