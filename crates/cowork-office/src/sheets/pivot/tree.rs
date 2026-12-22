//! Adds up the records for every group of rows and columns.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::cache::{Data, shown_numbers};
use super::{Axis, Compare, Filter, FilterKind, Function, Item, Order, Pivot, PivotItem};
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
    let mut visible = vec![true; data.records];
    let hide = |visible: &mut [bool], lens: &Lens<'_>, hidden: &[bool]| {
        for (record, visible) in visible.iter_mut().enumerate() {
            let place = lens.place(record) as usize;
            *visible &= !hidden.get(place).copied().unwrap_or(false);
        }
    };
    for (field, lens) in row_fields
        .iter()
        .zip(&row_lenses)
        .chain(column_fields.iter().zip(&column_lenses))
    {
        let hidden: Vec<bool> = pivot.fields[*field]
            .items
            .iter()
            .map(|i| i.hidden)
            .collect();
        if hidden.contains(&true) {
            hide(&mut visible, lens, &hidden);
        }
    }
    for page in &pivot.pages {
        let items = pivot.fields[page.field].items.iter();
        let hidden: Vec<bool> = match page.item {
            Some(only) => items.map(|i| i.item != only).collect(),
            None => items.map(|i| i.hidden).collect(),
        };
        if hidden.contains(&true) {
            hide(&mut visible, &lens(&page.field), &hidden);
        }
    }
    // A slicer can filter by a field that is nowhere in the table.
    for (index, field) in pivot.fields.iter().enumerate() {
        let hidden: Vec<bool> = field.items.iter().map(|i| i.hidden).collect();
        if hidden.contains(&true) && !pivot.is_on_axis(index) {
            hide(&mut visible, &lens(&index), &hidden);
        }
    }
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
    for filter in &pivot.filters {
        let is_row = row_fields.contains(&filter.field);
        if !is_row && !column_fields.contains(&filter.field) {
            continue;
        }
        let tree = if is_row { &sums.rows } else { &sums.columns };
        let out = left_out(pivot, &sums, tree, is_row, filter);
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

/// A value of one group for sorting and filters: the data field over all of the other axis.
fn measure(pivot: &Pivot, sums: &Sums, node: u32, is_row: bool, data: usize) -> Option<f64> {
    let field = pivot.data.get(data)?;
    let place = sums.measures.iter().position(|m| *m == field.field)?;
    let totals = if is_row {
        sums.at(node, 0)
    } else {
        sums.at(0, node)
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
                let mut keyed: Vec<(Option<f64>, u32)> = children
                    .iter()
                    .map(|&n| (measure(pivot, sums, n, is_row, data), n))
                    .collect();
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

fn compares<T: PartialOrd + ?Sized>(compare: Compare, value: &T, first: &T, second: &T) -> bool {
    match compare {
        Compare::Equal => value == first,
        Compare::NotEqual => value != first,
        Compare::Greater => value > first,
        Compare::GreaterOrEqual => value >= first,
        Compare::Less => value < first,
        Compare::LessOrEqual => value <= first,
        Compare::Between => value >= first && value <= second,
        Compare::NotBetween => value < first || value > second,
        _ => true,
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
                compares(compare, &value, &first, &second.parse().unwrap_or(first))
            }
            _ => compares(compare, name.as_str(), &first, &second),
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
    let value = |node: u32| measure(pivot, sums, node, is_row, filter.measure);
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
                        .filter(|n| !compares(*compare, &value(*n).unwrap_or(0.0), first, second)),
                );
            }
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
