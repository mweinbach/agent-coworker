//! How a sheet is printed.

use serde_json::{Value as Json, json};

use super::super::convert::{to_bool, to_double, to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::{Thing, no_member, object};
use crate::sheets::edit::page::PAPERS;
use crate::sheets::model::Area;

/// The margins in the order of the workbook in memory, and their names in operations.
const MARGINS: [(&str, &str); 4] = [
    ("leftmargin", "left"),
    ("rightmargin", "right"),
    ("topmargin", "top"),
    ("bottommargin", "bottom"),
];
const ONE_HEADER: &str =
    "All pages of a sheet have the same header and footer here. Set them with PageSetup.CenterHeader.";
const SECTIONS: [(&str, char); 3] = [("left", 'L'), ("center", 'C'), ("right", 'R')];

/// Splits a header such as `&LName&CPage &P` into its three parts.
fn sections(text: &str) -> [String; 3] {
    let mut parts = [String::new(), String::new(), String::new()];
    // Text without a mark is in the middle.
    let mut at = 1;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if let Some(next) = chars.next_if(|n| SECTIONS.iter().any(|s| s.1 == *n)) {
                at = SECTIONS.iter().position(|s| s.1 == next).unwrap_or(1);
                continue;
            }
            parts[at].push(c);
            // Two signs in a row are one that is printed.
            parts[at].extend(chars.next());
            continue;
        }
        parts[at].push(c);
    }
    parts
}

fn joined(parts: &[String; 3]) -> String {
    let parts = SECTIONS
        .iter()
        .zip(parts)
        .filter(|(_, text)| !text.is_empty());
    parts
        .map(|((_, mark), text)| format!("&{mark}{text}"))
        .collect()
}

/// Which header or footer a member means, and which part of it.
fn section_of(name: &str) -> Option<(bool, usize)> {
    let (is_header, side) = match (name.strip_suffix("header"), name.strip_suffix("footer")) {
        (Some(side), _) => (true, side),
        (_, Some(side)) => (false, side),
        _ => return None,
    };
    SECTIONS
        .iter()
        .position(|s| s.0 == side)
        .map(|at| (is_header, at))
}

impl Machine<'_> {
    pub(super) fn page_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        if name == "parent" {
            return object(Thing::Sheet(sheet));
        }
        if matches!(
            name,
            "leftheaderpicture" | "centerheaderpicture" | "rightheaderpicture"
        ) || name.ends_with("footerpicture")
        {
            return self.refuse("use other files (pictures in headers and footers)");
        }
        args.all();
        if matches!(name, "evenpage" | "firstpage") {
            return object(Thing::Feature(Feature::OtherPage));
        }
        self.excel.book.refresh()?;
        let index = self.excel.book.index(sheet)?;
        let page = &self.excel.book.model.sheets[index].page;
        let stored = |name: &str| {
            let names = self.excel.book.model.names.iter();
            let found = names
                .into_iter()
                .find(|n| n.name.eq_ignore_ascii_case(name) && n.sheet == Some(index));
            let areas = found.map(|n| {
                n.formula
                    .split(',')
                    .filter_map(|p| Some(p.rsplit_once('!')?.1.to_owned()))
                    .collect()
            });
            areas.unwrap_or_else(Vec::<String>::new)
        };
        if let Some((is_header, at)) = section_of(name) {
            let text = if is_header {
                &page.header
            } else {
                &page.footer
            };
            return Ok(sections(text)[at].as_str().into());
        }
        if let Some(at) = MARGINS.iter().position(|m| m.0 == name) {
            return Ok(points(page.margins[at]));
        }
        Ok(match name {
            "orientation" => Value::Long(if page.landscape { 2 } else { 1 }),
            "papersize" => Value::Long(page.paper as i32),
            "zoom" => match page.fit {
                Some(_) => Value::Bool(false),
                None => Value::Long(page.scale as i32),
            },
            "fittopageswide" | "fittopagestall" => {
                let (wide, tall) = page.fit.unwrap_or((1, 1));
                match if name == "fittopageswide" { wide } else { tall } {
                    0 => Value::Bool(false),
                    count => count.into(),
                }
            }
            "printgridlines" => page.gridlines.into(),
            "printheadings" => page.headings.into(),
            "centerhorizontally" => page.center_horizontally.into(),
            "centervertically" => page.center_vertically.into(),
            "blackandwhite" => page.black_and_white.into(),
            "draft" => page.draft.into(),
            "order" => Value::Long(if page.over_then_down { 2 } else { 1 }),
            "firstpagenumber" => page.first_page.map_or(Value::Long(-4105), Value::from),
            "headermargin" => points(page.edges[0]),
            "footermargin" => points(page.edges[1]),
            "printcomments" => Value::Long(-4142),
            "printerrors" => Value::Long(0),
            "printnotes" | "oddandevenpagesheaderfooter" | "differentfirstpageheaderfooter" => {
                Value::Bool(false)
            }
            "scalewithdocheaderfooter" | "alignmarginsheaderfooter" => Value::Bool(true),
            "printarea" => stored("_xlnm.Print_Area").join(",").into(),
            "printtitlerows" | "printtitlecolumns" => {
                let is_rows = name == "printtitlerows";
                let parts = stored("_xlnm.Print_Titles");
                let area = |p: &String| Area::parse(&p.replace('$', ""));
                let found = parts.iter().find(|p| {
                    area(p).is_some_and(|a| {
                        if is_rows {
                            a.is_all_cols()
                        } else {
                            a.is_all_rows()
                        }
                    })
                });
                found.map_or("", String::as_str).into()
            }
            _ => return no_member(),
        })
    }

    pub(super) fn page_put(&mut self, sheet: u32, name: &str, value: Value) -> Res<()> {
        let value = self.plain(value)?;
        if let Some((is_header, at)) = section_of(name) {
            let key = if is_header { "header" } else { "footer" };
            let mut parts = sections(&self.page_text(sheet, key)?);
            let text = to_text(&value)?;
            if *parts[at] == *text {
                return Ok(());
            }
            parts[at] = text.to_string();
            return self.set_page(sheet, key, joined(&parts).into());
        }
        let margin = MARGINS.iter().find(|m| m.0 == name).map(|m| m.1);
        let margin = margin.or(match name {
            "headermargin" => Some("header"),
            "footermargin" => Some("footer"),
            _ => None,
        });
        if let Some(margin) = margin {
            let inches = to_double(&value)? / 72.0;
            if !(0.0..=20.0).contains(&inches) {
                return Err(Fault::excel("This margin does not fit on a page."));
            }
            // Points such as 50.4 are not exact in inches.
            let inches = (inches * 1e6).round() / 1e6;
            let mut margins = self.waiting_page(sheet, "margins")?;
            if margins.is_null() {
                margins = json!({});
            }
            margins[margin] = inches.into();
            return self.set_page(sheet, "margins", margins);
        }
        let is_off = matches!(value, Value::Bool(false));
        match name {
            "orientation" => {
                let orientation = if to_long(&value)? == 2 {
                    "landscape"
                } else {
                    "portrait"
                };
                self.set_page(sheet, "orientation", orientation.into())
            }
            "papersize" => {
                let number = to_long(&value)?;
                let paper = PAPERS.iter().find(|p| i64::from(p.1) == i64::from(number));
                let paper = paper
                    .ok_or_else(|| Fault::excel("This size of paper cannot be chosen here."))?;
                self.set_page(sheet, "paper", paper.0.into())
            }
            "zoom" => {
                let (wide, tall) = self.page_fit(sheet)?;
                if is_off {
                    self.set_fit(sheet, wide, tall)
                } else {
                    self.start_page(sheet, &["fit_width", "fit_height"])?;
                    self.set_page(sheet, "no_fit", true.into())?;
                    self.set_page(sheet, "scale", to_long(&value)?.into())
                }
            }
            "fittopageswide" | "fittopagestall" => {
                let count = if is_off { 0 } else { to_long(&value)?.max(0) } as u32;
                let (wide, tall) = self.page_fit(sheet)?;
                match name {
                    "fittopageswide" => self.set_fit(sheet, count, tall),
                    _ => self.set_fit(sheet, wide, count),
                }
            }
            "printgridlines" => self.set_page(sheet, "gridlines", to_bool(&value)?.into()),
            "centerhorizontally" => self.set_page(sheet, "center", to_bool(&value)?.into()),
            "centervertically" => {
                self.set_page(sheet, "center_vertically", to_bool(&value)?.into())
            }
            "printheadings" => self.set_page(sheet, "headings", to_bool(&value)?.into()),
            "blackandwhite" => self.set_page(sheet, "black_and_white", to_bool(&value)?.into()),
            "draft" => self.set_page(sheet, "draft", to_bool(&value)?.into()),
            "order" => self.set_page(sheet, "across_first", (to_long(&value)? == 2).into()),
            "firstpagenumber" => {
                let number = u32::try_from(to_long(&value)?).ok();
                self.set_page(sheet, "first_page", number.into())
            }
            "printarea" => {
                let area = to_text(&value)?.replace('$', "");
                let area = if area.is_empty() || is_off {
                    "none".to_owned()
                } else {
                    area
                };
                self.set_page(sheet, "print_area", area.into())
            }
            "printtitlerows" | "printtitlecolumns" => {
                let lines = to_text(&value)?.replace('$', "");
                let lines = match lines.is_empty() || is_off {
                    true => "none".to_owned(),
                    false => lines,
                };
                let is_rows = name == "printtitlerows";
                // Both are one entry of the file, so the other one has to be said again.
                let (key, other, other_name) = match is_rows {
                    true => ("repeat_rows", "repeat_columns", "printtitlecolumns"),
                    false => ("repeat_columns", "repeat_rows", "printtitlerows"),
                };
                if self.waiting_page(sheet, other)?.is_null() {
                    let kept = self.page_get(sheet, other_name, &Args::default())?;
                    let kept = to_text(&kept)?.replace('$', "");
                    if !kept.is_empty() {
                        self.set_page(sheet, other, kept.into())?;
                    }
                }
                self.set_page(sheet, key, lines.into())
            }
            "oddandevenpagesheaderfooter" | "differentfirstpageheaderfooter" => {
                if self.truth(&value, false)? {
                    self.excel.note(ONE_HEADER);
                }
                Ok(())
            }
            "printquality"
            | "printcomments"
            | "printerrors"
            | "printnotes"
            | "scalewithdocheaderfooter"
            | "alignmarginsheaderfooter" => Ok(()),
            _ => no_member(),
        }
    }

    /// The macro recorder empties these headers for each page setup, which changes nothing.
    pub(super) fn other_page_put(&mut self, name: &str, value: &Value) -> Res<()> {
        if name != "text" && section_of(name).is_none() {
            return no_member();
        }
        match self.text(value)?.is_empty() {
            true => Ok(()),
            false => Err(Fault::with(438, ONE_HEADER)),
        }
    }

    fn set_page(&mut self, sheet: u32, key: &str, value: Json) -> Res<()> {
        self.set_on_sheet("page_setup", sheet, key, value)
    }

    /// What the macro just said about a page and what is not in the workbook yet.
    fn waiting_page(&self, sheet: u32, key: &str) -> Res<Json> {
        let name = self.excel.book.sheet(sheet)?.name.as_str();
        let last = self
            .excel
            .book
            .last_logged()
            .map(|at| self.excel.book.logged(at));
        let own = last.filter(|op| op["op"] == "page_setup" && op["sheet"] == name);
        Ok(own.and_then(|op| op.get(key)).cloned().unwrap_or_default())
    }

    /// Takes settings back that the last operation has, when others take their place.
    fn start_page(&mut self, sheet: u32, without: &[&str]) -> Res<()> {
        for key in without {
            if self.waiting_page(sheet, key)?.is_null() {
                continue;
            }
            if let Some(at) = self.excel.book.last_logged() {
                self.excel.book.revise(at, |op| {
                    if let Json::Object(op) = op {
                        op.remove(*key);
                    }
                })?;
            }
        }
        Ok(())
    }

    /// The header or the footer with all three parts.
    fn page_text(&mut self, sheet: u32, key: &str) -> Res<String> {
        if let Json::String(text) = self.waiting_page(sheet, key)? {
            return Ok(text);
        }
        self.excel.book.refresh()?;
        let page = &self.excel.book.sheet(sheet)?.page;
        Ok(if key == "header" {
            page.header.clone()
        } else {
            page.footer.clone()
        })
    }

    /// How many pages the sheet is fitted to, across and down.
    fn page_fit(&mut self, sheet: u32) -> Res<(u32, u32)> {
        let wide = self.waiting_page(sheet, "fit_width")?.as_u64();
        let tall = self.waiting_page(sheet, "fit_height")?.as_u64();
        if let (Some(wide), Some(tall)) = (wide, tall) {
            return Ok((wide as u32, tall as u32));
        }
        self.excel.book.refresh()?;
        Ok(self.excel.book.sheet(sheet)?.page.fit.unwrap_or((1, 1)))
    }

    fn set_fit(&mut self, sheet: u32, wide: u32, tall: u32) -> Res<()> {
        self.start_page(sheet, &["scale", "no_fit"])?;
        self.set_page(sheet, "fit_width", wide.into())?;
        self.set_page(sheet, "fit_height", tall.into())
    }
}

pub(super) fn other_page_get(name: &str) -> Res {
    match name {
        "text" => Ok("".into()),
        name if section_of(name).is_some() => object(Thing::Feature(Feature::OtherPage)),
        _ => no_member(),
    }
}

/// A length of the file, in the unit of macros.
fn points(inches: f32) -> Value {
    // The file has decimal numbers, which are not exact in memory.
    Value::Double((f64::from(inches) * 72.0 * 1e3).round() / 1e3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_have_three_parts() {
        assert_eq!(
            sections("&LA&CB && C&R&P"),
            ["A", "B && C", "&P"].map(String::from)
        );
        assert_eq!(sections("Title"), ["", "Title", ""].map(String::from));
        assert_eq!(joined(&sections("&LA&R&D")), "&LA&R&D");
    }
}
