//! Formatted cells from web pages and other programs.

use std::collections::{HashMap, HashSet};

use cowork_office::html::{self, Align, Block, Inline, Line, LineKind, Lines, Look, VerticalAlign};
use cowork_office::sheets::model::Area;
use serde_json::{Map, Value, json};

use super::SheetView;
use super::select::Cell;

/// Places in the largest table that is read. Longer ones are pasted as plain text.
const MAX_PLACES: usize = 200_000;
/// Operations that give pasted cells their look. Beyond that only the values are pasted.
const MAX_LOOKS: usize = 5_000;

/// A block of cells. Places are counted from its upper left corner.
#[derive(Default)]
pub(super) struct Cells {
    pub rows: Vec<Vec<String>>,
    /// Looks by area, as fields of the `format` operation.
    looks: Vec<(Area, Map<String, Value>)>,
    links: Vec<(Cell, String)>,
    merges: Vec<Area>,
    /// Lines around cells, as fields of the `format` operation.
    borders: Vec<(Area, Map<String, Value>)>,
}

fn hex([r, g, b]: [u8; 3]) -> Value {
    json!(format!("#{r:02X}{g:02X}{b:02X}"))
}

/// A line as the `format` operation takes it.
fn border(line: Line) -> String {
    let name = match line.kind {
        LineKind::Double => "double",
        LineKind::Dotted => "dotted",
        LineKind::Dashed if line.width > 1.0 => "mediumDashed",
        LineKind::Dashed => "dashed",
        // Word gives its thinnest lines a width of one point.
        LineKind::Solid if line.width <= 1.0 => "thin",
        LineKind::Solid if line.width < 2.0 => "medium",
        LineKind::Solid => "thick",
    };
    let [r, g, b] = line.color;
    format!("{name} #{r:02X}{g:02X}{b:02X}")
}

fn borders(side: &str, line: &str) -> Map<String, Value> {
    Map::from_iter([("borders".to_owned(), json!({ side: line }))])
}

/// The lines around the cells of a table. Cells with the same line on all sides are one area, and
/// others give the pieces of the lines.
fn borders_of(cells: &[(Area, Lines)]) -> Vec<(Area, Map<String, Value>)> {
    let mut grids = Vec::new();
    let mut across = Vec::new();
    let mut down = Vec::new();
    for (area, lines) in cells {
        let [top, right, bottom, left] = lines.map(|l| l.map(border));
        if let Some(line) = &top
            && [&right, &bottom, &left].iter().all(|l| **l == top)
        {
            grids.push((*area, borders("all", line)));
            continue;
        }
        for (side, line, row) in [("top", top, area.top), ("bottom", bottom, area.bottom)] {
            if let Some(line) = line {
                let edge = Area {
                    top: row,
                    bottom: row,
                    ..*area
                };
                across.push((edge, side, line));
            }
        }
        for (side, line, col) in [("left", left, area.left), ("right", right, area.right)] {
            if let Some(line) = line {
                let edge = Area {
                    left: col,
                    right: col,
                    ..*area
                };
                down.push((edge, side, line));
            }
        }
    }
    let mut out = joined(grids);
    across.sort_by_key(|(a, side, _)| (*side, a.top, a.left));
    down.sort_by_key(|(a, side, _)| (*side, a.left, a.top));
    let mut pieces: Vec<(Area, &str, String)> = Vec::new();
    for (area, side, line) in across.into_iter().chain(down) {
        if let Some((last, same_side, same)) = pieces.last_mut()
            && (*same_side, same.as_str()) == (side, line.as_str())
        {
            let is_next = match side {
                "top" | "bottom" => (last.top, last.right + 1) == (area.top, area.left),
                _ => (last.left, last.bottom + 1) == (area.left, area.top),
            };
            if is_next {
                *last = last.union(area);
                continue;
            }
        }
        pieces.push((area, side, line));
    }
    let pieces = pieces.into_iter();
    out.extend(pieces.map(|(area, side, line)| (area, borders(side, &line))));
    out
}

fn is_light([r, g, b]: [u8; 3]) -> bool {
    u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 > 200_000
}

/// What all the text of a cell has in common. The font and its size stay those of the sheet.
fn look_of(cell: &html::Cell, text: &str) -> (Map<String, Value>, Option<String>) {
    let mut spans = cell.blocks.iter().flat_map(|block| match block {
        Block::Paragraph(p) => p.inlines.as_slice(),
        _ => &[],
    });
    let mut spans = std::iter::from_fn(|| {
        spans.by_ref().find_map(|inline| match inline {
            Inline::Text(span) if !span.text.trim().is_empty() => Some(span),
            _ => None,
        })
    });
    let first = spans.next();
    let rest: Vec<_> = spans.collect();
    let shares = |same: &dyn Fn(&Look, &Look) -> bool| {
        first.is_some_and(|a| rest.iter().all(|b| same(&a.look, &b.look)))
    };
    let mut look = Map::new();
    if let Some(span) = first {
        let of = &span.look;
        for (name, on) in [
            ("bold", of.bold && shares(&|_, b| b.bold)),
            ("italic", of.italic && shares(&|_, b| b.italic)),
            ("underline", of.underline && shares(&|_, b| b.underline)),
            ("strike", of.strike && shares(&|_, b| b.strike)),
        ] {
            if on {
                look.insert(name.into(), true.into());
            }
        }
        // Light text on a dark page would be lost on the white of a sheet.
        let color = of.color.filter(|_| shares(&|a, b| a.color == b.color));
        if let Some(color) = color.filter(|c| cell.fill.is_some() || !is_light(*c)) {
            look.insert("color".into(), hex(color));
        }
    }
    // A white fill would only hide the lines between cells.
    if let Some(fill) = cell.fill.filter(|f| *f != [255; 3]) {
        look.insert("fill".into(), hex(fill));
    }
    let of_text = cell.blocks.iter().find_map(|block| match block {
        Block::Paragraph(p) => p.align,
        _ => None,
    });
    if let Some(align) = cell.align.or(of_text) {
        let name = match align {
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
            Align::Justify => "justify",
        };
        look.insert("align".into(), name.into());
    }
    if let Some(align) = cell.vertical_align {
        let name = match align {
            VerticalAlign::Top => "top",
            VerticalAlign::Middle => "center",
            VerticalAlign::Bottom => "bottom",
        };
        look.insert("valign".into(), name.into());
    }
    if text.contains('\n') {
        look.insert("wrap".into(), true.into());
    }
    let link = first
        .and_then(|s| s.link.as_deref())
        // A place on a web page means nothing here.
        .filter(|link| {
            !link.starts_with('#') && rest.iter().all(|s| s.link.as_deref() == Some(link))
        });
    (look, link.map(str::to_owned))
}

/// Reads the tables of formatted text, with the text around them. `None` when there is no table,
/// or not all of it can be read.
pub(super) fn read(source: &str) -> Option<Cells> {
    let rich = html::read(source);
    let has_table = rich.blocks.iter().any(|b| matches!(b, Block::Table(_)));
    if !has_table || rich.is_cut {
        return None;
    }
    let mut out = Cells::default();
    for block in &rich.blocks {
        match block {
            Block::Paragraph(p) => {
                let text = p.text().trim().to_owned();
                if !text.is_empty() {
                    let cell = html::Cell {
                        blocks: vec![block.clone()],
                        ..html::Cell::default()
                    };
                    let at = out.rows.len() as u32;
                    out.put(&cell, text, Area::cell(at, 0));
                }
            }
            Block::Table(table) => out.put_table(table)?,
            Block::Rule => {}
        }
    }
    let cols = out.rows.iter().map(Vec::len).max().filter(|n| *n > 0)?;
    if cols * out.rows.len() > MAX_PLACES {
        return None;
    }
    for row in &mut out.rows {
        row.resize(cols, String::new());
    }
    out.looks = joined(std::mem::take(&mut out.looks));
    Some(out)
}

/// Looks of neighbors that are the same, as one: first along rows, then down.
fn joined(looks: Vec<(Area, Map<String, Value>)>) -> Vec<(Area, Map<String, Value>)> {
    let mut rows: Vec<(Area, Map<String, Value>)> = Vec::new();
    for (area, look) in looks {
        match rows.last_mut() {
            Some((last, same))
                if (last.top, last.bottom, last.right + 1)
                    == (area.top, area.bottom, area.left)
                    && *same == look =>
            {
                last.right = area.right;
            }
            _ => rows.push((area, look)),
        }
    }
    let mut out: Vec<(Area, Map<String, Value>)> = Vec::new();
    // Where the area that ends above each column is, by its first column.
    let mut above: HashMap<u32, usize> = HashMap::new();
    for (area, look) in rows {
        let last = above.get(&area.left).copied();
        if let Some(at) = last
            && let Some((up, same)) = out.get_mut(at)
            && (up.bottom + 1, up.left, up.right) == (area.top, area.left, area.right)
            && *same == look
        {
            up.bottom = area.bottom;
            continue;
        }
        above.insert(area.left, out.len());
        out.push((area, look));
    }
    out
}

impl Cells {
    fn put(&mut self, cell: &html::Cell, text: String, area: Area) {
        let (row, col) = (area.top as usize, area.left as usize);
        if self.rows.len() <= row {
            self.rows.resize(row + 1, Vec::new());
        }
        let cells = &mut self.rows[row];
        if cells.len() <= col {
            cells.resize(col + 1, String::new());
        }
        let (look, link) = look_of(cell, &text);
        if !look.is_empty() {
            self.looks.push((area, look));
        }
        if let Some(link) = link {
            self.links.push(((area.top, area.left), link));
        }
        cells[col] = text;
        if area.cells() > 1 {
            self.merges.push(area);
        }
    }

    fn put_table(&mut self, table: &html::Table) -> Option<()> {
        let top = self.rows.len() as u32;
        let count = table.rows.len() as u32;
        let mut taken: HashSet<Cell> = HashSet::new();
        let mut lined = Vec::new();
        let mut width = 0;
        for (r, row) in (top..).zip(&table.rows) {
            let mut col = 0;
            for cell in row {
                while taken.contains(&(r, col)) {
                    col += 1;
                }
                let area = Area {
                    top: r,
                    left: col,
                    bottom: (r + cell.rows.max(1) as u32 - 1).min(top + count - 1),
                    right: col + cell.columns.max(1) as u32 - 1,
                };
                if taken.len() + area.cells() as usize > MAX_PLACES {
                    return None;
                }
                for r in area.top..=area.bottom {
                    taken.extend((area.left..=area.right).map(|c| (r, c)));
                }
                self.put(cell, cell.text().trim().replace('\t', " "), area);
                if cell.lines.iter().any(Option::is_some) {
                    lined.push((area, cell.lines));
                }
                width = width.max(area.right + 1);
                col = area.right + 1;
            }
        }
        self.rows.resize((top + count) as usize, Vec::new());
        // The last cells of the widest row can be merged ones.
        if width > 0
            && let Some(row) = self.rows.get_mut(top as usize)
            && row.len() < width as usize
        {
            row.resize(width as usize, String::new());
        }
        if !lined.is_empty() {
            self.borders.extend(borders_of(&lined));
        } else if table.has_borders && width > 0 && count > 0 {
            let whole = Area {
                top,
                left: 0,
                bottom: top + count - 1,
                right: width - 1,
            };
            self.borders.push((whole, borders("all", "thin #BFBFBF")));
        }
        Some(())
    }

    /// The operations that make cells look as they were copied, after their values are in `to`.
    /// The block can be there several times.
    pub(super) fn looks(&self, v: &SheetView, to: Area) -> Vec<Value> {
        let (rows, cols) = (self.rows.len() as u32, self.rows[0].len() as u32);
        let times = (to.rows() / rows).max(1) * (to.cols() / cols).max(1);
        let each = self.looks.len() + self.links.len() + self.merges.len() + self.borders.len();
        if v.is_text_file() || each * times as usize > MAX_LOOKS {
            return Vec::new();
        }
        let may_merge = v.covered(to).is_empty();
        let mut ops = Vec::new();
        for top in (to.top..=to.bottom).step_by(rows as usize) {
            for left in (to.left..=to.right).step_by(cols as usize) {
                let place = |area: &Area| {
                    let moved = Area {
                        top: area.top + top,
                        left: area.left + left,
                        bottom: area.bottom + top,
                        right: area.right + left,
                    };
                    moved.intersect(to).map(|area| v.named(area))
                };
                if may_merge {
                    ops.extend(
                        self.merges
                            .iter()
                            .filter_map(|area| Some(json!({"op": "merge", "range": place(area)?}))),
                    );
                }
                ops.extend(self.links.iter().filter_map(|((row, col), link)| {
                    let range = place(&Area::cell(*row, *col))?;
                    Some(json!({"op": "link", "range": range, "address": link}))
                }));
                let looks = self.looks.iter().chain(&self.borders);
                ops.extend(looks.filter_map(|(area, look)| {
                    let mut op = json!({"op": "format", "range": place(area)?});
                    op.as_object_mut()?.extend(look.clone());
                    Some(op)
                }));
            }
        }
        ops
    }
}
