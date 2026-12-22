//! Table geometry: column widths, row heights, borders, and splitting rows across pages.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use crate::render::text::ParagraphOptions;
use crate::render::{Op, Rect, Transform};

use super::super::content::{Block, Cell, CellAlign, Table, TableWidth};
use super::super::props::{Border, Justify};
use super::text::{self, Context};
use super::{BoxKind, Engine, LaidPara, PlacedBox, StripItem, Strips, each_para};

/// Cells measured to fit columns to their contents.
const MAX_MEASURED_CELLS: usize = 1500;

#[derive(Debug, Clone)]
pub struct LaidCell {
    strips: Strips,
    /// Top, left, bottom, right, with room for the borders.
    padding: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct LaidRow {
    pub height: f32,
    pub notes: Vec<String>,
    pub keep_next: bool,
    splits: bool,
    exact: bool,
    cells: Vec<LaidCell>,
}

#[derive(Debug, Clone)]
pub struct LaidTable {
    table: Arc<Table>,
    /// Left edge relative to the column.
    pub x: f32,
    pub width: f32,
    pub rows: Vec<LaidRow>,
    /// Positions of the lines between columns, from the table's left edge.
    edges: Vec<f32>,
    /// Borders above each row, by grid column, and below the last one.
    across: Vec<Vec<Option<Border>>>,
    /// Borders left of each grid column, by row, and right of the last one.
    down: Vec<Vec<Option<Border>>>,
}

/// How far the text of vertically merged cells got on earlier pages, by row and cell.
pub type Carried = HashMap<(usize, usize), usize>;

/// The text of a cell that goes on a page.
struct Shown {
    row: usize,
    cell: usize,
    area: Rect,
    strips: Range<usize>,
}

/// A row, or the part of it that goes on one page.
#[derive(Debug, Clone)]
pub struct RowPart {
    pub row: usize,
    pub height: f32,
    /// First strip of each cell. Empty for the beginning.
    pub starts: Vec<usize>,
    /// The strip after the last one. Empty for the end.
    pub ends: Vec<usize>,
}

impl LaidTable {
    fn tops(&self, parts: &[RowPart], y: f32) -> Vec<f32> {
        let mut tops = vec![y];
        for part in parts {
            tops.push(tops.last().copied().unwrap_or(y) + part.height);
        }
        tops
    }

    /// The cells of some rows that are together on a page, with the table's left edge at `x`.
    fn contents(&self, parts: &[RowPart], x: f32, y: f32, carried: &mut Carried) -> Vec<Shown> {
        let tops = self.tops(parts, y);
        let table = &self.table;
        let mut contents = Vec::new();
        for (p, part) in parts.iter().enumerate() {
            for (c, cell) in table.rows[part.row].cells.iter().enumerate() {
                // The cell that holds the text: this one, or the one it is merged into.
                let (row, index, cell) = if cell.rows > 0 {
                    (part.row, c, cell)
                } else if p == 0 {
                    let origin = (0..part.row).rev().find_map(|r| {
                        let (i, origin) = table.rows[r]
                            .cells
                            .iter()
                            .enumerate()
                            .find(|(_, o)| o.column == cell.column && o.rows > 0)?;
                        Some((r, i, origin))
                    });
                    let Some(origin) = origin else {
                        continue;
                    };
                    origin
                } else {
                    continue;
                };
                let end_row = row + cell.rows;
                let last = parts
                    .iter()
                    .rposition(|p| p.row < end_row)
                    .unwrap_or(p)
                    .max(p);
                let (left, right) = self.span(cell);
                let area = Rect::new(x + left, tops[p], right - left, tops[last + 1] - tops[p]);
                let own = &self.rows[row].cells[index];
                let from = part
                    .starts
                    .get(c)
                    .copied()
                    .filter(|_| row == part.row)
                    .or_else(|| carried.get(&(row, index)).copied())
                    .unwrap_or(0);
                let list = &own.strips.list;
                let room = area.h - own.padding[0] - own.padding[2];
                let to = if let Some(end) = part.ends.get(c).filter(|_| row == part.row) {
                    *end
                } else if parts[last].row + 1 < end_row {
                    let mut used = 0.0;
                    let fits = list[from..].iter().take_while(|s| {
                        used += s.gap + s.height;
                        used <= room + 0.05
                    });
                    let to = from + fits.count();
                    carried.insert((row, index), to);
                    to
                } else {
                    list.len()
                };
                contents.push(Shown {
                    row,
                    cell: index,
                    area,
                    strips: from..to,
                });
            }
        }
        contents
    }

    /// Goes past rows that end up on a page, for the merged cells that go on below them.
    pub fn pass(&self, parts: &[RowPart], carried: &mut Carried) {
        self.contents(parts, 0.0, 0.0, carried);
    }

    /// The lines and inner rows of some rows that are together on a page.
    pub fn strips(&self, parts: &[RowPart], carried: &mut Carried) -> Vec<&StripItem> {
        let contents = self.contents(parts, 0.0, 0.0, carried).into_iter();
        contents
            .flat_map(|shown| {
                let list = &self.rows[shown.row].cells[shown.cell].strips.list;
                list[shown.strips].iter().map(|s| &s.item)
            })
            .collect()
    }

    /// Whether these rows have a line of a paragraph that `wanted` accepts.
    pub fn any_para(
        &self,
        parts: &[RowPart],
        carried: &mut Carried,
        wanted: &impl Fn(&LaidPara) -> bool,
    ) -> bool {
        self.strips(parts, carried)
            .into_iter()
            .any(|item| match item {
                StripItem::Line(laid, _) => wanted(laid),
                StripItem::Row(laid, row) => {
                    let parts = laid.whole_rows(*row..*row + 1);
                    laid.any_para(&parts, &mut Carried::new(), wanted)
                }
            })
    }

    pub fn has_objects(&self) -> bool {
        let mut found = false;
        for cell in self.table.rows.iter().flat_map(|r| &r.cells) {
            each_para(&cell.blocks, &mut |p| found |= p.has_objects());
        }
        found
    }

    pub fn height(&self) -> f32 {
        self.rows.iter().map(|r| r.height).sum()
    }

    pub fn header_rows(&self) -> usize {
        let count = self.table.rows.iter().take_while(|r| r.header).count();
        if count == self.rows.len() { 0 } else { count }
    }

    pub fn whole_rows(&self, rows: Range<usize>) -> Vec<RowPart> {
        rows.map(|row| RowPart {
            row,
            height: self.rows[row].height,
            starts: Vec::new(),
            ends: Vec::new(),
        })
        .collect()
    }

    pub fn can_split(&self, row: usize) -> bool {
        self.rows[row].splits
    }

    /// The height of what is left of a row.
    pub fn rest_height(&self, row: usize, starts: &[usize]) -> f32 {
        let laid = &self.rows[row];
        if starts.is_empty() {
            return laid.height;
        }
        laid.cells
            .iter()
            .zip(starts)
            .map(|(cell, start)| {
                let content: f32 = cell.strips.list[*start..]
                    .iter()
                    .map(|s| s.gap + s.height)
                    .sum();
                content + cell.padding[0] + cell.padding[2]
            })
            .fold(0.0, f32::max)
    }

    /// The part of a row that fits in `room`. `force` takes at least one line from every cell.
    pub fn split(&self, row: usize, starts: &[usize], room: f32, force: bool) -> Option<RowPart> {
        let laid = &self.rows[row];
        let mut ends = Vec::with_capacity(laid.cells.len());
        let mut height = 0.0f32;
        let mut moved = false;
        for (index, cell) in laid.cells.iter().enumerate() {
            let start = starts.get(index).copied().unwrap_or(0);
            let mut used = cell.padding[0] + cell.padding[2];
            let mut end = start;
            for strip in &cell.strips.list[start..] {
                let need = strip.gap + strip.height;
                if used + need > room && !(force && end == start) {
                    break;
                }
                used += need;
                end += 1;
            }
            if end == start && start < cell.strips.list.len() {
                return None;
            }
            moved |= end > start;
            height = height.max(used);
            ends.push(end);
        }
        let done = ends
            .iter()
            .zip(&laid.cells)
            .all(|(end, cell)| *end == cell.strips.list.len());
        (moved && !done).then_some(RowPart {
            row,
            height,
            starts: starts.to_vec(),
            ends,
        })
    }

    /// The left and right edges of a cell.
    fn span(&self, cell: &Cell) -> (f32, f32) {
        let last = self.edges.len() - 1;
        let from = self.edges[cell.column.min(last)];
        let to = self.edges[(cell.column + cell.span).min(last)];
        if self.table.rtl {
            (self.width - to, self.width - from)
        } else {
            (from, to)
        }
    }
}

/// The border that wins where two cells meet.
fn stronger(a: Option<Border>, b: Option<Border>) -> Option<Border> {
    let weight = |b: &Border| if b.visible() { b.width } else { -1.0 };
    match (a, b) {
        (Some(a), Some(b)) => Some(if weight(&b) > weight(&a) { b } else { a }),
        (a, b) => a.or(b),
    }
}

fn width(border: Option<Border>) -> f32 {
    border.filter(Border::visible).map_or(0.0, |b| b.width)
}

impl Engine<'_> {
    pub(super) fn lay_table(
        &mut self,
        table: &Arc<Table>,
        available: f32,
        context: &Context,
    ) -> LaidTable {
        let widths = self.column_widths(table, available);
        let mut edges = vec![0.0];
        for w in &widths {
            edges.push(edges.last().copied().unwrap_or(0.0) + w);
        }
        let columns = widths.len();
        let total = edges.last().copied().unwrap_or(0.0);
        let count = table.rows.len();
        let mut across = vec![vec![None; columns]; count + 1];
        let mut down = vec![vec![None; columns + 1]; count];
        for (r, row) in table.rows.iter().enumerate() {
            for cell in row.cells.iter().filter(|c| c.rows > 0) {
                let last = (cell.column + cell.span).min(columns);
                let first = cell.column.min(columns);
                for above in &mut across[r][first..last] {
                    *above = stronger(*above, cell.borders.top);
                }
                for below in &mut across[(r + cell.rows).min(count)][first..last] {
                    *below = stronger(*below, cell.borders.bottom);
                }
                for side in down.iter_mut().skip(r).take(cell.rows) {
                    let left = cell.column.min(columns);
                    side[left] = stronger(side[left], cell.borders.left);
                    side[last] = stronger(side[last], cell.borders.right);
                }
            }
        }
        let mut laid = LaidTable {
            table: table.clone(),
            x: 0.0,
            width: total,
            rows: Vec::with_capacity(count),
            edges,
            across,
            down,
        };
        for (r, row) in table.rows.iter().enumerate() {
            let mut cells = Vec::with_capacity(row.cells.len());
            let mut height = 0.0f32;
            let mut notes = Vec::new();
            for cell in &row.cells {
                let columns = cell.column.min(columns)..(cell.column + cell.span).min(columns);
                let edge = |row: usize| {
                    laid.across[row.min(count)][columns.clone()]
                        .iter()
                        .map(|b| width(*b))
                        .fold(0.0, f32::max)
                };
                let mut padding = cell.margins;
                padding[0] += edge(r) / 2.0;
                padding[2] += edge(r + cell.rows.max(1)) / 2.0;
                let strips = if cell.rows == 0 {
                    Strips::default()
                } else {
                    let (from, to) = laid.span(cell);
                    let inner = Context {
                        background: cell.fill.or(context.background),
                        ..context.clone()
                    };
                    if cell.vertical_text {
                        self.note("Sideways text in table cells is drawn across.");
                    }
                    self.lay_blocks(
                        &cell.blocks,
                        (to - from - padding[1] - padding[3]).max(4.0),
                        &inner,
                    )
                };
                if cell.rows == 1 {
                    height = height.max(strips.height + padding[0] + padding[2]);
                }
                notes.extend(strips.notes.iter().cloned());
                cells.push(LaidCell { strips, padding });
            }
            let exact = matches!(row.height, Some((_, true)));
            match row.height {
                Some((points, true)) => height = points.max(1.0),
                Some((points, false)) => height = height.max(points),
                None => {}
            }
            laid.rows.push(LaidRow {
                height,
                notes,
                keep_next: row
                    .cells
                    .first()
                    .and_then(|c| c.blocks.first())
                    .is_some_and(
                        |b| matches!(b, Block::Para(p) if p.props.keep_next == Some(true)),
                    ),
                splits: !row.cant_split && !exact && row.cells.iter().all(|c| c.rows == 1),
                exact,
                cells,
            });
        }
        // A merged cell that needs more room makes its last row taller.
        for (r, row) in table.rows.iter().enumerate() {
            for (c, cell) in row.cells.iter().enumerate().filter(|(_, c)| c.rows > 1) {
                let own = &laid.rows[r].cells[c];
                let need = own.strips.height + own.padding[0] + own.padding[2];
                let last = (r + cell.rows).min(count) - 1;
                let have: f32 = laid.rows[r..=last].iter().map(|r| r.height).sum();
                if need > have && !laid.rows[last].exact {
                    laid.rows[last].height += need - have;
                }
            }
        }
        let first_margin = table
            .rows
            .first()
            .and_then(|r| r.cells.first())
            .map_or(0.0, |c| c.margins[1]);
        laid.x = match table.justify {
            Some(Justify::Center) => (available - total) / 2.0,
            Some(Justify::Right) => available - total,
            _ if table.rtl => available - total - table.indent,
            _ if self.docx.formats.settings.table_border_at_margin || self.nesting > 1 => {
                table.indent
            }
            _ => table.indent - first_margin,
        };
        laid
    }

    fn column_widths(&mut self, table: &Table, available: f32) -> Vec<f32> {
        let columns = table
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .map(|c| c.column + c.span)
            .max()
            .unwrap_or(0)
            .max(1);
        let mut widths = table.grid.clone();
        widths.resize(columns, 0.0);
        // Cell widths are more reliable than the grid, which some programs leave stale.
        let mut named = vec![false; columns];
        for cell in table.rows.iter().flat_map(|r| &r.cells) {
            if cell.span == 1
                && let Some(w) = cell.width
                && !named[cell.column]
            {
                widths[cell.column] = w;
                named[cell.column] = true;
            }
        }
        let target = match table.width {
            TableWidth::Auto => None,
            TableWidth::Points(w) => Some(w),
            TableWidth::Share(s) => Some(available * s.clamp(0.0, 2.0)),
        };
        let known = widths.iter().all(|w| *w > 0.0);
        let cells: usize = table.rows.iter().map(|r| r.cells.len()).sum();
        let named_any = named.iter().any(|n| *n);
        if !table.fixed && cells <= MAX_MEASURED_CELLS {
            let (least, most) = self.content_widths(table, columns);
            if !named_any && (target.is_none() || !known) {
                widths = share(&least, &most, target, available);
            } else {
                // Keep words whole: grow narrow columns and take the room from wide ones.
                let mut missing = 0.0;
                for (w, least) in widths.iter_mut().zip(&least) {
                    if *w < *least {
                        missing += least - *w;
                        *w = *least;
                    }
                }
                let spare: f32 = widths.iter().zip(&least).map(|(w, l)| w - l).sum();
                if missing > 0.0 && spare > 0.0 {
                    let part = (missing / spare).min(1.0);
                    for (w, least) in widths.iter_mut().zip(&least) {
                        *w -= (*w - least) * part;
                    }
                }
            }
        } else if !known {
            let missing = widths.iter().filter(|w| **w <= 0.0).count() as f32;
            let used: f32 = widths.iter().sum();
            let each = ((target.unwrap_or(available) - used) / missing).max(18.0);
            for w in widths.iter_mut().filter(|w| **w <= 0.0) {
                *w = each;
            }
        }
        let total: f32 = widths.iter().sum();
        let scale = match target {
            Some(target) if !table.fixed || !named_any => target / total,
            None if !table.fixed && total > available => available / total,
            _ => 1.0,
        };
        if scale.is_finite() && scale > 0.0 && (scale - 1.0).abs() > 0.005 {
            for w in &mut widths {
                *w *= scale;
            }
        }
        widths
    }

    /// The narrowest and widest each column would be for its contents.
    fn content_widths(&mut self, table: &Table, columns: usize) -> (Vec<f32>, Vec<f32>) {
        let mut least = vec![4.0f32; columns];
        let mut most = vec![4.0f32; columns];
        let context = Context::default();
        for cell in table.rows.iter().flat_map(|r| &r.cells) {
            let (mut narrow, mut wide) = (0.0f32, 0.0f32);
            for block in &cell.blocks {
                match block {
                    Block::Para(para) => {
                        let shown = text::show(para, &context, &self.numbers);
                        let indents = text::indents(para);
                        let edges = indents.left.max(0.0) + indents.right.max(0.0);
                        for (width, best) in [(1.0, &mut narrow), (f32::INFINITY, &mut wide)] {
                            let options = ParagraphOptions {
                                width,
                                ..ParagraphOptions::default()
                            };
                            let laid = self.cache.paragraph(self.book, &shown.runs, &options);
                            *best = best.max(laid.width + edges);
                        }
                    }
                    Block::Table(inner) => {
                        let grid: f32 = inner.grid.iter().sum();
                        narrow = narrow.max(grid);
                        wide = wide.max(grid);
                    }
                }
            }
            let padding = cell.margins[1] + cell.margins[3] + 0.5;
            let share = cell.span as f32;
            let last = (cell.column + cell.span).min(columns);
            for c in cell.column.min(columns)..last {
                least[c] = least[c].max((narrow + padding) / share);
                most[c] = most[c].max((wide + padding) / share);
            }
        }
        (least, most)
    }

    /// Paints whole rows. `x` is the table's left edge.
    pub(super) fn paint_rows(
        &mut self,
        laid: &LaidTable,
        parts: &[RowPart],
        x: f32,
        y: f32,
        context: &Context,
    ) {
        self.paint_row_group(laid, parts, x, y, context, &mut HashMap::new());
    }

    /// Paints rows that are together on a page. `carried` remembers how far the text of vertically
    /// merged cells got on earlier pages.
    pub(super) fn paint_row_group(
        &mut self,
        laid: &LaidTable,
        parts: &[RowPart],
        x: f32,
        y: f32,
        context: &Context,
        carried: &mut Carried,
    ) {
        let tops = laid.tops(parts, y);
        let table = laid.table.clone();
        let contents = laid.contents(parts, x, y, carried);
        for shown in &contents {
            if let Some(color) = table.rows[shown.row].cells[shown.cell].fill {
                self.ops().extend(Op::fill_rect(shown.area, color));
            }
        }
        self.paint_table_borders(laid, parts, &tops, x);
        for shown in contents {
            let (row, index, area) = (shown.row, shown.cell, shown.area);
            let cell = &table.rows[row].cells[index];
            let own = &laid.rows[row].cells[index];
            let room = area.h - own.padding[0] - own.padding[2];
            let whole = shown.strips == (0..own.strips.list.len());
            let free = if whole { room - own.strips.height } else { 0.0 };
            let down = match cell.align {
                CellAlign::Top => 0.0,
                CellAlign::Center => (free / 2.0).max(0.0),
                CellAlign::Bottom => free.max(0.0),
            };
            let at = (area.x + own.padding[1], area.y + own.padding[0] + down);
            let inner = Context {
                background: cell.fill.or(context.background),
                ..context.clone()
            };
            let strips = &own.strips.list[shown.strips];
            if laid.rows[row].exact && own.strips.height > room {
                self.grouped(Transform::identity(), area.to_path(), |engine| {
                    engine.paint_strips(strips, at.0, at.1, &inner);
                });
            } else {
                self.paint_strips(strips, at.0, at.1, &inner);
            }
            if self.options.places {
                let block = table.id.clone();
                self.canvas.boxes.push(PlacedBox {
                    block,
                    kind: BoxKind::Cell(row, index),
                    rect: area,
                });
            }
        }
    }

    fn paint_table_borders(&mut self, laid: &LaidTable, parts: &[RowPart], tops: &[f32], x: f32) {
        let place = |edge: f32| {
            x + if laid.table.rtl {
                laid.width - edge
            } else {
                edge
            }
        };
        let columns = laid.edges.len() - 1;
        for (p, part) in parts.iter().enumerate() {
            let mut lines = vec![(part.row, tops[p])];
            if p + 1 == parts.len() {
                lines.push((part.row + 1, tops[p + 1]));
            }
            for (row, y) in lines {
                let borders = &laid.across[row];
                let mut c = 0;
                while c < columns {
                    let from = c;
                    c += 1;
                    while c < columns && borders[c] == borders[from] {
                        c += 1;
                    }
                    let half = width(borders[from]) / 2.0;
                    let (a, b) = (place(laid.edges[from]), place(laid.edges[c]));
                    let (a, b) = (a.min(b), a.max(b));
                    self.paint_border(borders[from], (a - half, y), (b + half, y));
                }
            }
            for (c, border) in laid.down[part.row].iter().enumerate() {
                let at = place(laid.edges[c]);
                self.paint_border(*border, (at, tops[p]), (at, tops[p + 1]));
            }
        }
    }
}

/// Column widths for a table that fits its contents, between the narrowest and widest they need.
fn share(least: &[f32], most: &[f32], target: Option<f32>, available: f32) -> Vec<f32> {
    let (low, high): (f32, f32) = (least.iter().sum(), most.iter().sum());
    let room = target.unwrap_or(high.min(available));
    if high <= room {
        // Extra room goes to the columns in proportion to their contents.
        let extra = (room - high) / high.max(1.0);
        return most.iter().map(|m| m * (1.0 + extra)).collect();
    }
    if low >= room {
        return least.iter().map(|l| l * room / low.max(1.0)).collect();
    }
    let part = (room - low) / (high - low);
    least
        .iter()
        .zip(most)
        .map(|(l, m)| l + (m - l) * part)
        .collect()
}
