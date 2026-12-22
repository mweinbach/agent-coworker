//! Finding values and working with references.

use std::rc::Rc;

use super::{
    ANY, Function, Kind, Pattern, is_missing, new, number_at, number_of, operands, places, scalar,
};
use crate::sheets::formula::eval::{
    Array, Env, LookupKey, Operand, Place, Res, Stop, area_at, compare, number, to_bool, to_number,
    to_text,
};
use crate::sheets::formula::parse::{Expr, parse};
use crate::sheets::formula::rewrite::quote_sheet;
use crate::sheets::model::{Area, ErrorKind, Value, col_name};

/// Columns shorter than this are searched directly.
const MIN_CACHED_ROWS: u32 = 48;

pub const FUNCTIONS: &[Function] = &[
    operands("MATCH", 2, 3, |env, args| {
        let line = Line::new(env, &args[1])?;
        let kind = number_of(env, args, 2, 1.0)?;
        env.map(&args[..1], |v| {
            let wanted = lookup_value(&v[0])?;
            let found = if kind == 0.0 {
                line.exact(env, wanted, true, false)?
            } else {
                line.sorted(env, wanted, kind > 0.0)?
            };
            found
                .map(|i| number(f64::from(i + 1)))
                .ok_or(ErrorKind::Na.into())
        })
    }),
    operands("XMATCH", 2, 4, |env, args| {
        let line = Line::new(env, &args[1])?;
        let mode = number_of(env, args, 2, 0.0)?;
        let search = number_of(env, args, 3, 1.0)?;
        env.map(&args[..1], |v| {
            let found = line.search(env, lookup_value(&v[0])?, mode, search)?;
            found
                .map(|i| number(f64::from(i + 1)))
                .ok_or(ErrorKind::Na.into())
        })
    }),
    operands("VLOOKUP", 3, 4, |env, args| table_lookup(env, args, true)),
    operands("HLOOKUP", 3, 4, |env, args| table_lookup(env, args, false)),
    new("LOOKUP", 2, 3, Kind::Mixed(lookup, |i| i > 0)),
    operands("XLOOKUP", 3, 6, xlookup),
    new("INDEX", 2, 4, Kind::Mixed(index, |i| i == 0)),
    operands("OFFSET", 3, 5, |env, args| {
        let place = reference(&args[0])?;
        let get = |i, default| number_of(env, args, i, default).map(|v| v.trunc() as i64);
        let area = place.area;
        let area = area_at(
            i64::from(area.top).saturating_add(get(1, 0.0)?),
            i64::from(area.left).saturating_add(get(2, 0.0)?),
            get(3, f64::from(area.rows()))?,
            get(4, f64::from(area.cols()))?,
        )?;
        Ok(Operand::Area(Place { area, ..place }))
    }),
    operands("INDIRECT", 1, 2, |env, args| {
        if !is_missing(args, 1) && !to_bool(&env.single(&args[1])?)? {
            return Err(Stop::Unsupported("INDIRECT with R1C1 references".into()));
        }
        let text = to_text(&env.single(&args[0])?)?;
        let expr = parse(text.trim()).map_err(|_| Stop::Error(ErrorKind::Ref))?;
        if !matches!(expr, Expr::Reference(..) | Expr::Name(..) | Expr::Table(..)) {
            return Err(ErrorKind::Ref.into());
        }
        match env.evaluate(&expr)? {
            found @ (Operand::Area(_) | Operand::Union(_)) => Ok(found),
            _ => Err(ErrorKind::Ref.into()),
        }
    }),
    operands("ROW", 0, 1, |env, args| {
        let Some(arg) = args.first() else {
            return Ok(f64::from(env.key.1 + 1).into());
        };
        let area = env.clip_if_whole(reference(arg)?);
        if env.arrays && area.rows() > 1 {
            let value = |r, _| number(f64::from(area.top + r + 1));
            return Ok(Array::build(area.rows(), 1, value)?.into());
        }
        Ok(f64::from(area.top + 1).into())
    }),
    operands("COLUMN", 0, 1, |env, args| {
        let Some(arg) = args.first() else {
            return Ok(f64::from(env.key.2 + 1).into());
        };
        let area = env.clip_if_whole(reference(arg)?);
        if env.arrays && area.cols() > 1 {
            let value = |_, c| number(f64::from(area.left + c + 1));
            return Ok(Array::build(1, area.cols(), value)?.into());
        }
        Ok(f64::from(area.left + 1).into())
    }),
    operands("ROWS", 1, 1, |env, args| {
        Ok(f64::from(Table::new(env, &args[0])?.rows()).into())
    }),
    operands("COLUMNS", 1, 1, |env, args| {
        Ok(f64::from(Table::new(env, &args[0])?.cols()).into())
    }),
    operands("AREAS", 1, 1, |_, args| {
        Ok((places(&args[0]).ok_or(ErrorKind::Value)?.len() as f64).into())
    }),
    scalar("ADDRESS", 2, 5, |_, v| {
        let (row, col) = (number_at(v, 0, 1.0)?, number_at(v, 1, 1.0)?);
        if !(1.0..=1_048_576.0).contains(&row) || !(1.0..=16_384.0).contains(&col) {
            return Err(ErrorKind::Value.into());
        }
        if v.len() > 3 && !v[3].is_empty() && !to_bool(&v[3])? {
            return Err(Stop::Unsupported("ADDRESS with R1C1 references".into()));
        }
        let kind = number_at(v, 2, 1.0)?;
        let (row_sign, col_sign) = match kind as i64 {
            0 | 1 => ("$", "$"),
            2 => ("$", ""),
            3 => ("", "$"),
            4 => ("", ""),
            _ => return Err(ErrorKind::Value.into()),
        };
        let sheet = match v.get(4) {
            Some(Value::Empty) | None => String::new(),
            Some(name) => format!("{}!", quote_sheet(&to_text(name)?)),
        };
        let name = col_name(col as u32 - 1);
        Ok(Value::text(format!(
            "{sheet}{col_sign}{name}{row_sign}{}",
            row as u32
        )))
    }),
    scalar("HYPERLINK", 1, 2, |_, v| {
        Ok(v.get(1).unwrap_or(&v[0]).clone())
    }),
    operands("FORMULATEXT", 1, 1, |env, args| {
        each_formula(env, &args[0], |formula| match formula {
            Some(formula) => Value::text(format!("={formula}")),
            None => Value::Error(ErrorKind::Na),
        })
    }),
    operands("ISFORMULA", 1, 1, |env, args| {
        each_formula(env, &args[0], |formula| Value::Bool(formula.is_some()))
    }),
    operands("SHEET", 0, 1, |env, args| {
        let sheet = match args.first() {
            None => env.key.0,
            Some(Operand::Area(place)) => place.sheet,
            Some(other) => env
                .book()
                .sheet_index(&to_text(&env.single(other)?)?)
                .ok_or(ErrorKind::Na)?,
        };
        Ok((sheet as f64 + 1.0).into())
    }),
    operands("SHEETS", 0, 0, |env, _| {
        Ok((env.book().sheets.len() as f64).into())
    }),
    operands("CELL", 2, 2, |env, args| {
        let place = reference(&args[1])?;
        let (row, col) = (place.area.top, place.area.left);
        let what = to_text(&env.single(&args[0])?)?.to_lowercase();
        Ok(match what.as_str() {
            "address" => Value::text(format!("${}${}", col_name(col), row + 1)).into(),
            "row" => f64::from(row + 1).into(),
            "col" => f64::from(col + 1).into(),
            "contents" => env.cell(place.sheet, row, col)?.into(),
            "type" => Value::text(match env.cell(place.sheet, row, col)? {
                Value::Empty => "b",
                Value::Text(_) => "l",
                _ => "v",
            })
            .into(),
            _ => return Err(Stop::Unsupported(format!("CELL with \"{what}\""))),
        })
    }),
    new(
        "TRANSPOSE",
        1,
        1,
        Kind::Arrays(|env, args| {
            let a = env.array(&args[0])?;
            Ok(Array::build(a.cols, a.rows, |r, c| a.get(c, r).clone())?.into())
        }),
    ),
    operands("SINGLE", 1, ANY, |env, args| {
        Ok(env.single(&args[0])?.into())
    }),
];

impl Env<'_> {
    fn clip_if_whole(&self, place: Place) -> Area {
        self.clip(place).area
    }
}

fn reference(operand: &Operand) -> Res<Place> {
    match operand {
        Operand::Area(place) => Ok(*place),
        Operand::Union(places) => places.first().copied().ok_or(ErrorKind::Ref.into()),
        Operand::Value(Value::Error(e)) => Err((*e).into()),
        _ => Err(ErrorKind::Value.into()),
    }
}

fn lookup_value(value: &Value) -> Res<&Value> {
    match value {
        Value::Error(e) => Err((*e).into()),
        Value::Empty => Ok(&Value::Number(0.0)),
        value => Ok(value),
    }
}

/// Cells or an array, read one at a time.
#[derive(Clone)]
enum Table {
    Area(Place),
    Array(Rc<Array>),
}

impl Table {
    fn new(env: &Env<'_>, operand: &Operand) -> Res<Self> {
        Ok(match operand {
            Operand::Area(place) => Self::Area(*place),
            Operand::Array(array) => Self::Array(array.clone()),
            Operand::Value(Value::Error(e)) => return Err((*e).into()),
            other => Self::Array(env.array(other)?),
        })
    }

    fn rows(&self) -> u32 {
        match self {
            Self::Area(place) => place.area.rows(),
            Self::Array(array) => array.rows,
        }
    }

    fn cols(&self) -> u32 {
        match self {
            Self::Area(place) => place.area.cols(),
            Self::Array(array) => array.cols,
        }
    }

    fn get(&self, env: &Env<'_>, row: u32, col: u32) -> Res<Value> {
        match self {
            Self::Area(p) => env.cell(p.sheet, p.area.top + row, p.area.left + col),
            Self::Array(array) => {
                env.spend(1)?;
                Ok(array.get(row, col).clone())
            }
        }
    }

    fn part(&self, rows: (u32, u32), cols: (u32, u32)) -> Res {
        Ok(match self {
            Self::Area(p) => Operand::Area(Place {
                sheet: p.sheet,
                area: Area {
                    top: p.area.top + rows.0,
                    bottom: p.area.top + rows.1,
                    left: p.area.left + cols.0,
                    right: p.area.left + cols.1,
                },
            }),
            Self::Array(a) => Array::build(rows.1 - rows.0 + 1, cols.1 - cols.0 + 1, |r, c| {
                a.get(rows.0 + r, cols.0 + c).clone()
            })?
            .into(),
        })
    }

    /// One column when `vertical`, or one row.
    fn line(&self, index: u32, vertical: bool) -> Res<Line> {
        if index >= if vertical { self.cols() } else { self.rows() } {
            return Err(ErrorKind::Ref.into());
        }
        Ok(Line {
            table: self.clone(),
            index,
            vertical,
        })
    }
}

/// One row or column of values.
struct Line {
    table: Table,
    index: u32,
    vertical: bool,
}

impl Line {
    fn new(env: &Env<'_>, operand: &Operand) -> Res<Self> {
        let table = Table::new(env, operand)?;
        let vertical = table.cols() == 1;
        if !vertical && table.rows() != 1 {
            return Err(ErrorKind::Na.into());
        }
        table.line(0, vertical)
    }

    fn len(&self) -> u32 {
        if self.vertical {
            self.table.rows()
        } else {
            self.table.cols()
        }
    }

    fn get(&self, env: &Env<'_>, i: u32) -> Res<Value> {
        if i >= self.len() {
            return Err(ErrorKind::Na.into());
        }
        if self.vertical {
            self.table.get(env, i, self.index)
        } else {
            self.table.get(env, self.index, i)
        }
    }

    fn place(&self) -> Option<Place> {
        let Table::Area(place) = &self.table else {
            return None;
        };
        let mut area = place.area;
        if self.vertical {
            area.left += self.index;
            area.right = area.left;
        } else {
            area.top += self.index;
            area.bottom = area.top;
        }
        Some(Place { area, ..*place })
    }

    /// Visits values with their position, and stops when the closure returns false.
    fn scan(&self, env: &Env<'_>, mut visit: impl FnMut(u32, &Value) -> bool) -> Res<()> {
        if let Some(place) = self.place() {
            let mut going = true;
            return env.visit(place, |row, col, value| {
                let i = if self.vertical {
                    row - place.area.top
                } else {
                    col - place.area.left
                };
                going = going && visit(i, value);
                Ok(())
            });
        }
        for i in 0..self.len() {
            if !visit(i, &self.get(env, i)?) {
                break;
            }
        }
        Ok(())
    }

    /// The first or last value that equals `wanted`.
    fn exact(
        &self,
        env: &Env<'_>,
        wanted: &Value,
        wildcards: bool,
        last: bool,
    ) -> Res<Option<u32>> {
        let pattern = match wanted {
            Value::Text(text) if wildcards => {
                Some(Pattern::new(text)).filter(Pattern::has_wildcards)
            }
            _ => None,
        };
        if pattern.is_none()
            && !last
            && self.vertical
            && let Some(place) = self.place()
            && place.area.rows() >= MIN_CACHED_ROWS
            && let Some(key) = LookupKey::of(wanted)
        {
            let known = env.session.lookups.borrow().columns.get(&place).cloned();
            let column = match known {
                Some(column) => column,
                None => {
                    let mut column = std::collections::HashMap::new();
                    self.scan(env, |i, value| {
                        if let Some(key) = LookupKey::of(value) {
                            column.entry(key).or_insert(i);
                        }
                        true
                    })?;
                    let column = Rc::new(column);
                    env.session
                        .lookups
                        .borrow_mut()
                        .columns
                        .insert(place, column.clone());
                    column
                }
            };
            return Ok(column.get(&key).copied());
        }
        let mut found = None;
        self.scan(env, |i, value| {
            let same = match (&pattern, value) {
                (Some(pattern), Value::Text(text)) => pattern.matches(text),
                (Some(_), _) | (_, Value::Empty) => false,
                (None, value) => {
                    std::mem::discriminant(value) == std::mem::discriminant(wanted)
                        && compare(value, wanted).is_eq()
                }
            };
            if same {
                found = Some(i);
            }
            !same || last
        })?;
        Ok(found)
    }

    /// Searches values in order for the last one not past `wanted`, halving the line each time.
    fn sorted(&self, env: &Env<'_>, wanted: &Value, ascending: bool) -> Res<Option<u32>> {
        let mut found = None;
        let (mut low, mut high) = (0u32, self.used_len(env));
        while low < high {
            let middle = low + (high - low) / 2;
            // Values of another type do not take part, so look to the left for one that does.
            let mut at = middle;
            let value = loop {
                let value = self.get(env, at)?;
                if std::mem::discriminant(&value) == std::mem::discriminant(wanted) {
                    break Some(value);
                }
                if at == low {
                    break None;
                }
                at -= 1;
            };
            let Some(value) = value else {
                low = middle + 1;
                continue;
            };
            let order = compare(&value, wanted);
            if order.is_eq() || order.is_lt() == ascending {
                found = Some(at);
                low = middle + 1;
            } else {
                high = at;
            }
        }
        Ok(found)
    }

    /// Cells after the last stored one are empty and cannot match.
    fn used_len(&self, env: &Env<'_>) -> u32 {
        match self.place() {
            Some(place) if self.vertical => {
                let last = env
                    .book()
                    .sheets
                    .get(place.sheet)
                    .and_then(|s| s.rows.last())
                    .map_or(0, |r| r.0 + 1);
                self.len().min(last.saturating_sub(place.area.top))
            }
            _ => self.len(),
        }
    }

    /// The search modes of XLOOKUP and XMATCH.
    fn search(&self, env: &Env<'_>, wanted: &Value, mode: f64, search: f64) -> Res<Option<u32>> {
        let last = search < 0.0;
        match mode as i64 {
            0 => self.exact(env, wanted, false, last),
            2 => self.exact(env, wanted, true, last),
            direction @ (-1 | 1) => {
                if let Some(found) = self.exact(env, wanted, false, last)? {
                    return Ok(Some(found));
                }
                let mut best: Option<(u32, Value)> = None;
                self.scan(env, |i, value| {
                    let usable = std::mem::discriminant(value) == std::mem::discriminant(wanted)
                        && (compare(value, wanted).is_lt() == (direction < 0));
                    let closer = usable
                        && best.as_ref().is_none_or(|(_, b)| {
                            let order = compare(value, b);
                            order.is_gt() == (direction < 0) && !order.is_eq()
                                || (last && order.is_eq())
                        });
                    if closer {
                        best = Some((i, value.clone()));
                    }
                    true
                })?;
                Ok(best.map(|b| b.0))
            }
            _ => Err(ErrorKind::Value.into()),
        }
    }
}

/// Answers something about the formula of each cell.
fn each_formula(env: &Env<'_>, arg: &Operand, answer: impl Fn(Option<&str>) -> Value) -> Res {
    let place = reference(arg)?;
    let area = env.clip_if_whole(place);
    let sheet = env.book().sheets.get(place.sheet).ok_or(ErrorKind::Ref)?;
    let of = |row: u32, col: u32| {
        let cell = sheet.cell(area.top + row, area.left + col);
        answer(cell.and_then(|c| c.formula.as_deref()))
    };
    if env.arrays && area.cells() > 1 {
        return Ok(Array::build(area.rows(), area.cols(), of)?.into());
    }
    match of(0, 0) {
        Value::Error(error) => Err(error.into()),
        value => Ok(value.into()),
    }
}

fn table_lookup(env: &Env<'_>, args: &[Operand], vertical: bool) -> Res {
    let table = Table::new(env, &args[1])?;
    let line = table.line(0, vertical)?;
    let approximate =
        is_missing(args, 3) && args.len() < 4 || args.len() > 3 && to_bool(&env.single(&args[3])?)?;
    env.map(&[args[0].clone(), args[2].clone()], |v| {
        let index = match &v[1] {
            Value::Error(e) => return Err((*e).into()),
            value => to_number(value)?.trunc(),
        };
        let wanted = lookup_value(&v[0])?;
        if index < 1.0 {
            return Err(ErrorKind::Value.into());
        }
        let results = table.line(index.min(1e9) as u32 - 1, vertical)?;
        let found = if approximate {
            line.sorted(env, wanted, true)?
        } else {
            line.exact(env, wanted, true, false)?
        };
        Ok(match results.get(env, found.ok_or(ErrorKind::Na)?)? {
            Value::Empty => Value::Number(0.0),
            value => value,
        })
    })
}

fn lookup(env: &Env<'_>, args: &[Operand]) -> Res {
    let (line, results) = if args.len() > 2 {
        (Line::new(env, &args[1])?, Line::new(env, &args[2])?)
    } else {
        let table = Table::new(env, &args[1])?;
        if table.cols() > table.rows() {
            (table.line(0, false)?, table.line(table.rows() - 1, false)?)
        } else {
            (table.line(0, true)?, table.line(table.cols() - 1, true)?)
        }
    };
    env.map(&args[..1], |v| {
        let found = line.sorted(env, lookup_value(&v[0])?, true)?;
        results.get(env, found.ok_or(ErrorKind::Na)?)
    })
}

fn xlookup(env: &Env<'_>, args: &[Operand]) -> Res {
    let line = Line::new(env, &args[1])?;
    let results = Table::new(env, &args[2])?;
    let across = if line.vertical {
        results.rows()
    } else {
        results.cols()
    };
    if across != line.len() {
        return Err(ErrorKind::Value.into());
    }
    let mode = number_of(env, args, 4, 0.0)?;
    let search = number_of(env, args, 5, 1.0)?;
    let many = match &args[0] {
        Operand::Array(_) => true,
        Operand::Area(place) => env.arrays && place.area.cells() > 1,
        _ => false,
    };
    let not_found = |stop: Stop| match args.get(3) {
        None | Some(Operand::Missing) => Err(stop),
        Some(other) => Ok(other.clone()),
    };
    if !many {
        let wanted = env.single(&args[0])?;
        let Some(at) = line.search(env, lookup_value(&wanted)?, mode, search)? else {
            return not_found(ErrorKind::Na.into());
        };
        return if line.vertical {
            results.part((at, at), (0, results.cols() - 1))
        } else {
            results.part((0, results.rows() - 1), (at, at))
        };
    }
    env.map(&args[..1], |v| {
        match line.search(env, lookup_value(&v[0])?, mode, search)? {
            Some(at) if line.vertical => results.get(env, at, 0),
            Some(at) => results.get(env, 0, at),
            None => env.single(&not_found(ErrorKind::Na.into())?),
        }
    })
}

fn index(env: &Env<'_>, args: &[Operand]) -> Res {
    let table = match (&args[0], number_of(env, args, 3, 1.0)?) {
        (Operand::Union(places), n) => {
            let place = places
                .get((n as usize).wrapping_sub(1))
                .ok_or(ErrorKind::Ref)?;
            Table::Area(*place)
        }
        (_, 1.0) => Table::new(env, &args[0])?,
        _ => return Err(ErrorKind::Ref.into()),
    };
    // A single number in a one-row area counts columns.
    let one_row = args.len() < 3 && table.rows() == 1 && table.cols() > 1;
    let is_many = |arg: Option<&Operand>| match arg {
        Some(Operand::Array(_)) => true,
        Some(Operand::Area(place)) => env.arrays && place.area.cells() > 1,
        _ => false,
    };
    let position = |v: f64, size: u32| -> Res<Option<u32>> {
        let v = v.trunc();
        if v < 0.0 {
            return Err(ErrorKind::Value.into());
        }
        if v > f64::from(size) {
            return Err(ErrorKind::Ref.into());
        }
        Ok((v as u32).checked_sub(1))
    };
    if is_many(args.get(1)) || is_many(args.get(2)) {
        let mut wanted = vec![args[1].clone()];
        wanted.extend(args.get(2).cloned());
        return env.map(&wanted, |v| {
            let (row, col) = if one_row {
                (1.0, to_number(&v[0])?)
            } else {
                (to_number(&v[0])?, number_at(v, 1, 1.0)?)
            };
            match (position(row, table.rows())?, position(col, table.cols())?) {
                (Some(r), Some(c)) => table.get(env, r, c),
                _ => Err(ErrorKind::Value.into()),
            }
        });
    }
    let (row, col) = if one_row {
        (1.0, number_of(env, args, 1, 0.0)?)
    } else {
        let col = if table.cols() == 1 { 1.0 } else { 0.0 };
        (number_of(env, args, 1, 0.0)?, number_of(env, args, 2, col)?)
    };
    let span = |position: Option<u32>, size: u32| position.map_or((0, size - 1), |p| (p, p));
    let rows = span(position(row, table.rows())?, table.rows());
    let cols = span(position(col, table.cols())?, table.cols());
    table.part(rows, cols)
}
