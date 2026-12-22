//! Formatted text from the clipboard, for the Word, Excel, and PowerPoint editors.
//!
//! [`read`] turns the HTML that browsers, Word, Excel, Google Docs, Apple's apps, and mail programs
//! put on the clipboard into a small model that knows no file format, and [`write`] goes the other
//! way. The input is not trusted: nothing in it is run or fetched, pictures only come from the HTML
//! itself, and size, depth, and counts are bounded. Reading never fails. What isn't understood is
//! read as text, and what is over a limit is left out ([`Rich::is_cut`]).
//!
//! The reader is not a browser's. It goes over the tags once with a stack of bounded depth, so its
//! work grows with the size of the input, whatever that is. It knows style rules for a tag or a
//! class, which is what these programs write.

mod css;
mod lines;
mod read;
#[cfg(test)]
mod tests;
mod token;
mod write;

use std::sync::Arc;

pub use lines::{Line, LineKind, Lines};
pub use read::read;
pub use write::write;

/// The content of a clipboard.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rich {
    pub blocks: Vec<Block>,
    /// Pictures that were left out: they are on the web, in a format no Office file can hold, or
    /// too many.
    pub skipped_pictures: usize,
    /// Whether the end was left out because of a limit.
    pub is_cut: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Paragraph),
    Table(Table),
    /// A line across the page.
    Rule,
}

/// What a paragraph is, so that it can take the look the document has for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Body,
    Title,
    Subtitle,
    /// From 1 to 6.
    Heading(u8),
    Quote,
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalAlign {
    Top,
    Middle,
    Bottom,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Paragraph {
    pub kind: Kind,
    pub align: Option<Align>,
    pub right_to_left: bool,
    /// Starts on a new page.
    pub page_break: bool,
    pub list: Option<ListMark>,
    /// Empty for a blank line.
    pub inlines: Vec<Inline>,
}

/// The place of a paragraph in a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListMark {
    /// Items with the same number are in one list and count on from each other.
    pub list: usize,
    /// From 0 to 8.
    pub level: u8,
    pub ordered: bool,
    /// The number of this item, when it isn't the next one.
    pub start: Option<i64>,
    /// Another paragraph of the item above, which has no bullet or number.
    pub continues: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text(Span),
    Picture(Picture),
}

/// Text with one look. A line break is `\n` and a tab is `\t`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub look: Look,
    /// A web, mail, or phone address, or `#name`. The usual color and underline of a link are not
    /// in its look.
    pub link: Option<Arc<str>>,
}

/// How text looks. Fields that are off or `None` are as the text around the paste.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub superscript: bool,
    pub subscript: bool,
    /// Program code inside a sentence.
    pub code: bool,
    /// `None` for black too, which nearly every program writes for text without a color.
    pub color: Option<[u8; 3]>,
    pub highlight: Option<[u8; 3]>,
    pub font: Option<Arc<str>>,
    /// Points, in halves.
    pub size: Option<f32>,
}

/// A PNG, JPEG, or GIF picture.
#[derive(Clone, PartialEq)]
pub struct Picture {
    pub bytes: Arc<[u8]>,
    /// Points.
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub alt: String,
    pub link: Option<Arc<str>>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({} bytes, {:?})", self.bytes.len(), self.alt)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    /// As in HTML: a cell that covers several rows is only in the first of them.
    pub rows: Vec<Vec<Cell>>,
    /// Points, for as many columns from the left as are known.
    pub widths: Vec<f32>,
    /// Rows at the top that are headings.
    pub header_rows: usize,
    pub has_borders: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub blocks: Vec<Block>,
    pub columns: usize,
    pub rows: usize,
    pub fill: Option<[u8; 3]>,
    pub align: Option<Align>,
    pub vertical_align: Option<VerticalAlign>,
    /// The lines that the cell has by itself.
    pub lines: Lines,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            blocks: Vec::new(),
            columns: 1,
            rows: 1,
            fill: None,
            align: None,
            vertical_align: None,
            lines: Lines::default(),
        }
    }
}

impl Paragraph {
    pub fn text(&self) -> String {
        let spans = self.inlines.iter().filter_map(|inline| match inline {
            Inline::Text(span) => Some(span.text.as_str()),
            Inline::Picture(_) => None,
        });
        spans.collect()
    }
}

impl Cell {
    /// The text without formatting, one line for each paragraph.
    pub fn text(&self) -> String {
        text_of(&self.blocks)
    }
}

impl Rich {
    /// Whether there is anything to paste. HTML of a picture on the web has only its address.
    pub fn has_content(&self) -> bool {
        self.blocks.iter().any(|block| match block {
            Block::Paragraph(p) => p.inlines.iter().any(|inline| match inline {
                Inline::Text(span) => !span.text.trim().is_empty(),
                Inline::Picture(_) => true,
            }),
            Block::Table(_) | Block::Rule => true,
        })
    }

    /// What didn't come in, for people to read.
    pub fn left_out(&self) -> Option<String> {
        let pictures = match self.skipped_pictures {
            0 => None,
            1 => Some("A picture was left out because it wasn't on the clipboard.".to_owned()),
            n => Some(format!(
                "{n} pictures were left out because they weren't on the clipboard."
            )),
        };
        let cut = self
            .is_cut
            .then(|| "The end was left out because there was too much to paste.".to_owned());
        let all: Vec<String> = pictures.into_iter().chain(cut).collect();
        (!all.is_empty()).then(|| all.join(" "))
    }

    /// The text without formatting: a line for each paragraph, and tabs between table cells.
    pub fn text(&self) -> String {
        text_of(&self.blocks)
    }
}

fn text_of(blocks: &[Block]) -> String {
    let lines = blocks.iter().map(|block| match block {
        Block::Paragraph(p) => p.text(),
        Block::Table(table) => {
            let rows = table.rows.iter().map(|row| {
                let cells: Vec<String> = row.iter().map(Cell::text).collect();
                cells.join("\t")
            });
            rows.collect::<Vec<_>>().join("\n")
        }
        Block::Rule => String::new(),
    });
    lines.collect::<Vec<_>>().join("\n")
}
