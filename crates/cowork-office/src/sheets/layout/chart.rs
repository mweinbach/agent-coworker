//! Draws charts.

use super::path_of;
use crate::render::fonts::FontBook;
use crate::render::text::{Align, ParagraphOptions, TextRun, TextStyle, layout_paragraph, measure};
use crate::render::{Color, Fill, Op, PathBuilder, Rect, Stroke, Transform};
use crate::sheets::charts::{Axis, Chart, LegendPlace, Plot, PlotKind, Series, Stacking};
use crate::sheets::edit::split_range;
use crate::sheets::model::{Area, Rgb, Theme, Value, Workbook};
use crate::sheets::numfmt;
use crate::sheets::styles::tint;

const TEXT: Color = Color::rgb(0x59, 0x59, 0x59);
const GRID: Color = Color::rgb(0xD9, 0xD9, 0xD9);
const AXIS: Color = Color::rgb(0xBF, 0xBF, 0xBF);
const LABEL_SIZE: f32 = 9.0;
const MAX_POINTS: u64 = 20_000;
const MAX_TICKS: usize = 40;

fn color([r, g, b]: Rgb) -> Color {
    Color::rgb(r, g, b)
}

/// A text color that can be read on a fill.
fn on(fill: Color) -> Color {
    let light = u32::from(fill.r) * 3 + u32::from(fill.g) * 6 + u32::from(fill.b);
    if light < 1500 {
        Color::WHITE
    } else {
        Color::rgb(0x26, 0x26, 0x26)
    }
}

fn series_color(theme: &Theme, index: usize) -> Rgb {
    let base = theme.colors[4 + index % 6];
    match index / 6 % 3 {
        0 => base,
        1 => tint(base, -0.4),
        _ => tint(base, 0.4),
    }
}

/// The cells a chart's reference names, in order.
fn cells_of<'a>(
    book: &'a Workbook,
    reference: &str,
) -> Option<(&'a crate::sheets::model::Sheet, Area)> {
    let (sheet, address) = split_range(reference).ok()?;
    let sheet = &book.sheets[book.sheet_index(&sheet?)?];
    let area = Area::parse(address)?;
    // Whole columns only count as far as they are used.
    let area = if area.cells() > MAX_POINTS {
        area.intersect(sheet.used_area()?)?
    } else {
        area
    };
    (area.cells() <= MAX_POINTS).then_some((sheet, area))
}

fn texts(book: &Workbook, reference: &str) -> Option<Vec<String>> {
    let (sheet, area) = cells_of(book, reference)?;
    let cells =
        (area.top..=area.bottom).flat_map(|r| (area.left..=area.right).map(move |c| (r, c)));
    let text = |(r, c)| {
        sheet
            .cell(r, c)
            .map(|c| book.shown(c).text)
            .unwrap_or_default()
    };
    Some(cells.map(text).collect())
}

fn values(book: &Workbook, reference: &str) -> Option<(Vec<Option<f64>>, String)> {
    let (sheet, area) = cells_of(book, reference)?;
    let mut out = Vec::new();
    for row in area.top..=area.bottom {
        if sheet.rows.get(row).is_some_and(|r| r.hidden) {
            continue;
        }
        for col in area.left..=area.right {
            out.push(sheet.cell(row, col).and_then(|c| c.value.as_number()));
        }
    }
    let format = book
        .style(sheet.style_at(area.top, area.left))
        .number_format
        .to_string();
    Some((out, format))
}

/// The chart with the values its cells have now. The stored ones stay where a reference cannot be
/// followed.
pub fn resolve(chart: &Chart, book: &Workbook) -> Chart {
    let mut chart = chart.clone();
    for series in chart.plots.iter_mut().flat_map(|p| &mut p.series) {
        if let Some(names) = series.name_ref.as_deref().and_then(|r| texts(book, r)) {
            series.name = names.join(" ").trim().to_owned();
        }
        if let Some((values, format)) = series.values_ref.as_deref().and_then(|r| values(book, r)) {
            series.values = values;
            if series.format.is_empty() {
                series.format = format;
            }
        }
        if let Some(reference) = series.categories_ref.as_deref() {
            if let Some(names) = texts(book, reference) {
                // Labels in several columns are shown by the innermost one.
                let columns = cells_of(book, reference).map_or(1, |c| c.1.cols() as usize);
                let rows = names.len() / columns.max(1);
                series.categories = if columns > 1 && rows == series.values.len() {
                    names
                        .chunks(columns)
                        .map(|c| c[columns - 1].clone())
                        .collect()
                } else {
                    names
                };
            }
            if let Some((xs, _)) = values(book, reference) {
                series.xs = xs;
            }
        }
    }
    chart
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Start,
    Middle,
    End,
}

struct Painter<'a> {
    fonts: &'static FontBook,
    theme: &'a Theme,
    out: &'a mut Vec<Op>,
}

/// The values along one axis.
struct Scale {
    min: f64,
    max: f64,
    step: f64,
    /// The base of a scale with even factors. Its limits and steps are powers of it then.
    log: Option<f64>,
    format: String,
}

impl Scale {
    fn new(
        axis: &Axis,
        low: f64,
        high: f64,
        starts_at_zero: bool,
        room: f32,
        format: &str,
    ) -> Self {
        let (mut low, mut high) = if low <= high { (low, high) } else { (0.0, 1.0) };
        if starts_at_zero || (high > 0.0 && low > 0.0 && (high - low) / high > 1.0 / 6.0) {
            low = low.min(0.0);
        }
        if starts_at_zero || (high < 0.0 && (high - low) / low.abs() > 1.0 / 6.0) {
            high = high.max(0.0);
        }
        if high - low <= f64::EPSILON * high.abs() {
            high = low + low.abs().max(1.0);
        }
        let own_format = if axis.format.is_empty() {
            format
        } else {
            &axis.format
        };
        // Zero and less have no place among factors.
        if let Some(base) = axis.log.filter(|_| high > 0.0) {
            let power = |v: f64| v.log(base);
            let least = axis.min.filter(|v| *v > 0.0);
            let least = least.unwrap_or(if low > 0.0 { low.min(1.0) } else { 1.0 });
            let min = (power(least) + 1e-9).floor();
            let max = (power(axis.max.filter(|v| *v > 0.0).unwrap_or(high)) - 1e-9).ceil();
            return Self {
                min,
                max: max.max(min + 1.0),
                step: 1.0,
                log: Some(base),
                format: own_format.to_owned(),
            };
        }
        let low = axis.min.unwrap_or(low);
        let high = axis.max.unwrap_or(high).max(low + f64::MIN_POSITIVE);
        let count = f64::from((room / 28.0).clamp(2.0, 10.0));
        let raw = ((high - low) * 1.05 / count).max(1e-300);
        let power = 10f64.powf(raw.log10().floor());
        let step = [1.0, 2.0, 5.0, 10.0]
            .into_iter()
            .find(|s| s * power >= raw)
            .unwrap_or(10.0)
            * power;
        // More marks than can be told apart are not drawn.
        let own = axis
            .step
            .filter(|s| (high - low) / s <= MAX_TICKS as f64 - 3.0);
        let step = own.unwrap_or(step);
        let room = (high - low) * 0.05;
        let min = axis.min.unwrap_or_else(|| {
            let edge = if low < 0.0 || !starts_at_zero && low != 0.0 {
                low - room
            } else {
                low
            };
            (edge / step).floor() * step
        });
        let max = axis.max.unwrap_or_else(|| {
            let edge = if high > 0.0 { high + room } else { high };
            (edge / step).ceil() * step
        });
        Self {
            min,
            max: if max > min { max } else { min + step },
            step,
            log: None,
            format: own_format.to_owned(),
        }
    }

    fn part(&self, value: f64) -> f32 {
        let value = match self.log {
            Some(_) if value <= 0.0 => self.min,
            Some(base) => value.log(base),
            None => value,
        };
        ((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0) as f32
    }

    fn ticks(&self) -> Vec<f64> {
        let first = (self.min / self.step - 1e-9).ceil();
        (0..MAX_TICKS)
            .map(|i| (first + i as f64) * self.step)
            .take_while(|v| *v <= self.max + self.step * 1e-6)
            .map(|v| self.log.map_or(v, |base| base.powf(v)))
            .collect()
    }

    fn label(&self, value: f64) -> String {
        // Rounds away what adding steps leaves behind.
        let value = if self.log.is_none() && value.abs() < self.step * 1e-6 {
            0.0
        } else {
            value
        };
        show(value, &self.format)
    }
}

fn show(value: f64, format: &str) -> String {
    let format = if format.is_empty() { "General" } else { format };
    let value = numfmt::general(value).parse().unwrap_or(value);
    numfmt::format_value(format, &Value::Number(value), false)
        .text
        .trim()
        .to_owned()
}

/// Lowest and highest value of plots on one axis, with stacked values added up.
fn extent<'a>(plots: impl Iterator<Item = &'a Plot>) -> (f64, f64, bool) {
    let (mut low, mut high, mut starts_at_zero) = (f64::INFINITY, f64::NEG_INFINITY, false);
    for plot in plots {
        starts_at_zero |= !matches!(
            plot.kind,
            PlotKind::Line(Stacking::None) | PlotKind::Scatter(_)
        );
        match stacking(plot.kind) {
            Stacking::None => {
                for v in plot.series.iter().flat_map(|s| s.values.iter().flatten()) {
                    low = low.min(*v);
                    high = high.max(*v);
                }
            }
            Stacking::Stacked => {
                for i in 0..points(plot) {
                    let at = |s: &Series| s.values.get(i).copied().flatten().unwrap_or(0.0);
                    let up: f64 = plot.series.iter().map(at).filter(|v| *v > 0.0).sum();
                    let down: f64 = plot.series.iter().map(at).filter(|v| *v < 0.0).sum();
                    low = low.min(down);
                    high = high.max(up);
                }
            }
            Stacking::Percent => {
                let is_negative = |s: &Series| s.values.iter().flatten().any(|v| *v < 0.0);
                low = low.min(if plot.series.iter().any(is_negative) {
                    -1.0
                } else {
                    0.0
                });
                high = high.max(1.0);
            }
        }
    }
    (low, high, starts_at_zero)
}

fn stacking(kind: PlotKind) -> Stacking {
    match kind {
        PlotKind::Column(s) | PlotKind::Bar(s) | PlotKind::Line(s) | PlotKind::Area(s) => s,
        PlotKind::Pie(_) | PlotKind::Scatter(_) => Stacking::None,
    }
}

fn points(plot: &Plot) -> usize {
    plot.series
        .iter()
        .map(|s| s.values.len())
        .max()
        .unwrap_or(0)
}

/// Where each point of each series starts and ends.
fn spans(plot: &Plot) -> Vec<Vec<Option<(f64, f64)>>> {
    let count = points(plot);
    let how = stacking(plot.kind);
    let mut up = vec![0.0; count];
    let mut down = vec![0.0; count];
    let totals: Vec<f64> = (0..count)
        .map(|i| {
            plot.series
                .iter()
                .filter_map(|s| *s.values.get(i)?)
                .map(f64::abs)
                .sum()
        })
        .collect();
    let span = |series: &Series| {
        (0..count)
            .map(|i| {
                let value = series.values.get(i).copied().flatten();
                if how == Stacking::None {
                    return value.map(|v| (0.0, v));
                }
                let mut value = value?;
                if how == Stacking::Percent {
                    value = if totals[i] > 0.0 {
                        value / totals[i]
                    } else {
                        0.0
                    };
                }
                let total = if value < 0.0 {
                    &mut down[i]
                } else {
                    &mut up[i]
                };
                let start = *total;
                *total += value;
                Some((start, *total))
            })
            .collect()
    };
    plot.series.iter().map(span).collect()
}

impl Painter<'_> {
    fn style(&self, size: f32) -> TextStyle {
        TextStyle {
            family: self.theme.minor_font.to_string(),
            size,
            color: TEXT,
            ..TextStyle::default()
        }
    }

    fn width(&self, text: &str) -> f32 {
        measure(self.fonts, text, &self.style(LABEL_SIZE))
    }

    fn text(&mut self, text: &str, style: TextStyle, x: f32, y: f32, side: Side) {
        let runs = [TextRun::new(text.replace('\n', " "), style)];
        let layout = layout_paragraph(self.fonts, &runs, &ParagraphOptions::default());
        let x = match side {
            Side::Start => x,
            Side::Middle => x - layout.width / 2.0,
            Side::End => x - layout.width,
        };
        layout.draw(x, y - layout.height / 2.0, self.out);
    }

    fn label(&mut self, text: &str, x: f32, y: f32, side: Side) {
        self.text(text, self.style(LABEL_SIZE), x, y, side);
    }

    /// Text that starts at a point and is turned counterclockwise.
    fn turned(&mut self, text: &str, size: f32, x: f32, y: f32, degrees: f32, side: Side) {
        let mut ops = Vec::new();
        let style = self.style(size);
        let mut inner = Painter {
            fonts: self.fonts,
            theme: self.theme,
            out: &mut ops,
        };
        inner.text(text, style, 0.0, 0.0, side);
        self.out.push(Op::Group {
            transform: Transform::from_translate(x, y).pre_rotate(-degrees),
            clip: None,
            opacity: 1.0,
            ops,
        });
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32), color: Color, width: f32) {
        self.out
            .extend(Op::line(from, to, Stroke::solid(color, width)));
    }

    fn shape(&mut self, path: PathBuilder, fill: Color, edge: Option<Color>) {
        self.out.extend(path.finish().map(|path| Op::Path {
            path,
            fill: Some(Fill::Solid(fill)),
            even_odd: false,
            stroke: edge.map(|c| Stroke::solid(c, 0.75)),
        }));
    }

    fn dot(&mut self, x: f32, y: f32, radius: f32, fill: Color) {
        let mut path = PathBuilder::new();
        path.push_circle(x, y, radius);
        self.shape(path, fill, None);
    }

    fn joined(&mut self, points: &[Option<(f32, f32)>], color: Color, series: &Series) {
        let mut path = PathBuilder::new();
        let mut is_open = false;
        let at = |i: Option<usize>| i.and_then(|i| points.get(i).copied().flatten());
        for (i, point) in points.iter().enumerate() {
            match point {
                Some((x, y)) if is_open && series.smooth => {
                    // The curve runs through each point in the direction of those beside it.
                    let from = at(i.checked_sub(1)).unwrap_or((*x, *y));
                    let before = at(i.checked_sub(2)).unwrap_or(from);
                    let after = at(Some(i + 1)).unwrap_or((*x, *y));
                    path.cubic_to(
                        from.0 + (x - before.0) / 6.0,
                        from.1 + (y - before.1) / 6.0,
                        x - (after.0 - from.0) / 6.0,
                        y - (after.1 - from.1) / 6.0,
                        *x,
                        *y,
                    );
                }
                Some((x, y)) if is_open => path.line_to(*x, *y),
                Some((x, y)) => path.move_to(*x, *y),
                None => {}
            }
            is_open = point.is_some();
        }
        let mut stroke = Stroke::solid(color, series.width.unwrap_or(2.0));
        stroke.join = crate::render::LineJoin::Round;
        stroke.cap = crate::render::LineCap::Round;
        self.out.extend(path.finish().map(|path| Op::Path {
            path,
            fill: None,
            even_odd: false,
            stroke: Some(stroke),
        }));
    }
}

struct Entry {
    name: String,
    color: Color,
    is_line: bool,
}

/// Draws a chart into an area. The chart must come from [`resolve`].
pub fn draw(chart: &Chart, theme: &Theme, rect: Rect, out: &mut Vec<Op>) {
    let mut ops = Vec::new();
    let mut p = Painter {
        fonts: FontBook::shared(),
        theme,
        out: &mut ops,
    };
    p.out.extend(Op::fill_rect(rect, Color::WHITE));
    let frame = rect.to_path().map(|path| Op::Path {
        path,
        fill: None,
        even_odd: false,
        stroke: Some(Stroke::solid(GRID, 0.75)),
    });
    let mut inner = Rect::new(rect.x + 8.0, rect.y + 8.0, rect.w - 16.0, rect.h - 16.0);
    if inner.w > 10.0 && inner.h > 10.0 {
        if !chart.title.trim().is_empty() {
            let style = p.style(14.0);
            let options = ParagraphOptions {
                width: inner.w,
                align: Align::Center,
                ..ParagraphOptions::default()
            };
            let runs = [TextRun::new(chart.title.trim(), style)];
            let title = layout_paragraph(p.fonts, &runs, &options);
            title.draw(inner.x, inner.y, p.out);
            let used = (title.height + 8.0).min(inner.h / 2.0);
            inner.y += used;
            inner.h -= used;
        }
        let entries = entries(chart, theme);
        if let Some(place) = chart.legend {
            p.legend(&entries, place, &mut inner);
        }
        let is_pie = |p: &&Plot| matches!(p.kind, PlotKind::Pie(_));
        if let Some(pie) = chart.plots.iter().find(is_pie) {
            p.pie(pie, inner);
        } else if chart.plots.iter().any(|p| points(p) > 0) {
            p.plots(chart, inner);
        }
    }
    let clip = path_of(rect);
    out.push(Op::Group {
        transform: Transform::identity(),
        clip,
        opacity: 1.0,
        ops,
    });
    out.extend(frame);
}

fn colors(chart: &Chart, theme: &Theme) -> Vec<Vec<Color>> {
    let mut index = 0;
    let mut next = |series: &Series| {
        index += 1;
        color(
            series
                .color
                .unwrap_or_else(|| series_color(theme, index - 1)),
        )
    };
    chart
        .plots
        .iter()
        .map(|p| p.series.iter().map(&mut next).collect())
        .collect()
}

/// The name and color of each series, or of each slice of a round chart.
pub fn named_colors(chart: &Chart, book: &Workbook) -> Vec<(String, Rgb)> {
    let entries = entries(&resolve(chart, book), &book.theme);
    let parts = entries.into_iter();
    parts
        .map(|e| (e.name, [e.color.r, e.color.g, e.color.b]))
        .collect()
}

fn entries(chart: &Chart, theme: &Theme) -> Vec<Entry> {
    if let Some(Plot {
        kind: PlotKind::Pie(_),
        series,
        ..
    }) = chart.plots.first()
    {
        let Some(series) = series.first() else {
            return Vec::new();
        };
        let count = series.values.len().min(60);
        return (0..count)
            .map(|i| Entry {
                name: series
                    .categories
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| (i + 1).to_string()),
                color: point_color(theme, series, i),
                is_line: false,
            })
            .collect();
    }
    let mut out = Vec::new();
    for (plot, colors) in chart.plots.iter().zip(colors(chart, theme)) {
        let is_line = matches!(plot.kind, PlotKind::Line(_) | PlotKind::Scatter(true));
        for (series, color) in plot.series.iter().zip(colors) {
            let name = match series.name.trim() {
                "" => format!("Series{}", out.len() + 1),
                name => name.to_owned(),
            };
            out.push(Entry {
                name,
                color,
                is_line,
            });
        }
    }
    out
}

fn point_color(theme: &Theme, series: &Series, index: usize) -> Color {
    let own = series
        .point_colors
        .iter()
        .find(|p| p.0 == index)
        .map(|p| p.1);
    color(own.unwrap_or_else(|| series_color(theme, index)))
}

impl Painter<'_> {
    fn legend(&mut self, entries: &[Entry], place: LegendPlace, inner: &mut Rect) {
        const KEY: f32 = 14.0;
        const LINE: f32 = 14.0;
        let widths: Vec<f32> = entries
            .iter()
            .map(|e| self.width(&e.name) + KEY + 10.0)
            .collect();
        let mut spots: Vec<(f32, f32)> = Vec::new();
        if matches!(place, LegendPlace::Top | LegendPlace::Bottom) {
            let mut rows: Vec<(usize, f32)> = vec![(0, 0.0)];
            for width in &widths {
                let row = rows.last_mut().expect("starts with one row");
                if row.0 > 0 && row.1 + width > inner.w {
                    rows.push((1, *width));
                } else {
                    *row = (row.0 + 1, row.1 + width);
                }
            }
            let height = (rows.len() as f32 * LINE).min(inner.h * 0.4);
            rows.truncate((height / LINE).max(1.0) as usize);
            let top = if place == LegendPlace::Top {
                inner.y
            } else {
                inner.y + inner.h - height
            };
            let mut next = widths.iter();
            for (i, (count, width)) in rows.into_iter().enumerate() {
                let mut x = inner.x + (inner.w - width) / 2.0;
                for width in next.by_ref().take(count) {
                    spots.push((x, top + (i as f32 + 0.5) * LINE));
                    x += width;
                }
            }
            inner.h -= height + 6.0;
            if place == LegendPlace::Top {
                inner.y += height + 6.0;
            }
        } else {
            let width = widths
                .iter()
                .copied()
                .fold(0.0, f32::max)
                .min(inner.w * 0.4);
            let count = entries.len().min((inner.h / LINE) as usize);
            let left = if place == LegendPlace::Left {
                inner.x
            } else {
                inner.x + inner.w - width
            };
            let top = inner.y + (inner.h - count as f32 * LINE) / 2.0;
            spots.extend((0..count).map(|i| (left, top + (i as f32 + 0.5) * LINE)));
            inner.w -= width + 6.0;
            if place == LegendPlace::Left {
                inner.x += width + 6.0;
            }
        }
        for (entry, (x, y)) in entries.iter().zip(spots) {
            if entry.is_line {
                self.line((x, y), (x + KEY - 3.0, y), entry.color, 2.0);
            } else {
                self.out.extend(Op::fill_rect(
                    Rect::new(x + 3.0, y - 3.0, 6.0, 6.0),
                    entry.color,
                ));
            }
            self.label(&entry.name, x + KEY, y, Side::Start);
        }
    }

    fn pie(&mut self, plot: &Plot, area: Rect) {
        let PlotKind::Pie(hole) = plot.kind else {
            return;
        };
        let Some(series) = plot.series.first() else {
            return;
        };
        let part = |v: &Option<f64>| v.unwrap_or(0.0).max(0.0);
        let total: f64 = series.values.iter().map(part).sum();
        let radius = (area.w.min(area.h) / 2.0 - 4.0).max(0.0);
        if total <= 0.0 || radius <= 0.0 {
            return;
        }
        let (cx, cy) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
        let at = |turn: f64, r: f32| {
            let angle = turn * std::f64::consts::TAU;
            (cx + r * angle.sin() as f32, cy - r * angle.cos() as f32)
        };
        let mut start = 0.0;
        let mut labels = Vec::new();
        for (i, value) in series.values.iter().enumerate() {
            let share = part(value) / total;
            if share <= 0.0 {
                continue;
            }
            let end = start + share;
            let steps = (share * 120.0).ceil() as usize;
            let turn = |k: usize| start + share * k as f64 / steps as f64;
            let mut path = PathBuilder::new();
            let (x, y) = at(start, radius);
            path.move_to(x, y);
            for k in 1..=steps {
                let (x, y) = at(turn(k), radius);
                path.line_to(x, y);
            }
            for k in (0..=steps).rev() {
                let (x, y) = at(turn(k), radius * hole);
                path.line_to(x, y);
            }
            path.close();
            let fill = point_color(self.theme, series, i);
            self.shape(path, fill, Some(Color::WHITE));
            if series.labels && share > 0.02 {
                let place = if hole > 0.0 { (1.0 + hole) / 2.0 } else { 0.68 };
                let text = if series.percent_labels {
                    show(share, "0%")
                } else {
                    show(part(value), &series.format)
                };
                labels.push((text, at((start + end) / 2.0, radius * place), on(fill)));
            }
            start = end;
        }
        for (text, (x, y), color) in labels {
            let mut style = self.style(LABEL_SIZE);
            style.color = color;
            self.text(&text, style, x, y, Side::Middle);
        }
    }

    fn plots(&mut self, chart: &Chart, area: Rect) {
        let sideways = chart
            .plots
            .iter()
            .any(|p| matches!(p.kind, PlotKind::Bar(_)));
        let scatter = chart
            .plots
            .iter()
            .any(|p| matches!(p.kind, PlotKind::Scatter(_)));
        let has_second = has_second(chart);
        let value_room = if sideways { area.w } else { area.h };
        let share = if sideways { 0.5 } else { 0.8 };
        let scale = value_scale(chart, false, value_room * share);
        let second = has_second.then(|| value_scale(chart, true, value_room * 0.8));

        let count = chart.plots.iter().map(points).max().unwrap_or(0);
        let names: Vec<String> = {
            let series = chart
                .plots
                .iter()
                .flat_map(|p| &p.series)
                .find(|s| !s.categories.is_empty());
            (0..count)
                .map(|i| match series {
                    Some(s) => s.categories.get(i).cloned().unwrap_or_default(),
                    None => (i + 1).to_string(),
                })
                .collect()
        };
        let across = scatter.then(|| across_scale(chart, area.w));

        // Room for titles and labels around the plot.
        let mut plot = area;
        let (left_axis, bottom_axis) = if sideways {
            (&chart.category_axis, &chart.value_axis)
        } else {
            (&chart.value_axis, &chart.category_axis)
        };
        if !left_axis.title.is_empty() {
            plot.x += 16.0;
            plot.w -= 16.0;
        }
        if !bottom_axis.title.is_empty() {
            plot.h -= 16.0;
        }
        if has_second && !chart.second_axis.title.is_empty() {
            plot.w -= 16.0;
        }
        let ticks: Vec<(f64, String)> = scale
            .ticks()
            .into_iter()
            .map(|v| (v, scale.label(v)))
            .collect();
        let widest = |p: &Self, labels: &mut dyn Iterator<Item = &String>| {
            labels.map(|l| p.width(l)).fold(0.0, f32::max)
        };
        let tick_width = widest(self, &mut ticks.iter().map(|t| &t.1));
        let name_width = widest(self, &mut names.iter().take(2_000));
        let left = if !left_axis.has_labels() {
            0.0
        } else if sideways {
            name_width.min(area.w * 0.4)
        } else {
            tick_width
        };
        plot.x += left + 6.0;
        plot.w -= left + 6.0 + tick_width / 4.0;
        plot.y += 5.0;
        plot.h -= 5.0;
        let second_ticks: Vec<(f64, String)> = second
            .iter()
            .flat_map(|s| s.ticks().into_iter().map(|v| (v, s.label(v))))
            .collect();
        if chart.second_axis.has_labels() && has_second {
            plot.w -= widest(self, &mut second_ticks.iter().map(|t| &t.1)) + 6.0;
        }
        let slot = plot.w / count.max(1) as f32;
        // Labels that do not fit next to each other are turned, and left out when still too close.
        let is_wide = !sideways && !scatter && name_width + 4.0 > slot;
        let wraps = is_wide
            && names.iter().all(|n| {
                n.split_whitespace()
                    .all(|word| self.width(word) + 4.0 <= slot)
                    && self.width(n) < (slot - 4.0) * 2.5
            });
        let turned = is_wide && !wraps && count > 1;
        if bottom_axis.has_labels() {
            plot.h -= if turned {
                (name_width * 0.71 + 12.0).min(area.h * 0.35)
            } else if wraps {
                16.0 + LABEL_SIZE * 2.4
            } else {
                16.0
            };
        }
        if plot.w < 5.0 || plot.h < 5.0 {
            return;
        }
        let bottom = plot.y + plot.h;
        let y_of = |s: &Scale, v: f64| bottom - s.part(v) * plot.h;
        let (center_x, center_y) = (plot.x + plot.w / 2.0, plot.y + plot.h / 2.0);
        self.turned(
            &left_axis.title,
            10.0,
            area.x + 6.0,
            center_y,
            90.0,
            Side::Middle,
        );
        let style = self.style(10.0);
        self.text(
            &bottom_axis.title,
            style,
            center_x,
            area.y + area.h - 6.0,
            Side::Middle,
        );
        if has_second {
            let x = area.x + area.w - 6.0;
            self.turned(
                &chart.second_axis.title,
                10.0,
                x,
                center_y,
                90.0,
                Side::Middle,
            );
        }
        // Bars on a scale with factors start at its end, as there is no zero.
        let base = match scale.log {
            Some(_) => 0.0,
            None => scale.min.max(0.0).min(scale.max),
        };

        for (value, text) in &ticks {
            let part = scale.part(*value);
            let part = if chart.value_axis.reversed && sideways {
                1.0 - part
            } else {
                part
            };
            if sideways {
                let x = plot.x + part * plot.w;
                if chart.value_axis.gridlines {
                    self.line((x, plot.y), (x, bottom), GRID, 0.75);
                }
                if chart.value_axis.has_labels() {
                    self.label(text, x, bottom + 9.0, Side::Middle);
                }
            } else {
                let y = y_of(&scale, *value);
                if chart.value_axis.gridlines {
                    self.line((plot.x, y), (plot.x + plot.w, y), GRID, 0.75);
                }
                if chart.value_axis.has_labels() {
                    self.label(text, plot.x - 5.0, y, Side::End);
                }
            }
        }
        if let Some(second) = second.as_ref().filter(|_| chart.second_axis.has_labels()) {
            for (value, text) in &second_ticks {
                self.label(
                    text,
                    plot.x + plot.w + 5.0,
                    y_of(second, *value),
                    Side::Start,
                );
            }
        }

        let reversed = chart.category_axis.reversed;
        let slots = count.max(1) as f32;
        // The middle of a category, along the axis of the categories.
        let middle = |i: usize| {
            let part = (i as f32 + 0.5) / slots;
            // Bars count from the bottom unless the axis is reversed.
            let part = if reversed != sideways {
                1.0 - part
            } else {
                part
            };
            if sideways {
                plot.y + part * plot.h
            } else {
                plot.x + part * plot.w
            }
        };
        if let Some(across) = &across {
            for value in across.ticks() {
                let x = plot.x + across.part(value) * plot.w;
                if chart.category_axis.gridlines {
                    self.line((x, plot.y), (x, bottom), GRID, 0.75);
                }
                if chart.category_axis.has_labels() {
                    self.label(&across.label(value), x, bottom + 9.0, Side::Middle);
                }
            }
        } else if chart.category_axis.has_labels() {
            let slot = if sideways { plot.h / slots } else { slot };
            let every = (12.0 / slot).ceil().max(1.0) as usize;
            for (i, name) in names.iter().enumerate().step_by(every) {
                let at = middle(i);
                if sideways {
                    self.fitted(name, plot.x - 5.0, at, left);
                } else if turned {
                    self.turned(name, LABEL_SIZE, at + 2.0, bottom + 7.0, 45.0, Side::End);
                } else if wraps {
                    let options = ParagraphOptions {
                        width: slot - 2.0,
                        align: Align::Center,
                        ..ParagraphOptions::default()
                    };
                    let runs = [TextRun::new(name.as_str(), self.style(LABEL_SIZE))];
                    let label = layout_paragraph(self.fonts, &runs, &options);
                    label.draw(at - slot / 2.0 + 1.0, bottom + 4.0, self.out);
                } else {
                    self.label(name, at, bottom + 9.0, Side::Middle);
                }
            }
        }

        let mut labels: Vec<(String, f32, f32, Side, Color)> = Vec::new();
        let palette = colors(chart, self.theme);
        // Areas go below bars, and lines above them.
        let order = |k: PlotKind| match k {
            PlotKind::Area(_) => 0,
            PlotKind::Column(_) | PlotKind::Bar(_) => 1,
            _ => 2,
        };
        let mut plots: Vec<(&Plot, &Vec<Color>)> = chart.plots.iter().zip(&palette).collect();
        plots.sort_by_key(|p| order(p.0.kind));
        for (part, colors) in plots {
            let scale = second.as_ref().filter(|_| part.secondary).unwrap_or(&scale);
            let spans = spans(part);
            let stacked = stacking(part.kind) != Stacking::None;
            for (s, (series, fill)) in part.series.iter().zip(colors).enumerate() {
                let label = |i: usize| {
                    let value = series.values.get(i).copied().flatten();
                    let text = value.map(|v| show(v, &series.format));
                    text.filter(|_| series.labels && count <= 200)
                };
                match part.kind {
                    PlotKind::Column(_) | PlotKind::Bar(_) => {
                        let slot = if sideways { plot.h } else { plot.w } / slots;
                        let many = if stacked { 1 } else { part.series.len().max(1) };
                        let thick = slot / (many as f32 + part.gap / 100.0);
                        let offset = if stacked {
                            0.0
                        } else {
                            s as f32 - (many - 1) as f32 / 2.0
                        };
                        let offset = if sideways && !reversed {
                            -offset
                        } else {
                            offset
                        };
                        for (i, span) in spans[s].iter().enumerate() {
                            let Some((from, to)) = *span else { continue };
                            let from = if stacked { from } else { base };
                            let own = series.point_colors.iter().find(|p| p.0 == i);
                            let fill = own.map_or(*fill, |p| color(p.1));
                            let at = middle(i) + offset * thick;
                            let (a, b) = (scale.part(from), scale.part(to));
                            let is_down = to < from;
                            if sideways {
                                let flip = |v: f32| {
                                    if chart.value_axis.reversed {
                                        1.0 - v
                                    } else {
                                        v
                                    }
                                };
                                let (a, b) = (plot.x + flip(a) * plot.w, plot.x + flip(b) * plot.w);
                                let bar =
                                    Rect::new(a.min(b), at - thick / 2.0, (a - b).abs(), thick);
                                self.out.extend(Op::fill_rect(bar, fill));
                                if let Some(text) = label(i) {
                                    labels.push(match (stacked, is_down) {
                                        (true, _) => {
                                            (text, (a + b) / 2.0, at, Side::Middle, on(fill))
                                        }
                                        (_, true) => (text, b - 4.0, at, Side::End, TEXT),
                                        _ => (text, b + 4.0, at, Side::Start, TEXT),
                                    });
                                }
                            } else {
                                let (a, b) = (bottom - a * plot.h, bottom - b * plot.h);
                                let bar =
                                    Rect::new(at - thick / 2.0, a.min(b), thick, (a - b).abs());
                                self.out.extend(Op::fill_rect(bar, fill));
                                if let Some(text) = label(i) {
                                    let y = match (stacked, is_down) {
                                        (true, _) => (a + b) / 2.0,
                                        (_, true) => b + 7.0,
                                        _ => b - 7.0,
                                    };
                                    let color = if stacked { on(fill) } else { TEXT };
                                    labels.push((text, at, y, Side::Middle, color));
                                }
                            }
                        }
                    }
                    PlotKind::Line(_) => {
                        let spots: Vec<Option<(f32, f32)>> = spans[s]
                            .iter()
                            .enumerate()
                            .map(|(i, v)| Some((middle(i), y_of(scale, (*v)?.1))))
                            .collect();
                        self.joined(&spots, *fill, series);
                        for (i, spot) in spots.iter().enumerate() {
                            let Some((x, y)) = spot else { continue };
                            if series.markers && count <= 60 {
                                self.dot(*x, *y, 2.5, *fill);
                            }
                            labels.extend(label(i).map(|t| (t, *x, y - 9.0, Side::Middle, TEXT)));
                        }
                    }
                    PlotKind::Area(_) => {
                        // Areas reach from the first to the last category without a margin.
                        let step = plot.w / (count.max(2) - 1) as f32;
                        let x = |i: usize| {
                            let along = i as f32 * step;
                            if reversed {
                                plot.x + plot.w - along
                            } else {
                                plot.x + along
                            }
                        };
                        let mut path = PathBuilder::new();
                        let ends = |i: usize| spans[s][i].unwrap_or((0.0, 0.0));
                        for i in 0..count {
                            let (x, y) = (x(i), y_of(scale, ends(i).1));
                            if i == 0 {
                                path.move_to(x, y)
                            } else {
                                path.line_to(x, y)
                            }
                        }
                        for i in (0..count).rev() {
                            path.line_to(x(i), y_of(scale, ends(i).0));
                        }
                        path.close();
                        self.shape(path, *fill, None);
                        for i in 0..count {
                            let y = y_of(scale, ends(i).1) - 7.0;
                            labels.extend(label(i).map(|t| (t, x(i), y, Side::Middle, TEXT)));
                        }
                    }
                    PlotKind::Scatter(is_joined) => {
                        let Some(across) = &across else { continue };
                        let spots: Vec<Option<(f32, f32)>> = (0..series.values.len())
                            .map(|i| {
                                let x = plot.x + across.part(x_of(series, i)) * plot.w;
                                Some((x, y_of(scale, series.values[i]?)))
                            })
                            .collect();
                        if is_joined {
                            self.joined(&spots, *fill, series);
                        }
                        for (i, (x, y)) in spots
                            .iter()
                            .enumerate()
                            .filter_map(|(i, s)| Some((i, (*s)?)))
                        {
                            if series.markers || !is_joined {
                                self.dot(x, y, 3.0, *fill);
                            }
                            labels.extend(label(i).map(|t| (t, x, y - 9.0, Side::Middle, TEXT)));
                        }
                    }
                    PlotKind::Pie(_) => {}
                }
            }
        }
        // The line where bars start lies above them.
        if !chart.category_axis.hidden {
            if sideways {
                let part = scale.part(base);
                let part = if chart.value_axis.reversed {
                    1.0 - part
                } else {
                    part
                };
                let x = plot.x + part * plot.w;
                self.line((x, plot.y), (x, bottom), AXIS, 0.75);
            } else {
                let y = y_of(&scale, base);
                self.line((plot.x, y), (plot.x + plot.w, y), AXIS, 0.75);
            }
        }
        for (text, x, y, side, color) in labels {
            let mut style = self.style(LABEL_SIZE);
            style.color = color;
            self.text(&text, style, x, y, side);
        }
    }

    /// A label that ends at a point and is cut when it is wider than its room.
    fn fitted(&mut self, text: &str, x: f32, y: f32, room: f32) {
        let mut text = text.to_owned();
        if self.width(&text) > room + 1.0 {
            while text.pop().is_some() && self.width(&text) + 6.0 > room {}
            text.push('…');
        }
        self.label(&text, x, y, Side::End);
    }
}

fn has_second(chart: &Chart) -> bool {
    let is_sideways = |p: &Plot| matches!(p.kind, PlotKind::Bar(_));
    chart.plots.iter().any(|p| p.secondary) && !chart.plots.iter().any(is_sideways)
}

/// The scale of the values on one side.
fn value_scale(chart: &Chart, second: bool, room: f32) -> Scale {
    let has_second = has_second(chart);
    let plots = || {
        let plots = chart.plots.iter();
        plots.filter(move |p| p.secondary == second || !has_second)
    };
    let format = match plots().next() {
        Some(plot) if stacking(plot.kind) == Stacking::Percent => "0%",
        Some(plot) => plot.series.first().map_or("", |s| s.format.as_str()),
        None => "",
    };
    let axis = if second {
        &chart.second_axis
    } else {
        &chart.value_axis
    };
    let (low, high, starts_at_zero) = extent(plots());
    Scale::new(axis, low, high, starts_at_zero, room, format)
}

/// The scale along the bottom of a chart with points.
fn across_scale(chart: &Chart, width: f32) -> Scale {
    let series = chart.plots.iter().flat_map(|p| &p.series);
    let xs = series.flat_map(|s| (0..s.values.len()).map(|i| x_of(s, i)));
    let (low, high) = xs.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| {
        (l.min(x), h.max(x))
    });
    let axis = &chart.category_axis;
    Scale::new(axis, low, high, false, width / 2.0, "General")
}

/// The lowest value, the highest one, and the distance between marks of an axis in a chart of a
/// size in points. Axes with names have none.
pub fn scale_of(
    chart: &Chart,
    is_values: bool,
    is_second: bool,
    (width, height): (f32, f32),
) -> Option<[f64; 3]> {
    let has = |fits: fn(&PlotKind) -> bool| chart.plots.iter().any(|p| fits(&p.kind));
    let scale = if is_values {
        let room = match has(|k| matches!(k, PlotKind::Bar(_))) {
            true => width * 0.45,
            false => height * 0.6,
        };
        value_scale(chart, is_second, room)
    } else if has(|k| matches!(k, PlotKind::Scatter(_))) {
        across_scale(chart, width)
    } else {
        return None;
    };
    Some(match scale.log {
        Some(base) => [base.powf(scale.min), base.powf(scale.max), base],
        None => [scale.min, scale.max, scale.step],
    })
}

fn x_of(series: &Series, index: usize) -> f64 {
    series
        .xs
        .get(index)
        .copied()
        .flatten()
        .unwrap_or(index as f64 + 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axis() -> Axis {
        Axis {
            gridlines: true,
            ..Axis::default()
        }
    }

    fn ticks(low: f64, high: f64, starts_at_zero: bool) -> Vec<f64> {
        Scale::new(&axis(), low, high, starts_at_zero, 200.0, "General").ticks()
    }

    #[test]
    fn axes_have_round_steps_and_include_every_value() {
        assert_eq!(
            ticks(12.0, 87.0, true),
            [0.0, 20.0, 40.0, 60.0, 80.0, 100.0]
        );
        assert_eq!(ticks(-30.0, 50.0, true).first(), Some(&-40.0));
        assert_eq!(ticks(1000.0, 1010.0, false).first(), Some(&998.0));
        assert_eq!(
            ticks(f64::INFINITY, f64::NEG_INFINITY, true).first(),
            Some(&0.0)
        );
        for (low, high) in [(0.0, 0.0), (5.0, 5.0), (-1e300, 1e300), (1e-300, 2e-300)] {
            let ticks = ticks(low, high, true);
            assert!((1..=MAX_TICKS).contains(&ticks.len()), "{low} {high}");
        }
    }

    #[test]
    fn a_scale_with_factors_has_a_mark_for_each_power() {
        let mut own = axis();
        own.log = Some(10.0);
        let scale = Scale::new(&own, 3.0, 4_000.0, true, 200.0, "General");
        assert_eq!(scale.ticks(), [1.0, 10.0, 100.0, 1_000.0, 10_000.0]);
        assert_eq!((scale.part(100.0), scale.part(0.0)), (0.5, 0.0));
        own.log = None;
        own.step = Some(1_000.0);
        let scale = Scale::new(&own, 0.0, 4_000.0, true, 200.0, "General");
        assert_eq!(scale.ticks()[1], 1_000.0);
    }

    fn series(values: &[f64]) -> Series {
        Series {
            values: values.iter().copied().map(Some).collect(),
            categories: vec!["a".into(), "b".into()],
            ..Series::default()
        }
    }

    #[test]
    fn stacked_values_start_where_the_last_ones_end() {
        let plot = |how| Plot {
            kind: PlotKind::Column(how),
            series: vec![series(&[1.0, -2.0]), series(&[3.0, 4.0])],
            secondary: false,
            gap: 100.0,
        };
        assert_eq!(
            spans(&plot(Stacking::Stacked))[1],
            [Some((1.0, 4.0)), Some((0.0, 4.0))]
        );
        assert_eq!(spans(&plot(Stacking::Percent))[0][0], Some((0.0, 0.25)));
        assert_eq!(extent([plot(Stacking::Stacked)].iter()), (-2.0, 4.0, true));
    }

    #[test]
    fn every_kind_draws_its_names_and_values() {
        let kinds = [
            PlotKind::Column(Stacking::None),
            PlotKind::Bar(Stacking::Percent),
            PlotKind::Line(Stacking::None),
            PlotKind::Area(Stacking::Stacked),
            PlotKind::Pie(0.5),
            PlotKind::Scatter(true),
        ];
        for kind in kinds {
            let mut first = series(&[10.0, 30.0]);
            first.labels = true;
            first.name = "Sales".into();
            let chart = Chart {
                title: "Title".into(),
                plots: vec![Plot {
                    kind,
                    series: vec![first],
                    secondary: false,
                    gap: 150.0,
                }],
                legend: Some(LegendPlace::Bottom),
                value_axis: axis(),
                ..Chart::default()
            };
            let mut page = crate::render::Page::new(300.0, 200.0);
            draw(
                &chart,
                &Theme::default(),
                Rect::new(0.0, 0.0, 300.0, 200.0),
                &mut page.ops,
            );
            let text = page.text();
            assert!(
                text.contains("Title") && text.contains("30"),
                "{kind:?} {text}"
            );
            let name = if matches!(kind, PlotKind::Pie(_)) {
                "a"
            } else {
                "Sales"
            };
            assert!(text.contains(name), "{kind:?} {text}");
        }
    }
}
