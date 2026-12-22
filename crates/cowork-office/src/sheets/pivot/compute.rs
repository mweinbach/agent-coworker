//! Lays a pivot table out: the lines of its rows and columns, the labels, and the values.

use std::sync::Arc;

use super::cache::{Data, shown_numbers};
use super::tree::{TOO_LARGE, Tree, add_up, compare_items, item_format, item_text, label};
use super::values::{Values, has_values, measures};
use super::{Axis, Function, GroupKind, Item, Line, LineKind, MAX_CELLS, Order, Pivot, PivotItem};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, Value};

/// The size of the frame that stands for a pivot table without fields.
const EMPTY_SIZE: (u32, u32) = (18, 3);

/// What a cell of a pivot table is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// The name of a field, with a button to filter it.
    Heading,
    /// The name of a value above its cells.
    ValueName,
    RowLabel {
        indent: u32,
    },
    ColumnLabel,
    Value,
}

/// A cell, counted from the first cell of the pivot table.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub row: u32,
    pub col: u32,
    pub value: Value,
    pub format: Option<Arc<str>>,
    pub role: Role,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layout {
    pub rows: u32,
    pub cols: u32,
    pub cells: Vec<Placed>,
    /// The name and the choice of each filter above the table.
    pub pages: Vec<(Placed, Placed)>,
    /// Cells that a label takes together, counted like the cells.
    pub merges: Vec<Area>,
}

/// A line with what is needed to fill it.
struct Row {
    line: Line,
    node: u32,
    data: Option<usize>,
    /// Whether it has values. Headers of groups with a subtotal below have none.
    has_values: bool,
}

/// Brings the items of the fields in line with the data and puts them in order.
fn settle(pivot: &mut Pivot, data: &Data) {
    let cache = pivot.cache.clone();
    for index in 0..pivot.fields.len() {
        let is_used = pivot.is_on_axis(index) || !pivot.fields[index].items.is_empty();
        if !is_used || cache.fields[index].formula.is_some() {
            continue;
        }
        let shown = cache.fields[index].shown_items();
        let group = cache.fields[index].group.as_ref();
        let is_stepped = group.is_some_and(|g| matches!(g.kind, GroupKind::Steps(_)));
        let mut present = vec![is_stepped; shown.len()];
        if !is_stepped {
            let (base, numbers) = shown_numbers(&cache, index, pivot.date1904);
            for item in data.columns.get(base).into_iter().flatten() {
                let item = numbers.as_ref().map_or(*item, |n| n[*item as usize]);
                present[item as usize] = true;
            }
        }
        for own in cache.calculated.iter().filter(|c| c.field == index) {
            present[own.item as usize] = true;
        }
        let field = &mut pivot.fields[index];
        field.items.retain(|i| (i.item as usize) < shown.len());
        let mut known = vec![false; shown.len()];
        for item in &mut field.items {
            known[item.item as usize] = true;
            item.gone = !present[item.item as usize];
        }
        // A filter by hand keeps showing only what was chosen.
        let hides_new = !field.include_new && field.items.iter().any(|i| i.hidden);
        let new = (0..shown.len() as u32).filter(|n| !known[*n as usize]);
        let new: Vec<PivotItem> = new
            .map(|n| PivotItem {
                hidden: hides_new,
                gone: !present[n as usize],
                ..PivotItem::new(n)
            })
            .collect();
        let is_new = field.items.is_empty();
        field.items.extend(new);
        let descending = field.order == Order::Descending;
        if is_stepped {
            // Steps follow each other in time or size, not by their names.
            if is_new || field.order != Order::Manual {
                field.items.sort_by_key(|i| i.item);
                if descending {
                    field.items.reverse();
                }
            }
        } else if (is_new || field.order != Order::Manual) && field.order_by.is_none() {
            field.items.sort_by(|a, b| {
                compare_items(&shown[a.item as usize], &shown[b.item as usize], descending)
            });
        }
    }
}

struct Walk<'a> {
    pivot: &'a Pivot,
    tree: &'a Tree,
    levels: &'a [Axis],
    is_row: bool,
    lines: Vec<Row>,
}

impl Walk<'_> {
    fn push(&mut self, line: Line, node: u32, data: Option<usize>, has_values: bool) {
        self.lines.push(Row {
            line,
            node,
            data,
            has_values,
        });
    }

    fn item(&mut self, path: &[u32], node: u32, data: Option<usize>, has_values: bool) {
        let line = Line {
            kind: LineKind::Item,
            path: path.to_vec(),
            data: data.unwrap_or(0) as u32,
        };
        self.push(line, node, data, has_values);
    }

    fn walk(
        &mut self,
        level: usize,
        node: u32,
        data: Option<usize>,
        path: &mut Vec<u32>,
    ) -> Result<(), String> {
        if self.lines.len() > MAX_ROWS as usize {
            return Err(TOO_LARGE.into());
        }
        let Some(place) = self.levels.get(level) else {
            return Ok(());
        };
        let rest = &self.levels[level + 1..];
        let Axis::Field(field) = *place else {
            for data in 0..self.pivot.data.len() {
                path.push(data as u32);
                if rest.is_empty() || (self.is_row && self.pivot.outline) {
                    self.item(path, node, Some(data), rest.is_empty());
                }
                self.walk(level + 1, node, Some(data), path)?;
                path.pop();
            }
            return Ok(());
        };
        let field = &self.pivot.fields[field];
        let values_below = has_values(rest);
        for child in self.tree.nodes[node as usize].children.clone() {
            let place = self.tree.nodes[child as usize].item;
            path.push(place);
            let is_collapsed = field.items.get(place as usize).is_some_and(|i| i.collapsed);
            if rest.is_empty() || (is_collapsed && !values_below) {
                self.item(path, child, data, true);
            } else {
                let follows = field.default_subtotal && field.subtotals.is_empty();
                let is_outline = self.is_row && field.outline;
                let on_top = is_outline && follows && field.subtotal_on_top && !values_below;
                if is_outline {
                    self.item(path, child, data, on_top);
                }
                self.walk(level + 1, child, data, path)?;
                // Below a single level with the names of the values, a subtotal would repeat them.
                if !on_top && field.has_subtotal() && *rest != [Axis::Values] {
                    self.subtotals(field, path, child, data, values_below);
                }
            }
            if self.is_row && field.blank_line && !rest.is_empty() {
                let line = Line {
                    kind: LineKind::Blank,
                    path: path.clone(),
                    data: 0,
                };
                self.push(line, child, data, false);
            }
            path.pop();
        }
        Ok(())
    }

    fn subtotals(
        &mut self,
        field: &super::PivotField,
        path: &[u32],
        node: u32,
        data: Option<usize>,
        values_below: bool,
    ) {
        let own = field.subtotals.iter().map(|f| Some(*f));
        let follows = field.subtotals.is_empty().then_some(None);
        for function in follows.into_iter().chain(own) {
            let all = if values_below {
                (0..self.pivot.data.len()).map(Some).collect()
            } else {
                vec![data]
            };
            for data in all {
                let line = Line {
                    kind: LineKind::Subtotal(function),
                    path: path.to_vec(),
                    data: data.unwrap_or(0) as u32,
                };
                self.push(line, node, data, true);
            }
        }
    }
}

fn lines(pivot: &Pivot, tree: &Tree, is_row: bool) -> Result<Vec<Row>, String> {
    let (levels, has_total) = if is_row {
        (&pivot.rows, pivot.total_row)
    } else {
        (&pivot.columns, pivot.total_column)
    };
    let mut walk = Walk {
        pivot,
        tree,
        levels,
        is_row,
        lines: Vec::new(),
    };
    if levels.is_empty() {
        // One line with everything.
        if !pivot.data.is_empty() {
            walk.item(&[], 0, None, true);
        }
        return Ok(walk.lines);
    }
    walk.walk(0, 0, None, &mut Vec::new())?;
    if has_total && !tree.fields.is_empty() {
        let all = if has_values(levels) {
            (0..pivot.data.len()).map(Some).collect()
        } else {
            vec![None]
        };
        for data in all {
            let line = Line {
                kind: LineKind::Grand,
                path: Vec::new(),
                data: data.unwrap_or(0) as u32,
            };
            walk.push(line, 0, data, true);
        }
    }
    Ok(walk.lines)
}

/// For each level of the rows its column and how far it is moved in.
pub fn row_places(pivot: &Pivot) -> Vec<(u32, u32)> {
    // The file counts from one step, and the last number stands for none.
    let step = (pivot.indent + 1) % 128;
    let (mut col, mut indent) = (0, 0);
    let mut places = Vec::with_capacity(pivot.rows.len());
    for level in &pivot.rows {
        places.push((col, indent));
        if is_compact(pivot, *level) {
            indent += step;
        } else {
            col += 1;
            indent = 0;
        }
    }
    places
}

fn is_compact(pivot: &Pivot, level: Axis) -> bool {
    match level {
        Axis::Field(field) => pivot.fields[field].is_compact(),
        Axis::Values => pivot.compact && pivot.outline,
    }
}

struct Painter<'a> {
    pivot: &'a Pivot,
    cells: Vec<Placed>,
}

impl Painter<'_> {
    fn put(&mut self, row: u32, col: u32, value: Value, role: Role) {
        self.cells.push(Placed {
            row,
            col,
            value,
            format: None,
            role,
        });
    }

    fn text(&mut self, row: u32, col: u32, text: &str, role: Role) {
        self.put(row, col, Value::text(text), role);
    }

    /// The label of an item: a number or date where the data has one, otherwise text.
    fn label(&self, level: Axis, place: u32) -> (Value, Option<Arc<str>>) {
        let field = match level {
            Axis::Values => {
                let data = self.pivot.data.get(place as usize);
                return (Value::text(data.map_or("", |d| &d.name)), None);
            }
            Axis::Field(field) => field,
        };
        let item = self.pivot.fields[field].items.get(place as usize);
        let own = &self.pivot.cache.fields[field];
        let value = item
            .filter(|i| i.caption.is_none())
            .and_then(|i| own.shown_items().get(i.item as usize));
        match value {
            Some(value @ (Item::Number(_) | Item::Date(_))) => {
                let format = item_format(value, &own.format);
                let format = (format != "General").then(|| format.into());
                (value.value(), format)
            }
            Some(value @ (Item::Bool(_) | Item::Error(_))) => (value.value(), None),
            _ => {
                let text = label(self.pivot, field, place);
                (Value::text(text), None)
            }
        }
    }

    /// What a total is called.
    fn total(&self, line: &Line, levels: &[Axis], data: Option<usize>) -> String {
        let name = |data: usize| self.pivot.data.get(data).map_or("", |d| &*d.name);
        let with_data = data.filter(|_| has_values(&levels[line.path.len().min(levels.len())..]));
        let LineKind::Subtotal(function) = line.kind else {
            let grand = self.pivot.captions.grand.as_deref();
            return match with_data {
                Some(data) => format!("Total {}", name(data)),
                None => grand.unwrap_or("Grand Total").to_owned(),
            };
        };
        let level = line.path.len() - 1;
        let item = match levels[level] {
            Axis::Field(field) => label(self.pivot, field, line.path[level]),
            Axis::Values => name(line.path[level] as usize).to_owned(),
        };
        match (with_data, function) {
            (Some(data), _) => format!("{item} {}", name(data)),
            (None, Some(function)) => format!("{item} {}", function.caption()),
            (None, None) => format!("{item} Total"),
        }
    }

    /// Writes the labels of one line. `place` gives the cell of a level.
    fn line(
        &mut self,
        row: &Row,
        before: Option<&Row>,
        levels: &[Axis],
        place: impl Fn(usize) -> (u32, u32, Role),
    ) {
        let line = &row.line;
        match line.kind {
            LineKind::Blank => {}
            LineKind::Grand | LineKind::Subtotal(_) => {
                let (r, c, role) = place(line.path.len().saturating_sub(1));
                let text = self.total(line, levels, row.data);
                self.text(r, c, &text, role);
            }
            LineKind::Item => {
                let shared = before.map_or(0, |b| shared_levels(&b.line, line));
                for (level, item) in line.path.iter().enumerate() {
                    let repeats = match levels[level] {
                        Axis::Field(field) => {
                            let field = &self.pivot.fields[field];
                            field.repeat_labels && !field.is_compact()
                        }
                        Axis::Values => false,
                    };
                    if level < shared && !repeats {
                        continue;
                    }
                    let (value, format) = self.label(levels[level], *item);
                    let (r, c, role) = place(level);
                    self.put(r, c, value, role);
                    if let Some(last) = self.cells.last_mut() {
                        last.format = format;
                    }
                }
            }
        }
    }
}

pub use super::tree::items_with_data;

/// How many levels a line shares with the one before it, which are not written again.
pub fn shared_levels(before: &Line, line: &Line) -> usize {
    let same = before.path.iter().zip(&line.path);
    let shared = same.take_while(|(a, b)| a == b).count();
    shared.min(line.path.len().saturating_sub(1))
}

/// Works the pivot table out: settles its items, and sets its lines and the size of its area.
pub fn lay_out(pivot: &mut Pivot, data: &Data) -> Result<Layout, String> {
    let reason = pivot.obstacle.as_ref().or(pivot.cache.obstacle.as_ref());
    if let Some(reason) = reason {
        return Err(reason.clone());
    }
    settle(pivot, data);
    if let Some(reason) = super::items::why_not(pivot) {
        return Err(reason);
    }
    let mut painter = Painter {
        pivot: &*pivot,
        cells: Vec::new(),
    };
    let pages = pages(&painter);
    if pivot.is_empty() {
        let (rows, cols) = EMPTY_SIZE;
        (
            pivot.first_header_row,
            pivot.first_data_row,
            pivot.first_data_col,
        ) = (0, 0, 0);
        pivot.row_lines.clear();
        pivot.column_lines.clear();
        return Ok(Layout {
            rows,
            cols,
            pages,
            ..Layout::default()
        });
    }
    let sums = add_up(pivot, data, measures(pivot)?)?;
    let rows = lines(pivot, &sums.rows, true)?;
    let columns = lines(pivot, &sums.columns, false)?;
    if rows.len() * columns.len() > MAX_CELLS || columns.len() > MAX_COLS as usize {
        return Err(TOO_LARGE.into());
    }
    let values = Values::new(pivot, sums);

    let places = row_places(pivot);
    let label_cols = match places.last() {
        Some(last) => last.0 + 1,
        // Values of columns without rows still have a name in front.
        None => u32::from(pivot.columns.iter().any(|c| *c != Axis::Values)),
    };
    let only_values = pivot.columns == [Axis::Values] && pivot.hides_values_row;
    let has_column_fields = !pivot.columns.is_empty() && !only_values;
    let first_data_row = if has_column_fields {
        1 + pivot.columns.len() as u32
    } else {
        1
    };
    let single = (pivot.data.len() == 1).then(|| pivot.data[0].name.clone());

    // The headings.
    if pivot.show_headers {
        for (level, (col, _)) in places.iter().enumerate() {
            let compact = is_compact(pivot, pivot.rows[level]);
            let starts_column = level == 0 || places[level - 1].0 != *col;
            if !starts_column {
                continue;
            }
            let text: Arc<str> = match pivot.rows[level] {
                _ if compact && *col == 0 => pivot
                    .captions
                    .rows
                    .clone()
                    .unwrap_or_else(|| "Row Labels".into()),
                Axis::Field(field) => pivot.field_name(field),
                Axis::Values => pivot.captions.values.clone(),
            };
            painter.text(first_data_row - 1, *col, &text, Role::Heading);
        }
        if has_column_fields {
            let mut names: Vec<Arc<str>> = Vec::new();
            for level in &pivot.columns {
                if is_compact(pivot, *level) && *level != Axis::Values {
                    if names.is_empty() {
                        let own = pivot.captions.columns.clone();
                        names.push(own.unwrap_or_else(|| "Column Labels".into()));
                    }
                    break;
                }
                names.push(match level {
                    Axis::Field(field) => pivot.field_name(*field),
                    Axis::Values => pivot.captions.values.clone(),
                });
            }
            // A heading past the last column would lie outside of the table.
            for (at, name) in names.iter().take(columns.len()).enumerate() {
                painter.text(0, label_cols + at as u32, name, Role::Heading);
            }
        }
    }
    if let Some(name) = &single {
        let place = match (has_column_fields, pivot.rows.is_empty()) {
            (true, true) => (first_data_row, 0),
            (true, false) => (0, 0),
            (false, _) => (0, label_cols),
        };
        painter.text(place.0, place.1, name, Role::ValueName);
    }

    // The labels.
    for (at, row) in rows.iter().enumerate() {
        let before = at.checked_sub(1).map(|b| &rows[b]);
        painter.line(row, before, &pivot.rows, |level| {
            let (col, indent) = places.get(level).copied().unwrap_or_default();
            (first_data_row + at as u32, col, Role::RowLabel { indent })
        });
    }
    for (at, column) in columns.iter().enumerate() {
        let before = at.checked_sub(1).map(|b| &columns[b]);
        if pivot.columns.is_empty() {
            break;
        }
        painter.line(column, before, &pivot.columns, |level| {
            let row = if only_values { 0 } else { 1 + level as u32 };
            let role = if pivot.columns[level] == Axis::Values {
                Role::ValueName
            } else {
                Role::ColumnLabel
            };
            (row, label_cols + at as u32, role)
        });
    }

    // The values.
    for (r, row) in rows.iter().enumerate().filter(|r| r.1.has_values) {
        for (c, column) in columns.iter().enumerate() {
            let data = row.data.or(column.data).unwrap_or(0);
            let Some(field) = pivot.data.get(data) else {
                continue;
            };
            let function = own_function(&row.line).or_else(|| own_function(&column.line));
            let value = match values.value(row.node, column.node, data, function) {
                Value::Error(_) if pivot.captions.error.is_some() => {
                    Value::text(pivot.captions.error.as_deref().unwrap_or_default())
                }
                Value::Empty => match pivot.captions.missing.as_deref() {
                    Some(text) => text
                        .trim()
                        .parse()
                        .ok()
                        .filter(|v: &f64| v.is_finite())
                        .map_or_else(|| Value::text(text), Value::Number),
                    None => Value::Empty,
                },
                value => value,
            };
            let place = (first_data_row + r as u32, label_cols + c as u32);
            painter.put(place.0, place.1, value, Role::Value);
            if let Some(last) = painter.cells.last_mut() {
                last.format = field.format.clone();
            }
        }
    }

    let size = (
        first_data_row + rows.len() as u32,
        label_cols + columns.len() as u32,
    );
    let cells = painter.cells;
    let merges = if pivot.merge_labels {
        let mut merges = merged(pivot, &rows, &pivot.rows, |level, first, last| {
            let (col, _) = places[level];
            // A label that shares its column stands above the others, not beside them.
            let is_alone = places.get(level + 1).is_none_or(|p| p.0 != col)
                && (level == 0 || places[level - 1].0 != col);
            let end = if last.is_some() { col } else { label_cols - 1 };
            let row = |at: usize| first_data_row + at as u32;
            let area = Area::new((row(first), col), (row(last.unwrap_or(first)), end));
            (is_alone && !is_outline(pivot, pivot.rows[level])).then_some(area)
        });
        if !only_values {
            merges.extend(merged(
                pivot,
                &columns,
                &pivot.columns,
                |level, first, last| {
                    let row = 1 + level as u32;
                    let end = if last.is_some() {
                        row
                    } else {
                        first_data_row - 1
                    };
                    let col = |at: usize| label_cols + at as u32;
                    Some(Area::new(
                        (row, col(first)),
                        (end, col(last.unwrap_or(first))),
                    ))
                },
            ));
        }
        merges
    } else {
        Vec::new()
    };
    let keep = |lines: Vec<Row>| lines.into_iter().map(|r| r.line).collect();
    let (row_lines, column_lines) = (keep(rows), keep(columns));
    pivot.first_header_row = u32::from(!only_values);
    pivot.first_data_row = first_data_row;
    pivot.first_data_col = label_cols;
    pivot.row_lines = row_lines;
    pivot.column_lines = column_lines;
    Ok(Layout {
        rows: size.0,
        cols: size.1.max(1),
        cells,
        pages,
        merges,
    })
}

fn is_outline(pivot: &Pivot, level: Axis) -> bool {
    match level {
        Axis::Field(field) => pivot.fields[field].outline,
        Axis::Values => pivot.outline,
    }
}

/// The cells that labels take together. `area` gives them for a level from the first to the last
/// line of an item, or for the one line of a total.
fn merged(
    pivot: &Pivot,
    lines: &[Row],
    levels: &[Axis],
    area: impl Fn(usize, usize, Option<usize>) -> Option<Area>,
) -> Vec<Area> {
    let mut found = Vec::new();
    for (first, line) in lines.iter().enumerate().map(|(at, row)| (at, &row.line)) {
        match line.kind {
            LineKind::Blank => {}
            LineKind::Grand | LineKind::Subtotal(_) => {
                found.push((line.path.len().saturating_sub(1), first, None));
            }
            LineKind::Item => {
                for level in 0..line.path.len().min(levels.len()) {
                    let is_same = |other: &Line| {
                        other.kind == LineKind::Item
                            && other.path.get(..=level) == line.path.get(..=level)
                    };
                    let repeats =
                        matches!(levels[level], Axis::Field(f) if pivot.fields[f].repeat_labels);
                    let is_first = first == 0 || !is_same(&lines[first - 1].line);
                    if repeats || !is_first || level + 1 == levels.len() {
                        continue;
                    }
                    let rest = lines[first..].iter().take_while(|l| is_same(&l.line));
                    found.push((level, first, Some(first + rest.count() - 1)));
                }
            }
        }
    }
    let found = found.into_iter();
    let areas = found.filter_map(|(level, first, last)| area(level, first, last));
    areas.filter(|a| a.cells() > 1).collect()
}

fn own_function(line: &Line) -> Option<Function> {
    match line.kind {
        LineKind::Subtotal(function) => function,
        _ => None,
    }
}

/// The names of the filters and what they show.
fn pages(painter: &Painter<'_>) -> Vec<(Placed, Placed)> {
    let pivot = painter.pivot;
    let page = |page: &super::Page| {
        let items = &pivot.fields[page.field].items;
        let own = &pivot.cache.fields[page.field];
        let chosen = page.item.or_else(|| {
            // One item that is left of several is shown by its name.
            let mut shown = items.iter().filter(|i| !i.hidden);
            let first = shown.next()?;
            (shown.next().is_none() && items.len() > 1).then_some(first.item)
        });
        let (text, format) = match chosen {
            Some(item) => {
                let place = items.iter().position(|i| i.item == item);
                match place {
                    Some(place) => painter.label(Axis::Field(page.field), place as u32),
                    None => {
                        let item = own.shown_items().get(item as usize);
                        let text = item.map(|i| item_text(i, &own.format, pivot.date1904));
                        (Value::text(text.unwrap_or_default()), None)
                    }
                }
            }
            None if items.iter().any(|i| i.hidden) => (Value::text("(Multiple Items)"), None),
            None => (Value::text("(All)"), None),
        };
        let cell = |value: Value, format: Option<Arc<str>>, role: Role| Placed {
            row: 0,
            col: 0,
            value,
            format,
            role,
        };
        (
            cell(
                Value::Text(pivot.field_name(page.field)),
                None,
                Role::RowLabel { indent: 0 },
            ),
            cell(text, format, Role::Heading),
        )
    };
    pivot.pages.iter().map(page).collect()
}
