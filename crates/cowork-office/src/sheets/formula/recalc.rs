//! Brings the values of a workbook's formulas up to date.

use std::cell::{Cell as Shared, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{Local, Timelike};

use super::eval::{
    Array, Budget, Env, Key, LookupCache, Operand, Place, Progress, Session, Stop, find_name,
    name_expr, table_place,
};
use super::functions::{Kind, find};
use super::parse::{Expr, parse};
use super::places::Places;
use super::token::SheetPrefix;
use crate::sheets::model::{
    Area, Cell, ErrorKind, MAX_COLS, MAX_ROWS, Sheet, Value, Workbook, cell_name,
};
use crate::sheets::numfmt::DAYS_1904;
use crate::sheets::rows::Block;

/// Work one calculation may do, in cells that are read. A large real workbook needs a few million.
const BUDGET: u64 = 300_000_000;
/// Areas up to this size are indexed cell by cell.
const SMALL_AREA: u64 = 64;
const MAX_DEPENDENCY_WORK: u64 = 100_000_000;
/// Names can use names, and a broken file can make a circle of them.
const MAX_NAME_DEPTH: u32 = 8;
const STACK_BYTES: usize = 64 << 20;
/// How often formulas are calculated again because an array filled more cells than before.
const MAX_SPILL_ROUNDS: usize = 8;

/// Which formulas to calculate.
pub enum Scope<'a> {
    All,
    /// Formulas that use these cells, directly or not, and formulas without a value.
    Changed(&'a [(usize, Area)]),
}

/// A formula that kept the value it had, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub sheet: usize,
    pub row: u32,
    pub col: u32,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// Cells whose value is different now, and array formulas that fill another area.
    pub changed: Vec<Key>,
    pub calculated: usize,
    pub kept: Vec<Kept>,
    /// The first of the changed cells as they were.
    pub old: BTreeMap<Key, Option<Cell>>,
}

/// Formula cells whose value is not known, by sheet and column.
#[derive(Default)]
struct Waiting {
    sheets: Vec<BTreeMap<u32, BTreeSet<u32>>>,
}

impl Waiting {
    fn insert(&mut self, (sheet, row, col): Key) {
        self.sheets[sheet].entry(col).or_default().insert(row);
    }

    fn remove(&mut self, (sheet, row, col): Key) {
        let columns = &mut self.sheets[sheet];
        if let Some(rows) = columns.get_mut(&col) {
            rows.remove(&row);
            if rows.is_empty() {
                columns.remove(&col);
            }
        }
    }
}

impl Progress for Waiting {
    fn is_pending(&self, (sheet, row, col): Key) -> bool {
        self.sheets
            .get(sheet)
            .and_then(|s| s.get(&col))
            .is_some_and(|rows| rows.contains(&row))
    }

    fn pending_in(&self, place: Place) -> Option<Key> {
        let area = place.area;
        self.sheets
            .get(place.sheet)?
            .range(area.left..=area.right)
            .find_map(|(&col, rows)| {
                let row = rows.range(area.top..=area.bottom).next()?;
                Some((place.sheet, *row, col))
            })
    }
}

/// What is kept about a formula. A sheet can have a million, so they are read again when it is
/// their turn.
struct Formula {
    key: Key,
    array: Option<Area>,
    spills: bool,
    /// Whether its result can change although no cell it names did.
    is_volatile: bool,
    /// The same when random numbers stay as they are.
    is_volatile_again: bool,
    /// The cells it names directly.
    uses: Box<[Place]>,
}

/// How many of the changed cells are remembered as they were, which is what a report lists.
pub const MAX_OLD: usize = 200;
/// Formulas that are read at a time before they are calculated.
const READ_AHEAD: usize = 8192;

/// The formulas that are about to be calculated.
#[derive(Default)]
struct Ahead {
    first: usize,
    /// Those of a stretch of formulas that are waiting.
    exprs: Vec<Option<Result<Expr, String>>>,
    /// Those that others need earlier.
    others: HashMap<usize, Result<Expr, String>>,
}

impl Ahead {
    fn contains(&self, id: usize) -> bool {
        (self.first..self.first + self.exprs.len()).contains(&id)
    }

    fn get(&self, id: usize) -> Option<&Result<Expr, String>> {
        let own = id.checked_sub(self.first);
        let own = own.and_then(|at| self.exprs.get(at)?.as_ref());
        own.or_else(|| self.others.get(&id))
    }
}

impl Formula {
    fn area(&self) -> Area {
        self.array.unwrap_or(Area::cell(self.key.1, self.key.2))
    }
}

struct Frame {
    id: usize,
    /// Whether it was started because another formula names it, not because its value was needed.
    ahead: bool,
}

/// The current time as a serial number of the workbook.
pub fn now_serial(date1904: bool) -> f64 {
    let now = Local::now().naive_local();
    let days = now
        .date()
        .signed_duration_since(chrono::NaiveDate::default())
        .num_days()
        + 25_569;
    let days = days as f64 - if date1904 { DAYS_1904 } else { 0.0 };
    days + f64::from(now.num_seconds_from_midnight()) / 86_400.0
}

/// Calculates formulas and stores their values in the workbook.
pub fn recalculate(book: &mut Workbook, scope: Scope<'_>) -> Outcome {
    let now = now_serial(book.date1904);
    on_large_stack(|| Calculation::new(book, scope, now).run())
}

/// Formulas can nest deeply, more so in a file made to break readers.
pub fn on_large_stack<T: Send>(run: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("formulas".into())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, run)
            .expect("the system can start a thread");
        thread
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// The cells that the formulas of a block of rows name. A change can skip the blocks that do not
/// use it, without reading their formulas again.
#[derive(Debug, Clone, Default)]
pub struct BlockUses {
    /// Whether to look at its formulas whatever changed, because their result depends on more than
    /// the cells they name or they have none yet.
    always: bool,
    /// By the name of the sheet, or none for the block's own.
    places: Vec<(Option<String>, Area)>,
    /// Everything its formulas fill.
    fills: Option<Area>,
}

/// A block that names more places than this is taken to use everything between them.
const MAX_BLOCK_PLACES: usize = 64;

impl BlockUses {
    fn find(book: &Workbook, sheet: usize, block: &Block) -> Self {
        let mut uses = Self::default();
        if !block.facts().has_formulas {
            return uses;
        }
        for (row, data) in block.rows() {
            for (col, cell) in &data.cells {
                let Some(text) = &cell.formula else { continue };
                let own = cell.array().unwrap_or(Area::cell(row, *col));
                uses.fills = Some(uses.fills.map_or(own, |f| f.union(own)));
                let key = (sheet, row, *col);
                match parse(text) {
                    Ok(expr) => {
                        uses.always |= cell.value.is_empty()
                            || cell.extra.is_some()
                            || is_volatile(book, key, &expr, 0, true);
                        uses.add(&expr);
                    }
                    Err(_) => uses.always = true,
                }
            }
        }
        if uses.places.len() > MAX_BLOCK_PLACES {
            let mut merged: Vec<(Option<String>, Area)> = Vec::new();
            for (sheet, area) in std::mem::take(&mut uses.places) {
                match merged.iter_mut().find(|m| m.0 == sheet) {
                    Some((_, all)) => *all = all.union(area),
                    None => merged.push((sheet, area)),
                }
            }
            uses.places = merged;
        }
        uses
    }

    fn add(&mut self, expr: &Expr) {
        match expr {
            Expr::Value(_) | Expr::Missing | Expr::Array(_) => {}
            Expr::Reference(prefix, reference) => {
                let area = reference.area();
                let sheet = match prefix {
                    None => None,
                    Some(prefix) if prefix.external => return,
                    Some(prefix) => {
                        // A range of sheets depends on their order.
                        self.always |= prefix.last.is_some();
                        Some(&prefix.name)
                    }
                };
                // Formulas in a column mostly name the same columns.
                let known = self.places.iter_mut().find(|(s, a)| {
                    s.as_ref() == sheet && (a.left, a.right) == (area.left, area.right)
                });
                match known {
                    Some((_, known)) => *known = known.union(area),
                    None => self.places.push((sheet.cloned(), area)),
                }
            }
            // What these stand for can change while the block stays the same.
            Expr::Name(..) | Expr::Table(..) | Expr::Spill(_) | Expr::Invoke(..) => {
                self.always = true;
            }
            Expr::Negate(a) | Expr::Plus(a) | Expr::Percent(a) | Expr::Single(a) => self.add(a),
            Expr::Binary(_, a, b) | Expr::Range(a, b) | Expr::Intersect(a, b) => {
                self.add(a);
                self.add(b);
            }
            Expr::Union(parts) => parts.iter().for_each(|p| self.add(p)),
            Expr::Call(name, args) => {
                self.always |= find(name).is_none();
                args.iter().for_each(|a| self.add(a));
            }
        }
    }
}

struct Calculation<'a> {
    book: &'a mut Workbook,
    /// The blocks of each sheet whose formulas were read.
    loaded: Vec<Vec<bool>>,
    formulas: Vec<Formula>,
    /// The formula that gives a cell its value.
    owners: HashMap<Key, usize>,
    waiting: Waiting,
    ahead: Ahead,
    /// Formulas whose direct references can no longer be calculated ahead.
    no_ahead: HashSet<usize>,
    /// Arrays that fill more cells than before. What uses those cells may be calculated already.
    grown: Vec<(usize, Area)>,
    kept: HashMap<usize, String>,
    changed: BTreeSet<Key>,
    old: BTreeMap<Key, Option<Cell>>,
    calculated: usize,
    budget: Budget,
    lookups: RefCell<LookupCache>,
    now: f64,
}

impl<'a> Calculation<'a> {
    fn new(book: &'a mut Workbook, scope: Scope<'_>, now: f64) -> Self {
        let waiting = Waiting {
            sheets: vec![BTreeMap::new(); book.sheets.len()],
        };
        let sheets = book.sheets.iter();
        let mut new = Self {
            loaded: sheets.map(|s| vec![false; s.rows.blocks().len()]).collect(),
            book,
            formulas: Vec::new(),
            owners: HashMap::new(),
            waiting,
            ahead: Ahead::default(),
            no_ahead: HashSet::new(),
            grown: Vec::new(),
            kept: HashMap::new(),
            changed: BTreeSet::new(),
            old: BTreeMap::new(),
            calculated: 0,
            budget: Budget::new(BUDGET),
            lookups: RefCell::default(),
            now,
        };
        match scope {
            Scope::All => {
                new.load(None);
                new.wait_for(&vec![true; new.formulas.len()]);
            }
            Scope::Changed(places) => {
                new.load(Some(places));
                let dirty = find_dirty(new.book, &new.formulas, places, false);
                new.wait_for(&dirty);
            }
        }
        new
    }

    fn wait_for(&mut self, dirty: &[bool]) {
        for (key, id) in &self.owners {
            if dirty[*id] {
                self.waiting.insert(*key);
            }
        }
    }

    /// Reads the formulas that may need a new value when these places change, or all of them.
    fn load(&mut self, places: Option<&[(usize, Area)]>) {
        let book = &*self.book;
        let sheets = book.sheets.iter().enumerate();
        let blocks: Vec<(usize, usize, &Block)> = sheets
            .flat_map(|(s, sheet)| {
                let blocks = sheet.rows.blocks().iter().enumerate();
                blocks.map(move |(b, block)| (s, b, &**block))
            })
            .filter(|(_, _, block)| block.facts().has_formulas)
            .collect();
        let mut wanted: Vec<(usize, usize, &Block)> = Vec::new();
        match places {
            None => wanted.clone_from(&blocks),
            Some(places) => {
                let uses = crate::parallel::map(&blocks, |(sheet, _, block)| {
                    block.uses(|block| BlockUses::find(book, *sheet, block))
                });
                // The places by sheet that a block names.
                let mut left: Vec<_> = blocks.iter().zip(uses).collect();
                let mut queue = places.to_vec();
                let mut is_first = true;
                while is_first || !queue.is_empty() {
                    let changed = std::mem::take(&mut queue);
                    let changed = Places::new(&changed, book.sheets.len());
                    let is_changed = |sheet: usize, area: Area| changed.meet(sheet, area);
                    left.retain(|((sheet, at, block), uses)| {
                        let named = |(name, area): &(Option<String>, Area)| {
                            let place = match name {
                                Some(name) => book.sheet_index(name),
                                None => Some(*sheet),
                            };
                            place.is_some_and(|place| is_changed(place, *area))
                        };
                        let is_wanted = (is_first && uses.always)
                            || uses.fills.is_some_and(|area| is_changed(*sheet, area))
                            || uses.places.iter().any(named);
                        if is_wanted {
                            wanted.push((*sheet, *at, block));
                            queue.extend(uses.fills.map(|area| (*sheet, area)));
                        }
                        !is_wanted
                    });
                    is_first = false;
                }
            }
        }
        wanted.retain(|(sheet, at, _)| !std::mem::replace(&mut self.loaded[*sheet][*at], true));
        wanted.sort_unstable_by_key(|(sheet, at, _)| (*sheet, *at));
        let found = crate::parallel::map(&wanted, |(sheet, _, block)| collect(book, *sheet, block));
        let count: usize = found.iter().map(Vec::len).sum();
        self.formulas.reserve_exact(count);
        self.owners.reserve(count);
        for formula in found.into_iter().flatten() {
            let id = self.formulas.len();
            let area = formula.area();
            if area.cells() > 1 {
                let sheet = &book.sheets[formula.key.0];
                for (row, data) in sheet.rows.range(area.top..=area.bottom) {
                    for (col, _) in data.cells_in(area.left, area.right) {
                        self.owners.insert((formula.key.0, row, *col), id);
                    }
                }
            }
            self.owners.insert(formula.key, id);
            self.formulas.push(formula);
        }
    }

    fn run(mut self) -> Outcome {
        self.settle_all();
        for round in 1.. {
            let grown = std::mem::take(&mut self.grown);
            if grown.is_empty() {
                break;
            }
            if round > MAX_SPILL_ROUNDS {
                let grown = Places::new(&grown, self.book.sheets.len());
                for id in 0..self.formulas.len() {
                    if uses_any(&self.formulas[id], &grown) {
                        self.keep(id, "Its result changes the cells that it uses.");
                    }
                }
                break;
            }
            self.load(Some(&grown));
            let dirty = find_dirty(self.book, &self.formulas, &grown, true);
            self.wait_for(&dirty);
            self.no_ahead.clear();
            self.lookups = RefCell::default();
            self.settle_all();
        }
        let mut kept: Vec<Kept> = self
            .kept
            .into_iter()
            .map(|(id, reason)| {
                let (sheet, row, col) = self.formulas[id].key;
                Kept {
                    sheet,
                    row,
                    col,
                    reason,
                }
            })
            .collect();
        kept.sort_by_key(|k| (k.sheet, k.row, k.col));
        Outcome {
            changed: self.changed.into_iter().collect(),
            calculated: self.calculated,
            kept,
            old: self.old,
        }
    }

    fn settle_all(&mut self) {
        for id in 0..self.formulas.len() {
            if self.is_waiting(id) {
                if !self.ahead.contains(id) {
                    self.read_ahead(id);
                }
                self.settle(id);
            }
        }
        self.ahead = Ahead::default();
    }

    fn read_ahead(&mut self, first: usize) {
        let end = (first + READ_AHEAD).min(self.formulas.len());
        let ids: Vec<usize> = (first..end).collect();
        let waiting: Vec<Option<Key>> = ids
            .iter()
            .map(|id| self.is_waiting(*id).then(|| self.formulas[*id].key))
            .collect();
        let book = &*self.book;
        let read = |key: &Option<Key>| key.map(|key| formula_at(book, key));
        self.ahead.exprs = match waiting.iter().flatten().count() {
            0..=64 => waiting.iter().map(read).collect(),
            _ => crate::parallel::map(&waiting, read),
        };
        self.ahead.first = first;
    }

    fn is_waiting(&self, id: usize) -> bool {
        !self.kept.contains_key(&id) && self.waiting.is_pending(self.formulas[id].key)
    }

    fn keep(&mut self, id: usize, reason: impl Into<String>) {
        self.kept.entry(id).or_insert_with(|| reason.into());
    }

    /// Calculates a formula after everything it needs.
    fn settle(&mut self, id: usize) {
        let mut stack = vec![Frame { id, ahead: false }];
        let mut on_stack = HashSet::from([id]);
        while let Some(frame) = stack.last() {
            let id = frame.id;
            if let Some(next) = self.next_ahead(id, &on_stack) {
                on_stack.insert(next);
                stack.push(Frame {
                    id: next,
                    ahead: true,
                });
                continue;
            }
            if self.ahead.get(id).is_none() {
                let expr = formula_at(self.book, self.formulas[id].key);
                self.ahead.others.insert(id, expr);
            }
            let result = self.evaluate(id);
            if !matches!(result, Err(Stop::Pending(_))) {
                self.ahead.others.remove(&id);
            }
            let needed = match result {
                Ok(result) => {
                    self.store(id, result);
                    None
                }
                Err(Stop::Error(error)) => {
                    self.store(id, Array::single(Value::Error(error)));
                    None
                }
                Err(Stop::Pending(key)) => Some(self.owners[&key]),
                Err(Stop::Unsupported(what)) => {
                    self.keep(
                        id,
                        format!("It uses {what}, which cannot be calculated here."),
                    );
                    None
                }
                Err(Stop::TooMuchWork) => {
                    self.keep(id, "It takes too long to calculate.");
                    None
                }
            };
            let Some(needed) = needed else {
                on_stack.remove(&id);
                stack.pop();
                continue;
            };
            if self.kept.contains_key(&needed) {
                let (sheet, row, col) = self.formulas[needed].key;
                let own_sheet = self.formulas[id].key.0;
                let mut cell = cell_name(row, col);
                if sheet != own_sheet {
                    let name = super::rewrite::quote_sheet(&self.book.sheets[sheet].name);
                    cell = format!("{name}!{cell}");
                }
                self.keep(id, format!("It uses {cell}, which kept its old value."));
                on_stack.remove(&id);
                stack.pop();
            } else if on_stack.contains(&needed) {
                let start = stack.iter().position(|f| f.id == needed).unwrap_or(0);
                let guess = stack[start + 1..].iter().rposition(|f| f.ahead);
                let end = match guess {
                    // The circle runs through a reference that may not be used after all.
                    Some(at) => {
                        self.no_ahead.insert(stack[start + at].id);
                        start + at + 1
                    }
                    None => {
                        for frame in &stack[start..] {
                            self.keep(frame.id, "It is part of a circular reference.");
                        }
                        start
                    }
                };
                for frame in stack.drain(end..) {
                    on_stack.remove(&frame.id);
                }
            } else {
                on_stack.insert(needed);
                stack.push(Frame {
                    id: needed,
                    ahead: false,
                });
            }
        }
    }

    /// A formula among the direct references that should be calculated before this one.
    fn next_ahead(&self, id: usize, on_stack: &HashSet<usize>) -> Option<usize> {
        if self.no_ahead.contains(&id) {
            return None;
        }
        self.formulas[id].uses.iter().find_map(|place| {
            let owner = self.owners[&self.waiting.pending_in(*place)?];
            (!self.kept.contains_key(&owner) && !on_stack.contains(&owner)).then_some(owner)
        })
    }

    fn evaluate(&self, id: usize) -> Result<Array, Stop> {
        let formula = &self.formulas[id];
        let expr = self.ahead.get(id).and_then(|expr| expr.as_ref().ok());
        let expr = expr
            .ok_or_else(|| Stop::Unsupported("a formula in a form that cannot be read".into()))?;
        let session = Session {
            book: self.book,
            progress: &self.waiting,
            budget: &self.budget,
            lookups: &self.lookups,
            now: self.now,
            level: Shared::new(0),
        };
        let env = Env::new(&session, formula.key, formula.array.is_some());
        let result = env.evaluate(expr)?;
        let fill = |value: Value| match value {
            // A formula that finds an empty cell shows zero.
            Value::Empty => Value::Number(0.0),
            value => value,
        };
        if formula.array.is_none() {
            return Ok(Array::single(fill(env.single(&result)?)));
        }
        let array = env.array(&result)?;
        Array::build(array.rows, array.cols, |r, c| fill(array.get(r, c).clone()))
    }

    /// Remembers a cell before its first change, when it is among the first that change.
    fn keep_old(&mut self, key: Key) {
        let is_full = self.old.len() >= MAX_OLD;
        let is_late = is_full
            && self
                .old
                .last_key_value()
                .is_some_and(|(last, _)| *last < key);
        if is_late || self.changed.contains(&key) {
            return;
        }
        let cell = self.book.sheets[key.0].cell(key.1, key.2).cloned();
        self.old.insert(key, cell);
        if is_full {
            self.old.pop_last();
        }
    }

    fn store(&mut self, id: usize, mut result: Array) {
        self.calculated += 1;
        let (sheet, row, col) = self.formulas[id].key;
        let old = self.formulas[id].area();
        let mut area = old;
        if self.formulas[id].spills {
            area.bottom = row.saturating_add(result.rows - 1);
            area.right = col.saturating_add(result.cols - 1);
            let blocked = area.bottom >= MAX_ROWS
                || area.right >= MAX_COLS
                || blocks(&self.book.sheets[sheet], area, old, (row, col));
            if blocked {
                area = Area::cell(row, col);
                result = Array::single(Value::Error(ErrorKind::Spill));
            }
        }
        if area != old {
            if !old.covers(area) {
                self.grown.push((sheet, area));
            }
            self.formulas[id].array = Some(area);
            self.keep_old((sheet, row, col));
            let cell = self.book.sheets[sheet].cell_mut(row, col);
            cell.extra_mut().array = Some(area);
            self.changed.insert((sheet, row, col));
        }
        for r in old.top..=old.bottom {
            for c in old.left..=old.right {
                let key = (sheet, r, c);
                self.waiting.remove(key);
                if !area.contains(r, c) {
                    self.owners.remove(&key);
                    let cell = self.book.sheets[sheet].cell(r, c);
                    if cell.is_some_and(|cell| !cell.value.is_empty()) {
                        self.keep_old(key);
                        self.book.sheets[sheet].cell_mut(r, c).value = Value::Empty;
                        self.changed.insert(key);
                    }
                }
            }
        }
        for r in area.top..=area.bottom {
            for c in area.left..=area.right {
                let value = result.stretched(r - row, c - col);
                let old = self.book.sheets[sheet].cell(r, c);
                // The cells stay shared with other copies of the workbook when nothing changes.
                if !old.is_some_and(|old| same_value(&old.value, &value)) {
                    self.keep_old((sheet, r, c));
                    let cell = self.book.sheets[sheet].cell_mut(r, c);
                    cell.value = value;
                    if let Some(extra) = &mut cell.extra {
                        extra.rich.clear();
                        extra.shown = None;
                    }
                    self.changed.insert((sheet, r, c));
                }
                if area.cells() > 1 {
                    self.owners.insert((sheet, r, c), id);
                }
            }
        }
    }
}

/// Whether something else is in the cells an array wants to fill.
fn blocks(sheet: &Sheet, area: Area, old: Area, own: (u32, u32)) -> bool {
    let merged = sheet.merges.iter().any(|m| m.intersect(area).is_some());
    merged
        || sheet.rows.range(area.top..=area.bottom).any(|(row, data)| {
            data.cells_in(area.left, area.right)
                .iter()
                .any(|(col, cell)| {
                    cell.has_content()
                        && (row, *col) != own
                        && (cell.formula.is_some() || !old.contains(row, *col))
                })
        })
}

/// Whether two values are the same but for noise past the digits files keep.
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            a == b || (a - b).abs() <= a.abs().max(b.abs()) * 1e-15
        }
        _ => a == b,
    }
}

fn formula_at(book: &Workbook, (sheet, row, col): Key) -> Result<Expr, String> {
    let cell = book.sheets[sheet].cell(row, col);
    parse(cell.and_then(|c| c.formula.as_deref()).unwrap_or_default())
}

fn collect(book: &Workbook, sheet: usize, block: &Block) -> Vec<Formula> {
    let mut formulas = Vec::new();
    for (row, data) in block.rows() {
        for (col, cell) in &data.cells {
            let Some(text) = &cell.formula else { continue };
            let key = (sheet, row, *col);
            let expr = parse(text);
            let mut uses = Vec::new();
            if let Ok(expr) = &expr {
                places_in(book, key, expr, 0, &mut uses);
            }
            let is_volatile = |random: bool| {
                let expr = expr.as_ref();
                expr.map_or(true, |expr| is_volatile(book, key, expr, 0, random))
            };
            let changes = is_volatile(true);
            formulas.push(Formula {
                key,
                is_volatile: changes,
                is_volatile_again: changes && is_volatile(false),
                array: cell.array(),
                spills: cell.extra.as_ref().is_some_and(|e| e.spills),
                uses: uses.into(),
            });
        }
    }
    formulas
}

/// What a defined name stands for in the cell at `key`.
fn named(book: &Workbook, key: Key, prefix: Option<&SheetPrefix>, name: &str) -> Option<Expr> {
    let sheet = prefix.map_or(Some(key.0), |p| book.sheet_index(&p.name))?;
    name_expr(find_name(book, sheet, name)?, key.1, key.2).ok()
}

/// The cells that the formula of a cell names, with the place of their sheet.
pub fn cells_used(book: &Workbook, key: Key, formula: &str) -> Vec<(usize, Area)> {
    let mut places = Vec::new();
    if let Ok(expr) = parse(formula) {
        places_in(book, key, &expr, 0, &mut places);
    }
    places.into_iter().map(|p| (p.sheet, p.area)).collect()
}

/// Whether a formula names one of these cells.
fn uses_any(formula: &Formula, places: &Places) -> bool {
    let mut uses = formula.uses.iter();
    uses.any(|place| places.meet(place.sheet, place.area))
}

/// The cells a formula names, including those behind defined names.
fn places_in(book: &Workbook, key: Key, expr: &Expr, depth: u32, places: &mut Vec<Place>) {
    let mut visit = |expr: &Expr| places_in(book, key, expr, depth, places);
    match expr {
        Expr::Value(_) | Expr::Missing | Expr::Array(_) => {}
        Expr::Reference(prefix, reference) => {
            let area = reference.area();
            let find = |name: &str| book.sheet_index(name);
            match prefix {
                None => places.push(Place { sheet: key.0, area }),
                Some(prefix) if !prefix.external => {
                    let first = find(&prefix.name);
                    let last = prefix.last.as_deref().map_or(first, find);
                    if let (Some(a), Some(b)) = (first, last) {
                        places.extend((a.min(b)..=a.max(b)).map(|sheet| Place { sheet, area }));
                    }
                }
                Some(_) => {}
            }
        }
        Expr::Name(prefix, name) => {
            if depth < MAX_NAME_DEPTH
                && let Some(expr) = named(book, key, prefix.as_ref(), name)
            {
                places_in(book, key, &expr, depth + 1, places);
            }
        }
        Expr::Table(name, columns) => {
            places.extend(table_place(book, key, name, columns));
        }
        Expr::Negate(a) | Expr::Plus(a) | Expr::Percent(a) | Expr::Spill(a) | Expr::Single(a) => {
            visit(a);
        }
        Expr::Binary(_, a, b) | Expr::Range(a, b) | Expr::Intersect(a, b) => {
            visit(a);
            visit(b);
        }
        Expr::Union(parts) => parts.iter().for_each(visit),
        Expr::Call(name, args) => {
            args.iter().for_each(&mut visit);
            if find(name).is_none() {
                visit(&Expr::Name(None, name.clone()));
            }
        }
        Expr::Invoke(callee, args) => {
            visit(callee);
            args.iter().for_each(visit);
        }
    }
}

/// Whether the formula's result can change although no cell it names did. `random` says whether
/// new random numbers count.
fn is_volatile(book: &Workbook, key: Key, expr: &Expr, depth: u32, random: bool) -> bool {
    let check = |expr: &Expr| is_volatile(book, key, expr, depth, random);
    match expr {
        Expr::Value(_) | Expr::Missing | Expr::Array(_) | Expr::Reference(..) => false,
        Expr::Table(..) => false,
        Expr::Name(prefix, name) => named(book, key, prefix.as_ref(), name).is_some_and(|expr| {
            depth >= MAX_NAME_DEPTH || is_volatile(book, key, &expr, depth + 1, random)
        }),
        Expr::Range(..) | Expr::Spill(_) => true,
        Expr::Negate(a) | Expr::Plus(a) | Expr::Percent(a) | Expr::Single(a) => check(a),
        Expr::Binary(_, a, b) | Expr::Intersect(a, b) => check(a) || check(b),
        Expr::Union(parts) => parts.iter().any(check),
        Expr::Call(name, args) => {
            let changes = match name.as_str() {
                "TODAY" | "NOW" | "OFFSET" | "INDIRECT" | "CELL" | "SHEET" | "SHEETS" => true,
                "RAND" | "RANDBETWEEN" => random,
                _ => find(name).is_none() && check(&Expr::Name(None, name.clone())),
            };
            changes || args.iter().any(check)
        }
        Expr::Invoke(callee, args) => check(callee) || args.iter().any(check),
    }
}

/// The formulas that need a new value after cells changed. With `again`, the places are filled by
/// arrays that are up to date, and random numbers stay as they are.
fn find_dirty(
    book: &Workbook,
    formulas: &[Formula],
    places: &[(usize, Area)],
    again: bool,
) -> Vec<bool> {
    let places = Places::new(places, book.sheets.len());
    let mut dirty = vec![false; formulas.len()];
    let mut queue = Vec::new();
    // The cells that the others name, one by one.
    let mut by_cell: Vec<(Key, usize)> = Vec::new();
    let mut large: Vec<Vec<(Area, usize)>> = vec![Vec::new(); book.sheets.len()];
    for (id, formula) in formulas.iter().enumerate() {
        let (sheet, row, col) = formula.key;
        let own = formula.area();
        let value = book.sheets[sheet].cell(row, col).map(|c| &c.value);
        let has_no_value = value.is_none_or(Value::is_empty);
        // What was in the way may be gone, and the formula does not name those cells.
        let is_blocked = !again && formula.spills && value == Some(&Value::Error(ErrorKind::Spill));
        let touched = !again && places.meet(sheet, own);
        let volatile = match again {
            true => formula.is_volatile_again,
            false => formula.is_volatile,
        };
        if has_no_value || is_blocked || touched || volatile || uses_any(formula, &places) {
            dirty[id] = true;
            queue.push(id);
            continue;
        }
        for place in &formula.uses {
            let area = place.area;
            if area.cells() > SMALL_AREA {
                large[place.sheet].push((area, id));
                continue;
            }
            for row in area.top..=area.bottom {
                for col in area.left..=area.right {
                    by_cell.push(((place.sheet, row, col), id));
                }
            }
        }
    }
    by_cell.sort_unstable();
    let mut work = 0u64;
    while let Some(id) = queue.pop() {
        let sheet = formulas[id].key.0;
        let own = formulas[id].area();
        work += own.cells() + large[sheet].len() as u64;
        if work > MAX_DEPENDENCY_WORK {
            return vec![true; formulas.len()];
        }
        let mut found: Vec<usize> = Vec::new();
        for row in own.top..=own.bottom {
            for col in own.left..=own.right {
                let key = (sheet, row, col);
                let start = by_cell.partition_point(|(k, _)| *k < key);
                let users = by_cell[start..].iter().take_while(|(k, _)| *k == key);
                found.extend(users.map(|(_, id)| *id));
            }
        }
        large[sheet].retain(|(area, user)| {
            let uses = area.intersect(own).is_some();
            if uses {
                found.push(*user);
            }
            !uses
        });
        for user in found {
            if !dirty[user] {
                dirty[user] = true;
                queue.push(user);
            }
        }
    }
    dirty
}

struct Finished;

impl Progress for Finished {
    fn is_pending(&self, _: Key) -> bool {
        false
    }

    fn pending_in(&self, _: Place) -> Option<Key> {
        None
    }
}

/// Calculates single formulas, such as those of conditional formats, against finished values.
pub struct Calculator<'a> {
    book: &'a Workbook,
    budget: Budget,
    lookups: RefCell<LookupCache>,
    now: f64,
}

impl<'a> Calculator<'a> {
    pub fn new(book: &'a Workbook, budget: u64) -> Self {
        Self {
            book,
            budget: Budget::new(budget),
            lookups: RefCell::default(),
            now: now_serial(book.date1904),
        }
    }

    /// The value of a formula as seen from a cell, or none when it cannot be calculated.
    pub fn value(&self, key: Key, formula: &str) -> Option<Value> {
        let expr = parse(formula).ok()?;
        let session = Session {
            book: self.book,
            progress: &Finished,
            budget: &self.budget,
            lookups: &self.lookups,
            now: self.now,
            level: Shared::new(0),
        };
        let env = Env::new(&session, key, true);
        match env.evaluate(&expr).and_then(|o| env.single(&o)) {
            Ok(value) => Some(value),
            Err(Stop::Error(error)) => Some(Value::Error(error)),
            Err(_) => None,
        }
    }
}

/// What an expression gives: cells, or values row by row.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Cells(Vec<(usize, Area)>),
    Values(Array),
}

impl Calculator<'_> {
    /// The cells or values that an expression stands for, as seen from a cell.
    pub fn answer(&self, key: Key, expr: &Expr) -> Option<Answer> {
        let session = Session {
            book: self.book,
            progress: &Finished,
            budget: &self.budget,
            lookups: &self.lookups,
            now: self.now,
            level: Shared::new(0),
        };
        let env = Env::new(&session, key, true);
        let places = |places: &[Place]| places.iter().map(|p| (p.sheet, p.area)).collect();
        let answer = env.evaluate(expr).and_then(|operand| match &operand {
            Operand::Area(place) => Ok(Answer::Cells(places(&[*place]))),
            Operand::Union(list) => Ok(Answer::Cells(places(list))),
            operand => env.array(operand).map(|a| Answer::Values((*a).clone())),
        });
        match answer {
            Ok(answer) => Some(answer),
            Err(Stop::Error(error)) => Some(Answer::Values(Array::single(Value::Error(error)))),
            Err(_) => None,
        }
    }
}

/// How a formula that was just typed has to be calculated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArrayNeed {
    No,
    /// Only when its result turns out to have more than one value.
    IfLarge,
    Yes,
}

/// Whether a formula works on whole areas where a plain formula would use one cell.
pub fn array_need(book: &Workbook, key: Key, formula: &str) -> ArrayNeed {
    parse(formula).map_or(ArrayNeed::No, |expr| need_of(book, key, &expr, true))
}

fn is_many(book: &Workbook, key: Key, expr: &Expr) -> bool {
    let mut places = Vec::new();
    match expr {
        Expr::Array(rows) => return rows.len() > 1 || rows[0].len() > 1,
        Expr::Spill(_) => return true,
        Expr::Reference(..) | Expr::Name(..) | Expr::Table(..) => {
            places_in(book, key, expr, 0, &mut places);
        }
        _ => {}
    }
    matches!(places.as_slice(), [place] if place.area.cells() > 1)
}

/// Whether a function that describes a cell gets more than one, and so answers for each.
fn gives_one_each(book: &Workbook, key: Key, name: &str, args: &[Expr]) -> bool {
    let count: fn(Area) -> u64 = match name {
        "ROW" => |area| u64::from(area.rows()),
        "COLUMN" => |area| u64::from(area.cols()),
        "FORMULATEXT" | "ISFORMULA" => |area| area.cells(),
        _ => return false,
    };
    match args.first() {
        None | Some(Expr::Missing) => false,
        Some(arg @ (Expr::Reference(..) | Expr::Name(..) | Expr::Table(..))) => {
            let mut places = Vec::new();
            places_in(book, key, arg, 0, &mut places);
            places.iter().any(|place| count(place.area) > 1)
        }
        // The size of a computed reference is known only once it is calculated.
        Some(_) => true,
    }
}

/// `scalar` says that the place of the expression has room for one value.
fn need_of(book: &Workbook, key: Key, expr: &Expr, scalar: bool) -> ArrayNeed {
    if scalar && is_many(book, key, expr) {
        return ArrayNeed::Yes;
    }
    let of = |expr: &Expr, scalar: bool| need_of(book, key, expr, scalar);
    match expr {
        Expr::Negate(a) | Expr::Percent(a) => of(a, true),
        Expr::Plus(a) => of(a, scalar),
        Expr::Binary(_, a, b) => of(a, true).max(of(b, true)),
        Expr::Call(name, args) => {
            let Some(function) = find(name) else {
                // A name can stand for a LAMBDA, which can give an array.
                let own = match named(book, key, None, name) {
                    Some(_) => ArrayNeed::IfLarge,
                    None => ArrayNeed::No,
                };
                return args.iter().map(|a| of(a, false)).fold(own, Ord::max);
            };
            const MANY: &[&str] = &[
                "FREQUENCY",
                "MAP",
                "SCAN",
                "BYROW",
                "BYCOL",
                "MAKEARRAY",
                "TEXTSPLIT",
                "MUNIT",
            ];
            const MAYBE: &[&str] = &[
                "XLOOKUP", "INDEX", "OFFSET", "INDIRECT", "CHOOSE", "LET", "REDUCE",
            ];
            let own = match function.kind {
                Kind::Arrays(_) if name != "SUMPRODUCT" => ArrayNeed::Yes,
                _ if MANY.contains(&name.as_str()) => ArrayNeed::Yes,
                _ if gives_one_each(book, key, name, args) => ArrayNeed::Yes,
                _ if scalar && MAYBE.contains(&name.as_str()) => ArrayNeed::IfLarge,
                _ => ArrayNeed::No,
            };
            let inner = args.iter().enumerate().map(|(i, arg)| match function.kind {
                Kind::Arrays(_) => ArrayNeed::No,
                Kind::Mixed(_, is_array) if is_array(i) => ArrayNeed::No,
                Kind::Scalar(_) | Kind::Check(_) => of(arg, true),
                Kind::Lazy(_) if matches!(name.as_str(), "LET" | "LAMBDA") => of(arg, false),
                Kind::Lazy(_) => of(arg, true),
                Kind::Operands(_) | Kind::Mixed(..) => of(arg, takes_one(name, i)),
            });
            inner.max().unwrap_or(ArrayNeed::No).max(own)
        }
        Expr::Invoke(_, args) => args
            .iter()
            .map(|a| of(a, false))
            .max()
            .unwrap_or(ArrayNeed::No)
            .max(ArrayNeed::IfLarge),
        Expr::Name(prefix, name) if scalar => match named(book, key, prefix.as_ref(), name) {
            None | Some(Expr::Value(_) | Expr::Reference(..)) => ArrayNeed::No,
            Some(_) => ArrayNeed::IfLarge,
        },
        _ => ArrayNeed::No,
    }
}

/// Arguments of area functions that are single values.
fn takes_one(name: &str, index: usize) -> bool {
    match name {
        "MATCH" | "XMATCH" | "LOOKUP" | "XLOOKUP" | "RANK" | "RANK.EQ" | "RANK.AVG"
        | "FORECAST" | "FORECAST.LINEAR" => index == 0,
        "VLOOKUP" | "HLOOKUP" => index == 0 || index == 2,
        "INDEX" | "LARGE" | "SMALL" | "PERCENTILE" | "PERCENTILE.INC" | "PERCENTILE.EXC"
        | "QUARTILE" | "QUARTILE.INC" | "QUARTILE.EXC" | "COUNTIF" | "SUMIF" | "AVERAGEIF" => {
            index == 1
        }
        "COUNTIFS" => index % 2 == 1,
        "SUMIFS" | "AVERAGEIFS" | "MAXIFS" | "MINIFS" => index > 0 && index.is_multiple_of(2),
        _ => false,
    }
}
