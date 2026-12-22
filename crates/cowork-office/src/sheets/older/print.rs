//! How a sheet is printed.

use super::book::Sheet;
use crate::sheets::model::{MAX_COLS, MAX_ROWS};
use crate::sheets::sheet_xml::text_element;
use crate::sheets::xml::Element;

/// Breaks that Excel accepts on one sheet.
const MAX_BREAKS: usize = 1_023;

/// The place of a page break, where it starts and ends across, and whether someone set it.
type Break = (u32, Option<(u32, u32)>, bool);

#[derive(Default)]
pub struct Page {
    /// Left, right, top, and bottom, in inches.
    pub margins: [Option<f64>; 4],
    pub header_margin: Option<f64>,
    pub footer_margin: Option<f64>,
    pub setup: Option<Element>,
    pub prints_headings: bool,
    pub prints_grid: bool,
    /// Across the page, and down.
    pub is_centered: (bool, bool),
    /// The header and footer of all pages, of even ones, and of the first one.
    pub texts: [String; 6],
    pub has_even: bool,
    pub has_first: bool,
    pub keeps_size: bool,
    pub ignores_margins: bool,
    /// Between rows, and between columns.
    pub breaks: [Vec<Break>; 2],
    pub shows_breaks: Option<bool>,
}

/// The paper and how the sheet is put on it, from the numbers of an .xls or .xlsb.
pub fn paper_flags(
    paper: u16,
    scale: u16,
    first: i16,
    fits: (u16, u16),
    flags: u16,
    sharpness: (u16, u16),
    copies: u16,
) -> Element {
    let on = |bit: u16| flags >> bit & 1 != 0;
    let mut e = Element::new("pageSetup");
    // Without a printer these numbers mean nothing.
    let is_set = !on(2);
    if is_set {
        if paper > 0 && paper < 256 {
            e.set_attr("paperSize", &paper.to_string());
        }
        if (10..=400).contains(&scale) && scale != 100 {
            e.set_attr("scale", &scale.to_string());
        }
    }
    if on(7) {
        e.set_attr("firstPageNumber", &first.to_string());
    }
    for (name, count) in [("fitToWidth", fits.0), ("fitToHeight", fits.1)] {
        if count != 1 && count <= 32_767 {
            e.set_attr(name, &count.to_string());
        }
    }
    if on(0) {
        e.set_attr("pageOrder", "overThenDown");
    }
    if is_set && !on(6) {
        e.set_attr("orientation", if on(1) { "portrait" } else { "landscape" });
    }
    if on(3) {
        e.set_attr("blackAndWhite", "1");
    }
    if on(4) {
        e.set_attr("draft", "1");
    }
    if on(5) {
        e.set_attr("cellComments", if on(9) { "atEnd" } else { "asDisplayed" });
    }
    if on(7) {
        e.set_attr("useFirstPageNumber", "1");
    }
    match flags >> 10 & 3 {
        1 => e.set_attr("errors", "blank"),
        2 => e.set_attr("errors", "dash"),
        3 => e.set_attr("errors", "NA"),
        _ => {}
    }
    if is_set {
        for (name, value) in [("horizontalDpi", sharpness.0), ("verticalDpi", sharpness.1)] {
            if value > 0 && value != 600 {
                e.set_attr(name, &value.to_string());
            }
        }
        if (2..=32_767).contains(&copies) {
            e.set_attr("copies", &copies.to_string());
        }
    }
    e
}

impl Page {
    pub fn write(self, sheet: &mut Sheet) {
        let mut options = Element::new("printOptions");
        for (name, is_on) in [
            ("horizontalCentered", self.is_centered.0),
            ("verticalCentered", self.is_centered.1),
            ("headings", self.prints_headings),
            ("gridLines", self.prints_grid),
        ] {
            if is_on {
                options.set_attr(name, "1");
            }
        }
        if options.attrs().next().is_some() {
            sheet.add(options);
        }
        let mut margins = Element::new("pageMargins");
        for (name, margin, usual) in [
            ("left", self.margins[0], 0.75),
            ("right", self.margins[1], 0.75),
            ("top", self.margins[2], 1.0),
            ("bottom", self.margins[3], 1.0),
            ("header", self.header_margin, 0.5),
            ("footer", self.footer_margin, 0.5),
        ] {
            let margin = margin.filter(|m| (0.0..49.0).contains(m)).unwrap_or(usual);
            margins.set_attr(name, &margin.to_string());
        }
        sheet.add(margins);
        if let Some(setup) = &self.setup
            && setup.attrs().next().is_some()
        {
            sheet.add(setup.clone());
        }
        self.write_texts(sheet);
        for (name, breaks, count) in [
            ("rowBreaks", &self.breaks[0], MAX_COLS),
            ("colBreaks", &self.breaks[1], MAX_ROWS),
        ] {
            let mut list = Element::new(name);
            for (place, ends, is_own) in breaks.iter().take(MAX_BREAKS) {
                let mut e = Element::new("brk").with("id", place);
                let (from, to) = ends.unwrap_or((0, count - 1));
                if from > 0 {
                    e.set_attr("min", &from.to_string());
                }
                // The end of an older sheet is the end of the new one.
                let to = if matches!(to, 0xFF | 0xFFFF) {
                    count - 1
                } else {
                    to
                };
                e.set_attr("max", &to.to_string());
                if *is_own {
                    e.set_attr("man", "1");
                }
                list.push(e);
            }
            let own = breaks.iter().take(MAX_BREAKS).filter(|b| b.2).count();
            if own > 0 {
                list.set_attr("manualBreakCount", &own.to_string());
            }
            sheet.add_list(list, true);
        }
    }

    fn write_texts(&self, sheet: &mut Sheet) {
        const NAMES: [&str; 6] = [
            "oddHeader",
            "oddFooter",
            "evenHeader",
            "evenFooter",
            "firstHeader",
            "firstFooter",
        ];
        let mut e = Element::new("headerFooter");
        for (name, is_on, value) in [
            ("differentOddEven", self.has_even, "1"),
            ("differentFirst", self.has_first, "1"),
            ("scaleWithDoc", self.keeps_size, "0"),
            ("alignWithMargins", self.ignores_margins, "0"),
        ] {
            if is_on {
                e.set_attr(name, value);
            }
        }
        for (name, text) in NAMES.into_iter().zip(&self.texts) {
            if !text.is_empty() {
                e.push(text_element(name.into(), text));
            }
        }
        if !e.children.is_empty() || e.attrs().next().is_some() {
            sheet.add(e);
        }
    }
}
