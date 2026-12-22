//! The streams of a .doc file and the table of contents at their start.

use super::bytes::{part, u16_at, u32_at};
use super::streams::Streams;

pub const DAMAGED: &str = "The .doc file is damaged.";
const PASSWORD: &str = "The document has a password. Remove it in Word first.";
/// The first version whose files have the layout of Word 97.
const WORD_97: u16 = 0x00c1;
/// Word 6, and the versions between it and Word 97.
const WORD_6: std::ops::Range<u16> = 0x0065..WORD_97;

/// The tables that this reader uses, by their place in the file's list of them.
#[derive(Debug, Clone, Copy)]
pub enum Table {
    Styles = 1,
    FootnoteMarks = 2,
    FootnoteText = 3,
    CommentMarks = 4,
    CommentText = 5,
    Sections = 6,
    Headers = 11,
    CharFormats = 12,
    ParaFormats = 13,
    Fonts = 15,
    BookmarkNames = 21,
    BookmarkStarts = 22,
    BookmarkEnds = 23,
    Commands = 24,
    Settings = 31,
    Pieces = 33,
    CommentAuthors = 36,
    CommentRangeNames = 37,
    Shapes = 40,
    HeaderShapes = 41,
    CommentRangeStarts = 42,
    CommentRangeEnds = 43,
    EndnoteMarks = 46,
    EndnoteText = 47,
    Drawings = 50,
    ChangeAuthors = 51,
    TextBoxes = 56,
    HeaderTextBoxes = 58,
    Lists = 73,
    ListUses = 74,
    CommentDates = 112,
}

/// The documents inside the file, one after the other in its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Story {
    Body,
    Footnotes,
    Headers,
    Comments,
    Endnotes,
    TextBoxes,
    HeaderTextBoxes,
}

#[derive(Debug, Default)]
pub struct File {
    pub main: Vec<u8>,
    pub data: Vec<u8>,
    /// `None` for the older layout, which has everything in the main stream.
    table: Option<Vec<u8>>,
    /// Text from a time before Unicode.
    pub bytes_as_text: bool,
    pub language: u16,
    /// Where each inner document starts, and where the last one ends.
    starts: [usize; 9],
}

impl File {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let file = Streams::open(bytes).ok_or(DAMAGED)?;
        if file.has("EncryptedPackage") {
            return Err(PASSWORD.into());
        }
        let main = file
            .read("WordDocument")
            .ok_or("This is not a Word document.")?;
        let version = u16_at(&main, 2).ok_or(DAMAGED)?;
        let flags = u16_at(&main, 0x0a).ok_or(DAMAGED)?;
        if flags & 0x0100 != 0 {
            return Err(PASSWORD.into());
        }
        let old = version < WORD_97;
        if old && !WORD_6.contains(&version) {
            return Err(
                "The document is from a version of Word before 6, which can't be read.".into(),
            );
        }
        let table = match (old, flags & 0x0200 != 0) {
            (true, _) => None,
            (false, true) => Some(file.read("1Table").ok_or(DAMAGED)?),
            (false, false) => Some(file.read("0Table").ok_or(DAMAGED)?),
        };
        // Lengths of the inner documents in the order of their text. Macros come fourth.
        let lengths = if old { 0x34 } else { 0x4c };
        let mut starts = [0_usize; 9];
        for index in 0..8 {
            let length = u32_at(&main, lengths + index * 4).unwrap_or(0) as usize;
            starts[index + 1] = starts[index].saturating_add(length);
        }
        let data = file.read("Data").unwrap_or_default();
        Ok(Self {
            language: u16_at(&main, 6).unwrap_or(0),
            bytes_as_text: old,
            data,
            table,
            starts,
            main,
        })
    }

    pub fn is_old(&self) -> bool {
        self.table.is_none()
    }

    /// Where the text of an inner document starts and how long it is.
    pub fn story(&self, story: Story) -> (usize, usize) {
        let index = match story {
            Story::Body => 0,
            Story::Footnotes => 1,
            Story::Headers => 2,
            Story::Comments => 4,
            Story::Endnotes => 5,
            Story::TextBoxes => 6,
            Story::HeaderTextBoxes => 7,
        };
        let from = self.starts[index];
        (from, self.starts[index + 1] - from)
    }

    /// The end of all text.
    pub fn text_end(&self) -> usize {
        self.starts[8]
    }

    /// The stream that the tables are in.
    pub fn table_stream(&self) -> &[u8] {
        self.table.as_deref().unwrap_or(&self.main)
    }

    /// Where a table is in its stream, and its size.
    pub fn place(&self, table: Table) -> (usize, usize) {
        let index = table as usize;
        let at = if !self.is_old() {
            // The list may be shorter than this in files of older versions.
            let count = usize::from(u16_at(&self.main, 0x98).unwrap_or(0));
            if index >= count {
                return (0, 0);
            }
            0x9a + index * 8
        } else {
            // The same order, with ten bytes of something else in between.
            match index {
                0..=37 => 0x58 + index * 8,
                38..=58 => 0x58 + index * 8 + 10,
                _ => return (0, 0),
            }
        };
        let read = |at| u32_at(&self.main, at).unwrap_or(0) as usize;
        (read(at), read(at + 4))
    }

    pub fn table(&self, table: Table) -> &[u8] {
        let (at, length) = self.place(table);
        part(self.table_stream(), at, length)
    }
}
