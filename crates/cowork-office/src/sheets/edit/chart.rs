//! Writes the part of a new chart.

use super::{element, format_number, split_range};
use crate::sheets::model::{Area, Value, Workbook};
use crate::sheets::styles::hex;
use crate::sheets::xml::{Document, Element};

/// The parts of a chart that a caller chose.
pub struct NewChart<'a> {
    pub kind: &'a str,
    pub series: Vec<NewSeries>,
    pub categories: Option<String>,
    pub title: Option<&'a str>,
    pub x_title: Option<&'a str>,
    pub y_title: Option<&'a str>,
    pub legend: Option<&'a str>,
    pub stacked: bool,
    pub labels: bool,
    pub number_format: Option<&'a str>,
}

pub struct NewSeries {
    /// A reference to a cell, or plain text.
    pub name: Option<Result<String, String>>,
    pub values: String,
    pub color: Option<String>,
}

pub const KINDS: &[&str] = &[
    "column", "bar", "line", "area", "pie", "doughnut", "scatter",
];

/// Points copied into a chart for each series.
const MAX_POINTS: u64 = 20_000;

/// Updates the stored values of a reference. Returns whether they changed.
pub fn refresh(e: &mut Element, book: &Workbook) -> bool {
    let Some(formula) = e.child("f").map(Element::text) else {
        return false;
    };
    let Ok((Some(sheet), address)) = split_range(&formula) else {
        return false;
    };
    let Some(sheet) = book.sheet_index(&sheet).map(|i| &book.sheets[i]) else {
        return false;
    };
    let Some(area) = Area::parse(address).filter(|a| a.cells() <= MAX_POINTS) else {
        return false;
    };
    let numbers = e.local() == "numRef";
    let prefix = e.prefix().to_owned();
    let own = |name: &str| element(&prefix, name);
    let mut cache = own(if numbers { "numCache" } else { "strCache" });
    if numbers {
        let format = &book
            .style(sheet.style_at(area.top, area.left))
            .number_format;
        cache.push(own("formatCode").with_text(format));
    }
    cache.push(own("ptCount").with("val", area.cells()));
    let mut index = 0;
    for row in area.top..=area.bottom {
        for col in area.left..=area.right {
            let cell = sheet.cell(row, col).filter(|c| !c.value.is_empty());
            let text = cell.and_then(|c| match (&c.value, numbers) {
                (Value::Number(v), true) => Some(format_number(*v)),
                (_, true) => None,
                _ => Some(book.shown(c).text),
            });
            if let Some(text) = text {
                cache.push(
                    own("pt")
                        .with("idx", index)
                        .with_child(own("v").with_text(&text)),
                );
            }
            index += 1;
        }
    }
    let old = e.child(cache.local()).map(Element::to_xml);
    if old == Some(cache.to_xml()) {
        return false;
    }
    e.remove_all("numCache");
    e.remove_all("strCache");
    e.insert_ordered(cache, &["f", "numCache", "strCache", "extLst"]);
    true
}

const TEXT: &str = "595959";
const GRID: &str = "D9D9D9";

pub fn c(name: &str) -> Element {
    element("c:", name)
}

fn a(name: &str) -> Element {
    element("a:", name)
}

pub fn val(name: &str, value: impl std::fmt::Display) -> Element {
    c(name).with("val", value)
}

pub fn solid(color: &str) -> Element {
    a("solidFill").with_child(a("srgbClr").with("val", color))
}

fn line(color: &str, width: u32) -> Element {
    a("ln")
        .with("w", width)
        .with("cap", "rnd")
        .with_child(solid(color))
        .with_child(a("round"))
}

pub fn gridlines(name: &str) -> Element {
    c(name).with_child(c("spPr").with_child(line(GRID, 9_525)))
}

fn no_line() -> Element {
    a("ln").with_child(a("noFill"))
}

/// Text with a size in hundredths of a point.
pub fn rich(text: &str, size: u32, bold: bool, rotated: bool) -> Element {
    let look = |name: &str| {
        a(name)
            .with("lang", "en-US")
            .with("sz", size)
            .with("b", u8::from(bold))
            .with_child(solid(TEXT))
    };
    let mut body = a("bodyPr");
    if rotated {
        body.set_attr("rot", "-5400000");
        body.set_attr("vert", "horz");
    }
    c("rich")
        .with_child(body)
        .with_child(a("lstStyle"))
        .with_child(
            a("p").with_child(
                a("r")
                    .with_child(look("rPr"))
                    .with_child(a("t").with_text(text)),
            ),
        )
}

pub fn title(text: &str, size: u32, bold: bool, rotated: bool) -> Element {
    c("title")
        .with_child(c("tx").with_child(rich(text, size, bold, rotated)))
        .with_child(val("overlay", 0))
}

fn small_text() -> Element {
    let look = a("defRPr").with("sz", 900).with_child(solid(TEXT));
    c("txPr")
        .with_child(a("bodyPr"))
        .with_child(a("lstStyle"))
        .with_child(
            a("p")
                .with_child(a("pPr").with_child(look))
                .with_child(a("endParaRPr").with("lang", "en-US")),
        )
}

pub fn legend(place: &str) -> Element {
    c("legend")
        .with_child(val("legendPos", place))
        .with_child(val("overlay", 0))
        .with_child(small_text())
}

pub fn data(name: &str, reference: &str, numbers: bool) -> Element {
    let kind = if numbers { "numRef" } else { "strRef" };
    c(name).with_child(c(kind).with_child(c("f").with_text(reference)))
}

/// Colors of the theme, so a chart follows the workbook's look.
fn series_color(index: usize, own: Option<&str>) -> Element {
    match own.and_then(hex) {
        Some([r, g, b]) => solid(&format!("{r:02X}{g:02X}{b:02X}")),
        None => a("solidFill")
            .with_child(a("schemeClr").with("val", format!("accent{}", index % 6 + 1))),
    }
}

/// Labels with the values, or with the parts of a whole.
pub fn label_settings(is_round: bool, format: Option<&str>) -> Element {
    let mut labels = c("dLbls");
    if let Some(format) = format {
        labels.push(
            c("numFmt")
                .with("formatCode", format)
                .with("sourceLinked", 0),
        );
    }
    labels.push(small_text());
    for (name, on) in [
        ("showLegendKey", false),
        ("showVal", !is_round),
        ("showCatName", false),
        ("showSerName", false),
        ("showPercent", is_round),
        ("showBubbleSize", false),
    ] {
        labels.push(val(name, u8::from(on)));
    }
    labels
}

impl NewChart<'_> {
    pub fn is_round(&self) -> bool {
        matches!(self.kind, "pie" | "doughnut")
    }

    pub fn series(&self, index: usize, series: &NewSeries, points: usize) -> Element {
        let mut e = c("ser")
            .with_child(val("idx", index))
            .with_child(val("order", index));
        match &series.name {
            Some(Ok(reference)) => e.push(data("tx", reference, false)),
            Some(Err(text)) => e.push(c("tx").with_child(c("v").with_text(text))),
            None => {}
        }
        let color = series_color(index, series.color.as_deref());
        let marker = |symbol: &str| c("marker").with_child(val("symbol", symbol));
        match self.kind {
            "pie" | "doughnut" => {
                for point in 0..points {
                    let edge = a("ln").with("w", 19_050).with_child(solid("FFFFFF"));
                    let look = c("spPr")
                        .with_child(series_color(point, None))
                        .with_child(edge);
                    e.push(
                        c("dPt")
                            .with_child(val("idx", point))
                            .with_child(val("bubble3D", 0))
                            .with_child(look),
                    );
                }
            }
            "line" => {
                let stroke = a("ln")
                    .with("w", 28_575)
                    .with("cap", "rnd")
                    .with_child(color)
                    .with_child(a("round"));
                e.push(c("spPr").with_child(stroke));
                e.push(marker("none"));
            }
            "scatter" => {
                e.push(c("spPr").with_child(no_line()));
                let look = c("spPr").with_child(color).with_child(no_line());
                e.push(marker("circle").with_child(val("size", 7)).with_child(look));
            }
            _ => {
                e.push(c("spPr").with_child(color));
                if self.kind != "area" {
                    e.push(val("invertIfNegative", 0));
                }
            }
        }
        if self.labels {
            let format = self.number_format.filter(|_| !self.is_round());
            e.push(label_settings(self.is_round(), format));
        }
        if let Some(categories) = &self.categories {
            let is_scatter = self.kind == "scatter";
            e.push(data(
                if is_scatter { "xVal" } else { "cat" },
                categories,
                is_scatter,
            ));
        }
        e.push(data(
            if self.kind == "scatter" {
                "yVal"
            } else {
                "val"
            },
            &series.values,
            true,
        ));
        if matches!(self.kind, "line" | "scatter") {
            e.push(val("smooth", 0));
        }
        e
    }

    pub fn plot(&self, points: usize) -> Element {
        let name = match self.kind {
            "column" | "bar" => "barChart",
            "line" => "lineChart",
            "area" => "areaChart",
            "pie" => "pieChart",
            "doughnut" => "doughnutChart",
            _ => "scatterChart",
        };
        let mut plot = c(name);
        let grouping = |plain: &str| {
            if self.stacked {
                "stacked".to_owned()
            } else {
                plain.to_owned()
            }
        };
        match self.kind {
            "column" | "bar" => {
                plot.push(val(
                    "barDir",
                    if self.kind == "bar" { "bar" } else { "col" },
                ));
                plot.push(val("grouping", grouping("clustered")));
            }
            "line" | "area" => plot.push(val("grouping", grouping("standard"))),
            "scatter" => plot.push(val(
                "scatterStyle",
                if self.series.is_empty() {
                    "marker"
                } else {
                    "lineMarker"
                },
            )),
            _ => {}
        }
        plot.push(val("varyColors", u8::from(self.is_round())));
        for (i, series) in self.series.iter().enumerate() {
            plot.push(self.series(i, series, points));
        }
        match self.kind {
            "column" | "bar" => {
                plot.push(val("gapWidth", if self.stacked { 60 } else { 80 }));
                if self.stacked {
                    plot.push(val("overlap", 100));
                }
            }
            // Series that come later take their marks from this.
            "line" => plot.push(val("marker", u8::from(!self.series.is_empty()))),
            "pie" => plot.push(val("firstSliceAng", 0)),
            "doughnut" => {
                plot.push(val("firstSliceAng", 0));
                plot.push(val("holeSize", 60));
            }
            _ => {}
        }
        if !self.is_round() {
            plot.push(val("axId", 111_111_111));
            plot.push(val("axId", 222_222_222));
        }
        plot
    }

    pub fn axis(&self, first: bool) -> Element {
        let is_values = !first || self.kind == "scatter";
        let (own, other) = if first {
            (111_111_111, 222_222_222)
        } else {
            (222_222_222, 111_111_111)
        };
        let place = match (first, self.kind == "bar") {
            (true, false) | (false, true) => "b",
            _ => "l",
        };
        let mut scaling = c("scaling");
        // Bars read from the top, in the order of the rows.
        let turned = first && self.kind == "bar";
        scaling.push(val("orientation", if turned { "maxMin" } else { "minMax" }));
        let mut axis = c(if is_values { "valAx" } else { "catAx" })
            .with_child(val("axId", own))
            .with_child(scaling)
            .with_child(val("delete", 0))
            .with_child(val("axPos", place));
        if !first {
            axis.push(gridlines("majorGridlines"));
        }
        let name = if first { self.x_title } else { self.y_title };
        if let Some(name) = name {
            axis.push(title(name, 1000, false, place == "l"));
        }
        let format = self.number_format.filter(|_| !first);
        axis.push(
            c("numFmt")
                .with("formatCode", format.unwrap_or("General"))
                .with("sourceLinked", u8::from(format.is_none())),
        );
        axis.push(val("majorTickMark", "none"));
        axis.push(val("minorTickMark", "none"));
        axis.push(val("tickLblPos", if first { "low" } else { "nextTo" }));
        let look = if first {
            line("BFBFBF", 9_525)
        } else {
            no_line()
        };
        axis.push(c("spPr").with_child(look));
        axis.push(small_text());
        axis.push(val("crossAx", other));
        // With bars from the top, the values would go to the top edge as well.
        axis.push(val(
            "crosses",
            if !first && self.kind == "bar" {
                "max"
            } else {
                "autoZero"
            },
        ));
        if is_values {
            let between = !matches!(self.kind, "scatter" | "area");
            axis.push(val(
                "crossBetween",
                if between { "between" } else { "midCat" },
            ));
        } else {
            axis.push(val("auto", 1));
            axis.push(val("lblAlgn", "ctr"));
            axis.push(val("lblOffset", 100));
            axis.push(val("noMultiLvlLbl", 0));
        }
        axis
    }

    /// The chart part. `points` is the number of slices a round chart has.
    pub fn to_xml(&self, points: usize) -> String {
        let mut chart = c("chart");
        if let Some(text) = self.title {
            chart.push(title(text, 1400, true, false));
        }
        chart.push(val("autoTitleDeleted", u8::from(self.title.is_none())));
        let mut area = c("plotArea")
            .with_child(c("layout"))
            .with_child(self.plot(points));
        if !self.is_round() {
            area.push(self.axis(true));
            area.push(self.axis(false));
        }
        area.push(c("spPr").with_child(a("noFill")).with_child(no_line()));
        chart.push(area);
        let needed = self.is_round() || self.series.len() > 1;
        let place = match self.legend {
            Some("none") => None,
            Some("top") => Some("t"),
            Some("left") => Some("l"),
            Some("right") => Some("r"),
            Some(_) => Some("b"),
            None => needed.then_some("b"),
        };
        if let Some(place) = place {
            chart.push(legend(place));
        }
        chart.push(val("plotVisOnly", 1));
        chart.push(val("dispBlanksAs", "gap"));
        let frame = c("spPr")
            .with_child(solid("FFFFFF"))
            .with_child(line(GRID, 9_525));
        let root = c("chartSpace")
            .with(
                "xmlns:c",
                "http://schemas.openxmlformats.org/drawingml/2006/chart",
            )
            .with(
                "xmlns:a",
                "http://schemas.openxmlformats.org/drawingml/2006/main",
            )
            .with("xmlns:r", crate::sheets::package::RELATIONSHIPS)
            .with_child(val("roundedCorners", 0))
            .with_child(chart)
            .with_child(frame);
        Document::new(root).to_xml()
    }
}
