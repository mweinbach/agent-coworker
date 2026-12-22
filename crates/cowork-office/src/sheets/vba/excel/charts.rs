//! Charts on a sheet: the list of them, their place, their type, and the cells that they show.
//!
//! A chart that the macro makes is in the file at once, so new charts and those that were there
//! before are changed in the same way. Their parts are in the modules next to this one.

use serde_json::{Value as Json, json};

use super::super::convert::{to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::chart_parts::{Axis, Part, is_on, part};
use super::range::row_height;
use super::{By, Range, Thing, no_member, object};
use crate::sheets::chart_data::{self, ChartData};
use crate::sheets::edit::chart_plots::{self, series_count};
use crate::sheets::edit::full_name;
use crate::sheets::model::{Area, Drawing, DrawingKind, MAX_COLS, MAX_ROWS, Sheet};
use crate::sheets::xml::Element;

pub(super) const LOOKS: &str = "Some looks of charts were left out.";
const MAX_CHARTS: usize = 500;

/// How a type of chart is made here: its name and stacking in the operations, and for lines and
/// points whether they have marks, lines, and curves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kind {
    pub name: &'static str,
    pub stacking: &'static str,
    pub marks: bool,
    pub lines: bool,
    pub smooth: bool,
}

impl Kind {
    fn is_round(self) -> bool {
        matches!(self.name, "pie" | "doughnut")
    }

    pub fn is_stackable(self) -> bool {
        !matches!(self.name, "pie" | "doughnut" | "scatter")
    }

    /// The marks, lines, and curves as the "format_chart" operation takes them.
    pub fn points(self) -> Option<Json> {
        match self.name {
            "line" => Some(json!({"markers": self.marks})),
            "scatter" => {
                Some(json!({"markers": self.marks, "lines": self.lines, "smooth": self.smooth}))
            }
            _ => None,
        }
    }
}

/// The types of charts by their number in Excel. The first one with a name and a stacking is the
/// number that a chart of that type tells.
const TYPES: &[(i32, &str, &str)] = &[
    (51, "column", "none"),
    (52, "column", "stacked"),
    (53, "column", "percent"),
    (57, "bar", "none"),
    (58, "bar", "stacked"),
    (59, "bar", "percent"),
    (4, "line", "none"),
    (63, "line", "stacked"),
    (64, "line", "percent"),
    (65, "line", "none"),
    (66, "line", "stacked"),
    (67, "line", "percent"),
    (5, "pie", "none"),
    (-4120, "doughnut", "none"),
    (1, "area", "none"),
    (76, "area", "stacked"),
    (77, "area", "percent"),
    (-4169, "scatter", "none"),
    (72, "scatter", "none"),
    (73, "scatter", "none"),
    (74, "scatter", "none"),
    (75, "scatter", "none"),
    // These are drawn flat, without a depth or another outline.
    (54, "column", "none"),
    (55, "column", "stacked"),
    (56, "column", "percent"),
    (-4100, "column", "none"),
    (60, "bar", "none"),
    (61, "bar", "stacked"),
    (62, "bar", "percent"),
    (-4101, "line", "none"),
    (69, "pie", "none"),
    (-4102, "pie", "none"),
    (70, "pie", "none"),
    (80, "doughnut", "none"),
    (-4098, "area", "none"),
    (78, "area", "stacked"),
    (79, "area", "percent"),
    (92, "column", "none"),
    (93, "column", "stacked"),
    (94, "column", "percent"),
    (95, "bar", "none"),
    (96, "bar", "stacked"),
    (97, "bar", "percent"),
    (98, "column", "none"),
    (99, "column", "none"),
    (100, "column", "stacked"),
    (101, "column", "percent"),
    (102, "bar", "none"),
    (103, "bar", "stacked"),
    (104, "bar", "percent"),
    (105, "column", "none"),
    (106, "column", "none"),
    (107, "column", "stacked"),
    (108, "column", "percent"),
    (112, "column", "none"),
];
/// How many of them are drawn as they are in Excel.
const EXACT: usize = 22;

/// The cell at a distance from the corner of the sheet, and how far into it that is.
pub(super) fn cell_at(sheet: &Sheet, left: f64, top: f64) -> (u32, u32, f64, f64) {
    let (mut col, mut x) = (0, left);
    while col + 1 < MAX_COLS && x >= f64::from(sheet.column_points(col)) {
        x -= f64::from(sheet.column_points(col));
        col += 1;
    }
    let (mut row, mut y) = (0, top);
    while row + 1 < MAX_ROWS && y >= row_height(sheet, row) {
        y -= row_height(sheet, row);
        row += 1;
    }
    (row, col, x, y)
}

pub(super) fn left_of(sheet: &Sheet, col: u32) -> f64 {
    (0..col).map(|c| f64::from(sheet.column_points(c))).sum()
}

pub(super) fn top_of(sheet: &Sheet, row: u32) -> f64 {
    (0..row).map(|r| row_height(sheet, r)).sum()
}

/// Left, top, width, and height of a drawing in points.
pub(super) fn place_of(sheet: &Sheet, drawing: &Drawing) -> [f64; 4] {
    let from = drawing.anchor.from;
    let left = left_of(sheet, from.col) + f64::from(from.dx);
    let top = top_of(sheet, from.row) + f64::from(from.dy);
    let (width, height) = match (drawing.anchor.to, drawing.anchor.size) {
        (Some(to), _) => (
            left_of(sheet, to.col) + f64::from(to.dx) - left,
            top_of(sheet, to.row) + f64::from(to.dy) - top,
        ),
        (None, Some((width, height))) => (width.into(), height.into()),
        _ => (0.0, 0.0),
    };
    [left, top, width, height]
}

/// The plots and axes of a chart.
pub(super) fn plots(root: &Element) -> Res<&Element> {
    let area = root.path(&["chart", "plotArea"]);
    area.ok_or_else(|| Fault::with(438, "This kind of chart cannot be used here."))
}

fn has_marks(ser: &Element) -> bool {
    let symbol = ser.child("marker").and_then(|m| m.child_val("symbol"));
    symbol.is_none_or(|s| s != "none")
}

fn is_joined(ser: &Element) -> bool {
    let line = ser.path(&["spPr", "ln"]);
    line.is_none_or(|l| l.child("noFill").is_none())
}

/// The number of a plot of points, by whether they are joined, smoothed, and marked.
fn scatter_number(plot: &Element, series: &[&Element]) -> i32 {
    let style = plot.child_val("scatterStyle").unwrap_or_default();
    let (lines, smooth, marks) = match series {
        [] => (
            style != "marker",
            style.starts_with("smooth"),
            !style.ends_with("line") && !style.ends_with("smooth"),
        ),
        series => (
            series.iter().any(|s| is_joined(s)),
            series.iter().any(|s| is_on(s, "smooth")),
            series.iter().any(|s| has_marks(s)),
        ),
    };
    match (lines, smooth, marks) {
        (false, ..) => -4169,
        (true, true, true) => 72,
        (true, true, false) => 73,
        (true, false, true) => 74,
        (true, false, false) => 75,
    }
}

/// The number of the type of a plot, seen at one of its series or at all of them.
pub(super) fn type_number(plot: &Element, ser: Option<&Element>) -> i32 {
    let stacking = match plot.child_val("grouping").as_deref() {
        Some("stacked") => "stacked",
        Some("percentStacked") => "percent",
        _ => "none",
    };
    let series: Vec<&Element> = match ser {
        Some(ser) => vec![ser],
        None => plot.all("ser").collect(),
    };
    let name = match plot.local() {
        "barChart" | "bar3DChart" if plot.child_val("barDir").as_deref() == Some("bar") => "bar",
        "lineChart" | "line3DChart" => "line",
        "areaChart" | "area3DChart" => "area",
        "pieChart" | "pie3DChart" | "ofPieChart" => "pie",
        "doughnutChart" => "doughnut",
        "scatterChart" => return scatter_number(plot, &series),
        "radarChart" => return -4151,
        "bubbleChart" => return 15,
        "surfaceChart" | "surface3DChart" => return 83,
        "stockChart" => return 88,
        _ => "column",
    };
    let marks = match series.as_slice() {
        [] => is_on(plot, "marker"),
        series => series.iter().any(|s| has_marks(s)),
    };
    // Lines with marks come second in the list.
    let mut fits = TYPES
        .iter()
        .filter(|t| (t.1, t.2) == (name, stacking))
        .skip(usize::from(name == "line" && marks));
    fits.next().map_or(51, |t| t.0)
}

impl Machine<'_> {
    /// How a type of chart is made here, by its number.
    pub(super) fn kind_of(&mut self, number: i32) -> Res<Kind> {
        let at = TYPES.iter().position(|t| t.0 == number);
        let at = at.ok_or_else(|| {
            Fault::excel(
                "This type of chart cannot be made here. Use columns, bars, lines, areas, a pie, a doughnut, or points (xlXYScatter).",
            )
        })?;
        if at >= EXACT {
            self.excel
                .note("Charts with a depth or special outlines were made flat.");
        }
        let (_, name, stacking) = TYPES[at];
        Ok(Kind {
            name,
            stacking,
            marks: matches!(number, 65..=67 | -4169 | 72 | 74),
            lines: matches!(number, 72..=75),
            smooth: matches!(number, 72 | 73),
        })
    }

    /// The charts of a sheet, or everything that is drawn on it, with their names.
    pub(super) fn charts_on(&mut self, sheet: u32) -> Res<Vec<(String, Thing)>> {
        let all = self.shapes_on(sheet)?.into_iter();
        let charts = all.filter(|(_, thing, _)| matches!(thing, Thing::Drawing(_)));
        Ok(charts.map(|(name, thing, _)| (name, thing)).collect())
    }

    /// ChartObjects, and the members of Shapes that make charts.
    pub(super) fn drawings_get(
        &mut self,
        sheet: u32,
        only_charts: bool,
        name: &str,
        args: &Args,
    ) -> Res {
        match name {
            "count" => Ok(self.charts_on(sheet)?.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let all = self.charts_on(sheet)?;
                let found = match &index {
                    Value::Text(text) => all.iter().find(|d| d.0.eq_ignore_ascii_case(text)),
                    index => usize::try_from(to_long(index)? - 1)
                        .ok()
                        .and_then(|i| all.get(i)),
                };
                let Some(found) = found else {
                    let shown = to_text(&index)?;
                    return Err(Fault::with(
                        9,
                        format!("There is no chart \"{}\" on the sheet.", &*shown),
                    ));
                };
                object(found.1.clone())
            }
            "add" if only_charts => {
                let place = args.bind(["left", "top", "width", "height"])?;
                let at = self.add_chart(sheet, 51, &place)?;
                object(Thing::Drawing(at))
            }
            "addchart2" => {
                let [_, kind, left, top, width, height, _] = args.bind([
                    "style",
                    "xlcharttype",
                    "left",
                    "top",
                    "width",
                    "height",
                    "newlayout",
                ])?;
                let kind = self.chosen_kind(&kind)?;
                let at = self.add_chart(sheet, kind, &[left, top, width, height])?;
                object(Thing::Drawing(at))
            }
            "addchart" => {
                let [kind, left, top, width, height] =
                    args.bind(["xlcharttype", "left", "top", "width", "height"])?;
                let kind = self.chosen_kind(&kind)?;
                let at = self.add_chart(sheet, kind, &[left, top, width, height])?;
                object(Thing::Drawing(at))
            }
            "delete" if only_charts => {
                for (_, chart) in self.charts_on(sheet)?.into_iter().rev() {
                    self.excel_get(&chart, "delete", &Args::default())?;
                }
                Ok(Value::Empty)
            }
            "parent" => object(Thing::Sheet(sheet)),
            _ => no_member(),
        }
    }

    /// Without a type, or with -1, Excel takes the usual one.
    fn chosen_kind(&mut self, kind: &Value) -> Res<i32> {
        Ok(match self.long(kind, 51)? {
            -1 => 51,
            kind => kind,
        })
    }

    /// Makes a chart of the chosen cells and gives its place among the known shapes.
    pub(super) fn add_chart(&mut self, sheet: u32, number: i32, place: &[Value; 4]) -> Res<usize> {
        let kind = self.kind_of(number)?;
        self.excel.book.guard_part(sheet, "objects")?;
        let all = self.shapes_on(sheet)?;
        if all.len() >= MAX_CHARTS {
            return Err(Fault::excel("The sheet has too many charts."));
        }
        let names = (all.len() + 1..).map(|n| format!("Chart {n}"));
        let is_free = |n: &String| !all.iter().any(|s| s.0.eq_ignore_ascii_case(n));
        let name = names.into_iter().find(is_free).unwrap_or_default();
        // Without a place, the chart goes next to the cells that are filled.
        let model = self.excel.book.sheet(sheet)?;
        let used = model.stored_area();
        let usual = [
            used.map_or(50.0, |u| left_of(model, (u.right + 2).min(MAX_COLS - 1))),
            used.map_or(50.0, |u| top_of(model, u.top)),
            360.0,
            216.0,
        ];
        let mut points = [0.0; 4];
        for ((point, value), usual) in points.iter_mut().zip(place).zip(usual) {
            *point = if value.is_missing() {
                usual
            } else {
                self.points(value)?
            };
        }
        let [left, top, width, height] = points;
        let source = match self.excel.selection() {
            selection if selection.sheet == sheet => self.chosen_data(&selection, kind)?,
            _ => None,
        };
        self.place_new_chart(sheet, name, kind, [left, top, width, height], source)
    }

    fn place_new_chart(
        &mut self,
        sheet: u32,
        name: String,
        kind: Kind,
        [left, top, width, height]: [f64; 4],
        source: Option<String>,
    ) -> Res<usize> {
        let model = self.excel.book.sheet(sheet)?;
        let (row, col, dx, dy) = cell_at(model, left, top);
        let mut op = json!({
            "op": "add_chart", "sheet": model.name, "name": name, "type": kind.name,
            "at": full_name(&model.name, Area::cell(row, col)), "dx": dx, "dy": dy,
            "width": width.clamp(50.0, 3000.0), "height": height.clamp(50.0, 3000.0),
            "stacked": kind.stacking != "none",
        });
        match source {
            Some(range) => op["range"] = range.into(),
            None => op["series"] = json!([]),
        }
        self.excel.book.apply(op)?;
        let at = self.know_shape(sheet, &name, 1)?;
        let chart = Thing::Chart(at);
        self.shape_type(&chart, kind)?;
        self.excel.bare_charts.push((sheet, name));
        self.excel.active_chart = Some(chart);
        Ok(at)
    }

    /// Chosen cells are what a new chart shows.
    fn chosen_data(&mut self, selection: &Range, kind: Kind) -> Res<Option<String>> {
        let sheet = selection.sheet;
        let chosen = selection.first()?;
        let model = self.excel.book.sheet(sheet)?;
        let area = if chosen.cells() == 1 {
            super::range::region(model, chosen)
        } else {
            chosen
        };
        let used = model.stored_area().and_then(|u| u.intersect(area));
        if area.cells() == 1 || used.is_none() {
            return Ok(None);
        }
        let is_usable = self.data_of(sheet, &[area], kind.name, None).is_ok();
        Ok(match is_usable {
            true => Some(self.excel.book.name(sheet, area)?),
            false => None,
        })
    }

    /// The names, labels, and values in blocks of cells.
    pub(super) fn data_of(
        &mut self,
        sheet: u32,
        areas: &[Area],
        kind: &str,
        in_columns: Option<bool>,
    ) -> Res<ChartData> {
        self.excel.book.calculate();
        let index = self.excel.book.index(sheet)?;
        let used = self.excel.book.sheet(sheet)?.stored_area();
        let areas: Vec<Area> = areas.iter().filter_map(|a| a.intersect(used?)).collect();
        let model = &self.excel.book.model;
        chart_data::read_block_by(model, index, &areas, kind == "scatter", in_columns)
            .map_err(Fault::excel)
    }

    /// Everything that the file says about a chart.
    pub(super) fn chart_xml(&mut self, chart: &Thing) -> Res<Element> {
        let known = self.known_shape(shape_of(chart)?)?;
        // Long lists of values inside are read each time.
        self.charge_steps(200)?;
        self.excel.book.chart(known.sheet, &known.name, known.nth)
    }

    fn chart_op(&mut self, chart: &Thing, op: &str, mut keys: Json) -> Res<()> {
        let known = self.known_shape(shape_of(chart)?)?;
        let sheet = self.excel.book.sheet(known.sheet)?.name.as_str();
        keys["op"] = op.into();
        keys["sheet"] = sheet.into();
        keys["name"] = known.name.into();
        if known.nth > 1 {
            keys["nth"] = known.nth.into();
        }
        self.excel.book.apply_behind(keys)
    }

    /// Changes the type, the data, or the title of a chart.
    pub(super) fn change_chart(&mut self, chart: &Thing, keys: Json) -> Res<()> {
        self.chart_op(chart, "change_chart", keys)
    }

    /// Changes a part of a chart.
    pub(super) fn format_chart(&mut self, chart: &Thing, keys: Json) -> Res<()> {
        self.chart_op(chart, "format_chart", keys)
    }

    /// The marks, lines, and stacking of a type, which come after the type itself.
    fn shape_type(&mut self, chart: &Thing, kind: Kind) -> Res<()> {
        let mut keys = kind.points().unwrap_or_else(|| json!({}));
        if kind.stacking == "percent" {
            keys["stacking"] = kind.stacking.into();
        }
        if keys.as_object().is_some_and(|k| k.is_empty()) {
            return Ok(());
        }
        keys["part"] = "group".into();
        self.format_chart(chart, keys)
    }

    pub(super) fn set_chart_type(&mut self, chart: &Thing, number: i32) -> Res<()> {
        let kind = self.kind_of(number)?;
        let root = self.chart_xml(chart)?;
        let area = plots(&root)?;
        let mut all = area.elements().filter(|e| e.local().ends_with("Chart"));
        let first = all.next().map(|p| type_number(p, None));
        let is_one = all.next().is_none();
        if is_one && first == Some(number) {
            return Ok(());
        }
        let old = match first {
            Some(first) if is_one && TYPES.iter().any(|t| t.0 == first) => {
                Some(self.kind_of(first)?.name)
            }
            _ => None,
        };
        if old != Some(kind.name) {
            self.change_chart(chart, json!({"type": kind.name}))?;
        }
        let mut keys = kind.points().unwrap_or_else(|| json!({}));
        if kind.is_stackable() {
            keys["stacking"] = kind.stacking.into();
        }
        if keys.as_object().is_some_and(|k| !k.is_empty()) {
            keys["part"] = "group".into();
            self.format_chart(chart, keys)?;
        }
        Ok(())
    }

    /// Shows other cells. "in_columns" says how the series run when the macro does.
    pub(super) fn set_chart_data(
        &mut self,
        chart: &Thing,
        source: &Range,
        in_columns: Option<bool>,
    ) -> Res<()> {
        let root = self.chart_xml(chart)?;
        let area = plots(&root)?;
        let number = chart_plots::plot_with(area, 1).map_or(51, |p| type_number(p, None));
        let was_empty = series_count(area) == 0;
        let kind = self.kind_of(number)?;
        let areas = source.all()?;
        if areas.is_empty() {
            return Err(Fault::new(5));
        }
        let data = self.data_of(source.sheet, &areas, kind.name, in_columns)?;
        // A round chart shows one series.
        let most = if kind.is_round() { 1 } else { 255 };
        let mut series = Vec::new();
        for (name, values) in data.series.iter().take(most) {
            let mut item = json!({"values": self.excel.book.name(source.sheet, *values)?});
            if let Some(name) = name {
                item["name"] = self.excel.book.name(source.sheet, *name)?.into();
            }
            series.push(item);
        }
        let mut keys = json!({"series": series});
        if let Some(categories) = data.categories {
            keys["categories"] = self.excel.book.name(source.sheet, categories)?.into();
        }
        // A chart with several types has no type to add the series to.
        let is_mixed = area
            .elements()
            .filter(|e| e.local().ends_with("Chart"))
            .count()
            > 1;
        if is_mixed {
            keys["type"] = kind.name.into();
        }
        self.change_chart(chart, keys)?;
        if was_empty || is_mixed {
            self.shape_type(chart, kind)?;
        }
        self.show_legend(chart)
    }

    /// Gives a chart that got its data after it was made a legend, once it has several series.
    pub(super) fn show_legend(&mut self, chart: &Thing) -> Res<()> {
        let known = self.known_shape(shape_of(chart)?)?;
        let own = (known.sheet, known.name);
        if !self.excel.bare_charts.contains(&own) {
            return Ok(());
        }
        let root = self.chart_xml(chart)?;
        let area = plots(&root)?;
        let is_round = area.child("pieChart").is_some() || area.child("doughnutChart").is_some();
        // Excel gives every chart a legend, which only helps with several series.
        let least = if is_round { 1 } else { 2 };
        if series_count(area) < least {
            return Ok(());
        }
        self.settle_legend(chart)?;
        match root.path(&["chart", "legend"]) {
            Some(_) => Ok(()),
            None => self.change_chart(chart, json!({"legend": "bottom"})),
        }
    }

    /// Leaves the legend to the macro from now on.
    pub(super) fn settle_legend(&mut self, chart: &Thing) -> Res<()> {
        let known = self.known_shape(shape_of(chart)?)?;
        let own = (known.sheet, known.name);
        self.excel.bare_charts.retain(|c| *c != own);
        Ok(())
    }

    /// ChartObject, or the shape around a chart.
    pub(super) fn drawing_get(&mut self, at: usize, name: &str, args: &Args) -> Res {
        let chart = Thing::Chart(at);
        match name {
            "haschart" => {
                self.known_shape(at)?;
                Ok(Value::Bool(true))
            }
            "chart" => {
                self.known_shape(at)?;
                object(chart)
            }
            "type" => Ok(Value::Long(3)),
            "index" => {
                let sheet = self.known_shape(at)?.sheet;
                let all = self.charts_on(sheet)?;
                let own = Thing::Drawing(at);
                let place = all.iter().position(|c| super::is_same(&c.1, &own));
                Ok(place.map_or(0, |i| i + 1).into())
            }
            "drawingobject" | "oleformat" | "object" | "shaperange" => {
                self.known_shape(at)?;
                object(Thing::Drawing(at))
            }
            "select" | "activate" => {
                self.excel.active_chart = Some(chart);
                let sheet = self.known_shape(at)?.sheet;
                self.choose_shape(Thing::Drawing(at), sheet, args)
            }
            "delete" => {
                if self
                    .excel
                    .active_chart
                    .as_ref()
                    .is_some_and(|c| super::is_same(c, &chart))
                {
                    self.excel.active_chart = None;
                }
                self.shape_get(at, name, args)
            }
            "copypicture" => self.refuse("copy pictures (CopyPicture)"),
            "format" | "interior" | "border" | "fill" | "line" | "font" => {
                self.chart_part_get(&part(chart, Part::Area), name, args)
            }
            "roundedcorners" | "shadow" => Ok(Value::Bool(false)),
            "textframe" | "textframe2" | "characters" | "textrange" | "flip" => no_member(),
            _ => self.shape_get(at, name, args),
        }
    }

    pub(super) fn drawing_put(&mut self, at: usize, name: &str, value: Value) -> Res<()> {
        match name {
            "roundedcorners" | "shadow" | "locked" | "printobject" | "enabled" => {
                self.excel.note(LOOKS);
                Ok(())
            }
            "name" => {
                let known = self.known_shape(at)?;
                self.shape_put(at, name, value)?;
                let new = self.known_shape(at)?.name;
                for bare in &mut self.excel.bare_charts {
                    if (bare.0, &bare.1) == (known.sheet, &known.name) {
                        bare.1 = new.clone();
                    }
                }
                Ok(())
            }
            _ => self.shape_put(at, name, value),
        }
    }

    pub(super) fn chart_get(&mut self, chart: &Thing, name: &str, args: &Args) -> Res {
        let own = |own: Part| object(Thing::ChartPart(Box::new(part(chart.clone(), own))));
        let at = shape_of(chart)?;
        match name {
            "charttype" => {
                let root = self.chart_xml(chart)?;
                let plot = chart_plots::plot_with(plots(&root)?, 1);
                Ok(Value::Long(plot.map_or(51, |p| type_number(p, None))))
            }
            "hastitle" => {
                let root = self.chart_xml(chart)?;
                Ok(root.path(&["chart", "title"]).is_some().into())
            }
            "haslegend" => {
                let root = self.chart_xml(chart)?;
                Ok(root.path(&["chart", "legend"]).is_some().into())
            }
            "charttitle" => own(Part::Title),
            "legend" => own(Part::Legend),
            "chartarea" => own(Part::Area),
            "plotarea" => own(Part::Plot),
            "format" | "border" | "interior" | "fill" | "line" => {
                self.chart_part_get(&part(chart.clone(), Part::Area), name, args)
            }
            "axes" => {
                if args.is_empty() {
                    return own(Part::Axes);
                }
                let [kind, group] = args.bind(["type", "axisgroup"])?;
                let axis = self.axis_argument(&kind, &group)?;
                let root = self.chart_xml(chart)?;
                if chart_plots::axis_of(plots(&root)?, axis.values, axis.second).is_none() {
                    return Err(Fault::excel("The chart does not have this axis."));
                }
                own(Part::Axis(axis))
            }
            "hasaxis" => {
                let [kind, group] = args.bind(["index1", "index2"])?;
                let axis = self.axis_argument(&kind, &group)?;
                let root = self.chart_xml(chart)?;
                let axis = chart_plots::axis_of(plots(&root)?, axis.values, axis.second);
                let is_shown =
                    |a: &Element| !a.child("delete").is_some_and(|d| d.flag("val", true));
                Ok(axis.is_some_and(is_shown).into())
            }
            "seriescollection" | "fullseriescollection" => {
                let list = part(chart.clone(), Part::SeriesList);
                match args.is_empty() {
                    true => object(Thing::ChartPart(Box::new(list))),
                    false => self.chart_part_get(&list, "item", args),
                }
            }
            "chartgroups" | "columngroups" | "bargroups" | "linegroups" | "areagroups"
            | "piegroups" | "doughnutgroups" => {
                let list = part(chart.clone(), Part::Groups);
                match args.is_empty() {
                    true => object(Thing::ChartPart(Box::new(list))),
                    false => self.chart_part_get(&list, "item", args),
                }
            }
            "parent" => object(Thing::Drawing(at)),
            "name" | "codename" => Ok(self.known_shape(at)?.name.into()),
            "chartstyle" => {
                let root = self.chart_xml(chart)?;
                let style = root.child("style").and_then(|s| s.number("val"));
                Ok(Value::Long(style.unwrap_or(2.0) as i32))
            }
            "plotby" => {
                let root = self.chart_xml(chart)?;
                let series = chart_plots::series_of(plots(&root)?, 1);
                let values =
                    series.and_then(|s| super::chart_series::reference(s, &["val", "yVal"]));
                let address = values.as_deref().and_then(|v| v.rsplit('!').next());
                let area = address.and_then(|a| Area::parse(&a.replace('$', "")));
                Ok(Value::Long(if area.is_some_and(|a| a.cols() > 1) {
                    1
                } else {
                    2
                }))
            }
            "displayblanksas" => {
                let root = self.chart_xml(chart)?;
                let blanks = root
                    .child("chart")
                    .and_then(|c| c.child_val("dispBlanksAs"));
                Ok(Value::Long(match blanks.as_deref() {
                    Some("zero") => 2,
                    Some("span") => 3,
                    _ => 1,
                }))
            }
            "plotvisibleonly" => {
                let root = self.chart_xml(chart)?;
                let shown = root.path(&["chart", "plotVisOnly"]);
                Ok(shown.is_some_and(|s| s.flag("val", true)).into())
            }
            "hasdatatable"
            | "protectcontents"
            | "protectdata"
            | "protectselection"
            | "haspivotfields"
            | "showallfieldbuttons" => Ok(Value::Bool(false)),
            "visible" => Ok(Value::Long(-1)),
            "setsourcedata" => {
                let [source, by] = args.bind(["source", "plotby"])?;
                let source = self.range_argument(&source)?;
                let in_columns = match by.is_missing() {
                    true => None,
                    false => Some(self.long(&by, 2)? == 2),
                };
                self.set_chart_data(chart, &source, in_columns)?;
                Ok(Value::Empty)
            }
            "chartwizard" => self.chart_wizard(chart, args),
            "setelement" => {
                let [element] = args.bind(["element"])?;
                let element = self.long(&element, 0)?;
                self.set_element(chart, element)?;
                Ok(Value::Empty)
            }
            "applydatalabels" => {
                let root = self.chart_xml(chart)?;
                for nth in 1..=series_count(plots(&root)?) {
                    let series = part(chart.clone(), Part::Series(nth));
                    self.chart_part_get(&series, name, args)?;
                }
                Ok(Value::Empty)
            }
            "refresh" | "deselect" | "cleartomatchstyle" => Ok(Value::Empty),
            "applylayout" | "applycharttemplate" | "setdefaultchart" => {
                args.all();
                self.excel
                    .note("Layouts of charts were left out. The parts that a macro names are set.");
                Ok(Value::Empty)
            }
            "activate" | "select" => {
                self.excel.active_chart = Some(chart.clone());
                let sheet = self.known_shape(at)?.sheet;
                let area = Thing::ChartPart(Box::new(part(chart.clone(), Part::Area)));
                self.choose_shape(area, sheet, &Args::default())
            }
            "delete" => self.drawing_get(at, "delete", args),
            "export"
            | "exportasfixedformat"
            | "saveas"
            | "savecharttemplate"
            | "printout"
            | "printpreview" => self.refuse(&format!("write other files or print (Chart.{name})")),
            "copypicture" => self.refuse("copy pictures (CopyPicture)"),
            "copy" | "move" | "paste" => Err(Fault::with(
                438,
                "A chart has no sheet of its own here. Copy its ChartObject and paste it with Worksheet.Paste.",
            )),
            "location" => self.move_chart(chart, args),
            "walls" | "floor" | "datatable" | "chartcolor" | "backwall" | "sidewall" => {
                self.excel.note(LOOKS);
                object(Thing::Decoration)
            }
            _ => no_member(),
        }
    }

    pub(super) fn chart_put(
        &mut self,
        chart: &Thing,
        name: &str,
        args: &Args,
        value: Value,
    ) -> Res<()> {
        match name {
            "charttype" => {
                let number = self.long(&value, 51)?;
                self.set_chart_type(chart, number)
            }
            "hastitle" => {
                let is_on = self.truth(&value, false)?;
                let root = self.chart_xml(chart)?;
                match (is_on, root.path(&["chart", "title"]).is_some()) {
                    (true, false) => self.change_chart(chart, json!({"title": "Chart Title"})),
                    (false, _) => self.change_chart(chart, json!({"title": null})),
                    _ => Ok(()),
                }
            }
            "haslegend" => {
                let is_on = self.truth(&value, false)?;
                self.settle_legend(chart)?;
                let root = self.chart_xml(chart)?;
                match (is_on, root.path(&["chart", "legend"]).is_some()) {
                    (true, false) => self.change_chart(chart, json!({"legend": "right"})),
                    (false, true) => self.change_chart(chart, json!({"legend": "none"})),
                    _ => Ok(()),
                }
            }
            "hasaxis" => {
                let [kind, group] = args.bind(["index1", "index2"])?;
                let axis = self.axis_argument(&kind, &group)?;
                let is_on = self.truth(&value, false)?;
                let root = self.chart_xml(chart)?;
                let has = chart_plots::axis_of(plots(&root)?, axis.values, axis.second).is_some();
                if !has && !is_on {
                    return Ok(());
                }
                if !has {
                    return Err(Fault::excel(
                        "Put a series on the second axis first, with Series.AxisGroup = xlSecondary.",
                    ));
                }
                let mut keys = Part::Axis(axis).keys();
                keys["hidden"] = (!is_on).into();
                self.format_chart(chart, keys)
            }
            "chartstyle" => {
                let style = self.long(&value, 2)?;
                self.excel.note(
                    "Styles of charts are kept in the file, but the chart keeps its colors here.",
                );
                match style {
                    1..=48 => self.format_chart(chart, json!({"part": "chart", "style": style})),
                    _ => Ok(()),
                }
            }
            "plotby" => {
                let in_columns = self.long(&value, 2)? == 2;
                let source = self.chart_source(chart)?;
                self.set_chart_data(chart, &source, Some(in_columns))
            }
            "displayblanksas" => {
                let blanks = match self.long(&value, 1)? {
                    2 => "zero",
                    3 => "span",
                    _ => "gap",
                };
                self.format_chart(chart, json!({"part": "chart", "blanks": blanks}))
            }
            "plotvisibleonly" => {
                let is_on = self.truth(&value, true)?;
                self.format_chart(chart, json!({"part": "chart", "hidden_cells": !is_on}))
            }
            "name" => self.drawing_put(shape_of(chart)?, name, value),
            "visible" => self.drawing_put(shape_of(chart)?, name, value),
            "hasdatatable"
            | "chartcolor"
            | "barshape"
            | "rotation"
            | "elevation"
            | "perspective"
            | "rightangleaxes"
            | "autoscaling"
            | "heightpercent"
            | "depthpercent"
            | "gapdepth"
            | "showallfieldbuttons"
            | "showaxisfieldbuttons"
            | "showlegendfieldbuttons"
            | "showvaluefieldbuttons"
            | "showreportfilterfieldbuttons"
            | "showexpandcollapseentirefieldbuttons"
            | "showdatalabelsovermaximum" => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }

    /// The block of cells that a chart shows now.
    fn chart_source(&mut self, chart: &Thing) -> Res<Range> {
        self.excel.book.refresh()?;
        let at = shape_of(chart)?;
        let DrawingKind::Chart(shown) = self.drawing_of(at)?.kind else {
            return Err(Fault::new(438));
        };
        let blocks = chart_data::blocks_of(&self.excel.book.model, &shown);
        let (sheet, areas) = blocks.ok_or_else(|| {
            Fault::excel("The data of this chart is not in one block. Use Chart.SetSourceData.")
        })?;
        let sheet = self.excel.book.id(sheet);
        Ok(self.excel.new_range(sheet, areas, By::Cells))
    }

    pub(super) fn axis_argument(&mut self, kind: &Value, group: &Value) -> Res<Axis> {
        let kind = self.long(kind, 1)?;
        let group = self.long(group, 1)?;
        if !(1..=2).contains(&kind) {
            return Err(Fault::excel("The chart does not have this axis."));
        }
        Ok(Axis {
            values: kind == 2,
            second: group == 2,
        })
    }

    /// A chart goes to another sheet as a copy, and the first one is deleted.
    fn move_chart(&mut self, chart: &Thing, args: &Args) -> Res {
        let [place, name] = args.bind(["where", "name"])?;
        let at = shape_of(chart)?;
        let source = self.known_shape(at)?.sheet;
        let target = if self.long(&place, 2)? == 1 {
            let position = self.excel.book.index(source)?;
            let name = match name.is_missing() {
                true => None,
                false => Some(self.text(&name)?),
            };
            self.add_sheet_for_chart(name, position)?
        } else {
            let name = self.text(&name)?;
            let index = self.excel.book.model.sheet_index(&name);
            let index =
                index.ok_or_else(|| Fault::with(9, format!("There is no sheet \"{name}\".")))?;
            self.excel.book.id(index)
        };
        if source == target {
            return object(chart.clone());
        }
        self.settle_legend(chart)?;
        let [left, top, ..] = self.shape_place(at)?;
        let (row, col, ..) = cell_at(self.excel.book.sheet(target)?, left, top);
        let copy = self.copy_shape(at, Some((target, Area::cell(row, col))))?;
        self.shape_get(at, "delete", &Args::default())?;
        let Value::Object(copy) = &copy else {
            return Err(Fault::new(51));
        };
        let Some(Thing::Drawing(copy)) = copy.as_excel() else {
            return Err(Fault::new(51));
        };
        let chart = Thing::Chart(*copy);
        self.show_sheet(target);
        self.excel.active_chart = Some(chart.clone());
        // A sheet that was only made for the chart goes with it.
        let own = self.excel.chart_sheets.iter().position(|id| *id == source);
        if let Some(own) = own {
            let model = self.excel.book.sheet(source)?;
            if model.stored_area().is_none() && model.drawings.is_empty() {
                self.excel.book.delete_sheet(source)?;
                self.excel.chart_sheets.remove(own);
            }
        }
        object(chart)
    }

    /// A sheet with cells for a chart that would have a sheet of its own in Excel.
    fn add_sheet_for_chart(&mut self, name: Option<String>, position: usize) -> Res<u32> {
        let name = name.unwrap_or_else(|| self.free_name("Chart"));
        let sheet = self.excel.book.add_sheet(&name, position)?;
        self.excel.chart_sheets.push(sheet);
        self.show_sheet(sheet);
        self.excel.note(
            "A chart cannot fill a whole sheet here, so it was put on a new sheet with cells.",
        );
        Ok(sheet)
    }

    /// Charts.Add, with a chart of the cells that were chosen before.
    pub(super) fn add_chart_sheet(&mut self, position: usize) -> Res {
        let kind = self.kind_of(51)?;
        let selection = self.excel.selection();
        let source = self.chosen_data(&selection, kind)?;
        let sheet = self.add_sheet_for_chart(None, position)?;
        let place = [20.0, 20.0, 640.0, 400.0];
        let at = self.place_new_chart(sheet, "Chart 1".into(), kind, place, source)?;
        object(Thing::Chart(at))
    }

    /// The way in which macros from before Excel 97 set up a chart.
    fn chart_wizard(&mut self, chart: &Thing, args: &Args) -> Res {
        let [
            source,
            gallery,
            _,
            by,
            _,
            _,
            legend,
            title,
            x_title,
            y_title,
            _,
        ] = args.bind([
            "source",
            "gallery",
            "format",
            "plotby",
            "categorylabels",
            "serieslabels",
            "haslegend",
            "title",
            "categorytitle",
            "valuetitle",
            "extratitle",
        ])?;
        if !gallery.is_missing() {
            let number = self.long(&gallery, 51)?;
            // Columns and bars have other numbers here than as a type.
            let number = match number {
                3 => 51,
                2 => 57,
                number => number,
            };
            self.set_chart_type(chart, number)?;
        }
        if !source.is_missing() {
            let source = self.range_argument(&source)?;
            let in_columns = match by.is_missing() {
                true => None,
                false => Some(self.long(&by, 2)? == 2),
            };
            self.set_chart_data(chart, &source, in_columns)?;
        }
        if !legend.is_missing() {
            self.chart_put(chart, "haslegend", &Args::default(), legend)?;
        }
        let mut keys = json!({});
        for (key, text) in [("title", title), ("x_title", x_title), ("y_title", y_title)] {
            if !text.is_missing() {
                keys[key] = self.text(&text)?.into();
            }
        }
        if keys.as_object().is_some_and(|k| !k.is_empty()) {
            self.change_chart(chart, keys)?;
        }
        Ok(Value::Empty)
    }

    /// The buttons of the ribbon for the parts of a chart, by their number.
    fn set_element(&mut self, chart: &Thing, element: i32) -> Res<()> {
        let axis = |values, second| Axis { values, second };
        match element {
            0 => self.change_chart(chart, json!({"title": null})),
            1 | 2 => {
                self.chart_put(chart, "hastitle", &Args::default(), true.into())?;
                self.format_chart(chart, json!({"part": "title", "overlay": element == 1}))
            }
            100..=106 => {
                self.settle_legend(chart)?;
                let place = match element {
                    100 => "none",
                    102 => "top",
                    103 | 106 => "left",
                    104 => "bottom",
                    _ => "right",
                };
                let keys = json!({"part": "legend", "place": place});
                self.format_chart(chart, keys)?;
                match element {
                    105 | 106 => {
                        self.format_chart(chart, json!({"part": "legend", "overlay": true}))
                    }
                    _ => Ok(()),
                }
            }
            200..=211 => self.label_all(chart, element),
            300..=323 => {
                let (group, way) = ((element - 300) / 6, (element - 300) % 6);
                let axis = axis(group % 2 == 1, group >= 2);
                let title = part(chart.clone(), Part::Axis(axis));
                let has_title: Value = (way != 0).into();
                self.chart_part_put(&title, "hastitle", has_title)?;
                let rotation = match way {
                    3 => 90,
                    5 => 0,
                    4 => {
                        self.excel.note(LOOKS);
                        90
                    }
                    _ => return Ok(()),
                };
                let mut keys = Part::AxisTitle(axis).keys();
                keys["rotation"] = rotation.into();
                self.format_chart(chart, keys)
            }
            328..=343 => {
                let (group, way) = ((element - 328) / 4, (element - 328) % 4);
                let axis = axis(group % 2 == 0, group >= 2);
                let mut keys = Part::Axis(axis).keys();
                keys["gridlines"] = (way >= 2).into();
                keys["minor_gridlines"] = (way % 2 == 1).into();
                self.format_chart(chart, keys)
            }
            348..=351 | 358..=361 => {
                let axis = axis(false, element >= 358);
                let mut keys = Part::Axis(axis).keys();
                match (element - 348) % 10 {
                    0 => keys["hidden"] = true.into(),
                    1 => keys["hidden"] = false.into(),
                    2 => keys["tick_labels"] = "none".into(),
                    _ => keys["reversed"] = true.into(),
                }
                self.format_chart(chart, keys)
            }
            352..=357 | 362..=367 => {
                let axis = axis(true, element >= 362);
                let mut keys = Part::Axis(axis).keys();
                match (element - 352) % 10 {
                    0 => keys["hidden"] = true.into(),
                    1 => keys["hidden"] = false.into(),
                    // A format with commas behind it shows thousands and more.
                    2 => keys["number_format"] = "#,##0,".into(),
                    3 => keys["number_format"] = "#,##0,,".into(),
                    4 => keys["number_format"] = "#,##0,,,".into(),
                    _ => keys["log"] = 10.into(),
                }
                self.format_chart(chart, keys)
            }
            600..=604 => {
                let root = self.chart_xml(chart)?;
                for nth in 1..=series_count(plots(&root)?) {
                    self.trend_element(chart, nth, element)?;
                }
                Ok(())
            }
            1000 | 1001 => {
                let fill = if element == 1000 { "none" } else { "#F2F2F2" };
                self.format_chart(chart, json!({"part": "plot_area", "fill": fill}))
            }
            500 | 700 | 800 | 900 | 1100 | 1200 => Ok(()),
            _ => {
                self.excel.note(LOOKS);
                Ok(())
            }
        }
    }
}

/// The place of a chart among the known shapes.
pub(super) fn shape_of(chart: &Thing) -> Res<usize> {
    match chart {
        Thing::Chart(at) => Ok(*at),
        _ => Err(Fault::new(51)),
    }
}
