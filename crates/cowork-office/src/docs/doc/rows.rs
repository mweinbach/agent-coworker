//! Rows of tables: what the mark at the end of each row says about its cells.

use super::super::wml::{Border, Cell, Edges, FloatingTable, Paint, Row, Shade};
use super::bytes::{i16_at, part, u8_at, u16_at};
use super::looks::{anchors, long_border, long_shade, place, short_border, short_shade};
use super::sprm::{self, Sprm};

/// Word's own limit is 63.
const MAX_CELLS: usize = 64;
/// Space beside the text of a cell when the file says nothing.
const USUAL_GAP: i32 = 108;

#[derive(Default)]
struct Reader {
    row: Row,
    /// Where each cell starts, and the last one ends.
    edges: Vec<i32>,
    gap: i32,
    anchors: Option<(&'static str, &'static str)>,
    x: Option<Result<i32, &'static str>>,
    y: Option<Result<i32, &'static str>>,
    distance: [i32; 4],
}

/// Reads the changes in the order they apply.
pub fn read<'a>(changes: impl Iterator<Item = &'a [u8]>) -> Row {
    let mut reader = Reader {
        gap: USUAL_GAP,
        ..Reader::default()
    };
    for changes in changes {
        for change in sprm::read(changes) {
            reader.apply(change);
        }
    }
    reader.finish()
}

fn is_shaded(shade: &Shade) -> bool {
    shade.pattern != "clear" || shade.back != Paint::Auto
}

/// Six borders in a row: top, left, bottom, right, and the two inside.
fn six(value: &[u8], size: usize, read: fn(&[u8]) -> Option<Border>) -> Edges {
    let border = |index: usize| read(part(value, index * size, size));
    Edges {
        top: border(0),
        left: border(1),
        bottom: border(2),
        right: border(3),
        inside_h: border(4),
        inside_v: border(5),
    }
}

impl Reader {
    /// The cells from the first number in the value up to the second.
    fn cells(&mut self, value: &[u8]) -> &mut [Cell] {
        let from = usize::from(u8_at(value, 0).unwrap_or(0));
        let to = usize::from(u8_at(value, 1).unwrap_or(0)).min(self.row.cells.len());
        self.row.cells.get_mut(from..to).unwrap_or_default()
    }

    fn shades(&mut self, from: usize, shades: impl Iterator<Item = Option<Shade>>) {
        for (cell, shade) in self.row.cells.iter_mut().skip(from).zip(shades) {
            cell.shade = shade.filter(is_shaded);
        }
    }

    fn define(&mut self, value: &[u8]) {
        let count = usize::from(u8_at(value, 0).unwrap_or(0)).min(MAX_CELLS);
        self.edges = (0..=count)
            .filter_map(|i| i16_at(value, 1 + i * 2).map(i32::from))
            .collect();
        let count = count.min(self.edges.len().saturating_sub(1));
        self.row.cells = (0..count)
            .map(|index| {
                let entry = part(value, 1 + (self.edges.len() + index * 10) * 2, 20);
                let flags = u16_at(entry, 0).unwrap_or(0);
                let border = |side: usize| short_border(part(entry, 4 + side * 4, 4));
                Cell {
                    merged_left: flags & 3 == 1,
                    flow: flow(flags >> 2 & 7),
                    merged_down: match flags >> 5 & 3 {
                        1 => Some(false),
                        2 | 3 => Some(true),
                        _ => None,
                    },
                    align: align(flags >> 7 & 3),
                    no_wrap: flags & 0x2000 != 0,
                    borders: Edges {
                        top: border(0),
                        left: border(1),
                        bottom: border(2),
                        right: border(3),
                        ..Edges::default()
                    },
                    ..Cell::default()
                }
            })
            .collect();
    }

    /// Sets the borders of cells. Bits say which sides.
    fn set_borders(&mut self, value: &[u8], border: Option<Border>) {
        let sides = u8_at(value, 2).unwrap_or(0);
        for cell in self.cells(value) {
            let edges = &mut cell.borders;
            for (bit, side) in [
                (1, &mut edges.top),
                (2, &mut edges.left),
                (4, &mut edges.bottom),
                (8, &mut edges.right),
            ] {
                if sides & bit != 0 {
                    *side = border;
                }
            }
        }
    }

    /// Gives the borders of one side their colors, a cell at a time.
    fn color_borders(&mut self, value: &[u8], side: fn(&mut Edges) -> &mut Option<Border>) {
        for (cell, color) in self.row.cells.iter_mut().zip(value.as_chunks::<4>().0) {
            if let Some(border) = side(&mut cell.borders) {
                border.color = super::looks::paint(color);
            }
        }
    }

    fn margins(value: &[u8], margins: &mut [Option<i32>; 4]) {
        let sides = u8_at(value, 2).unwrap_or(0);
        let width = match u8_at(value, 3) {
            Some(3) => u16_at(value, 4).map(i32::from),
            _ => None,
        };
        for (index, margin) in margins.iter_mut().enumerate() {
            if sides & (1 << index) != 0 {
                *margin = width;
            }
        }
    }

    fn apply(&mut self, change: Sprm<'_>) {
        let value = change.value;
        let table = &mut self.row.table;
        match change.code {
            0x5400 | 0x548a => {
                table.align = match change.word() {
                    1 => Some("center"),
                    2 => Some("right"),
                    _ => None,
                };
            }
            0x9601 => {
                if let Some(first) = self.edges.first() {
                    let by = change.number() - (first + self.gap);
                    self.edges.iter_mut().for_each(|e| *e += by);
                }
            }
            0x9602 => {
                let gap = change.number().max(0);
                if let Some(first) = self.edges.first_mut() {
                    *first += self.gap - gap;
                }
                self.gap = gap;
            }
            0x3403 | 0x3466 => self.row.cant_split = change.on(),
            0x3404 => self.row.header = change.on(),
            0xd605 => table.borders = six(value, 4, short_border),
            0xd613 => table.borders = six(value, 8, long_border),
            0x9407 => {
                let height = change.number();
                self.row.height = (height != 0).then_some((height.abs(), height < 0));
            }
            0xd608 => self.define(value),
            0xd609 => {
                let shades = value.as_chunks::<2>().0;
                self.shades(
                    0,
                    shades
                        .iter()
                        .map(|s| Some(short_shade(u16::from_le_bytes(*s)))),
                );
            }
            0xd612 | 0xd616 | 0xd60c => {
                let from = match change.code {
                    0xd612 => 0,
                    0xd616 => 22,
                    _ => 44,
                };
                self.shades(
                    from,
                    value.as_chunks::<10>().0.iter().map(|s| long_shade(s)),
                );
            }
            0x560b | 0x5664 => table.rtl = change.word() != 0,
            0x360d => self.anchors = Some(anchors(change.byte())),
            0x940e => self.x = place(change.number(), false),
            0x940f => self.y = place(change.number(), true),
            0x9411 => self.distance[0] = change.number(),
            0x9410 => self.distance[1] = change.number(),
            0x941f => self.distance[2] = change.number(),
            0x941e => self.distance[3] = change.number(),
            0xf614 => {
                // A share of the page; other widths follow from the cells.
                table.percent = (change.byte() == 2)
                    .then(|| i16_at(value, 1).map(i32::from))
                    .flatten()
                    .filter(|p| *p > 0);
            }
            0x3615 => table.autofit = change.on(),
            0xd61a => self.color_borders(value, |e| &mut e.top),
            0xd61b => self.color_borders(value, |e| &mut e.left),
            0xd61c => self.color_borders(value, |e| &mut e.bottom),
            0xd61d => self.color_borders(value, |e| &mut e.right),
            0xd620 => self.set_borders(value, short_border(part(value, 3, 4))),
            0xd62f => self.set_borders(value, long_border(part(value, 3, 8))),
            0x7621 => self.insert(value),
            0x5622 => self.delete(value),
            0x7623 => {
                let width = i16_at(value, 2).unwrap_or(0).max(0);
                let from = usize::from(change.byte());
                let to = usize::from(u8_at(value, 1).unwrap_or(0));
                self.set_width(from, to, width.into());
            }
            0x5624 | 0x5625 => {
                let merge = change.code == 0x5624;
                for (index, cell) in self.cells(value).iter_mut().enumerate() {
                    cell.merged_left = merge && index > 0;
                }
            }
            0x7629 => {
                let flow = flow(u16_at(value, 2).unwrap_or(0) & 7);
                self.cells(value).iter_mut().for_each(|c| c.flow = flow);
            }
            0xd62b => {
                let merged = match u8_at(value, 1) {
                    Some(1) => Some(false),
                    Some(2 | 3) => Some(true),
                    _ => None,
                };
                if let Some(cell) = self.row.cells.get_mut(usize::from(change.byte())) {
                    cell.merged_down = merged;
                }
            }
            0xd62c => {
                let align = align(u8_at(value, 2).unwrap_or(0).into());
                self.cells(value).iter_mut().for_each(|c| c.align = align);
            }
            0xd62d | 0xd62e => {
                let shade = long_shade(part(value, 2, 10)).filter(is_shaded);
                let step = if change.code == 0xd62d { 1 } else { 2 };
                let cells = self.cells(value).iter_mut();
                cells.step_by(step).for_each(|c| c.shade = shade);
            }
            0xd639 => {
                let on = u8_at(value, 2) == Some(1);
                self.cells(value).iter_mut().for_each(|c| c.no_wrap = on);
            }
            0xd632 => {
                for cell in self.cells(value) {
                    Self::margins(value, &mut cell.margins);
                }
            }
            0xd634 => Self::margins(value, &mut table.margins),
            0xd633 => {
                let mut all = [None; 4];
                Self::margins(value, &mut all);
                // Said for each side, while the newer format wants it for both together.
                table.spacing = all[0].filter(|s| *s > 0);
            }
            _ => {}
        }
    }

    fn insert(&mut self, value: &[u8]) {
        let at = usize::from(u8_at(value, 0).unwrap_or(0));
        let count = usize::from(u8_at(value, 1).unwrap_or(0));
        let width = i32::from(i16_at(value, 2).unwrap_or(0).max(0));
        if self.edges.is_empty() {
            self.edges.push(-self.gap);
        }
        let at = at.min(self.row.cells.len());
        for _ in 0..count.min(MAX_CELLS - self.row.cells.len().min(MAX_CELLS)) {
            let start = self.edges[at];
            self.edges[at..].iter_mut().for_each(|e| *e += width);
            self.edges.insert(at, start);
            self.row.cells.insert(at, Cell::default());
        }
    }

    fn delete(&mut self, value: &[u8]) {
        let from = usize::from(u8_at(value, 0).unwrap_or(0));
        let to = usize::from(u8_at(value, 1).unwrap_or(0)).min(self.row.cells.len());
        if from < to {
            let width = self.edges[to] - self.edges[from];
            self.edges.drain(from..to);
            self.edges[from..].iter_mut().for_each(|e| *e -= width);
            self.row.cells.drain(from..to);
        }
    }

    fn set_width(&mut self, from: usize, to: usize, width: i32) {
        for index in from..to.min(self.row.cells.len()) {
            let by = width - (self.edges[index + 1] - self.edges[index]);
            self.edges[index + 1..].iter_mut().for_each(|e| *e += by);
        }
    }

    fn finish(mut self) -> Row {
        self.row.left = self.edges.first().copied().unwrap_or(-self.gap);
        for (cell, pair) in self.row.cells.iter_mut().zip(self.edges.windows(2)) {
            cell.width = pair[1] - pair[0];
        }
        let table = &mut self.row.table;
        for side in [1, 3] {
            table.margins[side].get_or_insert(self.gap);
        }
        // Only a table with a place of its own has text around it.
        if self.anchors.is_some() && (self.x.is_some() || self.y.is_some()) {
            let (horizontal, vertical) = self.anchors.unwrap_or(("text", "margin"));
            table.float = Some(FloatingTable {
                horizontal,
                vertical,
                x: self.x,
                y: self.y,
                distance: self.distance,
            });
        }
        self.row
    }
}

fn flow(code: u16) -> Option<&'static str> {
    match code {
        1 => Some("tbRl"),
        3 => Some("btLr"),
        4 => Some("lrTbV"),
        5 => Some("tbRlV"),
        _ => None,
    }
}

fn align(code: u16) -> Option<&'static str> {
    match code {
        1 => Some("center"),
        2 => Some("bottom"),
        _ => None,
    }
}
