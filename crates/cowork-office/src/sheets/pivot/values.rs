//! The value of each cell: the function, calculated fields, and comparisons with other cells.

use std::collections::HashMap;

use super::tree::{Sums, Tree};
use super::{Axis, BaseItem, Cache, Function, Pivot, ShowAs};
use crate::sheets::formula::Calculator;
use crate::sheets::model::{ErrorKind, FileKind, MAX_ROWS, Sheet, Value, Workbook, cell_name};

/// Cells the formulas of calculated fields may read.
const BUDGET: u64 = 50_000_000;
/// A calculated field can use another one, and a broken file can make a circle of them.
const MAX_DEPTH: usize = 8;
const MAX_FORMULA: usize = 32_768;

/// A number, or the error that is shown instead.
type Number = Result<f64, ErrorKind>;

/// Writes a formula again with `put` in the place of the names in it that are no functions. A name
/// can have another one behind it, as in Region[East].
pub fn with_names(formula: &str, put: &mut impl FnMut(&str) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = formula.trim().trim_start_matches('=');
    while let Some(first) = rest.chars().next() {
        if out.len() > MAX_FORMULA {
            return None;
        }
        let (mut name, length) = if first == '"' {
            let end = rest[1..].find('"').map_or(rest.len(), |e| e + 2);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        } else if first == '\'' {
            let end = rest[1..].find('\'')? + 1;
            (rest[1..end].to_owned(), end + 1)
        } else if first.is_alphabetic() || first == '_' {
            let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
            let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
            (rest[..end].to_owned(), end)
        } else if first.is_ascii_digit() {
            // The E in 1E5 is no name.
            let end = rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '.')
                .unwrap_or(rest.len());
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        } else {
            out.push(first);
            rest = &rest[first.len_utf8()..];
            continue;
        };
        rest = &rest[length..];
        if rest.trim_start().starts_with('(') {
            out.push_str(&name);
            continue;
        }
        if rest.starts_with('[') {
            let end = rest.find(']')? + 1;
            name.push_str(&rest[..end]);
            rest = &rest[end..];
        }
        out.push_str(&put(&name)?);
    }
    (out.len() <= MAX_FORMULA).then_some(out)
}

/// Writes the formula of a calculated field again with `put` in the place of the fields it names.
/// Names of nothing known are handed over as they are.
fn with_fields(
    cache: &Cache,
    formula: &str,
    depth: usize,
    put: &mut impl FnMut(Result<usize, &str>) -> String,
) -> Option<String> {
    with_names(formula, &mut |name| {
        let Some(field) = cache.field(name) else {
            return Some(put(Err(name)));
        };
        match &cache.fields[field].formula {
            None => Some(put(Ok(field))),
            Some(inner) if depth < MAX_DEPTH => {
                Some(format!("({})", with_fields(cache, inner, depth + 1, put)?))
            }
            Some(_) => None,
        }
    })
}

/// The first name in a formula that is no field and no constant.
pub fn unknown_name(cache: &Cache, formula: &str) -> Option<String> {
    let mut unknown = None;
    with_fields(cache, formula, 0, &mut |field| {
        if let Err(name) = field
            && !["TRUE", "FALSE"]
                .iter()
                .any(|c| c.eq_ignore_ascii_case(name))
        {
            unknown.get_or_insert_with(|| name.to_owned());
        }
        String::new()
    });
    unknown
}

/// The fields whose sums the values need.
pub fn measures(pivot: &Pivot) -> Result<Vec<usize>, String> {
    let mut found = Vec::new();
    let mut add = |field: usize| {
        if !found.contains(&field) {
            found.push(field);
        }
    };
    for data in &pivot.data {
        match &pivot.cache.fields[data.field].formula {
            None => add(data.field),
            Some(formula) => {
                let known = with_fields(&pivot.cache, formula, 0, &mut |field| {
                    if let Ok(field) = field {
                        add(field);
                    }
                    String::new()
                });
                if known.is_none() {
                    return Err(format!(
                        "The calculated field \"{}\" cannot be worked out here.",
                        pivot.field_name(data.field)
                    ));
                }
            }
        }
    }
    Ok(found)
}

/// Works out the calculated fields for every group.
fn calculate(pivot: &Pivot, sums: &Sums) -> HashMap<(usize, u32, u32), Number> {
    let mut found = HashMap::new();
    let formulas: Vec<(usize, &String)> = pivot
        .data
        .iter()
        .enumerate()
        .filter_map(|(at, d)| Some((at, pivot.cache.fields[d.field].formula.as_ref()?)))
        .collect();
    if formulas.is_empty() {
        return found;
    }
    // The formula engine reads cells, so the sums of a group become a row.
    let mut book = Workbook::new(FileKind::Xlsx);
    let mut groups: Vec<(u32, u32)> = sums.groups().collect();
    groups.sort_unstable();
    for chunk in groups.chunks(MAX_ROWS as usize) {
        let mut sheet = Sheet::default();
        for (row, &(r, c)) in chunk.iter().enumerate() {
            for (col, totals) in sums.at(r, c).unwrap_or_default().iter().enumerate() {
                sheet.cell_mut(row as u32, col as u32).value = match totals.value(Function::Sum) {
                    Ok(v) => Value::Number(v),
                    Err(e) => Value::Error(e),
                };
            }
        }
        book.sheets.push(sheet);
    }
    let calculator = Calculator::new(&book, BUDGET);
    for (data, formula) in formulas {
        for (sheet, chunk) in groups.chunks(MAX_ROWS as usize).enumerate() {
            for (row, &(r, c)) in chunk.iter().enumerate() {
                let own = with_fields(&pivot.cache, formula, 0, &mut |field| {
                    let field = match field {
                        Ok(field) => field,
                        Err(name) => return name.to_owned(),
                    };
                    let col = sums.measures.iter().position(|m| *m == field).unwrap_or(0);
                    cell_name(row as u32, col as u32)
                });
                let value = own.and_then(|f| calculator.value((sheet, row as u32, 0), &f));
                let value = match value {
                    Some(Value::Number(v)) => Ok(v),
                    Some(Value::Bool(v)) => Ok(f64::from(u8::from(v))),
                    Some(Value::Empty) => Ok(0.0),
                    Some(Value::Error(e)) => Err(e),
                    _ => Err(ErrorKind::Value),
                };
                found.insert((data, r, c), value);
            }
        }
    }
    found
}

pub struct Values<'a> {
    pivot: &'a Pivot,
    pub sums: Sums,
    calculated: HashMap<(usize, u32, u32), Number>,
}

/// The group of a cell.
#[derive(Clone, Copy)]
struct Spot {
    row: u32,
    column: u32,
}

impl<'a> Values<'a> {
    pub fn new(pivot: &'a Pivot, sums: Sums) -> Self {
        Self {
            calculated: calculate(pivot, &sums),
            pivot,
            sums,
        }
    }

    fn plain(&self, at: Spot, data: usize, function: Option<Function>) -> Option<Number> {
        let field = &self.pivot.data[data];
        if self.pivot.cache.fields[field.field].formula.is_some() {
            return self.calculated.get(&(data, at.row, at.column)).copied();
        }
        let place = self.sums.measures.iter().position(|m| *m == field.field)?;
        let totals = self.sums.at(at.row, at.column)?.get(place)?;
        // Without a single value there is nothing to show, unless values are counted.
        let function = function.unwrap_or(field.function);
        if totals.count == 0 && !matches!(function, Function::Count | Function::CountNumbers) {
            return None;
        }
        Some(totals.value(function))
    }

    /// The value of a cell. `function` is the one of its subtotal, if that has its own.
    pub fn value(&self, row: u32, column: u32, data: usize, function: Option<Function>) -> Value {
        let at = Spot { row, column };
        match self.shown(at, data, function) {
            None => Value::Empty,
            Some(Ok(v)) if v.is_finite() => Value::Number(v),
            Some(Ok(_)) => Value::Error(ErrorKind::Num),
            Some(Err(error)) => Value::Error(error),
        }
    }

    fn shown(&self, at: Spot, data: usize, function: Option<Function>) -> Option<Number> {
        let own = self.plain(at, data, function);
        let get = |at: Spot| self.plain(at, data, function);
        let share = |whole: Option<Number>| {
            Some(match (own.unwrap_or(Ok(0.0)), whole.unwrap_or(Ok(0.0))) {
                (Err(e), _) | (_, Err(e)) => Err(e),
                (Ok(_), Ok(0.0)) => Err(ErrorKind::Div0),
                (Ok(part), Ok(whole)) => Ok(part / whole),
            })
        };
        let above = |tree: &Tree, node: u32| tree.nodes[node as usize].parent;
        let field = &self.pivot.data[data];
        match field.show_as {
            ShowAs::Normal => own,
            ShowAs::PercentOfTotal => share(get(Spot { row: 0, column: 0 })),
            ShowAs::PercentOfRow => share(get(Spot { column: 0, ..at })),
            ShowAs::PercentOfColumn => share(get(Spot { row: 0, ..at })),
            ShowAs::PercentOfParentRow => share(get(Spot {
                row: above(&self.sums.rows, at.row),
                ..at
            })),
            ShowAs::PercentOfParentColumn => share(get(Spot {
                column: above(&self.sums.columns, at.column),
                ..at
            })),
            ShowAs::Index => {
                let total = |at: Spot| get(at).unwrap_or(Ok(0.0));
                let all = total(Spot { row: 0, column: 0 });
                let (row, column) = (
                    total(Spot { column: 0, ..at }),
                    total(Spot { row: 0, ..at }),
                );
                Some(match (own?, all, row, column) {
                    (Err(e), ..) | (_, Err(e), ..) | (_, _, Err(e), _) | (.., Err(e)) => Err(e),
                    (Ok(own), Ok(all), Ok(row), Ok(column)) => {
                        if row * column == 0.0 {
                            Err(ErrorKind::Div0)
                        } else {
                            Ok(own * all / (row * column))
                        }
                    }
                })
            }
            _ => self.against_items(at, data, function, own),
        }
    }

    /// Whether the base field is among the rows, and its level there.
    fn base_level(&self, data: usize) -> Option<(bool, usize)> {
        let base = self.pivot.data[data].base_field;
        let level = |tree: &Tree| tree.fields.iter().position(|f| *f == base);
        level(&self.sums.rows)
            .map(|l| (true, l))
            .or_else(|| level(&self.sums.columns).map(|l| (false, l)))
    }

    /// The same group with another item of the base field.
    fn swapped(tree: &Tree, line: &[u32], level: usize, node: u32) -> Option<u32> {
        let below = line[level + 2..].iter();
        below.copied().try_fold(node, |at, below| {
            tree.find(at, tree.nodes[below as usize].item)
        })
    }

    fn against_items(
        &self,
        at: Spot,
        data: usize,
        function: Option<Function>,
        own: Option<Number>,
    ) -> Option<Number> {
        let field = &self.pivot.data[data];
        let Some((is_row, level)) = self.base_level(data) else {
            return Some(Err(ErrorKind::Na));
        };
        let tree = if is_row {
            &self.sums.rows
        } else {
            &self.sums.columns
        };
        let line = tree.line(if is_row { at.row } else { at.column });
        // Totals above the base field have no item to compare with.
        let node = *line.get(level + 1)?;
        let siblings = &tree.nodes[line[level] as usize].children;
        let place = siblings.iter().position(|s| *s == node)?;
        let of = |node: u32| -> Option<Number> {
            let other = Self::swapped(tree, &line, level, node)?;
            let other = if is_row {
                Spot { row: other, ..at }
            } else {
                Spot {
                    column: other,
                    ..at
                }
            };
            self.plain(other, data, function)
        };
        let sum = |nodes: &[u32]| {
            nodes
                .iter()
                .filter_map(|n| of(*n))
                .try_fold(0.0, |sum, v| v.map(|v| sum + v))
        };
        let divide = |part: Number, whole: Number| match (part, whole) {
            (Err(e), _) | (_, Err(e)) => Err(e),
            (Ok(_), Ok(0.0)) => Err(ErrorKind::Div0),
            (Ok(part), Ok(whole)) => Ok(part / whole),
        };
        match field.show_as {
            ShowAs::RunningTotal => Some(sum(&siblings[..=place])),
            ShowAs::PercentRunningTotal => Some(divide(sum(&siblings[..=place]), sum(siblings))),
            ShowAs::PercentOfParent => {
                let whole = if is_row {
                    Spot { row: node, ..at }
                } else {
                    Spot { column: node, ..at }
                };
                let whole = self.plain(whole, data, function)?;
                Some(divide(own.unwrap_or(Ok(0.0)), whole))
            }
            ShowAs::RankAscending | ShowAs::RankDescending => {
                let own = match own? {
                    Ok(v) => v,
                    Err(e) => return Some(Err(e)),
                };
                // Equal values share a rank, and the next value has the next rank.
                let mut before: Vec<f64> = siblings
                    .iter()
                    .filter_map(|s| of(*s)?.ok())
                    .filter(|v| {
                        if field.show_as == ShowAs::RankAscending {
                            *v < own
                        } else {
                            *v > own
                        }
                    })
                    .collect();
                before.sort_by(f64::total_cmp);
                before.dedup();
                Some(Ok(before.len() as f64 + 1.0))
            }
            _ => {
                let base = match field.base_item {
                    BaseItem::Previous => place.checked_sub(1).map(|p| siblings[p]),
                    BaseItem::Next => siblings.get(place + 1).copied(),
                    BaseItem::Item(item) => {
                        let items = &self.pivot.fields[field.base_field].items;
                        let wanted = items.iter().position(|i| i.item == item);
                        let found = wanted.and_then(|w| tree.find(line[level], w as u32));
                        if found.is_none() {
                            return Some(Err(ErrorKind::Na));
                        }
                        found
                    }
                };
                // The first item has none before it.
                let base = base?;
                let whole = of(base);
                match field.show_as {
                    ShowAs::PercentOf => {
                        let whole = whole.unwrap_or(Err(ErrorKind::Null));
                        Some(divide(own.unwrap_or(Ok(0.0)), whole))
                    }
                    _ if base == node => None,
                    ShowAs::Difference => {
                        if own.is_none() && whole.is_none() {
                            return None;
                        }
                        let (own, whole) = (own.unwrap_or(Ok(0.0)), whole.unwrap_or(Ok(0.0)));
                        Some(own.and_then(|own| whole.map(|whole| own - whole)))
                    }
                    _ => {
                        let whole = whole.unwrap_or(Err(ErrorKind::Null));
                        let own = own.unwrap_or(Ok(0.0));
                        let distance = own.and_then(|own| whole.map(|whole| own - whole));
                        Some(divide(distance, whole))
                    }
                }
            }
        }
    }
}

/// Whether the values of an axis are told apart by a level of their own.
pub fn has_values(axis: &[Axis]) -> bool {
    axis.contains(&Axis::Values)
}
