//! Draws an area of cells with everything that lies on it.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use super::{chart, path_of, slicer};
use crate::render::fonts::FontBook;
use crate::render::image::ImageData;
use crate::render::text::{
    Align, LineHeight, ParagraphLayout, ParagraphOptions, TextRun, TextStyle, layout_paragraph,
    measure,
};
use crate::render::{Color, Fill, GradientStop, Op, PathBuilder, Rect, Stroke, Transform};
use crate::sheets::looks::{Bar, CellLook, Icon, IconShape, Looks};
use crate::sheets::measure::text_style;
use crate::sheets::model::{
    Area, Cell, CellFill, Drawing, DrawingKind, Edge, HAlign, LineStyle, MAX_COLS, MAX_ROWS, Rgb,
    Sheet, VAlign, Value, Workbook,
};
use crate::sheets::{numfmt, package::Package};

/// Space between a cell's edge and its text.
const PAD: f32 = 2.0;
/// How much smaller a number can get. The replacement for a missing font may be a little wider than
/// the real one, and a number that fits in Excel has to fit here too.
const MIN_NUMBER_SCALE: f32 = 0.87;
const INDENT: f32 = 6.75;
const GRIDLINE: Color = Color::rgb(0xD4, 0xD4, 0xD4);
/// Cells whose wrapped text is measured to find the height of their row.
const MAX_MEASURED: usize = 20_000;
/// How far text may run over empty cells.
const MAX_OVERFLOW: u32 = 200;
const MAX_PICTURE_PIXELS: u64 = 150_000_000;

fn rgb([r, g, b]: Rgb) -> Color {
    Color::rgb(r, g, b)
}

/// Where every column and row starts, in points.
pub struct Metrics {
    cols: Vec<f64>,
    rows: Vec<f64>,
    default_width: f64,
    default_height: f64,
}

fn position(edges: &[f64], index: u32, size: f64) -> f64 {
    let index = index as usize;
    let last = edges.len() - 1;
    if index <= last {
        edges[index]
    } else {
        edges[last] + (index - last) as f64 * size
    }
}

impl Metrics {
    pub fn new(book: &Workbook, sheet: &Sheet) -> Self {
        let columns = sheet
            .stored_area()
            .map_or(0, |a| a.right + 1)
            .max(sheet.columns.iter().map(|c| c.first + 1).max().unwrap_or(0))
            .min(MAX_COLS);
        let mut cols = vec![0.0];
        for col in 0..columns {
            cols.push(cols[col as usize] + f64::from(sheet.column_points(col)));
        }
        let font = &book.styles[0].font;
        let own = (f64::from(font.size) * 1.275 / 0.75).ceil() * 0.75;
        let default_height = sheet.default_row_height.map_or(own.max(12.0), f64::from);
        let mut rows = vec![0.0];
        let mut measured = 0;
        for (row, data) in sheet.rows.iter() {
            while rows.len() <= row as usize {
                rows.push(rows[rows.len() - 1] + default_height);
            }
            let height = match data.height {
                _ if data.hidden => 0.0,
                Some(height) => f64::from(height),
                None => {
                    fitting_height(book, sheet, row, &data.cells, &mut measured).max(default_height)
                }
            };
            rows.push(rows[row as usize] + height);
        }
        // A column that has no width of its own.
        let default_width = f64::from(crate::sheets::model::chars_to_points(
            sheet
                .default_col_width
                .unwrap_or(crate::sheets::model::DEFAULT_COLUMN_CHARS),
        ));
        Self {
            cols,
            rows,
            default_width,
            default_height,
        }
    }

    pub fn x(&self, col: u32) -> f64 {
        position(&self.cols, col, self.default_width)
    }

    pub fn y(&self, row: u32) -> f64 {
        position(&self.rows, row, self.default_height)
    }

    /// The column that covers a place.
    pub fn col_at(&self, x: f64) -> u32 {
        let last = self.cols.len() - 1;
        if x >= self.cols[last] && self.default_width > 0.0 {
            return (last as f64 + (x - self.cols[last]) / self.default_width) as u32;
        }
        (self.cols.partition_point(|e| *e <= x).max(1) - 1) as u32
    }

    /// The row that covers a place.
    pub fn row_at(&self, y: f64) -> u32 {
        let last = self.rows.len() - 1;
        if y >= self.rows[last] && self.default_height > 0.0 {
            return (last as f64 + (y - self.rows[last]) / self.default_height) as u32;
        }
        (self.rows.partition_point(|e| *e <= y).max(1) - 1) as u32
    }
}

/// The height that shows all of a row's text, for files that leave it to the reader.
fn fitting_height(
    book: &Workbook,
    sheet: &Sheet,
    row: u32,
    cells: &[(u32, Cell)],
    measured: &mut usize,
) -> f64 {
    let mut tallest = 0f64;
    for (col, cell) in cells {
        if cell.value.is_empty() {
            continue;
        }
        let style = book.style(cell.style);
        let line = f64::from(style.font.size) * 1.3;
        let mut height = line;
        if style.align.wrap && *measured < MAX_MEASURED && sheet.merge_at(row, *col).is_none() {
            *measured += 1;
            let text = book.shown(cell).text;
            let options = ParagraphOptions {
                width: (sheet.column_points(*col) - PAD * 2.0).max(1.0),
                ..ParagraphOptions::default()
            };
            let runs = [TextRun::new(text, text_style(&style.font))];
            let lines = layout_paragraph(FontBook::shared(), &runs, &options)
                .lines
                .len();
            height = line * lines as f64;
        }
        tallest = tallest.max(height);
    }
    ((tallest / 0.75).ceil() * 0.75).min(409.5)
}

/// Where a drawing lies on its sheet: left, top, width, and height.
pub fn drawing_rect(
    metrics: &Metrics,
    anchor: &crate::sheets::model::Anchor,
) -> (f64, f64, f64, f64) {
    let place = |p: &crate::sheets::model::AnchorPoint| {
        // An offset never reaches beyond its own cell.
        let (left, right) = (metrics.x(p.col), metrics.x(p.col + 1));
        let (top, bottom) = (metrics.y(p.row), metrics.y(p.row + 1));
        (
            (left + f64::from(p.dx)).min(right.max(left)),
            (top + f64::from(p.dy)).min(bottom.max(top)),
        )
    };
    let free = |p: &crate::sheets::model::AnchorPoint| {
        (
            metrics.x(p.col) + f64::from(p.dx),
            metrics.y(p.row) + f64::from(p.dy),
        )
    };
    match (&anchor.to, anchor.size) {
        (Some(to), _) => {
            let ((x, y), (right, bottom)) = (place(&anchor.from), place(to));
            (x, y, (right - x).max(0.0), (bottom - y).max(0.0))
        }
        (None, size) => {
            let (x, y) = free(&anchor.from);
            let (w, h) = size.unwrap_or_default();
            (x, y, f64::from(w.max(0.0)), f64::from(h.max(0.0)))
        }
    }
}

/// Pictures of a file, decoded once.
#[derive(Default)]
pub struct Pictures {
    known: HashMap<String, Option<Arc<ImageData>>>,
    pixels: u64,
}

impl Pictures {
    fn get(&mut self, package: Option<&mut Package<'_>>, part: &str) -> Option<Arc<ImageData>> {
        if let Some(known) = self.known.get(part) {
            return known.clone();
        }
        let bytes = package.and_then(|p| p.bytes(part).ok().flatten());
        let picture = bytes
            .filter(|_| self.pixels < MAX_PICTURE_PIXELS)
            .and_then(|b| ImageData::decode(&b).ok())
            .map(Arc::new);
        if let Some(picture) = &picture {
            self.pixels += u64::from(picture.width) * u64::from(picture.height);
        }
        self.known.insert(part.to_owned(), picture.clone());
        picture
    }
}

/// How an area is drawn.
#[derive(Clone, Copy)]
pub struct Options {
    pub gridlines: bool,
    /// Whether cells with comments get a mark in their corner.
    pub comments: bool,
    /// The size of a pixel in points, for a screen where gridlines are one pixel wide.
    pub pixel: Option<f64>,
}

pub struct Painter<'a, 'p> {
    pub looks: Looks<'a>,
    pub metrics: Arc<Metrics>,
    pub package: Option<&'p mut Package<'a>>,
    pub pictures: &'p mut Pictures,
    pub notes: &'p mut BTreeSet<String>,
}

/// Lines between cells, joined where they continue so that dashes stay even.
#[derive(Default)]
struct Lines {
    done: Vec<(bool, f32, f32, f32, Edge)>,
    /// The last line at each place, by direction and position.
    open: HashMap<(bool, u32), usize>,
}

impl Lines {
    fn add(&mut self, across: bool, key: u32, at: f32, from: f32, to: f32, edge: Option<Edge>) {
        let Some(edge) = edge else { return };
        if let Some(last) = self.open.get(&(across, key)).map(|i| &mut self.done[*i])
            && last.4 == edge
            && from <= last.3 + 0.01
        {
            last.3 = last.3.max(to);
            return;
        }
        self.open.insert((across, key), self.done.len());
        self.done.push((across, at, from, to, edge));
    }

    fn draw(self, out: &mut Vec<Op>) {
        for (across, at, from, to, edge) in self.done {
            let mut line = |at: f32, from: f32, to: f32| {
                let (a, b) = if across {
                    ((from, at), (to, at))
                } else {
                    ((at, from), (at, to))
                };
                out.extend(Op::line(a, b, edge_stroke(edge)));
            };
            if edge.style == LineStyle::Double {
                line(at - 0.75, from - 0.75, to + 0.75);
                line(at + 0.75, from - 0.75, to + 0.75);
            } else {
                // Thick lines meet in the corners.
                let extra = edge_stroke(edge).width / 2.0;
                line(at, from - extra, to + extra);
            }
        }
    }
}

fn edge_stroke(edge: Edge) -> Stroke {
    let (width, dash): (f32, &[f32]) = match edge.style {
        LineStyle::Hair => (0.4, &[0.75, 0.75]),
        LineStyle::Dotted => (0.75, &[0.75, 1.5]),
        LineStyle::Dashed => (0.75, &[2.25, 1.5]),
        LineStyle::DashDot => (0.75, &[4.5, 1.5, 1.5, 1.5]),
        LineStyle::DashDotDot => (0.75, &[4.5, 1.5, 1.5, 1.5, 1.5, 1.5]),
        LineStyle::Thin => (0.75, &[]),
        LineStyle::Double => (0.6, &[]),
        LineStyle::Medium => (1.5, &[]),
        LineStyle::MediumDashed => (1.5, &[6.0, 2.25]),
        LineStyle::MediumDashDot | LineStyle::SlantDashDot => (1.5, &[6.0, 2.25, 2.25, 2.25]),
        LineStyle::MediumDashDotDot => (1.5, &[6.0, 2.25, 2.25, 2.25, 2.25, 2.25]),
        LineStyle::Thick => (2.25, &[]),
    };
    Stroke {
        dash: dash.to_vec(),
        ..Stroke::solid(rgb(edge.color), width)
    }
}

fn alignment(value: &Value, look: &CellLook) -> HAlign {
    match (look.style.align.horizontal, value) {
        (HAlign::General, Value::Number(_)) => HAlign::Right,
        (HAlign::General, Value::Bool(_) | Value::Error(_)) => HAlign::Center,
        (HAlign::General, _) => HAlign::Left,
        (own, _) => own,
    }
}

fn can_overflow(cell: &Cell, look: &CellLook) -> bool {
    let align = look.style.align;
    matches!(cell.value, Value::Text(_))
        && !align.wrap
        && !align.shrink
        && align.rotation == 0
        && !matches!(align.horizontal, HAlign::Fill | HAlign::Justify)
}

impl<'a> Painter<'a, '_> {
    fn sheet(&self) -> &'a Sheet {
        self.looks.sheet
    }

    fn is_free(&self, row: u32, col: u32, merged: &HashMap<(u32, u32), Area>) -> bool {
        !merged.contains_key(&(row, col))
            && !self.sheet().cell(row, col).is_some_and(|c| c.has_content())
    }

    /// Draws `area` with its top left corner at the origin.
    pub fn draw(&mut self, area: Area, options: Options, out: &mut Vec<Op>) {
        let sheet = self.sheet();
        let (x0, y0) = (self.metrics.x(area.left), self.metrics.y(area.top));
        let rows: Vec<(u32, f32, f32)> = (area.top..=area.bottom)
            .map(|r| {
                let (top, bottom) = (self.metrics.y(r), self.metrics.y(r + 1));
                (r, (top - y0) as f32, (bottom - top) as f32)
            })
            .filter(|r| r.2 > 0.0)
            .collect();
        let cols: Vec<(u32, f32, f32)> = (area.left..=area.right)
            .map(|c| {
                let (left, right) = (self.metrics.x(c), self.metrics.x(c + 1));
                (c, (left - x0) as f32, (right - left) as f32)
            })
            .filter(|c| c.2 > 0.0)
            .collect();
        let width = (self.metrics.x(area.right + 1) - x0) as f32;
        let height = (self.metrics.y(area.bottom + 1) - y0) as f32;
        let rect_of = |metrics: &Metrics, a: Area| {
            let (x, y) = (metrics.x(a.left), metrics.y(a.top));
            Rect::new(
                (x - x0) as f32,
                (y - y0) as f32,
                (metrics.x(a.right + 1) - x) as f32,
                (metrics.y(a.bottom + 1) - y) as f32,
            )
        };

        let mut merged: HashMap<(u32, u32), Area> = HashMap::new();
        let mut merges: Vec<Area> = Vec::new();
        for merge in &sheet.merges {
            let Some(part) = merge.intersect(area) else {
                continue;
            };
            merges.push(*merge);
            for (row, ..) in rows
                .iter()
                .filter(|r| (part.top..=part.bottom).contains(&r.0))
            {
                for col in part.left..=part.right {
                    merged.insert((*row, col), *merge);
                }
            }
        }

        let mut fills: Vec<Op> = Vec::new();
        let mut texts: Vec<Op> = Vec::new();
        let mut lines = Lines::default();
        let mut covers: Vec<Rect> = Vec::new();
        for &(row, y, h) in &rows {
            // Text from the left of the area may reach into it.
            if let Some((col, cell)) = sheet.rows.get(row).and_then(|r| {
                let end = r.cells.partition_point(|c| c.0 < area.left);
                r.cells[..end].iter().rev().find(|c| c.1.has_content())
            }) && area.left - col <= MAX_OVERFLOW
                && let Some(look) = self.looks.at(row, *col)
                && can_overflow(cell, &look)
                && sheet.merge_at(row, *col).is_none()
            {
                let rect = rect_of(&self.metrics, Area::cell(row, *col));
                self.text(
                    cell,
                    &look,
                    rect,
                    (row, *col),
                    &merged,
                    width,
                    &mut covers,
                    &mut texts,
                );
            }
            for &(col, x, w) in &cols {
                let merge = merged.get(&(row, col)).copied();
                let Some(look) = self.looks.at(row, col) else {
                    continue;
                };
                let edges = look.style.borders;
                let outer = |inner: bool, edge: Option<Edge>| edge.filter(|_| !inner);
                let m = merge.unwrap_or(Area::cell(row, col));
                lines.add(true, row, y, x, x + w, outer(row > m.top, edges.top));
                lines.add(
                    true,
                    row + 1,
                    y + h,
                    x,
                    x + w,
                    outer(row < m.bottom, edges.bottom),
                );
                lines.add(false, col, x, y, y + h, outer(col > m.left, edges.left));
                lines.add(
                    false,
                    col + 1,
                    x + w,
                    y,
                    y + h,
                    outer(col < m.right, edges.right),
                );
                if merge.is_some() {
                    continue;
                }
                let rect = Rect::new(x, y, w, h);
                let target = (&mut fills, &mut covers, &mut texts);
                self.cell(row, col, &look, rect, &merged, width, target);
            }
        }
        for merge in merges {
            let rect = rect_of(&self.metrics, merge);
            if rect.w <= 0.0 || rect.h <= 0.0 {
                continue;
            }
            covers.push(rect);
            if let Some(look) = self.looks.at(merge.top, merge.left) {
                let (row, col) = (merge.top, merge.left);
                let target = (&mut fills, &mut covers, &mut texts);
                self.cell(row, col, &look, rect, &merged, width, target);
            }
        }

        if options.gridlines {
            let stroke = || Stroke::solid(GRIDLINE, 0.5);
            let before = |edge: f32, origin: f64, pixel: f64| {
                (((origin + f64::from(edge)) / pixel).round() * pixel - origin - pixel) as f32
            };
            for (_, y, h) in &rows {
                out.extend(match options.pixel {
                    Some(px) => {
                        let line = Rect::new(0.0, before(y + h, y0, px), width, px as f32);
                        Op::fill_rect(line, GRIDLINE)
                    }
                    None => Op::line((0.0, y + h), (width, y + h), stroke()),
                });
            }
            for (_, x, w) in &cols {
                out.extend(match options.pixel {
                    Some(px) => {
                        let line = Rect::new(before(x + w, x0, px), 0.0, px as f32, height);
                        Op::fill_rect(line, GRIDLINE)
                    }
                    None => Op::line((x + w, 0.0), (x + w, height), stroke()),
                });
            }
            // Merged cells and text over empty cells have no lines inside.
            for r in covers {
                let inside = Rect::new(r.x + 0.3, r.y + 0.3, r.w - 0.6, r.h - 0.6);
                out.extend(Op::fill_rect(inside, Color::WHITE));
            }
        }
        out.append(&mut fills);
        out.append(&mut texts);
        lines.draw(out);
        for (link, url) in &sheet.links {
            if let Some(part) = link.intersect(area) {
                let rect = rect_of(&self.metrics, part);
                out.push(Op::Link {
                    rect,
                    url: url.clone(),
                });
            }
        }
        if options.comments {
            for comment in sheet
                .comments
                .iter()
                .filter(|c| area.contains(c.row, c.col))
            {
                let r = rect_of(&self.metrics, Area::cell(comment.row, comment.col));
                let mut path = PathBuilder::new();
                path.move_to(r.x + r.w - 5.0, r.y);
                path.line_to(r.x + r.w, r.y);
                path.line_to(r.x + r.w, r.y + 5.0);
                path.close();
                fill_path(path, Color::rgb(0xC0, 0, 0), out);
            }
        }
        self.drawings(area, (x0, y0), (width, height), out);
    }

    #[allow(clippy::too_many_arguments)]
    fn cell(
        &mut self,
        row: u32,
        col: u32,
        look: &CellLook,
        rect: Rect,
        merged: &HashMap<(u32, u32), Area>,
        width: f32,
        (fills, covers, texts): (&mut Vec<Op>, &mut Vec<Rect>, &mut Vec<Op>),
    ) {
        if let Some(fill) = &look.style.fill {
            let fill = match fill {
                CellFill::Solid(color) => Fill::Solid(rgb(*color)),
                CellFill::Gradient(angle, stops) => {
                    let (sin, cos) = angle.to_radians().sin_cos();
                    let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
                    let half = (rect.w * cos.abs() + rect.h * sin.abs()) / 2.0;
                    let stops = stops.iter().map(|(offset, color)| GradientStop {
                        offset: *offset,
                        color: rgb(*color),
                    });
                    Fill::Linear {
                        from: (cx - cos * half, cy - sin * half),
                        to: (cx + cos * half, cy + sin * half),
                        stops: stops.collect(),
                    }
                }
            };
            fills.extend(rect.to_path().map(|path| Op::Path {
                path,
                fill: Some(fill),
                even_odd: false,
                stroke: None,
            }));
        }
        if let Some(bar) = &look.bar {
            draw_bar(bar, rect, fills);
        }
        let mut inner = rect;
        if let Some(icon) = &look.icon {
            let size = (look.style.font.size * 0.95).min(rect.h - 1.0).max(4.0);
            let bottom = rect.y + rect.h - size - 1.5;
            draw_icon(
                icon,
                Rect::new(rect.x + PAD, bottom.max(rect.y), size, size),
                texts,
            );
            inner.x += size + PAD;
            inner.w = (inner.w - size - PAD).max(1.0);
        }
        let borders = &look.style.borders;
        let (right, bottom) = (rect.x + rect.w, rect.y + rect.h);
        for (edge, from, to) in [
            (borders.diagonal_down, (rect.x, rect.y), (right, bottom)),
            (borders.diagonal_up, (rect.x, bottom), (right, rect.y)),
        ] {
            texts.extend(edge.and_then(|e| Op::line(from, to, edge_stroke(e))));
        }
        if let Some(cell) = self
            .sheet()
            .cell(row, col)
            .filter(|_| !look.text.text.is_empty())
        {
            self.text(cell, look, inner, (row, col), merged, width, covers, texts);
        }
    }

    /// The text of a cell with its fonts and colors.
    fn runs(&self, cell: &Cell, look: &CellLook, scale: f32) -> Vec<TextRun> {
        let base = &look.style.font;
        let color = look.text.color;
        let style_of = |font: &crate::sheets::model::Font| {
            let mut style = text_style(font);
            style.size *= scale;
            if let Some(color) = color {
                style.color = rgb(color);
            }
            if font.script != 0 {
                style.baseline_shift = style.size * if font.script > 0 { 0.33 } else { -0.14 };
                style.size *= 0.66;
            }
            style
        };
        let is_rich = !cell.rich().is_empty() && matches!(cell.value, Value::Text(_));
        let mut runs: Vec<TextRun> = if is_rich {
            cell.rich()
                .iter()
                .map(|r| TextRun::new(r.text.as_str(), style_of(r.font.as_ref().unwrap_or(base))))
                .collect()
        } else {
            vec![TextRun::new(look.text.text.as_str(), style_of(base))]
        };
        if !look.style.align.wrap {
            for run in &mut runs {
                if run.text.contains(['\n', '\r']) {
                    run.text = run.text.replace(['\n', '\r'], "");
                }
            }
        }
        runs
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        cell: &Cell,
        look: &CellLook,
        rect: Rect,
        (row, col): (u32, u32),
        merged: &HashMap<(u32, u32), Area>,
        room_right: f32,
        covers: &mut Vec<Rect>,
        out: &mut Vec<Op>,
    ) {
        let fonts = FontBook::shared();
        let align = look.style.align;
        let side = alignment(&cell.value, look);
        let indent = f32::from(align.indent) * INDENT;
        let is_merged = merged.contains_key(&(row, col));
        if align.rotation != 0 {
            self.turned(cell, look, rect, side, out);
            return;
        }
        let room = (rect.w - PAD * 2.0 - indent).max(1.0);
        if align.wrap || side == HAlign::Justify {
            let options = ParagraphOptions {
                width: room,
                align: match side {
                    HAlign::Center | HAlign::CenterAcross => Align::Center,
                    HAlign::Right => Align::Right,
                    HAlign::Justify => Align::Justify,
                    _ => Align::Left,
                },
                line_height: LineHeight::Multiple(1.0),
                ..ParagraphOptions::default()
            };
            let layout = layout_paragraph(fonts, &self.runs(cell, look, 1.0), &options);
            let left = if side == HAlign::Right { 0.0 } else { indent };
            let x = rect.x + PAD + left;
            place(
                &layout,
                x,
                rect,
                align.vertical,
                layout.height > rect.h + 1.0,
                out,
            );
            return;
        }
        let plain = ParagraphOptions::default();
        let mut layout = layout_paragraph(fonts, &self.runs(cell, look, 1.0), &plain);

        if let (Value::Number(value), None) = (&cell.value, look.text.fill) {
            if layout.width > room && !is_merged {
                let style = text_style(&look.style.font);
                let is_general =
                    numfmt::NumberFormat::cached(&look.style.number_format).is_general();
                let room = (rect.w - PAD - 0.5).max(1.0);
                let scale = |text: &str| room / measure(fonts, text, &style).max(0.1);
                let mut look = look.clone();
                if is_general && let Some(text) = shorter_number(*value, scale) {
                    look.text.text = text;
                } else if scale(&look.text.text) < MIN_NUMBER_SCALE {
                    let count = room / measure(fonts, "#", &style).max(1.0);
                    look.text.text = "#".repeat(count.clamp(1.0, 250.0) as usize);
                }
                let scale = scale(&look.text.text).clamp(MIN_NUMBER_SCALE, 1.0);
                layout = layout_paragraph(fonts, &self.runs(cell, &look, scale), &plain);
            }
        } else if align.shrink && layout.width > room {
            let scale = (room / layout.width).max(0.1);
            layout = layout_paragraph(fonts, &self.runs(cell, look, scale), &plain);
        }
        if let Some((at, fill)) = look.text.fill {
            // Accounting formats keep the currency sign at one side and the number at the other.
            let (first, last) = look.text.text.split_at(at.min(look.text.text.len()));
            let part = |text: &str| {
                let mut look = look.clone();
                look.text.text = text.to_owned();
                layout_paragraph(fonts, &self.runs(cell, &look, 1.0), &plain)
            };
            let (first, last) = (part(first), part(last));
            let gap = room - first.width - last.width;
            if gap < -room * 0.1 && !is_merged {
                let hash = measure(fonts, "#", &text_style(&look.style.font)).max(1.0);
                let hashes = part(&"#".repeat((room / hash).clamp(1.0, 250.0) as usize));
                place(&hashes, rect.x + PAD, rect, align.vertical, false, out);
                return;
            }
            let clips = gap < -1.0;
            place(&first, rect.x + PAD, rect, align.vertical, clips, out);
            let x = rect.x + rect.w - PAD - last.width;
            place(&last, x, rect, align.vertical, clips, out);
            let one = part(&fill.to_string()).width;
            if fill != ' ' && one > 0.1 && gap > one {
                let filler = part(&fill.to_string().repeat((gap / one).min(500.0) as usize));
                place(
                    &filler,
                    rect.x + PAD + first.width,
                    rect,
                    align.vertical,
                    false,
                    out,
                );
            }
            return;
        }
        if side == HAlign::Fill {
            let count = (room / layout.width.max(1.0)).floor().clamp(1.0, 500.0) as usize;
            let mut look = look.clone();
            look.text.text = look.text.text.repeat(count);
            let layout = layout_paragraph(fonts, &self.runs(cell, &look, 1.0), &plain);
            place(&layout, rect.x + PAD, rect, align.vertical, true, out);
            return;
        }

        // Text runs over empty cells next to it, and stops at the first one with content.
        let (mut left, mut right) = (rect.x, rect.x + rect.w);
        if side == HAlign::CenterAcross {
            let mut next = col + 1;
            while next - col < MAX_OVERFLOW
                && next < MAX_COLS
                && self.is_free(row, next, merged)
                && self
                    .looks
                    .book
                    .style(self.sheet().style_at(row, next))
                    .align
                    .horizontal
                    == HAlign::CenterAcross
            {
                right += self.sheet().column_points(next);
                next += 1;
            }
        }
        let width = layout.width;
        let x = match side {
            HAlign::Right => right - PAD - indent - width,
            HAlign::Center | HAlign::CenterAcross => (left + right - width) / 2.0,
            _ => left + PAD + indent,
        };
        if can_overflow(cell, look) && !is_merged {
            let mut next = col + 1;
            while x + width > right - PAD
                && right < room_right
                && next - col < MAX_OVERFLOW
                && next < MAX_COLS
                && self.is_free(row, next, merged)
            {
                right += self.sheet().column_points(next);
                next += 1;
            }
            let mut next = col;
            while x < left + PAD
                && next > 0
                && col - next < MAX_OVERFLOW
                && self.is_free(row, next - 1, merged)
            {
                next -= 1;
                left -= self.sheet().column_points(next);
            }
        }
        let clips = x < left - 0.5 || x + width > right + 0.5;
        let room = Rect::new(left, rect.y, right - left, rect.h);
        if room.w > rect.w {
            // The lines between the cells it runs over are not drawn.
            let (from, to) = ((x - PAD).max(left), (x + width + PAD).min(right));
            covers.push(Rect::new(from, rect.y, to - from, rect.h));
        }
        place(&layout, x, room, align.vertical, clips, out);
    }

    fn turned(&self, cell: &Cell, look: &CellLook, rect: Rect, side: HAlign, out: &mut Vec<Op>) {
        let fonts = FontBook::shared();
        let align = look.style.align;
        if align.rotation == 255 {
            // Letters on top of each other.
            let mut look = look.clone();
            let letters: Vec<String> = look.text.text.chars().map(String::from).collect();
            look.text.text = letters.join("\n");
            look.style.align.wrap = true;
            let plain = Cell {
                value: Value::text(""),
                ..Cell::default()
            };
            let options = ParagraphOptions {
                width: rect.w,
                align: Align::Center,
                ..ParagraphOptions::default()
            };
            let layout = layout_paragraph(fonts, &self.runs(&plain, &look, 1.0), &options);
            place(
                &layout,
                rect.x,
                rect,
                align.vertical,
                layout.height > rect.h,
                out,
            );
            return;
        }
        let mut options = ParagraphOptions::default();
        let angle = f32::from(align.rotation);
        let (sin, cos) = angle.to_radians().sin_cos();
        if align.wrap && angle.abs() == 90.0 {
            options.width = (rect.h - PAD * 2.0).max(1.0);
        }
        let layout = layout_paragraph(fonts, &self.runs(cell, look, 1.0), &options);
        let (w, h) = (layout.width, layout.height);
        let (bw, bh) = (w * cos.abs() + h * sin.abs(), w * sin.abs() + h * cos.abs());
        let x = match side {
            HAlign::Center | HAlign::CenterAcross => rect.x + rect.w / 2.0,
            HAlign::Right => rect.x + rect.w - PAD - bw / 2.0,
            _ => rect.x + PAD + bw / 2.0,
        };
        let y = match align.vertical {
            VAlign::Top => rect.y + PAD + bh / 2.0,
            VAlign::Center => rect.y + rect.h / 2.0,
            VAlign::Bottom => rect.y + rect.h - PAD - bh / 2.0,
        };
        let mut ops = Vec::new();
        layout.draw(-w / 2.0, -h / 2.0, &mut ops);
        let turned = Op::Group {
            transform: Transform::from_translate(x, y).pre_rotate(-angle),
            clip: None,
            opacity: 1.0,
            ops,
        };
        let is_upright = angle.abs() == 90.0;
        if bh > rect.h + 1.0 || (is_upright && bw > rect.w + 1.0) {
            // Slanted headings may lean over the next column.
            let width = if is_upright { rect.w } else { rect.w + bw };
            out.push(clipped(
                Rect::new(rect.x, rect.y, width, rect.h),
                vec![turned],
            ));
        } else {
            out.push(turned);
        }
    }

    fn drawings(
        &mut self,
        area: Area,
        (x0, y0): (f64, f64),
        (width, height): (f32, f32),
        out: &mut Vec<Op>,
    ) {
        let sheet = self.sheet();
        for drawing in &sheet.drawings {
            let (x, y, w, h) = drawing_rect(&self.metrics, &drawing.anchor);
            let rect = Rect::new((x - x0) as f32, (y - y0) as f32, w as f32, h as f32);
            let is_seen =
                rect.x < width && rect.y < height && rect.x + rect.w > 0.0 && rect.y + rect.h > 0.0;
            if !is_seen || rect.w <= 0.0 || rect.h <= 0.0 {
                continue;
            }
            let mut ops = self.drawing(drawing, rect);
            let fits = area_covers((width, height), rect);
            if fits {
                out.append(&mut ops);
            } else if !ops.is_empty() {
                let room = Rect::new(0.0, 0.0, width, height);
                // A drawing may reach beyond the last cells, where the page has room for it.
                let is_last = area.right + 1 >= MAX_COLS || area.bottom + 1 >= MAX_ROWS;
                out.push(if is_last {
                    group(ops)
                } else {
                    clipped(room, ops)
                });
            }
        }
    }

    /// One drawing with its frame at `rect`.
    pub fn drawing(&mut self, drawing: &Drawing, rect: Rect) -> Vec<Op> {
        let sheet = self.sheet();
        let name = || {
            let place =
                crate::sheets::model::cell_name(drawing.anchor.from.row, drawing.anchor.from.col);
            format!("{}!{place}", sheet.name)
        };
        let mut ops = Vec::new();
        match &drawing.kind {
            DrawingKind::Picture { part, crop } => {
                match self.pictures.get(self.package.as_deref_mut(), part) {
                    Some(image) => ops.push(Op::Image {
                        image,
                        rect,
                        crop: crop.map(|[l, t, r, b]| {
                            Rect::new(l, t, (1.0 - l - r).max(0.01), (1.0 - t - b).max(0.01))
                        }),
                        opacity: 1.0,
                    }),
                    None => {
                        self.notes
                            .insert(format!("The picture at {} cannot be drawn.", name()));
                    }
                }
            }
            DrawingKind::Chart(source) => {
                for missing in &source.missing {
                    self.notes
                        .insert(format!("Not drawn at {}: {missing}.", name()));
                }
                let live = chart::resolve(source, self.looks.book);
                chart::draw(&live, &self.looks.book.theme, rect, &mut ops);
            }
            DrawingKind::Shape {
                text,
                fill,
                line,
                ellipse,
                color,
            } => {
                let mut path = PathBuilder::new();
                if let Some(bounds) = tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.w, rect.h) {
                    if *ellipse {
                        path.push_oval(bounds)
                    } else {
                        path.push_rect(bounds)
                    }
                }
                ops.extend(path.finish().map(|path| Op::Path {
                    path,
                    fill: fill.map(|c| Fill::Solid(rgb(c))),
                    even_odd: false,
                    stroke: line.map(|c| Stroke::solid(rgb(c), 1.0)),
                }));
                if !text.trim().is_empty() {
                    let style = TextStyle {
                        family: self.looks.book.theme.minor_font.to_string(),
                        color: color.map_or(Color::BLACK, rgb),
                        ..TextStyle::default()
                    };
                    let options = ParagraphOptions {
                        width: (rect.w - 14.4).max(1.0),
                        ..ParagraphOptions::default()
                    };
                    let runs = [TextRun::new(text.as_str(), style)];
                    let layout = layout_paragraph(FontBook::shared(), &runs, &options);
                    let mut inner = Vec::new();
                    layout.draw(rect.x + 7.2, rect.y + 3.6, &mut inner);
                    ops.push(clipped(rect, inner));
                }
            }
            DrawingKind::Slicer(own) => {
                slicer::draw(own, &self.looks.book.theme, rect, &mut ops);
            }
            DrawingKind::Other(what) => {
                self.notes
                    .insert(format!("Not drawn at {}: {what}.", name()));
            }
        }
        ops
    }
}

fn area_covers((width, height): (f32, f32), r: Rect) -> bool {
    r.x >= -1.0 && r.y >= -1.0 && r.x + r.w <= width + 1.0 && r.y + r.h <= height + 1.0
}

fn group(ops: Vec<Op>) -> Op {
    Op::Group {
        transform: Transform::identity(),
        clip: None,
        opacity: 1.0,
        ops,
    }
}

fn clipped(rect: Rect, ops: Vec<Op>) -> Op {
    Op::Group {
        transform: Transform::identity(),
        clip: path_of(rect),
        opacity: 1.0,
        ops,
    }
}

fn place(
    layout: &ParagraphLayout,
    x: f32,
    rect: Rect,
    vertical: VAlign,
    clips: bool,
    out: &mut Vec<Op>,
) {
    let spare = rect.h - layout.height;
    let y = match vertical {
        VAlign::Top => 0.0,
        VAlign::Center => spare / 2.0,
        VAlign::Bottom => spare,
    };
    // Text that is too tall starts at the top, and the end is cut. One line may touch the edges.
    let y = if layout.lines.len() > 1 {
        y.max(0.0)
    } else {
        y
    };
    if clips || layout.height > rect.h + 2.0 {
        let mut ops = Vec::new();
        layout.draw(x, rect.y + y, &mut ops);
        out.push(clipped(rect, ops));
    } else {
        layout.draw(x, rect.y + y, out);
    }
}

/// A general number with as many digits as fit. `scale` says how much smaller a text has to be to
/// fit. Only the digits before the point are worth making it smaller.
fn shorter_number(value: f64, scale: impl Fn(&str) -> f32) -> Option<String> {
    let rounded = (0..=9).rev().map(|digits| {
        let power = 10f64.powi(digits);
        (numfmt::general((value * power).round() / power), 1.0)
    });
    let whole = (numfmt::general(value.round()), MIN_NUMBER_SCALE);
    let short = (0..=5).rev().map(|digits| {
        let text = format!("{value:.digits$E}").replace('E', "E+");
        (text.replace("+-", "-"), 1.0)
    });
    let is_zero = |text: &str| text == "0" && value != 0.0;
    rounded
        .chain([whole])
        .chain(short)
        .find(|(text, smallest)| !is_zero(text) && scale(text) >= *smallest)
        .map(|(text, _)| text)
}

fn fill_path(path: PathBuilder, color: Color, out: &mut Vec<Op>) {
    out.extend(path.finish().map(|path| Op::Path {
        path,
        fill: Some(Fill::Solid(color)),
        even_odd: false,
        stroke: None,
    }));
}

fn draw_bar(bar: &Bar, rect: Rect, out: &mut Vec<Op>) {
    let width = (rect.w - 2.0).max(0.0);
    let x = rect.x + 1.0 + bar.start * width;
    let area = Rect::new(x, rect.y + 1.0, (bar.end - bar.start) * width, rect.h - 2.0);
    let light = crate::sheets::styles::tint(bar.color, 0.45);
    out.extend(Op::fill_rect(area, rgb(light)));
}

fn draw_icon(icon: &Icon, r: Rect, out: &mut Vec<Op>) {
    let color = rgb(icon.color);
    let gray = Color::rgb(0xC8, 0xC8, 0xC8);
    let (cx, cy, half) = (r.x + r.w / 2.0, r.y + r.h / 2.0, r.w / 2.0);
    let polygon = |points: &[(f32, f32)], color: Color, out: &mut Vec<Op>| {
        let mut path = PathBuilder::new();
        for (i, (x, y)) in points.iter().enumerate() {
            let (x, y) = (cx + x * half, cy + y * half);
            if i == 0 {
                path.move_to(x, y)
            } else {
                path.line_to(x, y)
            }
        }
        path.close();
        fill_path(path, color, out);
    };
    let circle = |color: Color, out: &mut Vec<Op>| {
        let mut path = PathBuilder::new();
        path.push_circle(cx, cy, half * 0.92);
        fill_path(path, color, out);
    };
    let mark = |points: &[(f32, f32)], out: &mut Vec<Op>| {
        for pair in points.windows(2) {
            let at = |p: (f32, f32)| (cx + p.0 * half, cy + p.1 * half);
            out.extend(Op::line(
                at(pair[0]),
                at(pair[1]),
                Stroke::solid(Color::WHITE, half * 0.3),
            ));
        }
    };
    match icon.shape {
        IconShape::Arrow(degrees) => {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let points = [
                (0.95, 0.0),
                (0.1, 0.8),
                (0.1, 0.3),
                (-0.9, 0.3),
                (-0.9, -0.3),
                (0.1, -0.3),
                (0.1, -0.8),
            ];
            let turned = points.map(|(x, y)| (x * cos + y * sin, y * cos - x * sin));
            polygon(&turned, color, out);
        }
        IconShape::Circle => circle(color, out),
        IconShape::Flag => {
            polygon(&[(-0.6, -0.9), (0.8, -0.45), (-0.6, 0.1)], color, out);
            polygon(
                &[(-0.75, -0.95), (-0.55, -0.95), (-0.55, 0.95), (-0.75, 0.95)],
                Color::rgb(0x59, 0x59, 0x59),
                out,
            );
        }
        IconShape::Triangle => polygon(&[(0.0, -0.9), (0.95, 0.8), (-0.95, 0.8)], color, out),
        IconShape::Diamond => polygon(
            &[(0.0, -0.95), (0.95, 0.0), (0.0, 0.95), (-0.95, 0.0)],
            color,
            out,
        ),
        IconShape::Check => {
            circle(color, out);
            mark(&[(-0.45, 0.0), (-0.1, 0.4), (0.5, -0.35)], out);
        }
        IconShape::Exclamation => {
            circle(color, out);
            mark(&[(0.0, -0.6), (0.0, 0.15)], out);
            mark(&[(0.0, 0.32), (0.0, 0.6)], out);
        }
        IconShape::Cross => {
            circle(color, out);
            mark(&[(-0.4, -0.4), (0.4, 0.4)], out);
            mark(&[(-0.4, 0.4), (0.4, -0.4)], out);
        }
        IconShape::Star(part) => {
            let points: Vec<(f32, f32)> = (0..10)
                .map(|i| {
                    let angle = i as f32 * std::f32::consts::PI / 5.0;
                    let size = if i % 2 == 0 { 0.98 } else { 0.42 };
                    (angle.sin() * size, -angle.cos() * size)
                })
                .collect();
            polygon(&points, gray, out);
            let mut star = Vec::new();
            polygon(&points, color, &mut star);
            out.push(clipped(
                Rect::new(r.x, r.y, (r.w * part).max(0.01), r.h),
                star,
            ));
        }
        IconShape::Pie(part) => {
            circle(gray, out);
            let steps = (part * 24.0).round() as usize;
            let mut points = vec![(0.0, 0.0)];
            points.extend((0..=steps).map(|i| {
                let angle = i as f32 * std::f32::consts::TAU / 24.0;
                (angle.sin() * 0.92, -angle.cos() * 0.92)
            }));
            if steps > 0 {
                polygon(&points, color, out);
            }
        }
        IconShape::Bars(filled, count) => {
            let step = 2.0 / f32::from(count.max(1));
            for i in 0..count {
                let left = -1.0 + step * f32::from(i);
                let top = 0.9 - 1.8 * f32::from(i + 1) / f32::from(count);
                let own = if i < filled { color } else { gray };
                polygon(
                    &[
                        (left, top),
                        (left + step * 0.75, top),
                        (left + step * 0.75, 0.9),
                        (left, 0.9),
                    ],
                    own,
                    out,
                );
            }
        }
        IconShape::Boxes(filled) => {
            for (i, (x, y)) in [(-0.9, 0.05), (0.05, 0.05), (-0.9, -0.9), (0.05, -0.9)]
                .into_iter()
                .enumerate()
            {
                let own = if i < usize::from(filled) { color } else { gray };
                polygon(
                    &[(x, y), (x + 0.85, y), (x + 0.85, y + 0.85), (x, y + 0.85)],
                    own,
                    out,
                );
            }
        }
        IconShape::Dash => polygon(
            &[(-0.8, -0.2), (0.8, -0.2), (0.8, 0.2), (-0.8, 0.2)],
            color,
            out,
        ),
    }
}
