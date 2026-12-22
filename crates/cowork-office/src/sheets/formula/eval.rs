//! Calculates one formula against the values in a workbook.

use std::cell::{Cell as Shared, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::functions::{Kind, find};
use super::parse::{BinaryOp, Expr, parse};
use super::rewrite::wrapping_shift;
use super::token::{SheetPrefix, Tok, same_name, tokenize};
use crate::sheets::input::{parse_date_time, parse_number};
use crate::sheets::model::{Area, ErrorKind, MAX_COLS, MAX_ROWS, Value, Workbook};
use crate::sheets::numfmt::full_precision;

/// Largest array a formula can build.
pub const MAX_ARRAY_CELLS: u64 = 1_000_000;
/// Work of a call to a LAMBDA, next to that of its parts.
const CALL_WORK: u64 = 10;
/// Bytes of text that count as one cell when a formula makes them, which also limits the memory
/// they take, and when it reads them.
const MADE_BYTES: usize = 2;
const READ_BYTES: usize = 8;
/// The clock is read each time this much work is done.
const CLOCK_WORK: u64 = 1 << 16;
/// Only stops what the count of work misses, so that results do not depend on the machine.
const MAX_TIME: Duration = Duration::from_secs(60);
const MAX_CALL_DEPTH: u32 = 1024;
/// Deepest nesting of parts while a formula is calculated.
const MAX_LEVEL: u32 = 4000;

/// A cell anywhere in the workbook: sheet, row, column.
pub type Key = (usize, u32, u32);

/// Why a calculation stopped.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// The formula's result is this error.
    Error(ErrorKind),
    /// Another formula has to be calculated first.
    Pending(Key),
    /// The formula uses something that is not known here.
    Unsupported(String),
    TooMuchWork,
}

impl From<ErrorKind> for Stop {
    fn from(error: ErrorKind) -> Self {
        Self::Error(error)
    }
}

pub type Res<T = Operand> = Result<T, Stop>;

#[derive(Debug, Clone, PartialEq)]
pub struct Array {
    pub rows: u32,
    pub cols: u32,
    /// Row by row.
    pub data: Vec<Value>,
}

impl Array {
    pub fn new(rows: u32, cols: u32, data: Vec<Value>) -> Self {
        debug_assert_eq!(data.len() as u64, u64::from(rows) * u64::from(cols));
        Self { rows, cols, data }
    }

    pub fn build(rows: u32, cols: u32, mut value: impl FnMut(u32, u32) -> Value) -> Res<Self> {
        if u64::from(rows) * u64::from(cols) > MAX_ARRAY_CELLS {
            return Err(Stop::TooMuchWork);
        }
        if rows == 0 || cols == 0 {
            return Err(Stop::Error(ErrorKind::Calc));
        }
        let mut data = Vec::with_capacity((rows * cols) as usize);
        for r in 0..rows {
            for c in 0..cols {
                data.push(value(r, c));
            }
        }
        Ok(Self { rows, cols, data })
    }

    pub fn single(value: Value) -> Self {
        Self::new(1, 1, vec![value])
    }

    pub fn get(&self, row: u32, col: u32) -> &Value {
        &self.data[row as usize * self.cols as usize + col as usize]
    }

    /// The value at a position when the array is stretched to a larger shape.
    pub fn stretched(&self, row: u32, col: u32) -> Value {
        let row = if self.rows == 1 { 0 } else { row };
        let col = if self.cols == 1 { 0 } else { col };
        if row < self.rows && col < self.cols {
            self.get(row, col).clone()
        } else {
            Value::Error(ErrorKind::Na)
        }
    }

    pub fn row(&self, row: u32) -> &[Value] {
        let start = row as usize * self.cols as usize;
        &self.data[start..start + self.cols as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Place {
    pub sheet: usize,
    pub area: Area,
}

#[derive(Debug)]
pub struct Lambda {
    pub params: Vec<String>,
    pub body: Expr,
    variables: Option<Rc<Variable>>,
}

#[derive(Debug, Clone)]
pub enum Operand {
    Value(Value),
    Array(Rc<Array>),
    Area(Place),
    Union(Rc<Vec<Place>>),
    Lambda(Rc<Lambda>),
    Missing,
}

impl From<Value> for Operand {
    fn from(value: Value) -> Self {
        Self::Value(value)
    }
}

impl From<f64> for Operand {
    fn from(value: f64) -> Self {
        Self::Value(number(value))
    }
}

impl From<Array> for Operand {
    fn from(array: Array) -> Self {
        if array.data.len() == 1 {
            Self::Value(array.data[0].clone())
        } else {
            Self::Array(Rc::new(array))
        }
    }
}

#[derive(Debug)]
struct Variable {
    name: String,
    value: Operand,
    next: Option<Rc<Variable>>,
}

/// A number as a cell value. Excel has no infinity.
pub fn number(value: f64) -> Value {
    if value.is_finite() {
        Value::Number(if value == 0.0 { 0.0 } else { value })
    } else {
        Value::Error(ErrorKind::Num)
    }
}

/// How far the calculation of the workbook has come, as seen by one formula.
pub trait Progress {
    /// Whether the cell holds a formula whose value is not known yet.
    fn is_pending(&self, key: Key) -> bool;
    /// The first formula in the area whose value is not known yet.
    fn pending_in(&self, place: Place) -> Option<Key>;
}

/// The work that is left before a calculation gives up, counted in cells that are read.
pub struct Budget {
    left: Shared<u64>,
    end: Instant,
}

impl Budget {
    pub fn new(cells: u64) -> Self {
        Self {
            left: Shared::new(cells),
            end: Instant::now() + MAX_TIME,
        }
    }

    fn spend(&self, cells: u64) -> Res<()> {
        let left = self.left.get();
        let rest = left
            .checked_sub(cells)
            .filter(|rest| rest / CLOCK_WORK == left / CLOCK_WORK || Instant::now() < self.end);
        self.left.set(rest.unwrap_or(0));
        rest.map(|_| ()).ok_or(Stop::TooMuchWork)
    }
}

/// Everything formulas share while a workbook is calculated.
pub struct Session<'a> {
    pub book: &'a Workbook,
    pub progress: &'a dyn Progress,
    pub budget: &'a Budget,
    pub lookups: &'a RefCell<LookupCache>,
    /// The current time as a serial of the workbook's date system.
    pub now: f64,
    pub level: Shared<u32>,
}

/// Rows of the first match by value, for columns that are searched again and again.
#[derive(Default)]
pub struct LookupCache {
    pub columns: HashMap<Place, Rc<HashMap<LookupKey, u32>>>,
    /// Defined names by the place they are used from.
    names: HashMap<(usize, String, u32, u32), Rc<Expr>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LookupKey {
    Number(u64),
    Text(String),
    Bool(bool),
}

impl LookupKey {
    pub fn of(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Number(v) => Self::Number(rounded(*v).to_bits()),
            Value::Text(text) => Self::Text(text.to_lowercase()),
            Value::Bool(v) => Self::Bool(*v),
            Value::Empty | Value::Error(_) => return None,
        })
    }
}

/// A number at the 15 digits Excel compares.
fn rounded(value: f64) -> f64 {
    if value == 0.0 {
        return 0.0;
    }
    format!("{value:.14e}").parse().unwrap_or(value)
}

/// The place a formula is calculated for.
#[derive(Clone)]
pub struct Env<'a> {
    pub session: &'a Session<'a>,
    pub key: Key,
    /// Whether areas are used as arrays instead of picking the value in line with the cell.
    pub arrays: bool,
    variables: Option<Rc<Variable>>,
    depth: u32,
}

impl<'a> Env<'a> {
    pub fn new(session: &'a Session<'a>, key: Key, arrays: bool) -> Self {
        Self {
            session,
            key,
            arrays,
            variables: None,
            depth: 0,
        }
    }

    pub fn book(&self) -> &'a Workbook {
        self.session.book
    }

    pub fn with_arrays(&self) -> Self {
        Self {
            arrays: true,
            ..self.clone()
        }
    }

    pub fn with_variable(&self, name: &str, value: Operand) -> Self {
        let next = self.variables.clone();
        Self {
            variables: Some(Rc::new(Variable {
                name: name.to_owned(),
                value,
                next,
            })),
            ..self.clone()
        }
    }

    pub fn spend(&self, cells: u64) -> Res<()> {
        self.session.budget.spend(cells)
    }

    /// Counts text that was just made. Text that something else holds as well is only passed on.
    fn spend_made(&self, value: &Value) -> Res<()> {
        match value {
            Value::Text(text) if Arc::strong_count(text) == 1 => {
                self.spend((text.len() / MADE_BYTES) as u64)
            }
            _ => Ok(()),
        }
    }

    fn spend_read(&self, values: &[Value]) -> Res<()> {
        let bytes = values.iter().map(|value| match value {
            Value::Text(text) => text.len(),
            _ => 0,
        });
        self.spend((bytes.sum::<usize>() / READ_BYTES) as u64)
    }

    /// The value of a cell, once its formula is calculated.
    pub fn cell(&self, sheet: usize, row: u32, col: u32) -> Res<Value> {
        self.spend(1)?;
        if self.session.progress.is_pending((sheet, row, col)) {
            return Err(Stop::Pending((sheet, row, col)));
        }
        Ok(self
            .book()
            .sheets
            .get(sheet)
            .and_then(|s| s.cell(row, col))
            .map(|c| c.value.clone())
            .unwrap_or_default())
    }

    /// Visits the stored cells of an area, row by row.
    pub fn visit(
        &self,
        place: Place,
        mut visit: impl FnMut(u32, u32, &Value) -> Res<()>,
    ) -> Res<()> {
        if let Some(key) = self.session.progress.pending_in(place) {
            return Err(Stop::Pending(key));
        }
        let Some(sheet) = self.book().sheets.get(place.sheet) else {
            return Err(ErrorKind::Ref.into());
        };
        for (&row, data) in sheet.rows.range(place.area.top..=place.area.bottom) {
            let cells = data.cells_in(place.area.left, place.area.right);
            self.spend(cells.len() as u64 + 1)?;
            for (col, cell) in cells {
                visit(row, *col, &cell.value)?;
            }
        }
        Ok(())
    }

    /// The part of an area that can hold anything, so whole columns stay cheap.
    pub fn clip(&self, place: Place) -> Place {
        let mut area = place.area;
        if let Some(sheet) = self.book().sheets.get(place.sheet) {
            if area.is_all_rows() {
                let last = sheet.rows.last_key_value().map_or(0, |r| *r.0);
                area.bottom = area.bottom.min(last);
            }
            if area.is_all_cols() {
                let last = sheet
                    .rows
                    .range(area.top..=area.bottom)
                    .filter_map(|r| r.1.cells.last())
                    .map(|c| c.0)
                    .max();
                area.right = area.right.min(last.unwrap_or(0));
            }
        }
        Place { area, ..place }
    }

    /// The values of an area as an array.
    pub fn load(&self, place: Place) -> Res<Array> {
        let place = self.clip(place);
        let area = place.area;
        if area.cells() > MAX_ARRAY_CELLS {
            return Err(Stop::TooMuchWork);
        }
        self.spend(area.cells())?;
        let mut data = vec![Value::Empty; area.cells() as usize];
        self.visit(place, |row, col, value| {
            let at = (row - area.top) as usize * area.cols() as usize + (col - area.left) as usize;
            data[at] = value.clone();
            Ok(())
        })?;
        Ok(Array::new(area.rows(), area.cols(), data))
    }

    pub fn array(&self, operand: &Operand) -> Res<Rc<Array>> {
        Ok(match operand {
            Operand::Value(value) => Rc::new(Array::single(value.clone())),
            Operand::Array(array) => {
                self.spend(array.data.len() as u64)?;
                array.clone()
            }
            Operand::Area(place) => Rc::new(self.load(*place)?),
            Operand::Missing => Rc::new(Array::single(Value::Empty)),
            Operand::Union(_) => return Err(ErrorKind::Value.into()),
            Operand::Lambda(_) => return Err(ErrorKind::Calc.into()),
        })
    }

    /// One value from an operand. Areas give the value in line with the formula's cell.
    pub fn single(&self, operand: &Operand) -> Res<Value> {
        match operand {
            Operand::Value(value) => Ok(value.clone()),
            Operand::Missing => Ok(Value::Empty),
            Operand::Array(array) => Ok(array.data[0].clone()),
            Operand::Union(_) => Err(ErrorKind::Value.into()),
            Operand::Lambda(_) => Err(ErrorKind::Calc.into()),
            Operand::Area(Place { sheet, area }) => {
                let (_, row, col) = self.key;
                let (row, col) = match (area.rows(), area.cols()) {
                    (1, 1) => (area.top, area.left),
                    (_, 1) if (area.top..=area.bottom).contains(&row) => (row, area.left),
                    (1, _) if (area.left..=area.right).contains(&col) => (area.top, col),
                    _ => return Err(ErrorKind::Value.into()),
                };
                self.cell(*sheet, row, col)
            }
        }
    }

    pub fn sheet_of(&self, prefix: &Option<SheetPrefix>) -> Res<usize> {
        let Some(prefix) = prefix else {
            return Ok(self.key.0);
        };
        if prefix.external {
            return Err(Stop::Unsupported("a reference to another file".into()));
        }
        if prefix.last.is_some() {
            return Err(Stop::Unsupported("a reference across sheets".into()));
        }
        self.book()
            .sheet_index(&prefix.name)
            .ok_or(Stop::Error(ErrorKind::Ref))
    }

    pub fn evaluate(&self, expr: &Expr) -> Res {
        let level = self.session.level.get();
        if level >= MAX_LEVEL {
            return Err(Stop::TooMuchWork);
        }
        self.spend(1)?;
        self.session.level.set(level + 1);
        let result = self.try_evaluate(expr);
        self.session.level.set(level);
        match &result {
            Err(Stop::Error(error)) => return Ok(Value::Error(*error).into()),
            Ok(Operand::Value(value)) => self.spend_made(value)?,
            Ok(Operand::Array(array)) if Rc::strong_count(array) == 1 => {
                self.spend(array.data.len() as u64)?;
            }
            _ => {}
        }
        result
    }

    fn try_evaluate(&self, expr: &Expr) -> Res {
        match expr {
            Expr::Value(value) => Ok(value.clone().into()),
            Expr::Missing => Ok(Operand::Missing),
            Expr::Array(rows) => {
                let cols = rows[0].len() as u32;
                Ok(Array::new(rows.len() as u32, cols, rows.concat()).into())
            }
            Expr::Reference(prefix, reference) => {
                if let Some(prefix) = prefix
                    && let Some(last) = &prefix.last
                    && !prefix.external
                {
                    return self.across_sheets(&prefix.name, last, reference.area());
                }
                Ok(Operand::Area(Place {
                    sheet: self.sheet_of(prefix)?,
                    area: reference.area(),
                }))
            }
            Expr::Name(prefix, name) => self.name(prefix, name),
            Expr::Table(name, columns) => {
                table_place(self.book(), self.key, name, columns).map(Operand::Area)
            }
            Expr::Negate(inner) => {
                let value = self.evaluate(inner)?;
                self.map(&[value], |v| Ok(number(-to_number(&v[0])?)))
            }
            Expr::Plus(inner) => self.evaluate(inner),
            Expr::Percent(inner) => {
                let value = self.evaluate(inner)?;
                self.map(&[value], |v| Ok(number(to_number(&v[0])? / 100.0)))
            }
            Expr::Binary(op, left, right) => {
                let left = self.evaluate(left)?;
                let right = self.evaluate(right)?;
                self.map(&[left, right], |v| binary(*op, &v[0], &v[1]))
            }
            Expr::Range(first, last) => {
                let (first, last) = (self.evaluate(first)?, self.evaluate(last)?);
                match (first, last) {
                    (Operand::Area(a), Operand::Area(b)) if a.sheet == b.sheet => {
                        let area = a.area.union(b.area);
                        Ok(Operand::Area(Place { area, ..a }))
                    }
                    (Operand::Value(Value::Error(e)), _) | (_, Operand::Value(Value::Error(e))) => {
                        Err(e.into())
                    }
                    _ => Err(ErrorKind::Value.into()),
                }
            }
            Expr::Intersect(first, last) => match (self.evaluate(first)?, self.evaluate(last)?) {
                (Operand::Area(a), Operand::Area(b)) if a.sheet == b.sheet => {
                    let area = a.area.intersect(b.area).ok_or(ErrorKind::Null)?;
                    Ok(Operand::Area(Place { area, ..a }))
                }
                _ => Err(ErrorKind::Value.into()),
            },
            Expr::Union(parts) => {
                let mut places = Vec::new();
                for part in parts {
                    match self.evaluate(part)? {
                        Operand::Area(place) => places.push(place),
                        Operand::Union(more) => places.extend(more.iter()),
                        Operand::Value(Value::Error(e)) => return Err(e.into()),
                        _ => return Err(ErrorKind::Value.into()),
                    }
                }
                Ok(Operand::Union(Rc::new(places)))
            }
            Expr::Spill(inner) => match self.evaluate(inner)? {
                Operand::Area(place) if place.area.cells() == 1 => {
                    let cell = self
                        .book()
                        .sheets
                        .get(place.sheet)
                        .and_then(|s| s.cell(place.area.top, place.area.left));
                    let area = cell.and_then(|c| c.array()).ok_or(ErrorKind::Ref)?;
                    Ok(Operand::Area(Place { area, ..place }))
                }
                _ => Err(ErrorKind::Ref.into()),
            },
            Expr::Single(inner) => {
                let operand = self.evaluate(inner)?;
                Ok(self.single(&operand)?.into())
            }
            Expr::Call(name, args) => self.call(name, args),
            Expr::Invoke(callee, args) => match self.evaluate(callee)? {
                Operand::Lambda(lambda) => {
                    let args = self.evaluate_all(args)?;
                    self.apply(&lambda, args)
                }
                Operand::Value(Value::Error(e)) => Err(e.into()),
                _ => Err(ErrorKind::Ref.into()),
            },
        }
    }

    fn across_sheets(&self, first: &str, last: &str, area: Area) -> Res {
        let find = |name| {
            self.book()
                .sheet_index(name)
                .ok_or(Stop::Error(ErrorKind::Ref))
        };
        let (a, b) = (find(first)?, find(last)?);
        let places = (a.min(b)..=a.max(b))
            .map(|sheet| Place { sheet, area })
            .collect();
        Ok(Operand::Union(Rc::new(places)))
    }

    fn name(&self, prefix: &Option<SheetPrefix>, name: &str) -> Res {
        if prefix.is_none() {
            let mut variable = self.variables.as_ref();
            while let Some(v) = variable {
                if v.name.eq_ignore_ascii_case(name) {
                    return Ok(v.value.clone());
                }
                variable = v.next.as_ref();
            }
        }
        let sheet = self.sheet_of(prefix)?;
        let expr = self.name_formula(sheet, name)?;
        let env = Env {
            variables: None,
            ..self.deeper()?
        };
        env.evaluate(&expr)
    }

    fn name_formula(&self, sheet: usize, name: &str) -> Res<Rc<Expr>> {
        let formula = find_name(self.book(), sheet, name).ok_or(ErrorKind::Name)?;
        // References without dollar signs count from the cell that uses the name.
        let relative = is_relative(formula);
        let (row, col) = if relative {
            (self.key.1, self.key.2)
        } else {
            (0, 0)
        };
        let key = (sheet, name.to_ascii_lowercase(), row, col);
        if let Some(expr) = self.session.lookups.borrow().names.get(&key) {
            return Ok(expr.clone());
        }
        let expr = name_expr(formula, row, col)
            .map_err(|_| Stop::Unsupported(format!("the name {name}, which cannot be read")))?;
        let expr = Rc::new(expr);
        self.session
            .lookups
            .borrow_mut()
            .names
            .insert(key, expr.clone());
        Ok(expr)
    }

    fn deeper(&self) -> Res<Self> {
        if self.depth >= MAX_CALL_DEPTH {
            return Err(ErrorKind::Num.into());
        }
        Ok(Self {
            depth: self.depth + 1,
            ..self.clone()
        })
    }

    pub fn evaluate_all(&self, args: &[Expr]) -> Res<Vec<Operand>> {
        args.iter().map(|arg| self.evaluate(arg)).collect()
    }

    pub fn lambda(&self, params: Vec<String>, body: Expr) -> Operand {
        Operand::Lambda(Rc::new(Lambda {
            params,
            body,
            variables: self.variables.clone(),
        }))
    }

    pub fn apply(&self, lambda: &Lambda, args: Vec<Operand>) -> Res {
        if args.len() > lambda.params.len() {
            return Err(ErrorKind::Value.into());
        }
        self.spend(CALL_WORK)?;
        let mut env = Env {
            variables: lambda.variables.clone(),
            ..self.deeper()?
        };
        let missing = std::iter::repeat(Operand::Missing);
        for (name, value) in lambda.params.iter().zip(args.into_iter().chain(missing)) {
            env = env.with_variable(name, value);
        }
        env.evaluate(&lambda.body)
    }

    fn call(&self, name: &str, args: &[Expr]) -> Res {
        let Some(function) = find(name) else {
            // A variable or a defined name can hold a LAMBDA.
            return match self.name(&None, name) {
                Ok(Operand::Lambda(lambda)) => {
                    let args = self.evaluate_all(args)?;
                    self.apply(&lambda, args)
                }
                Err(stop @ (Stop::Pending(_) | Stop::TooMuchWork)) => Err(stop),
                _ => Err(Stop::Unsupported(format!("the function {name}"))),
            };
        };
        if args.len() < function.min || args.len() > function.max {
            return Err(Stop::Unsupported(format!(
                "{name} with {} arguments",
                args.len()
            )));
        }
        match function.kind {
            Kind::Lazy(run) => run(self, args),
            Kind::Operands(run) => run(self, &self.evaluate_all(args)?),
            Kind::Arrays(run) => {
                let env = self.with_arrays();
                run(&env, &env.evaluate_all(args)?)
            }
            Kind::Mixed(run, is_array) => {
                let wide = self.with_arrays();
                let args = args.iter().enumerate().map(|(i, arg)| {
                    if is_array(i) {
                        wide.evaluate(arg)
                    } else {
                        self.evaluate(arg)
                    }
                });
                run(self, &args.collect::<Res<Vec<_>>>()?)
            }
            Kind::Scalar(run) => {
                let args = self.evaluate_all(args)?;
                self.map(&args, |values| {
                    if let Some(Value::Error(e)) =
                        values.iter().find(|v| matches!(v, Value::Error(_)))
                    {
                        return Err(Stop::Error(*e));
                    }
                    run(self, values)
                })
            }
            Kind::Check(run) => {
                let args = self.evaluate_all(args)?;
                self.map(&args, |values| run(self, values))
            }
        }
    }

    /// Runs `apply` on single values, or on each position when an operand is an array.
    pub fn map(&self, args: &[Operand], apply: impl Fn(&[Value]) -> Res<Value>) -> Res {
        let finish = |result: Res<Value>| match result {
            Err(Stop::Error(e)) => Ok(Value::Error(e)),
            result => result,
        };
        let is_many = |arg: &Operand| match arg {
            Operand::Array(_) => true,
            Operand::Area(place) => self.arrays && place.area.cells() > 1,
            _ => false,
        };
        if !args.iter().any(is_many) {
            let mut values = Vec::with_capacity(args.len());
            for arg in args {
                values.push(finish(self.single(arg))?);
            }
            self.spend_read(&values)?;
            return Ok(finish(apply(&values))?.into());
        }
        let mut arrays = Vec::with_capacity(args.len());
        for arg in args {
            arrays.push(if is_many(arg) {
                self.array(arg)?
            } else {
                Rc::new(Array::single(finish(self.single(arg))?))
            });
        }
        let rows = arrays.iter().map(|a| a.rows).max().unwrap_or(1);
        let cols = arrays.iter().map(|a| a.cols).max().unwrap_or(1);
        let cells = u64::from(rows) * u64::from(cols);
        if cells > MAX_ARRAY_CELLS {
            return Err(Stop::TooMuchWork);
        }
        self.spend(cells)?;
        let mut data = Vec::with_capacity(cells as usize);
        let mut values = vec![Value::Empty; args.len()];
        for r in 0..rows {
            for c in 0..cols {
                for (value, array) in values.iter_mut().zip(&arrays) {
                    *value = array.stretched(r, c);
                }
                self.spend_read(&values)?;
                let value = finish(apply(&values))?;
                self.spend_made(&value)?;
                data.push(value);
            }
        }
        Ok(Array::new(rows, cols, data).into())
    }
}

fn is_relative(formula: &str) -> bool {
    let relative = |c: super::token::Corner| {
        c.row.is_some() && !c.row_fixed || c.col.is_some() && !c.col_fixed
    };
    tokenize(formula).is_ok_and(|tokens| {
        tokens.iter().any(|t| {
            matches!(&t.tok, Tok::Reference(_, r) if relative(r.first) || r.last.is_some_and(relative))
        })
    })
}

/// The formula of a name as seen from a cell.
pub fn name_expr(formula: &str, row: u32, col: u32) -> Result<Expr, String> {
    if is_relative(formula) {
        parse(&wrapping_shift(formula, i64::from(row), i64::from(col)))
    } else {
        parse(formula)
    }
}

/// The formula of a defined name. Names of the sheet come before those of the workbook.
pub fn find_name<'a>(book: &'a Workbook, sheet: usize, name: &str) -> Option<&'a str> {
    let named = |scope: Option<usize>| {
        book.names
            .iter()
            .find(|n| n.sheet == scope && same_name(&n.name, name))
            .map(|n| n.formula.as_str())
    };
    named(Some(sheet)).or_else(|| named(None))
}

/// The cells a table reference such as `Sales[[#Totals],[Price]]` means.
pub fn table_place(book: &Workbook, key: Key, name: &str, columns: &str) -> Res<Place> {
    let (sheet, table) = book
        .sheets
        .iter()
        .enumerate()
        .flat_map(|(i, s)| s.tables.iter().map(move |t| (i, t)))
        .find(|(i, t)| {
            if name.is_empty() {
                *i == key.0 && t.area.contains(key.1, key.2)
            } else {
                same_name(&t.name, name)
            }
        })
        .ok_or(ErrorKind::Ref)?;
    let inner = columns
        .strip_prefix('[')
        .and_then(|c| c.strip_suffix(']'))
        .ok_or(ErrorKind::Ref)?;
    let mut specifiers: Vec<String> = Vec::new();
    let mut spans: Vec<(String, Option<String>)> = Vec::new();
    let unescape = |text: &str| {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            out.extend(if c == '\'' { chars.next() } else { Some(c) });
        }
        out
    };
    let mut this_row = false;
    let mut rest = inner.trim();
    if let Some(after) = rest.strip_prefix('@') {
        this_row = true;
        rest = after.trim();
    }
    if !rest.is_empty() && !rest.starts_with('[') {
        if rest.starts_with('#') {
            specifiers.push(rest.to_ascii_lowercase());
        } else {
            spans.push((unescape(rest), None));
        }
    } else {
        // A list of bracketed parts, where a colon joins two columns into a span.
        let mut join = false;
        while !rest.is_empty() {
            let mut escaped = false;
            let end = rest.find(|c: char| {
                let closes = c == ']' && !escaped;
                escaped = c == '\'' && !escaped;
                closes
            });
            let end = end.ok_or(ErrorKind::Ref)?;
            let part = rest.get(1..end).ok_or(ErrorKind::Ref)?;
            if join {
                spans.last_mut().ok_or(ErrorKind::Ref)?.1 = Some(unescape(part));
            } else if part.starts_with('#') {
                specifiers.push(part.to_ascii_lowercase());
            } else {
                spans.push((unescape(part), None));
            }
            rest = rest[end + 1..].trim_start();
            join = rest.starts_with(':');
            rest = rest.trim_start_matches([',', ':']).trim_start();
            if !rest.is_empty() && !rest.starts_with('[') {
                return Err(ErrorKind::Ref.into());
            }
        }
    }
    let column = |name: &str| {
        table
            .columns
            .iter()
            .position(|c| same_name(c, name))
            .map(|i| table.area.left + i as u32)
            .ok_or(Stop::Error(ErrorKind::Ref))
    };
    let mut area = table.area;
    if let Some((first, last)) = spans.first() {
        area.left = column(first)?;
        area.right = column(last.as_deref().unwrap_or(first))?;
        if area.left > area.right {
            std::mem::swap(&mut area.left, &mut area.right);
        }
    }
    let data = table.data_area();
    let header = (table.header_rows > 0).then_some(table.area.top);
    let totals = (table.totals_rows > 0).then_some(table.area.bottom);
    let has = |name: &str| specifiers.iter().any(|s| s == name);
    if this_row || has("#this row") {
        let row = key.1;
        if key.0 != sheet || !data.is_some_and(|d| (d.top..=d.bottom).contains(&row)) {
            return Err(ErrorKind::Value.into());
        }
        (area.top, area.bottom) = (row, row);
        return Ok(Place { sheet, area });
    }
    if has("#all") {
        return Ok(Place { sheet, area });
    }
    let mut rows: Option<(u32, u32)> = None;
    let mut include = |top: u32, bottom: u32| {
        rows = Some(rows.map_or((top, bottom), |r| (r.0.min(top), r.1.max(bottom))));
    };
    if has("#headers") {
        let row = header.ok_or(ErrorKind::Ref)?;
        include(row, row);
    }
    if has("#data") || specifiers.is_empty() {
        let data = data.ok_or(ErrorKind::Ref)?;
        include(data.top, data.bottom);
    }
    if has("#totals") {
        let row = totals.ok_or(ErrorKind::Ref)?;
        include(row, row);
    }
    (area.top, area.bottom) = rows.ok_or(ErrorKind::Ref)?;
    Ok(Place { sheet, area })
}

/// A value as a number, the way arithmetic uses it.
pub fn to_number(value: &Value) -> Res<f64> {
    match value {
        Value::Empty => Ok(0.0),
        Value::Number(v) => Ok(*v),
        Value::Bool(v) => Ok(f64::from(u8::from(*v))),
        Value::Error(e) => Err((*e).into()),
        Value::Text(text) => text_to_number(text).ok_or(Stop::Error(ErrorKind::Value)),
    }
}

pub fn text_to_number(text: &str) -> Option<f64> {
    parse_number(text)
        .map(|n| n.0)
        .or_else(|| parse_date_time(text, false).map(|d| d.0))
}

pub fn to_text(value: &Value) -> Res<String> {
    Ok(match value {
        Value::Empty => String::new(),
        // A number joined to text keeps all its digits.
        Value::Number(v) => full_precision(*v),
        Value::Bool(v) => if *v { "TRUE" } else { "FALSE" }.into(),
        Value::Text(text) => text.to_string(),
        Value::Error(e) => return Err((*e).into()),
    })
}

pub fn to_bool(value: &Value) -> Res<bool> {
    match value {
        Value::Empty => Ok(false),
        Value::Number(v) => Ok(*v != 0.0),
        Value::Bool(v) => Ok(*v),
        Value::Error(e) => Err((*e).into()),
        Value::Text(text) if text.eq_ignore_ascii_case("true") => Ok(true),
        Value::Text(text) if text.eq_ignore_ascii_case("false") => Ok(false),
        Value::Text(_) => Err(ErrorKind::Value.into()),
    }
}

/// Orders values as sorting and comparisons do: numbers, then text, then false and true.
pub fn compare(a: &Value, b: &Value) -> Ordering {
    let rank = |v: &Value| match v {
        Value::Empty => 0,
        Value::Number(_) => 1,
        Value::Text(_) => 2,
        Value::Bool(_) => 3,
        Value::Error(_) => 4,
    };
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            // Rounding is slow and only matters for numbers that are nearly equal.
            if a == b {
                Ordering::Equal
            } else if (a - b).abs() > a.abs().max(b.abs()) * 1e-13 {
                a.total_cmp(b)
            } else {
                rounded(*a).total_cmp(&rounded(*b))
            }
        }
        (Value::Text(a), Value::Text(b)) => compare_text(a, b),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Empty, Value::Empty) => Ordering::Equal,
        (Value::Empty, Value::Number(_)) => compare(&Value::Number(0.0), b),
        (Value::Empty, Value::Text(b)) => compare_text("", b),
        (Value::Empty, Value::Bool(b)) => false.cmp(b),
        (_, Value::Empty) => compare(b, a).reverse(),
        _ => rank(a).cmp(&rank(b)),
    }
}

fn compare_text(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a
            .bytes()
            .map(|b| b.to_ascii_lowercase())
            .cmp(b.bytes().map(|b| b.to_ascii_lowercase()));
    }
    a.to_lowercase().cmp(&b.to_lowercase())
}

fn binary(op: BinaryOp, a: &Value, b: &Value) -> Res<Value> {
    for value in [a, b] {
        if let Value::Error(e) = value {
            return Err((*e).into());
        }
    }
    let ordering = |wanted: &[Ordering]| Ok(Value::Bool(wanted.contains(&compare(a, b))));
    match op {
        BinaryOp::Join => {
            let joined = to_text(a)? + &to_text(b)?;
            if joined.chars().count() > crate::sheets::input::MAX_CELL_CHARS {
                return Err(ErrorKind::Value.into());
            }
            Ok(Value::Text(Arc::from(joined)))
        }
        BinaryOp::Equal => ordering(&[Ordering::Equal]),
        BinaryOp::NotEqual => ordering(&[Ordering::Less, Ordering::Greater]),
        BinaryOp::Less => ordering(&[Ordering::Less]),
        BinaryOp::LessOrEqual => ordering(&[Ordering::Less, Ordering::Equal]),
        BinaryOp::Greater => ordering(&[Ordering::Greater]),
        BinaryOp::GreaterOrEqual => ordering(&[Ordering::Greater, Ordering::Equal]),
        _ => {
            let (a, b) = (to_number(a)?, to_number(b)?);
            Ok(match op {
                BinaryOp::Add => number(add(a, b)),
                BinaryOp::Subtract => number(add(a, -b)),
                BinaryOp::Multiply => number(a * b),
                BinaryOp::Divide if b == 0.0 => return Err(ErrorKind::Div0.into()),
                BinaryOp::Divide => number(a / b),
                _ => power(a, b)?,
            })
        }
    }
}

/// Adds, and drops the noise left when nearly equal numbers cancel out, as Excel does.
pub fn add(a: f64, b: f64) -> f64 {
    let sum = a + b;
    if sum.abs() < a.abs().max(b.abs()) * 1e-15 {
        0.0
    } else {
        sum
    }
}

pub fn power(a: f64, b: f64) -> Res<Value> {
    if a == 0.0 && b == 0.0 {
        return Err(ErrorKind::Num.into());
    }
    if a == 0.0 && b < 0.0 {
        return Err(ErrorKind::Div0.into());
    }
    Ok(number(a.powf(b)))
}

/// Turns an area that is moved or resized back into one that fits the sheet.
pub fn area_at(row: i64, col: i64, rows: i64, cols: i64) -> Res<Area> {
    // Far outside any sheet, and small enough to add
    let near = |v: i64| v.clamp(-(1 << 40), 1 << 40);
    let (row, col, rows, cols) = (near(row), near(col), near(rows), near(cols));
    let (row, rows) = if rows < 0 {
        (row + rows + 1, -rows)
    } else {
        (row, rows)
    };
    let (col, cols) = if cols < 0 {
        (col + cols + 1, -cols)
    } else {
        (col, cols)
    };
    if rows == 0
        || cols == 0
        || row < 0
        || col < 0
        || row + rows > i64::from(MAX_ROWS)
        || col + cols > i64::from(MAX_COLS)
    {
        return Err(ErrorKind::Ref.into());
    }
    Ok(Area {
        top: row as u32,
        left: col as u32,
        bottom: (row + rows - 1) as u32,
        right: (col + cols - 1) as u32,
    })
}
