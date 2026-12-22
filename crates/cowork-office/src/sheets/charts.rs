//! Charts on a sheet.

use super::model::Rgb;
use super::styles::Palette;
use super::xml::Element;

const MAX_POINTS: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stacking {
    #[default]
    None,
    Stacked,
    Percent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlotKind {
    Column(Stacking),
    Bar(Stacking),
    Line(Stacking),
    Area(Stacking),
    /// The part of the radius that is cut out of the middle, which makes a doughnut.
    Pie(f32),
    /// Whether the points are joined.
    Scatter(bool),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Series {
    pub name: String,
    pub name_ref: Option<String>,
    pub categories: Vec<String>,
    pub categories_ref: Option<String>,
    /// Horizontal places of scatter points.
    pub xs: Vec<Option<f64>>,
    pub values: Vec<Option<f64>>,
    pub values_ref: Option<String>,
    pub format: String,
    pub color: Option<Rgb>,
    /// Colors of single points, by position.
    pub point_colors: Vec<(usize, Rgb)>,
    pub markers: bool,
    pub smooth: bool,
    /// How thick its line is, in points.
    pub width: Option<f32>,
    pub labels: bool,
    /// Whether the labels show the part of the whole instead of the value.
    pub percent_labels: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plot {
    pub kind: PlotKind,
    pub series: Vec<Series>,
    /// Whether the values are read from the axis on the other side.
    pub secondary: bool,
    /// Percent of a bar's width between groups of bars.
    pub gap: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegendPlace {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Axis {
    pub title: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// The distance between marks.
    pub step: Option<f64>,
    /// The base of a scale with even factors instead of even steps.
    pub log: Option<f64>,
    pub format: String,
    pub hidden: bool,
    /// Whether it stands there without its labels.
    pub bare: bool,
    pub gridlines: bool,
    pub reversed: bool,
}

impl Axis {
    pub fn has_labels(&self) -> bool {
        !self.hidden && !self.bare
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chart {
    pub part: String,
    pub title: String,
    pub plots: Vec<Plot>,
    pub legend: Option<LegendPlace>,
    pub category_axis: Axis,
    pub value_axis: Axis,
    pub second_axis: Axis,
    /// Parts of the chart that are not drawn, in plain words.
    pub missing: Vec<String>,
}

fn cached(e: &Element) -> Vec<Option<String>> {
    let mut points = Vec::new();
    let mut read = |cache: &Element| {
        for point in cache.all("pt").take(MAX_POINTS) {
            let index = point.index("idx").unwrap_or(points.len());
            if index >= MAX_POINTS {
                continue;
            }
            if points.len() <= index {
                points.resize(index + 1, None);
            }
            points[index] = point.child("v").map(Element::text);
        }
        if let Some(count) = cache.child("ptCount").and_then(|c| c.index("val"))
            && points.len() < count.min(MAX_POINTS)
        {
            points.resize(count.min(MAX_POINTS), None);
        }
    };
    for name in ["strCache", "numCache", "strLit", "numLit"] {
        if let Some(cache) = e.child(name) {
            read(cache);
        }
    }
    // Labels in several levels are shown by their innermost one, which comes first.
    if let Some(level) = e.path(&["multiLvlStrCache", "lvl"]) {
        read(level);
    }
    points
}

/// The formula and stored values behind one property of a series.
fn read_data(e: Option<&Element>) -> (Option<String>, Vec<Option<String>>, String) {
    let Some(e) = e else {
        return Default::default();
    };
    let source = e.elements().next().unwrap_or(e);
    let formula = source.child("f").map(Element::text);
    let holder = if source.local().ends_with("Lit") {
        e
    } else {
        source
    };
    let format = source
        .elements()
        .find_map(|c| c.child("formatCode"))
        .or_else(|| source.child("formatCode"))
        .map(Element::text)
        .unwrap_or_default();
    (formula, cached(holder), format)
}

fn numbers(values: Vec<Option<String>>) -> Vec<Option<f64>> {
    let parse = |v: Option<String>| v?.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    values.into_iter().map(parse).collect()
}

fn rich_text(e: &Element) -> String {
    let paragraphs = e.all("p").map(|p| {
        let runs = p.elements().filter(|r| matches!(r.local(), "r" | "fld"));
        runs.filter_map(|r| r.child("t"))
            .map(Element::text)
            .collect::<String>()
    });
    paragraphs.collect::<Vec<_>>().join("\n")
}

fn read_title(e: Option<&Element>) -> Option<String> {
    let tx = e?.child("tx")?;
    if let Some(rich) = tx.child("rich") {
        return Some(rich_text(rich));
    }
    let (_, values, _) = read_data(Some(tx));
    Some(values.into_iter().flatten().collect::<Vec<_>>().join(" "))
}

fn read_series(e: &Element, palette: &Palette, by_line: bool) -> Series {
    let color_of = |e: &Element| -> Option<Rgb> {
        let shape = e.child("spPr")?;
        let line = || shape.child("ln")?.child("solidFill");
        let fill = if by_line {
            line()
        } else {
            shape.child("solidFill").or_else(line)
        };
        palette.drawing_color(fill?)
    };
    let mut series = Series::default();
    if let Some(tx) = e.child("tx") {
        if let Some(name) = tx.child("v") {
            series.name = name.text();
        } else {
            let (formula, values, _) = read_data(Some(tx));
            series.name_ref = formula;
            series.name = values.into_iter().flatten().collect::<Vec<_>>().join(" ");
        }
    }
    let (formula, values, format) = read_data(e.child("cat").or_else(|| e.child("xVal")));
    series.categories_ref = formula;
    series.xs = numbers(values.clone());
    series.categories = values
        .into_iter()
        .map(|v| {
            let v = v.unwrap_or_default();
            match v.parse::<f64>() {
                Ok(number) if !format.is_empty() && format != "General" => {
                    let value = super::model::Value::Number(number);
                    super::numfmt::format_value(&format, &value, false).text
                }
                _ => v,
            }
        })
        .collect();
    let (formula, values, format) = read_data(e.child("val").or_else(|| e.child("yVal")));
    series.values_ref = formula;
    series.values = numbers(values);
    series.format = format;
    // Points without a line between them have only the color of their marks.
    let mark = || e.path(&["marker", "spPr", "solidFill"]);
    series.color = color_of(e).or_else(|| palette.drawing_color(mark().filter(|_| by_line)?));
    series.point_colors = e
        .all("dPt")
        .take(1000)
        .filter_map(|p| Some((p.child("idx")?.index("val")?, color_of(p)?)))
        .collect();
    series.markers = e
        .child("marker")
        .and_then(|m| m.child_val("symbol"))
        .is_none_or(|s| s != "none");
    series.smooth = e.child("smooth").is_some_and(|s| s.flag("val", true));
    let width = e.path(&["spPr", "ln"]).and_then(|l| l.number("w"));
    series.width = width.map(|w| (w / 12_700.0).clamp(0.25, 100.0) as f32);
    let shows = |name: &str| {
        e.child("dLbls")
            .and_then(|l| l.child(name))
            .is_some_and(|c| c.flag("val", true))
    };
    series.percent_labels = shows("showPercent");
    series.labels = series.percent_labels || shows("showVal");
    series
}

fn read_axis(e: &Element, axis: &mut Axis) {
    axis.title = read_title(e.child("title")).unwrap_or_default();
    let scale = e.child("scaling");
    let limit = |name: &str| {
        scale
            .and_then(|s| s.child(name))
            .and_then(|c| c.number("val"))
    };
    axis.min = limit("min");
    axis.max = limit("max");
    axis.log = limit("logBase").filter(|b| (2.0..=1000.0).contains(b));
    let step = e.child("majorUnit").and_then(|u| u.number("val"));
    axis.step = step.filter(|s| s.is_finite() && *s > 0.0);
    axis.bare = e.child_val("tickLblPos").as_deref() == Some("none");
    axis.reversed = scale.and_then(|s| s.child_val("orientation")).as_deref() == Some("maxMin");
    let format = e.child("numFmt");
    axis.format = format
        .filter(|f| !f.flag("sourceLinked", false))
        .and_then(|f| f.attr("formatCode"))
        .unwrap_or_default();
    axis.hidden = e.child("delete").is_some_and(|d| d.flag("val", true));
    axis.gridlines = e.child("majorGridlines").is_some();
}

pub fn read_chart(root: &Element, part: &str, palette: &Palette) -> Chart {
    let mut chart = Chart {
        part: part.to_owned(),
        ..Chart::default()
    };
    let Some(body) = root.child("chart") else {
        return chart;
    };
    let Some(area) = body.child("plotArea") else {
        return chart;
    };
    let ids =
        |e: &Element| -> Vec<String> { e.all("axId").filter_map(|a| a.attr("val")).collect() };
    let mut first_axes: Option<Vec<String>> = None;
    for e in area.elements().filter(|e| e.local().ends_with("Chart")) {
        let stacking = match e.child_val("grouping").as_deref() {
            Some("stacked") => Stacking::Stacked,
            Some("percentStacked") => Stacking::Percent,
            _ => Stacking::None,
        };
        let kind = match e.local() {
            "barChart" | "bar3DChart" => {
                if e.child_val("barDir").as_deref() == Some("bar") {
                    PlotKind::Bar(stacking)
                } else {
                    PlotKind::Column(stacking)
                }
            }
            "lineChart" | "line3DChart" | "stockChart" => PlotKind::Line(stacking),
            "areaChart" | "area3DChart" => PlotKind::Area(stacking),
            "pieChart" | "pie3DChart" | "ofPieChart" => PlotKind::Pie(0.0),
            "doughnutChart" => {
                let hole = e
                    .child("holeSize")
                    .and_then(|h| h.number("val"))
                    .unwrap_or(50.0);
                PlotKind::Pie((hole / 100.0).clamp(0.0, 0.9) as f32)
            }
            "scatterChart" => {
                let joined = e.all("ser").any(|s| {
                    s.path(&["spPr", "ln"])
                        .is_none_or(|l| l.child("noFill").is_none())
                });
                let marks = e.child_val("scatterStyle").as_deref() == Some("marker");
                PlotKind::Scatter(joined && !marks)
            }
            "bubbleChart" => PlotKind::Scatter(false),
            other => {
                chart.missing.push(match other {
                    "radarChart" => "a radar chart".into(),
                    "surfaceChart" | "surface3DChart" => "a surface chart".into(),
                    _ => "a chart of an unknown kind".into(),
                });
                continue;
            }
        };
        if e.all("ser").any(|s| s.child("trendline").is_some()) {
            chart.missing.push("trendlines".into());
        }
        let by_line = matches!(kind, PlotKind::Line(_) | PlotKind::Scatter(_));
        let mut series: Vec<Series> = e
            .all("ser")
            .take(255)
            .map(|s| read_series(s, palette, by_line))
            .collect();
        let shows = |name: &str| {
            e.child("dLbls")
                .and_then(|l| l.child(name))
                .is_some_and(|c| c.flag("val", true))
        };
        let (value, percent) = (shows("showVal"), shows("showPercent"));
        for series in series.iter_mut().filter(|_| value || percent) {
            series.labels = true;
            series.percent_labels |= percent;
        }
        let axes = ids(e);
        let secondary = first_axes.as_ref().is_some_and(|f| *f != axes) && !axes.is_empty();
        first_axes.get_or_insert(axes);
        chart.plots.push(Plot {
            kind,
            series,
            secondary,
            gap: e
                .child("gapWidth")
                .and_then(|g| g.number("val"))
                .unwrap_or(150.0)
                .clamp(0.0, 500.0) as f32,
        });
    }
    let first_axes = first_axes.unwrap_or_default();
    let is_scatter = chart
        .plots
        .iter()
        .any(|p| matches!(p.kind, PlotKind::Scatter(_)));
    let mut has_category = false;
    for e in area.elements().filter(|e| e.local().ends_with("Ax")) {
        let own = e.child_val("axId").unwrap_or_default();
        let position = e.child_val("axPos");
        let across = matches!(position.as_deref(), Some("b" | "t"));
        let is_category = e.local() != "valAx" || (is_scatter && across && !has_category);
        if !first_axes.contains(&own) {
            if !is_category {
                read_axis(e, &mut chart.second_axis);
            }
        } else if is_category {
            has_category = true;
            read_axis(e, &mut chart.category_axis);
        } else {
            read_axis(e, &mut chart.value_axis);
        }
    }
    let untitled = body
        .child("autoTitleDeleted")
        .is_some_and(|e| e.flag("val", true));
    chart.title = read_title(body.child("title")).unwrap_or_else(|| {
        let only = chart
            .plots
            .iter()
            .flat_map(|p| &p.series)
            .collect::<Vec<_>>();
        match only.as_slice() {
            [series] if !untitled => series.name.clone(),
            _ => String::new(),
        }
    });
    chart.legend = body
        .child("legend")
        .map(|l| match l.child_val("legendPos").as_deref() {
            Some("t") => LegendPlace::Top,
            Some("b") => LegendPlace::Bottom,
            Some("l") => LegendPlace::Left,
            _ => LegendPlace::Right,
        });
    chart
}
