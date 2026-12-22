//! Small charts in cells, which Excel 2010 added to sheets.

use super::records::{Newer, Record};
use crate::sheets::edit::format_number;
use crate::sheets::older::extras::chart_extension;
use crate::sheets::older::formula::{Formulas, Offsets, Version};
use crate::sheets::older::looks::Color;
use crate::sheets::older::names::Links;
use crate::sheets::xml::Element;

/// Groups of small charts, and charts in all of them, on one sheet.
const MAX_CHARTS: usize = 1 << 17;

/// Small charts that fill cells.
#[derive(Default)]
pub struct CellCharts {
    groups: Vec<(Element, Vec<Element>)>,
    count: usize,
    pub unread: usize,
}

impl CellCharts {
    pub fn read(&mut self, record: Record<'_>, links: &Links) -> Option<()> {
        let is_group = record.kind == 1041;
        if !is_group && record.kind != 1043 || self.count >= MAX_CHARTS {
            return None;
        }
        self.count += 1;
        let read = if is_group {
            self.read_group(record, links)
        } else {
            self.read_chart(record, links)
        };
        self.unread += usize::from(read.is_none());
        read
    }

    fn read_group(&mut self, record: Record<'_>, links: &Links) -> Option<()> {
        let mut b = record.bytes();
        let newer = Newer::read(&mut b)?;
        let flags = b.u16()?;
        let on = |bit: u16| flags >> bit & 1 != 0;
        let mut colors = Vec::new();
        for name in [
            "Series", "Negative", "Axis", "Markers", "First", "Last", "High", "Low",
        ] {
            let color = Color::read(&mut b)?;
            colors.push(color.element(&format!("x14:color{name}")));
        }
        let (highest, lowest) = (b.f64()?, b.f64()?);
        let weight = b.f64()?;
        let kind = b.u32()?;
        let mut e = Element::new("x14:sparklineGroup");
        // Whether the ends of the axis are set for each chart, for all at once, or by a number.
        for (name, each, all, number) in [("max", 11, 13, highest), ("min", 12, 14, lowest)] {
            if on(each) {
                continue;
            }
            let kind = if on(all) { "group" } else { "custom" };
            if kind == "custom" && number.is_finite() {
                let name = if name == "max" {
                    "manualMax"
                } else {
                    "manualMin"
                };
                e.set_attr(name, &format_number(number));
            }
            e.set_attr(&format!("{name}AxisType"), kind);
        }
        if weight.is_finite() && weight != 0.75 {
            e.set_attr("lineWeight", &weight.clamp(0.0, 1_584.0).to_string());
        }
        match kind {
            1 => e.set_attr("type", "column"),
            2 => e.set_attr("type", "stacked"),
            _ => {}
        }
        match flags >> 1 & 3 {
            1 => e.set_attr("displayEmptyCellsAs", "gap"),
            2 => e.set_attr("displayEmptyCellsAs", "span"),
            _ => {}
        }
        for (bit, name) in [
            (0, "dateAxis"),
            (3, "markers"),
            (4, "high"),
            (5, "low"),
            (6, "first"),
            (7, "last"),
            (8, "negative"),
            (9, "displayXAxis"),
            (10, "displayHidden"),
            (15, "rightToLeft"),
        ] {
            if on(bit) {
                e.set_attr(name, "1");
            }
        }
        colors.into_iter().for_each(|c| e.push(c));
        if let Some(dates) = newer.formulas.first() {
            let text = formulas(links).text(*dates, (0, 0), Offsets::Marked)?;
            e.push(Element::new("xm:f").with_text(&text));
        }
        self.groups.push((e, Vec::new()));
        Some(())
    }

    fn read_chart(&mut self, record: Record<'_>, links: &Links) -> Option<()> {
        let newer = Newer::read(&mut record.bytes())?;
        let area = *newer.areas.first()?;
        let mut e = Element::new("x14:sparkline");
        // A chart without data stays, as the cell shows nothing for it.
        if let Some(data) = newer.formulas.first() {
            let text = formulas(links).text(*data, (area.top, area.left), Offsets::Marked)?;
            e.push(Element::new("xm:f").with_text(&text));
        }
        e.push(Element::new("xm:sqref").with_text(&area.to_string()));
        self.groups.last_mut()?.1.push(e);
        Some(())
    }

    pub fn into_extension(self) -> Option<Element> {
        chart_extension(self.groups)
    }
}

fn formulas(links: &Links) -> Formulas<'_> {
    Formulas {
        version: Version::Xlsb,
        names: links,
    }
}
