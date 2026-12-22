//! The series of a chart with their points, labels, and trendlines, and what the series of one type
//! have in common.

use serde_json::{Value as Json, json};

use super::super::convert::{to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::{Array, Value};
use super::chart_parts::{ChartPart, Part, is_on};
use super::charts::{LOOKS, plots, type_number};
use super::{Thing, no_member, object};
use crate::sheets::edit::absolute;
use crate::sheets::edit::chart_plots::{self, series_count};
use crate::sheets::model::Area;
use crate::sheets::xml::Element;

/// The marks of lines by their number in Excel.
const MARKS: [(i32, &str); 11] = [
    (-4105, "auto"),
    (8, "circle"),
    (-4115, "dash"),
    (2, "diamond"),
    (-4118, "dot"),
    (-4142, "none"),
    (9, "plus"),
    (1, "square"),
    (5, "star"),
    (3, "triangle"),
    (-4168, "x"),
];
/// Where labels are, with the names of the file and of the operation.
const PLACES: [(i32, &str, &str); 9] = [
    (2, "outEnd", "outside_end"),
    (-4108, "ctr", "center"),
    (3, "inEnd", "inside_end"),
    (4, "inBase", "inside_base"),
    (5, "bestFit", "best_fit"),
    (0, "t", "above"),
    (1, "b", "below"),
    (-4131, "l", "left"),
    (-4152, "r", "right"),
];
/// What labels can show, with the names of the file and of the operation.
const SHOWN: [(&str, &str, &str); 6] = [
    ("showvalue", "showVal", "value"),
    ("showcategoryname", "showCatName", "category"),
    ("showseriesname", "showSerName", "series"),
    ("showpercentage", "showPercent", "percent"),
    ("showlegendkey", "showLegendKey", "legend_key"),
    ("showbubblesize", "showBubbleSize", "size"),
];
const TRENDS: [(i32, &str, &str); 6] = [
    (-4132, "linear", "linear"),
    (5, "exp", "exponential"),
    (-4133, "log", "logarithmic"),
    (3, "poly", "polynomial"),
    (4, "power", "power"),
    (6, "movingAvg", "moving_average"),
];
const MAX_VALUES: usize = 1_000;

/// The cells behind the name, the labels, or the values of a series.
pub(super) fn reference(ser: &Element, names: &[&str]) -> Option<String> {
    let holder = names.iter().find_map(|n| ser.child(n))?;
    let source = holder.elements().find_map(|e| e.child("f"))?;
    Some(source.text())
}

/// The values that stand in the chart itself.
fn literals(ser: &Element, names: &[&str]) -> Vec<Value> {
    let holder = names.iter().find_map(|n| ser.child(n));
    let list = holder.and_then(|h| h.elements().next());
    let points = list.into_iter().flat_map(|l| l.all("pt")).take(MAX_VALUES);
    let is_number = list.is_some_and(|l| l.local().starts_with("num"));
    let texts = points.filter_map(|p| Some(p.child("v")?.text()));
    texts
        .map(|text| match text.parse::<f64>() {
            Ok(number) if is_number => number.into(),
            _ => text.as_str().into(),
        })
        .collect()
}

/// Splits the inside of "=SERIES(...)" at its commas.
fn arguments(formula: &str) -> Option<Vec<String>> {
    let start = formula.trim().trim_start_matches('=').trim();
    let inside = start
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("series("))?;
    let inside = start[inside.len()..].trim_end().strip_suffix(')')?;
    let mut parts = vec![String::new()];
    let (mut quote, mut depth) = (None, 0);
    for c in inside.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '{') => depth += 1,
            (None, ')' | '}') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut()?.push(c);
    }
    Some(parts.into_iter().map(|p| p.trim().to_owned()).collect())
}

/// Reads a text such as {1,2.5} or {"A","B"}.
fn list_of(text: &str) -> Option<Json> {
    let inside = text.strip_prefix('{')?.strip_suffix('}')?;
    let mut items = Vec::new();
    let mut rest = inside.trim();
    while !rest.is_empty() {
        let (item, after) = if let Some(quoted) = rest.strip_prefix('"') {
            let (item, after) = quoted.split_once('"')?;
            (Json::from(item), after.trim_start())
        } else {
            let (item, after) = rest.split_once(',').map_or((rest, ""), |(i, a)| (i, a));
            let item = Json::from(item.trim().parse::<f64>().ok()?);
            items.push(item);
            rest = after.trim();
            continue;
        };
        items.push(item);
        rest = after.strip_prefix(',').unwrap_or(after).trim();
    }
    Some(items.into())
}

impl Machine<'_> {
    pub(super) fn series_part_get(&mut self, own: &ChartPart, name: &str, args: &Args) -> Res {
        match own.part {
            Part::SeriesList => return self.series_list_get(own, name, args),
            Part::Trendlines(nth) => return self.trendlines_get(own, nth, name, args),
            Part::Groups => return self.groups_get(own, name, args),
            _ => {}
        }
        let root = self.chart_xml(&own.chart)?;
        let area = plots(&root)?;
        let found = own.part.find(&root);
        match own.part {
            Part::Series(nth) => {
                let ser = found.ok_or_else(|| Fault::with(424, "The series was deleted."))?;
                self.series_get(own, nth, (area, ser), name, args)
            }
            Part::Points(nth) => {
                let ser = found.ok_or_else(|| Fault::with(424, "The series was deleted."))?;
                let count = self.points_of(ser, &["val", "yVal"])?.len();
                match name {
                    "count" => Ok(count.into()),
                    "" | "item" => {
                        let [index] = args.bind(["index"])?;
                        let at = self.long(&index, 0)?;
                        let at = usize::try_from(at).ok().filter(|i| (1..=count).contains(i));
                        let at =
                            at.ok_or_else(|| Fault::with(9, "The series has no such point."))?;
                        self.chart_part(own.with(Part::Point(nth, at)))
                    }
                    _ => no_member(),
                }
            }
            Part::Point(nth, point) => match name {
                "hasdatalabel" => {
                    let labels = Part::Labels(nth, Some(point)).find(&root);
                    Ok(labels.is_some_and(|l| !is_on(l, "delete")).into())
                }
                "datalabel" => self.chart_part(own.with(Part::Labels(nth, Some(point)))),
                "applydatalabels" => {
                    self.apply_labels(&own.with(Part::Labels(nth, Some(point))), args)
                }
                "markerstyle" | "markersize" => {
                    let ser = Part::Series(nth).find(&root);
                    let own = found.filter(|p| p.child("marker").is_some());
                    marker_fact(own.or(ser), name)
                }
                "explosion" => Ok(Value::Long(0)),
                "name" => Ok(format!("S{nth}P{point}").into()),
                "delete" => Err(Fault::with(438, "Delete the cell of a point instead.")),
                _ => no_member(),
            },
            Part::Labels(..) => {
                let labels = found.filter(|l| !is_on(l, "delete"));
                let labels = labels.ok_or_else(|| Fault::excel("The series has no labels."))?;
                self.labels_get(own, labels, name)
            }
            Part::Trendline(_, line) => {
                let trend = found.ok_or_else(|| Fault::with(424, "The trendline was deleted."))?;
                self.trendline_get(own, trend, line, name)
            }
            Part::Group(nth) => {
                let plot = found.ok_or_else(|| Fault::with(424, "The chart is empty."))?;
                self.group_get(own, nth, (area, plot), name, args)
            }
            _ => no_member(),
        }
    }

    /// The values of cells or of a list in the chart.
    fn points_of(&mut self, ser: &Element, names: &[&str]) -> Res<Vec<Value>> {
        let Some(reference) = reference(ser, names) else {
            return Ok(literals(ser, names));
        };
        let range = self.sheet_range(self.excel.active, &reference)?;
        let range = self.range_argument(&range)?;
        let mut values = Vec::new();
        for area in range.all()? {
            self.charge_steps(area.cells() as usize)?;
            if area.cells() > 100_000 {
                return Err(Fault::limit("The series has too many values."));
            }
            for row in area.top..=area.bottom {
                for col in area.left..=area.right {
                    values.push(self.cell_value(range.sheet, row, col, false)?);
                }
            }
        }
        Ok(values)
    }

    fn series_name(&mut self, ser: &Element, nth: usize) -> Res<String> {
        let typed = ser.path(&["tx", "v"]).map(Element::text);
        if let Some(name) = typed {
            return Ok(name);
        }
        let mut words = Vec::new();
        for value in self.points_of(ser, &["tx"])? {
            words.push(to_text(&value)?.to_string());
        }
        let name = words.join(" ");
        Ok(if name.is_empty() {
            format!("Series{nth}")
        } else {
            name
        })
    }

    fn series_list_get(&mut self, own: &ChartPart, name: &str, args: &Args) -> Res {
        let root = self.chart_xml(&own.chart)?;
        let area = plots(&root)?;
        let count = series_count(area);
        match name {
            "count" => Ok(count.into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let found = match &index {
                    Value::Text(text) => {
                        let mut found = None;
                        for nth in 1..=count {
                            let Some(ser) = chart_plots::series_of(area, nth) else {
                                continue;
                            };
                            if self.series_name(ser, nth)?.eq_ignore_ascii_case(text) {
                                found = Some(nth);
                                break;
                            }
                        }
                        found
                    }
                    index => usize::try_from(to_long(index)?)
                        .ok()
                        .filter(|i| (1..=count).contains(i)),
                };
                let nth = found.ok_or_else(|| Fault::with(9, "The chart has no such series."))?;
                self.chart_part(own.with(Part::Series(nth)))
            }
            "newseries" => {
                self.format_chart(&own.chart, json!({"part": "series", "add": true}))?;
                self.show_legend(&own.chart)?;
                self.chart_part(own.with(Part::Series(count + 1)))
            }
            "add" => {
                let [source, by, _, _, _] = args.bind([
                    "source",
                    "rowcol",
                    "serieslabels",
                    "categorylabels",
                    "replace",
                ])?;
                let source = self.range_argument(&source)?;
                let in_columns = match by.is_missing() {
                    true => None,
                    false => Some(self.long(&by, 2)? == 2),
                };
                let plot = chart_plots::plot_with(area, 1);
                let kind = plot.map(|p| type_number(p, None)).unwrap_or(51);
                let kind = self.kind_of(kind)?.name;
                let data = self.data_of(source.sheet, &source.all()?, kind, in_columns)?;
                for (name, values) in data.series {
                    let mut keys = json!({"part": "series", "add": true});
                    keys["values"] = self.excel.book.name(source.sheet, values)?.into();
                    if let Some(name) = name {
                        keys["text"] = self.excel.book.name(source.sheet, name)?.into();
                    }
                    if let Some(categories) = data.categories {
                        keys["categories"] = self.excel.book.name(source.sheet, categories)?.into();
                    }
                    self.format_chart(&own.chart, keys)?;
                }
                self.show_legend(&own.chart)?;
                self.chart_part(own.with(Part::Series(count + 1)))
            }
            "extend" | "paste" => Err(Fault::with(
                438,
                "Set Series.Values and Series.XValues to the longer range instead.",
            )),
            _ => no_member(),
        }
    }

    fn series_get(
        &mut self,
        own: &ChartPart,
        nth: usize,
        (area, ser): (&Element, &Element),
        name: &str,
        args: &Args,
    ) -> Res {
        match name {
            "" | "name" => Ok(self.series_name(ser, nth)?.into()),
            "values" | "xvalues" => {
                let names: &[&str] = match name {
                    "values" => &["val", "yVal"],
                    _ => &["cat", "xVal"],
                };
                let mut values = self.points_of(ser, names)?;
                if values.is_empty() && name == "xvalues" {
                    // Without labels, the points have numbers.
                    let count = self.points_of(ser, &["val", "yVal"])?.len();
                    values = (1..=count).map(Value::from).collect();
                }
                Ok(Value::Array(Array::list(1, values)?.into()))
            }
            "formula" | "formulalocal" | "formular1c1" => {
                let fixed = |reference: String| match reference.rsplit_once('!') {
                    Some((sheet, address)) => match Area::parse(&address.replace('$', "")) {
                        Some(area) => format!("{sheet}!{}", absolute(area)),
                        None => reference,
                    },
                    None => reference,
                };
                let mut parts = vec![match ser.path(&["tx", "v"]) {
                    Some(typed) => format!("\"{}\"", typed.text()),
                    None => reference(ser, &["tx"]).map(fixed).unwrap_or_default(),
                }];
                for names in [&["cat", "xVal"], &["val", "yVal"]] {
                    let list = literals(ser, names);
                    parts.push(match reference(ser, names) {
                        Some(reference) => fixed(reference),
                        None if list.is_empty() => String::new(),
                        None => {
                            let mut texts = Vec::new();
                            for value in &list {
                                let text = to_text(value)?;
                                texts.push(match value {
                                    Value::Text(_) => format!("\"{}\"", &*text),
                                    _ => text.to_string(),
                                });
                            }
                            format!("{{{}}}", texts.join(","))
                        }
                    });
                }
                Ok(format!("=SERIES({},{nth})", parts.join(",")).into())
            }
            "charttype" => {
                let plot = chart_plots::plot_with(area, nth);
                Ok(Value::Long(plot.map_or(51, |p| type_number(p, Some(ser)))))
            }
            "axisgroup" => Ok(Value::Long(
                1 + i32::from(chart_plots::is_on_second(area, nth)),
            )),
            "plotorder" | "index" => Ok(nth.into()),
            "smooth" => Ok(is_on(ser, "smooth").into()),
            "hasdatalabels" => {
                let labels = ser.child("dLbls");
                Ok(labels.is_some_and(|l| !is_on(l, "delete")).into())
            }
            "datalabels" => {
                let labels = own.with(Part::Labels(nth, None));
                if args.is_empty() {
                    return self.chart_part(labels);
                }
                let [index] = args.bind(["index"])?;
                let at = self.long(&index, 1)?.max(1) as usize;
                self.chart_part(own.with(Part::Labels(nth, Some(at))))
            }
            "applydatalabels" => self.apply_labels(&own.with(Part::Labels(nth, None)), args),
            "points" => {
                let points = own.with(Part::Points(nth));
                match args.is_empty() {
                    true => self.chart_part(points),
                    false => self.chart_part_get(&points, "item", args),
                }
            }
            "trendlines" => {
                let lines = own.with(Part::Trendlines(nth));
                match args.is_empty() {
                    true => self.chart_part(lines),
                    false => self.chart_part_get(&lines, "item", args),
                }
            }
            "markerstyle" | "markersize" => marker_fact(Some(ser), name),
            "markerbackgroundcolor" | "markerforegroundcolor" => {
                let palette = self.chart_palette();
                let fill = ser.path(&["marker", "spPr", "solidFill"]);
                let color = fill.and_then(|c| palette.drawing_color(c));
                Ok(super::color_number(color.unwrap_or([255; 3])))
            }
            "haserrorbars" | "hasleaderlines" | "shadow" | "isfiltered" => Ok(Value::Bool(false)),
            "invertifnegative" => Ok(is_on(ser, "invertIfNegative").into()),
            "explosion" => Ok(Value::Long(0)),
            "gapwidth" | "overlap" => {
                self.chart_part_get(&own.with(Part::Group(nth)), name, &Args::default())
            }
            "delete" => {
                self.change_part(own, "delete", true.into())?;
                Ok(Value::Empty)
            }
            "clearformats" => Ok(Value::Empty),
            "errorbar" => Err(Fault::with(438, "Macros cannot add error bars here.")),
            "copy" | "paste" => Err(Fault::with(
                438,
                "Add a series with SeriesCollection.NewSeries instead of copying one.",
            )),
            _ => no_member(),
        }
    }

    pub(super) fn series_part_put(&mut self, own: &ChartPart, name: &str, value: Value) -> Res<()> {
        match own.part {
            Part::Labels(..) => self.labels_put(own, name, value),
            Part::Trendline(..) => self.trendline_put(own, name, value),
            Part::Group(_) => self.group_put(own, name, value),
            Part::Series(nth) | Part::Point(nth, _) => self.series_put(own, nth, name, value),
            _ => no_member(),
        }
    }

    fn series_put(&mut self, own: &ChartPart, nth: usize, name: &str, value: Value) -> Res<()> {
        let is_point = matches!(own.part, Part::Point(..));
        match name {
            "markerstyle" => {
                let number = self.long(&value, -4105)?;
                let mark = MARKS.iter().find(|m| m.0 == number);
                let mark = mark.ok_or_else(|| Fault::excel("Marks cannot be pictures here."))?;
                self.change_part(own, "marker", mark.1.into())
            }
            "markersize" => {
                let size = self.long(&value, 5)?.clamp(2, 72);
                self.change_part(own, "marker_size", size.into())
            }
            "markerbackgroundcolor" | "markerbackgroundcolorindex" => {
                let value = self.plain(value)?;
                let color = match name {
                    "markerbackgroundcolor" => super::color_text(&value)?,
                    _ => super::looks::indexed(to_long(&value)?)?,
                };
                self.change_part(own, "marker_fill", color.into())
            }
            "hasdatalabel" | "hasdatalabels" => {
                let labels = own.with(match own.part {
                    Part::Point(nth, point) => Part::Labels(nth, Some(point)),
                    _ => Part::Labels(nth, None),
                });
                match self.truth(&value, false)? {
                    true => self.apply_labels(&labels, &Args::default()).map(|_| ()),
                    false => self.change_part(&labels, "delete", true.into()),
                }
            }
            "markerforegroundcolor"
            | "markerforegroundcolorindex"
            | "explosion"
            | "shadow"
            | "invertifnegative"
            | "invertcolor"
            | "invertcolorindex"
            | "barshape"
            | "has3deffect"
            | "hasleaderlines"
            | "picturetype"
            | "pictureunit2"
            | "applypicttoend"
            | "applypicttofront"
            | "applypicttosides"
            | "isfiltered" => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ if is_point => no_member(),
            "name" => {
                let source = match &value {
                    Value::Object(_) => Some(self.source_name(&value)?),
                    _ => None,
                };
                let text = match source {
                    Some(cell) => format!("={cell}"),
                    None => {
                        let text = self.text(&value)?;
                        match text.starts_with('=') {
                            true => format!("={}", self.source_name(&text.as_str().into())?),
                            false => text,
                        }
                    }
                };
                self.change_part(own, "text", text.into())
            }
            "values" | "xvalues" => {
                let source = self.source(value)?;
                let key = if name == "values" {
                    "values"
                } else {
                    "categories"
                };
                self.change_part(own, key, source)?;
                self.show_legend(&own.chart)
            }
            "formula" | "formulalocal" | "formular1c1" => {
                let formula = self.text(&value)?;
                let wrong = || {
                    Fault::excel(
                        "The formula of a series looks like =SERIES(Data!$B$1,Data!$A$2:$A$5,Data!$B$2:$B$5,1).",
                    )
                };
                let parts = arguments(&formula)
                    .filter(|p| p.len() >= 3)
                    .ok_or_else(wrong)?;
                let mut keys = own.part.keys();
                keys["text"] = match parts[0].strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
                    Some(typed) => typed.replace("\"\"", "\"").into(),
                    None if parts[0].is_empty() => Json::Null,
                    None => format!("={}", self.source_name(&parts[0].as_str().into())?).into(),
                };
                for (key, part) in [("categories", &parts[1]), ("values", &parts[2])] {
                    keys[key] = match list_of(part) {
                        Some(list) => list,
                        None if part.is_empty() => Json::Null,
                        None => self.source_name(&part.as_str().into())?.into(),
                    };
                }
                self.format_chart(&own.chart, keys)
            }
            "smooth" => {
                let is_smooth = self.truth(&value, false)?;
                self.change_part(own, "smooth", is_smooth.into())
            }
            "axisgroup" => {
                let side = match self.long(&value, 1)? {
                    2 => "second",
                    _ => "first",
                };
                self.change_part(own, "axis", side.into())
            }
            "charttype" => {
                let number = self.long(&value, 51)?;
                self.set_series_type(own, nth, number)
            }
            "gapwidth" | "overlap" => self.group_put(&own.with(Part::Group(nth)), name, value),
            "plotorder" => {
                if self.long(&value, 1)? == nth as i32 {
                    return Ok(());
                }
                Err(Fault::with(
                    438,
                    "The order of series cannot be changed here. Add them in the order that you want.",
                ))
            }
            "haserrorbars" => {
                if self.truth(&value, false)? {
                    return Err(Fault::with(438, "Macros cannot add error bars here."));
                }
                Ok(())
            }
            _ => no_member(),
        }
    }

    fn set_series_type(&mut self, own: &ChartPart, nth: usize, number: i32) -> Res<()> {
        let root = self.chart_xml(&own.chart)?;
        let area = plots(&root)?;
        if series_count(area) == 1 {
            return self.set_chart_type(&own.chart, number);
        }
        let kind = self.kind_of(number)?;
        let plot = chart_plots::plot_with(area, nth);
        let old = plot.map_or(51, |p| type_number(p, own.part.find(&root)));
        if old == number {
            return Ok(());
        }
        if self.kind_of(old).map(|k| k.name).ok() != Some(kind.name) {
            self.change_part(own, "type", kind.name.into())?;
        }
        match kind.name {
            "line" => {
                let mark = if kind.marks { "auto" } else { "none" };
                self.change_part(own, "marker", mark.into())?;
            }
            "scatter" => {
                let mark = if kind.marks { "auto" } else { "none" };
                let mut keys = own.part.keys();
                keys["marker"] = mark.into();
                keys["smooth"] = kind.smooth.into();
                if !kind.lines {
                    keys["line"] = "none".into();
                }
                self.format_chart(&own.chart, keys)?;
                if kind.lines {
                    let line = ChartPart {
                        look: Some(super::chart_looks::Look::Line),
                        ..own.clone()
                    };
                    self.chart_part_put(&line, "visible", true.into())?;
                }
            }
            _ => {}
        }
        if !kind.is_stackable() {
            return Ok(());
        }
        // Series of one type are stacked together.
        self.change_part(
            &own.with(Part::Group(nth)),
            "stacking",
            kind.stacking.into(),
        )
    }

    /// The name of the cells that a value means: a range, or a text such as "=Data!$B$1:$B$5".
    fn source_name(&mut self, value: &Value) -> Res<String> {
        let found = match value {
            Value::Text(text) => {
                self.sheet_range(self.excel.active, text.trim_start_matches('='))?
            }
            value => value.clone(),
        };
        let range = self.range_argument(&found)?;
        let areas = range.all()?;
        let [area] = areas.as_slice() else {
            return Err(Fault::excel(
                "A series shows cells that lie next to each other.",
            ));
        };
        self.excel.book.name(range.sheet, *area)
    }

    /// Cells, or a list of values.
    fn source(&mut self, value: Value) -> Res<Json> {
        match &value {
            Value::Object(_) => return self.source_name(&value).map(Json::from),
            Value::Text(text) => {
                let inside = text.trim().trim_start_matches('=');
                if let Some(list) = list_of(inside) {
                    return Ok(list);
                }
                return self.source_name(&value).map(Json::from);
            }
            _ => {}
        }
        let list = match &value {
            Value::Array(list) => list.values().to_vec(),
            Value::Empty => return Ok(Json::Null),
            _ => vec![value],
        };
        if list.len() > MAX_VALUES {
            return Err(Fault::excel(
                "A list for a chart has at most 1000 values. Write them to cells and use their range.",
            ));
        }
        let mut items = Vec::new();
        for item in list {
            let item = self.plain(item)?;
            items.push(match &item {
                Value::Empty | Value::Null => Json::Null,
                Value::Text(text) => (**text).into(),
                Value::Error(_) => Json::Null,
                number => super::super::convert::to_double(number)?.into(),
            });
        }
        Ok(items.into())
    }

    /// Turns labels on, with what they show when the macro says so.
    fn apply_labels(&mut self, own: &ChartPart, args: &Args) -> Res {
        let [
            kind,
            legend_key,
            _,
            _,
            series,
            category,
            value,
            percent,
            size,
            separator,
        ] = args.bind([
            "type",
            "legendkey",
            "autotext",
            "hasleaderlines",
            "showseriesname",
            "showcategoryname",
            "showvalue",
            "showpercentage",
            "showbubblesize",
            "separator",
        ])?;
        let root = self.chart_xml(&own.chart)?;
        let mut shown: Vec<&str> = match self.long(&kind, 0)? {
            -4142 => {
                self.change_part(own, "delete", true.into())?;
                return Ok(Value::Empty);
            }
            3 => vec!["percent"],
            4 => vec!["category"],
            5 => vec!["category", "percent"],
            2 => vec!["value"],
            _ => match own.part.find(&root).map(shown_in).filter(|s| !s.is_empty()) {
                Some(shown) => shown,
                None => vec!["value"],
            },
        };
        for (name, wish) in [
            ("legend_key", legend_key),
            ("series", series),
            ("category", category),
            ("value", value),
            ("percent", percent),
            ("size", size),
        ] {
            if wish.is_missing() {
                continue;
            }
            shown.retain(|s| *s != name);
            if self.truth(&wish, false)? {
                shown.push(name);
            }
        }
        let mut keys = own.part.keys();
        keys["show"] = shown.into();
        if !separator.is_missing() {
            keys["separator"] = self.text(&separator)?.into();
        }
        self.format_chart(&own.chart, keys)?;
        Ok(Value::Empty)
    }

    fn labels_get(&mut self, own: &ChartPart, labels: &Element, name: &str) -> Res {
        if let Some(shown) = SHOWN.iter().find(|s| s.0 == name) {
            return Ok(is_on(labels, shown.1).into());
        }
        match name {
            "position" => {
                let place = labels.child_val("dLblPos");
                let known = PLACES.iter().find(|p| Some(p.1) == place.as_deref());
                Ok(Value::Long(known.map_or(2, |p| p.0)))
            }
            "numberformat" | "numberformatlocal" => {
                let format = labels.child("numFmt").and_then(|f| f.attr("formatCode"));
                Ok(format.unwrap_or_else(|| "General".into()).into())
            }
            "separator" => Ok(labels
                .child("separator")
                .map_or(", ".into(), |s| s.text().into())),
            "delete" => {
                self.change_part(own, "delete", true.into())?;
                Ok(Value::Empty)
            }
            "count" => {
                let Part::Labels(nth, _) = own.part else {
                    return no_member();
                };
                self.chart_part_get(&own.with(Part::Points(nth)), "count", &Args::default())
            }
            "" | "text" | "caption" => {
                let Part::Labels(nth, Some(point)) = own.part else {
                    return no_member();
                };
                let root = self.chart_xml(&own.chart)?;
                let ser = Part::Series(nth).find(&root);
                let ser = ser.ok_or_else(|| Fault::with(424, "The series was deleted."))?;
                let values = self.points_of(ser, &["val", "yVal"])?;
                let value = values.get(point - 1).cloned().unwrap_or(Value::Empty);
                Ok((*to_text(&value)?).into())
            }
            "autotext" => Ok(Value::Bool(true)),
            _ => no_member(),
        }
    }

    fn labels_put(&mut self, own: &ChartPart, name: &str, value: Value) -> Res<()> {
        if let Some(wish) = SHOWN.iter().find(|s| s.0 == name) {
            let is_wanted = self.truth(&value, false)?;
            let root = self.chart_xml(&own.chart)?;
            let mut shown = own.part.find(&root).map(shown_in).unwrap_or_default();
            shown.retain(|s| *s != wish.2);
            if is_wanted {
                shown.push(wish.2);
            }
            return self.change_part(own, "show", shown.into());
        }
        match name {
            "position" => {
                let number = self.long(&value, 2)?;
                let place = PLACES.iter().find(|p| p.0 == number);
                let place = place.ok_or_else(|| Fault::new(5))?;
                self.change_part(own, "position", place.2.into())
            }
            "numberformat" | "numberformatlocal" => {
                let format = self.text(&value)?;
                self.change_part(own, "number_format", format.into())
            }
            "numberformatlinked" => match self.truth(&value, true)? {
                true => self.change_part(own, "number_format", Json::Null),
                false => Ok(()),
            },
            "separator" => {
                let separator = match self.plain(value)? {
                    // The usual separator is a comma.
                    Value::Long(1) | Value::Integer(1) => ", ".to_owned(),
                    value => to_text(&value)?.to_string(),
                };
                self.change_part(own, "separator", separator.into())
            }
            "orientation" => {
                let turned = match self.long(&value, 0)? {
                    -4171 => 90,
                    -4170 => -90,
                    -4128 | -4105 | -4166 => 0,
                    degrees => degrees.clamp(-90, 90),
                };
                self.change_part(own, "rotation", turned.into())
            }
            "" | "text" | "caption" | "formula" => Err(Fault::with(
                438,
                "Labels show what is in the cells here. Use ShowValue, ShowCategoryName, or ShowSeriesName.",
            )),
            "autotext" | "showrange" => {
                self.excel.note(LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }

    /// The labels of all series, as the buttons of the ribbon set them.
    pub(super) fn label_all(&mut self, chart: &Thing, element: i32) -> Res<()> {
        let root = self.chart_xml(chart)?;
        let area = plots(&root)?;
        let places = [
            (202, "center"),
            (203, "inside_end"),
            (204, "inside_base"),
            (205, "outside_end"),
            (206, "left"),
            (207, "right"),
            (208, "above"),
            (209, "below"),
            (210, "best_fit"),
        ];
        for nth in 1..=series_count(area) {
            let labels = super::chart_parts::part(chart.clone(), Part::Labels(nth, None));
            if element == 200 {
                self.change_part(&labels, "delete", true.into())?;
                continue;
            }
            self.apply_labels(&labels, &Args::default())?;
            if let Some((_, place)) = places.iter().find(|p| p.0 == element) {
                self.change_part(&labels, "position", (*place).into())?;
            }
        }
        Ok(())
    }

    fn trendlines_get(&mut self, own: &ChartPart, nth: usize, name: &str, args: &Args) -> Res {
        let root = self.chart_xml(&own.chart)?;
        let ser = own.part.find(&root);
        let ser = ser.ok_or_else(|| Fault::with(424, "The series was deleted."))?;
        let count = ser.all("trendline").count();
        match name {
            "count" => Ok(count.into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let at = usize::try_from(self.long(&index, 1)?).ok();
                let at = at.filter(|i| (1..=count).contains(i));
                let at = at.ok_or_else(|| Fault::with(9, "The series has no such trendline."))?;
                self.chart_part(own.with(Part::Trendline(nth, at)))
            }
            "add" => {
                let [
                    kind,
                    order,
                    period,
                    forward,
                    backward,
                    intercept,
                    equation,
                    square,
                    title,
                ] = args.bind([
                    "type",
                    "order",
                    "period",
                    "forward",
                    "backward",
                    "intercept",
                    "displayequation",
                    "displayrsquared",
                    "name",
                ])?;
                let mut keys = json!({"part": "trendline", "series": nth, "add": true});
                keys["type"] = trend_name(self.long(&kind, -4132)?)?.into();
                for (key, value) in [("order", order), ("period", period)] {
                    if !value.is_missing() {
                        keys[key] = self.long(&value, 2)?.max(0).into();
                    }
                }
                for (key, value) in [
                    ("forward", forward),
                    ("backward", backward),
                    ("intercept", intercept),
                ] {
                    if !value.is_missing() {
                        keys[key] = self.number(&value)?.into();
                    }
                }
                for (key, value) in [("equation", equation), ("r_squared", square)] {
                    if !value.is_missing() {
                        keys[key] = self.truth(&value, false)?.into();
                    }
                }
                if !title.is_missing() {
                    keys["text"] = self.text(&title)?.into();
                }
                self.format_chart(&own.chart, keys)?;
                self.chart_part(own.with(Part::Trendline(nth, count + 1)))
            }
            _ => no_member(),
        }
    }

    pub(super) fn trend_element(&mut self, chart: &Thing, nth: usize, element: i32) -> Res<()> {
        if element == 600 {
            let root = self.chart_xml(chart)?;
            let count = Part::Series(nth)
                .find(&root)
                .map_or(0, |s| s.all("trendline").count());
            for _ in 0..count {
                let keys =
                    json!({"part": "trendline", "series": nth, "trendline": 1, "delete": true});
                self.format_chart(chart, keys)?;
            }
            return Ok(());
        }
        let mut keys = json!({"part": "trendline", "series": nth, "add": true});
        match element {
            602 => keys["type"] = "exponential".into(),
            603 => keys["forward"] = 2.into(),
            604 => (keys["type"], keys["period"]) = ("moving_average".into(), 2.into()),
            _ => {}
        }
        self.format_chart(chart, keys)
    }

    fn trendline_get(&mut self, own: &ChartPart, trend: &Element, line: usize, name: &str) -> Res {
        let number = |name: &str| trend.child(name).and_then(|c| c.number("val"));
        Ok(match name {
            "type" => {
                let kind = trend.child_val("trendlineType");
                let known = TRENDS.iter().find(|t| Some(t.1) == kind.as_deref());
                Value::Long(known.map_or(-4132, |t| t.0))
            }
            "order" => Value::Long(number("order").unwrap_or(2.0) as i32),
            "period" => Value::Long(number("period").unwrap_or(2.0) as i32),
            "forward" | "forward2" => number("forward").unwrap_or(0.0).into(),
            "backward" | "backward2" => number("backward").unwrap_or(0.0).into(),
            "intercept" => number("intercept").unwrap_or(0.0).into(),
            "interceptisauto" => number("intercept").is_none().into(),
            "displayequation" => is_on(trend, "dispEq").into(),
            "displayrsquared" => is_on(trend, "dispRSqr").into(),
            "name" => trend
                .child("name")
                .map_or_else(|| "Trendline".into(), |n| n.text().into()),
            "nameisauto" => trend.child("name").is_none().into(),
            "index" => line.into(),
            "datalabel" => {
                self.excel.note(LOOKS);
                return object(Thing::Decoration);
            }
            "delete" => {
                self.change_part(own, "delete", true.into())?;
                Value::Empty
            }
            _ => return no_member(),
        })
    }

    fn trendline_put(&mut self, own: &ChartPart, name: &str, value: Value) -> Res<()> {
        let (key, value): (&str, Json) = match name {
            "type" => ("type", trend_name(self.long(&value, -4132)?)?.into()),
            "order" => ("order", self.long(&value, 2)?.max(0).into()),
            "period" => ("period", self.long(&value, 2)?.max(0).into()),
            "forward" | "forward2" => ("forward", self.number(&value)?.into()),
            "backward" | "backward2" => ("backward", self.number(&value)?.into()),
            "intercept" => ("intercept", self.number(&value)?.into()),
            "interceptisauto" => match self.truth(&value, true)? {
                true => ("intercept", Json::Null),
                false => return Ok(()),
            },
            "displayequation" => ("equation", self.truth(&value, false)?.into()),
            "displayrsquared" => ("r_squared", self.truth(&value, false)?.into()),
            "name" => ("text", self.text(&value)?.into()),
            "nameisauto" => match self.truth(&value, true)? {
                true => ("text", Json::Null),
                false => return Ok(()),
            },
            _ => return no_member(),
        };
        self.change_part(own, key, value)
    }

    fn groups_get(&mut self, own: &ChartPart, name: &str, args: &Args) -> Res {
        let root = self.chart_xml(&own.chart)?;
        let area = plots(&root)?;
        // One series stands for each plot.
        let places = chart_plots::places(area);
        let mut groups: Vec<(usize, usize)> = Vec::new();
        for (i, (plot, _)) in places.iter().enumerate() {
            if !groups.iter().any(|g| g.0 == *plot) {
                groups.push((*plot, i + 1));
            }
        }
        groups.sort_unstable();
        match name {
            "count" => Ok(groups.len().into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let at = usize::try_from(self.long(&index, 1)? - 1).ok();
                let first = at.and_then(|i| groups.get(i)).map(|g| g.1);
                // A chart without data has a group all the same.
                let is_only = groups.is_empty() && at == Some(0);
                let first = first.or(is_only.then_some(1));
                let first = first.ok_or_else(|| Fault::with(9, "The chart has no such group."))?;
                self.chart_part(own.with(Part::Group(first)))
            }
            _ => no_member(),
        }
    }

    fn group_get(
        &mut self,
        own: &ChartPart,
        nth: usize,
        (area, plot): (&Element, &Element),
        name: &str,
        args: &Args,
    ) -> Res {
        let number = |name: &str, usual: i32| {
            let known = plot.child(name).and_then(|c| c.number("val"));
            Ok(Value::Long(known.map_or(usual, |n| n as i32)))
        };
        match name {
            "gapwidth" => number("gapWidth", 150),
            "overlap" => number("overlap", 0),
            "doughnutholesize" => number("holeSize", 50),
            "firstsliceangle" => number("firstSliceAng", 0),
            "varybycategories" => Ok(is_on(plot, "varyColors").into()),
            "axisgroup" => Ok(Value::Long(
                1 + i32::from(chart_plots::is_on_second(area, nth)),
            )),
            "hasserieslines" | "hasdroplines" | "hashilolines" | "hasupdownbars"
            | "hasradaraxislabels" | "has3dshading" => Ok(Value::Bool(false)),
            "seriescollection" | "fullseriescollection" => {
                let list = own.with(Part::SeriesList);
                match args.is_empty() {
                    true => self.chart_part(list),
                    false => self.chart_part_get(&list, "item", args),
                }
            }
            _ => no_member(),
        }
    }

    fn group_put(&mut self, own: &ChartPart, name: &str, value: Value) -> Res<()> {
        let (key, value): (&str, Json) = match name {
            "gapwidth" => ("gap", self.long(&value, 150)?.clamp(0, 500).into()),
            "overlap" => ("overlap", self.long(&value, 0)?.clamp(-100, 100).into()),
            "doughnutholesize" => ("hole", self.long(&value, 50)?.clamp(10, 90).into()),
            "firstsliceangle" => ("angle", self.long(&value, 0)?.rem_euclid(360).into()),
            "varybycategories" => ("vary_colors", self.truth(&value, false)?.into()),
            "hasserieslines"
            | "hasdroplines"
            | "hashilolines"
            | "hasupdownbars"
            | "hasradaraxislabels"
            | "has3dshading"
            | "secondplotsize"
            | "splittype"
            | "splitvalue"
            | "bubblescale"
            | "shownegativebubbles"
            | "sizerepresents" => {
                self.excel.note(LOOKS);
                return Ok(());
            }
            _ => return no_member(),
        };
        self.change_part(own, key, value)
    }
}

/// What the labels show, by the names of the operation.
fn shown_in(labels: &Element) -> Vec<&'static str> {
    let shown = SHOWN.iter().filter(|s| is_on(labels, s.1));
    shown.map(|s| s.2).collect()
}

fn trend_name(number: i32) -> Res<&'static str> {
    // xlLinearTrend and its like are the same in old macros.
    let number = if number == 9 { -4132 } else { number };
    let known = TRENDS.iter().find(|t| t.0 == number);
    known.map(|t| t.2).ok_or_else(|| Fault::new(5))
}

fn marker_fact(ser: Option<&Element>, name: &str) -> Res {
    let marker = ser.and_then(|s| s.child("marker"));
    if name == "markersize" {
        let size = marker
            .and_then(|m| m.child("size"))
            .and_then(|s| s.number("val"));
        return Ok(Value::Long(size.unwrap_or(5.0) as i32));
    }
    let symbol = marker.and_then(|m| m.child_val("symbol"));
    let known = MARKS.iter().find(|m| Some(m.1) == symbol.as_deref());
    Ok(Value::Long(known.map_or(-4105, |m| m.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_formula_of_a_series_is_split() {
        let parts = arguments("=SERIES('It''s, new'!$B$1,,{1,2.5},1)").unwrap();
        assert_eq!(parts, ["'It''s, new'!$B$1", "", "{1,2.5}", "1"]);
        assert_eq!(list_of(&parts[2]), Some(json!([1.0, 2.5])));
        assert_eq!(list_of("{\"a,b\",\"c\"}"), Some(json!(["a,b", "c"])));
        assert_eq!(list_of("Data!A1"), None);
        assert_eq!(arguments("=SUM(A1)"), None);
        assert_eq!(arguments("=é"), None);
    }
}
