//! Functions of a sheet that a macro calls, and formulas that it evaluates.

use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::{Array, Value};
use super::{By, Range, Thing, error_of, from_model};
use crate::sheets::formula::parse::{Expr, parse};
use crate::sheets::formula::token::{Corner, Reference, SheetPrefix};
use crate::sheets::formula::{Answer, Calculator, is_supported};
use crate::sheets::model::{self, Area};

/// Cells that one call may read.
pub(super) const BUDGET: u64 = 50_000_000;
const MAX_FORMULA_ARRAY: usize = 1_000_000;

pub(super) fn reference(area: Area) -> Reference {
    let corner = |row, col| Corner {
        row: Some(row),
        col: Some(col),
        row_fixed: true,
        col_fixed: true,
    };
    let first = corner(area.top, area.left);
    let last = (area.cells() > 1).then(|| corner(area.bottom, area.right));
    Reference { first, last }
}

/// A value of a macro as a cell or a formula holds it.
pub(super) fn to_model(value: &Value) -> Res<model::Value> {
    Ok(match value {
        Value::Empty | Value::Null | Value::Missing | Value::Nothing => model::Value::Empty,
        Value::Bool(v) => model::Value::Bool(*v),
        Value::Text(text) => model::Value::text(&**text),
        Value::Bytes(_) => model::Value::text(&*super::super::convert::to_text(value)?),
        Value::Error(code) => model::Value::Error(error_of(*code).ok_or_else(|| Fault::new(13))?),
        value => model::Value::Number(super::super::convert::to_double(value)?),
    })
}

/// An array of a macro as rows of values. A list is one row.
pub(super) fn rows_of(array: &Array) -> Res<Vec<Vec<&Value>>> {
    let values = array.values();
    match array.dimensions.as_slice() {
        [] => Err(Fault::new(13)),
        [_] => Ok(vec![values.iter().collect()]),
        [rows, cols] => {
            let (rows, cols) = (rows.count as usize, cols.count as usize);
            Ok((0..rows)
                .map(|r| (0..cols).map(|c| &values[r + c * rows]).collect())
                .collect())
        }
        _ => Err(Fault::with(
            13,
            "Only arrays with one or two dimensions can be used here.",
        )),
    }
}

impl Machine<'_> {
    pub(super) fn argument(&mut self, value: &Value) -> Res<Expr> {
        let range = match value {
            Value::Missing => return Ok(Expr::Missing),
            Value::Object(o) => o.as_excel().and_then(|t| match t {
                Thing::Range(range) => Some(range.clone()),
                _ => None,
            }),
            Value::Array(array) => {
                if array.values().len() > MAX_FORMULA_ARRAY {
                    return Err(Fault::excel(
                        "The array is too large for a function of a sheet.",
                    ));
                }
                let mut rows = Vec::new();
                for row in rows_of(array)? {
                    let row = row.into_iter().map(|v| {
                        let value = self.plain(v.clone())?;
                        to_model(&value)
                    });
                    rows.push(row.collect::<Res<Vec<_>>>()?);
                }
                if rows.first().is_none_or(Vec::is_empty) {
                    return Err(Fault::new(13));
                }
                return Ok(Expr::Array(rows));
            }
            _ => None,
        };
        let Some(range) = range else {
            let value = self.plain(value.clone())?;
            return to_model(&value).map(Expr::Value);
        };
        let prefix = SheetPrefix {
            name: self.excel.book.sheet(range.sheet)?.name.clone(),
            last: None,
            external: false,
        };
        let areas = range.all()?.into_iter();
        let mut parts: Vec<Expr> = areas
            .map(|a| Expr::Reference(Some(prefix.clone()), reference(a)))
            .collect();
        Ok(match parts.len() {
            1 => parts.remove(0),
            _ => Expr::Union(parts),
        })
    }

    fn answer(&mut self, expr: &Expr) -> Res<Answer> {
        self.excel.book.calculate();
        let key = (self.excel.book.index(self.excel.active)?, 0, 0);
        let answer = Calculator::new(&self.excel.book.model, BUDGET).answer(key, expr);
        self.check()?;
        answer.ok_or_else(|| Fault::excel("This cannot be calculated here."))
    }

    fn answered(&mut self, answer: Answer) -> Res {
        match answer {
            Answer::Cells(places) => {
                let index = places.first().ok_or_else(|| Fault::new(1004))?.0;
                let sheet = self.excel.book.id(index);
                let areas = places
                    .into_iter()
                    .filter(|p| p.0 == index)
                    .map(|p| p.1)
                    .collect();
                Ok(self.excel.range(sheet, areas, By::Cells))
            }
            Answer::Values(array) if array.data.len() == 1 => Ok(from_model(&array.data[0])),
            // One row of results is a plain list.
            Answer::Values(array) if array.rows == 1 => {
                let list = array.data.iter().map(from_model).collect();
                Ok(Value::Array(Array::list(1, list)?.into()))
            }
            Answer::Values(array) => {
                let table = Array::table(array.rows as usize, array.cols as usize, |r, c| {
                    from_model(array.get(r as u32, c as u32))
                })?;
                Ok(Value::Array(table.into()))
            }
        }
    }

    /// Calls a function of a sheet. `raises` says whether an error of the function stops the
    /// macro, as with WorksheetFunction, or is given back, as with Application.
    pub(super) fn worksheet_function(&mut self, name: &str, values: &[Value], raises: bool) -> Res {
        // Names with a dot are written with an underscore, as in Percentile_Inc.
        let function = name.to_uppercase().replace('_', ".");
        if !is_supported(&function) {
            return Err(Fault::with(
                438,
                format!("The function {function} is not available to macros here."),
            ));
        }
        let arguments = values
            .iter()
            .map(|v| self.argument(v))
            .collect::<Res<Vec<_>>>()?;
        let answer = self.answer(&Expr::Call(function.clone(), arguments))?;
        let result = self.answered(answer)?;
        let result = match &result {
            // INDEX and others give a cell, of which the value is wanted.
            Value::Object(o) => match o.as_excel() {
                Some(Thing::Range(range)) if range.first()?.cells() == 1 => {
                    self.plain(result.clone())?
                }
                _ => result,
            },
            _ => result,
        };
        if raises && matches!(result, Value::Error(_)) {
            return Err(Fault::excel(format!(
                "The function {function} found no result."
            )));
        }
        Ok(result)
    }

    pub fn excel_function(&mut self, name: &str, values: &[Value]) -> Res {
        let end = values
            .iter()
            .rposition(|v| !v.is_missing())
            .map_or(0, |at| at + 1);
        match self.worksheet_function(name, &values[..end], false)? {
            Value::Error(_) => Err(Fault::new(5)),
            value => Ok(value),
        }
    }

    /// The value or the cells of a formula, as `[A1]` and Evaluate give them.
    pub fn excel_evaluate(&mut self, text: &str) -> Res {
        let text = text.trim().trim_start_matches('=');
        if let Ok(range) = self.sheet_range(self.excel.active, text) {
            return Ok(range);
        }
        let expr = parse(text).map_err(Fault::excel)?;
        let answer = self.answer(&expr)?;
        self.answered(answer)
    }

    /// The range that an address or a name stands for, as seen from a sheet.
    pub fn sheet_range(&mut self, sheet: u32, text: &str) -> Res {
        let text = text.trim();
        if let Some(area) = Area::parse(text) {
            return Ok(self.excel.cells(sheet, area));
        }
        let wrong = || Fault::excel(format!("\"{text}\" is not a range."));
        // Addresses with a comma are several areas.
        let expr = parse(&format!("({text})")).map_err(|_| wrong())?;
        if !is_reference(&expr) {
            return Err(wrong());
        }
        // Charts and tables that were just made can give the formula its meaning.
        self.excel.book.refresh_for_names()?;
        let key = (self.excel.book.index(sheet)?, 0, 0);
        let answer = Calculator::new(&self.excel.book.model, BUDGET).answer(key, &expr);
        match answer {
            Some(answer @ Answer::Cells(_)) => self.answered(answer),
            _ => Err(wrong()),
        }
    }

    pub fn excel_range_count(&mut self, thing: &Thing) -> Res<Option<usize>> {
        let Thing::Range(range) = thing else {
            return Ok(None);
        };
        Ok(Some(count(range)? as usize))
    }

    pub fn excel_range_item(&mut self, thing: &Thing, at: usize) -> Res {
        let Thing::Range(range) = thing else {
            return Err(Fault::new(51));
        };
        let mut left = at as u64;
        for area in range.all()? {
            let units = units(area, range.by);
            if left >= units {
                left -= units;
                continue;
            }
            let at = left as u32;
            let (item, by) = match range.by {
                By::Rows => (
                    Area {
                        top: area.top + at,
                        bottom: area.top + at,
                        ..area
                    },
                    By::Rows,
                ),
                By::Columns => (
                    Area {
                        left: area.left + at,
                        right: area.left + at,
                        ..area
                    },
                    By::Columns,
                ),
                By::Cells => {
                    let cols = area.cols();
                    (
                        Area::cell(area.top + at / cols, area.left + at % cols),
                        By::Cells,
                    )
                }
            };
            return Ok(self.excel.range(range.sheet, vec![item], by));
        }
        Err(Fault::new(9))
    }
}

fn is_reference(expr: &Expr) -> bool {
    match expr {
        Expr::Reference(..) | Expr::Name(..) | Expr::Table(..) | Expr::Spill(_) => true,
        Expr::Union(parts) => parts.iter().all(is_reference),
        Expr::Range(a, b) | Expr::Intersect(a, b) => is_reference(a) && is_reference(b),
        Expr::Call(name, _) => matches!(name.as_str(), "OFFSET" | "INDIRECT" | "INDEX"),
        _ => false,
    }
}

fn units(area: Area, by: By) -> u64 {
    match by {
        By::Cells => area.cells(),
        By::Rows => u64::from(area.rows()),
        By::Columns => u64::from(area.cols()),
    }
}

/// How many cells, rows, or columns a range has.
pub(super) fn count(range: &Range) -> Res<u64> {
    Ok(range.all()?.iter().map(|a| units(*a, range.by)).sum())
}
