//! Adds up the records for every group of rows and columns.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::cache::{Data, shown_numbers};
use super::{Axis, Compare, Filter, FilterKind, Function, Item, Order, Pivot, PivotItem, items};
use crate::sheets::formula::now_serial;
use crate::sheets::model::{ErrorKind, Value};
use crate::sheets::numfmt::format_value;

/// Groups of rows times groups of columns times values. Each takes about eighty bytes.
const MAX_TOTALS: usize = 3_000_000;
pub const TOO_LARGE: &str =
    "The pivot table would be too large. Use fields with fewer different values.";

/// Everything the functions need to know about a set of values.
#[derive(Debug, Clone, Copy, Default)]
pub struct Totals {
    pub count: u64,
    pub numbers: u64,
    pub sum: f64,
    min: f64,
    max: f64,
    product: f64,
    mean: f64,
    /// The sum of the squared distances from the mean.
    spread: f64,
    pub error: Option<ErrorKind>,
}

/// What an item adds to the totals.
#[derive(Debug, Clone, Copy)]
enum Part {
    Nothing,
    Other,
    Number(f64),
    Error(ErrorKind),
}

impl Part {
    fn of(item: &Item) -> Self {
        match item {
            Item::Blank => Self::Nothing,
            Item::Number(v) | Item::Date(v) => Self::Number(*v),
            Item::Text(_) | Item::Bool(_) => Self::Other,
            Item::Error(e) => Self::Error(*e),
        }
    }
}

impl Totals {
    /// The totals of a single value that a formula gave, as the result of a function.
    pub fn one(value: Result<f64, ErrorKind>, function: Function) -> Self {
        let mut own = Self::default();
        match value {
            Err(error) => own.add(Part::Error(error)),
            Ok(count) if matches!(function, Function::Count | Function::CountNumbers) => {
                own.count = count.round().max(0.0) as u64;
                own.numbers = own.count;
            }
            Ok(v) => own.add(Part::Number(v)),
        }
        own
    }

    /// Adds the totals of other records. The distances from the mean are not kept, because no
    /// function that needs them goes together with calculated items.
    fn merge(&mut self, other: &Self) {
        self.count += other.count;
        self.sum += other.sum;
        self.error = self.error.or(other.error);
        if other.numbers == 0 {
            return;
        }
        if self.numbers == 0 {
            (self.min, self.max, self.product) = (other.min, other.max, other.product);
        } else {
            self.min = self.min.min(other.min);
            self.max = self.max.max(other.max);
            self.product *= other.product;
        }
        self.numbers += other.numbers;
    }

    fn add(&mut self, part: Part) {
        match part {
            Part::Nothing => {}
            Part::Other => self.count += 1,
            Part::Error(error) => {
                self.count += 1;
                self.error = self.error.or(Some(error));
            }
            Part::Number(v) => {
                self.count += 1;
                self.numbers += 1;
                self.sum += v;
                if self.numbers == 1 {
                    (self.min, self.max, self.product) = (v, v, v);
                } else {
                    self.min = self.min.min(v);
                    self.max = self.max.max(v);
                    self.product *= v;
                }
                let distance = v - self.mean;
                self.mean += distance / self.numbers as f64;
                self.spread += distance * (v - self.mean);
            }
        }
    }

    pub fn value(&self, function: Function) -> Result<f64, ErrorKind> {
        if function == Function::Count {
            return Ok(self.count as f64);
        }
        if function == Function::CountNumbers {
            return Ok(self.numbers as f64);
        }
        if let Some(error) = self.error {
            return Err(error);
        }
        let count = self.numbers as f64;
        let over = |value: f64, by: f64| {
            if by > 0.0 {
                Ok(value / by)
            } else {
                Err(ErrorKind::Div0)
            }
        };
        let value = match function {
            Function::Sum => self.sum,
            Function::Average => over(self.sum, count)?,
            Function::Max => self.max,
            Function::Min => self.min,
            Function::Product => self.product,
            Function::StdDev => over(self.spread, count - 1.0)?.sqrt(),
            Function::StdDevP => over(self.spread, count)?.sqrt(),
            Function::Var => over(self.spread, count - 1.0)?,
            _ => over(self.spread, count)?,
        };
        if value.is_finite() {
            Ok(value)
        } else {
            Err(ErrorKind::Num)
        }
    }
}

/// One item under the items of the fields before it. The first node is the total of everything.
#[derive(Debug, Clone, Default)]
pub struct Node {
    pub parent: u32,
    /// How many fields it has, counting its own.
    pub depth: usize,
    /// The place of the item in the list of its field.
    pub item: u32,
    /// In the order they are shown.
    pub children: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Tree {
    /// The fields of the levels, from the outside in.
    pub fields: Vec<usize>,
    pub nodes: Vec<Node>,
    known: HashMap<(u32, u32), u32>,
}

impl Tree {
    fn new(fields: Vec<usize>) -> Self {
        Self {
            fields,
            nodes: vec![Node::default()],
            known: HashMap::new(),
        }
    }

    fn child(&mut self, parent: u32, item: u32) -> u32 {
        let next = self.nodes.len() as u32;
        let node = *self.known.entry((parent, item)).or_insert(next);
        if node == next {
            self.nodes.push(Node {
                parent,
                depth: self.nodes[parent as usize].depth + 1,
                item,
                children: Vec::new(),
            });
            self.nodes[parent as usize].children.push(node);
        }
        node
    }

    pub fn find(&self, parent: u32, item: u32) -> Option<u32> {
        self.known.get(&(parent, item)).copied()
    }

    /// The places of the items of a node, from the outside in.
    pub fn path(&self, node: u32) -> Vec<u32> {
        let nodes = &self.line(node)[1..];
        nodes.iter().map(|n| self.nodes[*n as usize].item).collect()
    }

    pub fn is_leaf(&self, node: u32) -> bool {
        self.nodes[node as usize].depth == self.fields.len()
    }

    /// The node and those above it, down from the total of everything.
    pub fn line(&self, node: u32) -> Vec<u32> {
        let mut line = vec![node];
        let mut at = node;
        while at != 0 {
            at = self.nodes[at as usize].parent;
            line.push(at);
        }
        line.reverse();
        line
    }
}

/// Rows and columns that a filter leaves out: whether it is a row, and the places of its items.
type Gone = HashSet<(bool, Vec<u32>)>;

/// The totals of all groups.
pub struct Sums {
    pub rows: Tree,
    pub columns: Tree,
    /// The fields that are added up.
    pub measures: Vec<usize>,
    places: HashMap<(u32, u32), u32>,
    totals: Vec<Totals>,
}

impl Sums {
    /// The totals of a group, one for each measure. None when no record belongs to it.
    pub fn at(&self, row: u32, column: u32) -> Option<&[Totals]> {
        let start = *self.places.get(&(row, column))? as usize * self.measures.len();
        self.totals.get(start..start + self.measures.len())
    }

    /// Adds the totals of a new row or column, given by the places of its items, in one group of the
    /// other axis, and in all groups around both.
    pub fn add_group(
        &mut self,
        is_row: bool,
        path: &[u32],
        other: u32,
        measure: usize,
        totals: Totals,
    ) -> Result<(), String> {
        let (tree, other_tree) = if is_row {
            (&mut self.rows, &self.columns)
        } else {
            (&mut self.columns, &self.rows)
        };
        let leaf = path.iter().fold(0, |node, item| tree.child(node, *item));
        let others = other_tree.line(other);
        let width = self.measures.len();
        for node in tree.line(leaf) {
            for &other in &others {
                let key = if is_row { (node, other) } else { (other, node) };
                let next = self.places.len() as u32;
                let place = *self.places.entry(key).or_insert(next);
                if place == next {
                    if (self.places.len() + 1) * width > MAX_TOTALS {
                        return Err(TOO_LARGE.into());
                    }
                    let size = self.totals.len() + width;
                    self.totals.resize(size, Totals::default());
                }
                self.totals[place as usize * width + measure].merge(&totals);
            }
        }
        Ok(())
    }

    /// The same without hidden items and what filters left out.
    fn without(&self, pivot: &Pivot, gone: &Gone) -> Result<Self, String> {
        let shown = |tree: &Tree, is_row: bool| -> HashMap<u32, Vec<u32>> {
            let leaves = (0..tree.nodes.len() as u32).filter(|n| tree.is_leaf(*n));
            let is_shown = |path: &[u32]| {
                let mut items = tree.fields.iter().zip(path);
                let is_hidden = items.any(|(field, place)| {
                    let item = pivot.fields[*field].items.get(*place as usize);
                    item.is_some_and(|i| i.hidden)
                });
                let mut starts = 1..=path.len();
                !is_hidden && !starts.any(|n| gone.contains(&(is_row, path[..n].to_vec())))
            };
            let paths = leaves.map(|n| (n, tree.path(n)));
            paths.filter(|p| is_shown(&p.1)).collect()
        };
        let (rows, columns) = (shown(&self.rows, true), shown(&self.columns, false));
        let mut new = Self {
            rows: Tree::new(self.rows.fields.clone()),
            columns: Tree::new(self.columns.fields.clone()),
            measures: self.measures.clone(),
            places: HashMap::new(),
            totals: Vec::new(),
        };
        let mut groups: Vec<(u32, u32, u32)> = self
            .places
            .iter()
            .map(|((row, column), place)| (*place, *row, *column))
            .filter(|(_, row, column)| rows.contains_key(row) && columns.contains_key(column))
            .collect();
        groups.sort_unstable();
        for (_, row, column) in groups {
            let path = columns[&column].iter();
            let other = path.fold(0, |node, item| new.columns.child(node, *item));
            let totals = self.at(row, column).unwrap_or_default();
            for (measure, totals) in totals.iter().enumerate() {
                new.add_group(true, &rows[&row], other, measure, *totals)?;
            }
        }
        Ok(new)
    }

    pub fn groups(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.places.keys().copied()
    }
}

/// A field as the records see it: its column, and what each number there stands for.
struct Lens<'a> {
    column: &'a [u32],
    /// The place in the list of the pivot field for each item of the column.
    places: Vec<u32>,
}

impl<'a> Lens<'a> {
    fn new(pivot: &Pivot, data: &'a Data, field: usize) -> Self {
        let cache = &pivot.cache;
        let (base, shown) = shown_numbers(cache, field, pivot.date1904);
        let count = cache.fields[field].shown_items().len();
        let mut by_item = vec![0; count];
        for (place, item) in pivot.fields[field].items.iter().enumerate() {
            if let Some(slot) = by_item.get_mut(item.item as usize) {
                *slot = place as u32;
            }
        }
        let places = match shown {
            Some(shown) => shown
                .into_iter()
                .map(|n| by_item.get(n as usize).copied().unwrap_or(0))
                .collect(),
            None => by_item,
        };
        Self {
            column: &data.columns[base],
            places,
        }
    }

    fn place(&self, record: usize) -> u32 {
        self.places[self.column[record] as usize]
    }
}

fn fields_of(axis: &[Axis]) -> Vec<usize> {
    axis.iter()
        .filter_map(|a| match a {
            Axis::Field(field) => Some(*field),
            Axis::Values => None,
        })
        .collect()
}

/// The number of each measure for each item of its column.
fn parts_of(pivot: &Pivot, field: usize) -> (usize, Vec<Part>) {
    let cache = &pivot.cache;
    let own = &cache.fields[field];
    if own.is_stored {
        return (field, own.items.iter().map(Part::of).collect());
    }
    let (base, shown) = shown_numbers(cache, field, pivot.date1904);
    let items = own.shown_items();
    let part = |n: u32| items.get(n as usize).map_or(Part::Nothing, Part::of);
    (
        base,
        shown.unwrap_or_default().into_iter().map(part).collect(),
    )
}

/// Adds up all records that the filters let through.
pub fn add_up(pivot: &Pivot, data: &Data, measures: Vec<usize>) -> Result<Sums, String> {
    let row_fields = fields_of(&pivot.rows);
    let column_fields = fields_of(&pivot.columns);
    let lens = |field: &usize| Lens::new(pivot, data, *field);
    let row_lenses: Vec<Lens<'_>> = row_fields.iter().map(lens).collect();
    let column_lenses: Vec<Lens<'_>> = column_fields.iter().map(lens).collect();
    // Calculated items also work with items that are hidden, which are left out later.
    let has_formulas = |field: usize| {
        let is_placed = row_fields.contains(&field) || column_fields.contains(&field);
        is_placed && pivot.cache.calculated.iter().any(|c| c.field == field)
    };
    let mut visible = chosen_records(pivot, data, has_formulas);
    let parts: Vec<(usize, Vec<Part>)> = measures
        .iter()
        .map(|&field| parts_of(pivot, field))
        .collect();
    let run = |visible: &[bool]| -> Result<(Sums, Vec<(u32, u32)>), String> {
        let mut sums = Sums {
            rows: Tree::new(row_fields.clone()),
            columns: Tree::new(column_fields.clone()),
            measures: measures.clone(),
            places: HashMap::new(),
            totals: Vec::new(),
        };
        let mut leaves = vec![(0, 0); data.records];
        let (mut row_line, mut column_line) = (Vec::new(), Vec::new());
        let width = measures.len();
        for record in (0..data.records).filter(|r| visible[*r]) {
            row_line.clear();
            row_line.push(0);
            for lens in &row_lenses {
                let above = row_line[row_line.len() - 1];
                row_line.push(sums.rows.child(above, lens.place(record)));
            }
            column_line.clear();
            column_line.push(0);
            for lens in &column_lenses {
                let above = column_line[column_line.len() - 1];
                column_line.push(sums.columns.child(above, lens.place(record)));
            }
            leaves[record] = (
                row_line[row_line.len() - 1],
                column_line[column_line.len() - 1],
            );
            for &row in &row_line {
                for &column in &column_line {
                    let next = sums.places.len() as u32;
                    let place = *sums.places.entry((row, column)).or_insert(next);
                    if place == next {
                        if (sums.places.len() + 1) * width.max(1) > MAX_TOTALS {
                            return Err(TOO_LARGE.into());
                        }
                        let size = sums.totals.len() + width;
                        sums.totals.resize(size, Totals::default());
                    }
                    let start = place as usize * width;
                    for ((column, parts), total) in
                        parts.iter().zip(&mut sums.totals[start..start + width])
                    {
                        total.add(parts[data.columns[*column][record] as usize]);
                    }
                }
            }
        }
        Ok((sums, leaves))
    };
    let (mut sums, mut leaves) = run(&visible)?;
    let has_formulas = pivot.cache.calculated.iter().any(|c| {
        let field = &c.field;
        row_fields.contains(field) || column_fields.contains(field)
    });
    // With calculated items everything is kept, and filters only choose from it.
    let mut all = None;
    let mut gone = Gone::new();
    if has_formulas {
        items::add(pivot, &mut sums, MAX_TOTALS)?;
        let shown = sums.without(pivot, &gone)?;
        all = Some(std::mem::replace(&mut sums, shown));
    }
    for filter in &pivot.filters {
        if filter.kind.is_by_date() {
            continue;
        }
        let is_row = row_fields.contains(&filter.field);
        if !is_row && !column_fields.contains(&filter.field) {
            continue;
        }
        let tree = if is_row { &sums.rows } else { &sums.columns };
        let out = left_out(pivot, &sums, tree, is_row, filter);
        if let Some(all) = &all {
            gone.extend(out.iter().map(|node| (is_row, tree.path(*node))));
            sums = all.without(pivot, &gone)?;
            continue;
        }
        for (record, visible) in visible.iter_mut().enumerate() {
            let leaf = if is_row {
                leaves[record].0
            } else {
                leaves[record].1
            };
            *visible &= !tree.line(leaf).iter().any(|n| out.contains(n));
        }
        (sums, leaves) = run(&visible)?;
    }
    for (is_row, fields) in [(true, &row_fields), (false, &column_fields)] {
        let mut tree = std::mem::take(if is_row {
            &mut sums.rows
        } else {
            &mut sums.columns
        });
        add_empty(pivot, &mut tree, fields)?;
        put_in_order(pivot, &sums, &mut tree, is_row);
        *(if is_row {
            &mut sums.rows
        } else {
            &mut sums.columns
        }) = tree;
    }
    Ok(sums)
}

/// Which records the chosen items and the dates let through. A slicer can also filter by a field that
/// is nowhere in the table. `ignores` names fields whose choice does not count.
fn chosen_records(pivot: &Pivot, data: &Data, ignores: impl Fn(usize) -> bool) -> Vec<bool> {
    let mut visible = vec![true; data.records];
    for (index, field) in pivot.fields.iter().enumerate() {
        let hidden = field.items.iter().map(|i| !pivot.is_chosen(index, i));
        let hidden: Vec<bool> = hidden.collect();
        if !hidden.contains(&true) || ignores(index) {
            continue;
        }
        let lens = Lens::new(pivot, data, index);
        for (record, visible) in visible.iter_mut().enumerate() {
            let place = lens.place(record) as usize;
            *visible &= !hidden.get(place).copied().unwrap_or(false);
        }
    }
    hide_dates(pivot, data, &mut visible, ignores);
    visible
}

/// Which items of a field, by their place in its list, have data that the choices in other fields
/// let through.
pub fn items_with_data(pivot: &Pivot, data: &Data, field: usize) -> Vec<bool> {
    let mut found = vec![false; pivot.fields[field].items.len()];
    if found.is_empty() {
        return found;
    }
    let visible = chosen_records(pivot, data, |f| f == field);
    let lens = Lens::new(pivot, data, field);
    for record in (0..data.records).filter(|r| visible[*r]) {
        if let Some(found) = found.get_mut(lens.place(record) as usize) {
            *found = true;
        }
    }
    found
}

/// Leaves out the records whose date a filter does not let through. The dates themselves count, also
/// when the field shows groups of them.
fn hide_dates(pivot: &Pivot, data: &Data, visible: &mut [bool], ignores: impl Fn(usize) -> bool) {
    let today = now_serial(pivot.date1904);
    for filter in &pivot.filters {
        if !filter.kind.is_by_date() || ignores(filter.field) {
            continue;
        }
        let (base, _) = shown_numbers(&pivot.cache, filter.field, pivot.date1904);
        let keeps = |item: &Item| {
            let date = match item {
                Item::Date(v) => Some(*v),
                _ => None,
            };
            let kept = filter.kind.keeps_date(date, today, pivot.date1904);
            kept.unwrap_or(true)
        };
        let kept: Vec<bool> = pivot.cache.fields[base].items.iter().map(keeps).collect();
        for (visible, item) in visible.iter_mut().zip(&data.columns[base]) {
            *visible &= kept.get(*item as usize).copied().unwrap_or(true);
        }
    }
}

/// Adds the items without data for the fields that show them.
fn add_empty(pivot: &Pivot, tree: &mut Tree, fields: &[usize]) -> Result<(), String> {
    for (depth, field) in fields.iter().enumerate() {
        let field = &pivot.fields[*field];
        if !field.show_empty || pivot.filters.iter().any(|f| f.field == fields[depth]) {
            continue;
        }
        let parents: Vec<u32> = (0..tree.nodes.len() as u32)
            .filter(|n| tree.nodes[*n as usize].depth == depth)
            .collect();
        for parent in parents {
            for (place, item) in field.items.iter().enumerate() {
                if !item.hidden && !item.gone {
                    tree.child(parent, place as u32);
                }
            }
            if tree.nodes.len() > super::MAX_CELLS {
                return Err(TOO_LARGE.into());
            }
        }
    }
    Ok(())
}

/// The group of the other axis whose values give the order. None when it has no data.
fn sorted_within(pivot: &Pivot, sums: &Sums, is_row: bool, within: &[(usize, u32)]) -> Option<u32> {
    let tree = if is_row { &sums.columns } else { &sums.rows };
    within.iter().try_fold(0, |node, (field, item)| {
        let mut items = pivot.fields[*field].items.iter();
        tree.find(node, items.position(|i| i.item == *item)? as u32)
    })
}

/// A value of one group for sorting and filters: the data field in one group of the other axis,
/// where 0 is all of it.
fn measure(
    pivot: &Pivot,
    sums: &Sums,
    (node, other): (u32, u32),
    is_row: bool,
    data: usize,
) -> Option<f64> {
    let field = pivot.data.get(data)?;
    let place = sums.measures.iter().position(|m| *m == field.field)?;
    let totals = if is_row {
        sums.at(node, other)
    } else {
        sums.at(other, node)
    };
    totals?[place].value(field.function).ok()
}

fn put_in_order(pivot: &Pivot, sums: &Sums, tree: &mut Tree, is_row: bool) {
    for at in 0..tree.nodes.len() {
        let Some(&field) = tree.fields.get(tree.nodes[at].depth) else {
            continue;
        };
        let field = &pivot.fields[field];
        let mut children = std::mem::take(&mut tree.nodes[at].children);
        let item = |node: &u32| tree.nodes[*node as usize].item;
        match (field.order, field.order_by) {
            (Order::Manual, _) | (_, None) => children.sort_by_key(item),
            (order, Some(data)) => {
                let other = sorted_within(pivot, sums, is_row, &field.order_in);
                let value = |node: u32| measure(pivot, sums, (node, other?), is_row, data);
                let mut keyed: Vec<(Option<f64>, u32)> =
                    children.iter().map(|&n| (value(n), n)).collect();
                keyed.sort_by(|a, b| {
                    let by_value = match (a.0, b.0) {
                        (Some(a), Some(b)) if order == Order::Ascending => a.total_cmp(&b),
                        (Some(a), Some(b)) => b.total_cmp(&a),
                        // Groups without a value come last.
                        (a, b) => b.is_some().cmp(&a.is_some()),
                    };
                    by_value.then_with(|| item(&a.1).cmp(&item(&b.1)))
                });
                children = keyed.into_iter().map(|k| k.1).collect();
            }
        }
        tree.nodes[at].children = children;
    }
}

fn name_matches(compare: Compare, name: &str, first: &str, second: &str) -> bool {
    let name = name.to_lowercase();
    let (first, second) = (first.to_lowercase(), second.to_lowercase());
    match compare {
        Compare::BeginsWith => name.starts_with(&first),
        Compare::NotBeginsWith => !name.starts_with(&first),
        Compare::EndsWith => name.ends_with(&first),
        Compare::NotEndsWith => !name.ends_with(&first),
        Compare::Contains => name.contains(&first),
        Compare::NotContains => !name.contains(&first),
        _ => match (name.parse::<f64>(), first.parse::<f64>()) {
            (Ok(value), Ok(first)) => {
                compare.fits(&value, &first, &second.parse().unwrap_or(first))
            }
            _ => compare.fits(name.as_str(), &first, &second),
        },
    }
}

/// The nodes a filter leaves out.
fn left_out(
    pivot: &Pivot,
    sums: &Sums,
    tree: &Tree,
    is_row: bool,
    filter: &Filter,
) -> HashSet<u32> {
    let mut out = HashSet::new();
    let Some(depth) = tree.fields.iter().position(|f| *f == filter.field) else {
        return out;
    };
    let value = |node: u32| measure(pivot, sums, (node, 0), is_row, filter.measure);
    for parent in tree.nodes.iter().filter(|n| n.depth == depth) {
        let children = parent.children.clone();
        match &filter.kind {
            FilterKind::Name(compare, first, second) => {
                out.extend(children.into_iter().filter(|n| {
                    let place = tree.nodes[*n as usize].item;
                    let name = label(pivot, filter.field, place);
                    !name_matches(*compare, &name, first, second)
                }));
            }
            FilterKind::Value(compare, first, second) => {
                out.extend(
                    children
                        .into_iter()
                        .filter(|n| !compare.fits(&value(*n).unwrap_or(0.0), first, second)),
                );
            }
            FilterKind::Date { .. } | FilterKind::Period(_) => {}
            FilterKind::Top { top, .. }
            | FilterKind::TopPercent { top, .. }
            | FilterKind::TopSum { top, .. } => {
                let mut ranked: Vec<(f64, u32)> = children
                    .into_iter()
                    .map(|n| (value(n).unwrap_or(0.0), n))
                    .collect();
                ranked.sort_by(|a, b| {
                    let order = b.0.total_cmp(&a.0);
                    if *top { order } else { order.reverse() }
                });
                let total: f64 = ranked.iter().map(|r| r.0).sum();
                let mut before = 0.0;
                let mut last = None;
                for (rank, (value, node)) in ranked.into_iter().enumerate() {
                    let fits = match filter.kind {
                        // Items with the same value as the last one stay too.
                        FilterKind::Top { count, .. } => {
                            (rank as f64) < count || last == Some(value)
                        }
                        FilterKind::TopPercent { percent, .. } => before < total * percent / 100.0,
                        FilterKind::TopSum { sum, .. } => before < sum,
                        _ => true,
                    };
                    before += value;
                    if fits {
                        last = Some(value);
                    } else {
                        last = None;
                        out.insert(node);
                    }
                }
            }
        }
    }
    out
}

/// The text of an item, by its place in the list of the field.
pub fn label(pivot: &Pivot, field: usize, place: u32) -> String {
    let item = pivot.fields[field].items.get(place as usize);
    item.map_or_else(String::new, |item| item_name(pivot, field, item))
}

/// The name an item has in lists and labels.
pub fn item_name(pivot: &Pivot, field: usize, item: &PivotItem) -> String {
    if let Some(caption) = &item.caption {
        return caption.to_string();
    }
    let own = &pivot.cache.fields[field];
    let value = own.shown_items().get(item.item as usize);
    value.map_or_else(String::new, |v| item_text(v, &own.format, pivot.date1904))
}

/// The number format of an item in a label.
pub fn item_format<'a>(item: &Item, format: &'a str) -> &'a str {
    match item {
        Item::Date(_) if format == "General" => "m/d/yyyy",
        _ => format,
    }
}

pub fn item_text(item: &Item, format: &str, date1904: bool) -> String {
    match item {
        Item::Blank => "(blank)".into(),
        Item::Text(text) => text.to_string(),
        Item::Number(_) | Item::Date(_) => {
            format_value(item_format(item, format), &item.value(), date1904).text
        }
        Item::Bool(_) | Item::Error(_) => {
            let value: Value = item.value();
            format_value("General", &value, date1904).text
        }
    }
}

/// Days and months in the order of the calendar, which come before other text.
fn calendar_place(text: &str) -> Option<(u8, usize)> {
    const LISTS: [&str; 4] = [
        "sun mon tue wed thu fri sat",
        "sunday monday tuesday wednesday thursday friday saturday",
        "jan feb mar apr may jun jul aug sep oct nov dec",
        "january february march april may june july august september october november december",
    ];
    LISTS.iter().enumerate().find_map(|(list, names)| {
        let place = names.split(' ').position(|n| n == text)?;
        // "May" is in both lists of months, so a list is only told apart by what it is about.
        Some((list as u8 / 2, place))
    })
}

/// Compares items for the order from small to large. Blanks are the last in both directions.
pub fn compare_items(a: &Item, b: &Item, descending: bool) -> Ordering {
    let class = |item: &Item| match item {
        Item::Number(_) | Item::Date(_) => 0,
        Item::Text(_) => 1,
        Item::Bool(_) => 2,
        Item::Error(_) => 3,
        Item::Blank => 4,
    };
    let order = match (a, b) {
        (Item::Blank, _) | (_, Item::Blank) => return class(a).cmp(&class(b)),
        (Item::Number(a) | Item::Date(a), Item::Number(b) | Item::Date(b)) => a.total_cmp(b),
        (Item::Text(a), Item::Text(b)) => {
            let (a, b) = (a.to_lowercase(), b.to_lowercase());
            let places = (calendar_place(&a), calendar_place(&b));
            match places {
                (None, None) => a.cmp(&b),
                (Some(x), Some(y)) => x.cmp(&y).then_with(|| a.cmp(&b)),
                (a, b) => b.is_some().cmp(&a.is_some()),
            }
        }
        (Item::Bool(a), Item::Bool(b)) => a.cmp(b),
        _ => class(a).cmp(&class(b)),
    };
    if descending { order.reverse() } else { order }
}
