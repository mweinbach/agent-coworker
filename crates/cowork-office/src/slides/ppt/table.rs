//! Tables, which the old format stores as a group of boxes and lines.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::emu;
use super::look::{Fill, fill, line};
use super::props::id;
use super::remarks::Remark;
use super::shape::{Area, Item, Shape};
use super::sheet::Sheet;
use super::text::OTHER;

const MAX_SIDE: usize = 200;
const MAX_CELLS: usize = 10_000;
/// Edges this close together, in 576ths of an inch, are the same edge.
const NEAR: i32 = 3;

struct Cell {
    row: usize,
    column: usize,
    rows: usize,
    columns: usize,
    body: String,
    properties: String,
    fill: String,
}

/// Every place where a box begins or ends, once.
fn edges(values: impl Iterator<Item = i32>) -> Vec<i32> {
    let mut all: Vec<i32> = values.collect();
    all.sort_unstable();
    let mut out: Vec<i32> = Vec::new();
    for value in all {
        if out.last().is_none_or(|last| value - last > NEAR) {
            out.push(value);
        }
    }
    out
}

fn index_of(edges: &[i32], value: i32) -> Option<usize> {
    edges
        .iter()
        .position(|e| e.abs_diff(value) <= NEAR.unsigned_abs())
}

/// The table as one element, or nothing when its boxes do not form a grid.
pub fn to_xml<'a>(
    sheet: &Sheet<'_, 'a>,
    group: &Shape<'a>,
    members: &[Item<'a>],
) -> Option<String> {
    let xml = grid(sheet, group, members);
    if xml.is_none() {
        sheet.book.remarks.add(Remark::LostTables);
    }
    xml
}

fn grid<'a>(sheet: &Sheet<'_, 'a>, group: &Shape<'a>, members: &[Item<'a>]) -> Option<String> {
    let area = group.area()?;
    let space = group.space?;
    if group.rotation() != 0.0 || space.width() <= 0 || space.height() <= 0 {
        return None;
    }
    let mut boxes: Vec<(&Shape<'a>, Area)> = Vec::new();
    let mut lines: Vec<(&Shape<'a>, Area)> = Vec::new();
    for member in members {
        let Item::Shape(shape) = member else {
            return None;
        };
        let place = shape.area()?;
        if shape.kind == 20 {
            lines.push((shape, place));
        } else {
            boxes.push((shape, place));
        }
    }
    let xs = edges(boxes.iter().flat_map(|(_, a)| [a.left, a.right]));
    let ys = edges(boxes.iter().flat_map(|(_, a)| [a.top, a.bottom]));
    let (columns, rows) = (xs.len().checked_sub(1)?, ys.len().checked_sub(1)?);
    if columns == 0 || rows == 0 || columns > MAX_SIDE || rows > MAX_SIDE {
        return None;
    }
    if columns * rows > MAX_CELLS {
        return None;
    }

    // Which box covers each place of the grid.
    let mut owners: Vec<Option<usize>> = vec![None; columns * rows];
    let mut cells = Vec::new();
    for (shape, place) in &boxes {
        let (left, right) = (index_of(&xs, place.left)?, index_of(&xs, place.right)?);
        let (top, bottom) = (index_of(&ys, place.top)?, index_of(&ys, place.bottom)?);
        if left >= right || top >= bottom {
            return None;
        }
        for row in top..bottom {
            for column in left..right {
                let owner = &mut owners[row * columns + column];
                if owner.is_some() {
                    return None;
                }
                *owner = Some(cells.len());
            }
        }
        cells.push(cell(sheet, shape, [top, left, bottom - top, right - left]));
    }

    let borders = borders(sheet, &lines, &xs, &ys);
    let share = |total: i32, part: i32, of: i32| i64::from(part) * emu(total) / i64::from(of);
    let mut out = String::new();
    let place = sheet.place(group);
    let _ = write!(
        out,
        r#"<p:graphicFrame><p:nvGraphicFramePr>{}<p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr>{}</p:nvPr></p:nvGraphicFramePr><p:xfrm><a:off x="{}" y="{}"/><a:ext cx="{}" cy="{}"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid>"#,
        sheet.name(group, "Table"),
        place.map(|p| p.to_xml()).unwrap_or_default(),
        emu(area.left),
        emu(area.top),
        emu(area.width()),
        emu(area.height())
    );
    for pair in xs.windows(2) {
        let width = share(area.width(), pair[1] - pair[0], space.width());
        let _ = write!(out, r#"<a:gridCol w="{width}"/>"#);
    }
    out.push_str("</a:tblGrid>");
    for row in 0..rows {
        let height = share(area.height(), ys[row + 1] - ys[row], space.height());
        let _ = write!(out, r#"<a:tr h="{height}">"#);
        for column in 0..columns {
            let owner = owners[row * columns + column].and_then(|i| cells.get(i));
            cell_xml(owner, row, column, &borders, &mut out);
        }
        out.push_str("</a:tr>");
    }
    out.push_str("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>");
    Some(out)
}

fn cell<'a>(sheet: &Sheet<'_, 'a>, shape: &Shape<'a>, place: [usize; 4]) -> Cell {
    let look = sheet.masters.look(shape);
    let body = match sheet.body(shape) {
        Some(body) => sheet.text(&body, sheet.styles.of(OTHER), false),
        None => "<a:lstStyle/><a:p/>".into(),
    };
    let mut properties = String::new();
    for (name, id, default) in [
        ("marL", id::TEXT_LEFT, 91_440),
        ("marR", id::TEXT_RIGHT, 91_440),
        ("marT", id::TEXT_TOP, 45_720),
        ("marB", id::TEXT_BOTTOM, 45_720),
    ] {
        let value = look.int(id).unwrap_or(default).clamp(0, 9_144_000);
        if value != default {
            let _ = write!(properties, r#" {name}="{value}""#);
        }
    }
    match look.get(id::ANCHOR).unwrap_or(0) {
        1 | 4 => properties.push_str(r#" anchor="ctr""#),
        2 | 5 | 7 | 9 => properties.push_str(r#" anchor="b""#),
        _ => {}
    }
    let fill = match fill(sheet.book, sheet.part, &look, shape.kind) {
        Fill::Xml(xml) => xml,
        Fill::Background => "<a:noFill/>".into(),
    };
    Cell {
        row: place[0],
        column: place[1],
        rows: place[2],
        columns: place[3],
        body,
        properties,
        fill,
    }
}

/// Lines by where they are: before a column within a row, or above a row within a column.
struct Borders {
    upright: HashMap<(usize, usize), String>,
    level: HashMap<(usize, usize), String>,
}

fn borders(sheet: &Sheet<'_, '_>, lines: &[(&Shape<'_>, Area)], xs: &[i32], ys: &[i32]) -> Borders {
    let mut out = Borders {
        upright: HashMap::new(),
        level: HashMap::new(),
    };
    for (shape, place) in lines {
        let look = sheet.masters.look(shape);
        let xml = line(&look, shape.kind);
        // How many places of the grid a line runs along.
        let along = |edges: &[i32], from: i32, to: i32| {
            let first = index_of(edges, from)?;
            let last = index_of(edges, to)?;
            Some(first..last)
        };
        if place.width() <= NEAR
            && let Some(column) = index_of(xs, place.left)
            && let Some(rows) = along(ys, place.top, place.bottom)
        {
            for row in rows {
                out.upright.insert((row, column), xml.clone());
            }
        } else if place.height() <= NEAR
            && let Some(row) = index_of(ys, place.top)
            && let Some(columns) = along(xs, place.left, place.right)
        {
            for column in columns {
                out.level.insert((row, column), xml.clone());
            }
        }
    }
    out
}

fn cell_xml(cell: Option<&Cell>, row: usize, column: usize, borders: &Borders, out: &mut String) {
    const EMPTY: &str = "<a:txBody><a:bodyPr/><a:lstStyle/><a:p/></a:txBody>";
    let Some(cell) = cell else {
        let _ = write!(out, "<a:tc>{EMPTY}<a:tcPr/></a:tc>");
        return;
    };
    let mut attrs = String::new();
    if cell.columns > 1 && column == cell.column {
        let _ = write!(attrs, r#" gridSpan="{}""#, cell.columns);
    }
    if cell.rows > 1 && row == cell.row {
        let _ = write!(attrs, r#" rowSpan="{}""#, cell.rows);
    }
    if column > cell.column {
        attrs.push_str(r#" hMerge="1""#);
    }
    if row > cell.row {
        attrs.push_str(r#" vMerge="1""#);
    }
    let is_first = row == cell.row && column == cell.column;
    let mut edges = String::new();
    for (name, line) in [
        ("lnL", borders.upright.get(&(row, cell.column))),
        (
            "lnR",
            borders.upright.get(&(row, cell.column + cell.columns)),
        ),
        ("lnT", borders.level.get(&(cell.row, column))),
        ("lnB", borders.level.get(&(cell.row + cell.rows, column))),
    ] {
        if let Some(inner) = line.and_then(|l| l.strip_prefix("<a:ln")?.strip_suffix("</a:ln>")) {
            let _ = write!(edges, "<a:{name}{inner}</a:{name}>");
        }
    }
    let _ = if is_first {
        write!(
            out,
            "<a:tc{attrs}><a:txBody><a:bodyPr/>{}</a:txBody><a:tcPr{}>{edges}{}</a:tcPr></a:tc>",
            cell.body, cell.properties, cell.fill
        )
    } else {
        write!(
            out,
            "<a:tc{attrs}>{EMPTY}<a:tcPr>{edges}{}</a:tcPr></a:tc>",
            cell.fill
        )
    };
}
