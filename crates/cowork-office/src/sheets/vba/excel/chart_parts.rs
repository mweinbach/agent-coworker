//! The parts of a chart besides its series: the title, the legend, the axes, and their looks.
//!
//! What a part is like is read from the file of the chart, and every change is an operation, so
//! charts that were there before a macro can do the same as new ones.

use serde_json::{Value as Json, json};

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::chart_looks::Look;
use super::charts::{LOOKS, plots, shape_of};
use super::{Thing, no_member, object};
use crate::sheets::edit::chart_plots;
use crate::sheets::layout::{chart_scale, resolve_chart};
use crate::sheets::model::DrawingKind;
use crate::sheets::xml::Element;

/// An axis by what it shows, and whether it is the one on the other side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Axis {
    pub values: bool,
    pub second: bool,
}

/// Series and what belongs to them are counted from one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Area,
    Plot,
    Title,
    Legend,
    Axes,
    Axis(Axis),
    AxisTitle(Axis),
    /// The lines of an axis across the chart, and whether they are the ones in between.
    Gridlines(Axis, bool),
    TickLabels(Axis),
    SeriesList,
    Series(usize),
    Points(usize),
    Point(usize, usize),
    /// The labels of a series, or the one of a point.
    Labels(usize, Option<usize>),
    Trendlines(usize),
    Trendline(usize, usize),
    Groups,
    /// The series of one type, by one of them.
    Group(usize),
}

#[derive(Debug, Clone)]
pub struct ChartPart {
    pub chart: Thing,
    pub part: Part,
    pub look: Option<Look>,
}

pub(super) fn part(chart: Thing, part: Part) -> ChartPart {
    ChartPart {
        chart,
        part,
        look: None,
    }
}

impl ChartPart {
    pub fn with(&self, part: Part) -> Self {
        Self {
            chart: self.chart.clone(),
            part,
            look: None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        if let Some(look) = self.look {
            return look.type_name();
        }
        match self.part {
            Part::Area => "ChartArea",
            Part::Plot => "PlotArea",
            Part::Title => "ChartTitle",
            Part::Legend => "Legend",
            Part::Axes => "Axes",
            Part::Axis(_) => "Axis",
            Part::AxisTitle(_) => "AxisTitle",
            Part::Gridlines(..) => "Gridlines",
            Part::TickLabels(_) => "TickLabels",
            Part::SeriesList => "SeriesCollection",
            Part::Series(_) => "Series",
            Part::Points(_) => "Points",
            Part::Point(..) => "Point",
            Part::Labels(_, None) => "DataLabels",
            Part::Labels(..) => "DataLabel",
            Part::Trendlines(_) => "Trendlines",
            Part::Trendline(..) => "Trendline",
            Part::Groups => "ChartGroups",
            Part::Group(_) => "ChartGroup",
        }
    }

    pub fn is_same(&self, other: &Self) -> bool {
        self.part == other.part
            && self.look == other.look
            && super::is_same(&self.chart, &other.chart)
    }
}

impl Part {
    /// How the "format_chart" operation names a part.
    pub fn keys(self) -> Json {
        let axis = |a: Axis, end: &str| {
            let side = if a.second { "second_" } else { "" };
            let name = if a.values { "y" } else { "x" };
            json!({"part": format!("{side}{name}_{end}")})
        };
        match self {
            Self::Area => json!({"part": "chart_area"}),
            Self::Plot => json!({"part": "plot_area"}),
            Self::Title => json!({"part": "title"}),
            Self::Legend => json!({"part": "legend"}),
            Self::Axis(a) | Self::TickLabels(a) => axis(a, "axis"),
            Self::AxisTitle(a) => axis(a, "title"),
            Self::Gridlines(a, false) => axis(a, "gridlines"),
            Self::Gridlines(a, true) => axis(a, "minor_gridlines"),
            Self::Series(nth) => json!({"part": "series", "series": nth}),
            Self::Point(nth, point) => json!({"part": "series", "series": nth, "point": point}),
            Self::Labels(nth, None) => json!({"part": "labels", "series": nth}),
            Self::Labels(nth, Some(point)) => {
                json!({"part": "labels", "series": nth, "point": point})
            }
            Self::Trendline(nth, line) => {
                json!({"part": "trendline", "series": nth, "trendline": line})
            }
            Self::Group(nth) => json!({"part": "group", "series": nth}),
            // Lists have nothing to change.
            Self::Axes
            | Self::SeriesList
            | Self::Points(_)
            | Self::Trendlines(_)
            | Self::Groups => {
                json!({})
            }
        }
    }

    /// Where a part is written in the file of the chart.
    pub fn find(self, root: &Element) -> Option<&Element> {
        let body = root.child("chart")?;
        let area = body.child("plotArea")?;
        let axis = |a: Axis| chart_plots::axis_of(area, a.values, a.second);
        let at = |e: &Element, index: usize| {
            e.child("idx").and_then(|i| i.index("val")) == index.checked_sub(1)
        };
        match self {
            Self::Area => Some(root),
            Self::Plot | Self::Axes | Self::SeriesList | Self::Groups => Some(area),
            Self::Title => body.child("title"),
            Self::Legend => body.child("legend"),
            Self::Axis(a) | Self::TickLabels(a) => axis(a),
            Self::AxisTitle(a) => axis(a)?.child("title"),
            Self::Gridlines(a, false) => axis(a)?.child("majorGridlines"),
            Self::Gridlines(a, true) => axis(a)?.child("minorGridlines"),
            Self::Series(nth) | Self::Points(nth) | Self::Trendlines(nth) => {
                chart_plots::series_of(area, nth)
            }
            Self::Point(nth, point) => {
                let mut points = chart_plots::series_of(area, nth)?.all("dPt");
                points.find(|p| at(p, point))
            }
            Self::Labels(nth, point) => {
                let labels = chart_plots::series_of(area, nth)?.child("dLbls")?;
                let own = point.and_then(|p| labels.all("dLbl").find(|l| at(l, p)));
                Some(own.unwrap_or(labels))
            }
            Self::Trendline(nth, line) => chart_plots::series_of(area, nth)?
                .all("trendline")
                .nth(line - 1),
            Self::Group(nth) => chart_plots::plot_with(area, nth),
        }
    }
}

pub(super) fn is_on(e: &Element, name: &str) -> bool {
    e.child(name).is_some_and(|c| c.flag("val", true))
}

/// The letters of a title, or of the cells that it follows.
fn title_text(title: &Element) -> String {
    let mut text = String::new();
    title.walk(&mut |e| {
        if matches!(e.local(), "t" | "v") {
            text.push_str(&e.text());
        }
    });
    text
}

/// The marks at an axis by their number in Excel.
const TICKS: [(i32, &str); 4] = [(4, "cross"), (2, "in"), (3, "out"), (-4142, "none")];
/// Where the labels of an axis are, with the names of the file and of the operation.
const PLACES: [(i32, &str, &str); 4] = [
    (4, "nextTo", "next_to"),
    (-4134, "low", "low"),
    (-4127, "high", "high"),
    (-4142, "none", "none"),
];

impl Machine<'_> {
    pub(super) fn chart_part(&self, part: ChartPart) -> Res {
        object(Thing::ChartPart(Box::new(part)))
    }

    /// Changes something about a part.
    pub(super) fn change_part(&mut self, own: &ChartPart, key: &str, value: Json) -> Res<()> {
        let mut keys = own.part.keys();
        keys[key] = value;
        self.format_chart(&own.chart, keys)
    }

    pub(super) fn chart_part_get(&mut self, own: &ChartPart, name: &str, args: &Args) -> Res {
        if let Some(look) = own.look {
            return self.chart_look_get(own, look, name, args);
        }
        if let Some(look) = Look::named(own.part, name) {
            if !args.all().is_empty() {
                self.excel
                    .note("Some letters of a title cannot have their own look here, so all of them got it.");
            }
            return self.chart_part(ChartPart {
                look: Some(look),
                ..own.clone()
            });
        }
        match name {
            "select" | "activate" => {
                args.all();
                let sheet = self.known_shape(shape_of(&own.chart)?)?.sheet;
                self.excel.active_chart = Some(own.chart.clone());
                let own = Thing::ChartPart(Box::new(own.clone()));
                return self.choose_shape(own, sheet, &Args::default());
            }
            "parent" => return self.part_parent(own),
            _ => {}
        }
        match own.part {
            Part::Series(_)
            | Part::SeriesList
            | Part::Points(_)
            | Part::Point(..)
            | Part::Labels(..)
            | Part::Trendlines(_)
            | Part::Trendline(..)
            | Part::Groups
            | Part::Group(_) => return self.series_part_get(own, name, args),
            Part::Axes => return self.axes_get(own, name, args),
            _ => {}
        }
        let root = self.chart_xml(&own.chart)?;
        // The size of a part follows from the size of the chart, which is close for the area.
        if matches!(name, "left" | "top" | "width" | "height") {
            let place = self.shape_place(shape_of(&own.chart)?)?;
            return Ok(match name {
                "left" | "top" => 0.0,
                "width" => place[2],
                _ => place[3],
            }
            .into());
        }
        let found = own.part.find(&root).ok_or_else(|| {
            Fault::with(
                1004,
                format!("The chart has no {} to use.", own.type_name()),
            )
        })?;
        match (own.part, name) {
            (Part::Area, "clear" | "clearcontents" | "clearformats") => Err(Fault::with(
                438,
                "Delete the series or the chart instead of clearing it.",
            )),
            (Part::Area, "copy" | "delete") => {
                self.drawing_get(shape_of(&own.chart)?, name, &Args::default())
            }
            (Part::Plot, "delete" | "clearformats") => {
                self.format_chart(
                    &own.chart,
                    json!({"part": "plot_area", "fill": "none", "line": "none"}),
                )?;
                Ok(Value::Empty)
            }
            (Part::Title | Part::AxisTitle(_), "" | "text" | "caption") => {
                Ok(title_text(found).into())
            }
            (Part::Title | Part::AxisTitle(_), "delete") => {
                self.change_part(own, "text", Json::Null)?;
                Ok(Value::Empty)
            }
            (Part::Title | Part::Legend, "includeinlayout") => {
                Ok((!is_on(found, "overlay")).into())
            }
            (Part::Title | Part::Legend, "overlay") => Ok(is_on(found, "overlay").into()),
            (Part::Legend, "position") => {
                Ok(Value::Long(match found.child_val("legendPos").as_deref() {
                    Some("b") => -4107,
                    Some("l") => -4131,
                    Some("t") => -4160,
                    Some("tr") => 2,
                    _ => -4152,
                }))
            }
            (Part::Legend, "delete") => {
                self.settle_legend(&own.chart)?;
                self.change_chart(&own.chart, json!({"legend": "none"}))?;
                Ok(Value::Empty)
            }
            (Part::Legend, "legendentries") => {
                args.all();
                self.excel.note(LOOKS);
                object(Thing::Decoration)
            }
            (Part::Gridlines(axis, is_minor), "delete") => {
                let key = if is_minor {
                    "minor_gridlines"
                } else {
                    "gridlines"
                };
                self.change_part(&own.with(Part::Axis(axis)), key, false.into())?;
                Ok(Value::Empty)
            }
            (Part::Axis(axis), name) => self.axis_get(own, axis, found, name),
            (Part::TickLabels(axis), "delete") => {
                self.change_part(&own.with(Part::Axis(axis)), "tick_labels", "none".into())?;
                Ok(Value::Empty)
            }
            (Part::TickLabels(_), "numberformat" | "numberformatlocal") => {
                let format = found.child("numFmt").and_then(|f| f.attr("formatCode"));
                Ok(format.unwrap_or_else(|| "General".into()).into())
            }
            (Part::TickLabels(_), "numberformatlinked") => {
                let format = found.child("numFmt");
                Ok(format.is_none_or(|f| f.flag("sourceLinked", false)).into())
            }
            (Part::TickLabels(_), "orientation") => {
                let body = found.path(&["txPr", "bodyPr"]);
                let turned = body
                    .and_then(|b| b.number("rot"))
                    .map(|r| (-r / 60_000.0) as i32);
                Ok(Value::Long(
                    turned.filter(|r| r.abs() <= 90).unwrap_or(-4105),
                ))
            }
            (Part::TickLabels(_), "" | "name") => Ok(own.type_name().into()),
            _ => no_member(),
        }
    }

    fn part_parent(&mut self, own: &ChartPart) -> Res {
        let above = match own.part {
            Part::AxisTitle(a) | Part::Gridlines(a, _) | Part::TickLabels(a) => Part::Axis(a),
            Part::Points(nth)
            | Part::Point(nth, _)
            | Part::Labels(nth, None)
            | Part::Trendlines(nth)
            | Part::Trendline(nth, _) => Part::Series(nth),
            Part::Labels(nth, Some(point)) => Part::Point(nth, point),
            _ => return object(own.chart.clone()),
        };
        self.chart_part(own.with(above))
    }

    fn axes_get(&mut self, own: &ChartPart, name: &str, args: &Args) -> Res {
        let root = self.chart_xml(&own.chart)?;
        let area = plots(&root)?;
        let all = [(false, false), (true, false), (false, true), (true, true)];
        let axes = all.into_iter().filter(|(values, second)| {
            let axis = chart_plots::axis_of(area, *values, *second);
            axis.is_some_and(|a| !is_on(a, "delete"))
        });
        let axes: Vec<(bool, bool)> = axes.collect();
        match name {
            "count" => Ok(axes.len().into()),
            "" | "item" => {
                let [kind, group] = args.bind(["type", "axisgroup"])?;
                // For Each counts through all of them, while a macro names one by its type.
                let kind = self.long(&kind, 1)?;
                let axis = match usize::try_from(kind - 1).ok().and_then(|i| axes.get(i)) {
                    Some((values, second)) if group.is_missing() => Axis {
                        values: *values,
                        second: *second,
                    },
                    _ => self.axis_argument(&Value::Long(kind), &group)?,
                };
                self.chart_part(own.with(Part::Axis(axis)))
            }
            _ => no_member(),
        }
    }

    fn axis_get(&mut self, own: &ChartPart, axis: Axis, e: &Element, name: &str) -> Res {
        let own_part = |part: Part| own.with(part);
        let scale = |name: &str| {
            let scaling = e.child("scaling");
            scaling
                .and_then(|s| s.child(name))
                .and_then(|c| c.number("val"))
        };
        let number = |name: &str| e.child(name).and_then(|c| c.number("val"));
        let tick = |name: &str| {
            let ticks = e.child_val(name).unwrap_or_else(|| "out".into());
            let known = TICKS.iter().find(|t| t.1 == ticks);
            Ok(Value::Long(known.map_or(3, |t| t.0)))
        };
        match name {
            "hastitle" => Ok(e.child("title").is_some().into()),
            "axistitle" => self.chart_part(own_part(Part::AxisTitle(axis))),
            "ticklabels" => self.chart_part(own_part(Part::TickLabels(axis))),
            "hasmajorgridlines" => Ok(e.child("majorGridlines").is_some().into()),
            "hasminorgridlines" => Ok(e.child("minorGridlines").is_some().into()),
            "majorgridlines" => self.chart_part(own_part(Part::Gridlines(axis, false))),
            "minorgridlines" => self.chart_part(own_part(Part::Gridlines(axis, true))),
            "type" => Ok(Value::Long(1 + i32::from(axis.values))),
            "axisgroup" => Ok(Value::Long(1 + i32::from(axis.second))),
            "minimumscaleisauto" => Ok(scale("min").is_none().into()),
            "maximumscaleisauto" => Ok(scale("max").is_none().into()),
            "minimumscale" | "maximumscale" | "majorunit" | "minorunit" => {
                let known = match name {
                    "minimumscale" => scale("min"),
                    "maximumscale" => scale("max"),
                    "majorunit" => number("majorUnit"),
                    _ => number("minorUnit"),
                };
                if let Some(known) = known {
                    return Ok(known.into());
                }
                let [min, max, step] = self.drawn_scale(&own.chart, axis)?;
                Ok(match name {
                    "minimumscale" => min,
                    "maximumscale" => max,
                    "majorunit" => step,
                    _ => step / 5.0,
                }
                .into())
            }
            "majorunitisauto" => Ok(number("majorUnit").is_none().into()),
            "minorunitisauto" => Ok(number("minorUnit").is_none().into()),
            "scaletype" => Ok(Value::Long(match scale("logBase") {
                Some(_) => -4133,
                None => -4132,
            })),
            "logbase" => Ok(scale("logBase").unwrap_or(10.0).into()),
            "reverseplotorder" => {
                let order = e.child("scaling").and_then(|s| s.child_val("orientation"));
                Ok((order.as_deref() == Some("maxMin")).into())
            }
            "ticklabelposition" => {
                let place = e.child_val("tickLblPos");
                let known = PLACES.iter().find(|p| Some(p.1) == place.as_deref());
                Ok(Value::Long(known.map_or(4, |p| p.0)))
            }
            "majortickmark" => tick("majorTickMark"),
            "minortickmark" => tick("minorTickMark"),
            "crosses" | "crossesat" => {
                let root = self.chart_xml(&own.chart)?;
                // The other axis says where this one meets it.
                let other = chart_plots::axis_of(plots(&root)?, !axis.values, axis.second);
                let at = other
                    .and_then(|o| o.child("crossesAt"))
                    .and_then(|c| c.number("val"));
                if name == "crossesat" {
                    return Ok(at.unwrap_or(0.0).into());
                }
                Ok(Value::Long(
                    match other.and_then(|o| o.child_val("crosses")).as_deref() {
                        _ if at.is_some() => -4114,
                        Some("max") => 2,
                        Some("min") => 4,
                        _ => -4105,
                    },
                ))
            }
            "ticklabelspacing" | "tickmarkspacing" => {
                Ok(Value::Long(number("tickLblSkip").unwrap_or(1.0) as i32))
            }
            "ticklabelspacingisauto" => Ok(number("tickLblSkip").is_none().into()),
            "categorytype" => Ok(Value::Long(if e.local() == "dateAx" { 3 } else { 2 })),
            "axisbetweencategories" => {
                Ok((e.child_val("crossBetween").as_deref() != Some("midCat")).into())
            }
            "categorynames" => {
                let first = own.with(Part::Series(1));
                self.chart_part_get(&first, "xvalues", &Args::default())
            }
            "hasdisplayunitlabel" => Ok(Value::Bool(false)),
            "displayunit" => Ok(Value::Long(-4142)),
            "delete" => {
                self.change_part(own, "hidden", true.into())?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn chart_part_put(&mut self, own: &ChartPart, name: &str, value: Value) -> Res<()> {
        if let Some(look) = own.look {
            return self.chart_look_put(own, look, name, value);
        }
        if matches!(
            name,
            "left"
                | "top"
                | "width"
                | "height"
                | "position"
                | "shadow"
                | "autoscalefont"
                | "insideleft"
                | "insidetop"
                | "insidewidth"
                | "insideheight"
                | "roundedcorners"
                | "horizontalalignment"
                | "verticalalignment"
                | "readingorder"
                | "alignment"
                | "offset"
                | "multilevel"
        ) && !matches!(
            (own.part, name),
            (Part::Legend | Part::Labels(..), "position")
        ) {
            self.excel.note(LOOKS);
            return Ok(());
        }
        match (own.part, name) {
            (
                Part::Series(_)
                | Part::Point(..)
                | Part::Labels(..)
                | Part::Trendline(..)
                | Part::Group(_),
                _,
            ) => self.series_part_put(own, name, value),
            (Part::Title | Part::AxisTitle(_), "" | "text" | "caption" | "formula") => {
                let mut text = self.text(&value)?;
                if name == "formula" || text.starts_with('=') && text.contains('!') {
                    let cell = self.sheet_range(self.excel.active, text.trim_start_matches('='))?;
                    text = self.text(&cell)?;
                    self.excel
                        .note("Titles of charts keep the text that their cells have now.");
                }
                self.change_part(own, "text", text.into())
            }
            (Part::Title | Part::Legend, "includeinlayout") => {
                let is_on = self.truth(&value, true)?;
                self.change_part(own, "overlay", (!is_on).into())
            }
            (Part::Title | Part::Legend, "overlay") => {
                let is_on = self.truth(&value, false)?;
                self.change_part(own, "overlay", is_on.into())
            }
            (Part::Title | Part::AxisTitle(_) | Part::TickLabels(_), "orientation") => {
                let turned = match self.long(&value, 0)? {
                    -4171 => 90,
                    -4170 => -90,
                    -4128 | -4105 => 0,
                    -4166 => {
                        self.excel.note(LOOKS);
                        90
                    }
                    degrees => degrees.clamp(-90, 90),
                };
                self.change_part(own, "rotation", turned.into())
            }
            (Part::Legend, "position") => {
                self.settle_legend(&own.chart)?;
                let place = match self.long(&value, -4152)? {
                    -4107 => "bottom",
                    -4131 => "left",
                    -4160 => "top",
                    _ => "right",
                };
                self.change_part(own, "place", place.into())
            }
            (Part::TickLabels(_), "numberformat" | "numberformatlocal") => {
                let format = self.text(&value)?;
                self.change_part(own, "number_format", format.into())
            }
            (Part::TickLabels(_), "numberformatlinked") => {
                if self.truth(&value, true)? {
                    self.change_part(own, "number_format", Json::Null)?;
                }
                Ok(())
            }
            (Part::Axis(axis), name) => self.axis_put(own, axis, name, value),
            _ => no_member(),
        }
    }

    fn axis_put(&mut self, own: &ChartPart, axis: Axis, name: &str, value: Value) -> Res<()> {
        let change: (&str, Json) = match name {
            "hastitle" => {
                let is_on = self.truth(&value, false)?;
                let root = self.chart_xml(&own.chart)?;
                let title = Part::AxisTitle(axis);
                let has = title.find(&root).is_some();
                return match (is_on, has) {
                    (true, false) => {
                        self.change_part(&own.with(title), "text", "Axis Title".into())
                    }
                    (false, true) => self.change_part(&own.with(title), "text", Json::Null),
                    _ => Ok(()),
                };
            }
            "minimumscale" => ("min", self.number(&value)?.into()),
            "maximumscale" => ("max", self.number(&value)?.into()),
            "majorunit" => ("major", self.number(&value)?.into()),
            "minorunit" => ("minor", self.number(&value)?.into()),
            "ticklabelspacing" | "tickmarkspacing" => ("major", self.number(&value)?.into()),
            "minimumscaleisauto"
            | "maximumscaleisauto"
            | "majorunitisauto"
            | "minorunitisauto"
            | "ticklabelspacingisauto" => {
                let key = match name {
                    "minimumscaleisauto" => "min",
                    "maximumscaleisauto" => "max",
                    "minorunitisauto" => "minor",
                    _ => "major",
                };
                if self.truth(&value, true)? {
                    (key, Json::Null)
                } else {
                    // What was chosen for the macro so far stays from now on.
                    let own_name = name.trim_end_matches("isauto");
                    let now = self.chart_part_get(own, own_name, &Args::default())?;
                    (key, self.number(&now)?.into())
                }
            }
            "scaletype" => match self.long(&value, -4132)? {
                -4133 => ("log", 10.into()),
                _ => ("log", Json::Null),
            },
            "logbase" => ("log", self.number(&value)?.into()),
            "reverseplotorder" => ("reversed", self.truth(&value, false)?.into()),
            "hasmajorgridlines" => ("gridlines", self.truth(&value, false)?.into()),
            "hasminorgridlines" => ("minor_gridlines", self.truth(&value, false)?.into()),
            "ticklabelposition" => {
                let number = self.long(&value, 4)?;
                let known = PLACES.iter().find(|p| p.0 == number);
                ("tick_labels", known.ok_or_else(|| Fault::new(5))?.2.into())
            }
            "majortickmark" | "minortickmark" => {
                let number = self.long(&value, 3)?;
                let known = TICKS.iter().find(|t| t.0 == number);
                let key = if name.starts_with("major") {
                    "ticks"
                } else {
                    "minor_ticks"
                };
                (key, known.ok_or_else(|| Fault::new(5))?.1.into())
            }
            "crosses" => match self.long(&value, -4105)? {
                2 => ("crosses", "max".into()),
                4 => ("crosses", "min".into()),
                -4105 => ("crosses", "auto".into()),
                // CrossesAt says where.
                _ => return Ok(()),
            },
            "crossesat" => ("crosses", self.number(&value)?.into()),
            "categorynames" => {
                let first = own.with(Part::Series(1));
                return self.chart_part_put(&first, "xvalues", value);
            }
            "displayunit" => {
                let value = self.plain(value)?;
                let commas = match to_long(&value)? {
                    -4142 => return Ok(()),
                    -3 => ",",
                    -6 => ",,",
                    -9 => ",,,",
                    _ => {
                        self.excel.note(LOOKS);
                        return Ok(());
                    }
                };
                // Commas at the end of a format do the same.
                ("number_format", format!("#,##0{commas}").into())
            }
            "categorytype"
            | "baseunit"
            | "baseunitisauto"
            | "majorunitscale"
            | "minorunitscale"
            | "hasdisplayunitlabel"
            | "displayunitcustom"
            | "axisbetweencategories" => {
                self.excel.note(LOOKS);
                return Ok(());
            }
            _ => return no_member(),
        };
        self.change_part(own, change.0, change.1)
    }

    /// The limits and steps that an axis gets without the macro saying so.
    fn drawn_scale(&mut self, chart: &Thing, axis: Axis) -> Res<[f64; 3]> {
        let at = shape_of(chart)?;
        self.excel.book.calculate();
        let DrawingKind::Chart(shown) = self.drawing_of(at)?.kind else {
            return Err(Fault::new(438));
        };
        let [_, _, width, height] = self.shape_place(at)?;
        let shown = resolve_chart(&shown, &self.excel.book.model);
        let size = (width as f32, height as f32);
        let scale = chart_scale(&shown, axis.values, axis.second, size);
        scale.ok_or_else(|| Fault::excel("This axis has no numbers."))
    }
}
