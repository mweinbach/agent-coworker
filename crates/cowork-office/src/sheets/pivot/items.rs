//! Calculated items: items of a field that a formula works out from other items of the same field.
//!
//! They are worked out for every combination of the other fields in the table, and then count in the
//! totals like a record of their own, as in Excel.

use std::collections::{BTreeMap, HashSet};

use super::tree::{Sums, TOO_LARGE, Totals, Tree, item_text};
use super::values::with_names;
use super::{Cache, Function, Item, Pivot};
use crate::sheets::formula::Calculator;
use crate::sheets::formula::rewrite::copy_shift;
use crate::sheets::model::{ErrorKind, FileKind, MAX_ROWS, Sheet, Value, Workbook, cell_name};
use crate::sheets::xml::Element;

/// Cells that the formulas may read.
const BUDGET: u64 = 50_000_000;
/// Calculated items of one cache.
const MAX_CALCULATED: usize = 1_000;
const MAX_FORMULA: usize = 8_192;

#[derive(Debug, Clone, PartialEq)]
pub struct CalculatedItem {
    pub field: usize,
    /// Its number among the items of the field.
    pub item: u32,
    pub formula: String,
}

/// Reads the list in a cache definition. None when one of them is only for a part of the table.
pub fn read(root: &Element, cache: &Cache) -> Option<Vec<CalculatedItem>> {
    let list = root.child("calculatedItems");
    let all = list.into_iter().flat_map(|l| l.all("calculatedItem"));
    all.take(MAX_CALCULATED)
        .map(|e| {
            let mut references = e.path(&["pivotArea", "references"])?.all("reference");
            let (reference, None) = (references.next()?, references.next()) else {
                return None;
            };
            let field = reference.index("field").or_else(|| e.index("field"))?;
            let mut items = reference.all("x");
            let (item, None) = (items.next()?.index("v").unwrap_or(0), items.next()) else {
                return None;
            };
            let own = cache.fields.get(field)?;
            let is_known = own.is_stored && own.group.is_none() && item < own.items.len();
            is_known.then_some(CalculatedItem {
                field,
                item: item as u32,
                formula: e.attr("formula")?,
            })
        })
        .collect()
}

pub fn write(prefix: &str, cache: &Cache) -> Option<Element> {
    if cache.calculated.is_empty() {
        return None;
    }
    let element = |name: &str| Element::new(format!("{prefix}{name}"));
    let mut list = element("calculatedItems").with("count", cache.calculated.len());
    for own in &cache.calculated {
        let reference = element("reference")
            .with("field", own.field)
            .with("count", 1)
            .with_child(element("x").with("v", own.item));
        let area = element("pivotArea")
            .with("cacheIndex", 1)
            .with("outline", 0)
            .with("fieldPosition", 0)
            .with_child(element("references").with("count", 1).with_child(reference));
        list.push(
            element("calculatedItem")
                .with("formula", &own.formula)
                .with_child(area),
        );
    }
    Some(list)
}

impl Cache {
    /// Whether an item is worked out from others.
    pub fn is_calculated(&self, field: usize, item: u32) -> bool {
        let mut all = self.calculated.iter();
        all.any(|c| (c.field, c.item) == (field, item))
    }
}

/// Why calculated items do not go together with the layout. Excel has the same limits.
pub fn why_not(pivot: &Pivot) -> Option<String> {
    let is_used = |field: usize| pivot.cache.calculated.iter().any(|c| c.field == field);
    if !(0..pivot.fields.len()).any(|f| is_used(f) && pivot.is_on_axis(f)) {
        return None;
    }
    if let Some(page) = pivot.pages.iter().find(|p| is_used(p.field)) {
        return Some(format!(
            "\"{}\" has calculated items, so it can only be in the rows or columns.",
            pivot.field_name(page.field)
        ));
    }
    for (at, data) in pivot.data.iter().enumerate() {
        let is_simple = matches!(
            data.function,
            Function::Sum
                | Function::Count
                | Function::CountNumbers
                | Function::Max
                | Function::Min
                | Function::Product
        );
        if !is_simple {
            return Some(
                "Averages, standard deviations, and variances cannot be shown next to calculated items. Choose another function, or remove the calculated items.".into(),
            );
        }
        if pivot.data[..at].iter().any(|d| d.field == data.field) {
            return Some(format!(
                "\"{}\" can only be among the values once, because the pivot table has calculated items.",
                pivot.field_name(data.field)
            ));
        }
    }
    None
}

/// The item that a name in a formula means: the name alone, or after the field as in Region[East].
fn item_named(cache: &Cache, field: usize, name: &str, date1904: bool) -> Option<u32> {
    let own = &cache.fields[field];
    let inner = match name.strip_suffix(']').and_then(|n| n.split_once('[')) {
        Some((before, inner)) => {
            let is_own = before.trim().to_lowercase() == own.name.trim().to_lowercase();
            is_own.then(|| inner.trim().trim_matches('\''))?
        }
        None => name,
    };
    let lower = inner.trim().to_lowercase();
    let named = |item: &Item| item_text(item, &own.format, date1904).trim().to_lowercase() == lower;
    own.items.iter().position(named).map(|at| at as u32)
}

/// Adds, changes, and removes calculated items of a field.
pub fn change(
    pivot: &mut Pivot,
    field: usize,
    wishes: &BTreeMap<String, Option<String>>,
) -> Result<(), String> {
    let title = pivot.field_name(field);
    let is_base = |g: &super::Group| g.base == field;
    let own = &pivot.cache.fields[field];
    let is_grouped = pivot.cache.fields.iter().filter_map(|f| f.group.as_ref());
    if !own.is_stored || own.group.is_some() || is_grouped.into_iter().any(is_base) {
        return Err(format!(
            "\"{title}\" is grouped or calculated, so it cannot have calculated items."
        ));
    }
    let date1904 = pivot.date1904;
    for (name, formula) in wishes {
        let name = name.trim();
        let known = item_named(&pivot.cache, field, name, date1904);
        let is_calculated = known.is_some_and(|item| pivot.cache.is_calculated(field, item));
        let Some(formula) = formula else {
            let Some(item) = known.filter(|_| is_calculated) else {
                return Err(format!("\"{title}\" has no calculated item \"{name}\"."));
            };
            let cache = std::sync::Arc::make_mut(&mut pivot.cache);
            // The item stays in the list like one that the data no longer has, so that the others
            // keep their numbers.
            cache
                .calculated
                .retain(|c| (c.field, c.item) != (field, item));
            continue;
        };
        let is_gone = known.is_some_and(|item| {
            let mut items = pivot.fields[field].items.iter();
            items.any(|i| i.item == item && i.gone)
        });
        if name.is_empty() || known.is_some() && !is_calculated && !is_gone {
            return Err(format!(
                "\"{title}\" already has an item \"{name}\", or the name is empty."
            ));
        }
        let formula = formula.trim().trim_start_matches('=').trim();
        if formula.is_empty() || formula.len() > MAX_FORMULA {
            return Err(format!("The calculated item \"{name}\" needs a formula."));
        }
        let mut unknown = None;
        with_names(formula, &mut |used| {
            let item = item_named(&pivot.cache, field, used, date1904);
            if item.is_none() || item == known {
                unknown.get_or_insert_with(|| used.to_owned());
            }
            Some(String::new())
        });
        if let Some(unknown) = unknown {
            let own = &pivot.cache.fields[field];
            let names = own.items.iter().take(40);
            let names: Vec<String> = names
                .map(|i| format!("\"{}\"", item_text(i, &own.format, date1904)))
                .collect();
            return Err(format!(
                "A calculated item can only use the other items of \"{title}\", and \"{unknown}\" is none of them. They are {}. Put names with spaces between single quotes.",
                names.join(", ")
            ));
        }
        let cache = std::sync::Arc::make_mut(&mut pivot.cache);
        let formula = formula.to_owned();
        if let Some(item) = known.filter(|_| is_calculated) {
            let mut all = cache.calculated.iter_mut();
            if let Some(own) = all.find(|c| (c.field, c.item) == (field, item)) {
                own.formula = formula;
            }
            continue;
        }
        if cache.calculated.len() >= MAX_CALCULATED {
            return Err("There are too many calculated items already.".into());
        }
        let own = &mut cache.fields[field];
        let item = known.unwrap_or_else(|| {
            own.items.push(Item::Text(name.into()));
            own.items.len() as u32 - 1
        });
        own.lists_items = true;
        cache.calculated.push(CalculatedItem {
            field,
            item,
            formula,
        });
    }
    Ok(())
}

/// The nodes of the innermost level.
fn leaves(tree: &Tree) -> Vec<u32> {
    let all = 0..tree.nodes.len() as u32;
    all.filter(|n| tree.is_leaf(*n)).collect()
}

/// Works out the calculated items for every group and adds them to the totals.
pub fn add(pivot: &Pivot, sums: &mut Sums, most: usize) -> Result<(), String> {
    for own in &pivot.cache.calculated {
        let place = |tree: &Tree| tree.fields.iter().position(|f| *f == own.field);
        let (is_row, level) = match (place(&sums.rows), place(&sums.columns)) {
            (Some(level), _) => (true, level),
            (_, Some(level)) => (false, level),
            _ => continue,
        };
        let items = &pivot.fields[own.field].items;
        let place_of = |item: u32| items.iter().position(|i| i.item == item).map(|p| p as u32);
        let Some(own_place) = place_of(own.item) else {
            continue;
        };
        // The items it uses, in the order of the cells that hold their values.
        let mut used: Vec<u32> = Vec::new();
        let formula = with_names(&own.formula, &mut |name| {
            let item = item_named(&pivot.cache, own.field, name, pivot.date1904)?;
            let place = place_of(item)?;
            let col = used.iter().position(|u| *u == place).unwrap_or_else(|| {
                used.push(place);
                used.len() - 1
            });
            Some(cell_name(0, col as u32))
        });
        let Some(formula) = formula else {
            return Err(format!(
                "The calculated item \"{}\" of \"{}\" cannot be worked out here.",
                super::tree::label(pivot, own.field, own_place),
                pivot.field_name(own.field)
            ));
        };

        let tree = if is_row { &sums.rows } else { &sums.columns };
        let other_leaves = leaves(if is_row { &sums.columns } else { &sums.rows });
        // Every place in the other levels where one of the items has data.
        let mut known = HashSet::new();
        let mut paths: Vec<Vec<u32>> = Vec::new();
        for leaf in leaves(tree) {
            let mut path = tree.path(leaf);
            if !used.is_empty() && !used.contains(&path[level]) {
                continue;
            }
            path[level] = own_place;
            if known.insert(path.clone()) {
                paths.push(path);
            }
        }
        if paths.len() * other_leaves.len() * sums.measures.len().max(1) > most {
            return Err(TOO_LARGE.into());
        }
        // The formula engine reads cells, so the values of each place become a row.
        let functions: Vec<Function> = sums
            .measures
            .iter()
            .map(|m| function_of(pivot, *m))
            .collect();
        let mut book = Workbook::new(FileKind::Xlsx);
        let mut jobs = Vec::new();
        for path in &paths {
            for &other in &other_leaves {
                for (measure, function) in functions.iter().enumerate() {
                    let row = (jobs.len() % MAX_ROWS as usize) as u32;
                    if row == 0 {
                        book.sheets.push(Sheet::default());
                    }
                    let mut has_data = used.is_empty();
                    for (col, item) in used.iter().enumerate() {
                        let mut path = path.clone();
                        path[level] = *item;
                        let leaf = path.iter().try_fold(0, |node, item| tree.find(node, *item));
                        let totals = leaf.and_then(|leaf| {
                            let at = if is_row { (leaf, other) } else { (other, leaf) };
                            sums.at(at.0, at.1)
                        });
                        let Some(totals) = totals else { continue };
                        has_data = true;
                        let value = match totals[measure].value(*function) {
                            Ok(v) => Value::Number(v),
                            Err(e) => Value::Error(e),
                        };
                        if let Some(sheet) = book.sheets.last_mut() {
                            sheet.cell_mut(row, col as u32).value = value;
                        }
                    }
                    jobs.push(has_data.then_some((path, other, measure, *function)));
                }
            }
        }
        let calculator = Calculator::new(&book, BUDGET);
        let mut results = Vec::new();
        for (at, job) in jobs.into_iter().enumerate() {
            let Some((path, other, measure, function)) = job else {
                continue;
            };
            let (sheet, row) = (at / MAX_ROWS as usize, (at % MAX_ROWS as usize) as u32);
            let formula = copy_shift(&formula, i64::from(row), 0);
            // Beside the values, so that no formula reads its own cell.
            let value = match calculator.value((sheet, row, used.len() as u32), &formula) {
                Some(Value::Number(v)) => Ok(v),
                Some(Value::Bool(v)) => Ok(f64::from(u8::from(v))),
                Some(Value::Empty) => Ok(0.0),
                Some(Value::Error(e)) => Err(e),
                _ => Err(ErrorKind::Value),
            };
            results.push((path.clone(), other, measure, Totals::one(value, function)));
        }
        for (path, other, measure, totals) in results {
            sums.add_group(is_row, &path, other, measure, totals)?;
        }
    }
    Ok(())
}

/// How the values of a field are put together. Only one value of the table reads each field.
fn function_of(pivot: &Pivot, field: usize) -> Function {
    let own = pivot.data.iter().find(|d| d.field == field);
    own.map_or(Function::Sum, |d| d.function)
}
