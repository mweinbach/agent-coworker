//! Charts: adding them with a workbook PowerPoint can open, and changing their data.

use serde_json::{Value, json};

use super::pages::part_with;
use super::shapes::{BEFORE_FILL, BEFORE_LINE, FILLS, frame};
use super::{Args, Editor, Named};
use crate::render::Rect;
use crate::slides::chart::{Chart, Kind};
use crate::slides::package::Package;
use crate::slides::xml::{Element, Node, escape, snippet};

const MAX_SERIES: usize = 100;
const MAX_POINTS: usize = 10_000;

const CHART_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
const WORKBOOK_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const CHART_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";

const KINDS: [&str; 7] = [
    "column", "bar", "line", "area", "pie", "doughnut", "scatter",
];
const LEGENDS: [&str; 5] = ["none", "bottom", "right", "top", "left"];

#[derive(Debug, Clone)]
struct NewSeries {
    name: String,
    values: Vec<Option<f64>>,
    xs: Option<Vec<f64>>,
    color: Option<Element>,
}

#[derive(Debug, Clone, Default)]
struct Data {
    categories: Vec<String>,
    /// The categories as numbers or dates, with their format.
    numbers: Option<(Vec<Option<f64>>, String)>,
    /// Whether dates count from 1904.
    from_1904: bool,
    series: Vec<NewSeries>,
}

fn read_series(list: &[Value]) -> Result<Vec<NewSeries>, String> {
    if list.is_empty() || list.len() > MAX_SERIES {
        return Err(format!("A chart needs 1 to {MAX_SERIES} series."));
    }
    let mut out = Vec::new();
    for (i, value) in list.iter().enumerate() {
        let args = Args::of(value, "Each series")?;
        let name = args
            .text("name")?
            .map_or_else(|| format!("Series {}", i + 1), str::to_owned);
        let numbers = |key: &str| -> Result<Option<Vec<Option<f64>>>, String> {
            let Some(list) = args.list(key)? else {
                return Ok(None);
            };
            if list.len() > MAX_POINTS {
                return Err(format!("A series can have at most {MAX_POINTS} values."));
            }
            list.iter()
                .map(|v| match v {
                    Value::Null => Ok(None),
                    v => v
                        .as_f64()
                        .filter(|n| n.is_finite())
                        .map(Some)
                        .ok_or_else(|| format!("'{key}' of series '{name}' must hold numbers.")),
                })
                .collect::<Result<_, _>>()
                .map(Some)
        };
        let values =
            numbers("values")?.ok_or_else(|| format!("Series '{name}' needs 'values'."))?;
        let xs = numbers("x")?
            .map(|xs| {
                xs.into_iter()
                    .collect::<Option<Vec<f64>>>()
                    .filter(|xs| xs.len() == values.len())
                    .ok_or_else(|| format!("'x' and 'values' of series '{name}' must match."))
            })
            .transpose()?;
        out.push(NewSeries {
            values,
            xs,
            color: args.color("color")?,
            name: name.clone(),
        });
        args.finish()?;
    }
    Ok(out)
}

fn read_categories(list: &[Value]) -> Result<Vec<String>, String> {
    if list.len() > MAX_POINTS {
        return Err(format!("A chart can have at most {MAX_POINTS} categories."));
    }
    list.iter()
        .map(|v| match v {
            Value::String(text) => Ok(text.clone()),
            Value::Number(n) => Ok(n.to_string()),
            _ => Err("'categories' must hold text or numbers.".into()),
        })
        .collect()
}

/// A column's letters, counting from 0.
fn letters(mut column: usize) -> String {
    let mut out = Vec::new();
    loop {
        out.push(b'A' + (column % 26) as u8);
        if column < 26 {
            break;
        }
        column = column / 26 - 1;
    }
    out.iter().rev().map(|b| *b as char).collect()
}

/// Where each series sits on the sheet.
struct Sheet {
    /// Column of each series' x values or categories.
    first: Vec<usize>,
    values: Vec<usize>,
}

impl Sheet {
    /// Series share the first column unless each has its own x values.
    fn of(data: &Data) -> Self {
        let shared = data.series.windows(2).all(|pair| pair[0].xs == pair[1].xs);
        let count = data.series.len();
        if shared {
            Self {
                first: vec![0; count],
                values: (1..=count).collect(),
            }
        } else {
            Self {
                first: (0..count).map(|i| i * 2).collect(),
                values: (0..count).map(|i| i * 2 + 1).collect(),
            }
        }
    }
}

fn range(column: usize, count: usize) -> String {
    let name = letters(column);
    format!("Sheet1!${name}$2:${name}${}", count.max(1) + 1)
}

/// The small workbook PowerPoint opens for "Edit Data".
fn workbook(data: &Data) -> Result<Vec<u8>, String> {
    let sheet = Sheet::of(data);
    let mut rows: Vec<Vec<(usize, String)>> = vec![Vec::new()];
    let mut put = |row: usize, column: usize, cell: String| {
        if rows.len() <= row {
            rows.resize_with(row + 1, Vec::new);
        }
        if !rows[row].iter().any(|(c, _)| *c == column) {
            rows[row].push((column, cell));
        }
    };
    let text = |at: &str, text: &str| {
        format!(
            r#"<c r="{at}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
            escape(text)
        )
    };
    let number = |at: &str, n: f64| format!(r#"<c r="{at}"><v>{n}</v></c>"#);
    for (i, series) in data.series.iter().enumerate() {
        let (first, column) = (sheet.first[i], sheet.values[i]);
        let at = |column: usize, row: usize| format!("{}{}", letters(column), row + 1);
        put(0, column, text(&at(column, 0), &series.name));
        match &series.xs {
            Some(xs) => {
                put(0, first, text(&at(first, 0), "X"));
                for (n, x) in xs.iter().enumerate() {
                    put(n + 1, first, number(&at(first, n + 1), *x));
                }
            }
            None => {
                for (n, name) in data.categories.iter().enumerate() {
                    let at = at(first, n + 1);
                    let cell = match &data.numbers {
                        None => text(&at, name),
                        Some((numbers, _)) => match numbers.get(n).copied().flatten() {
                            Some(v) => format!(r#"<c r="{at}" s="1"><v>{v}</v></c>"#),
                            None => continue,
                        },
                    };
                    put(n + 1, first, cell);
                }
            }
        }
        for (n, value) in series.values.iter().enumerate() {
            if let Some(value) = value {
                put(n + 1, column, number(&at(column, n + 1), *value));
            }
        }
    }
    let mut body = String::new();
    for (i, mut cells) in rows.into_iter().enumerate() {
        cells.sort_by_key(|(column, _)| *column);
        body.push_str(&format!(r#"<row r="{}">"#, i + 1));
        for (_, cell) in cells {
            body.push_str(&cell);
        }
        body.push_str("</row>");
    }
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let mut package = Package::empty()?;
    part_with(
        &mut package,
        "xl/workbook.xml",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
        &format!(
            r#"<workbook xmlns="{main}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><workbookPr date1904="{}"/><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            u8::from(data.from_1904)
        ),
    )?;
    part_with(
        &mut package,
        "xl/worksheets/sheet1.xml",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml",
        &format!(r#"<worksheet xmlns="{main}"><sheetData>{body}</sheetData></worksheet>"#),
    )?;
    package.relate("", "officeDocument", "xl/workbook.xml")?;
    package.relate("xl/workbook.xml", "worksheet", "xl/worksheets/sheet1.xml")?;
    if let Some((_, format)) = &data.numbers {
        part_with(
            &mut package,
            "xl/styles.xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml",
            &format!(
                r#"<styleSheet xmlns="{main}"><numFmts count="1"><numFmt numFmtId="164" formatCode="{}"/></numFmts><fonts count="1"><font/></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs><cellXfs count="2"><xf/><xf numFmtId="164" applyNumberFormat="1"/></cellXfs></styleSheet>"#,
                escape(if format.is_empty() { "General" } else { format })
            ),
        )?;
        package.relate("xl/workbook.xml", "styles", "xl/styles.xml")?;
    }
    package.save()
}

fn text_reference(formula: &str, values: &[String]) -> String {
    let points: String = values
        .iter()
        .enumerate()
        .map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, escape(v)))
        .collect();
    format!(
        r#"<c:strRef><c:f>{formula}</c:f><c:strCache><c:ptCount val="{}"/>{points}</c:strCache></c:strRef>"#,
        values.len()
    )
}

fn number_reference(formula: &str, values: &[Option<f64>], format: &str) -> String {
    let points: String = values
        .iter()
        .enumerate()
        .filter_map(|(i, v)| Some(format!(r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, (*v)?)))
        .collect();
    format!(
        r#"<c:numRef><c:f>{formula}</c:f><c:numCache><c:formatCode>{}</c:formatCode><c:ptCount val="{}"/>{points}</c:numCache></c:numRef>"#,
        escape(format),
        values.len()
    )
}

/// The names that may come before each part of a series.
const SERIES_HEAD: [&str; 4] = ["idx", "order", "tx", "spPr"];
const SERIES_BODY: [&str; 14] = [
    "idx",
    "order",
    "tx",
    "spPr",
    "invertIfNegative",
    "pictureOptions",
    "marker",
    "explosion",
    "dPt",
    "dLbls",
    "trendline",
    "errBars",
    "cat",
    "xVal",
];

/// Writes a series' name, categories, and values, keeping everything about its look.
fn fill_series(
    ser: &mut Element,
    data: &Data,
    index: usize,
    is_scatter: bool,
) -> Result<(), String> {
    let sheet = Sheet::of(data);
    let own = &data.series[index];
    let parse = |source: String| snippet(&source);
    ser.remove("tx");
    ser.insert_after(
        &["idx", "order"],
        parse(format!(
            "<c:tx>{}</c:tx>",
            text_reference(
                &format!("Sheet1!${}$1", letters(sheet.values[index])),
                std::slice::from_ref(&own.name)
            )
        ))?,
    );
    let format_of = |name: &str| {
        let e = ser.child(name)?.find("formatCode")?;
        Some(e.text())
    };
    let value_format = format_of("val")
        .or_else(|| format_of("yVal"))
        .unwrap_or_else(|| "General".into());
    let count = own.values.len();
    ser.remove_any(&["cat", "val", "xVal", "yVal"]);
    let (first, second) = if is_scatter {
        ("xVal", "yVal")
    } else {
        ("cat", "val")
    };
    let column = range(sheet.first[index], count);
    let head = match &own.xs {
        Some(xs) => {
            let xs: Vec<Option<f64>> = xs.iter().copied().map(Some).collect();
            number_reference(&column, &xs, "General")
        }
        None => match &data.numbers {
            Some((numbers, format)) => number_reference(&column, numbers, format),
            None => {
                let mut names = data.categories.clone();
                for i in names.len()..count {
                    names.push((i + 1).to_string());
                }
                text_reference(&range(sheet.first[index], names.len()), &names)
            }
        },
    };
    ser.insert_after(
        &SERIES_BODY[..12],
        parse(format!("<c:{first}>{head}</c:{first}>"))?,
    );
    ser.insert_after(
        &SERIES_BODY,
        parse(format!(
            "<c:{second}>{}</c:{second}>",
            number_reference(
                &range(sheet.values[index], count),
                &own.values,
                &value_format
            )
        ))?,
    );
    // Settings for single points that are gone.
    let beyond = |e: &Element| {
        e.val("idx")
            .and_then(|i| i.parse::<usize>().ok())
            .is_some_and(|i| i >= count)
    };
    let prune = |e: &mut Element, name: &str| {
        e.children
            .retain(|n| !matches!(n, Node::Element(e) if e.is(name) && beyond(e)));
    };
    prune(ser, "dPt");
    if let Some(labels) = ser.child_mut("dLbls") {
        prune(labels, "dLbl");
    }
    Ok(())
}

/// Colors a series the way its chart type shows color. Widths, dashes, and outlines stay.
fn color_series(ser: &mut Element, kind: Kind, color: &Element) {
    let mut fill = Element::new("a:solidFill");
    fill.push(color.clone());
    let properties = ser.ensure("c:spPr", &SERIES_HEAD[..3]);
    if matches!(kind, Kind::Line | Kind::Scatter | Kind::Radar | Kind::Stock) {
        if properties.child("ln").is_none() {
            let mut line = Element::new("a:ln").with(&[("w", "28575"), ("cap", "rnd")]);
            if kind == Kind::Scatter {
                line.push(Element::new("a:noFill"));
            } else {
                line.push(Element::new("a:round"));
            }
            properties.insert_after(&BEFORE_LINE, line);
        }
        // Points without a line between them stay that way.
        if let Some(line) = properties.child_mut("ln")
            && line.child("noFill").is_none()
        {
            line.remove_any(&FILLS);
            line.insert_after(&[], fill.clone());
        }
        if let Some(marker) = ser.child_mut("marker")
            && marker.val("symbol") != Some("none")
        {
            marker.remove("spPr");
            let mut own = Element::new("c:spPr");
            own.push(fill);
            marker.insert_after(&["symbol", "size"], own);
        }
    } else {
        properties.remove_any(&FILLS);
        properties.insert_after(&BEFORE_FILL, fill);
    }
}

fn theme_color(index: usize) -> Element {
    let mut color =
        Element::new("a:schemeClr").with(&[("val", &format!("accent{}", index % 6 + 1))]);
    // After six series the colors repeat in a darker shade.
    if index >= 6 {
        color.push(Element::new("a:lumMod").with(&[("val", "60000")]));
    }
    color
}

fn text_look(size: u32, bold: bool, tag: &str) -> String {
    format!(
        r#"<c:{tag}><a:bodyPr/><a:lstStyle/><a:p><a:pPr><a:defRPr sz="{}" b="{}"><a:solidFill><a:schemeClr val="tx1"><a:lumMod val="75000"/><a:lumOff val="25000"/></a:schemeClr></a:solidFill></a:defRPr></a:pPr><a:endParaRPr lang="en-US"/></a:p></c:{tag}>"#,
        size * 100,
        u8::from(bold)
    )
}

fn title_xml(text: &str, size: u32, turned: bool) -> String {
    let turn = if turned {
        r#" rot="-5400000" vert="horz""#
    } else {
        ""
    };
    format!(
        r#"<c:title><c:tx><c:rich><a:bodyPr{turn}/><a:lstStyle/><a:p><a:pPr><a:defRPr sz="{0}" b="{1}"/></a:pPr><a:r><a:rPr lang="en-US" sz="{0}" b="{1}"/><a:t>{2}</a:t></a:r></a:p></c:rich></c:tx><c:overlay val="0"/></c:title>"#,
        size * 100,
        u8::from(size > 12),
        escape(text)
    )
}

fn legend_xml(place: &str) -> Option<String> {
    let place = match place {
        "bottom" => "b",
        "right" => "r",
        "top" => "t",
        "left" => "l",
        _ => return None,
    };
    Some(format!(
        r#"<c:legend><c:legendPos val="{place}"/><c:overlay val="0"/></c:legend>"#
    ))
}

fn labels_xml(kind: Kind, format: Option<&str>) -> String {
    let round = matches!(kind, Kind::Pie | Kind::Doughnut);
    let format = match format {
        Some(format) => format!(
            r#"<c:numFmt formatCode="{}" sourceLinked="0"/>"#,
            escape(format)
        ),
        None => String::new(),
    };
    // Doughnuts and areas have no choice of place.
    let place = match kind {
        Kind::Pie => r#"<c:dLblPos val="outEnd"/>"#,
        Kind::Line | Kind::Scatter => r#"<c:dLblPos val="t"/>"#,
        _ => "",
    };
    format!(
        r#"<c:dLbls>{format}{place}<c:showLegendKey val="0"/><c:showVal val="{}"/><c:showCatName val="0"/><c:showSerName val="0"/><c:showPercent val="{}"/><c:showBubbleSize val="0"/>{}</c:dLbls>"#,
        u8::from(!round),
        u8::from(round),
        if round {
            r#"<c:showLeaderLines val="1"/>"#
        } else {
            ""
        }
    )
}

struct Look<'a> {
    kind: Kind,
    stacked: &'a str,
    title: Option<&'a str>,
    legend: &'a str,
    labels: bool,
    format: Option<&'a str>,
    x_title: Option<&'a str>,
    y_title: Option<&'a str>,
}

/// A whole chart part.
fn chart_xml(look: &Look<'_>, data: &Data) -> Result<String, String> {
    let kind = look.kind;
    let has_axes = !matches!(kind, Kind::Pie | Kind::Doughnut);
    let is_scatter = kind == Kind::Scatter;
    let grouping = match (look.stacked, kind) {
        ("stacked", _) => "stacked",
        ("percent", _) => "percentStacked",
        (_, Kind::Column | Kind::Bar) => "clustered",
        _ => "standard",
    };
    let mut series = String::new();
    for (i, own) in data.series.iter().enumerate() {
        let mut ser = snippet(&format!(
            r#"<c:ser><c:idx val="{i}"/><c:order val="{i}"/></c:ser>"#
        ))?;
        match kind {
            Kind::Line => {
                ser.push(snippet(r#"<c:marker><c:symbol val="none"/></c:marker>"#)?);
            }
            Kind::Scatter => {
                ser.push(snippet(
                    r#"<c:marker><c:symbol val="circle"/><c:size val="8"/></c:marker>"#,
                )?);
            }
            Kind::Column | Kind::Bar => {
                ser.push(Element::new("c:invertIfNegative").with(&[("val", "0")]));
            }
            _ => {}
        }
        if has_axes {
            let color = own.color.clone().unwrap_or_else(|| theme_color(i));
            color_series(&mut ser, kind, &color);
        } else {
            for n in 0..own.values.len() {
                let mut point = Element::new("c:dPt");
                point.push(Element::new("c:idx").with(&[("val", &n.to_string())]));
                point.push(Element::new("c:bubble3D").with(&[("val", "0")]));
                point.push(snippet(&format!(
                    r#"<c:spPr><a:solidFill>{}</a:solidFill><a:ln w="19050"><a:solidFill><a:schemeClr val="bg1"/></a:solidFill></a:ln></c:spPr>"#,
                    theme_color(n).to_xml()
                ))?);
                ser.push(point);
            }
        }
        fill_series(&mut ser, data, i, is_scatter)?;
        if let Some(format) = look.format {
            ser.walk_mut(&mut |e| {
                if e.is("val") || e.is("yVal") {
                    e.walk_mut(&mut |e| {
                        if e.is("formatCode") {
                            e.set_text(format);
                        }
                    });
                }
            });
        }
        if kind == Kind::Line || is_scatter {
            ser.push(Element::new("c:smooth").with(&[("val", "0")]));
        }
        series.push_str(&ser.to_xml());
    }
    let labels = if look.labels {
        labels_xml(kind, look.format)
    } else {
        String::new()
    };
    let axes = r#"<c:axId val="111111111"/><c:axId val="222222222"/>"#;
    let overlap = if grouping == "clustered" {
        "-10"
    } else {
        "100"
    };
    let plot = match kind {
        Kind::Column | Kind::Bar => format!(
            r#"<c:barChart><c:barDir val="{}"/><c:grouping val="{grouping}"/><c:varyColors val="0"/>{series}{labels}<c:gapWidth val="60"/><c:overlap val="{overlap}"/>{axes}</c:barChart>"#,
            if kind == Kind::Bar { "bar" } else { "col" }
        ),
        Kind::Area => format!(
            r#"<c:areaChart><c:grouping val="{grouping}"/><c:varyColors val="0"/>{series}{labels}{axes}</c:areaChart>"#
        ),
        Kind::Pie => format!(
            r#"<c:pieChart><c:varyColors val="1"/>{series}{labels}<c:firstSliceAng val="0"/></c:pieChart>"#
        ),
        Kind::Doughnut => format!(
            r#"<c:doughnutChart><c:varyColors val="1"/>{series}{labels}<c:firstSliceAng val="0"/><c:holeSize val="60"/></c:doughnutChart>"#
        ),
        Kind::Scatter => format!(
            r#"<c:scatterChart><c:scatterStyle val="lineMarker"/><c:varyColors val="0"/>{series}{labels}{axes}</c:scatterChart>"#
        ),
        _ => format!(
            r#"<c:lineChart><c:grouping val="{grouping}"/><c:varyColors val="0"/>{series}{labels}<c:marker val="1"/>{axes}</c:lineChart>"#
        ),
    };
    let axis = |tag: &str,
                id: &str,
                cross: &str,
                place: &str,
                is_value: bool,
                title: Option<&str>| {
        let faint = r#"<c:spPr><a:ln w="9525"><a:solidFill><a:schemeClr val="tx1"><a:alpha val="18000"/></a:schemeClr></a:solidFill></a:ln></c:spPr>"#;
        let grid = if is_value && place != "x" {
            format!("<c:majorGridlines>{faint}</c:majorGridlines>")
        } else {
            String::new()
        };
        let turned = title.is_some() && matches!(place, "l");
        let title = title.map(|t| title_xml(t, 12, turned)).unwrap_or_default();
        let format = if is_value {
            let own = if look.stacked == "percent" {
                Some("0%")
            } else {
                look.format
            };
            format!(
                r#"<c:numFmt formatCode="{}" sourceLinked="0"/>"#,
                escape(own.unwrap_or("General"))
            )
        } else {
            String::new()
        };
        let line = if is_value && !is_scatter {
            r#"<c:spPr><a:ln><a:noFill/></a:ln></c:spPr>"#
        } else {
            faint
        };
        // Horizontal bars read from the top down.
        let order = if kind == Kind::Bar && !is_value {
            "maxMin"
        } else {
            "minMax"
        };
        let crosses = if kind == Kind::Bar && is_value {
            "max"
        } else {
            "autoZero"
        };
        // Below zero, names would sit on top of the bars unless they stay at the edge.
        let labels = if is_value { "nextTo" } else { "low" };
        let tail = match (tag, is_value) {
            ("catAx", _) => {
                r#"<c:auto val="1"/><c:lblAlgn val="ctr"/><c:lblOffset val="100"/><c:noMultiLvlLbl val="0"/>"#
            }
            _ if is_scatter => r#"<c:crossBetween val="midCat"/>"#,
            _ if kind == Kind::Area => r#"<c:crossBetween val="midCat"/>"#,
            _ => r#"<c:crossBetween val="between"/>"#,
        };
        let place = if place == "x" { "b" } else { place };
        format!(
            r#"<c:{tag}><c:axId val="{id}"/><c:scaling><c:orientation val="{order}"/></c:scaling><c:delete val="0"/><c:axPos val="{place}"/>{grid}{title}{format}<c:majorTickMark val="none"/><c:minorTickMark val="none"/><c:tickLblPos val="{labels}"/>{line}<c:crossAx val="{cross}"/><c:crosses val="{crosses}"/>{tail}</c:{tag}>"#
        )
    };
    let axes = if !has_axes {
        String::new()
    } else {
        let (first, second) = if kind == Kind::Bar {
            ("l", "b")
        } else {
            ("b", "l")
        };
        let first_tag = if is_scatter { "valAx" } else { "catAx" };
        let first = if is_scatter { "x" } else { first };
        format!(
            "{}{}",
            axis(
                first_tag,
                "111111111",
                "222222222",
                first,
                is_scatter,
                look.x_title
            ),
            axis(
                "valAx",
                "222222222",
                "111111111",
                second,
                true,
                look.y_title
            )
        )
    };
    let title = look
        .title
        .map(|t| title_xml(t, 16, false))
        .unwrap_or_default();
    let legend = legend_xml(look.legend).unwrap_or_default();
    Ok(format!(
        r#"<c:chartSpace xmlns:c="{CHART_NS}" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><c:date1904 val="0"/><c:roundedCorners val="0"/><c:chart>{title}<c:autoTitleDeleted val="{}"/><c:plotArea><c:layout/>{plot}{axes}</c:plotArea>{legend}<c:plotVisOnly val="1"/><c:dispBlanksAs val="gap"/></c:chart>{}</c:chartSpace>"#,
        u8::from(look.title.is_none()),
        text_look(12, false, "txPr"),
    ))
}

fn chart_part_of(editor: &Editor<'_>, part: &str, shape: &Element) -> Option<String> {
    let id = shape
        .path(&["graphic", "graphicData", "chart"])?
        .prefixed("id")?;
    editor
        .deck
        .package
        .rel(part, id)
        .filter(|r| !r.external)
        .map(|r| r.target)
}

impl Editor<'_> {
    fn put_workbook(&mut self, chart: &str, data: &Data) -> Result<(), String> {
        let bytes = workbook(data)?;
        // Take over the part the chart already uses.
        let own = self
            .deck
            .package
            .xml(chart)?
            .root
            .child("externalData")
            .and_then(|e| e.prefixed("id"))
            .and_then(|id| self.deck.package.rel(chart, id));
        if let Some(rel) = &own
            && !rel.external
            && rel.target.ends_with(".xlsx")
        {
            self.deck.package.put_bytes(&rel.target, bytes);
            return Ok(());
        }
        let target = self
            .deck
            .package
            .free_name("ppt/embeddings/Microsoft_Excel_Worksheet", "xlsx");
        self.deck.package.put_bytes(&target, bytes);
        self.deck.package.set_default_type("xlsx", WORKBOOK_TYPE)?;
        let id = self.deck.package.relate(chart, "package", &target)?;
        let root = &mut self.deck.package.edit(chart)?.root;
        root.remove("externalData");
        let link = snippet(&format!(
            r#"<c:externalData r:id="{}"><c:autoUpdate val="0"/></c:externalData>"#,
            escape(&id)
        ))?;
        root.insert_after(
            &[
                "date1904",
                "lang",
                "roundedCorners",
                "AlternateContent",
                "style",
                "clrMapOvr",
                "pivotFmts",
                "protection",
                "chart",
                "spPr",
                "txPr",
            ],
            link,
        );
        if let Some(rel) = own {
            self.deck.package.unrelate(chart, &rel.id)?;
            if !rel.external {
                self.drop_part(&rel.target, &rel.kind)?;
            }
        }
        Ok(())
    }

    pub(super) fn add_chart(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (_, slide) = self.slide(args)?;
        let part = slide.part;
        let kind = match args.choice("type", &KINDS)?.unwrap_or("column") {
            "bar" => Kind::Bar,
            "line" => Kind::Line,
            "area" => Kind::Area,
            "pie" => Kind::Pie,
            "doughnut" => Kind::Doughnut,
            "scatter" => Kind::Scatter,
            _ => Kind::Column,
        };
        let data = Data {
            categories: read_categories(args.list("categories")?.map_or(&[][..], Vec::as_slice))?,
            series: read_series(args.list("series")?.ok_or("'series' is required.")?)?,
            ..Data::default()
        };
        check(&[kind], &data)?;
        let look = Look {
            kind,
            stacked: args
                .choice("stacked", &["none", "stacked", "percent"])?
                .unwrap_or("none"),
            title: args.text("title")?,
            legend: args.choice("legend", &LEGENDS)?.unwrap_or(
                if data.series.len() > 1 || matches!(kind, Kind::Pie | Kind::Doughnut) {
                    "bottom"
                } else {
                    "none"
                },
            ),
            labels: args.flag("data_labels")?.unwrap_or(false),
            format: args.text("number_format")?,
            x_title: args.text("x_title")?,
            y_title: args.text("y_title")?,
        };
        let taken = self.taken(&part, args)?;
        let rect = match &taken {
            Some((rect, _)) => Rect::new(
                args.number("x")?.unwrap_or(rect.x),
                args.number("y")?.unwrap_or(rect.y),
                args.size("width")?.unwrap_or(rect.w),
                args.size("height")?.unwrap_or(rect.h),
            ),
            None => {
                let need = |key: &str| {
                    args.number(key)?.ok_or_else(|| {
                        format!("'{key}' is required (in points), or 'placeholder'.")
                    })
                };
                Rect::new(need("x")?, need("y")?, need("width")?, need("height")?)
            }
        };
        let role = match &taken {
            Some((_, old)) => self
                .peek(&part, old)?
                .elements()
                .find_map(|e| e.path(&["nvPr", "ph"]))
                .map(Element::to_xml)
                .unwrap_or_default(),
            None => String::new(),
        };
        let chart = self.deck.package.free_name("ppt/charts/chart", "xml");
        part_with(
            &mut self.deck.package,
            &chart,
            CHART_TYPE,
            &chart_xml(&look, &data)?,
        )?;
        self.put_workbook(&chart, &data)?;
        let rel = self.deck.package.relate(&part, "chart", &chart)?;
        let id = self.free_id(&part)?;
        let source = format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="{}" descr="{}"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr>{role}</p:nvPr></p:nvGraphicFramePr>{}<a:graphic><a:graphicData uri="{CHART_NS}"><c:chart xmlns:c="{CHART_NS}" r:id="{}"/></a:graphicData></a:graphic></p:graphicFrame>"#,
            escape(args.text("name")?.unwrap_or(&format!("Chart {id}"))),
            escape(args.text("alt_text")?.unwrap_or_default()),
            frame(rect).replace("a:xfrm>", "p:xfrm>"),
            escape(&rel)
        );
        if let Some((_, old)) = &taken {
            self.remove_shape(&part, old)?;
        }
        let id = self.add(&part, snippet(&source)?)?;
        self.remember(args, Named::Shape(part.clone(), id.clone()))?;
        self.placed(&part, &id)
    }

    pub(super) fn set_chart_data(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, id) = self.shape(args)?;
        let shape = self.peek(&part, &id)?;
        let chart = chart_part_of(self, &part, &shape).ok_or("This shape is not a chart.")?;
        let doc = self.deck.package.xml(&chart)?;
        let old = Chart::read(&doc.root).ok_or("This chart type cannot be edited.")?;
        let kinds: Vec<Kind> = old.groups.iter().map(|g| g.kind).collect();
        let from_1904 = doc
            .root
            .child("date1904")
            .is_some_and(|e| e.flag("val") != Some(false));
        let old_count: usize = old.groups.iter().map(|g| g.series.len()).sum();
        let categories = args.list("categories")?;
        let series = args.list("series")?;
        let mut done = json!({ "slide": self.slide_id(&part), "shape": id });
        if let Some(series) = series {
            if kinds.iter().any(|k| matches!(k, Kind::Bubble)) {
                return Err("The data of bubble charts cannot be edited.".into());
            }
            let mut numbers = old.category_numbers.clone();
            if let (Some(list), Some((values, _))) = (categories, &mut numbers) {
                *values = list.iter().map(Value::as_f64).collect();
            }
            let data = Data {
                categories: match categories {
                    Some(list) => read_categories(list)?,
                    None => old.categories.clone(),
                },
                // Names cannot take the place of numbers or dates one by one.
                numbers: numbers.filter(|(v, _)| categories.is_none() || !v.contains(&None)),
                from_1904,
                series: read_series(series)?,
            };
            // Series fill the groups in order, and the last group takes those left over.
            let mut kinds: Vec<Kind> = old
                .groups
                .iter()
                .flat_map(|g| vec![g.kind; g.series.len()])
                .collect();
            kinds.extend(old.groups.last().map(|g| g.kind));
            check(&kinds, &data)?;
            self.write_series(&chart, &data)?;
            self.put_workbook(&chart, &data)?;
            done["series"] = data.series.len().into();
            done["series_before"] = old_count.into();
            done["points"] = data
                .series
                .iter()
                .map(|s| s.values.len())
                .max()
                .unwrap_or(0)
                .into();
            done["note"] =
                "The chart's embedded workbook now holds only this data. Formulas or other sheets it had are gone."
                    .into();
        } else if categories.is_some() {
            return Err("Give 'series' too when you change 'categories'.".into());
        }
        let title = args.text("title")?;
        let legend = args.choice("legend", &LEGENDS)?;
        let labels = args.flag("data_labels")?;
        let format = args.text("number_format")?;
        if series.is_none() && title.is_none() && legend.is_none() && labels.is_none() {
            return Err("Give 'series', 'title', 'legend', or 'data_labels'.".into());
        }
        let root = &mut self.deck.package.edit(&chart)?.root;
        for (prefix, uri) in [
            ("c", CHART_NS),
            ("a", "http://schemas.openxmlformats.org/drawingml/2006/main"),
        ] {
            if root.attr(&format!("xmlns:{prefix}")).is_none() {
                root.set(&format!("xmlns:{prefix}"), uri);
            }
        }
        let space = root.child_mut("chart").ok_or("The chart is empty.")?;
        if let Some(title) = title {
            space.remove("title");
            let gone = title.is_empty();
            if !gone {
                space.insert_after(&[], snippet(&title_xml(title, 16, false))?);
            }
            space
                .ensure("c:autoTitleDeleted", &["title"])
                .set("val", if gone { "1" } else { "0" });
        }
        if let Some(legend) = legend {
            space.remove("legend");
            if let Some(source) = legend_xml(legend) {
                space.insert_after(
                    &[
                        "title",
                        "autoTitleDeleted",
                        "pivotFmts",
                        "view3D",
                        "floor",
                        "sideWall",
                        "backWall",
                        "plotArea",
                    ],
                    snippet(&source)?,
                );
            }
        }
        if let Some(labels) = labels
            && let Some(plot) = space.child_mut("plotArea")
        {
            for group in plot.elements_mut().filter(|e| e.local().ends_with("Chart")) {
                let own = match group.local() {
                    "pieChart" | "pie3DChart" | "ofPieChart" => Kind::Pie,
                    "doughnutChart" => Kind::Doughnut,
                    "lineChart" => Kind::Line,
                    "scatterChart" => Kind::Scatter,
                    _ => Kind::Column,
                };
                group.remove("dLbls");
                for ser in group.elements_mut().filter(|e| e.is("ser")) {
                    ser.remove("dLbls");
                }
                if labels {
                    group.insert_after(
                        &[
                            "barDir",
                            "grouping",
                            "varyColors",
                            "radarStyle",
                            "scatterStyle",
                            "wireframe",
                            "ofPieType",
                            "ser",
                        ],
                        snippet(&labels_xml(own, format))?,
                    );
                }
            }
        }
        Ok(done)
    }

    /// Puts new data into the series a chart has, adding and removing series as needed.
    fn write_series(&mut self, chart: &str, data: &Data) -> Result<(), String> {
        let root = &mut self.deck.package.edit(chart)?.root;
        if root.name.split(':').next() != Some("c") {
            return Err("This chart uses unusual XML names and cannot be edited.".into());
        }
        let plot = root
            .path_mut(&["chart", "plotArea"])
            .ok_or("The chart is empty.")?;
        let mut index = 0;
        let mut last_group = None;
        for (at, node) in plot.children.iter_mut().enumerate() {
            let Node::Element(group) = node else { continue };
            if !group.local().ends_with("Chart") {
                continue;
            }
            last_group = Some(at);
            let kind = Kind::of(group).unwrap_or(Kind::Column);
            let mut failed = None;
            group.children.retain_mut(|n| {
                let Node::Element(ser) = n else { return true };
                if !ser.is("ser") {
                    return true;
                }
                if index >= data.series.len() {
                    return false;
                }
                if let Err(e) = fill_series(ser, data, index, kind == Kind::Scatter) {
                    failed = Some(e);
                }
                if let Some(color) = &data.series[index].color {
                    color_series(ser, kind, color);
                }
                index += 1;
                true
            });
            if let Some(e) = failed {
                return Err(e);
            }
        }
        let last = last_group.ok_or("The chart is empty.")?;
        if index < data.series.len()
            && let Node::Element(group) = &mut plot.children[last]
        {
            let kind = Kind::of(group).unwrap_or(Kind::Column);
            let template = group
                .named("ser")
                .next_back()
                .cloned()
                .ok_or("The chart has no series to copy the look of.")?;
            for i in index..data.series.len() {
                let mut ser = template.clone();
                ser.remove_any(&["dPt", "extLst", "trendline", "errBars"]);
                for name in ["idx", "order"] {
                    ser.ensure(&format!("c:{name}"), &["idx"])
                        .set("val", i.to_string());
                }
                let color = data.series[i]
                    .color
                    .clone()
                    .unwrap_or_else(|| theme_color(i));
                color_series(&mut ser, kind, &color);
                fill_series(&mut ser, data, i, kind == Kind::Scatter)?;
                group.insert_after(
                    &[
                        "barDir",
                        "grouping",
                        "varyColors",
                        "radarStyle",
                        "scatterStyle",
                        "wireframe",
                        "ofPieType",
                        "ser",
                    ],
                    ser,
                );
            }
        }
        // Groups without series, and axes only they used, would make the file invalid.
        plot.children.retain(|n| {
            !matches!(n, Node::Element(e) if e.local().ends_with("Chart") && e.child("ser").is_none())
        });
        let mut used = Vec::new();
        for group in plot.elements().filter(|e| e.local().ends_with("Chart")) {
            used.extend(
                group
                    .named("axId")
                    .filter_map(|a| a.attr("val").map(str::to_owned)),
            );
        }
        plot.children.retain(|n| {
            !matches!(n, Node::Element(e) if e.local().ends_with("Ax")
                && !e.val("axId").is_some_and(|id| used.iter().any(|u| u == id)))
        });
        Ok(())
    }
}

/// Series beyond the end of `kinds` have its last kind.
fn check(kinds: &[Kind], data: &Data) -> Result<(), String> {
    for (i, own) in data.series.iter().enumerate() {
        if kinds.get(i).or(kinds.last()) == Some(&Kind::Scatter) {
            if own.xs.is_none() {
                return Err(format!(
                    "Series '{}' of a scatter chart needs 'x' values.",
                    own.name
                ));
            }
            continue;
        }
        if own.xs.is_some() {
            return Err("'x' is only for scatter charts. Use 'categories'.".into());
        }
        if !data.categories.is_empty() && own.values.len() != data.categories.len() {
            return Err(format!(
                "Series '{}' has {} values, but there are {} categories.",
                own.name,
                own.values.len(),
                data.categories.len()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_named_like_a_spreadsheet() {
        let names: Vec<String> = [0, 25, 26, 51, 52, 701, 702].map(letters).to_vec();
        assert_eq!(names, ["A", "Z", "AA", "AZ", "BA", "ZZ", "AAA"]);
    }
}
