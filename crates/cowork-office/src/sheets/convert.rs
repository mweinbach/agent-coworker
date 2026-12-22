//! Edits a file of any spreadsheet format, and saves one format as another.

use super::edit::{
    CHANGE_MACROS, EditOp, EditReport, Edited, allow_macros, edit_xlsx, gets_macros,
};
use super::model::{FileKind, Visibility, Workbook};
use super::text_file::TextFile;
use super::{csv, kind, older, read, write};

/// What a text file such as .csv can keep.
const TEXT_OPS: &[&str] = &[
    "set",
    "clear",
    "copy",
    "move",
    "replace",
    "sort",
    "insert_rows",
    "delete_rows",
    "insert_columns",
    "delete_columns",
];

pub struct Saved {
    pub bytes: Vec<u8>,
    pub report: EditReport,
    /// What the new file leaves out, in plain words.
    pub notes: Vec<String>,
}

fn extension(name: &str) -> String {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    file.rsplit_once('.')
        .map_or(String::new(), |n| n.1.to_ascii_lowercase())
}

fn is_text(extension: &str) -> bool {
    matches!(extension, "csv" | "tsv")
}

/// Applies the operations to a file and returns it in the format that `output` names. `sheet` picks
/// the sheet for a text file, which holds only one.
pub fn edit_file(
    bytes: &[u8],
    source: &str,
    output: &str,
    ops: &[EditOp],
    sheet: Option<&str>,
) -> Result<Saved, String> {
    let (from, to) = (extension(source), extension(output));
    let kind = kind(bytes, source)?;
    if is_text(&to) && kind == FileKind::Csv {
        return edit_text(bytes, source, output, ops);
    }
    let is_office = older::is_workbook(output);
    let has_code = ops.iter().any(|op| op.name() == CHANGE_MACROS);
    let mut notes = Vec::new();
    let workbook = match kind {
        FileKind::Xlsx => {
            if is_office && from != to && has_code && gets_macros(&from, &to) {
                Some(allow_macros(bytes)?)
            } else if is_office && from != to {
                return Err(format!(
                    "A .{from} workbook cannot be saved as .{to}, because the two store macros and templates differently. End the output in .{from}."
                ));
            } else {
                None
            }
        }
        FileKind::Xls | FileKind::Xlsb | FileKind::Ods if is_office || is_text(&to) => {
            let keeps_macros = older::can_hold_macros(output);
            let new = older::convert_for(bytes, source, keeps_macros);
            let new = new.ok_or("The file cannot be converted.")??;
            if keeps_macros && !new.has_macros && !has_code {
                return Err("The file has no macros. End the output in .xlsx.".into());
            }
            notes.extend(new.notes);
            Some(if is_office {
                older::fit_file_kind(&new.bytes, output)?.into_owned()
            } else {
                new.bytes
            })
        }
        _ if to != "xlsx" && !is_text(&to) => {
            return Err(format!(
                "A .{from} file cannot be changed in its own format. Save the result as a new file that ends in .xlsx."
            ));
        }
        _ => {
            let book = read(bytes, source)?;
            if book.sheets.iter().any(|s| s.truncated) {
                return Err("The file is too large to convert.".into());
            }
            notes.extend(book.notes.iter().cloned());
            Some(write::to_xlsx(&book)?)
        }
    };
    if !is_office && !is_text(&to) {
        return Err("The output has to end in .xlsx, .csv, or .tsv.".into());
    }
    let is_converted = workbook.is_some() || is_text(&to);
    let workbook = workbook.unwrap_or_else(|| bytes.to_vec());
    let edited = if ops.is_empty() && is_converted {
        Edited {
            bytes: workbook,
            report: EditReport::default(),
        }
    } else {
        edit_xlsx(&workbook, ops)?
    };
    if !is_text(&to) {
        return Ok(Saved {
            bytes: edited.bytes,
            report: edited.report,
            notes,
        });
    }
    let book = read(&edited.bytes, "book.xlsx")?;
    let index = match sheet {
        Some(name) => book.sheet_index(name).ok_or_else(|| {
            super::edit::unknown_sheet(name, book.sheets.iter().map(|s| s.name.as_str()))
        })?,
        None => first_visible(&book),
    };
    let chosen = &book.sheets[index];
    if book.sheets.len() > 1 {
        notes.push(format!(
            "The text file holds only the sheet \"{}\", because it has no room for others.",
            chosen.name
        ));
    }
    notes.push("Text files hold values as they are shown, without formulas and formatting.".into());
    Ok(Saved {
        bytes: csv::write_csv(&book, chosen, output, false),
        report: edited.report,
        notes,
    })
}

fn first_visible(book: &Workbook) -> usize {
    let shown = book
        .sheets
        .iter()
        .position(|s| s.visibility == Visibility::Visible);
    shown.unwrap_or(0)
}

/// Refuses what a text file cannot keep.
pub(super) fn check_text_ops(ops: &[EditOp]) -> Result<(), String> {
    for (i, op) in ops.iter().enumerate() {
        if !TEXT_OPS.contains(&op.name()) {
            return Err(format!(
                "Operation {} ({}): A text file holds only values. Save as a new file that ends in .xlsx, or use only {}. Nothing was changed.",
                i + 1,
                op.name(),
                TEXT_OPS.join(", ")
            ));
        }
    }
    Ok(())
}

fn edit_text(bytes: &[u8], source: &str, output: &str, ops: &[EditOp]) -> Result<Saved, String> {
    check_text_ops(ops)?;
    let file = TextFile::read(bytes, source)?;
    let mut saved = Saved {
        bytes: bytes.to_vec(),
        report: EditReport::default(),
        notes: Vec::new(),
    };
    let mut values = file.values().clone();
    // Without operations, only the kind of text file changes.
    if !ops.is_empty() {
        let changed = file.edit(ops)?;
        (saved.bytes, saved.report) = (changed.bytes, changed.report);
        values = changed.values;
    }
    let book = values;
    let mut blocks = book.sheets[0].rows.blocks().iter();
    if blocks.any(|b| b.facts().has_formulas) {
        let note = "Text files hold values, so only the results of the formulas were saved.";
        saved.notes.push(note.into());
    }
    if extension(source) != extension(output) {
        saved.bytes = csv::write_csv(&book, &book.sheets[0], output, true);
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::sheets::edit::parse_ops;
    use crate::sheets::model::Value;

    fn save(
        source: &str,
        bytes: &[u8],
        output: &str,
        ops: serde_json::Value,
    ) -> Result<Saved, String> {
        edit_file(bytes, source, output, &parse_ops(&ops).unwrap(), None)
    }

    #[test]
    fn text_files_keep_what_the_edit_does_not_touch() {
        let source = b"id,\"name\",price\n001,\"Desk\",10.50\n002,Lamp,4.00\n";
        let ops = json!([
            {"op": "set", "range": "stock!C3", "value": 5},
            {"op": "insert_rows", "sheet": "stock", "at": 2},
            {"op": "set", "range": "stock!A2", "values": [["000", "Chair, red", "=C3*2"]]},
        ]);
        let saved = save("stock.csv", source, "stock.csv", ops).unwrap();
        let text = String::from_utf8(saved.bytes).unwrap();
        assert_eq!(
            text,
            "id,\"name\",price\n000,\"Chair, red\",21\n001,\"Desk\",10.50\n002,Lamp,5.00\n"
        );
        assert!(saved.notes[0].contains("only the results"));
        let bold = json!([{"op": "format", "range": "stock!A1", "bold": true}]);
        assert!(
            save("stock.csv", source, "stock.csv", bold.clone())
                .err()
                .unwrap()
                .contains(".xlsx")
        );
        let book = read(
            &save("stock.csv", source, "stock.xlsx", bold).unwrap().bytes,
            "a.xlsx",
        )
        .unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(sheet.cell(1, 0).unwrap().value, Value::text("001"));
        assert_eq!(book.shown(sheet.cell(1, 2).unwrap()).text, "10.50");
        assert!(book.style(sheet.cell(0, 0).unwrap().style).font.bold);
    }

    #[test]
    fn text_files_change_their_kind_without_operations() {
        let to = |source, bytes: &[u8], output| {
            let saved = save(source, bytes, output, json!([])).unwrap();
            String::from_utf8(saved.bytes).unwrap()
        };
        let tabs = to("a.csv", b"id,name\n001,\"Red, big\"\n", "a.tsv");
        assert_eq!(tabs, "id\tname\n001\tRed, big\n");
        assert_eq!(
            to("a.tsv", tabs.as_bytes(), "b.csv"),
            "id,name\n001,\"Red, big\"\n"
        );
    }

    #[test]
    fn text_files_get_all_decimals_and_keep_blank_rows_at_the_end() {
        let source = b"item,price\nTea,1.50\nRice,2.25\n,\n\n";
        let after = |ops: serde_json::Value| {
            let saved = save("a.csv", source, "a.csv", ops).unwrap();
            String::from_utf8(saved.bytes).unwrap()
        };
        assert_eq!(
            after(json!([
                {"op": "set", "range": "a!B2", "value": 1.239},
                {"op": "set", "range": "a!B3", "value": "=B2*2"}
            ])),
            "item,price\nTea,1.239\nRice,2.478\n,\n\n"
        );
        assert_eq!(
            after(
                json!([{"op": "set", "range": "a!A2", "values": [["Tea", 3], ["Rice", "5.125%"]], "as_typed": true}])
            ),
            "item,price\nTea,3.00\nRice,5.125%\n,\n\n"
        );
        assert_eq!(
            after(json!([{"op": "move", "from": "a!B2:B3", "to": "C2"}])),
            "item,price\nTea,,1.50\nRice,,2.25\n,\n\n"
        );
        // A row added at the end takes the place of a blank one, and moved rows do not use them up.
        assert_eq!(
            after(json!([{"op": "set", "range": "a!A4", "values": [["Salt", 1]]}])),
            "item,price\nTea,1.50\nRice,2.25\nSalt,1\n\n"
        );
        assert_eq!(
            after(json!([
                {"op": "insert_rows", "sheet": "a", "at": 2, "count": 3},
                {"op": "delete_rows", "sheet": "a", "at": 2, "count": 4}
            ])),
            "item,price\nRice,2.25\n,\n\n"
        );
        assert_eq!(
            after(json!([{"op": "delete_rows", "sheet": "a", "at": 4, "count": 9}])),
            "item,price\nTea,1.50\nRice,2.25\n"
        );
        let saved = save(
            "a.csv",
            source,
            "a.tsv",
            json!([{"op": "set", "range": "a!B2", "value": 1.239}]),
        );
        assert!(
            saved
                .unwrap()
                .bytes
                .starts_with(b"item\tprice\nTea\t1.239\n")
        );
    }

    #[test]
    fn old_workbooks_become_new_ones() {
        let source = include_bytes!("../../tests/fixtures/workbook.xls");
        let ops = json!([{"op": "set", "range": "Sales!C2", "value": 0}]);
        assert!(
            save("a.xls", source, "b.xls", ops.clone())
                .err()
                .unwrap()
                .contains("ends in .xlsx")
        );
        let saved = save("a.xls", source, "b.xlsx", ops).unwrap();
        assert_eq!(saved.report.recalculated[0].cell, "Sales!C6");
        let book = read(&saved.bytes, "b.xlsx").unwrap();
        assert_eq!(
            book.shown(book.sheets[0].cell(5, 2).unwrap()).text,
            "$98,345.43"
        );
        let text = save("b.xlsx", &saved.bytes, "b.tsv", json!([])).unwrap();
        let text = String::from_utf8(text.bytes).unwrap();
        assert!(
            text.starts_with("Region\tDate\tRevenue\tShare\nNorth\t2026-01-15\t$0.00\t25.0%\n"),
            "{text}"
        );
        assert!(save("b.xlsx", &saved.bytes, "b.xlsm", json!([])).is_err());
        assert!(save("a.xls", source, "b.xlsm", json!([])).is_err());
        // Its first macro can go into the new file at once.
        let code = json!([{"op": "change_macros", "changes": [{"action": "add", "name": "Module1", "code": "Sub A()\nRange(\"A1\") = 1\nEnd Sub"}]}]);
        let saved = save("a.xls", source, "b.xltm", code).unwrap();
        let project = crate::sheets::vba::read_project(&saved.bytes).unwrap();
        assert_eq!(project.unwrap().modules.last().unwrap().name, "Module1");
    }
}
