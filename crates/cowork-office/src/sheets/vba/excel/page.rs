//! How a sheet is printed.

use serde_json::{Value as Json, json};

use super::super::convert::{to_long, to_text};
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::no_member;
use crate::sheets::model::Area;

const PAPERS: [(i32, &str); 6] = [
    (1, "letter"),
    (3, "tabloid"),
    (5, "legal"),
    (8, "a3"),
    (9, "a4"),
    (11, "a5"),
];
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
    pub(super) fn page_get(&mut self, sheet: u32, name: &str) -> Res {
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
            "leftmargin" => Value::Double(f64::from(page.margins[0]) * 72.0),
            "rightmargin" => Value::Double(f64::from(page.margins[1]) * 72.0),
            "topmargin" => Value::Double(f64::from(page.margins[2]) * 72.0),
            "bottommargin" => Value::Double(f64::from(page.margins[3]) * 72.0),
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
            self.excel.book.refresh()?;
            let page = &self.excel.book.sheet(sheet)?.page;
            let old = if is_header {
                &page.header
            } else {
                &page.footer
            };
            let mut parts = sections(old);
            let text = to_text(&value)?;
            if *parts[at] == *text {
                return Ok(());
            }
            parts[at] = text.to_string();
            return self.set_page(
                sheet,
                if is_header { "header" } else { "footer" },
                joined(&parts).into(),
            );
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
                let paper = PAPERS.iter().find(|p| p.0 == number);
                let paper = paper
                    .ok_or_else(|| Fault::excel("This size of paper cannot be chosen here."))?;
                self.set_page(sheet, "paper", paper.1.into())
            }
            // The number of pages is set next.
            "zoom" if is_off => Ok(()),
            "zoom" => self.set_page(sheet, "scale", to_long(&value)?.into()),
            "fittopageswide" | "fittopagestall" => {
                let count = if is_off { 0 } else { to_long(&value)?.max(0) };
                self.excel.book.refresh()?;
                let old = self.excel.book.sheet(sheet)?.page.fit.unwrap_or((1, 1));
                let count = count as u32;
                let (wide, tall) = if name == "fittopageswide" {
                    (count, old.1)
                } else {
                    (old.0, count)
                };
                self.set_page(sheet, "fit_width", wide.into())?;
                self.set_page(sheet, "fit_height", tall.into())
            }
            "printgridlines" => self.set_page(
                sheet,
                "gridlines",
                super::super::convert::to_bool(&value)?.into(),
            ),
            "centerhorizontally" => self.set_page(
                sheet,
                "center",
                super::super::convert::to_bool(&value)?.into(),
            ),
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
                if lines.is_empty() || is_off {
                    return Ok(());
                }
                self.set_page(
                    sheet,
                    if name == "printtitlerows" {
                        "repeat_rows"
                    } else {
                        "repeat_columns"
                    },
                    lines.into(),
                )
            }
            "leftmargin" | "rightmargin" | "topmargin" | "bottommargin" | "headermargin"
            | "footermargin" => {
                self.excel.note("The margins of pages stay as they are.");
                Ok(())
            }
            "printheadings"
            | "centervertically"
            | "order"
            | "blackandwhite"
            | "draft"
            | "printquality"
            | "printcomments"
            | "printerrors"
            | "firstpagenumber"
            | "oddandevenpagesheaderfooter"
            | "differentfirstpageheaderfooter"
            | "scalewithdocheaderfooter"
            | "alignmarginsheaderfooter" => Ok(()),
            _ => no_member(),
        }
    }

    /// Adds a setting to the last operation when that is about the same sheet.
    fn set_page(&mut self, sheet: u32, key: &str, value: Json) -> Res<()> {
        let name = self.excel.book.sheet(sheet)?.name.clone();
        let last = self.excel.book.last_logged().filter(|at| {
            let op = self.excel.book.logged(*at);
            op["op"] == "page_setup" && op["sheet"] == name.as_str()
        });
        match last {
            Some(at) => self.excel.book.revise(at, |op| op[key] = value),
            None => {
                let mut op = json!({"op": "page_setup", "sheet": name});
                op[key] = value;
                self.excel.book.note(op);
                Ok(())
            }
        }
    }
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
