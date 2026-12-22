//! The plots of a chart: which one a series is in, on which axes, and what its series share.
//!
//! Series are counted in the order in which the chart shows them. It stays the same when a series
//! gets another type or axis, although the series moves to another plot in the file.

use super::chart::{NewChart, NewSeries};
use super::chart_look::{AXIS, line_of};
use super::chart_parts::set_val;
use super::drawings::{SERIES, fitting, is_axis, is_plot, kind_of};
use super::split_range;
use crate::sheets::model::{Area, Value, Workbook};
use crate::sheets::xml::Element;

/// The order of what is in a plot, for all types of chart.
const PLOT: &[&str] = &[
    "barDir",
    "grouping",
    "scatterStyle",
    "varyColors",
    "ser",
    "dLbls",
    "gapWidth",
    "overlap",
    "serLines",
    "dropLines",
    "hiLowLines",
    "upDownBars",
    "marker",
    "smooth",
    "firstSliceAng",
    "holeSize",
    "axId",
    "extLst",
];

/// The plots that can lie on top of each other.
const LAYERS: [&str; 3] = ["column", "line", "area"];

pub fn has_text(book: &Workbook, reference: &str) -> bool {
    let place = split_range(reference).ok().and_then(|(sheet, address)| {
        let area = Area::parse(&address.replace('$', ""))?;
        Some((book.sheet_index(&sheet?)?, area))
    });
    place.is_some_and(|(sheet, area)| {
        let rows = book.sheets[sheet].rows.range(area.top..=area.bottom);
        rows.flat_map(|(_, row)| row.cells_in(area.left, area.right))
            .any(|(_, cell)| matches!(cell.value, Value::Text(_)))
    })
}

fn number_in(e: &Element, name: &str) -> usize {
    e.child(name).and_then(|n| n.index("val")).unwrap_or(0)
}

/// The plot and the place in it of each series.
pub fn places(area: &Element) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for (plot, e) in area.elements().filter(|e| is_plot(e)).enumerate() {
        for (at, ser) in e.all("ser").enumerate() {
            found.push((number_in(ser, "order"), plot, at));
        }
    }
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| (f.1, f.2)).collect()
}

pub fn series_count(area: &Element) -> usize {
    places(area).len()
}

fn plot_at(area: &mut Element, index: usize) -> Option<&mut Element> {
    area.elements_mut().filter(|e| is_plot(e)).nth(index)
}

/// A series, counted from one.
pub fn nth_series(area: &mut Element, nth: usize) -> Option<&mut Element> {
    let (plot, at) = *places(area).get(nth.checked_sub(1)?)?;
    let mut series = plot_at(area, plot)?.elements_mut();
    series.by_ref().filter(|e| e.local() == "ser").nth(at)
}

pub fn series_of(area: &Element, nth: usize) -> Option<&Element> {
    let (plot, at) = *places(area).get(nth.checked_sub(1)?)?;
    let plot = area.elements().filter(|e| is_plot(e)).nth(plot)?;
    plot.all("ser").nth(at)
}

/// The plot that a series is in. A chart without data has only one.
pub fn plot_with(area: &Element, nth: usize) -> Option<&Element> {
    let places = places(area);
    let index = match places.get(nth.checked_sub(1)?) {
        Some((plot, _)) => *plot,
        None if places.is_empty() => 0,
        None => return None,
    };
    area.elements().filter(|e| is_plot(e)).nth(index)
}

pub fn plot_mut(area: &mut Element, nth: usize) -> Option<&mut Element> {
    let places = places(area);
    let index = match places.get(nth.checked_sub(1)?) {
        Some((plot, _)) => *plot,
        None if places.is_empty() => 0,
        None => return None,
    };
    plot_at(area, index)
}

fn axis_ids(plot: &Element) -> Vec<String> {
    plot.all("axId").filter_map(|a| a.attr("val")).collect()
}

/// The axes that the first plot uses.
fn first_axes(area: &Element) -> Vec<String> {
    area.elements()
        .find(|e| is_plot(e))
        .map(axis_ids)
        .unwrap_or_default()
}

/// The place among the axes of the one with the values, or of the one with the labels. In a
/// scatter chart both have values, and the first one runs along the bottom.
fn axis_index(area: &Element, is_values: bool, is_second: bool) -> Option<usize> {
    let first = first_axes(area);
    let axes = area.elements().filter(|e| is_axis(e)).enumerate();
    let own: Vec<(usize, &Element)> = axes
        .filter(|(_, e)| {
            let id = e.child_val("axId").unwrap_or_default();
            first.contains(&id) != is_second
        })
        .collect();
    let labels = own.iter().position(|(_, e)| e.local() != "valAx");
    let labels = labels.unwrap_or(0);
    if !is_values {
        return own.get(labels).map(|a| a.0);
    }
    let mut others = own.iter().enumerate().filter(|(i, _)| *i != labels);
    others
        .find(|(_, (_, e))| e.local() == "valAx")
        .map(|(_, a)| a.0)
}

pub fn axis_of(area: &Element, is_values: bool, is_second: bool) -> Option<&Element> {
    let index = axis_index(area, is_values, is_second)?;
    area.elements().filter(|e| is_axis(e)).nth(index)
}

pub fn axis_mut(area: &mut Element, is_values: bool, is_second: bool) -> Option<&mut Element> {
    let index = axis_index(area, is_values, is_second)?;
    area.elements_mut().filter(|e| is_axis(e)).nth(index)
}

/// Whether a series is read from the axis on the other side.
pub fn is_on_second(area: &Element, nth: usize) -> bool {
    let first = first_axes(area);
    plot_with(area, nth).is_some_and(|p| axis_ids(p) != first)
}

fn plain_chart(kind: &str) -> NewChart<'_> {
    NewChart {
        kind,
        series: Vec::new(),
        categories: None,
        title: None,
        x_title: None,
        y_title: None,
        legend: None,
        stacked: false,
        labels: false,
        number_format: None,
    }
}

/// A series of a type without any data.
fn plain_series(kind: &str, index: usize) -> Element {
    let source = NewSeries {
        name: None,
        values: String::new(),
        color: None,
    };
    let mut ser = plain_chart(kind).series(index, &source, 0);
    ser.remove_all("val");
    ser.remove_all("yVal");
    ser
}

/// The color that the theme has for a series.
fn theme_color(index: usize) -> Element {
    Element::new("a:schemeClr").with("val", format!("accent{}", index % 6 + 1))
}

/// Adds a series without data to the first plot and gives its number.
pub fn add_series(area: &mut Element, root: &Element) -> Result<usize, String> {
    let (mut index, mut order) = (0, 0);
    let count = series_count(area);
    for ser in area
        .elements()
        .filter(|e| is_plot(e))
        .flat_map(|p| p.all("ser"))
    {
        index = index.max(number_in(ser, "idx") + 1);
        order = order.max(number_in(ser, "order") + 1);
    }
    let plot = area.elements_mut().find(|e| is_plot(e));
    let plot = plot.ok_or("The chart is empty.")?;
    let last = plot.all("ser").last().cloned();
    let ser = match last {
        // It looks like the one before it, in the next color.
        Some(mut ser) => {
            ser.retain_elements(|e| {
                matches!(
                    e.local(),
                    "spPr" | "marker" | "invertIfNegative" | "cat" | "xVal" | "smooth" | "shape"
                )
            });
            for name in ["spPr", "marker"] {
                let Some(look) = ser.child_mut(name) else {
                    continue;
                };
                look.walk_mut(&mut |e| {
                    if e.local() == "solidFill" {
                        e.children.clear();
                        e.push(fitting(theme_color(index), root));
                    }
                });
            }
            let prefix = ser.prefix().to_owned();
            for (name, number) in [("order", order), ("idx", index)] {
                let number = super::element(&prefix, name).with("val", number);
                ser.insert_ordered(number, SERIES);
            }
            ser
        }
        None => {
            let kind = kind_of(plot).unwrap_or("column");
            let mut ser = fitting(plain_series(kind, index), root);
            set_val(&mut ser, "order", SERIES, Some(order.to_string()));
            let style = plot.child_val("scatterStyle");
            if plot.child("marker").is_some_and(|m| m.flag("val", true)) {
                show_marks(&mut ser, true);
            }
            if let Some(style) = style.filter(|s| s != "marker") {
                join_points(&mut ser, true, root);
                show_marks(&mut ser, style.ends_with("Marker"));
                let is_smooth = style.starts_with("smooth");
                set_val(
                    &mut ser,
                    "smooth",
                    SERIES,
                    Some(u8::from(is_smooth).to_string()),
                );
            }
            ser
        }
    };
    insert_series(plot, ser);
    Ok(count + 1)
}

/// Puts a series behind those that the plot has.
fn insert_series(plot: &mut Element, ser: Element) {
    plot.insert_ordered(ser, PLOT);
}

pub fn remove_series(area: &mut Element, nth: usize) {
    take_series(area, nth);
    tidy(area);
}

fn take_series(area: &mut Element, nth: usize) -> Option<Element> {
    let (plot, own) = *places(area).get(nth.checked_sub(1)?)?;
    let plot = plot_at(area, plot)?;
    let ser = plot.all("ser").nth(own).cloned();
    let mut at = 0;
    plot.retain_elements(|e| {
        let is_series = e.local() == "ser";
        at += usize::from(is_series);
        !is_series || at != own + 1
    });
    ser
}

/// Takes away plots that have lost all their series, and axes that nothing uses any more. One
/// plot always stays.
fn tidy(area: &mut Element) {
    let plots = area.elements().filter(|e| is_plot(e));
    let has_series: Vec<bool> = plots.map(|p| p.child("ser").is_some()).collect();
    let kept = has_series.iter().position(|has| *has).unwrap_or(0);
    let mut at = 0;
    area.retain_elements(|e| {
        if !is_plot(e) {
            return true;
        }
        at += 1;
        has_series[at - 1] || at - 1 == kept
    });
    let mut used = Vec::new();
    area.elements()
        .filter(|e| is_plot(e))
        .for_each(|p| used.extend(axis_ids(p)));
    area.retain_elements(|e| {
        !is_axis(e) || e.child_val("axId").is_some_and(|id| used.contains(&id))
    });
}

/// Puts a plot with these axes in front, since the first plot says which axes are the first ones.
fn lead_with(area: &mut Element, axes: &[String]) {
    use crate::sheets::xml::Node;
    let plots = area.children.iter().enumerate();
    let mut plots = plots.filter_map(|(i, n)| match n {
        Node::Element(e) if is_plot(e) => Some((i, axis_ids(e) == axes)),
        _ => None,
    });
    let front = plots.next();
    let own = plots.find(|p| p.1);
    if let (Some((front, false)), Some((own, _))) = (front, own) {
        let plot = area.children.remove(own);
        area.children.insert(front, plot);
    }
}

/// Puts a new plot behind the others.
fn insert_plot(area: &mut Element, plot: Element) {
    use crate::sheets::xml::Node;
    let is_plot_node = |n: &Node| matches!(n, Node::Element(e) if is_plot(e));
    let at = area.children.iter().rposition(is_plot_node);
    let at = at.map_or(area.children.len(), |i| i + 1);
    area.children.insert(at, Node::Element(plot));
}

/// Reads a series from the axis on one side or the other.
pub fn move_to_axis(
    area: &mut Element,
    nth: usize,
    is_second: bool,
    root: &Element,
) -> Result<(), String> {
    if is_on_second(area, nth) == is_second {
        return Ok(());
    }
    let plot = plot_with(area, nth).ok_or("The chart is empty.")?;
    let kind = plot.local().to_owned();
    if !matches!(
        kind.as_str(),
        "barChart" | "lineChart" | "areaChart" | "scatterChart"
    ) {
        return Err("This type of chart has no second axis.".into());
    }
    let first = first_axes(area);
    let on_first = |p: &Element| axis_ids(p) == first;
    if is_second {
        let mut stay = area.elements().filter(|e| is_plot(e) && on_first(e));
        if stay.by_ref().map(|p| p.all("ser").count()).sum::<usize>() < 2 {
            return Err("One series has to stay on the first axis.".into());
        }
    }
    let mut fresh = plot.clone();
    fresh.retain_elements(|e| e.local() != "ser");
    let is_target = |e: &&Element| is_plot(e) && on_first(e) != is_second;
    let known = area.elements().find(is_target).map(axis_ids);
    let ids = match known {
        Some(ids) => ids,
        None => add_second_axes(area, root)?,
    };
    let ser = take_series(area, nth).ok_or("The series is missing.")?;
    let target = area
        .elements_mut()
        .find(|e| is_plot(e) && e.local() == kind && axis_ids(e) == ids);
    match target {
        Some(plot) => insert_series(plot, ser),
        None => {
            set_axes(&mut fresh, &ids);
            insert_series(&mut fresh, ser);
            insert_plot(area, fresh);
        }
    }
    tidy(area);
    lead_with(area, &first);
    Ok(())
}

fn set_axes(plot: &mut Element, ids: &[String]) {
    plot.remove_all("axId");
    let prefix = plot.prefix().to_owned();
    for id in ids {
        plot.insert_ordered(super::element(&prefix, "axId").with("val", id), PLOT);
    }
}

/// Makes axes like the first ones, with the values on the other side, and gives their numbers.
fn add_second_axes(area: &mut Element, root: &Element) -> Result<Vec<String>, String> {
    let mut last = 0;
    for axis in area.elements().filter(|e| is_axis(e)) {
        last = last.max(number_in(axis, "axId"));
    }
    // Numbers beyond what the format allows are not continued.
    let last = last.min(1 << 30);
    let ids = [(last + 1).to_string(), (last + 2).to_string()];
    let find = |is_values| axis_of(area, is_values, false).cloned();
    let (labels, values) = find(false)
        .zip(find(true))
        .ok_or("The chart has no axes.")?;
    let mut new = Vec::new();
    for (mut axis, own, other) in [(values, 1, 0), (labels, 0, 1)] {
        axis.retain_elements(|e| {
            !matches!(
                e.local(),
                "majorGridlines"
                    | "minorGridlines"
                    | "title"
                    | "crossesAt"
                    | "majorUnit"
                    | "minorUnit"
            )
        });
        set_val(&mut axis, "axId", AXIS, Some(ids[own].clone()));
        set_val(&mut axis, "crossAx", AXIS, Some(ids[other].clone()));
        let is_values = own == 1;
        if is_values {
            if let Some(scaling) = axis.child_mut("scaling") {
                scaling.retain_elements(|e| e.local() == "orientation");
            }
            let place = match axis.child_val("axPos").as_deref() {
                Some("b") => "t",
                Some("t") => "b",
                Some("r") => "l",
                _ => "r",
            };
            set_val(&mut axis, "axPos", AXIS, Some(place.into()));
        }
        // The labels are there already, below the first axes.
        set_val(
            &mut axis,
            "delete",
            AXIS,
            Some(u8::from(!is_values).to_string()),
        );
        let crosses = if is_values { "max" } else { "autoZero" };
        set_val(&mut axis, "crosses", AXIS, Some(crosses.into()));
        new.push(fitting(axis, root));
    }
    use crate::sheets::xml::Node;
    let is_axis_node = |n: &Node| matches!(n, Node::Element(e) if is_axis(e));
    let at = area
        .children
        .iter()
        .rposition(is_axis_node)
        .map_or(0, |i| i + 1);
    area.children
        .splice(at..at, new.into_iter().map(Node::Element));
    Ok(ids.to_vec())
}

/// Draws one series of a chart in another way than the others, such as a line above columns.
pub fn move_to_kind(
    area: &mut Element,
    nth: usize,
    kind: &str,
    root: &Element,
) -> Result<(), String> {
    let plot = plot_with(area, nth).ok_or("The chart is empty.")?;
    let old = kind_of(plot).unwrap_or_default();
    if old == kind {
        return Ok(());
    }
    if !LAYERS.contains(&kind) || !LAYERS.contains(&old) {
        return Err(format!(
            "One series cannot have this type here. In one chart, {} go together. Change the type of the whole chart instead.",
            LAYERS.join(", ")
        ));
    }
    let ids = axis_ids(plot);
    let first = first_axes(area);
    let ser = take_series(area, nth).ok_or("The series is missing.")?;
    let index = number_in(&ser, "idx");
    let mut fresh = fitting(plain_series(kind, index), root);
    let color = [
        ser.path(&["spPr", "solidFill"]),
        ser.path(&["spPr", "ln", "solidFill"]),
    ];
    let color = if old == "line" { color[1] } else { color[0] };
    if let Some(color) = color.cloned()
        && let Some(shape) = fresh.child_mut("spPr")
    {
        let holder = if kind == "line" {
            line_of(shape, root)
        } else {
            shape
        };
        if let Some(own) = holder.child_mut("solidFill") {
            *own = color;
        }
    }
    for part in ser.elements() {
        if matches!(
            part.local(),
            "order" | "tx" | "dLbls" | "trendline" | "errBars" | "cat" | "val"
        ) {
            fresh.remove_all(part.local());
        }
    }
    for part in ser.elements() {
        let mut part = part.clone();
        match part.local() {
            // The places for labels are not the same for all types.
            "dLbls" => part.walk_mut(&mut |e| e.remove_all("dLblPos")),
            "order" | "tx" | "trendline" | "errBars" | "cat" | "val" => {}
            _ => continue,
        }
        fresh.insert_ordered(part, SERIES);
    }
    let target = area
        .elements_mut()
        .find(|e| is_plot(e) && kind_of(e) == Some(kind) && axis_ids(e) == ids);
    match target {
        Some(plot) => insert_series(plot, fresh),
        None => {
            let mut plot = fitting(plain_chart(kind).plot(0), root);
            set_axes(&mut plot, &ids);
            insert_series(&mut plot, fresh);
            insert_plot(area, plot);
        }
    }
    tidy(area);
    lead_with(area, &first);
    Ok(())
}

/// Puts the series of a plot on top of each other, or side by side again.
pub fn stack(plot: &mut Element, stacking: &str) -> Result<(), String> {
    let is_bar = plot.local() == "barChart";
    if !is_bar && !matches!(plot.local(), "lineChart" | "areaChart") {
        return Err("This type of chart cannot be stacked.".into());
    }
    let grouping = match stacking {
        "none" if is_bar => "clustered",
        "none" => "standard",
        "stacked" => "stacked",
        "percent" => "percentStacked",
        _ => return Err("\"stacking\" is none, stacked, or percent.".into()),
    };
    let was_stacked = plot
        .child_val("grouping")
        .is_some_and(|g| g.ends_with("tacked"));
    set_val(plot, "grouping", PLOT, Some(grouping.into()));
    if is_bar && was_stacked != (stacking != "none") {
        let overlap = (stacking != "none").then(|| "100".to_owned());
        set_val(plot, "overlap", PLOT, overlap);
    }
    Ok(())
}

/// Changes a setting that only some types of chart have.
pub fn set_plot(plot: &mut Element, name: &str, value: &str) -> Result<(), String> {
    let fits = match name {
        "gapWidth" | "overlap" => plot.local() == "barChart",
        "holeSize" => plot.local() == "doughnutChart",
        "firstSliceAng" => matches!(plot.local(), "pieChart" | "doughnutChart"),
        _ => true,
    };
    if !fits {
        return Err("This type of chart does not have this setting.".into());
    }
    set_val(plot, name, PLOT, Some(value.into()));
    Ok(())
}

fn show_marks(ser: &mut Element, on: bool) {
    let is_off = ser
        .child("marker")
        .is_some_and(|m| m.child_val("symbol").as_deref() == Some("none"));
    match on {
        true if is_off => ser.remove_all("marker"),
        false => {
            let marker = ser.ensure_ordered("marker", SERIES);
            set_val(marker, "symbol", &["symbol", "size"], Some("none".into()));
        }
        true => {}
    }
}

/// Draws a line from point to point, or only the points.
fn join_points(ser: &mut Element, on: bool, root: &Element) {
    let index = number_in(ser, "idx");
    let mark = ser.path(&["marker", "spPr", "solidFill"]).cloned();
    let line = line_of(ser.ensure_ordered("spPr", SERIES), root);
    let is_off = line.child("noFill").is_some();
    if on == !is_off {
        return;
    }
    line.children.clear();
    if on {
        line.set_attr("w", "19050");
        let theme = || Element::new("a:solidFill").with_child(theme_color(index));
        line.push(mark.unwrap_or_else(|| fitting(theme(), root)));
        line.push(fitting(Element::new("a:round"), root));
    } else {
        line.push(fitting(Element::new("a:noFill"), root));
    }
}

/// Shows or hides the marks at the points, the lines between them, and their curves, for all
/// series of a plot and for those that come later.
pub fn draw_points(
    plot: &mut Element,
    (marks, lines, smooth): (Option<bool>, Option<bool>, Option<bool>),
    root: &Element,
) -> Result<(), String> {
    let is_scatter = plot.local() == "scatterChart";
    if !is_scatter && plot.local() != "lineChart" || !is_scatter && lines.is_some() {
        return Err("Only lines and scatter charts have marks and curves.".into());
    }
    for ser in plot.elements_mut().filter(|e| e.local() == "ser") {
        if let Some(on) = lines {
            join_points(ser, on, root);
        }
        if let Some(on) = marks {
            show_marks(ser, on);
        }
        if let Some(on) = smooth {
            set_val(ser, "smooth", SERIES, Some(u8::from(on).to_string()));
        }
    }
    if !is_scatter {
        if let Some(on) = marks {
            set_val(plot, "marker", PLOT, Some(u8::from(on).to_string()));
        }
        return Ok(());
    }
    let old = plot.child_val("scatterStyle").unwrap_or_default();
    let is_joined = lines.unwrap_or(old != "marker");
    let has_marks = marks.unwrap_or(old.to_lowercase().ends_with("marker"));
    let is_smooth = smooth.unwrap_or(old.starts_with("smooth"));
    let style = match (is_joined, is_smooth, has_marks) {
        (false, ..) => "marker",
        (true, true, true) => "smoothMarker",
        (true, true, false) => "smooth",
        (true, false, true) => "lineMarker",
        (true, false, false) => "line",
    };
    set_val(plot, "scatterStyle", PLOT, Some(style.into()));
    Ok(())
}

/// Where labels can be in a plot. Another place makes Excel call the file damaged.
pub fn label_places(plot: &Element) -> &'static [&'static str] {
    let is_stacked = plot
        .child_val("grouping")
        .is_some_and(|g| g.ends_with("tacked"));
    match plot.local() {
        "barChart" if is_stacked => &["ctr", "inEnd", "inBase"],
        "barChart" => &["ctr", "inEnd", "inBase", "outEnd"],
        "lineChart" | "scatterChart" | "bubbleChart" => &["ctr", "t", "b", "l", "r"],
        "pieChart" | "ofPieChart" => &["bestFit", "ctr", "inEnd", "outEnd"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::super::chart::c;
    use super::*;
    use crate::sheets::xml::Document;

    fn chart(kinds: &[(&str, usize)]) -> Element {
        let mut area = c("plotArea");
        let mut order = 0;
        for (kind, count) in kinds {
            let mut plot = plain_chart(kind).plot(0);
            for _ in 0..*count {
                insert_series(&mut plot, plain_series(kind, order));
                order += 1;
            }
            area.push(plot);
        }
        area.push(plain_chart("column").axis(true));
        area.push(plain_chart("column").axis(false));
        area
    }

    fn root() -> Element {
        c("chartSpace")
    }

    fn shape(area: &Element) -> String {
        let plots = area.elements().filter(|e| is_plot(e));
        let own = |p: &Element| format!("{}:{}", kind_of(p).unwrap_or("?"), p.all("ser").count());
        plots.map(own).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_series_changes_its_axis_and_goes_back() {
        let mut area = chart(&[("column", 3)]);
        move_to_axis(&mut area, 2, true, &root()).unwrap();
        assert_eq!(shape(&area), "column:2 column:1");
        assert!(is_on_second(&area, 2) && !is_on_second(&area, 3));
        assert_eq!(area.elements().filter(|e| is_axis(e)).count(), 4);
        let second = axis_of(&area, true, true).unwrap();
        assert_eq!(second.child_val("axPos").as_deref(), Some("r"));
        assert_eq!(second.child_val("crosses").as_deref(), Some("max"));
        move_to_axis(&mut area, 2, false, &root()).unwrap();
        assert_eq!(shape(&area), "column:3");
        assert_eq!(area.elements().filter(|e| is_axis(e)).count(), 2);
    }

    #[test]
    fn one_series_stays_on_the_first_axis() {
        let mut area = chart(&[("column", 1)]);
        assert!(move_to_axis(&mut area, 1, true, &root()).is_err());
        assert_eq!(shape(&area), "column:1");
    }

    #[test]
    fn a_series_becomes_a_line_and_keeps_its_number() {
        let mut area = chart(&[("column", 3)]);
        move_to_kind(&mut area, 1, "line", &root()).unwrap();
        assert_eq!(shape(&area), "column:2 line:1");
        assert_eq!(plot_with(&area, 1).and_then(kind_of), Some("line"));
        assert_eq!(plot_with(&area, 2).and_then(kind_of), Some("column"));
        assert!(move_to_kind(&mut area, 2, "pie", &root()).is_err());
        remove_series(&mut area, 1);
        assert_eq!(shape(&area), "column:2");
    }

    #[test]
    fn new_series_take_the_look_of_the_plot() {
        let mut area = chart(&[("scatter", 0)]);
        let plot = plot_mut(&mut area, 1).unwrap();
        draw_points(plot, (Some(false), Some(true), Some(true)), &root()).unwrap();
        assert_eq!(add_series(&mut area, &root()), Ok(1));
        assert_eq!(add_series(&mut area, &root()), Ok(2));
        let ser = nth_series(&mut area, 2).unwrap();
        assert_eq!(ser.child_val("smooth").as_deref(), Some("1"));
        assert_eq!(
            ser.path(&["marker"])
                .unwrap()
                .child_val("symbol")
                .as_deref(),
            Some("none")
        );
        assert!(ser.path(&["spPr", "ln", "solidFill"]).is_some());
        // The parts are in the order that the format asks for.
        let xml = Document::new(area).to_xml();
        assert!(xml.find("<c:idx").unwrap() < xml.find("<c:order").unwrap());
        assert!(xml.find("</c:ser>").unwrap() < xml.find("<c:axId").unwrap());
    }

    #[test]
    fn bars_are_stacked() {
        let mut area = chart(&[("bar", 2)]);
        let plot = plot_mut(&mut area, 1).unwrap();
        stack(plot, "percent").unwrap();
        assert_eq!(plot.child_val("overlap").as_deref(), Some("100"));
        assert_eq!(label_places(plot), ["ctr", "inEnd", "inBase"]);
        stack(plot, "none").unwrap();
        assert_eq!(plot.child_val("grouping").as_deref(), Some("clustered"));
        assert!(plot.child("overlap").is_none());
        assert!(set_plot(plot, "holeSize", "50").is_err());
    }
}
