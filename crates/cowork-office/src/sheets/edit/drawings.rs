//! Changing, moving, and deleting charts, pictures, and shapes.

use super::Editor;
use super::chart::{self, KINDS, NewChart, NewSeries};
use super::objects::{CHART_SPACE, ChartSource, DRAWING_MAIN, EMU_PER_POINT};
use super::ops::Action;
use crate::sheets::drawings::{is_shown, name_of};
use crate::sheets::layout::{Metrics, drawing_rect};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, Value, Workbook};
use crate::sheets::xml::Element;

/// The order of what is in a series, for all types of chart.
const SERIES: &[&str] = &[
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
const CHART: &[&str] = &[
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
struct Found {
    part: String,
    /// Its position among the entries of that part.
    index: usize,
}

fn is_plot(e: &Element) -> bool {
    e.local().ends_with("Chart")
}

fn is_axis(e: &Element) -> bool {
    e.local().ends_with("Ax")
}

/// The type of a plot, as operations name it.
fn kind_of(plot: &Element) -> Option<&'static str> {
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
fn fitting(mut e: Element, root: &Element) -> Element {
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

fn read_series(plots: &[Element]) -> Result<ChartSource, String> {
    let mut source = ChartSource {
        series: Vec::new(),
        categories: None,
        points: 0,
    };
    for ser in plots.iter().flat_map(|p| p.all("ser")) {
        let values = reference_of(ser, ["val", "yVal"]).ok_or(
            "The values of this chart do not come from cells. Give its data with \"range\" as well.",
        )?;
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
    if source.series.is_empty() {
        return Err("This chart has no series. Give its data with \"range\" as well.".into());
    }
    Ok(source)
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
    let (first, second) = {
        let is_values = |e: &&Element| e.local() == "valAx";
        let of = |wanted: bool| axes.iter().find(|e| is_values(e) == wanted);
        (of(false).or(axes.first()), of(true))
    };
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

/// Writes a title into a chart. The look of the one it had stays.
fn change_title(body: &mut Element, text: Option<&str>, root: &Element) {
    let text = text.map(str::trim).filter(|t| !t.is_empty());
    let prefix = body.prefix().to_owned();
    let has_run = |e: &Element| e.path(&["tx", "rich", "p", "r", "t"]).is_some();
    match text {
        None => body.remove_all("title"),
        Some(text) => {
            if let Some(rich) = body
                .child_mut("title")
                .filter(|t| has_run(t))
                .and_then(|t| t.child_mut("tx")?.child_mut("rich"))
            {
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
            } else {
                body.remove_all("title");
                let title = chart::title(text, 1400, true, false);
                body.insert_ordered(fitting(title, root), CHART);
            }
        }
    }
    body.remove_all("autoTitleDeleted");
    let deleted =
        Element::new(format!("{prefix}autoTitleDeleted")).with("val", u8::from(text.is_none()));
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

fn has_text(book: &Workbook, reference: Option<&String>) -> bool {
    let place = reference.and_then(|r| {
        let (sheet, address) = super::split_range(r).ok()?;
        let area = Area::parse(&address.replace('$', ""))?;
        Some((book.sheet_index(&sheet?)?, area))
    });
    place.is_some_and(|(sheet, area)| {
        let rows = book.sheets[sheet].rows.range(area.top..=area.bottom);
        rows.flat_map(|(_, row)| row.cells_in(area.left, area.right))
            .any(|(_, cell)| matches!(cell.value, Value::Text(_)))
    })
}

impl Editor<'_> {
    fn find_drawing(
        &mut self,
        sheet: usize,
        name: &str,
        nth: Option<usize>,
    ) -> Result<Found, String> {
        let owner = self.file.sheets[sheet].part.clone();
        let mut names = Vec::new();
        let mut matching = Vec::new();
        for link in self.file.package.relationships(&owner)? {
            if link.kind != "drawing" || link.external {
                continue;
            }
            let doc = self.document(&link.target)?;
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

    pub fn delete_drawing(
        &mut self,
        sheet: usize,
        name: &str,
        nth: Option<usize>,
    ) -> Result<String, String> {
        let found = self.find_drawing(sheet, name, nth)?;
        let mut doc = self.document(&found.part)?;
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
        let emu = |points: f64| (points * EMU_PER_POINT).round() as i64;
        let place = |anchor: &mut Element, name: &str, at: (f64, f64)| {
            if let Some(e) = anchor.child_mut(name) {
                for (part, value) in corner(&metrics, at) {
                    if let Some(e) = e.child_mut(part) {
                        e.set_text(&value.to_string());
                    }
                }
            }
        };
        if at.is_some() {
            place(anchor, "from", (x, y));
            if let Some(e) = anchor.child_mut("pos") {
                e.set_attr("x", &emu(x).to_string());
                e.set_attr("y", &emu(y).to_string());
            }
        }
        place(anchor, "to", (x + w, y + h));
        if let Some(e) = anchor.child_mut("ext") {
            e.set_attr("cx", &emu(w).to_string());
            e.set_attr("cy", &emu(h).to_string());
        }
        self.file.package.set(&found.part, doc.to_xml());
        let at = Area::cell(metrics.row_at(y), metrics.col_at(x));
        Ok(format!(
            "\"{name}\" is at {} now, {w:.0} by {h:.0} points.",
            self.name_of(sheet, at)
        ))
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
        let found = self.find_drawing(sheet, name, *nth)?;
        let mut id = None;
        if let Some(anchor) = self.document(&found.part)?.root.elements().nth(found.index) {
            anchor.walk(&mut |e| {
                if e.local() == "chart" && id.is_none() {
                    id = e.rel_id("id");
                }
            });
        }
        let links = self.file.package.relationships(&found.part)?;
        let part = links
            .into_iter()
            .find(|l| Some(&l.id) == id.as_ref() && !l.external)
            .map(|l| l.target)
            .ok_or_else(|| format!("\"{name}\" is not a chart."))?;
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
        if kind.is_none() && title.is_none() && !has_data {
            return Err("Give \"type\", \"title\", or \"range\".".into());
        }
        let is_same_kind = kind.is_none() || kind.as_deref() == old_kind;
        if has_data || !is_same_kind {
            let new_kind = kind.as_deref().or(old_kind).ok_or(
                "This chart has several types in one, or one that cannot be made here. Give a \"type\" as well.",
            )?;
            let given =
                self.chart_series(sheet, new_kind == "scatter", range, series, categories)?;
            let source = match given {
                Some(source) => source,
                None => read_series(&plots)?,
            };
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
                let has_text = has_text(&book, new.categories.as_ref());
                if let Some(plot) = area.elements_mut().find(|e| is_plot(e)) {
                    change_data(plot, &new, points, has_text, &root);
                }
            } else {
                let is_round = new.is_round();
                change_kind(area, &mut new, points, &root);
                // Without a legend, nothing says what the slices are.
                if is_round && body.child("legend").is_none() {
                    body.insert_ordered(fitting(chart::legend("b"), &root), CHART);
                }
            }
        }
        if let Some(title) = title {
            change_title(body, title.as_deref(), &root);
        }
        self.file.package.set(&part, doc.to_xml());
        Ok(format!(
            "Changed \"{name}\" on sheet \"{}\".",
            self.sheet_name(sheet)
        ))
    }
}
