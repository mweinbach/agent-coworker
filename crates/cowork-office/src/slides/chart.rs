//! Charts, drawn from the values stored in the chart part.

use super::number::{format_number, general};
use super::paint::readable_on;
use super::paint::{Ctx, Line, Paint};
use super::text::{BodyProps, Bullet, Fields, Levels, ParaProps, RunProps, layout_body};
use super::theme::mix;
use super::xml::Element;
use crate::render::text::{Align, ParagraphOptions, TextRun, TextStyle, layout_paragraph};
use crate::render::{Color, Op, Path, PathBuilder, Rect, Stroke, Transform};

const MAX_POINTS: usize = 20_000;
const MAX_SERIES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Column,
    Bar,
    Line,
    Area,
    Pie,
    Doughnut,
    Scatter,
    Bubble,
    Radar,
    Stock,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Column => "column",
            Self::Bar => "bar",
            Self::Line => "line",
            Self::Area => "area",
            Self::Pie => "pie",
            Self::Doughnut => "doughnut",
            Self::Scatter => "scatter",
            Self::Bubble => "bubble",
            Self::Radar => "radar",
            Self::Stock => "stock",
        }
    }

    /// The kind of a `c:barChart` or other group in the plot area.
    pub fn of(group: &Element) -> Option<Self> {
        Some(match group.local() {
            "barChart" | "bar3DChart" => {
                if group.val("barDir") == Some("bar") {
                    Self::Bar
                } else {
                    Self::Column
                }
            }
            "lineChart" | "line3DChart" => Self::Line,
            "areaChart" | "area3DChart" => Self::Area,
            "pieChart" | "pie3DChart" | "ofPieChart" => Self::Pie,
            "doughnutChart" => Self::Doughnut,
            "scatterChart" => Self::Scatter,
            "bubbleChart" => Self::Bubble,
            "radarChart" => Self::Radar,
            "stockChart" => Self::Stock,
            _ => return None,
        })
    }

    fn is_round(self) -> bool {
        matches!(self, Self::Pie | Self::Doughnut)
    }

    fn has_number_x(self) -> bool {
        matches!(self, Self::Scatter | Self::Bubble)
    }
}

pub struct Series<'a> {
    pub index: usize,
    pub name: String,
    pub values: Vec<Option<f64>>,
    xs: Option<Vec<Option<f64>>>,
    sizes: Vec<Option<f64>>,
    format: String,
    element: &'a Element,
}

pub struct Group<'a> {
    pub kind: Kind,
    /// `clustered`, `standard`, `stacked`, or `percentStacked`.
    pub grouping: String,
    pub series: Vec<Series<'a>>,
    axes: Vec<String>,
    element: &'a Element,
}

impl Group<'_> {
    fn is_stacked(&self) -> bool {
        self.grouping.contains("tacked")
    }

    fn is_percent(&self) -> bool {
        self.grouping == "percentStacked"
    }
}

/// A chart's data and structure.
pub struct Chart<'a> {
    pub groups: Vec<Group<'a>>,
    pub categories: Vec<String>,
    /// The categories as the file has them, with their format, when they are numbers or dates.
    pub category_numbers: Option<(Vec<Option<f64>>, String)>,
    root: &'a Element,
    chart: &'a Element,
    plot: &'a Element,
}

fn cache(e: &Element) -> Option<&Element> {
    for path in [
        &["numRef", "numCache"][..],
        &["strRef", "strCache"],
        &["multiLvlStrRef", "multiLvlStrCache"],
        &["numLit"],
        &["strLit"],
    ] {
        if let Some(found) = e.path(path) {
            return Some(found);
        }
    }
    None
}

fn point_count(cache: &Element) -> usize {
    let stated = cache
        .val("ptCount")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    stated.min(MAX_POINTS)
}

fn numbers(e: Option<&Element>) -> (Vec<Option<f64>>, String) {
    let Some(cache) = e.and_then(cache) else {
        return Default::default();
    };
    let mut out = vec![None; point_count(cache)];
    for pt in cache.named("pt") {
        let index = pt.attr("idx").and_then(|i| i.parse::<usize>().ok());
        if let Some(slot) = index.and_then(|i| out.get_mut(i)) {
            *slot = pt
                .child("v")
                .and_then(|v| v.text().trim().parse().ok())
                .filter(|v: &f64| v.is_finite());
        }
    }
    let format = cache
        .child("formatCode")
        .map(Element::text)
        .unwrap_or_default();
    (out, format)
}

fn labels(e: Option<&Element>) -> Vec<String> {
    let Some(cache) = e.and_then(cache) else {
        return Vec::new();
    };
    let format = cache
        .child("formatCode")
        .map(Element::text)
        .unwrap_or_default();
    let mut out = vec![String::new(); point_count(cache)];
    // Nested categories list the innermost level first.
    let source = cache.child("lvl").unwrap_or(cache);
    for pt in source.named("pt") {
        let index = pt.attr("idx").and_then(|i| i.parse::<usize>().ok());
        if let (Some(slot), Some(v)) = (index.and_then(|i| out.get_mut(i)), pt.child("v")) {
            let text = v.text();
            *slot = if cache.local().starts_with("num") {
                let code = pt.attr("formatCode").unwrap_or(&format);
                text.trim()
                    .parse()
                    .map_or(text.clone(), |n| format_number(n, code))
            } else {
                text
            };
        }
    }
    out
}

impl<'a> Chart<'a> {
    pub fn read(root: &'a Element) -> Option<Self> {
        let chart = root.child("chart")?;
        let plot = chart.child("plotArea")?;
        let mut groups = Vec::new();
        let mut categories: Vec<String> = Vec::new();
        let mut category_numbers = None;
        for e in plot.elements() {
            let Some(kind) = Kind::of(e) else {
                continue;
            };
            let mut series = Vec::new();
            for ser in e.named("ser").take(MAX_SERIES) {
                let value = |name| ser.child(name);
                let (values, format) = numbers(value("val").or_else(|| value("yVal")));
                let name = ser
                    .child("tx")
                    .map(|tx| match tx.child("v") {
                        Some(v) => v.text(),
                        None => labels(Some(tx)).join(" "),
                    })
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format!("Series {}", series.len() + 1));
                let own = labels(value("cat"));
                if own.len() > categories.len() {
                    categories = own;
                    category_numbers = value("cat")
                        .filter(|e| cache(e).is_some_and(|c| c.local().starts_with("num")))
                        .map(|e| numbers(Some(e)));
                }
                series.push(Series {
                    index: ser
                        .val("idx")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(series.len()),
                    name,
                    values,
                    xs: value("xVal").map(|x| {
                        let (xs, _) = numbers(Some(x));
                        if xs.iter().any(Option::is_some) {
                            xs
                        } else {
                            // Text x values count up from one.
                            (0..labels(Some(x)).len())
                                .map(|i| Some(i as f64 + 1.0))
                                .collect()
                        }
                    }),
                    sizes: numbers(value("bubbleSize")).0,
                    format,
                    element: ser,
                });
            }
            groups.push(Group {
                kind,
                grouping: e.val("grouping").unwrap_or("standard").to_owned(),
                series,
                axes: e
                    .named("axId")
                    .filter_map(|a| a.attr("val").map(str::to_owned))
                    .collect(),
                element: e,
            });
        }
        let longest = groups
            .iter()
            .flat_map(|g| g.series.iter().map(|s| s.values.len()))
            .max()
            .unwrap_or(0);
        for i in categories.len()..longest {
            categories.push((i + 1).to_string());
        }
        (!groups.is_empty()).then_some(Self {
            groups,
            categories,
            category_numbers,
            root,
            chart,
            plot,
        })
    }

    pub fn title(&self) -> Option<String> {
        let Some(title) = self.chart.child("title") else {
            // PowerPoint titles a chart with one series unless told not to.
            let kept = self.chart.child("autoTitleDeleted")?.flag("val") == Some(false);
            return match self.groups.as_slice() {
                [group] if kept && group.series.len() == 1 => Some(group.series[0].name.clone()),
                _ => None,
            };
        };
        if let Some(rich) = title.path(&["tx", "rich"]) {
            let lines: Vec<String> = rich.named("p").map(Element::text).collect();
            return Some(lines.join("\n"));
        }
        let linked = labels(title.child("tx")).join(" ");
        if !linked.is_empty() {
            return Some(linked);
        }
        match self.groups.as_slice() {
            [group] if group.series.len() == 1 => Some(group.series[0].name.clone()),
            _ => Some("Chart Title".into()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left,
    Center,
    Right,
}

/// Text drawing with one set of settings.
struct Writer<'a, 'b> {
    ctx: &'a Ctx<'b>,
    style: TextStyle,
}

impl<'a, 'b> Writer<'a, 'b> {
    fn new(ctx: &'a Ctx<'b>, run: &RunProps) -> Self {
        let theme = &ctx.scheme.theme;
        Self {
            ctx,
            style: TextStyle {
                family: theme.font(&run.latin).to_owned(),
                size: run.size,
                bold: run.bold,
                italic: run.italic,
                underline: run.underline,
                color: run
                    .color
                    .or_else(|| ctx.scheme.named("tx1"))
                    .unwrap_or(Color::BLACK),
                ..TextStyle::default()
            },
        }
    }

    fn layout(&self, text: &str, width: f32, align: Align) -> crate::render::text::ParagraphLayout {
        layout_paragraph(
            self.ctx.book,
            &[TextRun::new(text, self.style.clone())],
            &ParagraphOptions {
                width,
                align,
                ..ParagraphOptions::default()
            },
        )
    }

    fn size(&self, text: &str) -> (f32, f32) {
        let layout = self.layout(text, f32::INFINITY, Align::Left);
        (layout.width, layout.height)
    }

    fn line_height(&self) -> f32 {
        self.size("Ag").1
    }

    /// Draws text so that the named side of its box is at `x` and its middle at `y`.
    fn draw(&self, text: &str, x: f32, y: f32, side: Side, out: &mut Vec<Op>) {
        let (w, h) = self.size(text);
        let x = match side {
            Side::Left => x,
            Side::Center => x - w / 2.0,
            Side::Right => x - w,
        };
        self.layout(text, w + 1.0, Align::Center)
            .draw(x, y - h / 2.0, out);
    }

    /// Draws text turned by `angle` degrees around `(x, y)`.
    fn draw_turned(
        &self,
        text: &str,
        (x, y): (f32, f32),
        angle: f32,
        side: Side,
        out: &mut Vec<Op>,
    ) {
        let mut ops = Vec::new();
        self.draw(text, 0.0, 0.0, side, &mut ops);
        out.push(Op::Group {
            transform: Transform::from_rotate(angle).post_translate(x, y),
            clip: None,
            opacity: 1.0,
            ops,
        });
    }
}

fn apply_text(ctx: &Ctx<'_>, base: &RunProps, e: Option<&Element>) -> RunProps {
    let mut run = base.clone();
    if let Some(defaults) = e
        .and_then(|e| e.child("txPr"))
        .and_then(|t| t.child("p"))
        .and_then(|p| p.child("pPr"))
        .and_then(|p| p.child("defRPr"))
    {
        run.apply(ctx, defaults);
    }
    run
}

fn text_angle(e: &Element) -> Option<f32> {
    let angle = e.path(&["txPr", "bodyPr"])?.num("rot")? / 60_000.0;
    // -1000 degrees is how Office writes "automatic".
    (angle.abs() <= 90.0).then_some(angle)
}

struct Axis<'a> {
    id: String,
    element: &'a Element,
    is_value: bool,
    deleted: bool,
    reversed: bool,
    min: f64,
    max: f64,
    unit: f64,
    log: bool,
    /// On the right or top.
    far: bool,
    format: String,
}

impl Axis<'_> {
    fn fraction(&self, value: f64) -> f32 {
        let place = |v: f64| if self.log { v.max(1e-12).log10() } else { v };
        let (low, high) = (place(self.min), place(self.max));
        if high <= low {
            return 0.0;
        }
        let f = ((place(value) - low) / (high - low)) as f32;
        if self.reversed { 1.0 - f } else { f }
    }

    fn ticks(&self) -> Vec<f64> {
        let mut out = Vec::new();
        if self.log {
            let mut v = self.min.max(1e-12);
            while v <= self.max * 1.0001 && out.len() < 40 {
                out.push(v);
                v *= 10.0;
            }
            return out;
        }
        if self.unit <= 0.0 {
            return vec![self.min, self.max];
        }
        let count = ((self.max - self.min) / self.unit + 1e-6)
            .floor()
            .min(400.0) as usize;
        for i in 0..=count {
            let v = self.min + i as f64 * self.unit;
            out.push(if v.abs() < self.unit * 1e-9 { 0.0 } else { v });
        }
        out
    }

    /// Where the crossing axis meets this one.
    fn base(&self) -> f64 {
        if self.log {
            self.min
        } else {
            0.0f64.clamp(self.min, self.max)
        }
    }
}

/// The smallest of 1, 2, 5, and 10 times a power of ten that is at least `raw`.
fn nice(raw: f64) -> f64 {
    if raw.is_nan() || raw <= 0.0 {
        return 1.0;
    }
    let power = 10f64.powf(raw.log10().floor());
    let part = raw / power;
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .find(|s| part <= s * 1.0001)
        .unwrap_or(10.0);
    step * power
}

fn scale_axis(axis: &mut Axis<'_>, low: f64, high: f64, from_zero: bool, ticks: f32) {
    let scaling = axis.element.child("scaling");
    let fixed = |name: &str| {
        scaling
            .and_then(|s| s.val(name))
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let (fixed_min, fixed_max) = (fixed("min"), fixed("max"));
    axis.log = scaling.is_some_and(|s| s.child("logBase").is_some());
    let (mut low, mut high) = if low <= high { (low, high) } else { (0.0, 1.0) };
    if axis.log {
        axis.min = fixed_min.unwrap_or(10f64.powf(low.max(1e-9).log10().floor()));
        axis.max = fixed_max.unwrap_or(10f64.powf(high.max(1e-9).log10().ceil()));
        axis.min = axis.min.max(1e-12);
        if axis.max <= axis.min {
            axis.max = axis.min * 10.0;
        }
        return;
    }
    let range = high - low;
    if low >= 0.0 && (from_zero || range > high / 6.0 || range == 0.0) {
        low = 0.0;
    } else if high <= 0.0 && (from_zero || range > -low / 6.0 || range == 0.0) {
        high = 0.0;
    }
    if low == high {
        high = low + 1.0;
    }
    let pad = (high - low) * 0.05;
    let top = fixed_max.unwrap_or(if high > 0.0 { high + pad } else { high });
    let bottom = fixed_min.unwrap_or(if low < 0.0 { low - pad } else { low });
    let unit = axis
        .element
        .val("majorUnit")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|u| *u > 0.0 && u.is_finite())
        .unwrap_or_else(|| nice((top - bottom).max(1e-12) / f64::from(ticks.clamp(2.0, 10.0))));
    axis.unit = unit;
    axis.min = fixed_min.unwrap_or_else(|| (bottom / unit + 1e-9).floor() * unit);
    axis.max = fixed_max.unwrap_or_else(|| (top / unit - 1e-9).ceil() * unit);
    if axis.max <= axis.min {
        axis.max = axis.min + unit;
    }
}

/// Fill for series or point `index` when the file leaves it to PowerPoint.
fn automatic(ctx: &Ctx<'_>, index: usize) -> Color {
    let base = ctx.scheme.accent(index);
    match index / 6 {
        0 => base,
        1 => mix(base, Color::BLACK, 0.4),
        2 => mix(base, Color::WHITE, 0.35),
        _ => mix(base, Color::BLACK, 0.2),
    }
}

struct Look {
    fill: Paint,
    line: Line,
}

impl Look {
    fn color(&self) -> Color {
        self.fill
            .color()
            .or_else(|| self.line.paint.color())
            .unwrap_or(Color::BLACK)
    }
}

/// How a series, or one of its points, is painted.
fn look(ctx: &Ctx<'_>, group: &Group<'_>, series: &Series<'_>, point: Option<usize>) -> Look {
    let single = group.series.len() == 1;
    let vary = group
        .element
        .child("varyColors")
        .map_or(group.kind.is_round(), |v| v.flag("val").unwrap_or(true))
        && (group.kind.is_round()
            || (single && matches!(group.kind, Kind::Column | Kind::Bar | Kind::Bubble)));
    let index = match point {
        Some(point) if vary => point,
        _ => series.index,
    };
    let auto = automatic(ctx, index);
    let by_line = matches!(
        group.kind,
        Kind::Line | Kind::Scatter | Kind::Stock | Kind::Radar
    );
    let mut fill = Paint::Solid(auto);
    let mut line = Line::default();
    if by_line {
        line = Line::solid(auto, 2.25);
        if group.kind == Kind::Stock {
            line.paint = Paint::None;
        }
    }
    let mut apply = |properties: &Element| {
        if let Some(own) = Paint::child(ctx, properties, None) {
            fill = own;
        }
        if let Some(ln) = properties.child("ln") {
            line.apply(ctx, ln, None);
        }
    };
    let varied = vary && point.is_some();
    if let Some(own) = series.element.child("spPr").filter(|_| !varied || !single) {
        apply(own);
    } else if let Some(own) = series.element.child("spPr") {
        // Point colors vary, but the outline is the series' own.
        if let Some(ln) = own.child("ln") {
            line.apply(ctx, ln, None);
        }
        if !group.kind.is_round()
            && let Some(own) = Paint::child(ctx, own, None)
        {
            fill = own;
        }
    }
    if let Some(point) = point
        && let Some(own) = series
            .element
            .named("dPt")
            .find(|d| d.val("idx").and_then(|v| v.parse().ok()) == Some(point))
            .and_then(|d| d.child("spPr"))
    {
        if let Some(own) = Paint::child(ctx, own, None) {
            fill = own;
        }
        if let Some(ln) = own.child("ln") {
            line.apply(ctx, ln, None);
        }
    }
    Look { fill, line }
}

/// Draws the chart in part `part` into a box with its top left corner at the origin.
pub fn draw(ctx: &Ctx<'_>, part: &str, w: f32, h: f32, out: &mut Vec<Op>) {
    let Ok(doc) = ctx.package.xml(part) else {
        ctx.note("A chart could not be read.");
        return;
    };
    let ctx = &Ctx {
        part: part.to_owned(),
        ..ctx.clone()
    };
    let Some(chart) = Chart::read(&doc.root) else {
        ctx.note("A chart of an unusual type is not drawn.");
        return;
    };
    for e in chart.plot.elements() {
        match e.local() {
            "bar3DChart" | "line3DChart" | "area3DChart" | "pie3DChart" => {
                ctx.note("3-D charts are drawn flat.");
            }
            "surfaceChart" | "surface3DChart" => ctx.note("Surface charts are not drawn."),
            "ofPieChart" => ctx.note("A pie-of-pie chart is drawn as one pie."),
            _ => {}
        }
    }
    let whole = Rect::new(0.0, 0.0, w, h);
    paint_box(ctx, chart.root.child("spPr"), whole, out);

    let mut base = ParaProps::default().run;
    base.size = 10.0;
    let base = apply_text(ctx, &base, Some(chart.root));
    let pad = (w.min(h) * 0.02).clamp(2.0, 8.0);
    let mut room = Rect::new(pad, pad, (w - pad * 2.0).max(1.0), (h - pad * 2.0).max(1.0));

    if let Some(text) = chart.title() {
        let title = chart.chart.child("title").unwrap_or(chart.chart);
        let mut run = base.clone();
        run.size *= 1.2;
        run.bold = title.child("txPr").is_none();
        let run = apply_text(ctx, &run, Some(title));
        let (ops, size) = rich_text(ctx, title, &text, &run, room.w);
        let overlay = title
            .child("overlay")
            .is_some_and(|o| o.flag("val") != Some(false));
        let at = manual_place(title, w, h).unwrap_or((room.x + (room.w - size.0) / 2.0, room.y));
        out.push(moved(ops, at.0, at.1));
        if !overlay {
            let used = size.1 + pad;
            room.y += used;
            room.h = (room.h - used).max(1.0);
        }
    }
    if let Some(legend) = chart.chart.child("legend") {
        draw_legend(ctx, &chart, legend, &base, whole, &mut room, pad, out);
    }

    if chart.groups.iter().all(|g| g.kind.is_round()) {
        for group in &chart.groups {
            draw_pie(ctx, &chart, group, &base, room, whole, out);
        }
    } else if chart.groups.iter().any(|g| g.kind == Kind::Radar) {
        for group in chart.groups.iter().filter(|g| g.kind == Kind::Radar) {
            draw_radar(ctx, &chart, group, &base, room, out);
        }
    } else {
        draw_plot(ctx, &chart, &base, room, whole, out);
    }
}

fn moved(ops: Vec<Op>, x: f32, y: f32) -> Op {
    Op::Group {
        transform: Transform::from_translate(x, y),
        clip: None,
        opacity: 1.0,
        ops,
    }
}

fn paint_box(ctx: &Ctx<'_>, properties: Option<&Element>, area: Rect, out: &mut Vec<Op>) {
    let (Some(properties), Some(path)) = (properties, area.to_path()) else {
        return;
    };
    if let Some(fill) = Paint::child(ctx, properties, None) {
        fill.fill(&path, area, Default::default(), out);
    }
    if let Some(ln) = properties.child("ln") {
        let mut line = Line::default();
        line.apply(ctx, ln, None);
        line.draw(&path, out);
    }
}

/// Fractions from a manual layout: x, y, width, and height.
fn manual(e: &Element) -> Option<[Option<f32>; 4]> {
    let layout = e.path(&["layout", "manualLayout"])?;
    let get = |name| {
        layout
            .child(name)
            .and_then(|v| v.num("val"))
            .filter(|v| (-1.0..=2.0).contains(v))
    };
    Some([get("x"), get("y"), get("w"), get("h")])
}

fn manual_place(e: &Element, w: f32, h: f32) -> Option<(f32, f32)> {
    let [x, y, ..] = manual(e)?;
    let edge = |name| {
        e.path(&["layout", "manualLayout"])
            .and_then(|l| l.val(name))
            == Some("edge")
    };
    (edge("xMode") && edge("yMode")).then_some((x? * w, y? * h))
}

/// Title text with its own formatting. Returns drawing steps at the origin and their size.
fn rich_text(
    ctx: &Ctx<'_>,
    title: &Element,
    text: &str,
    run: &RunProps,
    width: f32,
) -> (Vec<Op>, (f32, f32)) {
    let Some(rich) = title.path(&["tx", "rich"]) else {
        let writer = Writer::new(ctx, run);
        let (natural, _) = writer.size(text);
        let layout = writer.layout(text, natural.min(width) + 0.5, Align::Center);
        let mut ops = Vec::new();
        layout.draw(0.0, 0.0, &mut ops);
        return (ops, (natural.min(width), layout.height));
    };
    let mut levels = Levels::default();
    for level in &mut levels.0 {
        level.run = run.clone();
        level.align = Align::Center;
        level.bullet = Bullet::None;
    }
    // Chart text keeps its defaults on the paragraph instead of a list style.
    if let Some(defaults) = rich
        .child("p")
        .and_then(|p| p.child("pPr"))
        .and_then(|p| p.child("defRPr"))
    {
        levels.0[0].run.apply(ctx, defaults);
    }
    let props = BodyProps {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        wrap: true,
        ..BodyProps::default()
    };
    let measured = |width: f32| {
        layout_body(
            ctx,
            rich,
            &levels,
            &props,
            Rect::new(0.0, 0.0, width, 10.0),
            &Fields::default(),
        )
    };
    let natural = measured(10_000.0).width.min(width) + 1.0;
    let layout = measured(natural);
    (layout.ops, (natural, layout.height))
}

struct Entry {
    text: String,
    look: Look,
    kind: Kind,
    marker: Option<Marker>,
}

#[expect(clippy::too_many_arguments, reason = "one call site")]
fn draw_legend(
    ctx: &Ctx<'_>,
    chart: &Chart<'_>,
    legend: &Element,
    base: &RunProps,
    whole: Rect,
    room: &mut Rect,
    pad: f32,
    out: &mut Vec<Op>,
) {
    let writer = Writer::new(ctx, &apply_text(ctx, base, Some(legend)));
    let deleted: Vec<usize> = legend
        .named("legendEntry")
        .filter(|e| {
            e.child("delete")
                .is_some_and(|d| d.flag("val") != Some(false))
        })
        .filter_map(|e| e.val("idx")?.parse().ok())
        .collect();
    let mut entries = Vec::new();
    for group in &chart.groups {
        if group.kind.is_round() {
            if let Some(series) = group.series.first() {
                for (i, name) in chart.categories.iter().enumerate().take(200) {
                    entries.push(Entry {
                        text: name.clone(),
                        look: look(ctx, group, series, Some(i)),
                        kind: group.kind,
                        marker: None,
                    });
                }
            }
            continue;
        }
        for (i, series) in group.series.iter().enumerate().take(200) {
            entries.push(Entry {
                text: series.name.clone(),
                look: look(ctx, group, series, None),
                kind: group.kind,
                marker: marker_of(ctx, group, series, i),
            });
        }
    }
    let mut index = 0;
    entries.retain(|_| {
        index += 1;
        !deleted.contains(&(index - 1))
    });
    if entries.is_empty() {
        return;
    }
    let position = legend.val("legendPos").unwrap_or("r");
    let size = writer.style.size;
    let line = writer.line_height();
    let symbol = |kind: Kind| match kind {
        Kind::Line | Kind::Scatter | Kind::Radar | Kind::Stock => size * 2.2,
        _ => size * 0.6,
    };
    let gap = size * 0.5;
    let limit = if matches!(position, "t" | "b") {
        whole.w * 0.9
    } else {
        whole.w * 0.4
    };
    let widths: Vec<f32> = entries
        .iter()
        .map(|e| (symbol(e.kind) + gap + writer.size(&e.text).0).min(limit))
        .collect();
    let horizontal = matches!(position, "t" | "b");
    let mut spots = Vec::new();
    let (used_w, used_h);
    if horizontal {
        let between = size * 1.2;
        let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
        let mut x = 0.0;
        for (i, width) in widths.iter().enumerate() {
            if x > 0.0 && x + width > room.w {
                rows.push(Vec::new());
                x = 0.0;
            }
            if let Some(row) = rows.last_mut() {
                row.push(i);
            }
            x += width + between;
        }
        let step = line * 1.25;
        let row_width =
            |row: &Vec<usize>| row.iter().map(|i| widths[*i] + between).sum::<f32>() - between;
        used_w = rows.iter().map(row_width).fold(0.0, f32::max);
        used_h = step * rows.len() as f32;
        for (r, row) in rows.iter().enumerate() {
            let mut x = (used_w - row_width(row)) / 2.0;
            for i in row {
                spots.push((*i, x, step * (r as f32 + 0.5)));
                x += widths[*i] + between;
            }
        }
    } else {
        let step = (line * 1.35)
            .min(room.h / entries.len() as f32)
            .max(line * 0.6);
        used_w = widths.iter().copied().fold(0.0, f32::max);
        used_h = step * entries.len() as f32;
        spots.extend((0..entries.len()).map(|i| (i, 0.0, step * (i as f32 + 0.5))));
    }
    let overlay = legend
        .child("overlay")
        .is_some_and(|o| o.flag("val") != Some(false));
    let automatic = match position {
        "t" => (room.x + (room.w - used_w) / 2.0, room.y),
        "b" => (room.x + (room.w - used_w) / 2.0, room.y + room.h - used_h),
        "l" => (room.x, room.y + (room.h - used_h) / 2.0),
        "tr" => (room.x + room.w - used_w, room.y),
        _ => (room.x + room.w - used_w, room.y + (room.h - used_h) / 2.0),
    };
    let (x, y) = manual_place(legend, whole.w, whole.h).unwrap_or(automatic);
    paint_box(
        ctx,
        legend.child("spPr"),
        Rect::new(x, y, used_w, used_h),
        out,
    );
    for (i, dx, dy) in spots {
        let entry = &entries[i];
        let (sx, sy) = (x + dx, y + dy);
        let width = symbol(entry.kind);
        if width > size {
            let mut path = PathBuilder::new();
            path.move_to(sx, sy);
            path.line_to(sx + width, sy);
            if let Some(path) = path.finish() {
                entry.look.line.draw(&path, out);
            }
            if let Some(marker) = &entry.marker {
                marker.draw(sx + width / 2.0, sy, out);
            }
        } else {
            let square = Rect::new(sx, sy - width / 2.0, width, width);
            if let Some(path) = square.to_path() {
                entry.look.fill.fill(&path, square, Default::default(), out);
                entry.look.line.draw(&path, out);
            }
        }
        writer
            .layout(&entry.text, (limit - width - gap).max(size), Align::Left)
            .draw(sx + width + gap, sy - line / 2.0, out);
    }
    if !overlay {
        let (w, h) = (used_w + pad * 1.5, used_h + pad);
        match position {
            "t" => {
                room.y += h;
                room.h -= h;
            }
            "b" => room.h -= h,
            "l" => {
                room.x += w;
                room.w -= w;
            }
            _ => room.w -= w,
        }
        room.w = room.w.max(1.0);
        room.h = room.h.max(1.0);
    }
}

#[derive(Clone)]
struct Marker {
    symbol: String,
    size: f32,
    fill: Paint,
    line: Line,
}

fn marker_of(
    ctx: &Ctx<'_>,
    group: &Group<'_>,
    series: &Series<'_>,
    order: usize,
) -> Option<Marker> {
    if !matches!(
        group.kind,
        Kind::Line | Kind::Scatter | Kind::Radar | Kind::Stock
    ) {
        return None;
    }
    let own = series.element.child("marker");
    let symbol = own.and_then(|m| m.val("symbol")).unwrap_or("auto");
    let enabled = match group.kind {
        Kind::Line => group
            .element
            .child("marker")
            .is_some_and(|m| m.flag("val") != Some(false)),
        Kind::Radar => group.element.val("radarStyle") == Some("marker"),
        Kind::Stock => false,
        _ => true,
    };
    if symbol == "none" || (own.is_none() && !enabled) {
        return None;
    }
    let auto = automatic(ctx, series.index);
    let mut marker = Marker {
        symbol: if symbol == "auto" {
            ["diamond", "square", "triangle", "x", "star", "circle"][order % 6].into()
        } else {
            symbol.to_owned()
        },
        size: own
            .and_then(|m| m.child("size"))
            .and_then(|s| s.num("val"))
            .unwrap_or(5.0)
            .clamp(2.0, 72.0),
        fill: Paint::Solid(auto),
        line: Line::solid(auto, 0.75),
    };
    if let Some(properties) = own.and_then(|m| m.child("spPr")) {
        if let Some(fill) = Paint::child(ctx, properties, None) {
            marker.fill = fill;
        }
        if let Some(ln) = properties.child("ln") {
            marker.line.apply(ctx, ln, None);
        }
    }
    Some(marker)
}

impl Marker {
    fn draw(&self, x: f32, y: f32, out: &mut Vec<Op>) {
        let r = self.size / 2.0;
        let mut path = PathBuilder::new();
        let mut polygon = |points: &[(f32, f32)]| {
            for (i, p) in points.iter().enumerate() {
                if i == 0 {
                    path.move_to(x + p.0 * r, y + p.1 * r);
                } else {
                    path.line_to(x + p.0 * r, y + p.1 * r);
                }
            }
        };
        let mut open = false;
        match self.symbol.as_str() {
            "square" => {
                polygon(&[(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]);
                path.close();
            }
            "diamond" => {
                polygon(&[(0.0, -1.2), (1.2, 0.0), (0.0, 1.2), (-1.2, 0.0)]);
                path.close();
            }
            "triangle" => {
                polygon(&[(0.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]);
                path.close();
            }
            "x" => {
                polygon(&[(-1.0, -1.0), (1.0, 1.0)]);
                polygon(&[(-1.0, 1.0), (1.0, -1.0)]);
                open = true;
            }
            "plus" | "star" => {
                polygon(&[(-1.0, 0.0), (1.0, 0.0)]);
                polygon(&[(0.0, -1.0), (0.0, 1.0)]);
                if self.symbol == "star" {
                    polygon(&[(-0.8, -0.8), (0.8, 0.8)]);
                    polygon(&[(-0.8, 0.8), (0.8, -0.8)]);
                }
                open = true;
            }
            "dash" => {
                polygon(&[(-1.0, -0.3), (1.0, -0.3), (1.0, 0.3), (-1.0, 0.3)]);
                path.close();
            }
            "dot" => path.push_circle(x, y, r * 0.5),
            _ => path.push_circle(x, y, r),
        }
        if let Some(path) = path.finish() {
            if !open {
                let area = Rect::new(x - r, y - r, r * 2.0, r * 2.0);
                self.fill.fill(&path, area, Default::default(), out);
            }
            self.line.draw(&path, out);
        }
    }
}

/// What data labels show for a series or point.
#[derive(Clone)]
struct LabelSettings {
    value: bool,
    category: bool,
    series: bool,
    percent: bool,
    position: Option<String>,
    format: Option<String>,
    separator: String,
    run: RunProps,
    has_color: bool,
}

fn label_settings(
    ctx: &Ctx<'_>,
    group: &Group<'_>,
    series: &Series<'_>,
    base: &RunProps,
) -> Option<LabelSettings> {
    let mut settings = None;
    for e in [group.element.child("dLbls"), series.element.child("dLbls")]
        .into_iter()
        .flatten()
    {
        if e.child("delete")
            .is_some_and(|d| d.flag("val") != Some(false))
        {
            settings = None;
            continue;
        }
        settings = Some(read_labels(ctx, e, base));
    }
    settings.filter(|s| {
        s.value || s.category || s.series || s.percent || series.element.child("dLbls").is_some()
    })
}

fn read_labels(ctx: &Ctx<'_>, e: &Element, base: &RunProps) -> LabelSettings {
    let on = |name| e.child(name).is_some_and(|s| s.flag("val") != Some(false));
    let plain = RunProps {
        color: None,
        ..base.clone()
    };
    let own = apply_text(ctx, &plain, Some(e));
    let has_color = own.color.is_some();
    LabelSettings {
        value: on("showVal"),
        category: on("showCatName"),
        series: on("showSerName"),
        percent: on("showPercent"),
        position: e.val("dLblPos").map(str::to_owned),
        format: e
            .child("numFmt")
            .filter(|f| f.flag("sourceLinked") != Some(true))
            .and_then(|f| f.attr("formatCode"))
            .map(str::to_owned),
        separator: e
            .child("separator")
            .map(Element::text)
            .unwrap_or_else(|| ", ".into()),
        run: RunProps {
            color: own.color.or(base.color),
            ..own
        },
        has_color,
    }
}

/// The label for one point, or `None` when it shows nothing.
fn point_label(
    ctx: &Ctx<'_>,
    settings: &LabelSettings,
    chart: &Chart<'_>,
    series: &Series<'_>,
    point: usize,
    share: Option<f64>,
) -> Option<(String, LabelSettings)> {
    let own = series
        .element
        .child("dLbls")
        .into_iter()
        .flat_map(|d| d.named("dLbl"))
        .find(|d| d.val("idx").and_then(|v| v.parse().ok()) == Some(point));
    let mut settings = settings.clone();
    if let Some(own) = own {
        if own
            .child("delete")
            .is_some_and(|d| d.flag("val") != Some(false))
        {
            return None;
        }
        let base = settings.run.clone();
        let had_color = settings.has_color;
        let format = settings.format.clone();
        let position = settings.position.clone();
        settings = read_labels(ctx, own, &base);
        settings.has_color |= had_color;
        settings.format = settings.format.or(format);
        settings.position = settings.position.or(position);
        if let Some(rich) = own.path(&["tx", "rich"]) {
            let text = rich.text();
            if !text.is_empty() {
                return Some((text, settings));
            }
        }
    }
    let value = series.values.get(point).copied().flatten()?;
    let mut parts = Vec::new();
    if settings.series {
        parts.push(series.name.clone());
    }
    if settings.category {
        parts.push(chart.categories.get(point).cloned().unwrap_or_default());
    }
    if settings.value {
        let code = settings.format.as_deref().unwrap_or(&series.format);
        parts.push(format_number(value, code));
    }
    if let (true, Some(share)) = (settings.percent, share) {
        let code = settings
            .format
            .as_deref()
            .filter(|f| f.contains('%'))
            .unwrap_or("0%");
        parts.push(format_number(share, code));
    }
    let text = parts.join(&settings.separator);
    (!text.is_empty()).then_some((text, settings))
}

fn slice_path(center: (f32, f32), outer: f32, inner: f32, from: f32, to: f32) -> Option<Path> {
    let steps = (((to - from).abs() / 0.03).ceil() as usize).clamp(1, 400);
    let at = |r: f32, a: f32| (center.0 + r * a.sin(), center.1 - r * a.cos());
    let mut path = PathBuilder::new();
    let whole = (to - from).abs() > std::f32::consts::TAU - 1e-4;
    for i in 0..=steps {
        let p = at(outer, from + (to - from) * i as f32 / steps as f32);
        if i == 0 {
            path.move_to(p.0, p.1);
        } else {
            path.line_to(p.0, p.1);
        }
    }
    if inner > 0.0 {
        for i in (0..=steps).rev() {
            let p = at(inner, from + (to - from) * i as f32 / steps as f32);
            if i == steps && whole {
                path.close();
                path.move_to(p.0, p.1);
            } else {
                path.line_to(p.0, p.1);
            }
        }
    } else if !whole {
        path.line_to(center.0, center.1);
    }
    path.close();
    path.finish()
}

fn draw_pie(
    ctx: &Ctx<'_>,
    chart: &Chart<'_>,
    group: &Group<'_>,
    base: &RunProps,
    room: Rect,
    whole: Rect,
    out: &mut Vec<Op>,
) {
    let mut area = room;
    if let Some([x, y, w, h]) = manual(chart.plot)
        && let (Some(x), Some(y), Some(w), Some(h)) = (x, y, w, h)
    {
        area = Rect::new(x * whole.w, y * whole.h, w * whole.w, h * whole.h);
    }
    paint_box(ctx, chart.plot.child("spPr"), area, out);
    let rings = if group.kind == Kind::Doughnut {
        group.series.len().max(1)
    } else {
        1
    };
    let settings: Vec<_> = group
        .series
        .iter()
        .take(rings)
        .map(|s| label_settings(ctx, group, s, base))
        .collect();
    let outside = settings.iter().flatten().any(|s| {
        matches!(s.position.as_deref(), Some("outEnd"))
            || (group.kind == Kind::Pie && s.position.is_none() && s.category)
    });
    let shrink = if outside { 0.74 } else { 0.96 };
    let radius = area.w.min(area.h) / 2.0 * shrink;
    let center = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    let hole = if group.kind == Kind::Doughnut {
        group
            .element
            .child("holeSize")
            .and_then(|h| h.num("val"))
            .unwrap_or(50.0)
            .clamp(1.0, 90.0)
            / 100.0
    } else {
        0.0
    };
    let first = group
        .element
        .child("firstSliceAng")
        .and_then(|a| a.num("val"))
        .unwrap_or(0.0)
        .to_radians();
    let thickness = radius * (1.0 - hole) / rings as f32;
    let mut texts = Vec::new();
    for (ring, series) in group.series.iter().take(rings).enumerate() {
        let total: f64 = series.values.iter().flatten().map(|v| v.abs()).sum();
        if total <= 0.0 {
            continue;
        }
        let inner = if group.kind == Kind::Doughnut {
            radius * hole + thickness * ring as f32
        } else {
            0.0
        };
        let outer = if group.kind == Kind::Doughnut {
            inner + thickness
        } else {
            radius
        };
        let mut angle = first;
        for (i, value) in series.values.iter().enumerate() {
            let Some(value) = value else { continue };
            let share = value.abs() / total;
            let to = angle + share as f32 * std::f32::consts::TAU;
            let middle = f32::midpoint(angle, to);
            let look = look(ctx, group, series, Some(i));
            let burst = series
                .element
                .named("dPt")
                .find(|d| d.val("idx").and_then(|v| v.parse().ok()) == Some(i))
                .and_then(|d| d.child("explosion"))
                .or_else(|| series.element.child("explosion"))
                .and_then(|e| e.num("val"))
                .unwrap_or(0.0)
                .clamp(0.0, 100.0)
                / 100.0;
            let push = radius * burst * 0.5;
            let center = (
                center.0 + push * middle.sin(),
                center.1 - push * middle.cos(),
            );
            if let Some(path) = slice_path(center, outer, inner, angle, to) {
                let bounds =
                    Rect::new(center.0 - outer, center.1 - outer, outer * 2.0, outer * 2.0);
                look.fill.fill(&path, bounds, Default::default(), out);
                look.line.draw(&path, out);
            }
            if let Some(settings) = &settings[ring]
                && let Some((text, own)) = point_label(ctx, settings, chart, series, i, Some(share))
            {
                texts.push((
                    text,
                    own,
                    center,
                    inner,
                    outer,
                    middle,
                    to - angle,
                    look.color(),
                ));
            }
            angle = to;
        }
    }
    for (text, settings, center, inner, outer, angle, sweep, color) in texts {
        let mut writer = Writer::new(ctx, &settings.run);
        let (w, h) = writer.size(&text);
        let position = settings.position.as_deref().unwrap_or("bestFit");
        let fits = |r: f32| sweep * r > w.min(h * 2.0) * 1.1 && outer - inner > h * 1.2;
        let (r, inside) = if inner > 0.0 {
            (f32::midpoint(inner, outer), true)
        } else {
            match position {
                "ctr" => (outer * 0.55, true),
                "inEnd" => (outer - w.max(h) * 0.6, true),
                "outEnd" => (outer, false),
                _ if !settings.category && fits(outer * 0.68) => (outer * 0.68, true),
                _ => (outer, false),
            }
        };
        let (s, c) = angle.sin_cos();
        let (mut x, mut y) = (center.0 + r * s, center.1 - r * c);
        if inside {
            if !settings.has_color {
                writer.style.color = readable_on(color);
            }
        } else {
            x += s * (w / 2.0 + 4.0);
            y -= c * (h / 2.0 + 4.0);
        }
        writer.draw(&text, x, y, Side::Center, out);
    }
}

fn draw_radar(
    ctx: &Ctx<'_>,
    chart: &Chart<'_>,
    group: &Group<'_>,
    base: &RunProps,
    room: Rect,
    out: &mut Vec<Op>,
) {
    let count = chart.categories.len().max(3);
    let axis_element = chart
        .plot
        .elements()
        .find(|e| e.is("valAx"))
        .unwrap_or(group.element);
    let mut axis = read_axis(axis_element);
    let values = || group.series.iter().flat_map(|s| s.values.iter().flatten());
    scale_axis(
        &mut axis,
        values().copied().fold(f64::INFINITY, f64::min),
        values().copied().fold(f64::NEG_INFINITY, f64::max),
        true,
        5.0,
    );
    let writer = Writer::new(ctx, base);
    let margin = writer.line_height() * 1.6;
    let radius = (room.w.min(room.h) / 2.0 - margin).max(4.0);
    let center = (room.x + room.w / 2.0, room.y + room.h / 2.0);
    let at = |i: usize, f: f32| {
        let a = std::f32::consts::TAU * i as f32 / count as f32;
        (
            center.0 + radius * f * a.sin(),
            center.1 - radius * f * a.cos(),
        )
    };
    let ring = |value: &dyn Fn(usize) -> Option<f32>| {
        let mut path = PathBuilder::new();
        let mut started = false;
        for i in 0..count {
            let Some(f) = value(i) else { continue };
            let p = at(i, f);
            if started {
                path.line_to(p.0, p.1);
            } else {
                path.move_to(p.0, p.1);
                started = true;
            }
        }
        if started {
            path.close();
        }
        path.finish()
    };
    let grid = grid_line(ctx, axis_element.child("majorGridlines"));
    for tick in axis.ticks() {
        if let Some(path) = ring(&|_| Some(axis.fraction(tick))) {
            grid.draw(&path, out);
        }
    }
    for (i, name) in chart.categories.iter().enumerate() {
        let p = at(i, 1.0);
        out.extend(Op::line(
            center,
            p,
            Stroke::solid(grid.paint.color().unwrap_or(Color::rgb(217, 217, 217)), 0.5),
        ));
        let a = std::f32::consts::TAU * i as f32 / count as f32;
        let side = if a.sin().abs() < 0.1 {
            Side::Center
        } else if a.sin() > 0.0 {
            Side::Left
        } else {
            Side::Right
        };
        writer.draw(
            name,
            p.0 + a.sin() * 5.0,
            p.1 - a.cos() * writer.line_height() * 0.9,
            side,
            out,
        );
    }
    let filled = group.element.val("radarStyle") == Some("filled");
    for (order, series) in group.series.iter().enumerate() {
        let look = look(ctx, group, series, None);
        let value = |i: usize| {
            series
                .values
                .get(i)
                .copied()
                .flatten()
                .map(|v| axis.fraction(v))
        };
        if let Some(path) = ring(&value) {
            if filled {
                look.fill.fill(&path, room, Default::default(), out);
            }
            look.line.draw(&path, out);
        }
        if let Some(marker) = marker_of(ctx, group, series, order) {
            for i in 0..count {
                if let Some(f) = value(i) {
                    let p = at(i, f);
                    marker.draw(p.0, p.1, out);
                }
            }
        }
    }
    if !axis.deleted {
        let ticks = Writer::new(ctx, &apply_text(ctx, base, Some(axis_element)));
        for tick in axis.ticks() {
            let p = at(0, axis.fraction(tick));
            ticks.draw(
                &format_number(tick, &axis.format),
                p.0 - 4.0,
                p.1,
                Side::Right,
                out,
            );
        }
    }
}

fn grid_line(ctx: &Ctx<'_>, e: Option<&Element>) -> Line {
    let mut line = Line::solid(Color::rgb(0xd9, 0xd9, 0xd9), 0.75);
    if let Some(ln) = e.and_then(|e| e.path(&["spPr", "ln"])) {
        line.apply(ctx, ln, None);
    }
    line
}

fn read_axis(e: &Element) -> Axis<'_> {
    let position = e.val("axPos").unwrap_or("b");
    Axis {
        id: e.val("axId").unwrap_or_default().to_owned(),
        element: e,
        is_value: e.is("valAx"),
        deleted: e
            .child("delete")
            .is_some_and(|d| d.flag("val") != Some(false)),
        reversed: e.path(&["scaling"]).and_then(|s| s.val("orientation")) == Some("maxMin"),
        min: 0.0,
        max: 1.0,
        unit: 0.0,
        log: false,
        far: matches!(position, "r" | "t"),
        format: e
            .child("numFmt")
            .and_then(|f| f.attr("formatCode"))
            .unwrap_or("General")
            .to_owned(),
    }
}

/// Stacked positions of every value: from and to along the value axis.
fn stacks(group: &Group<'_>, count: usize) -> Vec<Vec<Option<(f64, f64)>>> {
    let mut positive = vec![0.0f64; count];
    let mut negative = vec![0.0f64; count];
    let totals: Vec<f64> = (0..count)
        .map(|i| {
            group
                .series
                .iter()
                .filter_map(|s| s.values.get(i).copied().flatten())
                .map(f64::abs)
                .sum()
        })
        .collect();
    group
        .series
        .iter()
        .map(|series| {
            (0..count)
                .map(|i| {
                    let value = series.values.get(i).copied().flatten();
                    if !group.is_stacked() {
                        return value.map(|v| (0.0, v));
                    }
                    // Gaps count as zero so areas stay connected.
                    let value = match (value, group.kind) {
                        (Some(v), _) => v,
                        (None, Kind::Area) => 0.0,
                        _ => return None,
                    };
                    let value = if group.is_percent() {
                        if totals[i] > 0.0 {
                            value / totals[i]
                        } else {
                            0.0
                        }
                    } else {
                        value
                    };
                    let sum = if value >= 0.0 {
                        &mut positive[i]
                    } else {
                        &mut negative[i]
                    };
                    let from = *sum;
                    *sum += value;
                    Some((from, *sum))
                })
                .collect()
        })
        .collect()
}

struct LabelRow {
    /// Labels turned by this many degrees.
    angle: f32,
    /// Every n-th label is shown.
    skip: usize,
    /// Space the labels take away from the axis.
    depth: f32,
}

/// Decides how category labels fit under an axis of `length` points.
fn fit_labels(writer: &Writer<'_, '_>, names: &[String], length: f32, axis: &Element) -> LabelRow {
    let line = writer.line_height();
    let slot = length / names.len().max(1) as f32;
    let widest = names
        .iter()
        .take(400)
        .map(|n| writer.size(n).0)
        .fold(0.0, f32::max);
    let fixed_skip = axis
        .val("tickLblSkip")
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|s| *s > 0);
    if let Some(angle) = text_angle(axis).filter(|a| *a != 0.0) {
        let (s, c) = angle.to_radians().sin_cos();
        return LabelRow {
            angle,
            skip: fixed_skip.unwrap_or(1),
            depth: widest * s.abs() + line * c.abs(),
        };
    }
    let word = names
        .iter()
        .take(400)
        .flat_map(|n| n.split_whitespace())
        .map(|w| writer.size(w).0)
        .fold(0.0, f32::max);
    if word <= slot * 0.98 || fixed_skip.is_some() {
        let lines = names
            .iter()
            .take(400)
            .map(|n| {
                writer
                    .layout(n, slot.max(word) * 0.98, Align::Center)
                    .height
            })
            .fold(line, f32::max);
        return LabelRow {
            angle: 0.0,
            skip: fixed_skip.unwrap_or(1),
            depth: lines.min(line * 4.0),
        };
    }
    let needed = line * 1.1;
    if names.len() > 12 && widest < slot * 6.0 {
        // Long runs such as dates read better thinned out than turned.
        let skip = ((widest + line * 0.6) / slot).ceil().max(1.0) as usize;
        return LabelRow {
            angle: 0.0,
            skip,
            depth: line,
        };
    }
    LabelRow {
        angle: -45.0,
        skip: (needed / slot).ceil().max(1.0) as usize,
        depth: (widest + line) * std::f32::consts::FRAC_1_SQRT_2,
    }
}

fn draw_plot(
    ctx: &Ctx<'_>,
    chart: &Chart<'_>,
    base: &RunProps,
    room: Rect,
    whole: Rect,
    out: &mut Vec<Op>,
) {
    let mut axes: Vec<Axis<'_>> = chart
        .plot
        .elements()
        .filter(|e| matches!(e.local(), "valAx" | "catAx" | "dateAx" | "serAx"))
        .take(8)
        .map(read_axis)
        .collect();
    let transposed = chart.groups.iter().any(|g| g.kind == Kind::Bar);
    let number_x = chart.groups.iter().all(|g| g.kind.has_number_x());
    let count = chart.categories.len().max(1);
    let stacked: Vec<_> = chart.groups.iter().map(|g| stacks(g, count)).collect();

    // Work out the range of every value axis.
    let tick_size = base.size * 2.6;
    let (across, along) = if transposed {
        (room.h, room.w)
    } else {
        (room.w, room.h)
    };
    for axis in &mut axes {
        if !axis.is_value {
            continue;
        }
        let horizontal = number_x && matches!(axis.element.val("axPos"), Some("b" | "t"));
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut from_zero = false;
        let mut is_percent = false;
        for (g, group) in chart.groups.iter().enumerate() {
            if !group.axes.contains(&axis.id) {
                continue;
            }
            from_zero |= matches!(group.kind, Kind::Column | Kind::Bar | Kind::Area);
            is_percent |= group.is_percent();
            if horizontal {
                for x in group.series.iter().flat_map(|s| s.xs.iter().flatten()) {
                    low = low.min(x.unwrap_or(low));
                    high = high.max(x.unwrap_or(high));
                }
            } else {
                for (from, to) in stacked[g].iter().flatten().flatten() {
                    let from = if group.is_stacked() { *from } else { *to };
                    low = low.min(from).min(*to);
                    high = high.max(from).max(*to);
                }
            }
        }
        let length = if horizontal { across } else { along };
        let per_tick = if horizontal || transposed {
            tick_size * 1.8
        } else {
            tick_size
        };
        scale_axis(axis, low, high, from_zero, length / per_tick);
        if is_percent {
            let scaling = axis.element.child("scaling");
            if scaling.is_none_or(|s| s.child("max").is_none()) {
                axis.max = if high > 0.0 { 1.0 } else { 0.0 };
                axis.min = if low < 0.0 { -1.0 } else { 0.0 };
                axis.unit =
                    nice((axis.max - axis.min) / f64::from((length / per_tick).clamp(2.0, 10.0)));
            }
            if axis.format.eq_ignore_ascii_case("general") {
                axis.format = "0%".into();
            }
        }
        let linked = axis
            .element
            .child("numFmt")
            .is_none_or(|f| f.flag("sourceLinked") == Some(true));
        if linked && !is_percent {
            let source = chart
                .groups
                .iter()
                .filter(|g| g.axes.contains(&axis.id))
                .flat_map(|g| g.series.iter())
                .map(|s| s.format.as_str())
                .find(|f| !f.is_empty());
            if let (Some(source), false) = (source, horizontal) {
                axis.format = source.to_owned();
            }
        }
    }

    // Reserve space for axis titles and labels.
    let shown = |a: &Axis<'_>| !a.deleted && a.element.val("tickLblPos") != Some("none");
    let is_vertical = |a: &Axis<'_>| matches!(a.element.val("axPos"), Some("l" | "r"));
    let mut plot = room;
    let mut titles = Vec::new();
    for axis in axes.iter().filter(|a| !a.deleted) {
        let Some(title) = axis.element.child("title") else {
            continue;
        };
        let text = match title.path(&["tx", "rich"]) {
            Some(rich) => rich
                .named("p")
                .map(Element::text)
                .collect::<Vec<_>>()
                .join("\n"),
            None => {
                let linked = labels(title.child("tx")).join(" ");
                if linked.is_empty() {
                    "Axis Title".into()
                } else {
                    linked
                }
            }
        };
        let mut run = base.clone();
        run.bold = true;
        let run = apply_text(ctx, &run, Some(title));
        let vertical = is_vertical(axis);
        let limit = if vertical { room.h } else { room.w };
        let (ops, size) = rich_text(ctx, title, &text, &run, limit);
        let depth = size.1 + 4.0;
        titles.push((ops, size, vertical, axis.far));
        match (vertical, axis.far) {
            (true, false) => {
                plot.x += depth;
                plot.w -= depth;
            }
            (true, true) => plot.w -= depth,
            (false, false) => plot.h -= depth,
            (false, true) => {
                plot.y += depth;
                plot.h -= depth;
            }
        }
    }
    let outer = plot;
    let names: Vec<String> = chart.categories.clone();
    let tick_text = |axis: &Axis<'_>| -> Vec<String> {
        axis.ticks()
            .iter()
            .map(|t| format_number(*t, &axis.format))
            .collect()
    };
    let gap = 4.0;
    let half_line = Writer::new(ctx, base).line_height() / 2.0;
    let mut has_top = false;
    let mut end_room = 0.0f32;
    for axis in axes.iter().filter(|a| shown(a)) {
        let writer = Writer::new(ctx, &apply_text(ctx, base, Some(axis.element)));
        let vertical = is_vertical(axis);
        if vertical {
            let texts = if axis.is_value {
                tick_text(axis)
            } else {
                names.clone()
            };
            let widest = texts
                .iter()
                .take(400)
                .map(|t| writer.size(t).0)
                .fold(0.0, f32::max)
                .min(room.w * 0.4);
            let depth = widest + gap;
            if !axis.far {
                plot.x += depth;
            }
            plot.w -= depth;
        } else {
            let depth = if axis.is_value {
                let texts = tick_text(axis);
                end_room = texts
                    .last()
                    .map_or(0.0, |t| writer.size(t).0 / 2.0)
                    .max(end_room);
                writer.line_height()
            } else {
                fit_labels(&writer, &names, plot.w, axis.element).depth
            } + gap;
            if axis.far {
                plot.y += depth;
                has_top = true;
            }
            plot.h -= depth;
        }
    }
    if !has_top {
        plot.y += half_line;
        plot.h -= half_line;
    }
    if number_x || transposed {
        plot.w -= end_room;
    }
    if let Some([x, y, w, h]) = manual(chart.plot)
        && let (Some(x), Some(y), Some(w), Some(h)) = (x, y, w, h)
    {
        let given = Rect::new(x * whole.w, y * whole.h, w * whole.w, h * whole.h);
        let inner = chart
            .plot
            .path(&["layout", "manualLayout"])
            .and_then(|l| l.val("layoutTarget"))
            == Some("inner");
        plot = if inner {
            given
        } else {
            Rect::new(
                given.x + (plot.x - outer.x),
                given.y + (plot.y - outer.y),
                given.w - (outer.w - plot.w),
                given.h - (outer.h - plot.h),
            )
        };
    }
    plot.w = plot.w.max(4.0);
    plot.h = plot.h.max(4.0);

    for (ops, size, vertical, far) in titles {
        if vertical {
            let x = if far {
                room.x + room.w - size.1
            } else {
                room.x
            };
            out.push(Op::Group {
                transform: Transform::from_row(
                    0.0,
                    -1.0,
                    1.0,
                    0.0,
                    x,
                    plot.y + plot.h / 2.0 + size.0 / 2.0,
                ),
                clip: None,
                opacity: 1.0,
                ops,
            });
        } else {
            let y = if far {
                room.y
            } else {
                room.y + room.h - size.1
            };
            out.push(moved(ops, plot.x + plot.w / 2.0 - size.0 / 2.0, y));
        }
    }
    paint_box(ctx, chart.plot.child("spPr"), plot, out);

    // `a` runs along the category axis and `v` along the value axis, both from 0 to 1.
    let point = |a: f32, v: f32| {
        if transposed {
            (plot.x + v * plot.w, plot.y + plot.h - a * plot.h)
        } else {
            (plot.x + a * plot.w, plot.y + plot.h - v * plot.h)
        }
    };
    let find = |group: &Group<'_>, value: bool| {
        axes.iter().find(|a| {
            group.axes.contains(&a.id)
                && if number_x {
                    matches!(a.element.val("axPos"), Some("l" | "r")) == value
                } else {
                    a.is_value == value
                }
        })
    };
    let middle_on_ticks = |axis: &Axis<'_>| {
        // The value axis says whether categories sit between its tick marks.
        let crossing = axis.element.val("crossAx");
        axes.iter()
            .find(|a| a.is_value && Some(a.id.as_str()) == crossing)
            .and_then(|a| a.element.val("crossBetween"))
            == Some("midCat")
            && count > 1
            && chart
                .groups
                .iter()
                .all(|g| !matches!(g.kind, Kind::Column | Kind::Bar))
    };
    let category_place = |axis: Option<&Axis<'_>>, i: f32| {
        let f = if axis.is_some_and(middle_on_ticks) {
            i / (count - 1) as f32
        } else {
            (i + 0.5) / count as f32
        };
        if axis.is_some_and(|a| a.reversed) {
            1.0 - f
        } else {
            f
        }
    };

    for axis in &axes {
        let along_value = if number_x {
            is_vertical(axis)
        } else {
            axis.is_value
        };
        if let Some(grid) = axis.element.child("majorGridlines") {
            let line = grid_line(ctx, Some(grid));
            let places: Vec<f32> = if axis.is_value {
                axis.ticks().iter().map(|t| axis.fraction(*t)).collect()
            } else {
                (0..=count).map(|i| i as f32 / count as f32).collect()
            };
            for f in places {
                let (from, to) = if along_value {
                    (point(0.0, f), point(1.0, f))
                } else {
                    (point(f, 0.0), point(f, 1.0))
                };
                let mut path = PathBuilder::new();
                path.move_to(from.0, from.1);
                path.line_to(to.0, to.1);
                if let Some(path) = path.finish() {
                    line.draw(&path, out);
                }
            }
        }
    }

    // Areas go behind bars, and lines and points in front.
    let mut order: Vec<usize> = (0..chart.groups.len()).collect();
    order.sort_by_key(|g| match chart.groups[*g].kind {
        Kind::Area => 0,
        Kind::Column | Kind::Bar => 1,
        _ => 2,
    });
    let mut texts = Vec::new();
    let mut data = Vec::new();
    for g in order {
        let group = &chart.groups[g];
        let Some(value_axis) = find(group, true) else {
            continue;
        };
        let category_axis = find(group, false);
        let base_line = value_axis.fraction(value_axis.base());
        let series_count = group.series.len().max(1);
        let spot = |s: usize, i: usize| -> Option<(f32, f32, f32)> {
            let series = &group.series[s];
            if group.kind.has_number_x() {
                let y = series.values.get(i).copied().flatten()?;
                let x = match &series.xs {
                    Some(xs) => xs.get(i).copied().flatten()?,
                    None => i as f64 + 1.0,
                };
                let a = category_axis?.fraction(x);
                return Some((a, value_axis.fraction(y), 0.0));
            }
            let (from, to) = (*stacked[g][s].get(i)?)?;
            let from = if group.is_stacked() {
                value_axis.fraction(from)
            } else {
                base_line
            };
            Some((
                category_place(category_axis, i as f32),
                value_axis.fraction(to),
                from,
            ))
        };
        for (s, series) in group.series.iter().enumerate() {
            let labels = label_settings(ctx, group, series, base);
            let main = look(ctx, group, series, None);
            let points = series.values.len().min(MAX_POINTS);
            match group.kind {
                Kind::Column | Kind::Bar => {
                    let number = |name, default: f32| {
                        group
                            .element
                            .child(name)
                            .and_then(|e| e.attr("val"))
                            .and_then(|v| v.trim_end_matches('%').parse::<f32>().ok())
                            .unwrap_or(default)
                    };
                    let gap = number("gapWidth", 150.0).clamp(0.0, 500.0) / 100.0;
                    let overlap = if group.is_stacked() {
                        1.0
                    } else {
                        number("overlap", 0.0).clamp(-100.0, 100.0) / 100.0
                    };
                    let slots = if group.is_stacked() {
                        1.0
                    } else {
                        1.0 + (series_count - 1) as f32 * (1.0 - overlap)
                    };
                    let bar = 1.0 / count as f32 / (slots + gap);
                    let first = -bar * slots / 2.0;
                    let mut offset = if group.is_stacked() {
                        first
                    } else {
                        first + bar * (1.0 - overlap) * s as f32
                    };
                    if category_axis.is_some_and(|a| a.reversed) {
                        offset = -offset - bar;
                    }
                    for i in 0..points {
                        let Some((a, to, from)) = spot(s, i) else {
                            continue;
                        };
                        let look = look(ctx, group, series, Some(i));
                        let (p, q) = (point(a + offset, from), point(a + offset + bar, to));
                        let area = Rect::new(
                            p.0.min(q.0),
                            p.1.min(q.1),
                            (p.0 - q.0).abs(),
                            (p.1 - q.1).abs(),
                        );
                        if let Some(path) = area.to_path() {
                            look.fill.fill(&path, area, Default::default(), &mut data);
                            look.line.draw(&path, &mut data);
                        }
                        if let Some(labels) = &labels
                            && let Some((text, own)) =
                                point_label(ctx, labels, chart, series, i, None)
                        {
                            let negative = series.values[i].is_some_and(|v| v < 0.0);
                            texts.push(bar_label(
                                text,
                                own,
                                area,
                                transposed,
                                negative != value_axis.reversed,
                                group.is_stacked(),
                                look.color(),
                            ));
                        }
                    }
                }
                Kind::Line | Kind::Scatter | Kind::Stock => {
                    let smooth = series
                        .element
                        .child("smooth")
                        .is_some_and(|m| m.flag("val") != Some(false));
                    let span = chart.chart.val("dispBlanksAs") == Some("span");
                    let mut runs: Vec<Vec<(f32, f32)>> = vec![Vec::new()];
                    for i in 0..points {
                        match spot(s, i) {
                            Some((a, v, _)) => {
                                if let Some(run) = runs.last_mut() {
                                    run.push(point(a, v));
                                }
                            }
                            None if !span => runs.push(Vec::new()),
                            None => {}
                        }
                    }
                    let connected = group.kind != Kind::Scatter
                        || group.element.val("scatterStyle") != Some("lineMarker")
                        || series
                            .element
                            .path(&["spPr", "ln"])
                            .is_none_or(|ln| ln.child("noFill").is_none());
                    if connected {
                        for run in &runs {
                            if let Some(path) = line_path(run, smooth) {
                                main.line.draw(&path, &mut data);
                            }
                        }
                    }
                    if series.element.child("trendline").is_some() {
                        trend_line(ctx, series, &runs, plot, &main, &mut data);
                    }
                    let marker = marker_of(ctx, group, series, s);
                    for i in 0..points {
                        let Some((a, v, _)) = spot(s, i) else {
                            continue;
                        };
                        let p = point(a, v);
                        if let Some(marker) = &marker {
                            marker.draw(p.0, p.1, &mut data);
                        }
                        if let Some(labels) = &labels
                            && let Some((text, own)) =
                                point_label(ctx, labels, chart, series, i, None)
                        {
                            texts.push(spot_label(text, own, p, 5.0, plot));
                        }
                    }
                }
                Kind::Area => {
                    let mut top = Vec::new();
                    let mut bottom = Vec::new();
                    for i in 0..count {
                        let (a, to, from) = spot(s, i).unwrap_or((
                            category_place(category_axis, i as f32),
                            base_line,
                            base_line,
                        ));
                        top.push(point(a, to));
                        bottom.push(point(a, from));
                    }
                    let mut path = PathBuilder::new();
                    for (i, p) in top.iter().chain(bottom.iter().rev()).enumerate() {
                        if i == 0 {
                            path.move_to(p.0, p.1);
                        } else {
                            path.line_to(p.0, p.1);
                        }
                    }
                    path.close();
                    if let Some(path) = path.finish() {
                        main.fill.fill(&path, plot, Default::default(), &mut data);
                        main.line.draw(&path, &mut data);
                    }
                    if let Some(labels) = &labels {
                        for i in 0..points {
                            if let Some((text, own)) =
                                point_label(ctx, labels, chart, series, i, None)
                                && let (Some(t), Some(b)) = (top.get(i), bottom.get(i))
                            {
                                let middle = (t.0, f32::midpoint(t.1, b.1));
                                texts.push(PlacedLabel {
                                    text,
                                    settings: own,
                                    at: middle,
                                    side: Side::Center,
                                    on: Some(main.color()),
                                    lift: 0.0,
                                });
                            }
                        }
                    }
                }
                Kind::Bubble => {
                    let largest = group
                        .series
                        .iter()
                        .flat_map(|s| s.sizes.iter().flatten())
                        .fold(0.0f64, |a, b| a.max(b.abs()));
                    let scale = group
                        .element
                        .child("bubbleScale")
                        .and_then(|e| e.num("val"))
                        .unwrap_or(100.0)
                        / 100.0;
                    let biggest = plot.w.min(plot.h) * 0.125 * scale;
                    for i in 0..points {
                        let Some((a, v, _)) = spot(s, i) else {
                            continue;
                        };
                        let size = series.sizes.get(i).copied().flatten().unwrap_or(1.0);
                        let r = biggest * ((size.abs() / largest.max(1e-12)).sqrt() as f32);
                        let p = point(a, v);
                        let look = look(ctx, group, series, Some(i));
                        if let Some(path) = PathBuilder::from_circle(p.0, p.1, r.max(0.5)) {
                            let area = Rect::new(p.0 - r, p.1 - r, r * 2.0, r * 2.0);
                            look.fill.fill(&path, area, Default::default(), &mut data);
                            look.line.draw(&path, &mut data);
                        }
                        if let Some(labels) = &labels
                            && let Some((text, own)) =
                                point_label(ctx, labels, chart, series, i, None)
                        {
                            texts.push(spot_label(text, own, p, r + 1.0, plot));
                        }
                    }
                }
                _ => {}
            }
            if series.element.child("errBars").is_some() {
                ctx.note("Chart error bars are not drawn.");
            }
        }
        if group.kind == Kind::Stock {
            stock_bars(ctx, group, count, &spot, &point, &mut data);
        }
    }
    let clip = Rect::new(plot.x - 6.0, plot.y - 6.0, plot.w + 12.0, plot.h + 12.0);
    out.push(Op::Group {
        transform: Transform::identity(),
        clip: clip.to_path(),
        opacity: 1.0,
        ops: data,
    });

    for axis in &axes {
        draw_axis(
            ctx,
            axis,
            &axes,
            base,
            plot,
            number_x,
            transposed,
            &names,
            &category_place,
            &point,
            out,
        );
    }
    for label in texts {
        label.draw(ctx, out);
    }
}

#[expect(clippy::too_many_arguments, reason = "one call site")]
fn draw_axis(
    ctx: &Ctx<'_>,
    axis: &Axis<'_>,
    axes: &[Axis<'_>],
    base: &RunProps,
    plot: Rect,
    number_x: bool,
    transposed: bool,
    names: &[String],
    category_place: &dyn Fn(Option<&Axis<'_>>, f32) -> f32,
    point: &dyn Fn(f32, f32) -> (f32, f32),
    out: &mut Vec<Op>,
) {
    if axis.deleted || axis.element.is("serAx") {
        return;
    }
    let vertical = matches!(axis.element.val("axPos"), Some("l" | "r"));
    let along_value = if number_x { vertical } else { axis.is_value };
    // Where this axis crosses the other one.
    let other = axes
        .iter()
        .find(|a| Some(a.id.as_str()) == axis.element.val("crossAx"));
    let crossing = match other {
        Some(other) => {
            let fixed = axis.element.val("crossesAt").and_then(|v| v.parse().ok());
            match (fixed, axis.element.val("crosses"), other.is_value) {
                (Some(at), _, true) => other.fraction(at).clamp(0.0, 1.0),
                (_, Some("max"), _) => {
                    if other.reversed {
                        0.0
                    } else {
                        1.0
                    }
                }
                (_, Some("min"), true) => other.fraction(other.min),
                (_, _, true) => other.fraction(other.base()),
                _ => {
                    if other.reversed {
                        1.0
                    } else {
                        0.0
                    }
                }
            }
        }
        None => f32::from(u8::from(axis.far)),
    };
    let mut line = Line::solid(Color::rgb(0xbf, 0xbf, 0xbf), 0.75);
    if let Some(ln) = axis.element.path(&["spPr", "ln"]) {
        line.apply(ctx, ln, None);
    }
    let (from, to) = if along_value {
        (point(crossing, 0.0), point(crossing, 1.0))
    } else {
        (point(0.0, crossing), point(1.0, crossing))
    };
    let mut path = PathBuilder::new();
    path.move_to(from.0, from.1);
    path.line_to(to.0, to.1);
    if let Some(path) = path.finish() {
        line.draw(&path, out);
    }
    let position = axis.element.val("tickLblPos").unwrap_or("nextTo");
    if position == "none" {
        return;
    }
    let writer = Writer::new(ctx, &apply_text(ctx, base, Some(axis.element)));
    let gap = 4.0;
    // Labels sit at the low side unless the axis itself is on the other one.
    let turned = other.is_some_and(|o| o.reversed);
    let high = match position {
        "low" => turned,
        "high" => !turned,
        _ => crossing > 0.99 && (axis.far || turned),
    };
    let edge = if matches!(position, "low" | "high") {
        if vertical {
            if high { plot.x + plot.w } else { plot.x }
        } else if high {
            plot.y
        } else {
            plot.y + plot.h
        }
    } else if vertical {
        from.0
    } else {
        from.1
    };
    let mut put = |text: &str, along: f32, row: &LabelRow, slot: f32| {
        let (x, y) = if along_value {
            point(0.0, along)
        } else {
            point(along, 0.0)
        };
        if vertical {
            if high {
                writer.draw(text, edge + gap, y, Side::Left, out);
            } else {
                writer.draw(text, edge - gap, y, Side::Right, out);
            }
        } else if row.angle != 0.0 {
            let y = if high { edge - gap } else { edge + gap };
            let side = if row.angle < 0.0 {
                Side::Right
            } else {
                Side::Left
            };
            let drop = writer.style.size * 0.4;
            writer.draw_turned(text, (x, y + drop), row.angle, side, out);
        } else {
            let layout = writer.layout(text, slot, Align::Center);
            let y = if high {
                edge - gap - layout.height
            } else {
                edge + gap
            };
            layout.draw(x - slot / 2.0, y, out);
        }
    };
    if axis.is_value {
        let row = LabelRow {
            angle: 0.0,
            skip: 1,
            depth: 0.0,
        };
        for tick in axis.ticks() {
            let text = format_number(tick, &axis.format);
            put(&text, axis.fraction(tick), &row, plot.w.max(200.0));
        }
    } else {
        let row = if transposed {
            let skip = (names.len() as f32 * writer.line_height() / plot.h)
                .ceil()
                .max(1.0) as usize;
            LabelRow {
                angle: 0.0,
                skip,
                depth: 0.0,
            }
        } else {
            fit_labels(&writer, names, plot.w, axis.element)
        };
        let slot = plot.w / names.len().max(1) as f32 * row.skip as f32;
        for (i, name) in names.iter().enumerate().step_by(row.skip.max(1)) {
            put(name, category_place(Some(axis), i as f32), &row, slot);
        }
    }
}

struct PlacedLabel {
    text: String,
    settings: LabelSettings,
    at: (f32, f32),
    side: Side,
    /// The color behind the label when it sits on a shape.
    on: Option<Color>,
    /// How far above (or below) the point the label's middle goes, in line heights.
    lift: f32,
}

impl PlacedLabel {
    fn draw(&self, ctx: &Ctx<'_>, out: &mut Vec<Op>) {
        let mut writer = Writer::new(ctx, &self.settings.run);
        if let (Some(color), false) = (self.on, self.settings.has_color) {
            writer.style.color = readable_on(color);
        }
        let y = self.at.1 - self.lift * writer.line_height();
        writer.draw(&self.text, self.at.0, y, self.side, out);
    }
}

fn bar_label(
    text: String,
    settings: LabelSettings,
    bar: Rect,
    horizontal: bool,
    negative: bool,
    stacked: bool,
    color: Color,
) -> PlacedLabel {
    let default = if stacked { "ctr" } else { "outEnd" };
    let position = settings.position.clone().unwrap_or_else(|| default.into());
    let (cx, cy) = (bar.x + bar.w / 2.0, bar.y + bar.h / 2.0);
    let gap = 3.0;
    let inside = position != "outEnd";
    // The end the bar grows toward, and which way that is.
    let toward = if negative { -1.0 } else { 1.0 };
    let (at, side, lift) = if horizontal {
        let (base, end) = if negative {
            (bar.x + bar.w, bar.x)
        } else {
            (bar.x, bar.x + bar.w)
        };
        let outward = if negative { Side::Right } else { Side::Left };
        let inward = if negative { Side::Left } else { Side::Right };
        match position.as_str() {
            "ctr" => ((cx, cy), Side::Center, 0.0),
            "inEnd" => ((end - gap * toward, cy), inward, 0.0),
            "inBase" => ((base + gap * toward, cy), outward, 0.0),
            _ => ((end + gap * toward, cy), outward, 0.0),
        }
    } else {
        let (base, end) = if negative {
            (bar.y, bar.y + bar.h)
        } else {
            (bar.y + bar.h, bar.y)
        };
        match position.as_str() {
            "ctr" => ((cx, cy), Side::Center, 0.0),
            "inEnd" => ((cx, end), Side::Center, -0.6 * toward),
            "inBase" => ((cx, base), Side::Center, 0.6 * toward),
            _ => ((cx, end), Side::Center, 0.6 * toward),
        }
    };
    PlacedLabel {
        text,
        settings,
        at,
        side,
        on: inside.then_some(color),
        lift,
    }
}

fn spot_label(
    text: String,
    settings: LabelSettings,
    at: (f32, f32),
    reach: f32,
    plot: Rect,
) -> PlacedLabel {
    let position = settings.position.clone().unwrap_or_else(|| "r".into());
    let (at, side, lift) = match position.as_str() {
        "t" => ((at.0, at.1 - reach + 2.0), Side::Center, 0.6),
        "b" => ((at.0, at.1 + reach - 2.0), Side::Center, -0.6),
        "l" => ((at.0 - reach, at.1), Side::Right, 0.0),
        "ctr" => (at, Side::Center, 0.0),
        _ if at.0 > plot.x + plot.w - 12.0 => ((at.0, at.1 - reach), Side::Center, 0.6),
        _ => ((at.0 + reach, at.1), Side::Left, 0.0),
    };
    PlacedLabel {
        text,
        settings,
        at,
        side,
        on: None,
        lift,
    }
}

fn line_path(points: &[(f32, f32)], smooth: bool) -> Option<Path> {
    let (first, rest) = points.split_first()?;
    if rest.is_empty() {
        return None;
    }
    let mut path = PathBuilder::new();
    path.move_to(first.0, first.1);
    for i in 1..points.len() {
        let p = points[i];
        if smooth {
            let get = |j: isize| points[j.clamp(0, points.len() as isize - 1) as usize];
            let i = i as isize;
            let (a, b, d) = (get(i - 2), get(i - 1), get(i + 1));
            path.cubic_to(
                b.0 + (p.0 - a.0) / 6.0,
                b.1 + (p.1 - a.1) / 6.0,
                p.0 - (d.0 - b.0) / 6.0,
                p.1 - (d.1 - b.1) / 6.0,
                p.0,
                p.1,
            );
        } else {
            path.line_to(p.0, p.1);
        }
    }
    path.finish()
}

/// A straight trend line through the drawn points.
fn trend_line(
    ctx: &Ctx<'_>,
    series: &Series<'_>,
    runs: &[Vec<(f32, f32)>],
    plot: Rect,
    look: &Look,
    out: &mut Vec<Op>,
) {
    let Some(e) = series.element.child("trendline") else {
        return;
    };
    if e.val("trendlineType").unwrap_or("linear") != "linear" {
        ctx.note("Only straight chart trend lines are drawn.");
        return;
    }
    let points: Vec<(f32, f32)> = runs.iter().flatten().copied().collect();
    let n = points.len() as f32;
    if points.len() < 2 {
        return;
    }
    let mean = |f: &dyn Fn(&(f32, f32)) -> f32| points.iter().map(f).sum::<f32>() / n;
    let (mx, my) = (mean(&|p| p.0), mean(&|p| p.1));
    let spread: f32 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    if spread <= 0.0 {
        return;
    }
    let slope = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f32>() / spread;
    let ends = points
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |b, p| {
            (b.0.min(p.0), b.1.max(p.0))
        });
    let y = |x: f32| (my + slope * (x - mx)).clamp(plot.y - 50.0, plot.y + plot.h + 50.0);
    let mut line = Line::solid(look.line.paint.color().unwrap_or(Color::BLACK), 1.5);
    if let Some(ln) = e.path(&["spPr", "ln"]) {
        line.apply(ctx, ln, None);
    }
    if let Some(path) = line_path(&[(ends.0, y(ends.0)), (ends.1, y(ends.1))], false) {
        line.draw(&path, out);
    }
}

/// High-low lines and open-close boxes.
fn stock_bars(
    ctx: &Ctx<'_>,
    group: &Group<'_>,
    count: usize,
    spot: &dyn Fn(usize, usize) -> Option<(f32, f32, f32)>,
    point: &dyn Fn(f32, f32) -> (f32, f32),
    out: &mut Vec<Op>,
) {
    let mut line = Line::solid(ctx.scheme.named("tx1").unwrap_or(Color::BLACK), 0.75);
    if let Some(ln) = group.element.path(&["hiLowLines", "spPr", "ln"]) {
        line.apply(ctx, ln, None);
    }
    let last = group.series.len().saturating_sub(1);
    for i in 0..count {
        let values: Vec<(f32, f32)> = (0..group.series.len())
            .filter_map(|s| spot(s, i).map(|p| (p.0, p.1)))
            .collect();
        let Some(a) = values.first().map(|v| v.0) else {
            continue;
        };
        let low = values.iter().map(|v| v.1).fold(f32::INFINITY, f32::min);
        let high = values.iter().map(|v| v.1).fold(f32::NEG_INFINITY, f32::max);
        if let Some(path) = line_path(&[point(a, low), point(a, high)], false) {
            line.draw(&path, out);
        }
        let half = 0.3 / count as f32;
        if let (Some(open), Some(close), true) = (
            spot(0, i),
            spot(last, i),
            group.element.child("upDownBars").is_some(),
        ) {
            let (p, q) = (point(a - half, open.1), point(a + half, close.1));
            let rect = Rect::new(
                p.0.min(q.0),
                p.1.min(q.1),
                (p.0 - q.0).abs(),
                (p.1 - q.1).abs().max(0.5),
            );
            let up = close.1 >= open.1;
            let name = if up { "upBars" } else { "downBars" };
            let fill = group
                .element
                .path(&["upDownBars", name, "spPr"])
                .and_then(|p| Paint::child(ctx, p, None))
                .unwrap_or(Paint::Solid(if up { Color::WHITE } else { Color::BLACK }));
            if let Some(path) = rect.to_path() {
                fill.fill(&path, rect, Default::default(), out);
                line.draw(&path, out);
            }
        } else if let Some(close) = spot(last, i)
            && let Some(path) = line_path(&[point(a, close.1), point(a + half, close.1)], false)
        {
            line.draw(&path, out);
        }
    }
}

/// The chart's numbers as a table, for reading.
pub fn data_table(chart: &Chart<'_>) -> Vec<Vec<String>> {
    let mut rows = vec![vec![String::new()]];
    for group in &chart.groups {
        for series in &group.series {
            rows[0].push(series.name.clone());
        }
    }
    let by_x = chart.groups.iter().all(|g| g.kind.has_number_x());
    let xs = chart
        .groups
        .first()
        .and_then(|g| g.series.first())
        .and_then(|s| s.xs.as_ref());
    for (i, name) in chart.categories.iter().enumerate() {
        let first = match (by_x, xs.and_then(|x| x.get(i).copied().flatten())) {
            (true, Some(x)) => general(x),
            _ => name.clone(),
        };
        let mut row = vec![first];
        for group in &chart.groups {
            for series in &group.series {
                let value = series.values.get(i).copied().flatten();
                row.push(value.map(general).unwrap_or_default());
            }
        }
        rows.push(row);
    }
    rows
}
