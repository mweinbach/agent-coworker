//! The "format_chart" operation: one part of a chart that is there already, such as an axis, a
//! series, its labels, or a trendline.

use serde::Deserialize;
use serde_json::Value as Json;

use super::chart::{self, c, solid, val};
use super::chart_font::{self, FontChange};
use super::chart_look::{
    AXIS, FILLS, LABELS, LEGEND, MARKER, POINT, SHAPE, change_legend, insert_point, line_of,
};
use super::chart_plots;
use super::drawings::{CHART, SERIES, fitting, set_title, wanted_title};
use super::objects::required_color;
use super::ops::present;
use super::{Editor, element, split_range};
use crate::sheets::model::Area;
use crate::sheets::xml::Element;

const SPACE: &[&str] = &[
    "date1904",
    "lang",
    "roundedCorners",
    "AlternateContent",
    "style",
    "clrMapOvr",
    "pivotSource",
    "protection",
    "chart",
    "spPr",
    "txPr",
    "externalData",
    "printSettings",
    "userShapes",
    "extLst",
];
const TITLE: &[&str] = &["tx", "layout", "overlay", "spPr", "txPr", "extLst"];
const PLOT_AREA: &[&str] = &["spPr", "extLst"];
const SCALING: &[&str] = &["logBase", "orientation", "max", "min", "extLst"];
const GRIDLINES: &[&str] = &["spPr", "extLst"];
const LINE: &[&str] = &[
    "noFill",
    "solidFill",
    "gradFill",
    "pattFill",
    "prstDash",
    "custDash",
    "round",
    "bevel",
    "miter",
    "headEnd",
    "tailEnd",
    "extLst",
];
const TREND: &[&str] = &[
    "name",
    "spPr",
    "trendlineType",
    "order",
    "period",
    "forward",
    "backward",
    "intercept",
    "dispRSqr",
    "dispEq",
    "trendlineLbl",
    "extLst",
];
const MARKERS: &[&str] = &[
    "none", "auto", "circle", "square", "diamond", "triangle", "x", "star", "dash", "dot", "plus",
];
const DASHES: [(&str, &str); 8] = [
    ("solid", "solid"),
    ("dot", "sysDot"),
    ("dash", "dash"),
    ("dash_dot", "dashDot"),
    ("dash_dot_dot", "lgDashDotDot"),
    ("long_dash", "lgDash"),
    ("long_dash_dot", "lgDashDot"),
    ("short_dash", "sysDash"),
];
const TRENDS: [(&str, &str); 6] = [
    ("linear", "linear"),
    ("exponential", "exp"),
    ("logarithmic", "log"),
    ("polynomial", "poly"),
    ("power", "power"),
    ("moving_average", "movingAvg"),
];
const POSITIONS: [(&str, &str); 9] = [
    ("center", "ctr"),
    ("inside_end", "inEnd"),
    ("inside_base", "inBase"),
    ("outside_end", "outEnd"),
    ("best_fit", "bestFit"),
    ("above", "t"),
    ("below", "b"),
    ("left", "l"),
    ("right", "r"),
];
const SHOWN: [(&str, &str); 6] = [
    ("legend_key", "showLegendKey"),
    ("value", "showVal"),
    ("category", "showCatName"),
    ("series", "showSerName"),
    ("percent", "showPercent"),
    ("size", "showBubbleSize"),
];
/// Values that are written into a chart instead of coming from cells.
const MAX_VALUES: usize = 1_000;
const MAX_SERIES: usize = 255;
const PARTS: &str = "chart, chart_area, plot_area, title, legend, x_axis, y_axis, second_x_axis, second_y_axis, x_title, y_title, second_x_title, second_y_title, x_gridlines, y_gridlines, x_minor_gridlines, y_minor_gridlines, series, labels, trendline, or group";

/// Null takes a setting back to what the program chooses.
type Setting<T> = Option<Option<T>>;

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ChartChange {
    sheet: Option<String>,
    name: String,
    nth: Option<usize>,
    part: String,
    /// The series and its point or trendline, counted from one.
    series: Option<usize>,
    point: Option<usize>,
    trendline: Option<usize>,
    add: bool,
    delete: bool,
    #[serde(deserialize_with = "present")]
    text: Setting<String>,
    fill: Option<String>,
    line: Option<String>,
    line_width: Option<f64>,
    dash: Option<String>,
    font: Option<FontChange>,
    /// Degrees counterclockwise.
    rotation: Option<i32>,
    overlay: Option<bool>,
    place: Option<String>,
    hidden: Option<bool>,
    #[serde(deserialize_with = "present")]
    min: Setting<f64>,
    #[serde(deserialize_with = "present")]
    max: Setting<f64>,
    #[serde(deserialize_with = "present")]
    major: Setting<f64>,
    #[serde(deserialize_with = "present")]
    minor: Setting<f64>,
    #[serde(deserialize_with = "present")]
    log: Setting<f64>,
    reversed: Option<bool>,
    #[serde(deserialize_with = "present")]
    number_format: Setting<String>,
    gridlines: Option<bool>,
    minor_gridlines: Option<bool>,
    tick_labels: Option<String>,
    ticks: Option<String>,
    minor_ticks: Option<String>,
    crosses: Option<Json>,
    values: Option<Json>,
    categories: Option<Json>,
    #[serde(rename = "type")]
    kind: Option<String>,
    axis: Option<String>,
    smooth: Option<bool>,
    marker: Option<String>,
    marker_size: Option<u32>,
    marker_fill: Option<String>,
    show: Option<Vec<String>>,
    position: Option<String>,
    separator: Option<String>,
    order: Option<u32>,
    period: Option<u32>,
    forward: Option<f64>,
    backward: Option<f64>,
    #[serde(deserialize_with = "present")]
    intercept: Setting<f64>,
    equation: Option<bool>,
    r_squared: Option<bool>,
    stacking: Option<String>,
    gap: Option<u32>,
    overlap: Option<i32>,
    hole: Option<u32>,
    angle: Option<u32>,
    vary_colors: Option<bool>,
    markers: Option<bool>,
    lines: Option<bool>,
    style: Option<u32>,
    blanks: Option<String>,
    hidden_cells: Option<bool>,
}

fn pick(list: &'static [(&str, &str)], what: &str, value: &str) -> Result<&'static str, String> {
    let found = list.iter().find(|p| p.0 == value).map(|p| p.1);
    found.ok_or_else(|| {
        let names: Vec<&str> = list.iter().map(|p| p.0).collect();
        format!(
            "\"{value}\" is not a value for \"{what}\". Use one of: {}.",
            names.join(", ")
        )
    })
}

/// Writes a child with one value, or takes it away.
pub fn set_val(e: &mut Element, name: &str, order: &[&str], value: Option<String>) {
    match value {
        Some(value) => e.ensure_ordered(name, order).set_attr("val", &value),
        None => e.remove_all(name),
    }
}

fn flag(value: bool) -> Option<String> {
    Some(u8::from(value).to_string())
}

impl ChartChange {
    /// Changes the fill and the line of a part.
    fn look(&mut self, holder: &mut Element, order: &[&str], root: &Element) -> Result<(), String> {
        let is_line = self.line.is_some() || self.line_width.is_some() || self.dash.is_some();
        if self.fill.is_none() && !is_line {
            return Ok(());
        }
        let shape = holder.ensure_ordered("spPr", order);
        if let Some(fill) = self.fill.take() {
            shape.retain_elements(|e| !FILLS.contains(&e.local()));
            shape.insert_ordered(fitting(paint(&fill)?, root), SHAPE);
        }
        if !is_line {
            return Ok(());
        }
        let line = line_of(shape, root);
        if let Some(color) = self.line.take() {
            line.retain_elements(|e| !FILLS.contains(&e.local()));
            line.insert_ordered(fitting(paint(&color)?, root), LINE);
        }
        if let Some(width) = self.line_width.take() {
            if !(0.0..=1584.0).contains(&width) {
                return Err("\"line_width\" is between 0 and 1584 points.".into());
            }
            line.set_attr("w", &format!("{:.0}", width * 12_700.0));
        }
        if let Some(dash) = self.dash.take() {
            let dash = pick(&DASHES, "dash", &dash)?;
            line.remove_all("custDash");
            let e = fitting(element("a:", "prstDash").with("val", dash), root);
            line.remove_all("prstDash");
            line.insert_ordered(e, LINE);
        }
        Ok(())
    }

    fn letters(
        &mut self,
        holder: &mut Element,
        order: &[&str],
        root: &Element,
    ) -> Result<(), String> {
        chart_font::change(holder, order, self.font.take(), self.rotation.take(), root)
    }

    /// Whether something was given that the part does not have.
    fn check_rest(&self) -> Result<(), String> {
        let rest = Self {
            sheet: self.sheet.clone(),
            name: self.name.clone(),
            nth: self.nth,
            part: self.part.clone(),
            series: self.series,
            point: self.point,
            trendline: self.trendline,
            add: self.add,
            delete: self.delete,
            ..Self::default()
        };
        if rest == *self {
            return Ok(());
        }
        Err(format!(
            "The part \"{}\" of a chart does not have all of these settings.",
            self.part
        ))
    }

    fn change_axis(&mut self, axis: &mut Element, root: &Element) -> Result<(), String> {
        let is_values = axis.local() == "valAx";
        if let Some(hidden) = self.hidden.take() {
            set_val(axis, "delete", AXIS, flag(hidden));
        }
        for (name, limit) in [("min", self.min.take()), ("max", self.max.take())] {
            if let Some(limit) = limit {
                let limit = limit.map(super::format_number);
                set_val(axis.ensure_ordered("scaling", AXIS), name, SCALING, limit);
            }
        }
        if let Some(base) = self.log.take() {
            if base.is_some_and(|b| !(2.0..=1000.0).contains(&b)) {
                return Err("\"log\" is between 2 and 1000, or null for even steps.".into());
            }
            let base = base.map(super::format_number);
            let scaling = axis.ensure_ordered("scaling", AXIS);
            set_val(scaling, "logBase", SCALING, base);
        }
        if let Some(reversed) = self.reversed.take() {
            let direction = if reversed { "maxMin" } else { "minMax" };
            let scaling = axis.ensure_ordered("scaling", AXIS);
            set_val(scaling, "orientation", SCALING, Some(direction.into()));
        }
        let units = [
            ("majorUnit", self.major.take()),
            ("minorUnit", self.minor.take()),
        ];
        for (name, unit) in units {
            let Some(unit) = unit else { continue };
            if unit.is_some_and(|u| !(u.is_finite() && u > 0.0)) {
                return Err("The distance between marks of an axis is above zero.".into());
            }
            if is_values || axis.local() == "dateAx" {
                set_val(axis, name, AXIS, unit.map(super::format_number));
            } else if name == "majorUnit" {
                // Categories have no numbers, so every so many of them get a mark.
                let step = unit.map(|u| format!("{:.0}", u.clamp(1.0, 31_999.0)));
                set_val(axis, "tickLblSkip", AXIS, step.clone());
                set_val(axis, "tickMarkSkip", AXIS, step);
            }
        }
        if let Some(format) = self.number_format.take() {
            let e = axis.ensure_ordered("numFmt", AXIS);
            e.set_attr("formatCode", format.as_deref().unwrap_or("General"));
            e.set_attr("sourceLinked", if format.is_some() { "0" } else { "1" });
        }
        let lines = [
            ("majorGridlines", self.gridlines.take()),
            ("minorGridlines", self.minor_gridlines.take()),
        ];
        for (name, shown) in lines {
            match shown {
                Some(true) if axis.child(name).is_none() => {
                    let lines = fitting(chart::gridlines(name), root);
                    axis.insert_ordered(lines, AXIS);
                }
                Some(false) => axis.remove_all(name),
                _ => {}
            }
        }
        if let Some(place) = self.tick_labels.take() {
            const PLACES: [(&str, &str); 4] = [
                ("next_to", "nextTo"),
                ("low", "low"),
                ("high", "high"),
                ("none", "none"),
            ];
            let place = pick(&PLACES, "tick_labels", &place)?;
            set_val(axis, "tickLblPos", AXIS, Some(place.into()));
        }
        const TICKS: [(&str, &str); 4] = [
            ("none", "none"),
            ("in", "in"),
            ("out", "out"),
            ("cross", "cross"),
        ];
        for (name, ticks) in [
            ("majorTickMark", self.ticks.take()),
            ("minorTickMark", self.minor_ticks.take()),
        ] {
            if let Some(ticks) = ticks {
                let ticks = pick(&TICKS, "ticks", &ticks)?;
                set_val(axis, name, AXIS, Some(ticks.into()));
            }
        }
        self.look(axis, AXIS, root)?;
        self.letters(axis, AXIS, root)
    }

    fn change_labels(&mut self, labels: &mut Element, root: &Element) -> Result<(), String> {
        labels.remove_all("delete");
        if let Some(format) = self.number_format.take() {
            labels.remove_all("numFmt");
            if let Some(format) = format {
                let e = labels.ensure_ordered("numFmt", LABELS);
                e.set_attr("formatCode", &format);
                e.set_attr("sourceLinked", "0");
            }
        }
        if let Some(position) = self.position.take() {
            let position = pick(&POSITIONS, "position", &position)?;
            set_val(labels, "dLblPos", LABELS, Some(position.into()));
        }
        if let Some(show) = self.show.take() {
            for name in &show {
                pick(&SHOWN, "show", name)?;
            }
            for (name, own) in SHOWN {
                let is_shown = show.iter().any(|s| s == name);
                set_val(labels, own, LABELS, flag(is_shown));
            }
        }
        if let Some(separator) = self.separator.take() {
            labels
                .ensure_ordered("separator", LABELS)
                .set_text(&separator);
        }
        self.look(labels, LABELS, root)?;
        self.letters(labels, LABELS, root)
    }

    fn change_trendline(&mut self, line: &mut Element, root: &Element) -> Result<(), String> {
        if let Some(kind) = self.kind.take() {
            let kind = pick(&TRENDS, "type", &kind)?;
            set_val(line, "trendlineType", TREND, Some(kind.into()));
            // These two belong to one type each.
            if kind != "poly" {
                line.remove_all("order");
            } else if line.child("order").is_none() {
                set_val(line, "order", TREND, Some("2".into()));
            }
            if kind != "movingAvg" {
                line.remove_all("period");
            } else if line.child("period").is_none() {
                set_val(line, "period", TREND, Some("2".into()));
            }
        }
        if let Some(order) = self.order.take() {
            if !(2..=6).contains(&order) {
                return Err("\"order\" is between 2 and 6.".into());
            }
            set_val(line, "order", TREND, Some(order.to_string()));
        }
        if let Some(period) = self.period.take() {
            if !(2..=255).contains(&period) {
                return Err("\"period\" is between 2 and 255.".into());
            }
            set_val(line, "period", TREND, Some(period.to_string()));
        }
        for (name, distance) in [
            ("forward", self.forward.take()),
            ("backward", self.backward.take()),
        ] {
            if let Some(distance) = distance {
                if !(distance.is_finite() && distance >= 0.0) {
                    return Err("A trendline goes on by zero or more.".into());
                }
                let distance = (distance > 0.0).then(|| super::format_number(distance));
                set_val(line, name, TREND, distance);
            }
        }
        if let Some(intercept) = self.intercept.take() {
            let intercept = intercept.map(super::format_number);
            set_val(line, "intercept", TREND, intercept);
        }
        for (name, shown) in [
            ("dispRSqr", self.r_squared.take()),
            ("dispEq", self.equation.take()),
        ] {
            if let Some(shown) = shown {
                set_val(line, name, TREND, flag(shown));
            }
        }
        if let Some(text) = self.text.take() {
            line.remove_all("name");
            if let Some(text) = text {
                line.ensure_ordered("name", TREND).set_text(&text);
            }
        }
        self.look(line, TREND, root)
    }
}

/// A fill with one color, or none.
fn paint(color: &str) -> Result<Element, String> {
    if color == "none" {
        return Ok(element("a:", "noFill"));
    }
    // Without the opacity in front, which charts do not write.
    Ok(solid(&required_color(color)?[2..]))
}

/// The part of a chart that an axis has in the file, by the way it lies and its group.
fn axis_name(part: &str) -> Option<(bool, bool)> {
    let (part, is_second) = match part.strip_prefix("second_") {
        Some(rest) => (rest, true),
        None => (part, false),
    };
    let is_values = part.starts_with("y_");
    (is_values || part.starts_with("x_")).then_some((is_values, is_second))
}

impl Editor<'_> {
    pub fn format_chart(&mut self, change: &ChartChange) -> Result<String, String> {
        let mut change = change.clone();
        let sheet = self.sheet(&change.sheet)?;
        let part = self.chart_part(sheet, &change.name, change.nth)?;
        let sources = self.sources(sheet, &mut change)?;
        let mut doc = self.document(&part)?;
        let root = {
            let mut root = doc.root.clone();
            root.children.clear();
            root
        };
        match change.part.as_str() {
            "chart_area" => {
                change.look(&mut doc.root, SPACE, &root)?;
                change.letters(&mut doc.root, SPACE, &root)?;
            }
            "chart" => {
                if let Some(style) = change.style.take() {
                    if !(1..=48).contains(&style) {
                        return Err("\"style\" is between 1 and 48.".into());
                    }
                    let style = Some(style.to_string());
                    set_val(&mut doc.root, "style", SPACE, style);
                }
                let body = doc.root.child_mut("chart").ok_or("The chart is empty.")?;
                if let Some(blanks) = change.blanks.take() {
                    if !["gap", "zero", "span"].contains(&blanks.as_str()) {
                        return Err("\"blanks\" is gap, zero, or span.".into());
                    }
                    set_val(body, "dispBlanksAs", CHART, Some(blanks));
                }
                if let Some(shown) = change.hidden_cells.take() {
                    set_val(body, "plotVisOnly", CHART, flag(!shown));
                }
            }
            _ => {
                let body = doc.root.child_mut("chart");
                let body = body
                    .filter(|b| b.child("plotArea").is_some())
                    .ok_or("This kind of chart cannot be changed here.")?;
                change_body(&mut change, body, sources, &root)?;
            }
        }
        change.check_rest()?;
        self.file.package.set(&part, doc.to_xml());
        Ok(format!(
            "Changed \"{}\" on sheet \"{}\".",
            change.name,
            self.sheet_name(sheet)
        ))
    }

    /// The name, categories, and values that a series gets, as parts of the file.
    fn sources(&mut self, sheet: usize, change: &mut ChartChange) -> Result<Sources, String> {
        let mut sources = Sources::default();
        if change.part != "series" {
            return Ok(sources);
        }
        if let Some(text) = change.text.take() {
            let text = text.unwrap_or_default();
            // Only a text that starts like a formula or names a sheet means a cell.
            let means_cell = (text.starts_with('=') || text.contains('!'))
                && split_range(text.trim_start_matches('='))
                    .is_ok_and(|(_, a)| Area::parse(&a.replace('$', "")).is_some());
            sources.name = Some(if text.is_empty() {
                None
            } else if means_cell {
                Some(chart::data("tx", &self.chart_range(&text, sheet)?.0, false))
            } else {
                Some(c("tx").with_child(c("v").with_text(&text)))
            });
        }
        for (own, holder, is_values) in [
            (change.values.take(), &mut sources.values, true),
            (change.categories.take(), &mut sources.categories, false),
        ] {
            let Some(own) = own else { continue };
            *holder = Some(match own {
                Json::Null => None,
                Json::String(range) => {
                    let (reference, area) = self.chart_range(&range, sheet)?;
                    if is_values && area.rows() > 1 && area.cols() > 1 {
                        return Err(format!(
                            "\"values\" {area} has to be one row or one column."
                        ));
                    }
                    let book = self.file.read()?;
                    let is_number = is_values || !chart_plots::has_text(&book, &reference);
                    Some(chart::data("val", &reference, is_number))
                }
                Json::Array(list) => Some(literal(&list, is_values)?),
                _ => return Err("Values are a range or a list.".into()),
            });
        }
        Ok(sources)
    }
}

/// What a series shows. Nothing inside takes it away.
#[derive(Default)]
struct Sources {
    name: Option<Option<Element>>,
    values: Option<Option<Element>>,
    categories: Option<Option<Element>>,
}

/// Values that stand in the chart itself.
fn literal(list: &[Json], is_values: bool) -> Result<Element, String> {
    if list.len() > MAX_VALUES {
        return Err(format!(
            "A list in a chart has at most {MAX_VALUES} values."
        ));
    }
    let is_number = is_values || list.iter().all(Json::is_number);
    let mut e = c(if is_number { "numLit" } else { "strLit" });
    if is_number {
        e.push(c("formatCode").with_text("General"));
    }
    e.push(val("ptCount", list.len()));
    for (index, value) in list.iter().enumerate() {
        let text = match value {
            Json::Number(number) => number.to_string(),
            Json::String(text) if !is_number => text.clone(),
            Json::Null => continue,
            _ => return Err("The values of a series are numbers.".into()),
        };
        let point = c("pt").with("idx", index);
        e.push(point.with_child(c("v").with_text(&text)));
    }
    Ok(c("val").with_child(e))
}

fn change_body(
    change: &mut ChartChange,
    body: &mut Element,
    sources: Sources,
    root: &Element,
) -> Result<(), String> {
    let part = change.part.clone();
    match part.as_str() {
        "title" => {
            if let Some(text) = change.text.take() {
                let text = wanted_title(text.as_deref());
                set_title(body, text, CHART, |text| {
                    fitting(chart::title(text, 1400, true, false), root)
                });
                set_val(body, "autoTitleDeleted", CHART, flag(text.is_none()));
            }
            change_title(change, body.child_mut("title"), root)
        }
        "legend" => {
            if let Some(place) = change.place.take() {
                change_legend(body, &place, root)?;
            }
            let Some(legend) = body.child_mut("legend") else {
                return Ok(());
            };
            if let Some(overlay) = change.overlay.take() {
                set_val(legend, "overlay", LEGEND, flag(overlay));
            }
            change.look(legend, LEGEND, root)?;
            change.letters(legend, LEGEND, root)
        }
        _ => {
            let area = body.child_mut("plotArea").ok_or("The chart is empty.")?;
            match part.as_str() {
                "plot_area" => {
                    // The look of the area comes after its plots and axes.
                    if area.child("spPr").is_none() {
                        area.insert_ordered(fitting(c("spPr"), root), PLOT_AREA);
                    }
                    change.look(area, PLOT_AREA, root)
                }
                "series" => change_series(change, area, sources, root),
                "labels" => {
                    let plot = chart_plots::plot_with(area, change.series.unwrap_or(1));
                    let places = plot.map_or(&[][..], chart_plots::label_places);
                    let position = change.position.as_ref();
                    let position = position
                        .map(|p| pick(&POSITIONS, "position", p))
                        .transpose()?;
                    if position.is_some_and(|p| !places.contains(&p)) {
                        return Err("The labels of this type of chart cannot be there.".into());
                    }
                    let ser = series_mut(area, change.series)?;
                    if change.delete {
                        delete_labels(ser, change.point, root);
                        return Ok(());
                    }
                    let labels = labels_mut(ser, root);
                    let labels = match change.point {
                        Some(point) => label_mut(labels, point.max(1) - 1, root),
                        None => labels,
                    };
                    change.change_labels(labels, root)
                }
                "trendline" => change_trendlines(change, area, root),
                "group" => change_group(change, area, root),
                name => {
                    let (is_values, is_second) = axis_name(name)
                        .ok_or_else(|| format!("A chart has no part \"{name}\". Use {PARTS}."))?;
                    let axis = chart_plots::axis_mut(area, is_values, is_second);
                    let axis = axis.ok_or("The chart does not have this axis.")?;
                    if name.ends_with("title") {
                        if let Some(text) = change.text.take() {
                            let place = axis.child_val("axPos");
                            let is_upright = matches!(place.as_deref(), Some("l" | "r"));
                            set_title(axis, wanted_title(text.as_deref()), AXIS, |text| {
                                fitting(chart::title(text, 1000, false, is_upright), root)
                            });
                        }
                        return change_title(change, axis.child_mut("title"), root);
                    }
                    if name.ends_with("gridlines") {
                        let own = if name.contains("minor") {
                            "minorGridlines"
                        } else {
                            "majorGridlines"
                        };
                        let lines = axis.child_mut(own).ok_or("The axis has no such lines.")?;
                        return change.look(lines, GRIDLINES, root);
                    }
                    if !name.ends_with("axis") {
                        return Err(format!("A chart has no part \"{name}\". Use {PARTS}."));
                    }
                    if let Some(crosses) = change.crosses.take() {
                        // Where this axis meets the other one is written at the other one.
                        let other = chart_plots::axis_mut(area, !is_values, is_second);
                        let other = other.ok_or("The chart has no other axis.")?;
                        cross(other, &crosses)?;
                    }
                    let axis = chart_plots::axis_mut(area, is_values, is_second);
                    let axis = axis.ok_or("The chart does not have this axis.")?;
                    change.change_axis(axis, root)
                }
            }
        }
    }
}

fn change_title(
    change: &mut ChartChange,
    title: Option<&mut Element>,
    root: &Element,
) -> Result<(), String> {
    let has_more = change.overlay.is_some()
        || change.fill.is_some()
        || change.line.is_some()
        || change.line_width.is_some()
        || change.dash.is_some()
        || change.font.is_some()
        || change.rotation.is_some();
    if !has_more {
        return Ok(());
    }
    let title = title.ok_or("There is no title yet. Give its \"text\" first.")?;
    if let Some(overlay) = change.overlay.take() {
        set_val(title, "overlay", TITLE, flag(overlay));
    }
    change.look(title, TITLE, root)?;
    change.letters(title, TITLE, root)
}

fn cross(axis: &mut Element, crosses: &Json) -> Result<(), String> {
    let place = match crosses {
        Json::Number(at) => {
            let at = at.as_f64().map(super::format_number);
            axis.remove_all("crosses");
            set_val(axis, "crossesAt", AXIS, at);
            return Ok(());
        }
        Json::String(place) => pick(
            &[("auto", "autoZero"), ("min", "min"), ("max", "max")],
            "crosses",
            place,
        )?,
        _ => return Err("\"crosses\" is a number, auto, min, or max.".into()),
    };
    axis.remove_all("crossesAt");
    set_val(axis, "crosses", AXIS, Some(place.into()));
    Ok(())
}

fn series_mut(area: &mut Element, nth: Option<usize>) -> Result<&mut Element, String> {
    let nth = nth.ok_or("Say which \"series\", counted from 1.")?;
    let count = chart_plots::series_count(area);
    chart_plots::nth_series(area, nth)
        .ok_or_else(|| format!("The chart has {count} series, and not a number {nth}."))
}

fn is_line_kind(plot: &str) -> bool {
    matches!(
        plot,
        "lineChart" | "line3DChart" | "stockChart" | "scatterChart" | "radarChart"
    )
}

fn change_series(
    change: &mut ChartChange,
    area: &mut Element,
    sources: Sources,
    root: &Element,
) -> Result<(), String> {
    if change.add {
        if chart_plots::series_count(area) >= MAX_SERIES {
            return Err(format!("A chart can show {MAX_SERIES} series."));
        }
        change.series = Some(chart_plots::add_series(area, root)?);
    }
    let nth = change
        .series
        .ok_or("Say which \"series\", counted from 1.")?;
    series_mut(area, Some(nth))?;
    if change.delete {
        chart_plots::remove_series(area, nth);
        return Ok(());
    }
    if let Some(axis) = change.axis.take() {
        let is_second = match axis.as_str() {
            "first" => false,
            "second" => true,
            _ => return Err("\"axis\" is first or second.".into()),
        };
        chart_plots::move_to_axis(area, nth, is_second, root)?;
    }
    if let Some(kind) = change.kind.take() {
        chart_plots::move_to_kind(area, nth, &kind, root)?;
    }
    let plot = chart_plots::plot_with(area, nth)
        .map_or("", Element::local)
        .to_owned();
    let is_scatter = matches!(plot.as_str(), "scatterChart" | "bubbleChart");
    let ser = series_mut(area, Some(nth))?;
    let own = if is_scatter {
        ("xVal", "yVal")
    } else {
        ("cat", "val")
    };
    for (name, source) in [
        ("tx", sources.name),
        (own.0, sources.categories),
        (own.1, sources.values),
    ] {
        let Some(source) = source else { continue };
        ser.remove_all(name);
        if let Some(mut source) = source {
            source.name = format!("c:{name}");
            ser.insert_ordered(fitting(source, root), SERIES);
        }
    }
    if let Some(smooth) = change.smooth.take() {
        if !matches!(plot.as_str(), "lineChart" | "scatterChart") {
            return Err("Only lines can be \"smooth\".".into());
        }
        set_val(ser, "smooth", SERIES, flag(smooth));
    }
    let holder = match change.point {
        Some(point) => {
            let point = point.max(1) - 1;
            point_mut(ser, point)
        }
        None => ser,
    };
    let order = if change.point.is_some() {
        POINT
    } else {
        SERIES
    };
    if change.marker.is_some() || change.marker_size.is_some() || change.marker_fill.is_some() {
        if !is_line_kind(&plot) {
            return Err("Only lines and scatter charts have markers.".into());
        }
        let marker = holder.ensure_ordered("marker", order);
        if let Some(symbol) = change.marker.take() {
            if !MARKERS.contains(&symbol.as_str()) {
                return Err(format!("\"marker\" is one of: {}.", MARKERS.join(", ")));
            }
            set_val(marker, "symbol", MARKER, Some(symbol));
        }
        if let Some(size) = change.marker_size.take() {
            set_val(marker, "size", MARKER, Some(size.clamp(2, 72).to_string()));
        }
        if let Some(color) = change.marker_fill.take() {
            let shape = marker.ensure_ordered("spPr", MARKER);
            shape.retain_elements(|e| !FILLS.contains(&e.local()));
            shape.insert_ordered(fitting(paint(&color)?, root), SHAPE);
        }
    }
    change.look(holder, order, root)
}

/// The settings of one point, which are made when they are missing.
fn point_mut(ser: &mut Element, index: usize) -> &mut Element {
    let is_own = |e: &Element| {
        e.local() == "dPt" && e.child("idx").and_then(|i| i.index("val")) == Some(index)
    };
    if !ser.elements().any(is_own) {
        let prefix = ser.prefix().to_owned();
        let point = element(&prefix, "dPt")
            .with_child(element(&prefix, "idx").with("val", index))
            .with_child(element(&prefix, "bubble3D").with("val", 0));
        insert_point(ser, point, index);
    }
    let mut points = ser.elements_mut();
    points.find(|e| is_own(e)).expect("just inserted")
}

fn labels_mut<'a>(ser: &'a mut Element, root: &Element) -> &'a mut Element {
    let is_off = |l: &Element| l.child("delete").is_some_and(|d| d.flag("val", true));
    if ser.child("dLbls").is_none_or(is_off) {
        ser.remove_all("dLbls");
        let labels = chart::label_settings(false, None);
        ser.insert_ordered(fitting(labels, root), SERIES);
    }
    ser.child_mut("dLbls").expect("just inserted")
}

/// The label of one point, which starts with the settings of all labels.
fn label_mut<'a>(labels: &'a mut Element, index: usize, root: &Element) -> &'a mut Element {
    let is_own = |e: &Element| {
        e.local() == "dLbl" && e.child("idx").and_then(|i| i.index("val")) == Some(index)
    };
    if !labels.elements().any(is_own) {
        let mut label = c("dLbl").with_child(val("idx", index));
        let shared = |e: &&Element| {
            matches!(
                e.local(),
                "numFmt" | "spPr" | "txPr" | "dLblPos" | "separator"
            ) || e.local().starts_with("show")
        };
        labels
            .elements()
            .filter(shared)
            .filter(|e| e.local() != "showLeaderLines")
            .for_each(|e| label.push(e.clone()));
        let later = labels.children.iter().position(|node| match node {
            crate::sheets::xml::Node::Element(e) => {
                let own = e.child("idx").and_then(|i| i.index("val"));
                e.local() != "dLbl" || own.is_some_and(|i| i > index)
            }
            _ => false,
        });
        let label = crate::sheets::xml::Node::Element(fitting(label, root));
        labels.children.insert(later.unwrap_or(0), label);
    }
    let mut all = labels.elements_mut();
    all.find(|e| is_own(e)).expect("just inserted")
}

fn delete_labels(ser: &mut Element, point: Option<usize>, root: &Element) {
    let Some(point) = point else {
        ser.remove_all("dLbls");
        return;
    };
    if let Some(labels) = ser.child_mut("dLbls") {
        let label = label_mut(labels, point.max(1) - 1, root);
        label.retain_elements(|e| e.local() == "idx");
        label.push(val("delete", 1));
    }
}

fn change_trendlines(
    change: &mut ChartChange,
    area: &mut Element,
    root: &Element,
) -> Result<(), String> {
    let nth = change
        .series
        .ok_or("Say which \"series\", counted from 1.")?;
    let plot = chart_plots::plot_with(area, nth)
        .map_or("", Element::local)
        .to_owned();
    let ser = series_mut(area, Some(nth))?;
    if change.add {
        let fits = matches!(
            plot.as_str(),
            "barChart" | "lineChart" | "areaChart" | "scatterChart" | "bubbleChart"
        );
        if !fits {
            return Err("This type of chart cannot have trendlines.".into());
        }
        let line = c("trendline")
            .with_child(val("trendlineType", "linear"))
            .with_child(val("dispRSqr", 0))
            .with_child(val("dispEq", 0));
        ser.insert_ordered(fitting(line, root), SERIES);
        change.trendline = Some(ser.all("trendline").count());
    }
    let own = change.trendline.unwrap_or(1).max(1) - 1;
    if change.delete {
        let mut at = 0;
        let count = ser.all("trendline").count();
        ser.retain_elements(|e| {
            let is_line = e.local() == "trendline";
            at += usize::from(is_line);
            !is_line || at != own + 1
        });
        return if own < count {
            Ok(())
        } else {
            Err("The series has no such trendline.".into())
        };
    }
    let mut lines = ser.elements_mut().filter(|e| e.local() == "trendline");
    let line = lines.nth(own).ok_or("The series has no such trendline.")?;
    change.change_trendline(line, root)
}

/// Settings that the series of a plot have together, such as the gap between bars.
fn change_group(
    change: &mut ChartChange,
    area: &mut Element,
    root: &Element,
) -> Result<(), String> {
    let nth = change.series.unwrap_or(1);
    let plot = chart_plots::plot_mut(area, nth).ok_or("The chart is empty.")?;
    if let Some(stacking) = change.stacking.take() {
        chart_plots::stack(plot, &stacking)?;
    }
    let points = (
        change.markers.take(),
        change.lines.take(),
        change.smooth.take(),
    );
    if points != (None, None, None) {
        chart_plots::draw_points(plot, points, root)?;
    }
    if let Some(gap) = change.gap.take() {
        chart_plots::set_plot(plot, "gapWidth", &gap.min(500).to_string())?;
    }
    if let Some(overlap) = change.overlap.take() {
        chart_plots::set_plot(plot, "overlap", &overlap.clamp(-100, 100).to_string())?;
    }
    if let Some(hole) = change.hole.take() {
        chart_plots::set_plot(plot, "holeSize", &hole.clamp(10, 90).to_string())?;
    }
    if let Some(angle) = change.angle.take() {
        chart_plots::set_plot(plot, "firstSliceAng", &(angle % 360).to_string())?;
    }
    if let Some(vary) = change.vary_colors.take() {
        chart_plots::set_plot(plot, "varyColors", if vary { "1" } else { "0" })?;
    }
    Ok(())
}
