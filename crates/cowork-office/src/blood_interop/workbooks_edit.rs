//! Fixtures for `edit_file` of `blood/workbooks` and the text files of `blood/sheet_edit`.
//!
//! `texts.json` has text files with random content and changes one after the other, and `books.json`
//! has files of all formats that become others. Both sides apply the same operations. Of a new
//! workbook only a hash of its content as text is kept: what is in its parts is compared by the fixtures
//! of the other packages.

use serde_json::{Value as Json, json};

use super::expect;
use super::sheet_edit::{hash, kept_book, lines, show_report};
use crate::sheets::convert::edit_file;
use crate::sheets::edit::parse_ops;

const AREA: &str = "workbooks_edit";

/// The bytes of a text file as text, or a hash of it when it is long. Of a workbook it is what a
/// model reads.
fn content(bytes: &[u8], name: &str) -> Json {
    if name.ends_with(".csv") || name.ends_with(".tsv") {
        return match std::str::from_utf8(bytes) {
            Ok(text) if text.len() <= 1_500 => json!(text),
            Ok(_) => json!(hash(bytes)),
            Err(_) => json!(bytes),
        };
    }
    json!(hash(
        crate::sheets::to_text(bytes, name).unwrap().as_bytes()
    ))
}

fn result(
    bytes: &[u8],
    source: &str,
    output: &str,
    ops: &Json,
    sheet: Option<&str>,
) -> (Json, Option<Vec<u8>>) {
    let made = parse_ops(ops).and_then(|ops| edit_file(bytes, source, output, &ops, sheet));
    match made {
        Err(error) => (json!({ "error": error }), None),
        Ok(saved) => {
            let mut out = show_report(&saved.report);
            out["file"] = content(&saved.bytes, output);
            out["notes"] = json!(saved.notes);
            (out, Some(saved.bytes))
        }
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % count
    }

    fn pick<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }

    fn cells(&mut self) -> String {
        let (top, left) = (self.below(10) + 1, self.below(6));
        let name = |col: usize| char::from(b'A' + col as u8);
        if self.below(3) == 0 {
            return format!("{}{top}", name(left));
        }
        let (bottom, right) = (top + self.below(4), left + self.below(3));
        format!("{}{top}:{}{bottom}", name(left), name(right))
    }

    /// The parts of a text file: the fields that are the same are always written in the same way, as
    /// Rust takes the first one that it finds for all of them.
    fn text(&mut self, delimiter: &str) -> String {
        let end = self.pick(&["\n", "\r\n", "\r", "\n"]);
        let mut out = String::from(self.pick(&["", "", "", "\u{feff}"]));
        let rows = self.below(10);
        let cols = self.below(4) + 1;
        for row in 0..rows {
            if row > 0 {
                out += end;
            }
            for col in 0..cols {
                if col > 0 {
                    out += delimiter;
                }
                let field = self.pick(&[
                    "a",
                    "b",
                    "1",
                    "2.50",
                    "007",
                    "\"q\"\"q\"",
                    "\"two\nlines\"",
                    "",
                    "",
                    "",
                    "-3",
                    "1e5",
                    "TRUE",
                    "2026-01-31",
                    "=A1",
                    "'x",
                    "é漢",
                    "12345678901234567",
                    "#N/A",
                    "0.10",
                    "Berg",
                    "x y",
                    "$5",
                ]);
                // Rust takes any line feed for the end of the rows, and changes all of them to it.
                if end == "\r" {
                    out += &field.replace('\n', "\r");
                } else {
                    out += field;
                }
            }
        }
        if self.below(3) > 0 {
            out += end;
        }
        out
    }

    fn op(&mut self) -> Json {
        let (cells, to) = (self.cells(), self.cells());
        let at = self.below(11) + 1;
        let count = self.below(3) + 1;
        let to_one = to.split(':').next().unwrap();
        let column = self.pick(&["A", "B", "C"]);
        match self.below(16) {
            0..=3 => {
                let value = self.pick(&[
                    "1",
                    "2.5",
                    "-3",
                    "true",
                    "null",
                    "\"\"",
                    "\"text\"",
                    "\"a, b\"",
                    "\"'7\"",
                    "\"2026-01-31\"",
                    "\" spaces \"",
                    "\"line\\nbreak\"",
                    "\"25%\"",
                    "\"$1,500\"",
                    "0.1",
                    "1e300",
                    "\"=1/0\"",
                    "\"é漢\"",
                    "\"1.50\"",
                    "\"3 March 2026\"",
                ]);
                let value: Json = serde_json::from_str(value).unwrap();
                let is_typed = self.below(2) == 0;
                json!({"op": "set", "range": cells, "value": value, "as_typed": is_typed})
            }
            4 | 5 => {
                let formula = self.pick(&[
                    "=A1+B2",
                    "=SUM(A1:C5)",
                    "=A1&\"-\"&B1",
                    "=COUNTIF(A1:D9,\">1\")",
                    "=SEQUENCE(3,2)",
                    "=ROW()",
                    "=IFERROR(A1/B1,0)",
                    "=LEN(B2)",
                    "=A1=B1",
                    "=\"\"",
                    "=ROUND(A3/3,2)",
                    "=DATE(2026,1,31)",
                ]);
                json!({"op": "set", "range": cells, "value": formula})
            }
            6 | 7 => json!({"op": "clear", "range": cells}),
            8 => json!({"op": "copy", "from": cells, "to": to_one}),
            9 => json!({"op": "move", "from": cells, "to": to_one}),
            10 => {
                let (find, new) = (self.pick(&["a", "1", "x", "0"]), self.pick(&["", "b", "2"]));
                json!({"op": "replace", "find": find, "replace": new})
            }
            11 => json!({"op": "sort", "range": "A1:D9", "by": [{"column": column}]}),
            12 => json!({"op": "insert_rows", "at": at, "count": count}),
            13 => json!({"op": "delete_rows", "at": at, "count": count + 2}),
            14 => json!({"op": "insert_columns", "at": column}),
            _ => json!({"op": "delete_columns", "at": column}),
        }
    }
}

/// Lists of changes to text files, some of which make another kind of file in the end.
#[test]
fn text_files_change() {
    let mut all = Vec::new();
    for seed in 0..140u64 {
        let mut r = Random(seed * 7_919 + 1);
        r.below(2);
        let (name, delimiter) = if r.below(4) == 0 {
            ("a.tsv", "\t")
        } else {
            ("a.csv", r.pick(&[",", ",", ";"]))
        };
        let source = r.text(delimiter);
        let mut bytes = source.clone().into_bytes();
        let mut calls = Vec::new();
        for call in 0..4 {
            let count = 1 + r.below(2);
            let ops: Vec<Json> = (0..count).map(|_| r.op()).collect();
            let output = match (call, r.below(4)) {
                (3, 0) => "b.xlsx",
                (3, 1) => "b.tsv",
                (3, 2) => "b.csv",
                _ => name,
            };
            let ops = Json::Array(ops);
            let (made, next) = result(&bytes, name, output, &ops, None);
            calls.push(json!([ops, output, made]));
            if let Some(next) = next {
                bytes = next;
            }
        }
        all.push(json!([name, source, calls]));
    }
    expect(AREA, "texts.json", lines(&all));
}

fn source(name: &str) -> Vec<u8> {
    match name {
        "budget.xlsx" => kept_book("budget"),
        "pivots.xlsx" => kept_book("pivots"),
        "windows.csv" => b"name,note\n\x80 5,\x93old\x94 \x96\nx,y\n".to_vec(),
        "wide.csv" => b"\xFF\xFEa\0,\0b\0\n\0".to_vec(),
        "stock.csv" => b"id,\"name\",price\n001,\"Desk\",10.50\n002,Lamp,4.00\n,\n\n".to_vec(),
        _ => {
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            std::fs::read(path.join("tests/fixtures").join(name)).unwrap()
        }
    }
}

/// Files of all formats that change and become others, or are refused.
#[test]
fn files_of_all_formats_change() {
    let mut all = Vec::new();
    for name in [
        "workbook.xls",
        "workbook.ods",
        "macros.xls",
        "macros.xlsb",
        "budget.xlsx",
        "pivots.xlsx",
        "stock.csv",
        "windows.csv",
        "wide.csv",
    ] {
        let bytes = source(name);
        let book = crate::sheets::read(&bytes, name).unwrap();
        let sheet = book.sheets[0].name.to_string();
        let lists = [
            json!([]),
            json!([{"op": "set", "sheet": sheet, "range": "A1", "value": 7}]),
            json!([
                {"op": "set", "sheet": sheet, "range": "B2", "value": "=1+2"},
                {"op": "insert_rows", "sheet": sheet, "at": 1},
            ]),
            json!([{"op": "format", "sheet": sheet, "range": "A1", "bold": true}]),
            json!([{"op": "set", "range": "Nowhere!A1", "value": 7}]),
            json!([{"op": "change_macros", "changes": [{"action": "add", "name": "Module9", "code": "Sub A()\nEnd Sub"}]}]),
        ];
        for output in [
            name, "b.xlsx", "b.xlsm", "b.xltm", "b.xls", "b.csv", "b.tsv", "b.pdf",
        ] {
            for (i, ops) in lists.iter().enumerate() {
                // One list is enough to see that a name is refused.
                if i > 1 && matches!(output, "b.xls" | "b.pdf") {
                    continue;
                }
                for wanted in [None, Some("Nope"), Some("Long"), Some("Notes")] {
                    if wanted.is_some() && (output != "b.csv" || i > 0) {
                        continue;
                    }
                    let (made, _) = result(&bytes, name, output, ops, wanted);
                    all.push(json!([name, output, ops, wanted, made]));
                }
            }
        }
    }
    expect(AREA, "books.json", lines(&all));
}

/// Prints how long changes to files with 1,000,000 rows take, as the median of several runs. A change gives the bytes of
/// the new file, so it covers what `edit` and `save` do in Blood. The files stay in the folder, for the same in Blood:
/// `COWORK_SPEED_FOLDER=<folder> cargo test --release -p cowork-office --lib workbooks_edit::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    use crate::sheets::edit::Known;
    use crate::sheets::session::OpenFile;

    fn step<T>(name: &str, runs: usize, mut run: impl FnMut() -> T) -> T {
        let mut times = Vec::new();
        let mut last = None;
        for _ in 0..runs {
            drop(last.take());
            let start = std::time::Instant::now();
            last = Some(run());
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        println!("{name}: {:.0} ms", times[runs / 2]);
        last.unwrap()
    }

    let folder = std::path::PathBuf::from(std::env::var("COWORK_SPEED_FOLDER").expect("a folder"));
    let mut text = String::from("id,name,price,count\n");
    for i in 1..1_000_000u64 {
        text += &format!(
            "{i},item {},{}.{:02},{}\n",
            i % 5_000,
            i % 900,
            i % 100,
            i % 13
        );
    }
    let bytes = text.into_bytes();
    std::fs::write(folder.join("big.csv"), &bytes).unwrap();
    let one = parse_ops(&json!([{"op": "set", "range": "C500000", "value": 7.5}])).unwrap();
    let open = step("open .csv", 3, || {
        OpenFile::read(bytes.clone().into(), "big.csv").unwrap()
    });
    step("one cell in .csv", 3, || open.edit(&one).unwrap());

    let drawn = json!([
        {"op": "add_chart", "sheet": "big", "type": "column", "range": "C1:D20", "at": "F2"},
        {"op": "add_shape", "sheet": "big", "type": "rectangle", "at": "F30", "text": "Box"},
    ]);
    let drawn = parse_ops(&drawn).unwrap();
    let saved = edit_file(&bytes, "big.csv", "big.xlsx", &drawn, None).unwrap();
    std::fs::write(folder.join("big.xlsx"), &saved.bytes).unwrap();
    let known = step("open .xlsx", 3, || Known::read(&saved.bytes)).unwrap();
    let name = known.book.sheets[0]
        .drawings
        .last()
        .unwrap()
        .name
        .to_string();
    for (what, ops) in [
        (
            "add a chart",
            json!([{"op": "add_chart", "sheet": "big", "type": "line", "range": "C1:D20", "at": "F40"}]),
        ),
        (
            "move a shape",
            json!([{"op": "place_drawing", "sheet": "big", "name": name, "at": "H900000"}]),
        ),
        (
            "a value that a chart shows",
            json!([{"op": "set", "range": "big!C5", "value": 70}]),
        ),
        (
            "a value that no chart shows",
            json!([{"op": "set", "range": "big!C500000", "value": 70}]),
        ),
    ] {
        let ops = parse_ops(&ops).unwrap();
        step(what, 3, || known.edit(&saved.bytes, &ops).unwrap());
    }
}
