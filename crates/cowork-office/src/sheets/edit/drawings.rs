//! Changing, moving, and deleting charts, pictures, and shapes.

use super::chart::{self, KINDS, NewChart, NewSeries};
use super::chart_look::{Look, axes_of};
use super::chart_plots::has_text;
use super::objects::{CHART_SPACE, ChartSource, DRAWING_MAIN, DRAWING_SPACE, EMU_PER_POINT};
use super::ops::Action;
use super::{Editor, element};
use crate::sheets::drawings::{is_shown, name_of, slicer_name};
use crate::sheets::layout::{Metrics, drawing_rect};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};
use crate::sheets::package::Package;
use crate::sheets::xml::Element;

/// The order of what is in a series, for all types of chart.
pub const SERIES: &[&str] = &[
    "idx",
    "order",
    "tx",
    "spPr",
    "explosion",
    "invertIfNegative",
    "marker",
    "pictureOptions",
    "dPt",
    "dLbls",
    "trendline",
    "errBars",
    "cat",
    "val",
    "xVal",
    "yVal",
    "bubbleSize",
    "bubble3D",
    "smooth",
    "shape",
    "extLst",
];
pub const CHART: &[&str] = &[
    "title",
    "autoTitleDeleted",
    "pivotFmts",
    "view3D",
    "floor",
    "sideWall",
    "backWall",
    "plotArea",
    "legend",
    "plotVisOnly",
    "dispBlanksAs",
    "showDLblsOverMax",
    "extLst",
];
/// Sizes of a drawing in points.
const SIZES: std::ops::RangeInclusive<f64> = 5.0..=10_000.0;

/// Where a drawing is written.
pub struct Found {
    pub part: String,
    /// Its position among the entries of that part.
    pub index: usize,
}

/// A place on a sheet, in points.
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Finds a drawing by its name on the sheet that `owner` holds. `nth` counts from 1 among those of
/// the same name.
pub fn find(
    package: &mut Package<'_>,
    owner: &str,
    name: &str,
    nth: Option<usize>,
) -> Result<Found, String> {
    let mut names = Vec::new();
    let mut matching = Vec::new();
    for link in package.relationships(owner)? {
        if link.kind != "drawing" || link.external {
            continue;
        }
        let doc = package.document(&link.target)?;
        let doc = doc.ok_or_else(|| format!("The file is missing its part {}.", link.target))?;
        for (index, entry) in doc.root.elements().enumerate() {
            let own = name_of(entry);
            if own == name {
                let found = Found {
                    part: link.target.clone(),
                    index,
                };
                matching.push((is_shown(entry), found));
            } else {
                names.push(own);
            }
        }
    }
    // Hidden ones are not counted, because nothing lists them.
    matching.sort_by_key(|(is_shown, _)| !is_shown);
    let count = matching.len();
    let nth = nth.unwrap_or(1);
    if let Some(found) = nth.checked_sub(1).and_then(|n| matching.into_iter().nth(n)) {
        return Ok(found.1);
    }
    if count > 0 {
        return Err(format!("The sheet has {count} of the name \"{name}\"."));
    }
    let list = if names.is_empty() {
        "It has none.".into()
    } else {
        format!("It has {}.", names.join(", "))
    };
    Err(format!(
        "The sheet has no picture or chart \"{name}\". {list}"
    ))
}

/// The entry for something new, with its corner in a cell.
pub fn new_anchor(
    content: Element,
    from: (u32, u32),
    offset: (f64, f64),
    size: (f64, f64),
) -> Element {
    let e = |name: &str| element("xdr:", name);
    let number = |name: &str, value: i64| e(name).with_text(&value.to_string());
    e("oneCellAnchor")
        .with("xmlns:xdr", DRAWING_SPACE)
        .with("xmlns:a", DRAWING_MAIN)
        .with_child(
            e("from")
                .with_child(number("col", from.1.into()))
                .with_child(number("colOff", emu(offset.0)))
                .with_child(number("row", from.0.into()))
                .with_child(number("rowOff", emu(offset.1))),
        )
        .with_child(e("ext").with("cx", emu(size.0)).with("cy", emu(size.1)))
        .with_child(content)
        .with_child(e("clientData"))
}

fn emu(points: f64) -> i64 {
    (points * EMU_PER_POINT).round() as i64
}

/// Writes the place of a drawing. Its corner stays in the same cell unless it moved.
pub fn put(anchor: &mut Element, metrics: &Metrics, place: &Place, has_moved: bool) {
    let write = |anchor: &mut Element, name: &str, at: (f64, f64)| {
        if let Some(e) = anchor.child_mut(name) {
            for (part, value) in corner(metrics, at) {
                if let Some(e) = e.child_mut(part) {
                    e.set_text(&value.to_string());
                }
            }
        }
    };
    if has_moved {
        write(anchor, "from", (place.x, place.y));
        if let Some(e) = anchor.child_mut("pos") {
            e.set_attr("x", &emu(place.x).to_string());
            e.set_attr("y", &emu(place.y).to_string());
        }
    }
    let end = (place.x + place.width, place.y + place.height);
    write(anchor, "to", end);
    if let Some(e) = anchor.child_mut("ext") {
        e.set_attr("cx", &emu(place.width).to_string());
        e.set_attr("cy", &emu(place.height).to_string());
    }
}

/// Gives a copy ids that the drawing does not have yet, and a name of its own, which is returned.
pub fn number(anchor: &mut Element, root: &Element, stem: &str, name: &str) -> String {
    let mut last = 1;
    let mut names = Vec::new();
    root.walk(&mut |e| {
        if e.local() == "cNvPr" {
            last = last.max(e.index("id").unwrap_or(0));
            names.extend(e.attr("name"));
        }
    });
    let is_free = |name: &String| !names.contains(name);
    let name = Some(name.to_owned()).filter(is_free).unwrap_or_else(|| {
        let numbered = (2..).map(|n| format!("{stem} {n}"));
        numbered.into_iter().find(is_free).unwrap_or_default()
    });
    // Ids beyond what the format allows are not continued.
    let mut next = last.min(1 << 30) + 1;
    let mut ids = Vec::new();
    let mut is_first = true;
    anchor.walk_mut(&mut |e| {
        if e.local() != "cNvPr" {
            return;
        }
        if let Some(old) = e.attr("id") {
            ids.push((old, next.to_string()));
        }
        e.set_attr("id", &next.to_string());
        next += 1;
        if std::mem::take(&mut is_first) {
            e.set_attr("name", &name);
        }
    });
    // Lines that connect two shapes name them.
    anchor.walk_mut(&mut |e| {
        if matches!(e.local(), "stCxn" | "endCxn")
            && let Some(old) = e.attr("id")
            && let Some((_, new)) = ids.iter().find(|(known, _)| *known == old)
        {
            e.set_attr("id", new);
        }
    });
    name
}

/// The size of a new picture in points. One side follows from the other, and without either the
/// picture has its own size as long as that is not huge.
pub fn picture_size(
    (width, height): (f64, f64),
    wanted: (Option<f64>, Option<f64>),
) -> Result<(f64, f64), String> {
    const LARGEST: f64 = 480.0;
    let ratio = width / height;
    let size = match wanted {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w / ratio),
        (None, Some(h)) => (h * ratio, h),
        (None, None) => {
            // Pixels are three quarters of a point.
            let scale = (LARGEST / width.max(height)).min(0.75);
            (width * scale, height * scale)
        }
    };
    let is_given = wanted.0.is_some() || wanted.1.is_some();
    if is_given && (!SIZES.contains(&size.0) || !SIZES.contains(&size.1)) {
        return Err("\"width\" and \"height\" are points between 5 and 10000.".into());
    }
    Ok((size.0.max(1.0), size.1.max(1.0)))
}

pub fn is_plot(e: &Element) -> bool {
    e.local().ends_with("Chart")
}

pub fn is_axis(e: &Element) -> bool {
    e.local().ends_with("Ax")
}

/// The type of a plot, as operations name it.
pub fn kind_of(plot: &Element) -> Option<&'static str> {
    Some(match plot.local() {
        "barChart" if plot.child_val("barDir").as_deref() == Some("bar") => "bar",
        "barChart" => "column",
        "lineChart" => "line",
        "areaChart" => "area",
        "pieChart" => "pie",
        "doughnutChart" => "doughnut",
        "scatterChart" => "scatter",
        _ => return None,
    })
}

/// Declares the namespaces of a new element when the chart has other names for them.
pub fn fitting(mut e: Element, root: &Element) -> Element {
    for (name, space) in [("xmlns:c", CHART_SPACE), ("xmlns:a", DRAWING_MAIN)] {
        if root.attr(name).as_deref() != Some(space) {
            e.set_attr(name, space);
        }
    }
    e
}

/// The formula behind the name, labels, or values of a series.
fn reference_of(ser: &Element, names: [&str; 2]) -> Option<String> {
    let holder = names.iter().find_map(|n| ser.child(n))?;
    let source = holder.elements().find(|e| e.child("f").is_some())?;
    Some(source.child("f")?.text())
}

/// A color that was chosen for a series, unlike one that the theme gives it.
fn own_color(ser: &Element) -> Option<String> {
    let shape = ser.child("spPr")?;
    let fill = [
        shape.path(&["solidFill", "srgbClr"]),
        shape.path(&["ln", "solidFill", "srgbClr"]),
        ser.path(&["marker", "spPr", "solidFill", "srgbClr"]),
    ];
    let color = fill.into_iter().flatten().next()?.attr("val")?;
    Some(format!("#{color}"))
}

fn read_series(plots: &[Element]) -> ChartSource {
    let mut source = ChartSource {
        series: Vec::new(),
        categories: None,
        points: 0,
    };
    for ser in plots.iter().flat_map(|p| p.all("ser")) {
        // Values that stand in the chart itself are put back by keep_lists.
        let values = reference_of(ser, ["val", "yVal"]).unwrap_or_default();
        let points = values
            .rsplit('!')
            .next()
            .and_then(|a| Area::parse(&a.replace('$', "")))
            .map_or(1, Area::cells);
        source.points = source.points.max(points);
        let name = match reference_of(ser, ["tx", "tx"]) {
            Some(reference) => Some(Ok(reference)),
            None => ser.path(&["tx", "v"]).map(|v| Err(v.text())),
        };
        let categories = reference_of(ser, ["cat", "xVal"]);
        source.categories = source.categories.or(categories);
        source.series.push(NewSeries {
            name,
            values,
            color: own_color(ser),
        });
    }
    source
}

/// Puts values and categories that stand in the chart itself, and not in cells, into the series
/// of a new type.
fn keep_lists(area: &mut Element, old: &[Element]) {
    let Some(plot) = area.elements_mut().find(|e| is_plot(e)) else {
        return;
    };
    let is_scatter = plot.local() == "scatterChart";
    let own = if is_scatter {
        ["xVal", "yVal"]
    } else {
        ["cat", "val"]
    };
    let new = plot.elements_mut().filter(|e| e.local() == "ser");
    for (new, old) in new.zip(old.iter().flat_map(|p| p.all("ser"))) {
        for (own, names) in own.into_iter().zip([["cat", "xVal"], ["val", "yVal"]]) {
            if reference_of(old, names).is_some() {
                continue;
            }
            let list = names.iter().find_map(|n| old.child(n));
            if own != "cat" && own != "xVal" || list.is_some() {
                new.remove_all(own);
            }
            if let Some(list) = list {
                let mut list = list.clone();
                list.name = format!("{}{own}", list.prefix());
                new.insert_ordered(list, SERIES);
            }
        }
    }
}

/// Puts other data into the series of a plot, which keep their look.
fn change_data(
    plot: &mut Element,
    new: &NewChart<'_>,
    points: usize,
    has_text: bool,
    root: &Element,
) {
    let old: Vec<Element> = plot.all("ser").cloned().collect();
    let series = new.series.iter().enumerate().map(|(i, series)| {
        let fresh = new.series(i, series, points);
        let Some(mut e) = old.get(i).cloned() else {
            return fitting(fresh, root);
        };
        for name in ["tx", "cat", "val", "xVal", "yVal"] {
            let mut part = fresh.child(name).cloned();
            // Dates on an axis stay dates.
            let has_numbers = e.path(&[name, "numRef"]).is_some();
            if let Some(reference) = part
                .as_mut()
                .filter(|_| name == "cat" && has_numbers && !has_text)
                && let Some(reference) = reference.child_mut("strRef")
            {
                reference.name = "c:numRef".into();
            }
            e.remove_all(name);
            if let Some(part) = part {
                e.insert_ordered(fitting(part, root), SERIES);
            }
        }
        e
    });
    let series: Vec<Element> = series.collect();
    let at = plot.elements().position(|e| e.local() == "ser");
    let mut parts: Vec<Element> = plot
        .elements()
        .filter(|e| e.local() != "ser")
        .cloned()
        .collect();
    let at = at.unwrap_or_else(|| {
        let is_before = |e: &Element| {
            matches!(
                e.local(),
                "barDir" | "grouping" | "varyColors" | "scatterStyle"
            )
        };
        parts.iter().filter(|e| is_before(e)).count()
    });
    parts.splice(at..at, series);
    plot.children.clear();
    parts.into_iter().for_each(|e| plot.push(e));
}

/// The text of a title, without the names of its cells.
fn title_text(e: Option<&Element>) -> Option<String> {
    let rich = e?.path(&["tx", "rich"])?;
    let mut text = String::new();
    rich.walk(&mut |e| {
        if e.local() == "t" {
            text.push_str(&e.text());
        }
    });
    Some(text).filter(|t| !t.is_empty())
}

/// Replaces the plots of a chart by one of another type.
fn change_kind(area: &mut Element, new: &mut NewChart<'_>, points: usize, root: &Element) {
    let plots: Vec<Element> = area.elements().filter(|e| is_plot(e)).cloned().collect();
    let axes: Vec<Element> = area.elements().filter(|e| is_axis(e)).cloned().collect();
    let grouping = plots.first().and_then(|p| p.child_val("grouping"));
    let grouping = grouping.filter(|g| matches!(g.as_str(), "stacked" | "percentStacked"));
    new.stacked = grouping.is_some();
    new.labels = plots.iter().any(|p| {
        let mut has = false;
        p.walk(&mut |e| {
            has |= matches!(e.local(), "showVal" | "showPercent") && e.flag("val", true);
        });
        has
    });
    let is_upright = |kind: &str| matches!(kind, "column" | "line" | "area");
    let old_kind = plots.first().and_then(kind_of);
    let keeps_axes = plots.len() == 1
        && axes.len() == 2
        && old_kind.is_some_and(is_upright)
        && is_upright(new.kind);
    let (first, second) = axes_of(area);
    let (first, second) = (first.map(|i| &axes[i]), second.map(|i| &axes[i]));
    let titles = [first, second].map(|a| title_text(a.and_then(|a| a.child("title"))));
    let format = second
        .and_then(|a| a.child("numFmt"))
        .filter(|f| !f.flag("sourceLinked", false))
        .and_then(|f| f.attr("formatCode"));
    let new = NewChart {
        kind: new.kind,
        series: std::mem::take(&mut new.series),
        categories: new.categories.take(),
        title: None,
        x_title: titles[0].as_deref(),
        y_title: titles[1].as_deref(),
        legend: None,
        stacked: new.stacked,
        labels: new.labels,
        number_format: format.as_deref(),
    };
    let mut plot = new.plot(points);
    if grouping.as_deref() == Some("percentStacked")
        && let Some(e) = plot.child_mut("grouping")
        && e.attr("val").as_deref() == Some("stacked")
    {
        e.set_attr("val", "percentStacked");
    }
    let mut parts = Vec::new();
    if keeps_axes {
        let ids = plots[0].all("axId").filter_map(|a| a.attr("val"));
        for (own, id) in plot.elements_mut().filter(|e| e.local() == "axId").zip(ids) {
            own.set_attr("val", &id);
        }
        parts.push(plot);
        for mut axis in axes {
            if let Some(e) = axis.child_mut("crossBetween") {
                e.set_attr(
                    "val",
                    if new.kind == "area" {
                        "midCat"
                    } else {
                        "between"
                    },
                );
            }
            parts.push(axis);
        }
    } else {
        parts.push(plot);
        if !new.is_round() {
            parts.extend([new.axis(true), new.axis(false)]);
        }
    }
    let at = area.elements().position(is_plot).unwrap_or(0);
    let mut all: Vec<Element> = Vec::new();
    for (index, e) in area.elements().enumerate() {
        if index == at {
            all.extend(parts.drain(..).map(|p| fitting(p, root)));
        }
        if !is_plot(e) && !is_axis(e) {
            all.push(e.clone());
        }
    }
    area.children.clear();
    all.into_iter().for_each(|e| area.push(e));
}

/// Writes or removes the title of a chart or an axis. The look of the one it had stays, and `fresh`
/// makes one when there was none.
pub fn set_title(
    holder: &mut Element,
    text: Option<&str>,
    order: &[&str],
    fresh: impl FnOnce(&str) -> Element,
) {
    let has_run = |e: &Element| e.path(&["tx", "rich", "p", "r", "t"]).is_some();
    let Some(text) = text else {
        holder.remove_all("title");
        return;
    };
    let Some(rich) = holder
        .child_mut("title")
        .filter(|t| has_run(t))
        .and_then(|t| t.child_mut("tx")?.child_mut("rich"))
    else {
        holder.remove_all("title");
        holder.insert_ordered(fresh(text), order);
        return;
    };
    let mut is_first = true;
    rich.retain_elements(|e| e.local() != "p" || std::mem::take(&mut is_first));
    let mut is_first = true;
    if let Some(p) = rich.child_mut("p") {
        p.retain_elements(|e| match e.local() {
            "r" => std::mem::take(&mut is_first),
            kind => !matches!(kind, "fld" | "br"),
        });
        if let Some(t) = p.child_mut("r").and_then(|r| r.child_mut("t")) {
            t.set_text(text);
        }
    }
}

/// The text of a title that has something to show.
pub fn wanted_title(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|t| !t.is_empty())
}

fn change_title(body: &mut Element, text: Option<&str>, root: &Element) {
    let text = wanted_title(text);
    set_title(body, text, CHART, |text| {
        fitting(chart::title(text, 1400, true, false), root)
    });
    body.remove_all("autoTitleDeleted");
    let deleted = Element::new(format!("{}autoTitleDeleted", body.prefix()))
        .with("val", u8::from(text.is_none()));
    body.insert_ordered(deleted, CHART);
}

/// The cell under a place on the sheet, and how far into it the place is.
fn corner(metrics: &Metrics, (x, y): (f64, f64)) -> [(&'static str, i64); 4] {
    let (x, y) = (x.max(0.0), y.max(0.0));
    let col = metrics.col_at(x).min(MAX_COLS - 1);
    let row = metrics.row_at(y).min(MAX_ROWS - 1);
    let emu = |points: f64| (points.max(0.0) * EMU_PER_POINT).round() as i64;
    [
        ("col", i64::from(col)),
        ("colOff", emu(x - metrics.x(col))),
        ("row", i64::from(row)),
        ("rowOff", emu(y - metrics.y(row))),
    ]
}

impl Editor<'_> {
    fn find_drawing(
        &mut self,
        sheet: usize,
        name: &str,
        nth: Option<usize>,
    ) -> Result<Found, String> {
        let owner = self.file.sheets[sheet].part.clone();
        find(&mut self.file.package, &owner, name, nth)
    }

    pub fn delete_drawing(
        &mut self,
        sheet: usize,
        name: &str,
        nth: Option<usize>,
    ) -> Result<String, String> {
        let found = self.find_drawing(sheet, name, nth)?;
        let mut doc = self.document(&found.part)?;
        let own = doc.root.elements().nth(found.index).and_then(slicer_name);
        if let Some(own) = own {
            self.delete_slicer(sheet, &own)?;
            return Ok(format!(
                "Deleted the slicer \"{own}\" from sheet \"{}\".",
                self.sheet_name(sheet)
            ));
        }
        let mut ids = Vec::new();
        if let Some(anchor) = doc.root.elements().nth(found.index) {
            anchor.walk(&mut |e| {
                ids.extend(["id", "embed", "link"].iter().filter_map(|a| e.rel_id(a)));
            });
        }
        let mut index = 0;
        doc.root.retain_elements(|_| {
            index += 1;
            index - 1 != found.index
        });
        let rest = doc.to_xml();
        self.file.package.set(&found.part, rest.clone());
        for part in self.file.package.relationships(&found.part)? {
            // Two pictures can share one file.
            if !ids.contains(&part.id) || rest.contains(&format!("\"{}\"", part.id)) {
                continue;
            }
            self.file
                .package
                .remove_relationship(&found.part, &part.id)?;
            if !part.external && !self.is_used(&part.target)? {
                self.remove_with_children(&part.target)?;
            }
        }
        Ok(format!(
            "Deleted \"{name}\" from sheet \"{}\".",
            self.sheet_name(sheet)
        ))
    }

    pub fn place_drawing(&mut self, action: &Action) -> Result<String, String> {
        let Action::PlaceDrawing {
            sheet,
            name,
            nth,
            at,
            dx,
            dy,
            width,
            height,
        } = action
        else {
            return Err("This does not place a drawing.".into());
        };
        let sheet = self.sheet(sheet)?;
        if [dx, dy].iter().any(|v| v.is_some()) && at.is_none() {
            return Err("\"dx\" and \"dy\" need the cell \"at\".".into());
        }
        if at.is_none() && width.is_none() && height.is_none() {
            return Err("Give \"at\", \"width\", or \"height\".".into());
        }
        if [width, height]
            .into_iter()
            .flatten()
            .any(|v| !SIZES.contains(v))
        {
            return Err("\"width\" and \"height\" are points between 5 and 10000.".into());
        }
        let found = self.find_drawing(sheet, name, *nth)?;
        let book = self.file.read()?;
        let metrics = Metrics::new(&book, &book.sheets[sheet]);
        let mut doc = self.document(&found.part)?;
        let anchor = doc.root.elements_mut().nth(found.index);
        let anchor = anchor.ok_or("The drawing is missing.")?;
        let (mut x, mut y, w, h) =
            drawing_rect(&metrics, &crate::sheets::drawings::read_anchor(anchor));
        if let Some(at) = at {
            let own = Some(self.sheet_name(sheet).to_owned());
            let (place, area) = self.place(at, &own)?;
            if place != sheet {
                return Err("\"at\" has to be on the sheet of the drawing.".into());
            }
            x = metrics.x(area.left) + dx.unwrap_or(0.0);
            y = metrics.y(area.top) + dy.unwrap_or(0.0);
        }
        let (x, y) = (x.max(0.0), y.max(0.0));
        let (w, h) = (width.unwrap_or(w), height.unwrap_or(h));
        let place = Place {
            x,
            y,
            width: w,
            height: h,
        };
        put(anchor, &metrics, &place, at.is_some());
        self.file.package.set(&found.part, doc.to_xml());
        let at = Area::cell(metrics.row_at(y), metrics.col_at(x));
        Ok(format!(
            "\"{name}\" is at {} now, {w:.0} by {h:.0} points.",
            self.name_of(sheet, at)
        ))
    }

    /// The part of the file that a chart is in.
    pub fn chart_part(
        &mut self,
        sheet: usize,
        name: &str,
        nth: Option<usize>,
    ) -> Result<String, String> {
        let found = self.find_drawing(sheet, name, nth)?;
        let mut id = None;
        if let Some(anchor) = self.document(&found.part)?.root.elements().nth(found.index) {
            anchor.walk(&mut |e| {
                if e.local() == "chart" && id.is_none() {
                    id = e.rel_id("id");
                }
            });
        }
        let links = self.file.package.relationships(&found.part)?;
        links
            .into_iter()
            .find(|l| Some(&l.id) == id.as_ref() && !l.external)
            .map(|l| l.target)
            .ok_or_else(|| format!("\"{name}\" is not a chart."))
    }

    pub fn change_chart(&mut self, action: &Action) -> Result<String, String> {
        let Action::ChangeChart {
            sheet,
            name,
            nth,
            kind,
            title,
            range,
            series,
            categories,
            legend,
            x_title,
            y_title,
            labels,
            colors,
            number_format,
        } = action
        else {
            return Err("This does not change a chart.".into());
        };
        if let Some(kind) = kind
            && !KINDS.contains(&kind.as_str())
        {
            return Err(format!(
                "There is no chart type \"{kind}\". Use one of: {}.",
                KINDS.join(", ")
            ));
        }
        let sheet = self.sheet(sheet)?;
        let part = self.chart_part(sheet, name, *nth)?;
        let mut doc = self.document(&part)?;
        let root = {
            let mut root = doc.root.clone();
            root.children.clear();
            root
        };
        let body = doc.root.child_mut("chart");
        let body = body
            .filter(|b| b.child("plotArea").is_some())
            .ok_or("This kind of chart cannot be changed here.")?;
        let plots: Vec<Element> = body
            .path(&["plotArea"])
            .into_iter()
            .flat_map(Element::elements)
            .filter(|e| is_plot(e))
            .cloned()
            .collect();
        let old_kind = match plots.as_slice() {
            [only] => kind_of(only),
            _ => None,
        };
        let has_data = range.is_some() || series.is_some() || categories.is_some();
        // A round chart has colors for its slices and not for the series.
        let is_round = matches!(kind.as_deref().or(old_kind), Some("pie" | "doughnut"));
        let of_series = series.iter().flatten().filter(|_| !is_round);
        let of_series = of_series.map(|s| s.color.as_deref());
        let look = Look {
            legend: legend.as_deref(),
            x_title: x_title.as_ref().map(Option::as_deref),
            y_title: y_title.as_ref().map(Option::as_deref),
            labels: *labels,
            colors: match colors {
                Some(colors) => colors.iter().map(Option::as_deref).collect(),
                None => of_series.collect(),
            },
            number_format: number_format.as_ref().map(Option::as_deref),
        };
        if kind.is_none() && title.is_none() && !has_data && look.is_empty() {
            return Err("Say what to change, such as \"type\", \"title\", or \"range\".".into());
        }
        let is_same_kind = kind.is_none() || kind.as_deref() == old_kind;
        if has_data || !is_same_kind {
            let new_kind = kind.as_deref().or(old_kind).ok_or(
                "This chart has several types in one, or one that cannot be made here. Give a \"type\" as well.",
            )?;
            let given =
                self.chart_series(sheet, new_kind == "scatter", range, series, categories)?;
            let is_given = given.is_some();
            let source = given.unwrap_or_else(|| read_series(&plots));
            let points = source.points.min(200) as usize;
            let mut new = NewChart {
                kind: new_kind,
                series: source.series,
                categories: source.categories,
                title: None,
                x_title: None,
                y_title: None,
                legend: None,
                stacked: false,
                labels: false,
                number_format: None,
            };
            let area = body.child_mut("plotArea").ok_or("The chart has no plot.")?;
            if is_same_kind {
                let book = self.file.read()?;
                let categories = new.categories.as_deref();
                let has_text = categories.is_some_and(|c| has_text(&book, c));
                if let Some(plot) = area.elements_mut().find(|e| is_plot(e)) {
                    change_data(plot, &new, points, has_text, &root);
                }
            } else {
                let is_round = new.is_round();
                change_kind(area, &mut new, points, &root);
                if !is_given {
                    keep_lists(area, &plots);
                }
                // Without a legend, nothing says what the slices are.
                if is_round && body.child("legend").is_none() {
                    body.insert_ordered(fitting(chart::legend("b"), &root), CHART);
                }
            }
        }
        if let Some(title) = title {
            change_title(body, title.as_deref(), &root);
        }
        look.apply(body, &root)?;
        self.file.package.set(&part, doc.to_xml());
        Ok(format!(
            "Changed \"{name}\" on sheet \"{}\".",
            self.sheet_name(sheet)
        ))
    }
}
