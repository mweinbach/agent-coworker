//! How a sheet is printed.

use serde::Deserialize;

use super::objects::absolute;
use super::ops::{Action, present};
use super::{Editor, element};
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::xml::Element;

const MAX_BREAKS: usize = 1_000;
const MAX_AREAS: usize = 100;
/// The papers of the format that have a name here, with their number in the file.
pub const PAPERS: [(&str, u32); 16] = [
    ("letter", 1),
    ("tabloid", 3),
    ("ledger", 4),
    ("legal", 5),
    ("statement", 6),
    ("executive", 7),
    ("a3", 8),
    ("a4", 9),
    ("a5", 11),
    ("b4", 12),
    ("b5", 13),
    ("folio", 14),
    ("envelope_10", 20),
    ("envelope_dl", 27),
    ("envelope_c5", 28),
    ("envelope_monarch", 37),
];

/// The parts of a page setup that are asked for less often.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageMore {
    /// Inches.
    pub margins: Option<Margins>,
    pub center_vertically: Option<bool>,
    pub headings: Option<bool>,
    pub black_and_white: Option<bool>,
    pub draft: Option<bool>,
    pub across_first: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    pub first_page: Option<Option<u32>>,
    /// Rows and columns that start a new page. They replace the ones before.
    pub row_breaks: Option<Vec<u32>>,
    pub column_breaks: Option<Vec<String>>,
    /// Prints with `scale` again instead of fitting pages.
    #[serde(default)]
    pub no_fit: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Margins {
    pub left: Option<f64>,
    pub right: Option<f64>,
    pub top: Option<f64>,
    pub bottom: Option<f64>,
    pub header: Option<f64>,
    pub footer: Option<f64>,
}

impl Margins {
    fn apply(&self, root: &mut Element) -> Result<(), String> {
        let own = root.ensure_ordered("pageMargins", ORDER);
        for (name, value, usual) in [
            ("left", self.left, "0.7"),
            ("right", self.right, "0.7"),
            ("top", self.top, "0.75"),
            ("bottom", self.bottom, "0.75"),
            ("header", self.header, "0.3"),
            ("footer", self.footer, "0.3"),
        ] {
            match value {
                Some(value) if !(0.0..=20.0).contains(&value) => {
                    return Err("Margins are between 0 and 20 inches.".into());
                }
                Some(value) => own.set_attr(name, &value.to_string()),
                // The file needs all of them.
                None if own.attr(name).is_none() => own.set_attr(name, usual),
                None => {}
            }
        }
        Ok(())
    }
}

/// Writes a list of page breaks, or none for an empty one.
fn set_breaks(root: &mut Element, name: &str, at: &[u32], end: u32) -> Result<(), String> {
    root.remove_all(name);
    let mut at: Vec<u32> = at.iter().copied().filter(|b| *b > 0).collect();
    at.sort_unstable();
    at.dedup();
    if at.len() > MAX_BREAKS {
        return Err(format!("A sheet has at most {MAX_BREAKS} page breaks."));
    }
    if at.is_empty() {
        return Ok(());
    }
    let prefix = root.prefix().to_owned();
    let mut list = element(&prefix, name)
        .with("count", at.len())
        .with("manualBreakCount", at.len());
    for id in at {
        list.push(
            element(&prefix, "brk")
                .with("id", id)
                .with("max", end - 1)
                .with("man", 1),
        );
    }
    root.insert_ordered(list, ORDER);
    Ok(())
}

impl PageMore {
    fn apply(&self, root: &mut Element) -> Result<(), String> {
        if let Some(margins) = &self.margins {
            margins.apply(root)?;
        }
        for (name, value) in [
            ("verticalCentered", self.center_vertically),
            ("headings", self.headings),
        ] {
            if let Some(value) = value {
                let options = root.ensure_ordered("printOptions", ORDER);
                options.set_attr(name, if value { "1" } else { "0" });
            }
        }
        let mut settings = Vec::new();
        for (name, value) in [
            ("blackAndWhite", self.black_and_white),
            ("draft", self.draft),
        ] {
            settings.extend(value.map(|v| (name, v.then(|| "1".to_owned()))));
        }
        if let Some(is_across) = self.across_first {
            settings.push(("pageOrder", is_across.then(|| "overThenDown".to_owned())));
        }
        if let Some(first) = self.first_page {
            settings.push(("firstPageNumber", first.map(|n| n.to_string())));
            settings.push(("useFirstPageNumber", first.map(|_| "1".to_owned())));
        }
        if !settings.is_empty() {
            let page = root.ensure_ordered("pageSetup", ORDER);
            for (name, value) in settings {
                match value {
                    Some(value) => page.set_attr(name, &value),
                    None => page.remove_attr(name),
                }
            }
        }
        if self.no_fit
            && let Some(properties) = root.child_mut("sheetPr")
            && let Some(page) = properties.child_mut("pageSetUpPr")
        {
            page.remove_attr("fitToPage");
        }
        if let Some(rows) = &self.row_breaks {
            // The number of the row above, counted from 1, is that of the new page counted from 0.
            let at: Vec<u32> = rows.iter().map(|r| r.saturating_sub(1)).collect();
            if at.iter().any(|r| *r >= MAX_ROWS) {
                return Err("There are not that many rows.".into());
            }
            set_breaks(root, "rowBreaks", &at, MAX_COLS)?;
        }
        if let Some(columns) = &self.column_breaks {
            let mut at = Vec::new();
            for column in columns.iter().take(MAX_BREAKS + 1) {
                let area = Area::parse(&format!("{column}1"));
                let area = area.ok_or_else(|| {
                    format!("\"{column}\" is not a column. Write it in letters, such as \"D\".")
                })?;
                at.push(area.left);
            }
            set_breaks(root, "colBreaks", &at, MAX_ROWS)?;
        }
        Ok(())
    }
}

impl Editor<'_> {
    pub fn page_setup(&mut self, action: &Action) -> Result<String, String> {
        let Action::PageSetup {
            sheet,
            orientation,
            paper,
            fit_width,
            fit_height,
            scale,
            print_area,
            repeat_rows,
            repeat_columns,
            gridlines,
            center,
            header,
            footer,
            more,
        } = action
        else {
            return Err("This is not a page setup.".into());
        };
        let sheet = self.sheet(sheet)?;
        let paper = match paper.as_deref() {
            None => None,
            Some(name) => {
                let known = PAPERS.iter().find(|p| p.0 == name).map(|p| p.1);
                Some(known.ok_or_else(|| {
                    let names: Vec<&str> = PAPERS.iter().map(|p| p.0).collect();
                    format!(
                        "\"{name}\" is not a paper. Use one of: {}.",
                        names.join(", ")
                    )
                })?)
            }
        };
        if let Some(orientation) = orientation
            && !["portrait", "landscape"].contains(&orientation.as_str())
        {
            return Err("\"orientation\" is portrait or landscape.".into());
        }
        if scale.is_some_and(|s| !(10..=400).contains(&s)) {
            return Err("\"scale\" is a percentage between 10 and 400.".into());
        }
        let root = &mut self.xml_mut(sheet)?.doc.root;
        let fits = fit_width.is_some() || fit_height.is_some();
        if fits || scale.is_some() {
            let properties = root.ensure_ordered("sheetPr", ORDER);
            let page =
                properties.ensure_ordered("pageSetUpPr", &["tabColor", "outlinePr", "pageSetUpPr"]);
            if fits {
                page.set_attr("fitToPage", "1");
            } else {
                page.remove_attr("fitToPage");
            }
        }
        if fits || scale.is_some() || paper.is_some() || orientation.is_some() {
            let page = root.ensure_ordered("pageSetup", ORDER);
            // The settings of a printer driver would win over these.
            page.attrs()
                .map(|(name, _)| name.to_owned())
                .filter(|name| name.contains(':'))
                .collect::<Vec<_>>()
                .iter()
                .for_each(|name| page.remove_attr(name));
            if let Some(paper) = paper {
                page.set_attr("paperSize", &paper.to_string());
            }
            if let Some(orientation) = orientation {
                page.set_attr("orientation", orientation);
            }
            if let Some(scale) = scale {
                page.set_attr("scale", &scale.to_string());
            }
            if fits {
                page.set_attr("fitToWidth", &fit_width.unwrap_or(1).to_string());
                page.set_attr("fitToHeight", &fit_height.unwrap_or(0).to_string());
            }
        }
        for (name, value) in [("gridLines", gridlines), ("horizontalCentered", center)] {
            if let Some(value) = value {
                let options = root.ensure_ordered("printOptions", ORDER);
                options.set_attr(name, if *value { "1" } else { "0" });
            }
        }
        for (name, text) in [("oddHeader", header), ("oddFooter", footer)] {
            let Some(text) = text else { continue };
            let list = root.ensure_ordered("headerFooter", ORDER);
            list.remove_all(name);
            if !text.is_empty() {
                let text = if text.contains('&') {
                    text.clone()
                } else {
                    format!("&C{text}")
                };
                let e = element(list.prefix(), name).with_text(&text);
                list.insert_ordered(
                    e,
                    &[
                        "oddHeader",
                        "oddFooter",
                        "evenHeader",
                        "evenFooter",
                        "firstHeader",
                        "firstFooter",
                    ],
                );
            }
        }
        more.apply(root)?;
        if let Some(area) = print_area {
            let target = if area == "none" {
                None
            } else {
                let areas = area.split(',').take(MAX_AREAS);
                let areas: Result<Vec<String>, String> = areas
                    .map(|area| Ok(self.chart_range(area, sheet)?.0))
                    .collect();
                Some(areas?.join(","))
            };
            self.set_name("_xlnm.Print_Area", Some(sheet), target.as_deref())?;
        }
        if repeat_rows.is_some() || repeat_columns.is_some() {
            let name = self.quoted_name(sheet);
            let mut parts = Vec::new();
            if let Some(columns) = repeat_columns.as_ref().filter(|c| *c != "none") {
                let columns = if columns.contains(':') {
                    columns.clone()
                } else {
                    format!("{columns}:{columns}")
                };
                let area = Area::parse(&columns).filter(|a| a.is_all_rows());
                let area = area.ok_or("\"repeat_columns\" is written like \"A:B\".")?;
                parts.push(format!("{name}!{}", absolute(area)));
            }
            if let Some(rows) = repeat_rows.as_ref().filter(|r| *r != "none") {
                let rows = if rows.contains(':') {
                    rows.clone()
                } else {
                    format!("{rows}:{rows}")
                };
                let area = Area::parse(&rows).filter(|a| a.is_all_cols());
                let area = area.ok_or("\"repeat_rows\" is written like \"1:2\".")?;
                parts.push(format!("{name}!{}", absolute(area)));
            }
            let titles = Some(parts.join(",")).filter(|t| !t.is_empty());
            self.set_name("_xlnm.Print_Titles", Some(sheet), titles.as_deref())?;
        }
        Ok(format!(
            "Changed the page setup of sheet \"{}\".",
            self.sheet_name(sheet)
        ))
    }
}
