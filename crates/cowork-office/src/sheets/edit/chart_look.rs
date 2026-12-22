//! The legend, axis titles, labels, and colors of a chart that is there already.

use super::chart::{self, solid};
use super::drawings::{CHART, SERIES, fitting, is_axis, is_plot, set_title, wanted_title};
use super::objects::required_color;
use crate::sheets::xml::Element;

pub const LEGEND: &[&str] = &[
    "legendPos",
    "legendEntry",
    "layout",
    "overlay",
    "spPr",
    "txPr",
    "extLst",
];
pub const AXIS: &[&str] = &[
    "axId",
    "scaling",
    "delete",
    "axPos",
    "majorGridlines",
    "minorGridlines",
    "title",
    "numFmt",
    "majorTickMark",
    "minorTickMark",
    "tickLblPos",
    "spPr",
    "txPr",
    "crossAx",
    "crosses",
    "crossesAt",
    "crossBetween",
    "auto",
    "lblAlgn",
    "lblOffset",
    "baseTimeUnit",
    "majorUnit",
    "majorTimeUnit",
    "minorUnit",
    "minorTimeUnit",
    "dispUnits",
    "tickLblSkip",
    "tickMarkSkip",
    "noMultiLvlLbl",
    "extLst",
];
pub const LABELS: &[&str] = &[
    "dLbl",
    "delete",
    "numFmt",
    "spPr",
    "txPr",
    "dLblPos",
    "showLegendKey",
    "showVal",
    "showCatName",
    "showSerName",
    "showPercent",
    "showBubbleSize",
    "separator",
    "showLeaderLines",
    "leaderLines",
    "extLst",
];
pub const POINT: &[&str] = &[
    "idx",
    "invertIfNegative",
    "marker",
    "bubble3D",
    "explosion",
    "spPr",
    "pictureOptions",
    "extLst",
];
pub const MARKER: &[&str] = &["symbol", "size", "spPr", "extLst"];
pub const FILLS: &[&str] = &[
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
];
pub const SHAPE: &[&str] = &[
    "xfrm",
    "custGeom",
    "prstGeom",
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
    "ln",
    "effectLst",
    "effectDag",
    "scene3d",
    "sp3d",
    "extLst",
];
/// Colors in one call. A round chart has one for each slice.
const MAX_COLORS: usize = 500;

/// What changes about a chart. What is missing stays as it is.
#[derive(Default)]
pub struct Look<'a> {
    pub legend: Option<&'a str>,
    /// Nothing inside means that the title goes away.
    pub x_title: Option<Option<&'a str>>,
    pub y_title: Option<Option<&'a str>>,
    pub labels: Option<bool>,
    /// For each series, or for each slice of a round chart.
    pub colors: Vec<Option<&'a str>>,
    pub number_format: Option<Option<&'a str>>,
}

impl Look<'_> {
    pub fn is_empty(&self) -> bool {
        self.legend.is_none()
            && self.x_title.is_none()
            && self.y_title.is_none()
            && self.labels.is_none()
            && self.colors.iter().all(Option::is_none)
            && self.number_format.is_none()
    }

    /// `body` is the chart, and `root` the element around it, which declares the namespaces.
    pub fn apply(&self, body: &mut Element, root: &Element) -> Result<(), String> {
        if let Some(place) = self.legend {
            change_legend(body, place, root)?;
        }
        let area = body.child_mut("plotArea").ok_or("The chart is empty.")?;
        let is_round = area.elements().any(|e| is_round_kind(e.local()));
        for (title, is_values) in [(self.x_title, false), (self.y_title, true)] {
            if let Some(title) = title {
                let axis = axis_mut(area, is_values).ok_or("This chart has no axes to name.")?;
                change_axis_title(axis, title, root);
            }
        }
        if let Some(format) = self.number_format {
            if let Some(axis) = axis_mut(area, true) {
                let e = axis.ensure_ordered("numFmt", AXIS);
                e.set_attr("formatCode", format.unwrap_or("General"));
                e.set_attr("sourceLinked", if format.is_some() { "0" } else { "1" });
            }
            for_each_series(area, |_, ser| {
                if let Some(labels) = ser.child_mut("dLbls").filter(|l| !is_off(l)) {
                    change_label_format(labels, format);
                }
            });
        }
        if let Some(on) = self.labels {
            change_labels(area, on, self.number_format.flatten(), root);
        }
        if self.colors.len() > MAX_COLORS {
            return Err("There are too many colors.".into());
        }
        for (index, color) in self.colors.iter().enumerate() {
            let Some(color) = color else { continue };
            // Without the opacity in front, which charts do not write.
            let color = &required_color(color)?[2..];
            let is_known = if is_round {
                color_slice(area, index, color, root)
            } else {
                color_series(area, index, color, root)
            };
            if !is_known {
                let what = if is_round { "slices" } else { "series" };
                return Err(format!(
                    "\"colors\" has more colors than the chart has {what}."
                ));
            }
        }
        Ok(())
    }
}

fn is_round_kind(plot: &str) -> bool {
    matches!(
        plot,
        "pieChart" | "pie3DChart" | "ofPieChart" | "doughnutChart"
    )
}

/// The axis with the values, or the one with the labels. In a scatter chart both have values, and
/// the first one runs along the bottom.
pub fn axes_of(area: &Element) -> (Option<usize>, Option<usize>) {
    let axes: Vec<&Element> = area.elements().filter(|e| is_axis(e)).collect();
    let first = axes.iter().position(|e| e.local() != "valAx");
    let first = first.or(Some(0)).filter(|i| *i < axes.len());
    let is_values = |(i, e): (usize, &&Element)| e.local() == "valAx" && Some(i) != first;
    (first, axes.iter().enumerate().position(is_values))
}

fn axis_mut(area: &mut Element, is_values: bool) -> Option<&mut Element> {
    let (labels, values) = axes_of(area);
    let index = if is_values { values } else { labels }?;
    area.elements_mut().filter(|e| is_axis(e)).nth(index)
}

fn for_each_series(area: &mut Element, mut change: impl FnMut(&str, &mut Element)) {
    for plot in area.elements_mut().filter(|e| is_plot(e)) {
        let kind = plot.local().to_owned();
        let series = plot.elements_mut().filter(|e| e.local() == "ser");
        series.for_each(|ser| change(&kind, ser));
    }
}

pub fn change_legend(body: &mut Element, place: &str, root: &Element) -> Result<(), String> {
    let place = match place {
        "none" => {
            body.remove_all("legend");
            return Ok(());
        }
        "top" => "t",
        "bottom" => "b",
        "left" => "l",
        "right" => "r",
        _ => return Err("\"legend\" is none, top, bottom, left, or right.".into()),
    };
    let Some(legend) = body.child_mut("legend") else {
        body.insert_ordered(fitting(chart::legend(place), root), CHART);
        return Ok(());
    };
    legend
        .ensure_ordered("legendPos", LEGEND)
        .set_attr("val", place);
    // A place that was chosen by hand would win over the side.
    legend.remove_all("layout");
    Ok(())
}

fn change_axis_title(axis: &mut Element, text: Option<&str>, root: &Element) {
    let is_upright = matches!(axis.child_val("axPos").as_deref(), Some("l" | "r"));
    set_title(axis, wanted_title(text), AXIS, |text| {
        fitting(chart::title(text, 1000, false, is_upright), root)
    });
}

/// Labels that were switched off have nothing else in them.
fn is_off(labels: &Element) -> bool {
    labels.child("delete").is_some_and(|d| d.flag("val", true))
}

fn change_label_format(labels: &mut Element, format: Option<&str>) {
    labels.remove_all("numFmt");
    if let Some(format) = format {
        let e = labels.ensure_ordered("numFmt", LABELS);
        e.set_attr("formatCode", format);
        e.set_attr("sourceLinked", "0");
    }
}

fn change_labels(area: &mut Element, on: bool, format: Option<&str>, root: &Element) {
    for plot in area.elements_mut().filter(|e| is_plot(e)) {
        plot.remove_all("dLbls");
    }
    let shown = ["showVal", "showPercent", "showCatName", "showSerName"];
    for_each_series(area, |kind, ser| {
        if !on {
            ser.remove_all("dLbls");
            return;
        }
        let is_round = is_round_kind(kind);
        match ser.child_mut("dLbls").filter(|l| !is_off(l)) {
            Some(labels) => {
                let shows = |name: &&str| labels.child(name).is_some_and(|e| e.flag("val", true));
                if !shown.iter().any(shows) {
                    let name = if is_round { "showPercent" } else { "showVal" };
                    labels.ensure_ordered(name, LABELS).set_attr("val", "1");
                }
            }
            None => {
                ser.remove_all("dLbls");
                let format = format.filter(|_| !is_round);
                let labels = chart::label_settings(is_round, format);
                ser.insert_ordered(fitting(labels, root), SERIES);
            }
        }
    });
}

/// Gives a shape or a line one color. Its other settings stay.
fn fill(shape: &mut Element, color: &str, root: &Element) {
    shape.retain_elements(|e| !FILLS.contains(&e.local()));
    shape.insert_ordered(fitting(solid(color), root), SHAPE);
}

/// A line inside a shape, which is made when it is missing.
pub fn line_of<'a>(shape: &'a mut Element, root: &Element) -> &'a mut Element {
    if shape.child("ln").is_none() {
        let line = fitting(Element::new("a:ln"), root);
        shape.insert_ordered(line, SHAPE);
    }
    shape.child_mut("ln").expect("just inserted")
}

fn color_series(area: &mut Element, index: usize, color: &str, root: &Element) -> bool {
    let mut at = 0;
    let mut is_known = false;
    for_each_series(area, |kind, ser| {
        at += 1;
        if at != index + 1 {
            return;
        }
        is_known = true;
        let shape = ser.ensure_ordered("spPr", SERIES);
        match kind {
            "lineChart" | "line3DChart" | "stockChart" | "scatterChart" | "radarChart" => {
                let line = line_of(shape, root);
                // Points without a line between them stay that way.
                if line.child("noFill").is_none() {
                    fill(line, color, root);
                }
                let has_marks = |m: &&mut Element| m.child_val("symbol").as_deref() != Some("none");
                if let Some(marker) = ser.child_mut("marker").filter(has_marks) {
                    let shape = marker.ensure_ordered("spPr", MARKER);
                    fill(shape, color, root);
                    if let Some(line) = shape.child_mut("ln")
                        && line.child("noFill").is_none()
                    {
                        fill(line, color, root);
                    }
                }
            }
            _ => fill(shape, color, root),
        }
    });
    is_known
}

fn color_slice(area: &mut Element, index: usize, color: &str, root: &Element) -> bool {
    let mut is_known = false;
    for_each_series(area, |_, ser| {
        let count = ser.child("val").map_or(0, point_count);
        if index >= count {
            return;
        }
        is_known = true;
        let is_own = |e: &&mut Element| {
            e.local() == "dPt" && e.child("idx").and_then(|i| i.index("val")) == Some(index)
        };
        if ser.elements_mut().find(is_own).is_none() {
            let point = Element::new(format!("{}dPt", ser.prefix()))
                .with_child(Element::new(format!("{}idx", ser.prefix())).with("val", index))
                .with_child(Element::new(format!("{}bubble3D", ser.prefix())).with("val", 0));
            insert_point(ser, point, index);
        }
        if let Some(point) = ser.elements_mut().find(is_own) {
            fill(point.ensure_ordered("spPr", POINT), color, root);
        }
    });
    is_known
}

/// Slices are listed in their order.
pub fn insert_point(ser: &mut Element, point: Element, index: usize) {
    let later = ser.children.iter().position(|node| match node {
        crate::sheets::xml::Node::Element(e) if e.local() == "dPt" => e
            .child("idx")
            .and_then(|i| i.index("val"))
            .is_some_and(|i| i > index),
        _ => false,
    });
    match later {
        Some(at) => ser
            .children
            .insert(at, crate::sheets::xml::Node::Element(point)),
        None => ser.insert_ordered(point, SERIES),
    }
}

fn point_count(values: &Element) -> usize {
    let mut count = 0;
    values.walk(&mut |e| {
        if e.local() == "ptCount" {
            count = count.max(e.index("val").unwrap_or(0));
        }
    });
    count
}
