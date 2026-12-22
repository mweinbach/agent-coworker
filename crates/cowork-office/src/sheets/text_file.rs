//! A text file that stays open between changes. Rows that did not change stay as they are written, and
//! so do the separator, line ends, blank rows at the end, and encoding.

use std::collections::HashMap;
use std::sync::Arc;

use cowork_protocol::spreadsheet_csv::visit_rows;

use super::csv::{decode, dialect, encode_row, finish_book, raw_rows, read_piece, sheet_name};
use super::edit::{EditOp, EditReport, Known};
use super::model::{Cell, Row, Sheet, Style, Workbook};
use super::package::{to_windows, utf16_units};
use super::rows::{Block, Rows};
use super::write;

/// The lines of one block of rows.
#[derive(Debug, Clone)]
struct Piece {
    /// The state of the block the lines were written for.
    id: u64,
    /// Blank rows in front of the block's first row.
    lead: u32,
    /// Rows up to the next piece.
    rows: u32,
    text: Arc<str>,
    /// The rows as the file shows them, and where the piece started then. Text that is not a plain
    /// number stays text.
    shown: Option<(u32, Option<Arc<Block>>)>,
}

/// How much of a file is looked at to find its separator.
const GUESS_CHARS: usize = 1024;

#[derive(Debug, Clone, Copy)]
enum Encoding {
    Utf8,
    /// UTF-16, with its first two bytes.
    Wide([u8; 2]),
    Windows,
}

#[derive(Debug, Clone)]
struct Lines {
    file_name: String,
    preamble: String,
    delimiter: char,
    end: &'static str,
    encoding: Encoding,
    /// Whether the last line has a line end too.
    is_ended: bool,
    rows: usize,
    /// The lines after the last row with something in it.
    blanks: Vec<String>,
    pieces: Vec<Piece>,
    styles: Vec<Style>,
}

fn fields_of(line: &str, delimiter: char) -> Vec<String> {
    let mut found = Vec::new();
    visit_rows(line, delimiter, usize::MAX, |fields, _| found = fields);
    while found.last().is_some_and(String::is_empty) {
        found.pop();
    }
    found
}

/// Where each block starts, how many blank rows it has in front, and how many rows it takes.
fn spans(sheet: &Sheet) -> Vec<(u32, u32, u32)> {
    let blocks = sheet.rows.blocks();
    let end = sheet.used_area().map_or(0, |a| a.bottom + 1);
    let start = |i: usize| blocks.get(i).map_or(end, |b: &Arc<Block>| b.first());
    let span = |i: usize| {
        let from = if i == 0 { 0 } else { start(i) };
        let rows = start(i + 1).min(end).saturating_sub(from);
        (from, start(i) - from, rows)
    };
    (0..blocks.len()).map(span).collect()
}

impl Lines {
    /// `book` has the values of the file.
    fn new(bytes: &[u8], file_name: &str, book: &Workbook) -> Self {
        let text = decode(bytes);
        let dialect = dialect(&text, file_name);
        let content = dialect.content;
        let raw = raw_rows(content);
        let end = if content.contains("\r\n") {
            "\r\n"
        } else if content.contains('\r') && !content.contains('\n') {
            "\r"
        } else {
            "\n"
        };
        let sheet = &book.sheets[0];
        let used = sheet.used_area().map_or(0, |a| a.bottom as usize + 1);
        let pieces = sheet.rows.blocks().iter().zip(spans(sheet));
        let pieces: Vec<_> = pieces.collect();
        let pieces = crate::parallel::map(&pieces, |(block, (from, lead, rows))| {
            let from = (*from as usize).min(raw.len());
            let lines = &raw[from..(from + *rows as usize).min(raw.len())];
            let mut text = String::new();
            for line in lines {
                text.push_str(line);
                text.push_str(end);
            }
            Piece {
                id: block.id(),
                lead: *lead,
                rows: *rows,
                text: text.into(),
                shown: None,
            }
        });
        Self {
            file_name: file_name.to_owned(),
            preamble: text[..text.len() - content.len()].to_owned(),
            delimiter: dialect.delimiter,
            end,
            encoding: match bytes {
                [a, b, ..] if utf16_units(bytes).is_some() => Encoding::Wide([*a, *b]),
                _ if std::str::from_utf8(bytes).is_err() => Encoding::Windows,
                _ => Encoding::Utf8,
            },
            is_ended: content.is_empty() || content.ends_with(['\n', '\r']),
            rows: raw.len(),
            blanks: raw[used.min(raw.len())..]
                .iter()
                .map(|r| (*r).to_owned())
                .collect(),
            pieces,
            styles: book.styles.clone(),
        }
    }

    /// The lines once the file has the values of `book`, after `ops`.
    fn changed(&self, book: &Workbook, ops: &[EditOp]) -> Self {
        let sheet = &book.sheets[0];
        let spans = spans(sheet);
        let mut old: HashMap<u64, &Piece> = self.pieces.iter().map(|p| (p.id, p)).collect();
        let kept: Vec<Option<&Piece>> = sheet
            .rows
            .blocks()
            .iter()
            .zip(&spans)
            .map(|(block, (_, lead, rows))| {
                let piece = *old.get(&block.id())?;
                let is_same = (piece.lead, piece.rows) == (*lead, *rows);
                is_same.then(|| old.remove(&block.id())).flatten()
            })
            .collect();
        // A row that is as it was, maybe in another place, keeps its quotes and its empty fields.
        let mut known: HashMap<Vec<String>, &str> = HashMap::new();
        for piece in self.pieces.iter().filter(|p| old.contains_key(&p.id)) {
            for line in raw_rows(&piece.text) {
                known.entry(fields_of(line, self.delimiter)).or_insert(line);
            }
        }
        let cols = sheet.used_area().map_or(0, |a| a.right as usize + 1);
        let blocks: Vec<_> = sheet.rows.blocks().iter().zip(&spans).zip(kept).collect();
        let pieces = crate::parallel::map(&blocks, |((block, (from, lead, rows)), kept)| {
            if let Some(piece) = kept {
                return Piece::clone(piece);
            }
            let mut text = String::new();
            for row in *from..*from + *rows {
                encode_row(book, sheet, row, cols, self.delimiter, &known, &mut text);
                text.push_str(self.end);
            }
            Piece {
                id: block.id(),
                lead: *lead,
                rows: *rows,
                text: text.into(),
                shown: None,
            }
        });
        let rows = ops.iter().fold(self.rows, |rows, op| op.rows_after(rows));
        let used = sheet.used_area().map_or(0, |a| a.bottom as usize + 1);
        let blank = self.blanks.len().min(rows.saturating_sub(used));
        let mut changed = Self {
            file_name: self.file_name.clone(),
            preamble: self.preamble.clone(),
            blanks: self.blanks[self.blanks.len() - blank..].to_vec(),
            rows: used + blank,
            pieces,
            styles: self.styles.clone(),
            ..*self
        };
        changed.keep_separator();
        changed
    }

    /// The separator is guessed from the start of a file. When the new values would change the guess,
    /// a first line names it, as Excel does.
    fn keep_separator(&mut self) {
        let mut start = self.preamble.clone();
        for piece in &self.pieces {
            start.extend(piece.text.chars().take(GUESS_CHARS));
            if start.len() > GUESS_CHARS + self.preamble.len() {
                break;
            }
        }
        if dialect(&start, &self.file_name).delimiter != self.delimiter {
            let line = format!("sep={}{}", self.delimiter, self.end);
            self.preamble.push_str(&line);
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let len: usize = self.pieces.iter().map(|p| p.text.len()).sum();
        let mut text = String::with_capacity(len + self.preamble.len() + 64);
        text.push_str(&self.preamble);
        for piece in &self.pieces {
            text.push_str(&piece.text);
        }
        for line in &self.blanks {
            text.push_str(line);
            text.push_str(self.end);
        }
        if !self.is_ended && text.len() > self.preamble.len() {
            text.truncate(text.len() - self.end.len());
        }
        match self.encoding {
            Encoding::Wide(mark) => {
                let write = if mark == [0xFF, 0xFE] {
                    u16::to_le_bytes
                } else {
                    u16::to_be_bytes
                };
                let mut out = mark.to_vec();
                out.extend(text.encode_utf16().flat_map(write));
                out
            }
            // Characters the old encoding does not have turn the file into Unicode.
            Encoding::Windows => {
                let old: Option<Vec<u8>> = text.chars().map(to_windows).collect();
                old.unwrap_or_else(|| text.into_bytes())
            }
            Encoding::Utf8 => text.into_bytes(),
        }
    }

    /// Whether the file shows the values that `book` has.
    fn show_same(&mut self, book: &Workbook) -> bool {
        self.read_pieces();
        let blocks = book.sheets[0].rows.blocks();
        let pairs: Vec<_> = blocks.iter().zip(&self.pieces).collect();
        crate::parallel::map(&pairs, |(block, piece)| {
            let shown = piece.shown.as_ref().and_then(|s| s.1.as_deref());
            let shown = shown.map_or(&[][..], Block::rows);
            fn cells(rows: &[(u32, Row)]) -> impl Iterator<Item = (u32, u32, &Cell)> {
                let cells = rows.iter().flat_map(|(row, data)| {
                    let cells = data.cells.iter();
                    cells.map(move |(col, cell)| (*row, *col, cell))
                });
                cells.filter(|c| c.2.has_content())
            }
            let format = |styles: &[Style], style: u32| {
                let style = styles.get(style as usize);
                style.map(|s| s.number_format.clone()).unwrap_or_default()
            };
            let mut shown = cells(shown);
            let is_same = cells(block.rows()).all(|(row, col, cell)| {
                shown.next().is_some_and(|(r, c, other)| {
                    (r, c, &other.value) == (row, col, &cell.value)
                        && cell.formula.is_none()
                        && format(&book.styles, cell.style) == format(&self.styles, other.style)
                })
            });
            is_same && shown.next().is_none()
        })
        .into_iter()
        .all(|same| same)
    }

    /// The file as [`super::csv::read_csv`] reads it.
    fn show(&mut self) -> Workbook {
        self.read_pieces();
        let blocks = self.pieces.iter().filter_map(|p| p.shown.clone()?.1);
        let sheet = Sheet {
            name: sheet_name(&self.file_name),
            rows: Rows::from_blocks(blocks.collect()),
            ..Sheet::default()
        };
        finish_book(sheet, self.styles.clone())
    }

    fn read_pieces(&mut self) {
        let starts = self.pieces.iter().scan(0, |next, piece| {
            let from = *next;
            *next += piece.rows;
            Some(from)
        });
        let starts: Vec<u32> = starts.collect();
        let pieces: Vec<_> = self.pieces.iter().zip(&starts).collect();
        let delimiter = self.delimiter;
        let read = crate::parallel::map(&pieces, |(piece, from)| {
            let from = **from;
            if let Some((old, block)) = &piece.shown {
                let by = i64::from(from) - i64::from(*old);
                let block = block.clone();
                return (
                    block.map(|b| if by == 0 { b } else { Arc::new(b.moved(by)) }),
                    None,
                );
            }
            let lines = raw_rows(&piece.text);
            (None, Some(read_piece(&lines, from, delimiter)))
        });
        for ((piece, from), (mut block, new)) in self.pieces.iter_mut().zip(starts).zip(read) {
            if let Some(new) = new {
                block = new.finish(&mut self.styles);
            }
            piece.shown = Some((from, block));
        }
    }
}

/// An open text file. Its operations are done on a workbook with the same values.
#[derive(Debug, Clone)]
pub struct TextFile {
    lines: Lines,
    workbook: Arc<Vec<u8>>,
    known: Known,
}

pub struct Changed {
    pub file: TextFile,
    pub bytes: Vec<u8>,
    pub report: EditReport,
    /// The values after the change, with the formulas that gave some of them.
    pub values: Workbook,
}

impl TextFile {
    pub fn read(bytes: &[u8], file_name: &str) -> Result<Self, String> {
        let book = super::csv::read_values(bytes, file_name);
        if book.sheets[0].truncated {
            return Err("The file is too large to edit.".into());
        }
        let workbook = write::to_xlsx(&book)?;
        let known = Known::read(&workbook)?;
        Ok(Self {
            lines: Lines::new(bytes, file_name, &known.book),
            workbook: Arc::new(workbook),
            known,
        })
    }

    pub fn edit(&self, ops: &[EditOp]) -> Result<Changed, String> {
        let (edited, known) = self.known.edit(&self.workbook, ops)?;
        let mut lines = self.lines.changed(&known.book, ops);
        let bytes = lines.to_bytes();
        let values = Workbook::clone(&known.book);
        // A formula, a date, or an amount of money is only its text once it is in the file, and the
        // next change has to find what is in the file.
        let file = if lines.show_same(&known.book) {
            Self {
                lines,
                workbook: Arc::new(edited.bytes),
                known,
            }
        } else {
            Self::read(&bytes, &lines.file_name)?
        };
        Ok(Changed {
            file,
            bytes,
            report: edited.report,
            values,
        })
    }

    /// The values as they are in the file.
    pub fn values(&self) -> &Workbook {
        &self.known.book
    }

    /// What the file shows once it is opened again.
    pub fn show(&mut self) -> Workbook {
        self.lines.show()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::sheets::csv::read_csv;
    use crate::sheets::edit::parse_ops;
    use crate::sheets::model::Value;

    fn changed(source: &[u8], change: impl FnOnce(&mut Sheet)) -> Vec<u8> {
        let mut book = read_csv(source, "a.csv");
        let lines = Lines::new(source, "a.csv", &book);
        change(&mut book.sheets[0]);
        lines.changed(&book, &[]).to_bytes()
    }

    #[test]
    fn windows_text_stays_in_its_encoding() {
        let source = b"name,note\n\x80 5,\x93old\x94 \x96\nx,y\n";
        let set = |text: &str| changed(source, |s| s.cell_mut(2, 1).value = Value::text(text));
        assert_eq!(
            set("Crème – €"),
            b"name,note\n\x80 5,\x93old\x94 \x96\nx,Cr\xE8me \x96 \x80\n"
        );
        // Text it has no room for makes the file Unicode, with the old text intact.
        assert_eq!(
            String::from_utf8(set("→")).unwrap(),
            "name,note\n€ 5,“old” –\nx,→\n"
        );
    }

    #[test]
    fn rows_that_did_not_change_stay_as_they_were() {
        let source = b"sep=;\r\n\"a\";1.50;\r\n\r\n\"two\nlines\";\"x\"\"y\";3\r\nlast;007";
        assert_eq!(changed(source, |_| {}), source);
        let edited = changed(source, |s| {
            s.cell_mut(3, 2).value = Value::text("new; \"text\"")
        });
        let expected = b"sep=;\r\n\"a\";1.50;\r\n\r\n\"two\nlines\";\"x\"\"y\";3\r\nlast;007;\"new; \"\"text\"\"\"";
        assert_eq!(
            String::from_utf8(edited).unwrap(),
            String::from_utf8_lossy(expected)
        );
        for other in [
            &b"\xFF\xFEa\0,\0b\0\n\0"[..],
            b"caf\xE9,1\n",
            b"",
            b"a,b\rc,d\r",
            b"a,b\n,\n\n,",
            b"\n\n",
        ] {
            assert_eq!(changed(other, |_| {}), other);
        }
    }

    #[test]
    fn a_file_that_stays_open_is_the_same_as_one_opened_again() {
        let mut source = String::from("id,name,price\n\n");
        for row in 0..9_000 {
            source.push_str(&format!("{row},\"Item, {}\",{}.50\n", row % 7, row % 90));
        }
        let rounds = [
            json!([{"op": "set", "range": "A5000", "value": "new"}]),
            json!([{"op": "insert_rows", "at": 20, "count": 2}]),
            json!([{"op": "set", "range": "D9002:E9100", "value": 1.25}, {"op": "clear", "range": "A1:C3"}]),
            json!([{"op": "delete_rows", "at": 3000, "count": 4000}]),
            json!([{"op": "sort", "range": "A30:C200", "by": [{"column": "B", "descending": true}]}]),
            json!([{"op": "set", "range": "F1", "value": "=SUM(C:C)"}]),
        ];
        let mut bytes = source.into_bytes();
        let mut open = TextFile::read(&bytes, "list.csv").unwrap();
        let shown = |book: &Workbook| {
            let sheet = &book.sheets[0];
            let cells = sheet.rows.iter().flat_map(|(row, data)| {
                let cells = data.cells.iter();
                cells.map(move |(col, cell)| (row, *col, book.shown(cell).text))
            });
            (cells.collect::<Vec<_>>(), sheet.columns.clone())
        };
        for ops in rounds {
            let ops = parse_ops(&ops).unwrap();
            let once = TextFile::read(&bytes, "list.csv")
                .unwrap()
                .edit(&ops)
                .unwrap();
            let next = open.edit(&ops).unwrap();
            assert!(next.bytes == once.bytes);
            (open, bytes) = (next.file, next.bytes);
            let (now, again) = (open.show(), read_csv(&bytes, "list.csv"));
            let (now, again) = (shown(&now), shown(&again));
            let other = now.0.iter().zip(&again.0).find(|(a, b)| a != b);
            assert_eq!(other, None);
            assert_eq!((now.0.len(), now.1), (again.0.len(), again.1));
        }
        assert!(bytes.windows(9).any(|w| w == b"\"Item, 3\""));
    }

    #[test]
    fn strange_text_is_read_and_written_without_losing_rows() {
        let mut seed = 3u64;
        let mut next = |below: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(11);
            (seed >> 33) as usize % below
        };
        for _ in 0..3_000 {
            let bytes: Vec<u8> = (0..next(60))
                .map(|_| b"ab1,;\"\"\r\n\n \xE9"[next(12)])
                .collect();
            let Ok(mut open) = TextFile::read(&bytes, "a.csv") else {
                continue;
            };
            let ops = parse_ops(&json!([{"op": "set", "range": "B2", "value": "x"}])).unwrap();
            let changed = open.edit(&ops).unwrap();
            let count = |bytes: &[u8]| raw_rows(dialect(&decode(bytes), "a.csv").content).len();
            assert!(count(&changed.bytes) >= count(&bytes).min(2), "{bytes:?}");
            let book = read_csv(&changed.bytes, "a.csv");
            let value = book.sheets[0].cell(1, 1).map(|c| c.value.clone());
            let text = decode(&bytes);
            assert_eq!(
                value,
                Some(Value::text("x")),
                "{text:?} {:?}",
                decode(&changed.bytes)
            );
            assert_eq!(
                open.show().sheets[0].rows.len(),
                read_csv(&bytes, "a.csv").sheets[0].rows.len()
            );
        }
    }
}
