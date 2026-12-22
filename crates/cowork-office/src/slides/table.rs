//! Tables: styles, merged cells, borders, and rows that grow with their text.

use std::sync::Arc;

use super::draw::TextFit;
use super::emu;
use super::paint::{Ctx, Line, Paint};
use super::text::{Anchor, BodyProps, Fields, Levels, layout_body};
use super::words::{Words, WordsOf};
use super::xml::{Element, XmlDoc, snippet};
use crate::render::{Color, Op, Rect};

const MAX_CELLS: usize = 20_000;

pub struct DrawnTable {
    pub columns: Vec<f32>,
    pub rows: Vec<f32>,
    /// Row, column, rows, and columns of each merged cell.
    pub merged: Vec<[usize; 4]>,
    pub fit: Option<TextFit>,
    /// The words asked for, placed within the table.
    pub words: Option<Words>,
}

/// The style new tables get.
pub const MEDIUM_STYLE: &str = MEDIUM_STYLE_2[1].0;
/// Built-in styles PowerPoint knows without the file spelling them out, by id and accent.
const MEDIUM_STYLE_2: &[(&str, &str)] = &[
    ("{073A0DAA-6AF3-43AB-8588-CEC1D06C72B9}", "dk1"),
    ("{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}", "accent1"),
    ("{21E4AEA4-8DFA-4A89-87EB-49C32662AFE0}", "accent2"),
    ("{F5AB1C69-6EDB-4FF4-983F-18BD219EF322}", "accent3"),
    ("{00A15C55-8517-42AA-B614-E9B94910E393}", "accent4"),
    ("{7DF18680-E054-41AD-8BC1-D1AEF772440D}", "accent5"),
    ("{93296810-A885-4BE3-A3E7-6D5BEEA58F35}", "accent6"),
];
pub const PLAIN_GRID: &str = "{5940675A-B579-460E-94D1-54222C63F5DA}";

/// Finds a table style in the file, or builds the built-in one.
fn table_style(ctx: &Ctx<'_>, id: &str) -> Option<Arc<XmlDoc>> {
    let stored = ctx
        .package
        .part_names()
        .into_iter()
        .find(|n| n.ends_with("tableStyles.xml"))
        .and_then(|part| ctx.package.xml(&part).ok());
    if let Some(style) = stored.and_then(|doc| {
        doc.root
            .named("tblStyle")
            .find(|s| s.attr("styleId") == Some(id))
            .cloned()
    }) {
        return Some(Arc::new(XmlDoc { root: style }));
    }
    let border = |name: &str, width: u32, color: &str| {
        format!(
            r#"<a:{name}><a:ln w="{width}"><a:solidFill><a:schemeClr val="{color}"/></a:solidFill></a:ln></a:{name}>"#
        )
    };
    let all = |color: &str| {
        ["left", "right", "top", "bottom", "insideH", "insideV"]
            .map(|n| border(n, 12_700, color))
            .concat()
    };
    let source = if id == PLAIN_GRID {
        format!(
            r#"<a:tblStyle><a:wholeTbl><a:tcTxStyle><a:schemeClr val="tx1"/></a:tcTxStyle><a:tcStyle><a:tcBdr>{}</a:tcBdr></a:tcStyle></a:wholeTbl></a:tblStyle>"#,
            all("tx1")
        )
    } else {
        let accent = MEDIUM_STYLE_2.iter().find(|(i, _)| *i == id)?.1;
        let fill = |tint: &str| {
            format!(
                r#"<a:fill><a:solidFill><a:schemeClr val="{accent}">{tint}</a:schemeClr></a:solidFill></a:fill>"#
            )
        };
        let strong = |edge: &str| {
            format!(
                r#"<a:tcTxStyle b="on"><a:schemeClr val="lt1"/></a:tcTxStyle><a:tcStyle><a:tcBdr>{edge}</a:tcBdr>{}</a:tcStyle>"#,
                fill("")
            )
        };
        let band = fill(r#"<a:tint val="40000"/>"#);
        format!(
            r#"<a:tblStyle><a:wholeTbl><a:tcTxStyle><a:schemeClr val="dk1"/></a:tcTxStyle><a:tcStyle><a:tcBdr>{}</a:tcBdr>{}</a:tcStyle></a:wholeTbl><a:band1H><a:tcStyle>{band}</a:tcStyle></a:band1H><a:band1V><a:tcStyle>{band}</a:tcStyle></a:band1V><a:lastCol>{}</a:lastCol><a:firstCol>{}</a:firstCol><a:lastRow>{}</a:lastRow><a:firstRow>{}</a:firstRow></a:tblStyle>"#,
            all("lt1"),
            fill(r#"<a:tint val="20000"/>"#),
            strong(""),
            strong(""),
            strong(&border("top", 38_100, "lt1")),
            strong(&border("bottom", 38_100, "lt1")),
        )
    };
    snippet(&source).ok().map(|root| Arc::new(XmlDoc { root }))
}

struct Cell<'a> {
    element: &'a Element,
    row: usize,
    column: usize,
    row_span: usize,
    column_span: usize,
    parts: Vec<&'a Element>,
    levels: Levels,
    props: BodyProps,
}

/// The rectangle a cell covers, and how to lay out its text.
fn text_box(
    ctx: &Ctx<'_>,
    cell: &Cell<'_>,
    area: Rect,
    fields: &Fields,
) -> Option<super::text::TextLayout> {
    let body = cell.element.child("txBody")?;
    Some(layout_body(
        ctx,
        body,
        &cell.levels,
        &cell.props,
        area,
        fields,
    ))
}

/// Draws a table with its top left corner at the origin.
pub fn draw(
    ctx: &Ctx<'_>,
    tbl: &Element,
    levels: &Levels,
    width: f32,
    fields: &Fields,
    wanted: Option<&WordsOf>,
    out: &mut Vec<Op>,
) -> DrawnTable {
    let mut columns: Vec<f32> = tbl
        .child("tblGrid")
        .into_iter()
        .flat_map(|g| g.named("gridCol"))
        .take(MAX_CELLS)
        .map(|c| c.attr("w").map_or(0.0, emu).max(0.0))
        .collect();
    let total: f32 = columns.iter().sum();
    if total <= 0.0 && !columns.is_empty() {
        let each = width / columns.len() as f32;
        columns.fill(each);
    }
    let row_elements: Vec<&Element> = tbl.named("tr").take(MAX_CELLS).collect();
    let mut rows: Vec<f32> = row_elements
        .iter()
        .map(|r| r.attr("h").map_or(0.0, emu).max(0.0))
        .collect();
    let stated: f32 = rows.iter().sum();
    let properties = tbl.child("tblPr");
    let on = |name: &str| properties.and_then(|p| p.flag(name)).unwrap_or(false);
    let style = properties
        .and_then(|p| p.child("tableStyleId"))
        .and_then(|id| table_style(ctx, id.text().trim()));
    if on("rtl") {
        ctx.note("A right-to-left table is drawn left to right.");
    }

    let (row_count, column_count) = (rows.len(), columns.len());
    let (first_row, last_row) = (on("firstRow"), on("lastRow"));
    let (first_column, last_column) = (on("firstCol"), on("lastCol"));
    let mut cells = Vec::new();
    for (row, element) in row_elements.iter().enumerate() {
        for (column, tc) in element.named("tc").take(column_count).enumerate() {
            if tc.flag("hMerge") == Some(true) || tc.flag("vMerge") == Some(true) {
                continue;
            }
            if cells.len() >= MAX_CELLS {
                ctx.note("A table has too many cells to draw them all.");
                break;
            }
            let span = |name, room: usize| {
                tc.attr(name)
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, room)
            };
            let mut parts = Vec::new();
            if let Some(style) = &style {
                let mut add = |name: &str| parts.extend(style.root.child(name));
                add("wholeTbl");
                let is_head = first_row && row == 0;
                let is_foot = last_row && row + 1 == row_count;
                let is_left = first_column && column == 0;
                let is_right = last_column && column + 1 == column_count;
                if on("bandCol") && !is_left && !is_right {
                    let n = column - usize::from(first_column);
                    add(if n % 2 == 0 { "band1V" } else { "band2V" });
                }
                if on("bandRow") && !is_head && !is_foot {
                    let n = row - usize::from(first_row);
                    add(if n % 2 == 0 { "band1H" } else { "band2H" });
                }
                for (applies, name) in [
                    (is_right, "lastCol"),
                    (is_left, "firstCol"),
                    (is_foot, "lastRow"),
                    (is_head, "firstRow"),
                    (is_head && is_left, "nwCell"),
                    (is_head && is_right, "neCell"),
                    (is_foot && is_left, "swCell"),
                    (is_foot && is_right, "seCell"),
                ] {
                    if applies {
                        add(name);
                    }
                }
            }
            let mut levels = levels.clone();
            for text in parts.iter().filter_map(|p| p.child("tcTxStyle")) {
                let color = ctx.scheme.child_color(text, None);
                levels.each_run(|run| {
                    match text.attr("b") {
                        Some("on") => run.bold = true,
                        Some("off") => run.bold = false,
                        _ => {}
                    }
                    match text.attr("i") {
                        Some("on") => run.italic = true,
                        Some("off") => run.italic = false,
                        _ => {}
                    }
                    if let Some(color) = color {
                        run.color = Some(color);
                    }
                });
            }
            let mut props = BodyProps::default();
            let own = tc.child("tcPr");
            if let Some(own) = own {
                for (name, slot) in [
                    ("marL", &mut props.left),
                    ("marR", &mut props.right),
                    ("marT", &mut props.top),
                    ("marB", &mut props.bottom),
                ] {
                    if let Some(value) = own.attr(name) {
                        *slot = emu(value);
                    }
                }
                props.anchor = match own.attr("anchor") {
                    Some("ctr") => Anchor::Middle,
                    Some("b") => Anchor::Bottom,
                    _ => Anchor::Top,
                };
                if let Some(vertical) = own.attr("vert") {
                    props.vertical = vertical.to_owned();
                }
            }
            cells.push(Cell {
                element: tc,
                row,
                column,
                row_span: span("rowSpan", row_count - row),
                column_span: span("gridSpan", column_count - column),
                parts,
                levels,
                props,
            });
        }
    }

    // Rows are at least as tall as their text.
    let span_width =
        |c: &Cell<'_>| -> f32 { columns[c.column..c.column + c.column_span].iter().sum() };
    let mut by_span: Vec<&Cell<'_>> = cells.iter().collect();
    by_span.sort_by_key(|c| c.row_span);
    let mut smallest = f32::INFINITY;
    let mut color = None;
    let mut is_empty = true;
    for cell in by_span {
        let range = cell.row..cell.row + cell.row_span;
        let have: f32 = rows[range.clone()].iter().sum();
        let mut props = cell.props.clone();
        props.anchor = Anchor::Top;
        let area = Rect::new(0.0, 0.0, span_width(cell), have);
        let Some(text) = text_box(ctx, cell, area, fields) else {
            continue;
        };
        if !text.is_empty {
            is_empty = false;
            let run = &cell.levels.0[0].run;
            smallest = smallest.min(run.size);
            color = color.or(run.color);
        }
        if cell.props.vertical != "horz" {
            continue;
        }
        let need = text.height + cell.props.top + cell.props.bottom;
        if need > have
            && let Some(last) = rows[range].last_mut()
        {
            *last += need - have;
        }
    }

    let starts = |sizes: &[f32]| {
        let mut at = 0.0;
        let mut out = vec![0.0];
        for size in sizes {
            at += size;
            out.push(at);
        }
        out
    };
    let (xs, ys) = (starts(&columns), starts(&rows));
    let area_of = |c: &Cell<'_>| {
        Rect::new(
            xs[c.column],
            ys[c.row],
            xs[c.column + c.column_span] - xs[c.column],
            ys[c.row + c.row_span] - ys[c.row],
        )
    };
    let theme = ctx.scheme.theme.clone();
    for cell in &cells {
        let own = cell
            .element
            .child("tcPr")
            .and_then(|p| Paint::child(ctx, p, None));
        let fill = own.or_else(|| {
            cell.parts.iter().rev().find_map(|part| {
                let style = part.child("tcStyle")?;
                if let Some(fill) = style.child("fill") {
                    return Paint::child(ctx, fill, None);
                }
                let reference = style.child("fillRef")?;
                let color = ctx.scheme.child_color(reference, None);
                Paint::read(
                    ctx,
                    theme.fill(reference.attr("idx")?.parse().ok()?)?,
                    color,
                )
            })
        });
        let area = area_of(cell);
        if let (Some(fill), Some(path)) = (fill, area.to_path()) {
            fill.fill(&path, area, Default::default(), out);
        }
    }

    let mut edges = Edges::new(row_count, column_count);
    for cell in &cells {
        cell_edges(ctx, cell, row_count, column_count, &mut edges);
    }
    edges.draw(&xs, &ys, out);

    let mut words = None;
    for cell in &cells {
        let wanted = wanted.filter(|w| w.cell == Some((cell.row, cell.column)));
        if let Some(wanted) = wanted {
            let body = cell.element.child("txBody");
            words = Some(Words::read(
                ctx,
                body,
                &cell.levels,
                &cell.props,
                area_of(cell),
            ));
            if wanted.hide {
                continue;
            }
        }
        if let Some(text) = text_box(ctx, cell, area_of(cell), fields) {
            out.extend(text.ops);
        }
    }
    let height: f32 = rows.iter().sum();
    let fit = TextFit {
        height,
        room: stated,
        width: columns.iter().sum(),
        width_room: width,
        lines: row_count,
        smallest: if smallest.is_finite() { smallest } else { 0.0 },
        color,
        is_empty,
        area: Rect::new(0.0, 0.0, width, height),
    };
    let merged = cells
        .iter()
        .map(|c| [c.row, c.column, c.row_span, c.column_span])
        .filter(|[.., rows, columns]| rows * columns > 1)
        .collect();
    DrawnTable {
        columns,
        rows,
        merged,
        fit: Some(fit),
        words,
    }
}

/// Border lines between cells. A cell's own border wins over one from the table style.
struct Edges {
    columns: usize,
    horizontal: Vec<Option<(u8, Line)>>,
    vertical: Vec<Option<(u8, Line)>>,
}

impl Edges {
    fn new(rows: usize, columns: usize) -> Self {
        Self {
            columns,
            horizontal: vec![None; (rows + 1) * columns],
            vertical: vec![None; rows * (columns + 1)],
        }
    }

    /// Of two cells that share an edge, the more specific setting wins, and then the later cell.
    fn set(slot: &mut Option<(u8, Line)>, rank: u8, line: &Line) {
        if slot.as_ref().is_none_or(|(old, _)| rank >= *old) {
            *slot = Some((rank, line.clone()));
        }
    }

    fn draw(&self, xs: &[f32], ys: &[f32], out: &mut Vec<Op>) {
        let mut segment = |line: &Line, from: (f32, f32), to: (f32, f32)| {
            let mut path = crate::render::PathBuilder::new();
            path.move_to(from.0, from.1);
            path.line_to(to.0, to.1);
            if let Some(path) = path.finish() {
                line.draw(&path, out);
            }
        };
        for (i, slot) in self.vertical.iter().enumerate() {
            if let Some((_, line)) = slot {
                let (row, column) = (i / (self.columns + 1), i % (self.columns + 1));
                segment(line, (xs[column], ys[row]), (xs[column], ys[row + 1]));
            }
        }
        for (i, slot) in self.horizontal.iter().enumerate() {
            if let Some((_, line)) = slot {
                let (row, column) = (i / self.columns, i % self.columns);
                // Reach over the vertical line so corners are filled.
                let half = line.width / 2.0;
                segment(
                    line,
                    (xs[column] - half, ys[row]),
                    (xs[column + 1] + half, ys[row]),
                );
            }
        }
    }
}

fn cell_edges(ctx: &Ctx<'_>, cell: &Cell<'_>, rows: usize, columns: usize, edges: &mut Edges) {
    let own = cell.element.child("tcPr");
    let explicit = |name: &str| {
        let ln = own?.child(name)?;
        let mut line = Line::default();
        line.apply(ctx, ln, None);
        Some(line)
    };
    let theme = ctx.scheme.theme.clone();
    let styled = |outer: &str, inner: &str, at_edge: bool| {
        cell.parts.iter().rev().find_map(|part| {
            let borders = part.path(&["tcStyle", "tcBdr"])?;
            // Inside lines of a part stop at its own edge, where its outer line applies.
            let whole = part.is("wholeTbl");
            let e = if at_edge {
                borders.child(outer)?
            } else if whole {
                borders.child(inner)?
            } else {
                borders.child(outer).or_else(|| borders.child(inner))?
            };
            let mut line = Line::default();
            if let Some(ln) = e.child("ln") {
                line.apply(ctx, ln, None);
            } else {
                let reference = e.child("lnRef")?;
                let color = ctx.scheme.child_color(reference, None);
                let index = reference.attr("idx")?.parse().ok()?;
                line.apply(ctx, theme.line(index)?, color.or(Some(Color::BLACK)));
            }
            Some((u8::from(!whole), line))
        })
    };
    let (bottom, right) = (cell.row + cell.row_span, cell.column + cell.column_span);
    for (name, outer, inner, row, at_edge) in [
        ("lnT", "top", "insideH", cell.row, cell.row == 0),
        ("lnB", "bottom", "insideH", bottom, bottom == rows),
    ] {
        let own = explicit(name).map(|line| (2, line));
        if let Some((rank, line)) = own.or_else(|| styled(outer, inner, at_edge)) {
            for column in cell.column..right {
                let slot = &mut edges.horizontal[row * columns + column];
                Edges::set(slot, rank, &line);
            }
        }
    }
    for (name, outer, inner, column, at_edge) in [
        ("lnL", "left", "insideV", cell.column, cell.column == 0),
        ("lnR", "right", "insideV", right, right == columns),
    ] {
        let own = explicit(name).map(|line| (2, line));
        if let Some((rank, line)) = own.or_else(|| styled(outer, inner, at_edge)) {
            for row in cell.row..bottom {
                let slot = &mut edges.vertical[row * (columns + 1) + column];
                Edges::set(slot, rank, &line);
            }
        }
    }
}
