//! What Excel 2010 added to sheets: more about bars in cells, and small charts in cells.
//! An .xlsx has these in a list of extensions at its end.

use super::looks::Color;
use super::rules::{Mark, NEWER, area_list, data_bar};
use crate::sheets::edit::format_number;
use crate::sheets::model::Area;
use crate::sheets::xml::Element;

const FORMULAS: &str = "http://schemas.microsoft.com/office/excel/2006/main";
const RULES: &str = "{78C0D931-6437-407d-A8EE-F0AAD7539E65}";
const CHARTS: &str = "{05C60535-1F16-4fd2-B633-F4F36F0B64E0}";

/// An extension with one element in it.
fn extension(uri: &str, inner: Element) -> Element {
    Element::new("ext")
        .with("uri", uri)
        .with("xmlns:x14", NEWER)
        .with_child(inner)
}

/// How a bar looks beyond what Excel 2007 knows.
pub struct BarLook {
    pub id: String,
    direction: u8,
    axis: u8,
    flags: u8,
    marks: Option<[Mark; 2]>,
    lengths: (u8, u8),
    shows_value: bool,
    colors: Vec<(&'static str, Color)>,
}

impl BarLook {
    pub fn new(direction: u8, axis: u8, flags: u8) -> Self {
        Self {
            id: String::new(),
            direction,
            axis,
            flags,
            marks: None,
            lengths: (10, 90),
            shows_value: true,
            colors: Vec::new(),
        }
    }

    /// Adds the values and the colors. The file has only the colors that are used, so what each is
    /// for follows from the rest. A bar that adds to an older one has no color of its own.
    pub fn finish(
        &mut self,
        marks: [Mark; 2],
        lengths: (u8, u8),
        shows_value: bool,
        colors: &[Color],
        has_own_color: bool,
    ) {
        let on = |bit: u8| self.flags >> bit & 1 != 0;
        let parts = [
            ("x14:fillColor", has_own_color),
            ("x14:borderColor", on(0)),
            ("x14:negativeFillColor", on(2)),
            ("x14:negativeBorderColor", on(0) && on(3)),
            ("x14:axisColor", self.axis != 2),
        ];
        let used = parts.into_iter().filter(|p| p.1).map(|p| p.0);
        self.colors = used.zip(colors.iter().copied()).collect();
        self.marks = Some(marks);
        self.lengths = lengths;
        self.shows_value = shows_value;
    }

    /// The bar as Excel 2007 can show it.
    pub fn usual(&self) -> Option<Element> {
        let color = self.colors.iter().find(|c| c.0 == "x14:fillColor")?.1;
        let marks = self.marks.clone()?.map(|mark| Mark {
            kind: match mark.kind {
                8 => 2,
                9 => 3,
                kind => kind,
            },
            ..mark
        });
        Some(data_bar(&marks, color, self.lengths, self.shows_value))
    }

    fn element(&self) -> Option<Element> {
        let on = |bit: u8| self.flags >> bit & 1 != 0;
        let mut e = Element::new("x14:dataBar")
            .with("minLength", self.lengths.0.min(100))
            .with("maxLength", self.lengths.1.min(100));
        if !self.shows_value {
            e.set_attr("showValue", "0");
        }
        if on(0) {
            e.set_attr("border", "1");
        }
        if !on(1) {
            e.set_attr("gradient", "0");
        }
        match self.direction {
            1 => e.set_attr("direction", "leftToRight"),
            2 => e.set_attr("direction", "rightToLeft"),
            _ => {}
        }
        if !on(2) {
            e.set_attr("negativeBarColorSameAsPositive", "1");
        }
        if on(3) {
            e.set_attr("negativeBarBorderColorSameAsPositive", "0");
        }
        match self.axis {
            1 => e.set_attr("axisPosition", "middle"),
            2 => e.set_attr("axisPosition", "none"),
            _ => {}
        }
        for mark in self.marks.as_ref()? {
            let kind = match mark.kind {
                8 => "autoMin",
                9 => "autoMax",
                kind => Mark::kind_name(kind),
            };
            let mut value = Element::new("x14:cfvo").with("type", kind);
            let text = match &mark.formula {
                Some(formula) => Some(formula.clone()),
                None if matches!(mark.kind, 2 | 3 | 8 | 9) => None,
                None => Some(format_number(mark.number)),
            };
            if let Some(text) = text {
                value.push(Element::new("xm:f").with_text(&text));
            }
            e.push(value);
        }
        for (name, color) in &self.colors {
            e.push(color.element(name));
        }
        Some(e)
    }
}

/// The newer looks of all bars on a sheet.
pub fn bar_extension(bars: &[(Vec<Area>, BarLook)]) -> Option<Element> {
    let mut list = Element::new("x14:conditionalFormattings");
    for (areas, bar) in bars {
        let Some(look) = bar.element().filter(|_| !areas.is_empty()) else {
            continue;
        };
        let rule = Element::new("x14:cfRule")
            .with("type", "dataBar")
            .with("id", &bar.id)
            .with_child(look);
        list.push(
            Element::new("x14:conditionalFormatting")
                .with("xmlns:xm", FORMULAS)
                .with_child(rule)
                .with_child(Element::new("xm:sqref").with_text(&area_list(areas))),
        );
    }
    (!list.children.is_empty()).then(|| extension(RULES, list))
}

/// Groups of small charts, each with the cells of its charts.
pub fn chart_extension(groups: Vec<(Element, Vec<Element>)>) -> Option<Element> {
    let mut list = Element::new("x14:sparklineGroups").with("xmlns:xm", FORMULAS);
    for (mut group, charts) in groups {
        if charts.is_empty() {
            continue;
        }
        let mut own = Element::new("x14:sparklines");
        charts.into_iter().for_each(|c| own.push(c));
        group.push(own);
        list.push(group);
    }
    (!list.children.is_empty()).then(|| extension(CHARTS, list))
}
