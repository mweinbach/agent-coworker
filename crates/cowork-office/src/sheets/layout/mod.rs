//! Draws sheets, as printed pages or as a picture of a range.

mod canvas;
mod chart;
mod grid;
mod shapes;
pub mod slicer;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

pub use canvas::SheetCanvas;
pub use chart::{
    draw as draw_chart, named_colors as chart_colors, resolve as resolve_chart,
    scale_of as chart_scale,
};
use chrono::Local;
pub use grid::{Metrics, drawing_rect};
use grid::{Options, Painter, Pictures};

use super::edit::split_range;
use super::looks::Looks;
use super::model::{
    Area, FileKind, MAX_COLS, MAX_ROWS, PageSetup, Rgb, Sheet, Visibility, Workbook, col_name,
};
use super::package::Package;
use crate::render::fonts::FontBook;
use crate::render::text::{Align, ParagraphOptions, TextRun, TextStyle, layout_paragraph, measure};
use crate::render::{
    Color, LaidOut, LaidOutPage, Op, Page, PageSelection, Path, Rect, Stroke, Transform,
};

/// Pages drawn at once.
const MAX_PAGES: usize = 2_000;
/// The longest side of one picture of a range, before its headings.
const RANGE_WIDTH: f64 = 1100.0;
const RANGE_HEIGHT: f64 = 900.0;
/// A range that is a little too large is made smaller instead of split.
const RANGE_SHRINK: f64 = 0.7;
const HEADER_MARGIN: f32 = 21.6;

fn rgb([r, g, b]: Rgb) -> Color {
    Color::rgb(r, g, b)
}

fn path_of(rect: Rect) -> Option<Path> {
    // An empty clip would let everything through.
    Rect::new(rect.x, rect.y, rect.w.max(0.01), rect.h.max(0.01)).to_path()
}

/// Paper size in points, upright.
fn paper(number: u32) -> (f32, f32) {
    match number {
        3 | 17 => (792.0, 1224.0),
        5 => (612.0, 1008.0),
        6 => (396.0, 612.0),
        7 => (522.0, 756.0),
        8 => (841.9, 1190.6),
        9 | 10 => (595.3, 841.9),
        11 => (419.5, 595.3),
        12 => (728.5, 1031.8),
        13 => (515.9, 728.5),
        _ => (612.0, 792.0),
    }
}

/// The areas of one sheet that a name such as the print area stands for.
fn named_areas(book: &Workbook, sheet: usize, name: &str) -> Vec<Area> {
    let found = book
        .names
        .iter()
        .find(|n| n.sheet == Some(sheet) && n.name.eq_ignore_ascii_case(name));
    let Some(found) = found else {
        return Vec::new();
    };
    let mut quoted = false;
    let parts = found.formula.split(|c: char| {
        quoted ^= c == '\'';
        c == ',' && !quoted
    });
    let area = |part: &str| Area::parse(split_range(part).ok()?.1);
    parts.filter_map(area).take(1_000).collect()
}

/// The area with something to see, including drawings.
fn visible_area(book: &Workbook, sheet: &Sheet, metrics: &Metrics) -> Option<Area> {
    let mut found: Option<Area> = None;
    let mut add = |area: Area| found = Some(found.map_or(area, |f: Area| f.union(area)));
    let shows: Vec<bool> = book
        .styles
        .iter()
        .map(|s| {
            let b = &s.borders;
            let edges = [
                b.left,
                b.right,
                b.top,
                b.bottom,
                b.diagonal_up,
                b.diagonal_down,
            ];
            s.fill.is_some() || edges.iter().any(Option::is_some)
        })
        .collect();
    for (row, data) in sheet.rows.iter() {
        let mut cells = data.cells.iter().filter(|(_, c)| {
            c.has_content() || shows.get(c.style as usize).copied().unwrap_or(false)
        });
        if let Some(first) = cells.next() {
            let last = cells.next_back().unwrap_or(first);
            add(Area::new((row, first.0), (row, last.0)));
        }
    }
    for table in &sheet.tables {
        add(table.area);
    }
    for drawing in &sheet.drawings {
        let (x, y, w, h) = drawing_rect(metrics, &drawing.anchor);
        let from = (metrics.row_at(y), metrics.col_at(x));
        let to = (metrics.row_at(y + h - 0.01), metrics.col_at(x + w - 0.01));
        if w > 0.0 && h > 0.0 && to.0 < MAX_ROWS && to.1 < MAX_COLS {
            add(Area::new(from, to));
        }
    }
    let mut found = found?;
    for merge in &sheet.merges {
        if merge.intersect(found).is_some() {
            found = found.union(*merge);
        }
    }
    Some(found)
}

/// Cuts rows or columns into pages. `edge` is where each one starts.
fn split(
    edge: impl Fn(u32) -> f64,
    (first, last): (u32, u32),
    room: impl Fn(u32) -> f64,
    breaks: &[u32],
) -> Vec<(u32, u32)> {
    let mut pages = Vec::new();
    let mut start = first;
    while start <= last {
        let limit = edge(start) + room(start) + 0.01;
        // The number of whole ones that fit, but at least one.
        let (mut low, mut high) = (start, last);
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if edge(middle + 1) <= limit {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        let at = breaks.partition_point(|b| *b <= start);
        let end = breaks.get(at).map_or(low, |b| low.min(b - 1));
        // Hidden ones do not make a page.
        if edge(end + 1) > edge(start) {
            pages.push((start, end));
        }
        start = end + 1;
    }
    pages
}

/// One printed page.
struct PlannedPage {
    sheet: usize,
    area: Area,
    /// Rows and columns repeated on every page, when this one is after them.
    title_rows: Option<(u32, u32)>,
    title_cols: Option<(u32, u32)>,
    scale: f64,
    number: usize,
}

struct Paper {
    width: f32,
    height: f32,
    margins: [f32; 4],
}

impl Paper {
    fn new(page: &PageSetup) -> Self {
        let (w, h) = paper(page.paper);
        let (width, height) = if page.landscape { (h, w) } else { (w, h) };
        let mut margins = page.margins.map(|m| m * 72.0);
        if margins[0] + margins[1] > width - 36.0 {
            (margins[0], margins[1]) = (18.0, 18.0);
        }
        if margins[2] + margins[3] > height - 36.0 {
            (margins[2], margins[3]) = (18.0, 18.0);
        }
        Self {
            width,
            height,
            margins,
        }
    }

    fn room(&self) -> (f64, f64) {
        let [left, right, top, bottom] = self.margins;
        (
            f64::from(self.width - left - right),
            f64::from(self.height - top - bottom),
        )
    }
}

/// Width of the row numbers and height of the column letters.
fn heading_size(last_row: u32) -> (f64, f64) {
    (
        (last_row + 1).to_string().len().max(2) as f64 * 6.0 + 8.0,
        15.0,
    )
}

fn plan(book: &Workbook, index: usize, metrics: &Metrics) -> Vec<PlannedPage> {
    let sheet = &book.sheets[index];
    let setup = &sheet.page;
    let visible = visible_area(book, sheet, metrics);
    let mut areas = named_areas(book, index, "_xlnm.Print_Area");
    // A print area of whole rows or columns ends where the content does.
    for area in &mut areas {
        if (area.is_all_cols() || area.is_all_rows())
            && let Some(part) = visible.and_then(|v| v.intersect(*area))
        {
            *area = part;
        }
    }
    if areas.is_empty() {
        areas.extend(visible);
    }
    let titles = named_areas(book, index, "_xlnm.Print_Titles");
    let title_rows = titles
        .iter()
        .find(|t| t.is_all_cols())
        .map(|t| (t.top, t.bottom));
    let title_cols = titles
        .iter()
        .find(|t| t.is_all_rows())
        .map(|t| (t.left, t.right));
    let (room_x, room_y) = Paper::new(setup).room();
    let mut pages: Vec<PlannedPage> = Vec::new();

    let cut = |area: Area, scale: f64, breaks: bool| {
        let (row_breaks, col_breaks): (&[u32], &[u32]) = if breaks {
            (&setup.row_breaks, &setup.col_breaks)
        } else {
            (&[], &[])
        };
        let headings = if setup.headings {
            heading_size(area.bottom)
        } else {
            (0.0, 0.0)
        };
        let room = |total: f64,
                    headings: f64,
                    title: Option<(u32, u32)>,
                    edge: &dyn Fn(u32) -> f64,
                    start: u32| {
            let title = title
                .filter(|t| start > t.1)
                .map_or(0.0, |t| edge(t.1 + 1) - edge(t.0));
            let room = total / scale - headings - title;
            if room < 36.0 { total / scale } else { room }
        };
        let x = |c: u32| metrics.x(c);
        let y = |r: u32| metrics.y(r);
        let cols = split(
            x,
            (area.left, area.right),
            |c| room(room_x, headings.0, title_cols, &x, c),
            col_breaks,
        );
        let rows = split(
            y,
            (area.top, area.bottom),
            |r| room(room_y, headings.1, title_rows, &y, r),
            row_breaks,
        );
        (rows, cols)
    };
    for area in areas {
        let mut percent = f64::from(setup.scale);
        if let Some((wide, tall)) = setup.fit {
            let fits = |percent: u32| {
                let (rows, cols) = cut(area, f64::from(percent) / 100.0, false);
                (wide == 0 || cols.len() <= wide as usize)
                    && (tall == 0 || rows.len() <= tall as usize)
            };
            // The largest size that fits, down to a tenth.
            let (mut low, mut high) = (10u32, 100u32);
            while low < high {
                let middle = (low + high).div_ceil(2);
                if fits(middle) {
                    low = middle
                } else {
                    high = middle - 1
                }
            }
            percent = f64::from(low);
        }
        let scale = percent / 100.0;
        let (rows, cols) = cut(area, scale, setup.fit.is_none());
        let mut add = |r: &(u32, u32), c: &(u32, u32)| {
            pages.push(PlannedPage {
                sheet: index,
                area: Area::new((r.0, c.0), (r.1, c.1)),
                title_rows: title_rows.filter(|t| r.0 > t.1),
                title_cols: title_cols.filter(|t| c.0 > t.1),
                scale,
                number: 0,
            });
        };
        if setup.over_then_down {
            rows.iter()
                .for_each(|r| cols.iter().for_each(|c| add(r, c)));
        } else {
            cols.iter()
                .for_each(|c| rows.iter().for_each(|r| add(r, c)));
        }
    }
    pages
}

/// The file around the workbook, for its pictures.
fn package_of<'a>(bytes: &'a [u8], book: &Workbook) -> Result<Option<Package<'a>>, String> {
    (book.kind == FileKind::Xlsx)
        .then(|| Package::open(bytes))
        .transpose()
}

/// Lays out the selected pages as they would be printed.
pub fn pages(bytes: &[u8], file_name: &str, selection: PageSelection) -> Result<LaidOut, String> {
    let (bytes, lost) = super::older::modern(bytes, file_name)?;
    let book = super::read(&bytes, file_name)?;
    let mut package = package_of(&bytes, &book)?;
    let mut notes: BTreeSet<String> = book.notes.iter().cloned().chain(lost).collect();
    let hidden = book
        .sheets
        .iter()
        .filter(|s| s.visibility != Visibility::Visible)
        .count();
    if hidden > 0 {
        notes.insert(format!("{hidden} hidden sheet(s) are not drawn."));
    }
    let mut planned = Vec::new();
    for (index, sheet) in book.sheets.iter().enumerate() {
        if sheet.visibility == Visibility::Visible {
            let metrics = Metrics::new(&book, sheet);
            let mut pages = plan(&book, index, &metrics);
            pages
                .iter_mut()
                .enumerate()
                .for_each(|(i, p)| p.number = i + 1);
            planned.append(&mut pages);
        }
    }
    let total = planned.len().max(1);
    let mut out = LaidOut {
        pages: Vec::new(),
        total,
        notes: Vec::new(),
    };
    if planned.is_empty() {
        notes.insert("The workbook has nothing to draw.".into());
        if selection.contains(0) {
            out.pages.push(LaidOutPage {
                index: 0,
                label: "Empty workbook".into(),
                page: Page::new(612.0, 792.0),
            });
        }
    }
    let mut pictures = Pictures::default();
    let mut selected = planned
        .iter()
        .enumerate()
        .filter(|p| selection.contains(p.0))
        .peekable();
    while let Some((_, first)) = selected.peek() {
        let sheet = first.sheet;
        let looks = Looks::new(&book, sheet);
        notes.extend(looks.notes().iter().cloned());
        let mut painter = Painter {
            metrics: Metrics::new(&book, looks.sheet).into(),
            looks,
            package: package.as_mut(),
            pictures: &mut pictures,
            notes: &mut notes,
        };
        while let Some((index, planned)) = selected.next_if(|p| p.1.sheet == sheet) {
            if out.pages.len() >= MAX_PAGES {
                break;
            }
            let name = &book.sheets[sheet].name;
            out.pages.push(LaidOutPage {
                index,
                label: format!("{name}, page {} ({})", planned.number, planned.area),
                page: draw_page(&mut painter, planned, (index + 1, total), file_name),
            });
        }
        if out.pages.len() >= MAX_PAGES {
            if selected.next().is_some() {
                notes.insert(format!("Only {MAX_PAGES} pages are drawn at once."));
            }
            break;
        }
    }
    out.notes = notes.into_iter().collect();
    Ok(out)
}

fn moved(x: f64, y: f64, clip: Option<Rect>, ops: Vec<Op>) -> Op {
    Op::Group {
        transform: Transform::from_translate(x as f32, y as f32),
        clip: clip.and_then(path_of),
        opacity: 1.0,
        ops,
    }
}

fn draw_page(
    painter: &mut Painter<'_, '_>,
    planned: &PlannedPage,
    number: (usize, usize),
    file_name: &str,
) -> Page {
    let setup = &painter.looks.sheet.page;
    let paper = Paper::new(setup);
    let (room_x, _) = paper.room();
    let options = Options {
        gridlines: setup.gridlines,
        comments: false,
        pixel: None,
    };
    let area = planned.area;
    let mut ops = Vec::new();
    let columns = planned
        .title_cols
        .into_iter()
        .chain([(area.left, area.right)]);
    let columns: Vec<(u32, u32)> = columns.collect();
    let rows: Vec<(u32, u32)> = planned
        .title_rows
        .into_iter()
        .chain([(area.top, area.bottom)])
        .collect();
    let (mut width, _) = draw_parts(painter, &rows, &columns, options, setup.headings, &mut ops);
    width *= planned.scale;
    let mut page = Page::new(paper.width, paper.height);
    let mut left = paper.margins[0];
    if setup.center_horizontally && width < room_x {
        left += ((room_x - width) / 2.0) as f32;
    }
    let scale = planned.scale as f32;
    page.ops.push(Op::Group {
        transform: Transform::from_translate(left, paper.margins[2]).pre_scale(scale, scale),
        clip: None,
        opacity: 1.0,
        ops,
    });
    let sheet = &painter.looks.sheet.name;
    for (text, is_header) in [(&setup.header, true), (&setup.footer, false)] {
        if !text.is_empty() {
            draw_margin_text(
                text,
                is_header,
                &paper,
                sheet,
                number,
                file_name,
                &mut page.ops,
            );
        }
    }
    page
}

/// Draws blocks of rows and columns next to each other, and returns their size.
fn draw_parts(
    painter: &mut Painter<'_, '_>,
    rows: &[(u32, u32)],
    columns: &[(u32, u32)],
    options: Options,
    headings: bool,
    out: &mut Vec<Op>,
) -> (f64, f64) {
    let last_row = rows.last().map_or(0, |r| r.1);
    let (left, top) = if headings {
        heading_size(last_row)
    } else {
        (0.0, 0.0)
    };
    let mut y = top;
    let mut width = left;
    for (i, r) in rows.iter().enumerate() {
        let height = painter.metrics.y(r.1 + 1) - painter.metrics.y(r.0);
        let mut x = left;
        for c in columns {
            let own = painter.metrics.x(c.1 + 1) - painter.metrics.x(c.0);
            let mut ops = Vec::new();
            painter.draw(Area::new((r.0, c.0), (r.1, c.1)), options, &mut ops);
            // Borders on the outside lie half beyond the cells.
            let clip = Rect::new(-1.5, -1.5, own as f32 + 3.0, height as f32 + 3.0);
            out.push(moved(x, y, Some(clip), ops));
            if headings && i == 0 {
                draw_headings(&painter.metrics, true, *c, x, top, out);
            }
            x += own;
        }
        width = x;
        if headings {
            draw_headings(&painter.metrics, false, *r, y, left, out);
        }
        y += height;
    }
    if headings {
        let corner = Rect::new(0.0, 0.0, left as f32, top as f32);
        out.extend(Op::fill_rect(corner, HEADING));
    }
    (width, y)
}

const HEADING: Color = Color::rgb(0xF0, 0xF0, 0xF0);

/// The letters above columns, or the numbers next to rows. `depth` is the size of the strip.
fn draw_headings(
    metrics: &Metrics,
    across: bool,
    (first, last): (u32, u32),
    start: f64,
    depth: f64,
    out: &mut Vec<Op>,
) {
    let edge = |i: u32| if across { metrics.x(i) } else { metrics.y(i) };
    let origin = edge(first);
    let length = (edge(last + 1) - origin) as f32;
    let (start, depth) = (start as f32, depth as f32);
    let strip = if across {
        Rect::new(start, 0.0, length, depth)
    } else {
        Rect::new(0.0, start, depth, length)
    };
    out.extend(Op::fill_rect(strip, HEADING));
    let line = || Stroke::solid(Color::rgb(0xC6, 0xC6, 0xC6), 0.5);
    let style = TextStyle {
        size: 8.0,
        color: Color::rgb(0x50, 0x50, 0x50),
        ..TextStyle::default()
    };
    for i in first..=last {
        let (from, to) = (
            (edge(i) - origin) as f32 + start,
            (edge(i + 1) - origin) as f32 + start,
        );
        if to - from <= 0.0 {
            continue;
        }
        let text = if across {
            col_name(i)
        } else {
            (i + 1).to_string()
        };
        let layout = layout_paragraph(
            FontBook::shared(),
            &[TextRun::new(text, style.clone())],
            &ParagraphOptions::default(),
        );
        let middle = (from + to) / 2.0;
        let (x, y) = if across {
            (middle, depth / 2.0)
        } else {
            (depth / 2.0, middle)
        };
        if (if across {
            layout.width
        } else {
            layout.height * 0.7
        }) <= to - from
        {
            layout.draw(x - layout.width / 2.0, y - layout.height / 2.0, out);
        }
        out.extend(if across {
            Op::line((to, 0.0), (to, depth), line())
        } else {
            Op::line((0.0, to), (depth, to), line())
        });
    }
    out.extend(if across {
        Op::line((start, depth), (start + length, depth), line())
    } else {
        Op::line((depth, start), (depth, start + length), line())
    });
}

/// Draws a header or footer, whose text has codes such as `&C` for its middle part.
fn draw_margin_text(
    text: &str,
    is_header: bool,
    paper: &Paper,
    sheet: &str,
    (page, pages): (usize, usize),
    file_name: &str,
    out: &mut Vec<Op>,
) {
    let base = TextStyle {
        family: "Calibri".into(),
        ..TextStyle::default()
    };
    // Left, middle, right.
    let mut parts: [Vec<TextRun>; 3] = Default::default();
    let mut part = 1;
    let mut style = base.clone();
    let mut chars = text.chars().peekable();
    let mut run = String::new();
    while let Some(c) = chars.next() {
        if c != '&' {
            run.push(c);
            continue;
        }
        let Some(code) = chars.next() else { break };
        let insert = match code {
            '&' => Some("&".to_owned()),
            'P' => Some(page.to_string()),
            'N' => Some(pages.to_string()),
            'D' => Some(Local::now().format("%-m/%-d/%Y").to_string()),
            'T' => Some(Local::now().format("%-I:%M %p").to_string()),
            'A' => Some(sheet.to_owned()),
            'F' => Some(
                file_name
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(file_name)
                    .to_owned(),
            ),
            _ => None,
        };
        if let Some(insert) = insert {
            run.push_str(&insert);
            continue;
        }
        if !run.is_empty() {
            parts[part].push(TextRun::new(std::mem::take(&mut run), style.clone()));
        }
        match code {
            'L' | 'C' | 'R' => {
                part = "LCR".find(code).unwrap_or(1);
                style = base.clone();
            }
            'B' => style.bold = !style.bold,
            'I' => style.italic = !style.italic,
            'U' | 'E' => style.underline = !style.underline,
            'S' => style.strike = !style.strike,
            '"' => {
                let font: String = chars.by_ref().take_while(|c| *c != '"').collect();
                let (family, look) = font.split_once(',').unwrap_or((&font, ""));
                if family != "-" {
                    style.family = family.to_owned();
                }
                style.bold = look.contains("Bold");
                style.italic = look.contains("Italic");
            }
            'K' => {
                let hex: String = std::iter::from_fn(|| chars.next_if(char::is_ascii_hexdigit))
                    .take(6)
                    .collect();
                style.color = Color::from_hex(&hex).unwrap_or(style.color);
            }
            '0'..='9' => {
                let mut digits = String::from(code);
                while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                    digits.push(digit);
                }
                style.size = digits.parse::<f32>().unwrap_or(11.0).clamp(1.0, 100.0);
            }
            _ => {}
        }
    }
    if !run.is_empty() {
        parts[part].push(TextRun::new(run, style));
    }
    for (runs, align) in parts.iter().zip([Align::Left, Align::Center, Align::Right]) {
        if runs.is_empty() {
            continue;
        }
        let options = ParagraphOptions {
            width: paper.width - paper.margins[0] - paper.margins[1],
            align,
            ..ParagraphOptions::default()
        };
        let layout = layout_paragraph(FontBook::shared(), runs, &options);
        let y = if is_header {
            HEADER_MARGIN
        } else {
            paper.height - HEADER_MARGIN - layout.height
        };
        layout.draw(paper.margins[0], y, out);
    }
}

/// Lays out part of a sheet as it looks on screen, with column letters and row numbers. A large
/// area is split into several pictures.
pub fn range(
    bytes: &[u8],
    file_name: &str,
    sheet: Option<&str>,
    area: Option<Area>,
    selection: PageSelection,
) -> Result<LaidOut, String> {
    let book = super::read(bytes, file_name)?;
    let index = match sheet {
        Some(name) => book.sheet_index(name).ok_or_else(|| {
            super::edit::unknown_sheet(name, book.sheets.iter().map(|s| s.name.as_str()))
        })?,
        None => book.active.min(book.sheets.len() - 1),
    };
    let mut package = package_of(bytes, &book)?;
    let mut notes: BTreeSet<String> = book.notes.iter().cloned().collect();
    let looks = Looks::new(&book, index);
    let metrics = Metrics::new(&book, looks.sheet);
    let sheet = looks.sheet;
    let visible = visible_area(&book, sheet, &metrics).unwrap_or(Area::new((0, 0), (19, 9)));
    let area = match area {
        // Whole rows and columns end where the content does, and other areas soon after it.
        Some(area) if area.is_all_rows() || area.is_all_cols() => area
            .intersect(visible)
            .ok_or("That part of the sheet is empty.")?,
        Some(area) => Area {
            bottom: area.bottom.min(visible.bottom.max(area.top) + 40),
            right: area.right.min(visible.right.max(area.left) + 20),
            ..area
        },
        None => visible,
    };
    let (width, height) = (
        metrics.x(area.right + 1) - metrics.x(area.left),
        metrics.y(area.bottom + 1) - metrics.y(area.top),
    );
    if width <= 0.0 || height <= 0.0 {
        return Err("Every row or column in that range is hidden.".into());
    }
    let fits = |size: f64, room: f64| {
        if size > room && size * RANGE_SHRINK <= room {
            room / size
        } else {
            1.0
        }
    };
    let scale = fits(width, RANGE_WIDTH).min(fits(height, RANGE_HEIGHT));
    let cols = split(
        |c| metrics.x(c),
        (area.left, area.right),
        |_| RANGE_WIDTH / scale,
        &[],
    );
    let rows = split(
        |r| metrics.y(r),
        (area.top, area.bottom),
        |_| RANGE_HEIGHT / scale,
        &[],
    );
    let tiles: Vec<Area> = rows
        .iter()
        .flat_map(|r| cols.iter().map(|c| Area::new((r.0, c.0), (r.1, c.1))))
        .collect();
    notes.extend(looks.notes().iter().cloned());
    let options = Options {
        gridlines: !sheet.hide_gridlines,
        comments: true,
        pixel: None,
    };
    let mut pictures = Pictures::default();
    let mut painter = Painter {
        looks,
        metrics: metrics.into(),
        package: package.as_mut(),
        pictures: &mut pictures,
        notes: &mut notes,
    };
    let mut pages = Vec::new();
    let chosen = tiles.iter().enumerate().filter(|t| selection.contains(t.0));
    for (index, tile) in chosen.take(MAX_PAGES) {
        let mut ops = Vec::new();
        let rows = [(tile.top, tile.bottom)];
        let columns = [(tile.left, tile.right)];
        let (width, height) = draw_parts(&mut painter, &rows, &columns, options, true, &mut ops);
        let edge = 2.0;
        let mut page = Page::new(
            (width * scale) as f32 + edge,
            (height * scale) as f32 + edge,
        );
        page.ops.push(Op::Group {
            transform: Transform::from_scale(scale as f32, scale as f32),
            clip: None,
            opacity: 1.0,
            ops,
        });
        pages.push(LaidOutPage {
            index,
            label: format!("{}!{tile}", sheet.name),
            page,
        });
    }
    Ok(LaidOut {
        pages,
        total: tiles.len(),
        notes: notes.into_iter().collect(),
    })
}

/// The width of text in a cell's font, for editors that draw the grid themselves.
pub fn text_width(text: &str, font: &super::model::Font) -> f32 {
    measure(FontBook::shared(), text, &super::measure::text_style(font))
}
