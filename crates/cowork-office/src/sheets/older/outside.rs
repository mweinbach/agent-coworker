//! Other workbooks and programs that formulas take values from, with the values they had last.

use super::book::Links;
use super::bytes::{Bytes, error_name};
use super::formula::sheet_prefix;
use crate::sheets::model::cell_name;
use crate::sheets::package::RELATIONSHIPS;
use crate::sheets::sheet_xml::text_element;
use crate::sheets::xml::Element;

/// A value from outside.
#[derive(Debug, Clone, PartialEq)]
pub enum Known {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(&'static str),
}

/// A name in another workbook.
pub struct OutsideName {
    pub name: String,
    pub formula: Option<String>,
    /// The sheet it belongs to.
    pub sheet: Option<usize>,
}

/// An item of another program, with the values it had.
#[derive(Default)]
pub struct Item {
    pub name: String,
    pub is_ole: bool,
    pub updates: bool,
    pub is_picture: bool,
    pub rows: usize,
    pub cols: usize,
    pub values: Vec<Known>,
}

pub enum Outside {
    Book {
        address: String,
        sheets: Vec<String>,
        names: Vec<OutsideName>,
        /// Sorted by sheet, row, and column.
        cells: Vec<(usize, u32, u32, Known)>,
    },
    Program {
        service: String,
        topic: String,
        items: Vec<Item>,
    },
    Object {
        address: String,
        program: String,
        items: Vec<Item>,
    },
}

const PATH: &str = "externalLinkPath";

impl Outside {
    pub fn element(&self, links: &mut Links) -> Element {
        match self {
            Self::Book {
                address,
                sheets,
                names,
                cells,
            } => {
                let id = links.add_outside(PATH, address);
                let mut e = Element::new("externalBook").with("r:id", id);
                let mut list = Element::new("sheetNames");
                for name in sheets {
                    list.push(Element::new("sheetName").with("val", name));
                }
                if !sheets.is_empty() {
                    e.push(list);
                }
                let mut list = Element::new("definedNames");
                for name in names {
                    let mut item = Element::new("definedName").with("name", &name.name);
                    if let Some(formula) = &name.formula {
                        item.set_attr("refersTo", &format!("={formula}"));
                    }
                    if let Some(sheet) = name.sheet {
                        item.set_attr("sheetId", &sheet.to_string());
                    }
                    list.push(item);
                }
                if !names.is_empty() {
                    e.push(list);
                }
                let sets = cells.chunk_by(|a, b| a.0 == b.0);
                let mut list = Element::new("sheetDataSet");
                for cells in sets.filter(|c| c[0].0 < sheets.len()) {
                    let mut data = Element::new("sheetData").with("sheetId", cells[0].0);
                    for cells in cells.chunk_by(|a, b| a.1 == b.1) {
                        let mut row = Element::new("row").with("r", cells[0].1 + 1);
                        for (_, r, c, value) in cells {
                            row.push(known_cell(*r, *c, value));
                        }
                        data.push(row);
                    }
                    list.push(data);
                }
                if !list.children.is_empty() {
                    e.push(list);
                }
                e
            }
            Self::Program {
                service,
                topic,
                items,
            } => {
                let mut list = Element::new("ddeItems");
                for item in items {
                    let mut e = item.element("ddeItem");
                    if item.is_ole {
                        e.set_attr("ole", "1");
                    }
                    let mut values = Element::new("values")
                        .with("rows", item.rows)
                        .with("cols", item.cols);
                    for value in &item.values {
                        values.push(known_value(value));
                    }
                    if !item.values.is_empty() {
                        e.push(values);
                    }
                    list.push(e);
                }
                Element::new("ddeLink")
                    .with("ddeService", service)
                    .with("ddeTopic", topic)
                    .with_child(list)
            }
            Self::Object {
                address,
                program,
                items,
            } => {
                let id = links.add_outside(&format!("{RELATIONSHIPS}/oleObject"), address);
                let mut list = Element::new("oleItems");
                for item in items {
                    list.push(item.element("oleItem"));
                }
                Element::new("oleLink")
                    .with("r:id", id)
                    .with("progId", program)
                    .with_child(list)
            }
        }
    }
}

impl Item {
    fn element(&self, name: &str) -> Element {
        let mut e = Element::new(name).with("name", &self.name);
        if self.updates {
            e.set_attr("advise", "1");
        }
        if self.is_picture {
            e.set_attr("preferPic", "1");
        }
        e
    }
}

fn known_cell(row: u32, col: u32, value: &Known) -> Element {
    let mut e = Element::new("cell").with("r", cell_name(row, col));
    let (kind, text) = match value {
        Known::Empty => return e,
        Known::Number(v) => (None, crate::sheets::edit::format_number(*v)),
        Known::Text(text) => (Some("str"), text.clone()),
        Known::Bool(v) => (Some("b"), u8::from(*v).to_string()),
        Known::Error(name) => (Some("e"), (*name).to_owned()),
    };
    if let Some(kind) = kind {
        e.set_attr("t", kind);
    }
    e.push(text_element("v".into(), &text));
    e
}

fn known_value(value: &Known) -> Element {
    let (kind, text) = match value {
        Known::Empty => ("nil", String::new()),
        Known::Number(v) => ("n", crate::sheets::edit::format_number(*v)),
        Known::Text(text) => ("str", text.clone()),
        Known::Bool(v) => ("b", u8::from(*v).to_string()),
        Known::Error(name) => ("e", (*name).to_owned()),
    };
    Element::new("value")
        .with("t", kind)
        .with_child(text_element("val".into(), &text))
}

/// The place that a name in another workbook stands for.
pub fn read_place(b: &mut Bytes<'_>, sheets: &[String]) -> Option<String> {
    let kind = b.u8()?;
    if kind == 0x1C {
        return Some(error_name(b.u8()?).into());
    }
    let (first, last) = (b.i16()?, b.i16()?);
    let name = |i: i16| sheets.get(usize::try_from(i).ok()?).map(String::as_str);
    let prefix = sheet_prefix(None, name(first)?, name(last));
    let place = |row: u16, col: u16| {
        let cell = cell_name(row.into(), (col & 0x3FFF).into());
        let split = cell.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
        let (letters, digits) = cell.split_at(split);
        let mark = |bit: u16| if col & bit == 0 { "$" } else { "" };
        format!("{}{letters}{}{digits}", mark(0x4000), mark(0x8000))
    };
    Some(match kind {
        0x3A => format!("{prefix}!{}", place(b.u16()?, b.u16()?)),
        0x3B => {
            let rows = (b.u16()?, b.u16()?);
            let cols = (b.u16()?, b.u16()?);
            format!(
                "{prefix}!{}:{}",
                place(rows.0, cols.0),
                place(rows.1, cols.1)
            )
        }
        _ => format!("{prefix}!#REF!"),
    })
}
