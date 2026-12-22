//! Charts and pictures on a sheet.
//!
//! A chart that the macro makes is one operation, which is written again whenever the macro
//! changes the chart. Charts of the file are changed with operations of their own.

use serde_json::{Value as Json, json};

use super::super::convert::{to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::range::row_height;
use super::{By, Range, Thing, color_text, no_member, object};
use crate::sheets::chart_data;
use crate::sheets::charts::{Chart, PlotKind};
use crate::sheets::edit::full_name;
use crate::sheets::model::{Area, Drawing, DrawingKind, MAX_COLS, MAX_ROWS, Sheet};

const LOOKS: &str = "Some looks of charts were left out.";
const MAX_CHARTS: usize = 500;
const PARTS: [&str; 16] = [
    "chartarea",
    "plotarea",
    "format",
    "font",
    "ticklabels",
    "majorgridlines",
    "minorgridlines",
    "border",
    "interior",
    "fill",
    "line",
    "datalabels",
    "datatable",
    "chartstyle",
    "walls",
    "characters",
];

/// The types of charts by their number in Excel, with whether the values are stacked.
const TYPES: [(i32, &str, bool); 28] = [
    (51, "column", false),
    (52, "column", true),
    (53, "column", true),
    (54, "column", false),
    (55, "column", true),
    (-4100, "column", false),
    (57, "bar", false),
    (58, "bar", true),
    (59, "bar", true),
    (60, "bar", false),
    (61, "bar", true),
    (4, "line", false),
    (65, "line", false),
    (63, "line", true),
    (66, "line", true),
    (-4101, "line", false),
    (5, "pie", false),
    (69, "pie", false),
    (-4102, "pie", false),
    (-4120, "doughnut", false),
    (80, "doughnut", false),
    (1, "area", false),
    (76, "area", true),
    (77, "area", true),
    (-4169, "scatter", false),
    (74, "scatter", false),
    (75, "scatter", false),
    (72, "scatter", false),
];

#[derive(Debug, Clone)]
enum Label {
    Text(String),
    Cell(Range),
}

#[derive(Debug, Clone, Default)]
struct NewSeries {
    name: Option<Label>,
    values: Option<Range>,
    color: Option<String>,
}

/// A chart that the macro made.
#[derive(Debug, Clone)]
pub struct NewChart {
    sheet: u32,
    name: String,
    /// The number of its type in Excel.
    kind: i32,
    series: Vec<NewSeries>,
    categories: Option<Range>,
    title: Option<String>,
    x_title: Option<String>,
    y_title: Option<String>,
    legend: Option<&'static str>,
    has_labels: bool,
    /// Left, top, width, and height in points.
    place: [f64; 4],
    /// Where its operation is.
    at: Option<usize>,
    is_deleted: bool,
}

fn type_of(number: i32) -> Res<(&'static str, bool)> {
    let found = TYPES.iter().find(|t| t.0 == number);
    found
        .map(|t| (t.1, t.2))
        .ok_or_else(|| Fault::excel("This type of chart cannot be made here."))
}

fn legend_of(number: i32) -> &'static str {
    match number {
        -4107 => "bottom",
        -4131 => "left",
        -4160 => "top",
        _ => "right",
    }
}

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

fn number_of(chart: &Chart) -> i32 {
    let kind = chart.plots.first().map(|p| p.kind);
    match kind {
        Some(PlotKind::Column(s)) => [51, 52, 53][s as usize],
        Some(PlotKind::Bar(s)) => [57, 58, 59][s as usize],
        Some(PlotKind::Line(s)) => [4, 63, 64][s as usize],
        Some(PlotKind::Area(s)) => [1, 76, 77][s as usize],
        Some(PlotKind::Pie(hole)) => {
            if hole > 0.0 {
                -4120
            } else {
                5
            }
        }
        Some(PlotKind::Scatter(joined)) => {
            if joined {
                74
            } else {
                -4169
            }
        }
        None => 51,
    }
}

impl Machine<'_> {
    fn old_drawings(&mut self, sheet: u32) -> Res<Vec<Drawing>> {
        // Rows that were added or removed move drawings.
        self.excel.book.refresh()?;
        // Only charts of the macro have to be told from what was there before.
        let count = match self.has_new_chart(sheet) {
            true => self.excel.old_drawings.get(&sheet).copied().unwrap_or(0),
            false => usize::MAX,
        };
        let drawings = &self.excel.book.sheet(sheet)?.drawings;
        Ok(drawings.iter().take(count).cloned().collect())
    }

    fn has_new_chart(&self, sheet: u32) -> bool {
        let mut charts = self.excel.charts.iter();
        charts.any(|c| c.sheet == sheet && !c.is_deleted)
    }

    /// Puts the charts of the macro in front again after shapes got another order, since their
    /// place tells them from the others.
    pub(super) fn settle_charts(&mut self, sheet: u32) -> Res<()> {
        let charts = self.excel.charts.iter().enumerate();
        let own = charts.filter(|(_, c)| c.sheet == sheet && !c.is_deleted);
        let own: Vec<usize> = own.map(|(i, _)| i).collect();
        if own.is_empty() {
            return Ok(());
        }
        for at in &own {
            self.store_chart(*at)?;
        }
        self.excel.book.refresh()?;
        let count = self.excel.book.sheet(sheet)?.drawings.len();
        let old = count.saturating_sub(own.len());
        self.excel.old_drawings.insert(sheet, old);
        Ok(())
    }

    /// Everything on a sheet, or only its charts.
    pub(super) fn drawings_on(
        &mut self,
        sheet: u32,
        only_charts: bool,
    ) -> Res<Vec<(String, Thing)>> {
        let mut seen = std::collections::HashMap::new();
        let mut out = Vec::new();
        for drawing in self.old_drawings(sheet)? {
            let nth = seen.entry(drawing.name.clone()).or_insert(0);
            *nth += 1;
            if !only_charts || matches!(drawing.kind, DrawingKind::Chart(_)) {
                out.push((
                    drawing.name.clone(),
                    Thing::Drawing(sheet, drawing.name, *nth),
                ));
            }
        }
        for (i, chart) in self.excel.charts.iter().enumerate() {
            if chart.sheet == sheet && !chart.is_deleted {
                out.push((chart.name.clone(), Thing::NewDrawing(i)));
            }
        }
        Ok(out)
    }

    pub(super) fn drawings_get(
        &mut self,
        sheet: u32,
        only_charts: bool,
        name: &str,
        args: &Args,
    ) -> Res {
        match name {
            "count" => Ok(self.drawings_on(sheet, only_charts)?.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let all = self.drawings_on(sheet, only_charts)?;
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
                        format!("There is no chart or picture \"{}\" on the sheet.", &*shown),
                    ));
                };
                object(found.1.clone())
            }
            "add" if only_charts => {
                let place = args.bind(["left", "top", "width", "height"])?;
                let at = self.add_chart(sheet, 51, &place)?;
                object(Thing::NewDrawing(at))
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
                let kind = self.long(&kind, 51)?;
                let at = self.add_chart(sheet, kind, &[left, top, width, height])?;
                object(Thing::NewDrawing(at))
            }
            "addchart" => {
                let [kind, left, top, width, height] =
                    args.bind(["xlcharttype", "left", "top", "width", "height"])?;
                let kind = self.long(&kind, 51)?;
                let at = self.add_chart(sheet, kind, &[left, top, width, height])?;
                object(Thing::NewDrawing(at))
            }
            "delete" if only_charts => {
                for (_, drawing) in self.drawings_on(sheet, true)?.into_iter().rev() {
                    self.excel_get(&drawing, "delete", &Args::default())?;
                }
                Ok(Value::Empty)
            }
            "addpicture" | "addpicture2" | "addoleobject" | "addmediaobject2" => {
                self.refuse("use other files (Shapes.AddPicture)")
            }
            "addshape" | "addtextbox" | "addline" | "addlabel" | "addconnector"
            | "addformcontrol" => Err(Fault::with(
                438,
                "Macros can only add charts here, not shapes.",
            )),
            "parent" => object(Thing::Sheet(sheet)),
            _ => no_member(),
        }
    }

    fn add_chart(&mut self, sheet: u32, kind: i32, place: &[Value; 4]) -> Res<usize> {
        type_of(kind)?;
        if self.excel.charts.len() >= MAX_CHARTS {
            return Err(Fault::excel("The macro makes too many charts."));
        }
        let mut points = [0.0; 4];
        let selection = self.excel.selection();
        let used = self.excel.book.sheet(sheet)?.stored_area();
        // Without a place, the chart goes next to the cells that are filled.
        let model = self.excel.book.sheet(sheet)?;
        let usual = [
            used.map_or(50.0, |u| left_of(model, (u.right + 2).min(MAX_COLS - 1))),
            used.map_or(50.0, |u| top_of(model, u.top)),
            360.0,
            216.0,
        ];
        for ((point, value), usual) in points.iter_mut().zip(place).zip(usual) {
            *point = if value.is_missing() {
                usual
            } else {
                self.points(value)?
            };
        }
        let count = self.drawings_on(sheet, false)?.len();
        if !self.has_new_chart(sheet) {
            let old = self.excel.book.sheet(sheet)?.drawings.len();
            self.excel.old_drawings.insert(sheet, old);
        }
        let mut chart = NewChart {
            sheet,
            name: format!("Chart {}", count + 1),
            kind,
            series: Vec::new(),
            categories: None,
            title: None,
            x_title: None,
            y_title: None,
            legend: None,
            has_labels: false,
            place: points,
            at: None,
            is_deleted: false,
        };
        // Chosen cells are what a new chart shows.
        let chosen = selection.first()?;
        if selection.sheet == sheet {
            let model = self.excel.book.sheet(sheet)?;
            let area = if chosen.cells() == 1 {
                super::range::region(model, chosen)
            } else {
                chosen
            };
            if area.cells() > 1
                && model
                    .stored_area()
                    .is_some_and(|u| u.intersect(area).is_some())
                && let Ok((series, categories)) = self.series_of(sheet, &[area], kind)
            {
                (chart.series, chart.categories) = (series, categories);
            }
        }
        self.excel.charts.push(chart);
        let at = self.excel.charts.len() - 1;
        self.excel.active_chart = Some(Thing::NewChart(at));
        self.store_chart(at)?;
        Ok(at)
    }

    /// The names, labels, and values in a block of cells.
    fn series_of(
        &mut self,
        sheet: u32,
        areas: &[Area],
        kind: i32,
    ) -> Res<(Vec<NewSeries>, Option<Range>)> {
        let is_scatter = type_of(kind)?.0 == "scatter";
        self.excel.book.calculate();
        let index = self.excel.book.index(sheet)?;
        let used = self.excel.book.sheet(sheet)?.stored_area();
        let areas: Vec<Area> = areas.iter().filter_map(|a| a.intersect(used?)).collect();
        let data = chart_data::read_block(&self.excel.book.model, index, &areas, is_scatter)
            .map_err(Fault::excel)?;
        let range = |m: &mut Self, area: Area| m.excel.new_range(sheet, vec![area], By::Cells);
        let mut series = Vec::new();
        for (name, values) in data.series.into_iter().take(50) {
            series.push(NewSeries {
                name: name.map(|n| Label::Cell(range(self, n))),
                values: Some(range(self, values)),
                color: None,
            });
        }
        Ok((series, data.categories.map(|c| range(self, c))))
    }

    /// Writes the operation that makes a chart again, after everything that was done before.
    fn store_chart(&mut self, at: usize) -> Res<()> {
        let chart = self.excel.charts[at].clone();
        if let Some(old) = self.excel.charts[at].at.take() {
            self.excel.book.revise(old, |op| *op = Json::Null)?;
        }
        if chart.is_deleted {
            return Ok(());
        }
        let mut series = Vec::new();
        for item in &chart.series {
            let Some(values) = &item.values else { continue };
            let mut json = json!({"values": self.excel.book.name(values.sheet, values.first()?)?});
            match &item.name {
                Some(Label::Text(text)) => json["name"] = text.as_str().into(),
                Some(Label::Cell(cell)) => {
                    json["name"] = self.excel.book.name(cell.sheet, cell.first()?)?.into()
                }
                None => {}
            }
            if let Some(color) = &item.color {
                json["color"] = color.as_str().into();
            }
            series.push(json);
        }
        // Without data there is nothing to draw yet.
        if series.is_empty() {
            return Ok(());
        }
        let (kind, is_stacked) = type_of(chart.kind)?;
        if matches!(kind, "pie" | "doughnut") {
            series.truncate(1);
        }
        let sheet = self.excel.book.sheet(chart.sheet)?;
        let (row, col, ..) = cell_at(sheet, chart.place[0], chart.place[1]);
        let mut op = json!({
            "op": "add_chart", "sheet": sheet.name, "type": kind, "series": series,
            "at": full_name(&sheet.name, Area::cell(row, col)),
            "width": chart.place[2].clamp(50.0, 3000.0), "height": chart.place[3].clamp(50.0, 3000.0),
            "stacked": is_stacked, "labels": chart.has_labels,
        });
        if let Some(categories) = &chart.categories {
            op["categories"] = self
                .excel
                .book
                .name(categories.sheet, categories.first()?)?
                .into();
        }
        for (key, text) in [
            ("title", &chart.title),
            ("x_title", &chart.x_title),
            ("y_title", &chart.y_title),
        ] {
            if let Some(text) = text {
                op[key] = text.as_str().into();
            }
        }
        if let Some(legend) = chart.legend {
            op["legend"] = legend.into();
        }
        self.excel.charts[at].at = Some(self.excel.book.note(op));
        Ok(())
    }

    /// Tells about charts that never got any data.
    pub fn finish_charts(&mut self) {
        if self
            .excel
            .charts
            .iter()
            .any(|c| !c.is_deleted && c.at.is_none())
        {
            self.excel.note("A chart without any data was left out.");
        }
    }

    fn change_new(&mut self, at: usize, change: impl FnOnce(&mut NewChart)) -> Res<()> {
        if self.excel.charts[at].is_deleted {
            return Err(Fault::with(424, "The chart was deleted."));
        }
        change(&mut self.excel.charts[at]);
        self.store_chart(at)
    }

    fn old_drawing(&mut self, sheet: u32, name: &str, nth: usize) -> Res<Drawing> {
        let drawings = self.old_drawings(sheet)?;
        let found = drawings.into_iter().filter(|d| d.name == name).nth(nth - 1);
        found.ok_or_else(|| Fault::with(424, "The chart or picture was deleted."))
    }

    pub(super) fn drawing_get(&mut self, sheet: u32, own: &str, nth: usize, name: &str) -> Res {
        let drawing = self.old_drawing(sheet, own, nth)?;
        let is_chart = matches!(drawing.kind, DrawingKind::Chart(_));
        let place = ["left", "top", "width", "height"]
            .iter()
            .position(|p| *p == name);
        if let Some(place) = place {
            return Ok(Value::Double(
                place_of(self.excel.book.sheet(sheet)?, &drawing)[place],
            ));
        }
        match name {
            "" | "name" => Ok(drawing.name.into()),
            "haschart" => Ok(Value::Bool(is_chart)),
            "chart" if is_chart => object(Thing::Chart(sheet, own.to_owned(), nth)),
            "type" => Ok(Value::Long(match drawing.kind {
                DrawingKind::Chart(_) => 3,
                DrawingKind::Picture { .. } => 13,
                _ => 1,
            })),
            "visible" => Ok(Value::Bool(true)),
            "topleftcell" => {
                let from = drawing.anchor.from;
                Ok(self.excel.cells(sheet, Area::cell(from.row, from.col)))
            }
            "parent" => object(Thing::Sheet(sheet)),
            "select" | "activate" => {
                if is_chart {
                    self.excel.active_chart = Some(Thing::Chart(sheet, own.to_owned(), nth));
                }
                Ok(Value::Bool(true))
            }
            "delete" => {
                let on = self.excel.book.sheet(sheet)?.name.clone();
                self.excel
                    .book
                    .apply(json!({"op": "delete_drawing", "sheet": on, "name": own, "nth": nth}))?;
                if let Some(count) = self.excel.old_drawings.get_mut(&sheet) {
                    *count = count.saturating_sub(1);
                }
                Ok(Value::Bool(true))
            }
            "copy" | "cut" | "copypicture" => Err(Fault::with(
                438,
                "Macros cannot copy charts and pictures here.",
            )),
            _ => no_member(),
        }
    }

    pub(super) fn drawing_put(
        &mut self,
        sheet: u32,
        own: &str,
        nth: usize,
        name: &str,
        value: Value,
    ) -> Res<()> {
        let place = ["left", "top", "width", "height"]
            .iter()
            .position(|p| *p == name);
        let Some(place) = place else {
            return match name {
                "name" | "placement" | "locked" | "lockaspectratio" | "printobject"
                | "roundedcorners" => {
                    self.excel
                        .note("The names and settings of charts and pictures stay as they are.");
                    Ok(())
                }
                "visible" => Err(Fault::with(
                    438,
                    "Macros cannot hide charts and pictures here.",
                )),
                "onaction" => self.refuse("assign macros (OnAction)"),
                _ => no_member(),
            };
        };
        let points = self.points(&value)?;
        let drawing = self.old_drawing(sheet, own, nth)?;
        let model = self.excel.book.sheet(sheet)?;
        let mut now = place_of(model, &drawing);
        now[place] = points;
        let mut op = json!({"op": "place_drawing", "sheet": model.name, "name": own, "nth": nth});
        if place < 2 {
            let (row, col, dx, dy) = cell_at(model, now[0], now[1]);
            op["at"] = full_name(&model.name, Area::cell(row, col)).into();
            (op["dx"], op["dy"]) = (dx.into(), dy.into());
        } else {
            (op["width"], op["height"]) = (now[2].into(), now[3].into());
        }
        self.excel.book.apply(op)
    }

    pub(super) fn new_drawing_get(&mut self, at: usize, name: &str) -> Res {
        let chart = &self.excel.charts[at];
        if chart.is_deleted {
            return Err(Fault::with(424, "The chart was deleted."));
        }
        let (sheet, place) = (chart.sheet, chart.place);
        match name {
            "" | "name" => Ok(chart.name.as_str().into()),
            "left" => Ok(place[0].into()),
            "top" => Ok(place[1].into()),
            "width" => Ok(place[2].into()),
            "height" => Ok(place[3].into()),
            "haschart" | "visible" => Ok(Value::Bool(true)),
            "type" => Ok(Value::Long(3)),
            "chart" => object(Thing::NewChart(at)),
            "parent" => object(Thing::Sheet(sheet)),
            "topleftcell" => {
                let (row, col, ..) = cell_at(self.excel.book.sheet(sheet)?, place[0], place[1]);
                Ok(self.excel.cells(sheet, Area::cell(row, col)))
            }
            "select" | "activate" => {
                self.excel.active_chart = Some(Thing::NewChart(at));
                Ok(Value::Bool(true))
            }
            "delete" => {
                self.change_new(at, |c| c.is_deleted = true)?;
                self.excel.active_chart = None;
                Ok(Value::Bool(true))
            }
            _ => no_member(),
        }
    }

    pub(super) fn new_drawing_put(&mut self, at: usize, name: &str, value: Value) -> Res<()> {
        match name {
            "name" => {
                let name = self.text(&value)?;
                // The macro finds its chart by this name again.
                self.excel
                    .note("The names that macros give to charts are not kept in the file.");
                self.excel.charts[at].name = name;
                Ok(())
            }
            "left" | "top" | "width" | "height" => {
                let points = self.points(&value)?;
                let place = ["left", "top", "width", "height"]
                    .iter()
                    .position(|p| *p == name)
                    .unwrap_or(0);
                self.change_new(at, |c| c.place[place] = points)
            }
            "placement" | "locked" | "lockaspectratio" | "printobject" | "roundedcorners"
            | "visible" => Ok(()),
            "onaction" => self.refuse("assign macros (OnAction)"),
            _ => no_member(),
        }
    }

    fn change_old(&mut self, chart: &Thing, key: &str, value: Json) -> Res<()> {
        let Thing::Chart(sheet, name, nth) = chart else {
            return Err(Fault::new(51));
        };
        let on = self.excel.book.sheet(*sheet)?.name.clone();
        let mut op = json!({"op": "change_chart", "sheet": on, "name": name, "nth": nth});
        op[key] = value;
        self.excel.book.apply(op)
    }

    fn old_chart(&mut self, chart: &Thing) -> Res<Chart> {
        let Thing::Chart(sheet, name, nth) = chart else {
            return Err(Fault::new(51));
        };
        match self.old_drawing(*sheet, name, *nth)?.kind {
            DrawingKind::Chart(chart) => Ok(*chart),
            _ => Err(Fault::new(438)),
        }
    }

    pub(super) fn chart_get(&mut self, chart: &Thing, name: &str, args: &Args) -> Res {
        let new = match chart {
            Thing::NewChart(at) => Some(*at),
            _ => None,
        };
        match name {
            "charttype" => match new {
                Some(at) => Ok(Value::Long(self.excel.charts[at].kind)),
                None => Ok(Value::Long(number_of(&self.old_chart(chart)?))),
            },
            "hastitle" => match new {
                Some(at) => Ok(self.excel.charts[at].title.is_some().into()),
                None => Ok((!self.old_chart(chart)?.title.is_empty()).into()),
            },
            "haslegend" => match new {
                Some(at) => Ok((self.excel.charts[at].legend != Some("none")).into()),
                None => Ok(self.old_chart(chart)?.legend.is_some().into()),
            },
            "charttitle" => object(Thing::ChartTitle(Box::new(chart.clone()))),
            "parent" => object(match chart {
                Thing::Chart(sheet, name, nth) => Thing::Drawing(*sheet, name.clone(), *nth),
                _ => Thing::NewDrawing(new.unwrap_or(0)),
            }),
            "name" => match chart {
                Thing::Chart(_, name, _) => Ok(name.as_str().into()),
                _ => Ok(self.excel.charts[new.unwrap_or(0)].name.as_str().into()),
            },
            "setsourcedata" => {
                let [source, by] = args.bind(["source", "plotby"])?;
                let source = self.range_argument(&source)?;
                if !by.is_missing() {
                    self.excel.note("Whether a chart shows rows or columns is chosen from the shape of its cells.");
                }
                let areas = source.all()?;
                match new {
                    Some(at) => {
                        let kind = self.excel.charts[at].kind;
                        let (series, categories) = self.series_of(source.sheet, &areas, kind)?;
                        self.change_new(at, |c| (c.series, c.categories) = (series, categories))?;
                    }
                    None => {
                        let names = areas.iter().map(|a| self.excel.book.name(source.sheet, *a));
                        let range = names.collect::<Res<Vec<_>>>()?.join(",");
                        self.change_old(chart, "range", range.into())?;
                    }
                }
                Ok(Value::Empty)
            }
            "refresh" | "select" | "deselect" | "cleartomatchstyle" | "applylayout"
            | "applycharttemplate" => {
                args.all();
                Ok(Value::Empty)
            }
            "activate" => {
                self.excel.active_chart = Some(chart.clone());
                Ok(Value::Empty)
            }
            "delete" => match chart {
                Thing::Chart(sheet, name, nth) => self.drawing_get(*sheet, name, *nth, "delete"),
                _ => self.new_drawing_get(new.unwrap_or(0), "delete"),
            },
            "export" | "exportasfixedformat" | "saveas" => {
                self.refuse("write other files (Chart.Export)")
            }
            "location" => Err(Fault::with(
                438,
                "Charts stay on the sheet where they are made here.",
            )),
            _ if PARTS.contains(&name) => {
                self.excel.note(LOOKS);
                object(Thing::Decoration)
            }
            _ => match new {
                Some(at) => self.new_chart_get(at, name, args),
                None if matches!(
                    name,
                    "seriescollection" | "fullseriescollection" | "axes" | "legend" | "setelement"
                ) =>
                {
                    Err(Fault::with(
                        438,
                        "Macros can change the data, type, and title of charts that are in the file, but not their parts.",
                    ))
                }
                None => no_member(),
            },
        }
    }

    fn new_chart_get(&mut self, at: usize, name: &str, args: &Args) -> Res {
        match name {
            "legend" => object(Thing::ChartLegend(at)),
            "seriescollection" | "fullseriescollection" => {
                if args.is_empty() {
                    return object(Thing::SeriesList(at));
                }
                self.series_list_get(at, "item", args)
            }
            "axes" => {
                let [axis, _] = args.bind(["type", "axisgroup"])?;
                let axis = self.long(&axis, 1)?;
                object(Thing::ChartAxis(at, axis))
            }
            "applydatalabels" => {
                args.all();
                self.change_new(at, |c| c.has_labels = true)?;
                Ok(Value::Empty)
            }
            "setelement" => {
                let [element] = args.bind(["element"])?;
                let element = self.long(&element, 0)?;
                self.change_new(at, |c| match element {
                    0 => c.title = None,
                    1 | 2 => c.title = Some(c.title.take().unwrap_or_else(|| "Chart Title".into())),
                    100 => c.legend = Some("none"),
                    101 | 105 => c.legend = Some("right"),
                    102 => c.legend = Some("top"),
                    103 | 106 => c.legend = Some("left"),
                    104 => c.legend = Some("bottom"),
                    200 => c.has_labels = false,
                    201..=211 => c.has_labels = true,
                    300 => c.x_title = None,
                    301 => {
                        c.x_title = Some(c.x_title.take().unwrap_or_else(|| "Axis Title".into()))
                    }
                    306 => c.y_title = None,
                    307..=310 => {
                        c.y_title = Some(c.y_title.take().unwrap_or_else(|| "Axis Title".into()))
                    }
                    _ => {}
                })?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn chart_put(&mut self, chart: &Thing, name: &str, value: Value) -> Res<()> {
        let new = match chart {
            Thing::NewChart(at) => Some(*at),
            _ => None,
        };
        match (name, new) {
            ("charttype", new) => {
                let kind = self.long(&value, 51)?;
                let known = type_of(kind)?.0;
                match new {
                    Some(at) => self.change_new(at, |c| c.kind = kind),
                    None => self.change_old(chart, "type", known.into()),
                }
            }
            ("hastitle", new) => {
                let has_title = self.truth(&value, false)?;
                match new {
                    Some(at) => self.change_new(at, |c| {
                        c.title = has_title
                            .then(|| c.title.take().unwrap_or_else(|| "Chart Title".into()));
                    }),
                    None if has_title => Ok(()),
                    None => self.change_old(chart, "title", Json::Null),
                }
            }
            ("haslegend", Some(at)) => {
                let has_legend = self.truth(&value, false)?;
                self.change_new(at, |c| {
                    c.legend = Some(if has_legend { "right" } else { "none" })
                })
            }
            ("haslegend", None) => Err(Fault::with(
                438,
                "Macros cannot change the legend of a chart in the file.",
            )),
            ("name", Some(at)) => self.new_drawing_put(at, name, value),
            (
                "chartstyle" | "chartcolor" | "displayblanksas" | "plotvisibleonly"
                | "hasdatatable",
                _,
            ) => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }

    pub(super) fn chart_title_get(&mut self, chart: &Thing, name: &str) -> Res {
        match name {
            "" | "text" | "caption" => match chart {
                Thing::NewChart(at) => Ok(self.excel.charts[*at]
                    .title
                    .clone()
                    .unwrap_or_default()
                    .into()),
                chart => Ok(self.old_chart(chart)?.title.into()),
            },
            "characters" => object(Thing::ChartTitle(Box::new(chart.clone()))),
            _ if PARTS.contains(&name) => {
                self.excel.note(LOOKS);
                object(Thing::Decoration)
            }
            _ => no_member(),
        }
    }

    pub(super) fn chart_title_put(&mut self, chart: &Thing, name: &str, value: Value) -> Res<()> {
        match name {
            "" | "text" | "caption" | "formula" => {
                let text = self.text(&value)?;
                match chart {
                    Thing::NewChart(at) => self.change_new(*at, |c| c.title = Some(text)),
                    chart => self.change_old(chart, "title", text.into()),
                }
            }
            "position" | "left" | "top" | "includeinlayout" => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }

    /// Asks a legend, an axis, or the title of an axis for a member.
    pub(super) fn chart_part_get(&mut self, part: &Thing, name: &str) -> Res {
        match (part, name) {
            (Thing::ChartAxis(at, axis), "axistitle") => object(Thing::AxisTitle(*at, *axis)),
            (Thing::AxisTitle(at, axis), "" | "text" | "caption") => {
                let chart = &self.excel.charts[*at];
                let title = if *axis == 2 {
                    &chart.y_title
                } else {
                    &chart.x_title
                };
                Ok(title.clone().unwrap_or_default().into())
            }
            (Thing::AxisTitle(..), "characters") => object(part.clone()),
            (Thing::ChartLegend(at), "delete") => {
                self.change_new(*at, |c| c.legend = Some("none"))?;
                Ok(Value::Empty)
            }
            (_, "select") => Ok(Value::Empty),
            _ if PARTS.contains(&name) => {
                self.excel.note(LOOKS);
                object(Thing::Decoration)
            }
            _ => no_member(),
        }
    }

    pub(super) fn chart_legend_put(&mut self, at: usize, name: &str, value: Value) -> Res<()> {
        match name {
            "position" => {
                let place = legend_of(self.long(&value, -4152)?);
                self.change_new(at, |c| c.legend = Some(place))
            }
            "includeinlayout" | "left" | "top" | "width" | "height" => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }

    pub(super) fn chart_axis_put(
        &mut self,
        at: usize,
        axis: i32,
        name: &str,
        value: Value,
    ) -> Res<()> {
        match name {
            "hastitle" => {
                let has_title = self.truth(&value, false)?;
                self.change_new(at, |c| {
                    let title = if axis == 2 {
                        &mut c.y_title
                    } else {
                        &mut c.x_title
                    };
                    *title = has_title.then(|| title.take().unwrap_or_else(|| "Axis Title".into()));
                })
            }
            "minimumscale" | "maximumscale" | "minimumscaleisauto" | "maximumscaleisauto"
            | "majorunit" | "minorunit" | "hasmajorgridlines" | "hasminorgridlines"
            | "ticklabelposition" | "majortickmark" | "minortickmark" | "reverseplotorder"
            | "crosses" | "crossesat" | "categorytype" | "ticklabelspacing" | "scaletype" => {
                self.excel
                    .note("The scales and lines of axes were left as they are.");
                Ok(())
            }
            _ => no_member(),
        }
    }

    pub(super) fn axis_title_put(
        &mut self,
        at: usize,
        axis: i32,
        name: &str,
        value: Value,
    ) -> Res<()> {
        match name {
            "" | "text" | "caption" => {
                let text = self.text(&value)?;
                self.change_new(at, |c| {
                    *(if axis == 2 {
                        &mut c.y_title
                    } else {
                        &mut c.x_title
                    }) = Some(text);
                })
            }
            "orientation" | "position" => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }

    pub(super) fn series_list_get(&mut self, at: usize, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.excel.charts[at].series.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let count = self.excel.charts[at].series.len();
                let found = match &index {
                    Value::Text(text) => {
                        let mut found = None;
                        for nth in 0..count {
                            let name = self.series_get(at, nth, "name")?;
                            if to_text(&name)?.eq_ignore_ascii_case(text) {
                                found = Some(nth);
                                break;
                            }
                        }
                        found
                    }
                    index => usize::try_from(to_long(index)? - 1)
                        .ok()
                        .filter(|i| *i < count),
                };
                object(Thing::Series(
                    at,
                    found.ok_or_else(|| Fault::with(9, "The chart has no such series."))?,
                ))
            }
            "newseries" => {
                let count = self.excel.charts[at].series.len();
                if count >= 50 {
                    return Err(Fault::excel("A chart can show 50 series."));
                }
                self.excel.charts[at].series.push(NewSeries::default());
                object(Thing::Series(at, count))
            }
            "add" => {
                let [source, ..] = args.bind([
                    "source",
                    "rowcol",
                    "serieslabels",
                    "categorylabels",
                    "replace",
                ])?;
                let source = self.range_argument(&source)?;
                let kind = self.excel.charts[at].kind;
                let (series, _) = self.series_of(source.sheet, &source.all()?, kind)?;
                self.change_new(at, |c| {
                    c.series.extend(series);
                    c.series.truncate(50);
                })?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn series_get(&mut self, at: usize, nth: usize, name: &str) -> Res {
        let series = self.excel.charts[at].series.get(nth).cloned();
        let series = series.ok_or_else(|| Fault::with(424, "The series was deleted."))?;
        match name {
            "" | "name" => match &series.name {
                Some(Label::Text(text)) => Ok(text.as_str().into()),
                Some(Label::Cell(cell)) => {
                    let area = cell.first()?;
                    self.cell_value(cell.sheet, area.top, area.left, false)
                }
                None => Ok(format!("Series{}", nth + 1).into()),
            },
            "values" => match &series.values {
                Some(range) => {
                    self.excel_get(&Thing::Range(range.clone()), "value", &Args::default())
                }
                None => Ok(Value::Empty),
            },
            // The color of a series is reached through several of these.
            "format" | "fill" | "line" | "forecolor" | "interior" | "border" => {
                object(Thing::Series(at, nth))
            }
            "hasdatalabels" => Ok(self.excel.charts[at].has_labels.into()),
            "applydatalabels" => {
                self.change_new(at, |c| c.has_labels = true)?;
                Ok(Value::Empty)
            }
            "delete" => {
                self.change_new(at, |c| {
                    c.series.remove(nth);
                })?;
                Ok(Value::Empty)
            }
            "select" | "solid" => Ok(Value::Empty),
            _ if PARTS.contains(&name) => {
                self.excel.note(LOOKS);
                object(Thing::Decoration)
            }
            _ => no_member(),
        }
    }

    pub(super) fn series_put(
        &mut self,
        at: usize,
        nth: usize,
        name: &str,
        value: Value,
    ) -> Res<()> {
        if nth >= self.excel.charts[at].series.len() {
            return Err(Fault::with(424, "The series was deleted."));
        }
        match name {
            "name" => {
                let name = match self.source(&value)? {
                    Some(cell) => Label::Cell(cell),
                    None => Label::Text(self.text(&value)?),
                };
                self.change_new(at, |c| c.series[nth].name = Some(name))
            }
            "values" | "xvalues" => {
                let source = self.source(&value)?;
                let source = source.ok_or_else(|| {
                    Fault::excel("A chart takes its values from cells here, not from a list.")
                })?;
                self.change_new(at, |c| {
                    if name == "values" {
                        c.series[nth].values = Some(source);
                    } else {
                        c.categories = Some(source);
                    }
                })
            }
            "color" | "rgb" => {
                let color = color_text(&self.plain(value)?)?;
                self.change_new(at, |c| c.series[nth].color = Some(color))
            }
            "hasdatalabels" => {
                let has_labels = self.truth(&value, false)?;
                self.change_new(at, |c| c.has_labels = has_labels)
            }
            "charttype" => {
                let kind = self.long(&value, 51)?;
                let own = self.excel.charts[at].kind;
                if self.excel.charts[at].series.len() == 1 || type_of(kind)?.0 == type_of(own)?.0 {
                    return self.change_new(at, |c| c.kind = kind);
                }
                Err(Fault::with(
                    438,
                    "All series of a chart have the same type here.",
                ))
            }
            "axisgroup" => {
                if self.long(&value, 1)? == 1 {
                    return Ok(());
                }
                Err(Fault::with(438, "Charts have one axis for values here."))
            }
            "markerstyle"
            | "markersize"
            | "markerbackgroundcolor"
            | "markerforegroundcolor"
            | "smooth"
            | "weight"
            | "visible"
            | "transparency"
            | "explosion"
            | "gapwidth"
            | "overlap"
            | "colorindex"
            | "linestyle" => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }

    /// The cells that a value names: a range, or a text such as `=Data!$B$1:$B$5`.
    fn source(&mut self, value: &Value) -> Res<Option<Range>> {
        if matches!(value, Value::Object(_)) {
            return self.range_argument(value).map(Some);
        }
        let Value::Text(text) = value else {
            return Ok(None);
        };
        let Some(address) = text.strip_prefix('=') else {
            return Ok(None);
        };
        let found = self.sheet_range(self.excel.active, address)?;
        self.range_argument(&found).map(Some)
    }
}
