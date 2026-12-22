//! Tables, put together from rows that each have their own cell positions.

use std::fmt::Write as _;

use super::props::{Edges, Shade, length};
use super::story::Change;

/// Cell edges closer than this are the same column. Rows of one table differ by a rounding error.
const SAME_COLUMN: i32 = 8;
const MIN_CELL: i32 = 15;
const MAX_COLUMNS: usize = 500;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cell {
    pub width: i32,
    /// Merged into the cell to its left.
    pub merged_left: bool,
    /// `Some(true)` starts a cell that covers rows below, `Some(false)` is covered.
    pub merged_down: Option<bool>,
    pub borders: Edges,
    pub shade: Option<Shade>,
    /// `center` or `bottom`.
    pub align: Option<&'static str>,
    pub flow: Option<&'static str>,
    /// Space around the text: top, left, bottom, right.
    pub margins: [Option<i32>; 4],
    pub no_wrap: bool,
}

/// A table that text runs around.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FloatingTable {
    pub horizontal: &'static str,
    pub vertical: &'static str,
    /// An offset, or an alignment such as `center`.
    pub x: Option<Result<i32, &'static str>>,
    pub y: Option<Result<i32, &'static str>>,
    /// Space to the text: top, left, bottom, right.
    pub distance: [i32; 4],
}

/// What a row says about its whole table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableLook {
    pub align: Option<&'static str>,
    pub borders: Edges,
    pub margins: [Option<i32>; 4],
    pub float: Option<FloatingTable>,
    pub rtl: bool,
    /// Lets the columns grow with what is in them.
    pub autofit: bool,
    /// The share of the page width, in fiftieths of a percent.
    pub percent: Option<i32>,
    /// Space between cells.
    pub spacing: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    /// Where the first cell starts, from the margin.
    pub left: i32,
    pub cells: Vec<Cell>,
    /// Twips, and whether the row can't grow.
    pub height: Option<(i32, bool)>,
    pub header: bool,
    pub cant_split: bool,
    pub table: TableLook,
    pub change: Change,
}

/// One row and what is in each of its cells.
pub(super) type FilledRow = (Row, Vec<String>);

fn margins(tag: &str, sides: &[Option<i32>; 4], out: &mut String) {
    if sides.iter().all(Option::is_none) {
        return;
    }
    let _ = write!(out, "<w:{tag}>");
    for (name, side) in ["top", "left", "bottom", "right"].iter().zip(sides) {
        if let Some(side) = side {
            let _ = write!(
                out,
                r#"<w:{name} w:w="{}" w:type="dxa"/>"#,
                length((*side).max(0))
            );
        }
    }
    let _ = write!(out, "</w:{tag}>");
}

fn float(place: &FloatingTable, out: &mut String) {
    out.push_str("<w:tblpPr");
    for (name, side) in [
        "topFromText",
        "leftFromText",
        "bottomFromText",
        "rightFromText",
    ]
    .iter()
    .zip(place.distance)
    {
        let _ = write!(out, r#" w:{name}="{}""#, length(side.max(0)));
    }
    let _ = write!(
        out,
        r#" w:vertAnchor="{}" w:horzAnchor="{}""#,
        place.vertical, place.horizontal
    );
    for (name, at) in [("X", place.x), ("Y", place.y)] {
        match at {
            Some(Ok(at)) => {
                let _ = write!(out, r#" w:tblp{name}="{}""#, length(at));
            }
            Some(Err(align)) => {
                let _ = write!(out, r#" w:tblp{name}Spec="{align}""#);
            }
            None => {}
        }
    }
    out.push_str("/>");
}

/// The columns that the edges of all rows make, as positions.
fn columns(rows: &[FilledRow]) -> Option<Vec<i32>> {
    let mut edges: Vec<i32> = Vec::new();
    for (row, _) in rows {
        let mut at = row.left;
        edges.push(at);
        for cell in &row.cells {
            at += cell.width;
            edges.push(at);
        }
        if edges.len() > MAX_COLUMNS * 20 {
            edges.sort_unstable();
            edges.dedup_by(|next, kept| *next - *kept <= SAME_COLUMN);
            if edges.len() > MAX_COLUMNS {
                return None;
            }
        }
    }
    edges.sort_unstable();
    edges.dedup_by(|next, kept| *next - *kept <= SAME_COLUMN);
    (edges.len() <= MAX_COLUMNS).then_some(edges)
}

/// Drops the cells that another one to their left covers, and gives every cell some width.
fn settle(row: &mut Row, contents: &mut Vec<String>) {
    row.cells.resize_with(contents.len(), Cell::default);
    let mut cells: Vec<Cell> = Vec::with_capacity(row.cells.len());
    let mut kept = Vec::with_capacity(contents.len());
    for (mut cell, content) in row.cells.drain(..).zip(contents.drain(..)) {
        cell.width = length(cell.width).max(MIN_CELL);
        match cells.last_mut() {
            Some(before) if cell.merged_left => {
                before.width += cell.width;
                before.borders.right = cell.borders.right;
            }
            _ => {
                cells.push(cell);
                kept.push(content);
            }
        }
    }
    row.left = length(row.left);
    row.cells = cells;
    *contents = kept;
}

pub(super) fn write(mut rows: Vec<FilledRow>, next_id: &mut u32, out: &mut String) {
    rows.retain(|(_, contents)| !contents.is_empty());
    if rows.is_empty() {
        return;
    }
    for (row, contents) in &mut rows {
        settle(row, contents);
    }
    let edges = columns(&rows);
    let first = &rows[0].0;
    let look = first.table.clone();
    let left = rows.iter().map(|(r, _)| r.left).min().unwrap_or(0);
    out.push_str("<w:tbl><w:tblPr>");
    if let Some(place) = &look.float {
        float(place, out);
    }
    if look.rtl {
        out.push_str("<w:bidiVisual/>");
    }
    match look.percent {
        Some(share) => {
            let _ = write!(
                out,
                r#"<w:tblW w:w="{}" w:type="pct"/>"#,
                share.clamp(50, 5000)
            );
        }
        None => out.push_str(r#"<w:tblW w:w="0" w:type="auto"/>"#),
    }
    if let Some(align) = look.align {
        let _ = write!(out, r#"<w:jc w:val="{align}"/>"#);
    }
    if let Some(space) = look.spacing {
        let _ = write!(
            out,
            r#"<w:tblCellSpacing w:w="{}" w:type="dxa"/>"#,
            length(space.max(0))
        );
    }
    let _ = write!(out, r#"<w:tblInd w:w="{left}" w:type="dxa"/>"#);
    look.borders
        .write("tblBorders", ["insideH", "insideV"], out);
    if !look.autofit {
        out.push_str(r#"<w:tblLayout w:type="fixed"/>"#);
    }
    margins("tblCellMar", &look.margins, out);
    out.push_str("</w:tblPr><w:tblGrid>");
    match &edges {
        Some(edges) => {
            for pair in edges.windows(2) {
                let _ = write!(out, r#"<w:gridCol w:w="{}"/>"#, pair[1] - pair[0]);
            }
        }
        // Rows with nothing in common; each cell is a column of its own.
        None => {
            let widest = rows.iter().max_by_key(|(r, _)| r.cells.len());
            for cell in widest.iter().flat_map(|(r, _)| &r.cells) {
                let _ = write!(out, r#"<w:gridCol w:w="{}"/>"#, cell.width);
            }
        }
    }
    out.push_str("</w:tblGrid>");
    let column = |at: i32| {
        let edges = edges.as_ref()?;
        // The last edge at or before this one stands for it.
        Some(edges.partition_point(|e| *e <= at).saturating_sub(1))
    };
    let count = edges.as_ref().map_or(0, |e| e.len().saturating_sub(1));
    for (row, contents) in &rows {
        write_row(row, contents, &look, (&column, count), next_id, out);
    }
    out.push_str("</w:tbl>");
}

fn write_row(
    row: &Row,
    contents: &[String],
    look: &TableLook,
    (column, count): (&dyn Fn(i32) -> Option<usize>, usize),
    next_id: &mut u32,
    out: &mut String,
) {
    out.push_str("<w:tr>");
    if row.table.borders != look.borders {
        out.push_str("<w:tblPrEx>");
        row.table
            .borders
            .write("tblBorders", ["insideH", "insideV"], out);
        out.push_str("</w:tblPrEx>");
    }
    let mut start = column(row.left).unwrap_or(0);
    let mut props = String::new();
    if start > 0 {
        let _ = write!(props, r#"<w:gridBefore w:val="{start}"/>"#);
    }
    let width: i32 = row.cells.iter().map(|c| c.width).sum();
    let end = column(row.left + width).unwrap_or(count);
    if end < count {
        let _ = write!(props, r#"<w:gridAfter w:val="{}"/>"#, count - end);
    }
    if row.cant_split {
        props.push_str("<w:cantSplit/>");
    }
    if let Some((height, exact)) = row.height
        && height > 0
    {
        let rule = if exact { "exact" } else { "atLeast" };
        let _ = write!(
            props,
            r#"<w:trHeight w:val="{}" w:hRule="{rule}"/>"#,
            length(height)
        );
    }
    if row.header {
        props.push_str("<w:tblHeader/>");
    }
    row.change.write_marks(next_id, &mut props);
    if !props.is_empty() {
        let _ = write!(out, "<w:trPr>{props}</w:trPr>");
    }
    let mut at = row.left;
    for (cell, content) in row.cells.iter().zip(contents) {
        at += cell.width;
        let next = column(at).unwrap_or(start + 1);
        write_cell(cell, content, next.saturating_sub(start).max(1), out);
        start = next;
    }
    out.push_str("</w:tr>");
}

fn write_cell(cell: &Cell, content: &str, span: usize, out: &mut String) {
    let _ = write!(
        out,
        r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/>"#,
        cell.width
    );
    if span > 1 {
        let _ = write!(out, r#"<w:gridSpan w:val="{span}"/>"#);
    }
    match cell.merged_down {
        Some(true) => out.push_str(r#"<w:vMerge w:val="restart"/>"#),
        Some(false) => out.push_str("<w:vMerge/>"),
        None => {}
    }
    cell.borders.write("tcBorders", ["", ""], out);
    if let Some(shade) = &cell.shade {
        shade.write(out);
    }
    if cell.no_wrap {
        out.push_str("<w:noWrap/>");
    }
    margins("tcMar", &cell.margins, out);
    if let Some(flow) = cell.flow {
        let _ = write!(out, r#"<w:textDirection w:val="{flow}"/>"#);
    }
    if let Some(align) = cell.align {
        let _ = write!(out, r#"<w:vAlign w:val="{align}"/>"#);
    }
    out.push_str("</w:tcPr>");
    out.push_str(content);
    // A cell has to end with a paragraph.
    if !content.ends_with("</w:p>") {
        out.push_str("<w:p/>");
    }
    out.push_str("</w:tc>");
}
