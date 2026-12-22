//! Charts, written as Excel has them.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::drawing::{fill, line};
use super::formulas::Formulas;
use super::looks::font_of;
use super::styles::{Props, Styles};
use super::values::repeat;
use crate::sheets::edit::format_number;
use crate::sheets::model::Area;
use crate::sheets::older::book::Book;
use crate::sheets::older::runs::run_look;
use crate::sheets::xml::{Document, Element, escape};

const MAX_SERIES: usize = 1_000;
const MAX_POINTS: usize = 4_000;
/// Values that a chart can have in itself.
const MAX_VALUES: usize = 100_000;
/// The table that a chart has in itself.
const OWN_TABLE: &str = "local-table";

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><c:date1904 val="0"/><c:roundedCorners val="0"/>"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bar,
    Line,
    Area,
    Pie,
    Ring,
    Scatter,
    Bubble,
    Radar,
    FilledRadar,
    Stock,
}

impl Kind {
    fn read(class: &str) -> Option<Self> {
        Some(match class.rsplit(':').next()? {
            "bar" | "gantt" => Self::Bar,
            "line" => Self::Line,
            "area" => Self::Area,
            "circle" => Self::Pie,
            "ring" => Self::Ring,
            "scatter" => Self::Scatter,
            "bubble" => Self::Bubble,
            "radar" => Self::Radar,
            "filled-radar" => Self::FilledRadar,
            "stock" => Self::Stock,
            _ => return None,
        })
    }

    fn has_axes(self) -> bool {
        !matches!(self, Self::Pie | Self::Ring)
    }

    /// Whether both axes have numbers.
    fn is_plotted(self) -> bool {
        matches!(self, Self::Scatter | Self::Bubble)
    }

    fn is_line(self) -> bool {
        matches!(self, Self::Line | Self::Scatter | Self::Radar | Self::Stock)
    }
}

struct Chart<'a> {
    styles: &'a Styles,
    formulas: &'a mut Formulas,
    /// The cells of the table that the chart has in itself.
    own: HashMap<(u32, u32), String>,
    /// How the whole plot looks and is put together.
    plot: Props,
    /// Text without a look of its own.
    base: Props,
}

struct Group<'a> {
    kind: Kind,
    is_secondary: bool,
    series: Vec<(usize, &'a Element)>,
}

/// Writes the chart, or nothing when it is of a kind that is not known.
pub fn build(
    root: &Element,
    styles: &Styles,
    formulas: &mut Formulas,
    book: &mut Book,
) -> Result<Option<String>, String> {
    let props =
        |e: &Element| styles.props("chart", &e.attr("chart:style-name").unwrap_or_default());
    let class = root.attr("chart:class").unwrap_or_default();
    let (Some(kind), Some(area)) = (Kind::read(&class), root.child("plot-area")) else {
        return Ok(None);
    };
    let base = props(root);
    let mut chart = Chart {
        styles,
        formulas,
        own: own_values(root),
        plot: props(area),
        base,
    };
    if chart.plot.is("chart:three-dimensional", "true") {
        book.note("Charts with depth are flat now.");
    }
    let mut groups: Vec<Group<'_>> = Vec::new();
    for (i, series) in area.all("series").take(MAX_SERIES).enumerate() {
        let own = series.attr("chart:class").and_then(|c| Kind::read(&c));
        // Only some kinds go together in one chart.
        let is_mixed = |k: &Kind| matches!(k, Kind::Bar | Kind::Line | Kind::Area);
        let own = own
            .filter(|k| is_mixed(k) && is_mixed(&kind))
            .unwrap_or(kind);
        let is_secondary = series
            .attr("chart:attached-axis")
            .is_some_and(|a| a.starts_with("secondary"));
        let known = groups
            .iter_mut()
            .find(|g| g.kind == own && g.is_secondary == is_secondary);
        match known {
            Some(group) => group.series.push((i, series)),
            None => groups.push(Group {
                kind: own,
                is_secondary,
                series: vec![(i, series)],
            }),
        }
    }
    let mut out = String::from(HEAD);
    out.push_str("<c:chart>");
    let title = root.child("title");
    let mut words = title.map(texts).unwrap_or_default();
    let under = root.child("subtitle").map(texts).unwrap_or_default();
    if !words.is_empty() && !under.is_empty() {
        // Excel has one title, so the second one is its next line.
        words = format!("{words}\n{under}");
    }
    if let Some(title) = title.filter(|_| !words.is_empty()) {
        let look = chart.base.with(&props(title));
        out.push_str(&chart.title(&words, &look, 13.0));
    }
    let _ = write!(
        out,
        r#"<c:autoTitleDeleted val="{}"/>"#,
        u8::from(words.is_empty())
    );
    out.push_str("<c:plotArea><c:layout/>");
    let categories = area
        .all("axis")
        .find_map(|a| a.child("categories")?.attr("table:cell-range-address"));
    for group in &groups {
        chart.group(group, categories.as_deref(), area, &mut out);
    }
    if kind.has_axes() {
        chart.axes(kind, &groups, area, &mut out);
    }
    if let Some(wall) = area.child("wall") {
        let look = props(wall);
        let _ = write!(
            out,
            "<c:spPr>{}{}</c:spPr>",
            chart.fill(&look),
            line(&look, false)
        );
    }
    out.push_str("</c:plotArea>");
    if let Some(legend) = root.child("legend") {
        let place = match legend.attr("chart:legend-position").as_deref() {
            Some("top") => "t",
            Some("bottom") => "b",
            Some("start") => "l",
            Some("top-end") => "tr",
            _ => "r",
        };
        let look = chart.base.with(&props(legend));
        let _ = write!(
            out,
            r#"<c:legend><c:legendPos val="{place}"/><c:overlay val="{}"/>{}</c:legend>"#,
            u8::from(legend.flag("loext:overlay", false)),
            chart.text_look(&look, 10.0, None)
        );
    }
    let gaps = match chart.plot.get("chart:treat-empty-cells") {
        Some("use-zero") => "zero",
        Some("ignore") => "span",
        _ => "gap",
    };
    let shows_hidden = chart.plot.is("chart:include-hidden-cells", "true");
    let _ = write!(
        out,
        r#"<c:plotVisOnly val="{}"/><c:dispBlanksAs val="{gaps}"/></c:chart><c:spPr>{}{}</c:spPr></c:chartSpace>"#,
        u8::from(!shows_hidden),
        chart.fill(&chart.base),
        line(&chart.base, false)
    );
    // Nothing goes into the new workbook that cannot be read there.
    Document::parse(&out).map_err(|e| format!("A chart cannot be written. {e}"))?;
    Ok(Some(out))
}

fn texts(e: &Element) -> String {
    let lines: Vec<String> = e.all("p").map(Element::text).collect();
    lines.join("\n")
}

/// The values that a chart has in itself when it shows no cells.
fn own_values(root: &Element) -> HashMap<(u32, u32), String> {
    let mut out = HashMap::new();
    let table = root
        .all("table")
        .find(|t| t.attr("table:name").as_deref() == Some(OWN_TABLE));
    let Some(table) = table else { return out };
    let mut row = 0;
    for part in table.elements() {
        let rows: Vec<&Element> = match part.local() {
            "table-row" => vec![part],
            "table-header-rows" | "table-rows" => part.all("table-row").collect(),
            _ => continue,
        };
        for cells in rows {
            let mut col = 0;
            for cell in cells.all("table-cell") {
                if out.len() >= MAX_VALUES {
                    return out;
                }
                let value = cell.attr("office:value").unwrap_or_else(|| texts(cell));
                if !value.is_empty() {
                    out.insert((row, col), value);
                }
                col += repeat(cell, "table:number-columns-repeated").min(MAX_VALUES as u32);
            }
            row += repeat(cells, "table:number-rows-repeated").min(MAX_VALUES as u32);
        }
    }
    out
}

fn value(name: &str, value: impl std::fmt::Display) -> String {
    format!(r#"<c:{name} val="{value}"/>"#)
}

impl Chart<'_> {
    fn props(&self, e: &Element) -> Props {
        self.styles
            .props("chart", &e.attr("chart:style-name").unwrap_or_default())
    }

    fn fill(&self, look: &Props) -> String {
        fill(look, self.styles).unwrap_or_else(|| "<a:noFill/>".into())
    }

    /// How the text of a part looks, for a part that Excel fills in itself.
    fn text_look(&self, look: &Props, usual: f64, turn: Option<f64>) -> String {
        let mut font = font_of(look, self.styles);
        font.size = look.points("fo:font-size").unwrap_or(usual);
        let turn = turn.map(|t| {
            // Excel counts clockwise, and up to a quarter either way.
            let t = if t > 180.0 { 360.0 - t } else { -t };
            format!(
                r#" rot="{:.0}" vert="horz""#,
                t.clamp(-90.0, 90.0) * 60_000.0
            )
        });
        format!(
            r#"<c:txPr><a:bodyPr{}/><a:lstStyle/><a:p><a:pPr>{}</a:pPr><a:endParaRPr lang="en-US"/></a:p></c:txPr>"#,
            turn.unwrap_or_default(),
            run_look("a:defRPr", &font, &[]).replace(r#" lang="en-US""#, "")
        )
    }

    fn title(&self, words: &str, look: &Props, usual: f64) -> String {
        let mut font = font_of(look, self.styles);
        font.size = look.points("fo:font-size").unwrap_or(usual);
        let run = run_look("a:rPr", &font, &[]);
        let turn = look.number("style:rotation-angle").filter(|t| *t != 0.0);
        let turn = turn.map(|t| {
            let t = if t > 180.0 { 360.0 - t } else { -t };
            format!(
                r#" rot="{:.0}" vert="horz""#,
                t.clamp(-90.0, 90.0) * 60_000.0
            )
        });
        let mut out = format!(
            r#"<c:title><c:tx><c:rich><a:bodyPr{}/><a:lstStyle/>"#,
            turn.unwrap_or_default()
        );
        for line in words.split('\n') {
            let _ = write!(
                out,
                "<a:p><a:r>{run}<a:t>{}</a:t></a:r></a:p>",
                escape(line)
            );
        }
        out.push_str(r#"</c:rich></c:tx><c:overlay val="0"/></c:title>"#);
        out
    }

    /// Cells as a chart refers to them, or the values themselves when only the chart has them.
    fn data(&mut self, address: &str, is_number: bool) -> Option<String> {
        let kind = if is_number { "num" } else { "str" };
        let Some(own) = address.strip_prefix(OWN_TABLE) else {
            let cells = self.formulas.ranges(address)?;
            let cells = if cells.contains(',') {
                format!("({cells})")
            } else {
                cells
            };
            return Some(format!(
                "<c:{kind}Ref><c:f>{}</c:f></c:{kind}Ref>",
                escape(&cells)
            ));
        };
        let own = own.replace(['$', '.'], "").replace(OWN_TABLE, "");
        let area = Area::parse(&own)?;
        if area.cells() > MAX_VALUES as u64 {
            return None;
        }
        let mut points = String::new();
        let mut count = 0;
        for row in area.top..=area.bottom {
            for col in area.left..=area.right {
                if let Some(text) = self.own.get(&(row, col)) {
                    let text = match text.parse::<f64>() {
                        Ok(v) if v.is_finite() && is_number => format_number(v),
                        _ if is_number => String::new(),
                        _ => text.clone(),
                    };
                    if !text.is_empty() {
                        let _ = write!(
                            points,
                            r#"<c:pt idx="{count}"><c:v>{}</c:v></c:pt>"#,
                            escape(&text)
                        );
                    }
                }
                count += 1;
            }
        }
        let code = if is_number {
            "<c:formatCode>General</c:formatCode>"
        } else {
            ""
        };
        Some(format!(
            r#"<c:{kind}Lit>{code}<c:ptCount val="{count}"/>{points}</c:{kind}Lit>"#
        ))
    }

    fn group(
        &mut self,
        group: &Group<'_>,
        categories: Option<&str>,
        area: &Element,
        out: &mut String,
    ) {
        let kind = group.kind;
        let is_percent = self.plot.is("chart:percentage", "true");
        let is_stacked = self.plot.is("chart:stacked", "true");
        let grouping = match (is_percent, is_stacked, kind) {
            (true, _, _) => "percentStacked",
            (_, true, _) => "stacked",
            (_, _, Kind::Bar) => "clustered",
            _ => "standard",
        };
        let tag = match kind {
            Kind::Bar => "barChart",
            Kind::Line => "lineChart",
            Kind::Area => "areaChart",
            Kind::Pie => "pieChart",
            Kind::Ring => "doughnutChart",
            Kind::Scatter => "scatterChart",
            Kind::Bubble => "bubbleChart",
            Kind::Radar | Kind::FilledRadar => "radarChart",
            Kind::Stock => "stockChart",
        };
        let _ = write!(out, "<c:{tag}>");
        match kind {
            Kind::Bar => {
                let is_flat = self.plot.is("chart:vertical", "true");
                out.push_str(&value("barDir", if is_flat { "bar" } else { "col" }));
                out.push_str(&value("grouping", grouping));
            }
            Kind::Line | Kind::Area => out.push_str(&value("grouping", grouping)),
            Kind::Scatter => out.push_str(&value("scatterStyle", "lineMarker")),
            Kind::Radar => out.push_str(&value("radarStyle", "marker")),
            Kind::FilledRadar => out.push_str(&value("radarStyle", "filled")),
            _ => {}
        }
        if kind != Kind::Stock {
            out.push_str(&value("varyColors", u8::from(!kind.has_axes())));
        }
        let mut series = group.series.clone();
        if kind == Kind::Stock && series.len() >= 3 {
            // The lowest value comes before the highest one here, and after it in Excel.
            let first = series.len().min(4) - 3;
            series.swap(first, first + 1);
            series.truncate(4);
        }
        let shared = series.iter().find_map(|(_, s)| {
            let domains: Vec<String> = s
                .all("domain")
                .filter_map(|d| d.attr("table:cell-range-address"))
                .collect();
            (!domains.is_empty()).then_some(domains)
        });
        for (order, (index, series)) in series.into_iter().enumerate() {
            let index = if kind == Kind::Stock { order } else { index };
            self.series(kind, index, series, categories, shared.as_deref(), out);
        }
        let axis = area.all("axis").find(|a| {
            a.attr("chart:dimension").as_deref() == Some("y")
                && a.attr("chart:name")
                    .is_some_and(|n| n.starts_with("secondary"))
                    == group.is_secondary
        });
        let own = axis.map(|a| self.props(a)).unwrap_or_default();
        match kind {
            Kind::Bar => {
                let count = |name: &str| own.number(name).or_else(|| self.plot.number(name));
                let gap = count("chart:gap-width").unwrap_or(100.0).clamp(0.0, 500.0);
                let usual = if is_percent || is_stacked { 100.0 } else { 0.0 };
                let overlap = count("chart:overlap").unwrap_or(usual).clamp(-100.0, 100.0);
                out.push_str(&value("gapWidth", gap.round()));
                out.push_str(&value("overlap", overlap.round()));
            }
            Kind::Line => out.push_str(&value("marker", 1)),
            Kind::Pie | Kind::Ring => {
                // Slices start at three o'clock and go left, unless the file says otherwise.
                let start = self.plot.number("chart:angle-offset").unwrap_or(90.0);
                let start = (90.0 - start).rem_euclid(360.0);
                out.push_str(&value("firstSliceAng", start.round()));
                if kind == Kind::Ring {
                    out.push_str(&value("holeSize", 50));
                }
            }
            Kind::Bubble => out.push_str(&value("bubbleScale", 100)),
            Kind::Stock => {
                out.push_str("<c:hiLowLines/>");
                if group.series.len() >= 4 {
                    out.push_str(r#"<c:upDownBars><c:gapWidth val="150"/><c:upBars/><c:downBars/></c:upDownBars>"#);
                }
            }
            _ => {}
        }
        if kind.has_axes() {
            let first = if group.is_secondary { 3 } else { 1 };
            out.push_str(&value("axId", 111_111_110 + first));
            out.push_str(&value("axId", 111_111_111 + first));
        }
        let _ = write!(out, "</c:{tag}>");
    }

    fn series(
        &mut self,
        kind: Kind,
        index: usize,
        e: &Element,
        categories: Option<&str>,
        shared: Option<&[String]>,
        out: &mut String,
    ) {
        let look = self.plot.with(&self.props(e));
        let _ = write!(
            out,
            r#"<c:ser><c:idx val="{index}"/><c:order val="{index}"/>"#
        );
        if let Some(name) = e
            .attr("chart:label-cell-address")
            .and_then(|a| self.data(&a, false))
        {
            // The name of a series is one text, which a chart can only have without a place.
            if let Some(text) = name.strip_prefix("<c:strLit>") {
                let text = text
                    .split_once("<c:v>")
                    .and_then(|t| t.1.split_once("</c:v>"));
                if let Some((text, _)) = text {
                    let _ = write!(out, "<c:tx><c:v>{text}</c:v></c:tx>");
                }
            } else {
                let _ = write!(out, "<c:tx>{name}</c:tx>");
            }
        }
        out.push_str(&self.surface(kind, &look));
        if kind == Kind::Bar {
            out.push_str(&value("invertIfNegative", 0));
        }
        if kind.is_line() {
            out.push_str(&self.marker(kind, &look));
        }
        let mut place = 0u32;
        for point in e.all("data-point").take(MAX_POINTS) {
            let count = repeat(point, "chart:repeated").min(MAX_POINTS as u32);
            if point.attr("chart:style-name").is_some() && count == 1 {
                let own = look.with(&self.props(point));
                let _ = write!(out, r#"<c:dPt><c:idx val="{place}"/>"#);
                if kind == Kind::Bar {
                    out.push_str(&value("invertIfNegative", 0));
                }
                if kind.is_line() {
                    out.push_str(&self.marker(kind, &own));
                }
                out.push_str(&value("bubble3D", 0));
                if let Some(share) = own.number("chart:pie-offset").filter(|s| *s > 0.0) {
                    out.push_str(&value("explosion", share.min(400.0).round()));
                }
                out.push_str(&self.surface(kind, &own));
                out.push_str("</c:dPt>");
            }
            place = place.saturating_add(count);
        }
        out.push_str(&self.labels(kind, &look));
        if kind.has_axes() && !matches!(kind, Kind::Radar | Kind::FilledRadar | Kind::Stock) {
            for curve in e.all("regression-curve").take(8) {
                out.push_str(&self.trend(curve));
            }
            for bar in e.all("error-indicator").take(2) {
                if let Some(bar) = self.errors(kind, bar) {
                    out.push_str(&bar);
                }
            }
        }
        let values = e.attr("chart:values-cell-range-address");
        let own: Vec<String> = e
            .all("domain")
            .filter_map(|d| d.attr("table:cell-range-address"))
            .collect();
        let domains = if own.is_empty() {
            shared.unwrap_or_default()
        } else {
            &own
        };
        if kind.is_plotted() {
            // The size of a bubble is its value, and its height comes before its place across.
            let (x, y, size) = if kind == Kind::Bubble {
                (domains.get(1), domains.first().cloned(), values)
            } else {
                (domains.first(), values, None)
            };
            if let Some(x) = x.and_then(|x| self.data(x, true)) {
                let _ = write!(out, "<c:xVal>{x}</c:xVal>");
            }
            if let Some(y) = y.and_then(|y| self.data(&y, true)) {
                let _ = write!(out, "<c:yVal>{y}</c:yVal>");
            }
            if let Some(size) = size.and_then(|s| self.data(&s, true)) {
                let _ = write!(out, "<c:bubbleSize>{size}</c:bubbleSize>");
            }
        } else {
            if let Some(categories) = categories.and_then(|c| self.data(c, false)) {
                let _ = write!(out, "<c:cat>{categories}</c:cat>");
            }
            if let Some(values) = values.and_then(|v| self.data(&v, true)) {
                let _ = write!(out, "<c:val>{values}</c:val>");
            }
        }
        if matches!(kind, Kind::Line | Kind::Scatter) {
            let is_smooth = look
                .get("chart:interpolation")
                .is_some_and(|i| i.contains("spline"));
            out.push_str(&value("smooth", u8::from(is_smooth)));
        }
        out.push_str("</c:ser>");
    }

    fn surface(&self, kind: Kind, look: &Props) -> String {
        if kind.is_line() {
            // A chart without lines can still say how its lines would look.
            let has_none =
                kind == Kind::Stock || kind == Kind::Scatter && look.is("chart:lines", "false");
            let own = if has_none {
                r#"<a:ln w="28575"><a:noFill/></a:ln>"#.to_owned()
            } else {
                line(look, true)
            };
            return format!("<c:spPr>{own}</c:spPr>");
        }
        let own = fill(look, self.styles).unwrap_or_default();
        format!("<c:spPr>{own}{}</c:spPr>", line(look, false))
    }

    fn marker(&self, kind: Kind, look: &Props) -> String {
        let name = match (look.get("chart:symbol-type"), look.get("chart:symbol-name")) {
            _ if kind == Kind::Stock => "none",
            (Some("named-symbol"), Some(name)) => match name {
                "square" => "square",
                "diamond" => "diamond",
                "arrow-up" | "arrow-down" | "arrow-left" | "arrow-right" => "triangle",
                "x" => "x",
                "plus" => "plus",
                "asterisk" => "star",
                "horizontal-bar" => "dash",
                _ => "circle",
            },
            (Some("automatic" | "image"), _) => "circle",
            _ => "none",
        };
        if name == "none" {
            return r#"<c:marker><c:symbol val="none"/></c:marker>"#.into();
        }
        let size = look
            .points("chart:symbol-width")
            .unwrap_or(7.0)
            .clamp(2.0, 72.0);
        let color = fill(look, self.styles)
            .filter(|f| f != "<a:noFill/>")
            .unwrap_or_default();
        format!(
            r#"<c:marker><c:symbol val="{name}"/><c:size val="{size:.0}"/><c:spPr>{color}<a:ln><a:noFill/></a:ln></c:spPr></c:marker>"#
        )
    }

    fn labels(&self, kind: Kind, look: &Props) -> String {
        let number = look.get("chart:data-label-number").unwrap_or("none");
        let shows = [
            ("showLegendKey", look.is("chart:data-label-symbol", "true")),
            (
                "showVal",
                matches!(number, "value" | "value-and-percentage"),
            ),
            ("showCatName", look.is("chart:data-label-text", "true")),
            (
                "showSerName",
                look.is("loext:data-label-series", "true")
                    || look.is("chart:data-label-series", "true"),
            ),
            (
                "showPercent",
                matches!(number, "percentage" | "value-and-percentage"),
            ),
            ("showBubbleSize", false),
        ];
        if !shows.iter().any(|s| s.1) {
            return String::new();
        }
        let mut out = String::from("<c:dLbls>");
        let code = look
            .get("style:data-style-name")
            .and_then(|n| self.styles.number_code(n));
        if let Some(code) = code {
            let _ = write!(
                out,
                r#"<c:numFmt formatCode="{}" sourceLinked="0"/>"#,
                escape(&code)
            );
        }
        out.push_str("<c:spPr><a:noFill/><a:ln><a:noFill/></a:ln></c:spPr>");
        out.push_str(&self.text_look(&self.base.with(look), 10.0, None));
        // Each kind only has some of the places.
        let place = match (look.get("chart:label-position"), kind) {
            (Some("center"), _) => Some("ctr"),
            (Some("outside"), Kind::Bar | Kind::Pie) => Some("outEnd"),
            (Some("inside"), Kind::Bar | Kind::Pie) => Some("inEnd"),
            (Some("near-origin"), Kind::Bar) => Some("inBase"),
            (Some("top"), Kind::Line | Kind::Scatter | Kind::Bubble) => Some("t"),
            (Some("bottom"), Kind::Line | Kind::Scatter | Kind::Bubble) => Some("b"),
            (Some("left"), Kind::Line | Kind::Scatter | Kind::Bubble) => Some("l"),
            (Some("right"), Kind::Line | Kind::Scatter | Kind::Bubble) => Some("r"),
            _ => None,
        };
        let is_stacked = look.is("chart:stacked", "true") || look.is("chart:percentage", "true");
        let has_places = !matches!(
            kind,
            Kind::Area | Kind::Ring | Kind::Radar | Kind::FilledRadar | Kind::Stock
        );
        if let Some(place) = place.filter(|p| has_places && !(is_stacked && *p == "outEnd")) {
            out.push_str(&value("dLblPos", place));
        }
        for (name, is_on) in shows {
            out.push_str(&value(name, u8::from(is_on)));
        }
        if let Some(mark) = look.get("label-separator").filter(|m| !m.is_empty()) {
            let _ = write!(out, "<c:separator>{}</c:separator>", escape(mark));
        }
        out.push_str("</c:dLbls>");
        out
    }

    fn trend(&self, e: &Element) -> String {
        let look = self.props(e);
        let kind = match look.get("chart:regression-type") {
            Some("logarithmic") => "log",
            Some("exponential") => "exp",
            Some("power") => "power",
            Some("polynomial") => "poly",
            Some("moving-average") => "movingAvg",
            _ => "linear",
        };
        let mut out = String::from("<c:trendline>");
        if let Some(name) = look.get("chart:regression-name").filter(|n| !n.is_empty()) {
            let _ = write!(out, "<c:name>{}</c:name>", escape(name));
        }
        let _ = write!(out, "<c:spPr>{}</c:spPr>", line(&look, true));
        out.push_str(&value("trendlineType", kind));
        if kind == "poly" {
            let degree = look.number("chart:regression-max-degree").unwrap_or(2.0);
            out.push_str(&value("order", degree.clamp(2.0, 6.0).round()));
        }
        if kind == "movingAvg" {
            let period = look.number("chart:regression-period").unwrap_or(2.0);
            out.push_str(&value("period", period.clamp(2.0, 255.0).round()));
        }
        for (name, property) in [
            ("forward", "chart:regression-extrapolate-forward"),
            ("backward", "chart:regression-extrapolate-backward"),
        ] {
            if let Some(length) = look.number(property).filter(|l| *l > 0.0) {
                out.push_str(&value(name, length));
            }
        }
        if look.is("chart:regression-force-intercept", "true") {
            let place = look
                .number("chart:regression-intercept-value")
                .unwrap_or(0.0);
            out.push_str(&value("intercept", place));
        }
        let equation = e.child("equation");
        let shows = |name: &str, usual: bool| {
            u8::from(equation.is_some_and(|q| q.flag(&format!("chart:{name}"), usual)))
        };
        out.push_str(&value("dispRSqr", shows("display-r-square", false)));
        out.push_str(&value("dispEq", shows("display-equation", true)));
        out.push_str("</c:trendline>");
        out
    }

    /// The bars that show how far a value may be off.
    fn errors(&mut self, kind: Kind, e: &Element) -> Option<String> {
        let look = self.props(e);
        let is_across = e.attr("chart:dimension").as_deref() == Some("x");
        if is_across && !kind.is_plotted() {
            return None;
        }
        let mut out = String::from("<c:errBars>");
        if kind.is_plotted() {
            out.push_str(&value("errDir", if is_across { "x" } else { "y" }));
        }
        let shows = |name: &str| look.is(&format!("chart:error-{name}-indicator"), "true");
        out.push_str(&value(
            "errBarType",
            match (shows("upper"), shows("lower")) {
                (true, true) => "both",
                (true, false) => "plus",
                (false, true) => "minus",
                _ => return None,
            },
        ));
        let number = |name: &str| look.number(&format!("chart:error-{name}"));
        let (kind, length) = match look.get("chart:error-category")? {
            "percentage" => ("percentage", number("percentage")),
            "standard-deviation" => ("stdDev", Some(1.0)),
            "standard-error" => ("stdErr", None),
            "constant" => (
                "fixedVal",
                number("upper-limit").or_else(|| number("lower-limit")),
            ),
            "cell-range" => ("cust", None),
            _ => return None,
        };
        out.push_str(&value("errValType", kind));
        out.push_str(&value("noEndCap", 0));
        if kind == "cust" {
            for (name, property) in [("plus", "upper"), ("minus", "lower")] {
                let range = look
                    .get(&format!("chart:error-{property}-range"))
                    .map(str::to_owned);
                if let Some(data) = range.and_then(|r| self.data(&r, true)) {
                    let _ = write!(out, "<c:{name}>{data}</c:{name}>");
                }
            }
        }
        if let Some(length) = length {
            out.push_str(&value("val", length));
        }
        let _ = write!(out, "<c:spPr>{}</c:spPr></c:errBars>", line(&look, true));
        Some(out)
    }

    fn axes(&mut self, kind: Kind, groups: &[Group<'_>], area: &Element, out: &mut String) {
        let is_flat = kind == Kind::Bar && self.plot.is("chart:vertical", "true");
        for is_secondary in [false, true] {
            if !groups.iter().any(|g| g.is_secondary == is_secondary) {
                continue;
            }
            let find = |dimension: &str| {
                area.all("axis").find(|a| {
                    a.attr("chart:dimension").as_deref() == Some(dimension)
                        && a.attr("chart:name")
                            .is_some_and(|n| n.starts_with("secondary"))
                            == is_secondary
                })
            };
            let first = 111_111_111 + 2 * usize::from(is_secondary);
            let places = match (is_flat, is_secondary) {
                (true, false) => ("l", "b"),
                (true, true) => ("r", "t"),
                (false, false) => ("b", "l"),
                (false, true) => ("t", "r"),
            };
            let is_plotted = kind.is_plotted();
            for (tag, id, cross, place, axis) in [
                (
                    if is_plotted { "valAx" } else { "catAx" },
                    first,
                    first + 1,
                    places.0,
                    find("x"),
                ),
                ("valAx", first + 1, first, places.1, find("y")),
            ] {
                let is_numbers = tag == "valAx";
                let end = match (is_numbers, kind) {
                    (false, _) => {
                        r#"<c:auto val="1"/><c:lblAlgn val="ctr"/><c:lblOffset val="100"/><c:noMultiLvlLbl val="0"/>"#
                    }
                    (true, Kind::Scatter | Kind::Bubble | Kind::Area) => {
                        r#"<c:crossBetween val="midCat"/>"#
                    }
                    _ => r#"<c:crossBetween val="between"/>"#,
                };
                let _ = write!(out, r#"<c:{tag}><c:axId val="{id}"/>"#);
                self.axis(axis, is_numbers, is_secondary, place, cross, out);
                if is_numbers {
                    out.push_str(end);
                    let step = axis.and_then(|a| self.props(a).number("chart:interval-major"));
                    if let Some(step) = step.filter(|s| *s > 0.0) {
                        out.push_str(&value("majorUnit", step));
                    }
                } else {
                    out.push_str(end);
                }
                let _ = write!(out, "</c:{tag}>");
            }
        }
    }

    /// The parts that all axes have, in the order that files need.
    fn axis(
        &self,
        axis: Option<&Element>,
        is_numbers: bool,
        is_secondary: bool,
        place: &str,
        cross: usize,
        out: &mut String,
    ) {
        let look = axis
            .map(|a| self.base.with(&self.props(a)))
            .unwrap_or_default();
        out.push_str("<c:scaling>");
        if look.is("chart:logarithmic", "true") {
            out.push_str(&value("logBase", 10));
        }
        let is_back = look.is("chart:reverse-direction", "true");
        out.push_str(&value(
            "orientation",
            if is_back { "maxMin" } else { "minMax" },
        ));
        for (name, property) in [("max", "chart:maximum"), ("min", "chart:minimum")] {
            if let Some(end) = look.number(property).filter(|_| is_numbers) {
                out.push_str(&value(name, end));
            }
        }
        out.push_str("</c:scaling>");
        let is_shown = axis.is_some() && !look.is("chart:visible", "false");
        out.push_str(&value("delete", u8::from(!is_shown)));
        out.push_str(&value("axPos", place));
        for grid in axis.into_iter().flat_map(|a| a.all("grid")).take(2) {
            let tag = if grid.attr("chart:class").as_deref() == Some("minor") {
                "minorGridlines"
            } else {
                "majorGridlines"
            };
            let _ = write!(
                out,
                "<c:{tag}><c:spPr>{}</c:spPr></c:{tag}>",
                line(&self.props(grid), true)
            );
        }
        if let Some(title) = axis.and_then(|a| a.child("title")) {
            let words = texts(title);
            if !words.is_empty() {
                out.push_str(&self.title(&words, &self.base.with(&self.props(title)), 9.0));
            }
        }
        let code = look
            .get("style:data-style-name")
            .and_then(|n| self.styles.number_code(n));
        let is_linked = look.is("chart:link-data-style-to-source", "true") || code.is_none();
        let _ = write!(
            out,
            r#"<c:numFmt formatCode="{}" sourceLinked="{}"/>"#,
            escape(code.as_deref().unwrap_or("General")),
            u8::from(is_linked)
        );
        for (name, property) in [("majorTickMark", "major"), ("minorTickMark", "minor")] {
            let on = |side: &str| look.is(&format!("chart:tick-marks-{property}-{side}"), "true");
            let mark = match (on("inner"), on("outer")) {
                (true, true) => "cross",
                (true, false) => "in",
                (false, true) => "out",
                _ => "none",
            };
            out.push_str(&value(name, mark));
        }
        let labels = if look.is("chart:display-label", "false") {
            "none"
        } else {
            match look.get("chart:axis-label-position") {
                Some("outside-start") => "low",
                Some("outside-end") => "high",
                _ => "nextTo",
            }
        };
        out.push_str(&value("tickLblPos", labels));
        let _ = write!(out, "<c:spPr>{}</c:spPr>", line(&look, true));
        let turn = look.number("style:rotation-angle").filter(|t| *t != 0.0);
        out.push_str(&self.text_look(&look, 10.0, turn));
        out.push_str(&value("crossAx", cross));
        let crosses = match look.get("chart:axis-position") {
            Some("start") => "min",
            Some("end") => "max",
            _ if is_secondary && is_numbers => "max",
            _ => "autoZero",
        };
        out.push_str(&value("crosses", crosses));
    }
}
