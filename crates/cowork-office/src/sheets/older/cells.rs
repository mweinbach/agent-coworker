//! Writes the rows of a sheet as text, compressed in pieces so that large sheets need little memory.

use std::fmt::Write as _;

use crate::sheets::edit::format_number;
use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS, col_name};
use crate::sheets::packed::Packed;
use crate::sheets::sheet_xml::escape_text;
use crate::sheets::xml::{Element, escape};

const PIECE_BYTES: usize = 1 << 20;
/// Pieces that are compressed at the same time.
const BATCH: usize = 16;

#[derive(Debug, Clone, Default)]
pub struct RowLook {
    /// Points.
    pub height: Option<f64>,
    pub has_own_height: bool,
    pub is_hidden: bool,
    pub level: u8,
    pub is_collapsed: bool,
    pub style: Option<u32>,
    pub is_thick_top: bool,
    pub is_thick_bottom: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Content<'t> {
    Empty,
    Number(f64),
    /// A place in the list of shared texts.
    Shared(u32),
    Text(&'t str),
    /// Text that is an element already, for texts with several looks.
    Rich(&'t Element),
    Bool(bool),
    Error(&'t str),
}

#[derive(Debug, Clone)]
pub enum Formula<'t> {
    Own(&'t str),
    /// The first cell of a formula that other cells use too.
    SharedStart {
        text: &'t str,
        area: Area,
        number: usize,
    },
    Shared(usize),
    Array {
        text: &'t str,
        area: Area,
    },
    /// A table that repeats a calculation for a row or a column of values.
    Data(Element),
}

#[derive(Default)]
pub struct Cells {
    text: String,
    waiting: Vec<String>,
    pieces: Vec<Packed>,
    row: u32,
    is_open: bool,
    col: Option<u32>,
    /// The cells that were written.
    area: Option<Area>,
}

impl Cells {
    /// Starts a row. Rows come from top to bottom.
    pub fn row(&mut self, row: u32, look: &RowLook) {
        self.close();
        if row >= MAX_ROWS {
            return;
        }
        self.row = row;
        self.is_open = true;
        self.col = None;
        let out = &mut self.text;
        let _ = write!(out, "<row r=\"{}\"", row + 1);
        if let Some(style) = look.style {
            let _ = write!(out, " s=\"{style}\" customFormat=\"1\"");
        }
        if let Some(height) = look.height {
            let _ = write!(out, " ht=\"{height}\"");
        }
        if look.level > 0 {
            let _ = write!(out, " outlineLevel=\"{}\"", look.level.min(7));
        }
        for (name, is_on) in [
            ("hidden", look.is_hidden),
            ("customHeight", look.has_own_height),
            ("collapsed", look.is_collapsed),
            ("thickTop", look.is_thick_top),
            ("thickBot", look.is_thick_bottom),
        ] {
            if is_on {
                let _ = write!(out, " {name}=\"1\"");
            }
        }
        out.push('>');
    }

    /// Adds a cell to the row that was started last. Cells come from left to right.
    pub fn cell(
        &mut self,
        col: u32,
        style: u32,
        content: Content<'_>,
        formula: Option<Formula<'_>>,
    ) {
        if !self.is_open || col >= MAX_COLS || self.col.is_some_and(|last| last >= col) {
            return;
        }
        self.col = Some(col);
        let own = Area::cell(self.row, col);
        self.area = Some(self.area.map_or(own, |a| a.union(own)));
        let out = &mut self.text;
        let _ = write!(out, "<c r=\"{}{}\"", col_name(col), self.row + 1);
        if style > 0 {
            let _ = write!(out, " s=\"{style}\"");
        }
        out.push_str(match content {
            Content::Empty | Content::Number(_) => "",
            Content::Shared(_) => " t=\"s\"",
            Content::Text(_) if formula.is_some() => " t=\"str\"",
            Content::Text(_) | Content::Rich(_) => " t=\"inlineStr\"",
            Content::Bool(_) => " t=\"b\"",
            Content::Error(_) => " t=\"e\"",
        });
        if matches!(content, Content::Empty) && formula.is_none() {
            out.push_str("/>");
            return;
        }
        // Text of a formula is written as a plain value.
        let is_result = formula.is_some();
        out.push('>');
        match formula {
            None => {}
            Some(Formula::Own(text)) => {
                let _ = write!(out, "<f>{}</f>", escape(text));
            }
            Some(Formula::SharedStart { text, area, number }) => {
                let text = escape(text);
                let _ = write!(
                    out,
                    "<f t=\"shared\" ref=\"{area}\" si=\"{number}\">{text}</f>"
                );
            }
            Some(Formula::Shared(number)) => {
                let _ = write!(out, "<f t=\"shared\" si=\"{number}\"/>");
            }
            Some(Formula::Array { text, area, .. }) => {
                let _ = write!(out, "<f t=\"array\" ref=\"{area}\">{}</f>", escape(text));
            }
            Some(Formula::Data(element)) => element.write(out),
        }
        match content {
            Content::Empty => {}
            Content::Number(v) if v.is_finite() => {
                let _ = write!(out, "<v>{}</v>", format_number(v));
            }
            Content::Number(_) => out.push_str("<v>0</v>"),
            Content::Shared(number) => {
                let _ = write!(out, "<v>{number}</v>");
            }
            Content::Text(text) => {
                let (open, close) = if is_result {
                    ("<v>", "</v>")
                } else {
                    ("<is><t xml:space=\"preserve\">", "</t></is>")
                };
                out.push_str(open);
                out.push_str(&escape(&escape_text(text)));
                out.push_str(close);
            }
            Content::Rich(text) => text.write(out),
            Content::Bool(v) => {
                let _ = write!(out, "<v>{}</v>", u8::from(v));
            }
            Content::Error(name) => {
                let _ = write!(out, "<v>{name}</v>");
            }
        }
        out.push_str("</c>");
    }

    fn close(&mut self) {
        if self.is_open {
            self.text.push_str("</row>");
            self.is_open = false;
        }
        if self.text.len() >= PIECE_BYTES {
            self.waiting.push(std::mem::take(&mut self.text));
        }
        if self.waiting.len() >= BATCH {
            self.compress();
        }
    }

    fn compress(&mut self) {
        let waiting = std::mem::take(&mut self.waiting);
        let packed = crate::parallel::map(&waiting, |text| Packed::new(text.as_bytes()));
        self.pieces.extend(packed);
    }

    pub fn area(&self) -> Option<Area> {
        self.area
    }

    /// The whole part, with what comes before and after the rows.
    pub fn into_part(mut self, before: &str, after: &str) -> Packed {
        self.close();
        self.waiting.push(std::mem::take(&mut self.text));
        self.compress();
        Packed::join(before, self.pieces.iter(), after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_become_valid_text_in_pieces() {
        let mut cells = Cells::default();
        for row in 0..40_000 {
            cells.row(row, &RowLook::default());
            cells.cell(0, 0, Content::Number(f64::from(row)), None);
            cells.cell(2, 3, Content::Text(" a<b"), None);
            // Cells that go back are left out.
            cells.cell(1, 0, Content::Bool(true), None);
        }
        assert_eq!(cells.area().unwrap().to_string(), "A1:C40000");
        let part = cells.into_part("<a>", "</a>").unpack();
        let text = String::from_utf8(part).unwrap();
        assert!(text.starts_with("<a><row r=\"1\"><c r=\"A1\"><v>0</v></c><c r=\"C1\" s=\"3\" t=\"inlineStr\"><is><t xml:space=\"preserve\"> a&lt;b</t></is></c></row>"));
        assert!(text.ends_with("</row></a>"));
        assert_eq!(text.matches("<row ").count(), 40_000);
    }
}
