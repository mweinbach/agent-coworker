//! Other workbooks that formulas take values from. The file has a copy of the values it needs.

use super::Reader;
use super::formulas::OutsideBook;
use super::text::read;
use super::values::{date, duration, repeat};
use crate::sheets::model::{ErrorKind, MAX_COLS, MAX_ROWS};
use crate::sheets::older::outside::{Known, Outside};
use crate::sheets::xml::Element;

/// Values that all other workbooks together may have.
const MAX_KNOWN: usize = 1_000_000;

/// The copy of a sheet of another workbook while it is read.
pub struct Copy {
    /// The workbook and the sheet, or none when formulas cannot name it any more.
    place: Option<(usize, usize)>,
    row: u32,
}

impl OutsideBook {
    pub fn into_link(self) -> Outside {
        let mut cells = self.cells;
        cells.sort_by_key(|c| (c.0, c.1, c.2));
        cells.dedup_by_key(|c| (c.0, c.1, c.2));
        Outside::Book {
            address: self.address,
            sheets: self.sheets,
            names: Vec::new(),
            cells,
        }
    }
}

impl Reader<'_, '_> {
    pub fn start_copy(&mut self, address: &str, sheet: &str) -> Copy {
        let sheet = sheet.trim_matches('\'').replace("''", "'");
        Copy {
            place: self.formulas.outside(address, &sheet),
            row: 0,
        }
    }

    pub fn read_copy(&mut self, e: &Element, copy: &mut Copy) -> Result<(), String> {
        let rows = repeat(e, "table:number-rows-repeated").min(MAX_ROWS - copy.row);
        let first = copy.row;
        copy.row += rows;
        let Some((book, sheet)) = copy.place else {
            return Ok(());
        };
        let mut col = 0;
        for cell in e.elements() {
            let columns = repeat(cell, "table:number-columns-repeated").min(MAX_COLS - col);
            let value = known(cell);
            if value != Known::Empty {
                for row in first..first + rows {
                    for col in col..col + columns {
                        self.spend(1)?;
                        let cells = &mut self.formulas.outside[book - 1].cells;
                        if cells.len() >= MAX_KNOWN {
                            return Ok(());
                        }
                        cells.push((sheet, row, col, value.clone()));
                    }
                }
            }
            col += columns;
        }
        Ok(())
    }
}

fn known(e: &Element) -> Known {
    let text = || read(e).map(|t| t.plain()).unwrap_or_default();
    match e.attr("office:value-type").as_deref() {
        Some("float" | "percentage" | "currency") => {
            e.number("office:value").map_or(Known::Empty, Known::Number)
        }
        Some("date") => {
            let value = e.attr("office:date-value").and_then(|d| date(&d, false));
            value.map_or(Known::Empty, Known::Number)
        }
        Some("time") => {
            let value = e.attr("office:time-value").and_then(|t| duration(&t));
            value.map_or(Known::Empty, Known::Number)
        }
        Some("boolean") => Known::Bool(e.flag("office:boolean-value", false)),
        Some("string") => {
            let text = e.attr("office:string-value").unwrap_or_else(text);
            match ErrorKind::parse(&text) {
                Some(error) => Known::Error(error.as_str()),
                None => Known::Text(text),
            }
        }
        _ => Known::Empty,
    }
}
