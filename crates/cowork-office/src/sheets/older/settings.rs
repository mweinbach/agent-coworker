//! The settings of a sheet, such as its columns, views, protection, and paper.

use super::book::{Book, Sheet};
use super::links::{Link, add_links};
use super::print::Page;
use crate::sheets::model::{Area, MAX_ROWS};
use crate::sheets::xml::Element;

/// Everything about a sheet but its cells and what floats above them.
#[derive(Default)]
pub struct Settings {
    pub properties: Element,
    pub outline: Element,
    pub fits_page: bool,
    pub row_format: Element,
    pub has_row_height: bool,
    pub columns: Vec<Element>,
    pub base_width: Option<u16>,
    pub usual_width: Option<f64>,
    pub levels: (u16, u16),
    pub views: Vec<Element>,
    pub protection: Element,
    pub is_protected: bool,
    pub page: Page,
    pub merges: Vec<Area>,
    pub links: Vec<Link>,
    pub is_dialog: bool,
    pub calculation: Element,
    pub is_counted: bool,
}

impl Settings {
    pub fn write_chart(self, sheet: &mut Sheet, book: &Book) {
        let mut properties = self.properties;
        properties.name = "sheetPr".into();
        if properties.attrs().next().is_some() || !properties.children.is_empty() {
            sheet.add(properties);
        }
        let mut views = Element::new("sheetViews");
        for (i, old) in self.views.iter().take(book.windows.max(1)).enumerate() {
            let mut view = Element::new("sheetView");
            for name in ["tabSelected", "zoomScale"] {
                if let Some(value) = old.attr(name) {
                    view.set_attr(name, &value);
                }
            }
            views.push(view.with("workbookViewId", i).with("zoomToFit", "1"));
        }
        if self.views.is_empty() {
            views.push(Element::new("sheetView").with("workbookViewId", "0"));
        }
        sheet.add_list(views, false);
        let mut page = self.page;
        // Excel prints a chart on its own sheet across the page.
        page.setup
            .get_or_insert_with(|| Element::new("pageSetup").with("orientation", "landscape"));
        page.write(sheet);
    }

    /// Adds everything to the new sheet, with `looks` for the new number of each cell format.
    pub fn write(self, sheet: &mut Sheet, looks: &[u32], book: &mut Book) {
        let mut properties = self.properties;
        properties.name = "sheetPr".into();
        if self.outline.attrs().next().is_some() {
            let mut outline = self.outline;
            outline.name = "outlinePr".into();
            properties.push(outline);
        }
        let mut page = Element::new("pageSetUpPr");
        if self.page.shows_breaks == Some(false) {
            page.set_attr("autoPageBreaks", "0");
        }
        if self.fits_page {
            page.set_attr("fitToPage", "1");
        }
        if page.attrs().next().is_some() {
            properties.push(page);
        }
        if properties.attrs().next().is_some() || !properties.children.is_empty() {
            sheet.add(properties);
        }
        let mut views = Element::new("sheetViews");
        for (i, view) in self.views.into_iter().enumerate() {
            // A sheet has one view for each window of the workbook.
            if i >= book.windows.max(1) {
                break;
            }
            let mut view = view;
            view.remove_attr("frozen");
            views.push(view.with("workbookViewId", i));
        }
        sheet.add_list(views, false);
        let mut format = self.row_format;
        format.name = "sheetFormatPr".into();
        if !self.has_row_height {
            format.set_attr("defaultRowHeight", "12.75");
        }
        if let Some(width) = self.base_width.filter(|w| *w != 8 && *w <= 255) {
            format.set_attr("baseColWidth", &width.to_string());
        }
        if let Some(width) = self.usual_width {
            format.set_attr("defaultColWidth", &width.min(255.0).to_string());
        }
        for (name, level) in [
            ("outlineLevelRow", self.levels.0),
            ("outlineLevelCol", self.levels.1),
        ] {
            if level > 1 {
                format.set_attr(name, &(level - 1).min(7).to_string());
            }
        }
        sheet.add(format);
        sheet.add_list(column_list(self.columns, looks), false);
        if self.is_protected {
            let mut protection = self.protection;
            protection.name = "sheetProtection".into();
            protection.set_attr("sheet", "1");
            sheet.add(protection);
        }
        let mut merges = Element::new("mergeCells");
        for area in without_overlaps(self.merges) {
            merges.push(Element::new("mergeCell").with("ref", area));
        }
        sheet.add_list(merges, true);
        add_links(sheet, self.links);
        self.page.write(sheet);
        // The first sheet speaks for the workbook.
        if book.calculation.is_none() {
            book.calculation = Some(self.calculation);
        }
    }
}

/// Columns that look the same. The first and the last count from one.
pub fn column(first: u32, last: u32, width: f64, look: u32, flags: u16) -> Element {
    let mut e = Element::new("col")
        .with("min", first)
        .with("max", last)
        .with("width", width.min(255.0))
        .with("style", look);
    for (bit, name) in [
        (0, "hidden"),
        (1, "customWidth"),
        (2, "bestFit"),
        (3, "phonetic"),
        (12, "collapsed"),
    ] {
        if flags >> bit & 1 != 0 {
            e.set_attr(name, "1");
        }
    }
    let level = flags >> 8 & 7;
    if level > 0 {
        e.set_attr("outlineLevel", &level.to_string());
    }
    e
}

/// Columns in order, each only once, with the new numbers of their looks.
fn column_list(mut columns: Vec<Element>, looks: &[u32]) -> Element {
    let place = |e: &Element| e.number("min").unwrap_or(0.0) as u32;
    columns.sort_by_key(place);
    let mut list = Element::new("cols");
    let mut last = 0;
    for mut column in columns {
        if place(&column) <= last {
            continue;
        }
        last = column.number("max").unwrap_or(0.0) as u32;
        let look = column.index("style").and_then(|i| looks.get(i));
        match look {
            Some(look) if *look > 0 => column.set_attr("style", &look.to_string()),
            _ => column.remove_attr("style"),
        }
        list.push(column);
    }
    list
}

/// Excel refuses a file in which joined cells overlap.
pub fn without_overlaps(areas: Vec<Area>) -> Vec<Area> {
    let mut areas: Vec<Area> = areas
        .into_iter()
        .filter(|a| a.cells() > 1 && a.bottom < MAX_ROWS)
        .collect();
    areas.sort_by_key(|a| (a.top, a.left));
    let mut kept: Vec<Area> = Vec::new();
    // Only areas that reach down to the row of the next one can touch it.
    let mut open: Vec<Area> = Vec::new();
    for area in areas {
        open.retain(|o| o.bottom >= area.top);
        if open.iter().all(|o| o.intersect(area).is_none()) {
            open.push(area);
            kept.push(area);
        }
    }
    kept
}
