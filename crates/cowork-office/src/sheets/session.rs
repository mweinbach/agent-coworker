//! A spreadsheet that stays open between changes, so that each one costs only what it touches.

use std::borrow::Cow;
use std::sync::Arc;

use super::convert::check_text_ops;
use super::edit::{EditOp, EditReport, Known};
use super::model::{FileKind, Workbook};
use super::text_file::TextFile;

/// What is known about the contents. Most of it is found with the first change, because most files
/// are only looked at.
#[derive(Debug, Clone)]
enum Parts {
    Unread,
    Workbook(Known),
    Text(Box<TextFile>),
}

/// Copies share all that did not change between them.
#[derive(Debug, Clone)]
pub struct OpenFile {
    name: String,
    bytes: Arc<[u8]>,
    book: Arc<Workbook>,
    parts: Parts,
}

pub struct Changed {
    pub file: OpenFile,
    pub report: EditReport,
}

impl OpenFile {
    /// Opens a file. One in an older format becomes an .xlsx in memory.
    pub fn read(bytes: Arc<[u8]>, name: &str) -> Result<Self, String> {
        let (new, notes) = super::older::modern(&bytes, name)?;
        let bytes = match new {
            Cow::Owned(new) => new.into(),
            Cow::Borrowed(_) => bytes.clone(),
        };
        if super::kind(&bytes, name)? != FileKind::Xlsx {
            let book = Arc::new(super::read(&bytes, name)?);
            return Ok(Self::new(bytes, name, book));
        }
        let mut known = Known::show(&bytes)?;
        if !notes.is_empty() {
            Arc::make_mut(&mut known.book).notes.splice(..0, notes);
        }
        let mut file = Self::new(bytes, name, known.book.clone());
        file.parts = Parts::Workbook(known);
        Ok(file)
    }

    /// A file whose workbook was read already.
    pub fn new(bytes: Arc<[u8]>, name: &str, book: Arc<Workbook>) -> Self {
        Self {
            name: name.to_owned(),
            bytes,
            book,
            parts: Parts::Unread,
        }
    }

    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    pub fn book(&self) -> &Arc<Workbook> {
        &self.book
    }

    /// The file after the operations, or an error when one of them fails.
    pub fn edit(&self, ops: &[EditOp]) -> Result<Changed, String> {
        let text;
        let known;
        let parts = match (&self.parts, self.book.kind) {
            (Parts::Unread, FileKind::Csv) => {
                text = Parts::Text(Box::new(TextFile::read(&self.bytes, &self.name)?));
                &text
            }
            (Parts::Unread, FileKind::Xlsx) => {
                known = Parts::Workbook(Known::read(&self.bytes)?);
                &known
            }
            (parts, _) => parts,
        };
        let (bytes, book, parts, report) = match parts {
            Parts::Unread => {
                return Err("This kind of file can only be read. Save it as .xlsx first.".into());
            }
            Parts::Workbook(known) => {
                let (edited, known) = known.edit(&self.bytes, ops)?;
                let book = known.book.clone();
                (edited.bytes, book, Parts::Workbook(known), edited.report)
            }
            Parts::Text(file) => {
                check_text_ops(ops)?;
                let mut changed = file.edit(ops)?;
                let book = Arc::new(changed.file.show());
                let parts = Parts::Text(Box::new(changed.file));
                (changed.bytes, book, parts, changed.report)
            }
        };
        Ok(Changed {
            file: Self {
                name: self.name.clone(),
                bytes: bytes.into(),
                book,
                parts,
            },
            report,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::sheets::convert::edit_file;
    use crate::sheets::edit::parse_ops;
    use crate::sheets::{read, write};

    /// Each value with its look, whatever number the look has in the list.
    fn shown(book: &Workbook) -> Vec<String> {
        let rows = book.sheets[0].rows.iter();
        rows.flat_map(|(row, data)| {
            let cells = data.cells.iter().map(move |(col, cell)| {
                let format = &book.style(cell.style).number_format;
                format!("{row} {col} {:?} {:?} {format}", cell.value, cell.formula)
            });
            cells.collect::<Vec<_>>()
        })
        .collect()
    }

    #[test]
    fn changes_one_after_another_are_the_same_as_each_on_its_own() {
        let csv = b"id,name,n\n1,\"a, b\",2.50\n007,c,4\n".to_vec();
        let xlsx = write::to_xlsx(&read(&csv, "a.csv").unwrap()).unwrap();
        let rounds = [
            json!([{"op": "set", "range": "B2", "value": "12.30"}]),
            json!([{"op": "set", "range": "D1:D3", "value": "=C1*2"}]),
            json!([{"op": "insert_rows", "at": 2}, {"op": "set", "range": "A2", "value": "2026-01-31"}]),
            json!([{"op": "sort", "range": "A1:D4", "by": [{"column": "C"}], "header": true}]),
        ];
        for (name, bytes) in [("a.csv", csv), ("a.xlsx", xlsx)] {
            let mut open = OpenFile::read(bytes.clone().into(), name).unwrap();
            let mut once = bytes;
            for ops in &rounds {
                let ops = parse_ops(ops).unwrap();
                open = open.edit(&ops).unwrap().file;
                once = edit_file(&once, name, name, &ops, None).unwrap().bytes;
                let now = shown(open.book());
                assert_eq!(now, shown(&read(open.bytes(), name).unwrap()), "{name}");
                assert_eq!(now, shown(&read(&once, name).unwrap()), "{name}");
            }
        }
    }

    #[test]
    fn a_refused_change_leaves_the_file_as_it_was() {
        let open = OpenFile::read(b"a,b\n".to_vec().into(), "a.csv").unwrap();
        let ops = json!([{"op": "format", "range": "A1", "bold": true}]);
        let refused = open.edit(&parse_ops(&ops).unwrap()).err().unwrap();
        assert!(refused.contains("holds only values"), "{refused}");
        let old = include_bytes!("../../tests/fixtures/workbook.xls");
        let old = OpenFile::read(old.to_vec().into(), "a.xls").unwrap();
        let ops = json!([{"op": "set", "range": "Sales!A1", "value": 1}]);
        let new = old.edit(&parse_ops(&ops).unwrap()).unwrap().file;
        assert_eq!(shown(old.book())[1..], shown(new.book())[1..]);
        assert!(new.bytes().starts_with(b"PK"));
    }
}
