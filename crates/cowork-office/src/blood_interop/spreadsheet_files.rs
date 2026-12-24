//! Fixtures for `blood/spreadsheet_files`: what the grid gets of a file, and what a save does.
//!
//! `snapshots.json` and `patches.json` have one case in each line. Both sides make the same files
//! from their descriptions, see [`make`]. A snapshot is kept as the text that is sent, without its
//! path and version, or as a hash when it is long.

use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;

use serde_json::{Value as Json, json};

use super::expect;
use super::sheet_edit::hash;
use crate::spreadsheet::{
    FileChangeVersion, SpreadsheetBatchPatchRequest, SpreadsheetEditResult,
    SpreadsheetFileVersionResult, SpreadsheetWorkbookRequest, SpreadsheetWorkbookSnapshotResult,
    patch_spreadsheet_batch, read_file_change_version, read_spreadsheet_file_version,
    read_spreadsheet_workbook_snapshot,
};
use crate::spreadsheet_staging;

const AREA: &str = "spreadsheet_files";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const RELATIONS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const KEPT: usize = 3_000;

fn zip(parts: &[(String, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn pairs(list: &Json) -> Vec<(String, String)> {
    let text = |own: &Json| own.as_str().unwrap().to_owned();
    let all = list.as_array().into_iter().flatten();
    all.map(|own| (text(&own[0]), text(&own[1]))).collect()
}

/// A workbook of sheets, each `[name, attributes, content]`, and more parts. Instead of a content,
/// `[rows, columns]` is a sheet full of numbers.
fn book(sheets: &[Json], more: &Json) -> Vec<u8> {
    let (mut list, mut links, mut parts) = (String::new(), String::new(), Vec::new());
    for (i, sheet) in sheets.iter().enumerate() {
        let [name, state] = [0, 1].map(|at| sheet[at].as_str().unwrap());
        let content = match sheet[2].as_str() {
            Some(own) => own.to_owned(),
            None => numbers(sheet[2][0].as_u64().unwrap(), sheet[2][1].as_u64().unwrap()),
        };
        let id = i + 1;
        list += &format!("<sheet name=\"{name}\" sheetId=\"{id}\"{state} r:id=\"rId{id}\"/>");
        links += &format!(
            "<Relationship Id=\"rId{id}\" Type=\"{RELATIONS}/worksheet\" Target=\"worksheets/sheet{id}.xml\"/>"
        );
        parts.push((
            format!("xl/worksheets/sheet{id}.xml"),
            format!("<worksheet xmlns=\"{MAIN}\">{content}</worksheet>"),
        ));
    }
    parts.push((
        "xl/workbook.xml".into(),
        format!(
            "<workbook xmlns=\"{MAIN}\" xmlns:r=\"{RELATIONS}\"><sheets>{list}</sheets></workbook>"
        ),
    ));
    parts.push((
        "xl/_rels/workbook.xml.rels".into(),
        format!("<Relationships xmlns=\"{PACKAGE}\">{links}</Relationships>"),
    ));
    parts.extend(pairs(more));
    zip(&parts)
}

/// The rows of a sheet with a number in each cell.
fn numbers(rows: u64, cols: u64) -> String {
    let mut out = String::from("<sheetData>");
    for row in 1..=rows {
        out += &format!("<row r=\"{row}\">");
        for col in 0..cols {
            out += &format!("<c><v>{}</v></c>", row * 1000 + col);
        }
        out += "</row>";
    }
    out + "</sheetData>"
}

/// The bytes of a file: `text`, `base64`, a `fixture`, `sheets` with `more` parts, only `parts`, `grid` with the
/// rows and columns of each sheet, or `rows` for a text file of `[rows, columns]`.
fn make(file: &Json) -> Vec<u8> {
    let text = |key: &str| file[key].as_str();
    if let Some(own) = text("text") {
        return own.as_bytes().to_vec();
    }
    if let Some(own) = text("base64") {
        return data_encoding::BASE64.decode(own.as_bytes()).unwrap();
    }
    if let Some(own) = text("fixture") {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        return fs::read(folder.join(own)).unwrap();
    }
    if let Some(sheets) = file["sheets"].as_array() {
        return book(sheets, &file["more"]);
    }
    if file["parts"].is_array() {
        return zip(&pairs(&file["parts"]));
    }
    let size = |own: &Json| [0, 1].map(|at| own[at].as_u64().unwrap());
    if let Some(grid) = file["grid"].as_array() {
        let sheets: Vec<Json> = grid
            .iter()
            .enumerate()
            .map(|(i, own)| json!([format!("Grid {}", i + 1), "", own]))
            .collect();
        return book(&sheets, &Json::Null);
    }
    let [rows, cols] = size(&file["rows"]);
    let mut out = String::new();
    for row in 0..rows {
        let fields: Vec<String> = (0..cols).map(|col| format!("{row}.{col}")).collect();
        out += &(fields.join(",") + "\n");
    }
    out.into_bytes()
}

fn kept(text: String) -> String {
    if text.len() > KEPT {
        hash(text.as_bytes())
    } else {
        text
    }
}

/// The result as it is sent, without what differs between computers.
fn shown(folder: &Path, path: &str, sheet: Option<&str>) -> String {
    let mut result = read_spreadsheet_workbook_snapshot(&SpreadsheetWorkbookRequest {
        cwd: folder.to_owned(),
        file_path: path.to_owned(),
        sheet_name: sheet.map(str::to_owned),
    });
    if let SpreadsheetWorkbookSnapshotResult::Ok { workbook, .. } = &mut result {
        workbook.path = "path".into();
        workbook.file_version = FileChangeVersion {
            modified_at_ms: 1.5,
            change_time_ms: 2.0,
            size: 3,
            fingerprint: "4".into(),
        };
    }
    serde_json::to_string(&result).unwrap()
}

struct Random(u64);

impl Random {
    fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        all[(self.0 >> 11) as usize % all.len()]
    }
}

/// Text files. Quotes are only where a field starts, as Rust counts them everywhere.
fn random_text(random: &mut Random) -> String {
    let delimiter = random.pick(&[",", ";", "\t", "|"]);
    let end = random.pick(&["\n", "\r\n", "\n"]);
    let mut out = String::from(random.pick(&["", "", "\u{feff}"]));
    if random.pick(&[0, 0, 0, 1]) == 1 {
        out += &format!("sep={delimiter}{end}");
    }
    for _ in 0..random.pick(&[0, 1, 2, 5]) {
        for _ in 0..random.pick(&[0, 1, 2, 4]) {
            out += random.pick(&[
                "a",
                "",
                "",
                "1.50",
                "\"q\"\"q\"",
                "\"two\nlines\"",
                "\"x;y,z\"",
                "é漢",
                " b ",
                "=A1",
                "\"\"",
            ]);
            out += delimiter;
        }
        out += random.pick(&["", "end", "\"end\""]);
        out += end;
    }
    if random.pick(&[0, 1]) == 1 {
        out.truncate(out.trim_end_matches(['\r', '\n']).len());
    }
    out
}

fn sheet(content: &str) -> Json {
    json!(["Sheet1", "", content])
}

fn snapshot_cases() -> Vec<Json> {
    let mut out = Vec::new();
    let mut add = |name: &str, file: Json| out.push(json!({ "name": name, "file": file }));
    for text in [
        "",
        "\n",
        "a",
        "a,b\n1,2\n",
        "a,b\n\n\n1,2,3",
        "sep=;\r\na;b\r\n",
        "\u{feff}a\tb\n1\t2",
        "\"a",
        "a,\"b\nc",
        "\"a\"\"",
        "\"a\"\"\"",
        "\"\"",
        "a;b;c\n1,5;2;3",
        "=1+1,'x,007,1e5,TRUE\n",
        "a,b\r1,2\r",
        ",,,\n,x",
        "PK,Name\n1,a\n",
    ] {
        add("a.csv", json!({ "text": text }));
    }
    add("A.TSV", json!({ "text": "a\tb\n1\t\"2\t3\"\n" }));
    for rows in [
        [2000, 3],
        [2001, 25],
        [2005, 26],
        [3, 200],
        [3, 201],
        [700, 230],
    ] {
        add("a.csv", json!({ "rows": rows }));
    }
    let mut random = Random(77);
    for _ in 0..120 {
        let text = random_text(&mut random);
        add("r.csv", json!({ "text": text }));
    }

    for (name, fixture) in [
        ("a.xls", "workbook.xls"),
        ("a.ods", "workbook.ods"),
        ("old.xlsx", "workbook.xls"),
        ("m.xls", "macros.xls"),
        ("m.xlsb", "macros.xlsb"),
        ("p.xls", "interop/workbooks/pict.xls"),
        ("a.xlsx", "interop/sheet_edit/books/budget.xlsx"),
        ("a.xlsx", "interop/sheet_edit/books/costs.xlsx"),
        ("a.xltx", "interop/sheet_edit/books/empty.xlsx"),
        ("a.xlam", "interop/sheet_edit/books/full.xlsx"),
        ("a.XLSX", "interop/sheet_edit/books/pivots.xlsx"),
        ("a.xlsm", "interop/sheet_edit_macros/ready.xlsm"),
        ("a.xls", "interop/sheet_files/made/table.xlsx"),
        ("a.xlsx", "interop/sheet_drawings/base.xlsx"),
        ("a.xlsx", "deck.ppt"),
        ("a.xlsx", "macros.doc"),
    ] {
        add(name, json!({ "fixture": fixture }));
    }
    for grid in [
        vec![[10, 3]],
        vec![[2001, 30]],
        vec![[100, 201], [2100, 10], [5, 5]],
        vec![[500, 100], [3, 3]],
        vec![[1, 1], [2000, 25], [600, 2], [2, 2]],
    ] {
        add("g.xlsx", json!({ "grid": grid }));
    }
    let one = "<sheetData><row r=\"2\"><c r=\"B2\"><v>1</v></c></row></sheetData>";
    let merges = "<mergeCells><mergeCell ref=\"D4:E5\"/><mergeCell ref=\"A1:A2\"/><mergeCell ref=\"GS1:GT2\"/><mergeCell ref=\"A2500:B2501\"/></mergeCells>";
    let widths = "<cols><col min=\"1\" max=\"2\" width=\"12.5\"/><col min=\"3\" max=\"3\" width=\"256\"/><col min=\"4\" max=\"4\" width=\"0\"/><col min=\"5\" max=\"5\" width=\"-1\"/><col min=\"6\" max=\"16384\" width=\"8.43\"/></cols>";
    let values = "<sheetData><row r=\"1\"><c r=\"A1\" t=\"b\"><v>1</v></c><c r=\"B1\" t=\"e\"><v>#REF!</v></c><c r=\"C1\" t=\"str\"><f>A2&amp;1</f><v>x</v></c><c r=\"D1\" t=\"inlineStr\"><is><t>in</t></is></c><c r=\"E1\"><v>-0.25</v></c><c r=\"F1\"><v>1e300</v></c><c r=\"G1\"><f>1/3</f></c><c r=\"H1\" t=\"d\"><v>2026-01-31T00:00:00Z</v></c><c r=\"I1\"/><c r=\"J1\"><v>123456789012345</v></c><c r=\"K1\"><v>0.1</v></c></row></sheetData>";
    for content in [
        String::new(),
        "<sheetData/>".into(),
        "<dimension ref=\"A1\"/><sheetData/>".into(),
        "<dimension ref=\"A1:C9\"/><sheetData/>".into(),
        format!("<dimension ref=\"A1\"/>{one}"),
        format!("<dimension ref=\"A1:XFD1048576\"/>{one}"),
        format!("{widths}{one}{merges}"),
        format!("<sheetData/>{merges}"),
        format!("{widths}<sheetData/>"),
        values.into(),
        "<sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row><row r=\"1048576\"><c r=\"XFD1048576\"><v>2</v></c></row></sheetData>".into(),
        "<sheetData><row r=\"1\"><c r=\"A1\"".into(),
    ] {
        add("s.xlsx", json!({ "sheets": [sheet(&content)] }));
    }
    add(
        "h.xlsx",
        json!({ "sheets": [
            ["First", " state=\"hidden\"", one], ["Second &amp; more", "", values],
            ["Third", " state=\"veryHidden\"", one],
        ] }),
    );
    add("n.xlsx", json!({ "sheets": [] }));
    add("t.xlsx", json!({ "text": "a,b\n" }));
    add("t.xls", json!({ "text": "a,b\n" }));
    add("t.xlsx", json!({ "text": "" }));
    add("t.ods", json!({ "text": "a,b\n" }));
    add("t.xlsb", json!({ "text": "PK\u{3}\u{4}nothing" }));
    for name in ["letter.xlsx", "letter.ods"] {
        add(name, json!({ "parts": [["word/document.xml", "<a/>"]] }));
    }
    add("a.txt", json!({ "text": "a" }));
    add("csv", json!({ "text": "a" }));
    add(".csv", json!({ "text": "a" }));
    for sheet in ["Second", "Third", "No"] {
        let sheets = json!([
            ["First", "", [40, 200]],
            ["Second", "", [210, 200]],
            ["Third", "", one],
        ]);
        out.push(json!({ "name": "o.xlsx", "sheet": sheet, "file": { "sheets": sheets } }));
    }
    out
}

fn lines(cases: &[Json]) -> String {
    let lines: Vec<String> = cases.iter().map(Json::to_string).collect();
    format!("[\n{}\n]\n", lines.join(",\n"))
}

#[test]
fn snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let mut cases = snapshot_cases();
    for (i, case) in cases.iter_mut().enumerate() {
        let folder = root.join(i.to_string());
        fs::create_dir(&folder).unwrap();
        let name = case["name"].as_str().unwrap().to_owned();
        fs::write(folder.join(&name), make(&case["file"])).unwrap();
        case["result"] = json!(kept(shown(&folder, &name, case["sheet"].as_str())));
        case["version"] = match read_spreadsheet_file_version(&folder, &name) {
            SpreadsheetFileVersionResult::Ok { .. } => json!("ok"),
            SpreadsheetFileVersionResult::Err { error, .. } => {
                json!(format!("{}: {}", error.kind, error.message))
            }
        };
    }
    expect(AREA, "snapshots.json", lines(&cases));
}

/// Files in a folder, and calls one after the other. In a path, `STAGED` stands for the file that
/// the step prepares, and a size of null is its size. Operations are on the case's `sheet`.
fn patch_cases() -> Vec<Json> {
    let budget = json!({ "fixture": "interop/sheet_edit/books/budget.xlsx" });
    let old = json!({ "fixture": "workbook.xls" });
    let plain = json!({ "grid": [[4, 3]] });
    let text = json!({ "text": "a,b,c\n1,\"x\"\"y\",3\n\n4,5,6\n" });
    let cell = |address: &str, input: &str| json!({ "type": "cell", "address": address, "rawInput": input });
    let set = json!([cell("B2", "7")]);
    let restore = |bytes: &[u8]| json!([{ "type": "restore", "content": data_encoding::BASE64.encode(bytes) }]);
    let replace = |size: Json| json!([{ "type": "replace", "path": "STAGED", "size": size }]);
    let edit = |op: Json| json!([{ "type": "edit", "operation": op }]);
    let format = |style: Json| json!([{ "type": "format", "range": "A1:B2", "style": style }]);
    let width = |col: u64, px: Json| json!([{ "type": "columnWidth", "col": col, "widthPx": px }]);
    let staged_text = json!({ "text": "n,e\nw,\n" });
    let macros = json!([{ "type": "edit", "operation": { "op": "change_macros",
        "changes": [{ "action": "add", "name": "Module1", "code": "' first" }] } }]);
    vec![
        // Text files.
        json!({ "files": { "a.csv": text }, "steps": [
            { "path": "a.csv", "operations": set, "expected": "current" },
            { "path": "a.csv", "operations": set, "expected": "stale" },
            { "path": "a.csv", "operations": [cell("A1", "=1+1"), cell("C1", "'x"), cell("B4", "007"), cell("A2", ""), cell("E6", "far")] },
            { "path": "a.csv", "operations": [cell("A0", "x")] },
            { "path": "a.csv", "operations": [cell("A1", "x"), cell("Sheet1!A1", "x")] },
            { "path": "a.csv", "operations": format(json!({ "bold": true })) },
            { "path": "a.csv", "operations": [cell("A1", "x"), { "type": "merge", "range": "A1:B1", "merged": true }] },
            { "path": "a.csv", "operations": width(0, json!(50)) },
            { "path": "a.csv", "operations": edit(json!({ "op": "insert_rows", "at": 1, "count": 2 })) },
            { "path": "a.csv", "operations": edit(json!({ "op": "add_sheet", "name": "New" })) },
            { "path": "a.csv", "operations": set, "saveAs": "b.tsv" },
            { "path": "a.csv", "operations": set, "saveAs": "b.tsv" },
            { "path": "a.csv", "operations": set, "saveAs": "b.xlsx" },
            { "path": "a.csv", "operations": restore(b"back,again\n") },
            { "path": "a.csv", "operations": restore(b"back,again\n"), "saveAs": "c.xlsx" },
            { "path": "a.csv", "operations": restore(b"back,again\n"), "saveAs": "c.csv" },
            { "path": "a.csv", "operations": replace(json!(7)), "staged": staged_text },
            { "path": "a.csv", "operations": replace(json!(8)), "staged": staged_text },
            { "path": "a.csv", "operations": replace(Json::Null), "staged": plain },
            { "path": "a.csv", "operations": [{ "type": "replace", "path": "/tmp/none.part", "size": 1 }] },
        ] }),
        json!({ "files": { "s.csv": { "text": "sep=;\r\nName;Score\r\nAlice;42\r\n" }, "t.TSV": { "text": "a\tb\n" }, "e.csv": { "text": "" }, "p.csv": { "text": "PK,Name\n1,a\n" } }, "steps": [
            { "path": "p.csv", "operations": set },
            { "path": "s.csv", "operations": set },
            { "path": "t.TSV", "operations": [cell("C1", "c,d")] },
            { "path": "e.csv", "operations": [cell("B2", "x\ny")] },
        ] }),
        // Workbooks.
        json!({ "sheet": "Budget", "files": { "a.xlsx": budget }, "steps": [
            { "path": "a.xlsx", "operations": [cell("A1", "$100"), cell("B2", "=SUM(A1:A2)"), cell("C3", "'007"), cell("D1", "50%"), cell("D2", "")], "expected": "current" },
            { "path": "a.xlsx", "operations": set, "expected": "stale" },
            { "path": "a.xlsx", "operations": format(json!({ "bold": true, "italic": true, "fontSize": 18.5, "horizontalAlign": "center", "fillColor": "#FFEEAA", "textColor": "#112233", "numberFormat": "0.00" })) },
            { "path": "a.xlsx", "operations": format(json!({ "bold": null, "italic": false, "fontSize": null, "horizontalAlign": null, "fillColor": null, "textColor": null, "numberFormat": null })) },
            { "path": "a.xlsx", "operations": format(json!({})) },
            { "path": "a.xlsx", "operations": format(json!({ "fontSize": -1 })) },
            { "path": "a.xlsx", "operations": format(json!({ "fontSize": 5000 })) },
            { "path": "a.xlsx", "operations": format(json!({ "fillColor": "pink-ish" })) },
            { "path": "a.xlsx", "operations": [{ "type": "merge", "range": "E1:F2", "merged": true }, { "type": "merge", "range": "E4:F5", "merged": true }, { "type": "merge", "range": "E1:F2", "merged": false }] },
            { "path": "a.xlsx", "operations": [{ "type": "merge", "range": "nope", "merged": true }] },
            { "path": "a.xlsx", "operations": width(1, json!(180.0)) },
            { "path": "a.xlsx", "operations": width(16383, json!(0.4)) },
            { "path": "a.xlsx", "operations": width(1, Json::Null) },
            { "path": "a.xlsx", "operations": width(1, json!(1785.0)) },
            { "path": "a.xlsx", "operations": width(1, json!(1785.5)) },
            { "path": "a.xlsx", "operations": width(1, json!(0)) },
            { "path": "a.xlsx", "operations": width(16384, json!(9)) },
            { "path": "a.xlsx", "operations": [{ "type": "cell", "sheetName": "No such sheet", "address": "A1", "rawInput": "1" }] },
            { "path": "a.xlsx", "operations": edit(json!({ "op": "explode" })) },
            { "path": "a.xlsx", "operations": edit(json!({ "op": "add_picture", "path": "/etc/hosts", "at": "A1" })) },
            { "path": "a.xlsx", "operations": edit(json!({ "op": "add_sheet", "name": "New" })) },
            { "path": "a.xlsx", "operations": set, "saveAs": "b.csv" },
            { "path": "a.xlsx", "operations": set, "saveAs": "b.xls" },
            { "path": "a.xlsx", "operations": set, "saveAs": "b.txt" },
            { "path": "a.xlsx", "operations": set, "saveAs": "../b.xlsx" },
            { "path": "a.xlsx", "operations": set, "saveAs": ".b.xlsx" },
            { "path": "a.xlsx", "operations": set, "saveAs": "a.xlsx" },
            { "path": "a.xlsx", "operations": macros },
            { "path": "a.xlsx", "operations": macros, "saveAs": "a.xlsm" },
            { "path": "a.xlsx", "operations": macros, "saveAs": "a.xlsm" },
            { "path": "a.xlsm", "operations": set },
            { "path": "a.xlsx", "operations": restore(&make(&plain)) },
            { "path": "a.xlsx", "operations": restore(b"a,b\n") },
            { "path": "a.xlsx", "operations": [{ "type": "restore", "content": "%" }] },
            { "path": "a.xlsx", "operations": [cell("A1", "x"), { "type": "restore", "content": "YQ==" }] },
            { "path": "a.xlsx", "operations": replace(Json::Null), "staged": plain },
            { "path": "a.xlsx", "operations": replace(json!(8)), "staged": staged_text },
            { "path": "a.xlsx", "operations": [] },
            { "path": "none.xlsx", "operations": [] },
        ] }),
        // Files that are something else.
        json!({ "sheet": "Sales", "files": { "a.xls": old, "b.xlsx": old, "c.xlsx": { "text": "a,b\n" }, "d.txt": { "text": "a" }, "e.xlsx": { "sheets": [] } }, "steps": [
            { "path": "a.xls", "operations": set },
            { "path": "b.xlsx", "operations": set },
            { "path": "a.xls", "operations": set, "saveAs": "a.xlsx" },
            { "path": "b.xlsx", "operations": set, "saveAs": "b2.xlsx" },
            { "path": "a.xls", "operations": restore(&make(&plain)) },
            { "path": "a.xls", "operations": restore(&make(&plain)), "saveAs": "c.csv" },
            { "path": "a.xls", "operations": restore(&make(&plain)), "saveAs": "whole.xlsx" },
            { "path": "a.xls", "operations": set, "saveAs": "a2.xls" },
            { "path": "c.xlsx", "operations": set },
            { "path": "e.xlsx", "operations": set },
            { "path": "d.txt", "operations": set },
            { "path": "d.txt", "operations": format(json!({ "bold": true })) },
            { "path": "d.txt", "operations": [{ "type": "merge", "range": "A1:B1", "merged": true }] },
            { "path": "d.txt", "operations": set, "saveAs": "d.csv" },
            { "path": "../none.csv", "operations": set },
            { "path": "none.csv", "operations": set },
            { "path": "none/a.csv", "operations": set },
        ] }),
    ]
}

/// What a file has now: the text of a text file, and of a workbook what the grid shows.
fn content(folder: &Path, name: &str) -> String {
    let bytes = fs::read(folder.join(name)).unwrap();
    if name.ends_with("sv") || name.ends_with("SV") {
        return kept(String::from_utf8(bytes).unwrap());
    }
    kept(shown(folder, name, None))
}

#[test]
fn patches() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let mut cases = patch_cases();
    for (i, case) in cases.iter_mut().enumerate() {
        let (folder, home) = (root.join(format!("{i}")), root.join(format!("home{i}")));
        fs::create_dir(&folder).unwrap();
        for (name, file) in case["files"].as_object().unwrap() {
            fs::write(folder.join(name), make(file)).unwrap();
        }
        let sheet = case["sheet"].clone();
        for step in case["steps"].as_array_mut().unwrap() {
            let path = step["path"].as_str().unwrap().to_owned();
            let version = || read_file_change_version(&folder.join(&path)).unwrap();
            let expected = match step["expected"].as_str() {
                Some("current") => Some(version()),
                Some(_) => Some(FileChangeVersion {
                    fingerprint: "stale".into(),
                    ..version()
                }),
                None => None,
            };
            let mut operations = step["operations"].clone();
            for op in operations.as_array_mut().unwrap() {
                let is_whole = ["edit", "restore", "replace"].map(|kind| op["type"] == kind);
                if sheet.is_string() && op["sheetName"].is_null() && !is_whole.contains(&true) {
                    op["sheetName"] = sheet.clone();
                }
            }
            if step["staged"].is_object() {
                let bytes = make(&step["staged"]);
                operations[0]["path"] = json!(spreadsheet_staging::stage(&home, &bytes).unwrap());
                if operations[0]["size"].is_null() {
                    operations[0]["size"] = json!(bytes.len());
                }
            }
            let result = patch_spreadsheet_batch(&SpreadsheetBatchPatchRequest {
                cwd: folder.clone(),
                cowork_home: home.clone(),
                file_path: path.clone(),
                operations: serde_json::from_value(operations).unwrap(),
                expected_file_version: expected,
                save_as: step["saveAs"].as_str().map(str::to_owned),
            });
            let target = step["saveAs"].as_str().unwrap_or(&path).to_owned();
            match result {
                SpreadsheetEditResult::Ok { version, .. } => {
                    step["result"] = json!("ok");
                    if version.is_some() {
                        step["content"] = json!(content(&folder, &target));
                    }
                }
                SpreadsheetEditResult::Err { error, .. } => {
                    step["result"] = json!(format!("{}: {}", error.kind, error.message));
                }
            }
        }
    }
    expect(AREA, "patches.json", lines(&cases));
}

/// The files of `blood/spreadsheet_files/src/benches.blood`: rows with 10 columns.
fn long_files(rows_in: u32) -> [(&'static str, Vec<u8>); 2] {
    let number = |row: u32, col: u32| format!("{}.5", (row * 7919 + col * 31) % 10_007);
    let mut text = String::new();
    let mut rows = String::from("<sheetData>");
    for row in 1..=rows_in {
        rows += &format!("<row r=\"{row}\">");
        for col in 0..8 {
            let (name, value) = (char::from(b'A' + col as u8), number(row, col));
            rows += &format!("<c r=\"{name}{row}\"><v>{value}</v></c>");
            text += &(value + ",");
        }
        let at = row % 100;
        rows += &format!("<c r=\"I{row}\" t=\"s\"><v>{at}</v></c>");
        rows += &format!("<c r=\"J{row}\" t=\"s\"><v>{at}</v></c></row>");
        text += &format!("Text {at},Text {at}\n");
    }
    let strings: String = (0..100)
        .map(|i| format!("<si><t>Text {i}</t></si>"))
        .collect();
    let more = json!([[
        "xl/sharedStrings.xml",
        format!("<sst xmlns=\"{MAIN}\">{strings}</sst>")
    ]]);
    let own = book(&[sheet(&(rows + "</sheetData>"))], &more);
    [("a.xlsx", own), ("a.csv", text.into_bytes())]
}

/// Prints how long long files take, to compare with `blood bench -k spreadsheet_files`:
/// `cargo test --release -p cowork-office --lib blood_interop::spreadsheet_files::speed -- --ignored --nocapture`.
/// The snapshot of a workbook stops at 8,388,608 characters in a sheet, so it has fewer rows.
#[test]
#[ignore = "only measures"]
fn speed() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let (folder, home) = (root.join("ws"), root.join("home"));
    fs::create_dir(&folder).unwrap();
    let median = |what: &str, run: &mut dyn FnMut()| {
        let mut times: Vec<_> = (0..9)
            .map(|_| {
                let start = std::time::Instant::now();
                run();
                start.elapsed()
            })
            .collect();
        times.sort();
        eprintln!("{what}: {:?}", times[4]);
    };
    let all = [20_000, 100_000].map(|rows| long_files(rows).map(|file| (rows, file)));
    for (rows, (name, bytes)) in all.into_iter().flatten() {
        fs::write(folder.join(name), bytes).unwrap();
        if rows == 20_000 || name == "a.csv" {
            median(&format!("snapshot of {name}, {rows} rows"), &mut || {
                assert!(shown(&folder, name, None).starts_with("{\"ok\":true"));
            });
        }
        median(&format!("one cell of {name}, {rows} rows"), &mut || {
            let ops = json!([{ "type": "cell", "address": "B5", "rawInput": "7" }]);
            let result = patch_spreadsheet_batch(&SpreadsheetBatchPatchRequest {
                cwd: folder.clone(),
                cowork_home: home.clone(),
                file_path: name.to_owned(),
                operations: serde_json::from_value(ops).unwrap(),
                expected_file_version: None,
                save_as: None,
            });
            assert!(matches!(result, SpreadsheetEditResult::Ok { .. }));
        });
    }
}
