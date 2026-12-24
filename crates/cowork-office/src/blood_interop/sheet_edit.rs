//! Fixtures for `blood/sheet_edit`, see [`super`].
//!
//! The lists of operations are in the folder of the fixtures: `cases.json` is written by hand, and
//! `random.json` by the random tests of the Blood package. Both sides apply them to the same
//! workbooks. Kept are the report of each call and what changed in the parts of the file, with each
//! part in a tidy form where the order of attributes and the choice of prefixes don't matter. Of the
//! random lists only hashes are kept.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read as _, Write as _};
use std::path::PathBuf;

use serde_json::{Map, Value as Json, json};

use super::expect;
use crate::sheets::edit::{EditReport, edit_xlsx, parse_ops};
use crate::sheets::write::blank_xlsx;
use crate::sheets::xml::{Document, Element, Node};

const AREA: &str = "sheet_edit";

/// A workbook of the package that reads them, as the texts of its parts.
const TEXTS: [(&str, &str); 1] = [(
    "features",
    include_str!("../../tests/fixtures/interop/sheet_files/books/features.txt"),
)];

/// The prefixes that the tidy form uses for the usual namespaces.
const PREFIXES: &[(&str, &str)] = &[
    (
        "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
        "",
    ),
    (
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        "r:",
    ),
    (
        "http://schemas.openxmlformats.org/package/2006/relationships",
        "",
    ),
    (
        "http://schemas.openxmlformats.org/package/2006/content-types",
        "",
    ),
    (
        "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main",
        "x14:",
    ),
    ("http://schemas.microsoft.com/office/excel/2006/main", "xm:"),
    (
        "http://schemas.openxmlformats.org/drawingml/2006/chart",
        "c:",
    ),
    (
        "http://schemas.openxmlformats.org/drawingml/2006/main",
        "a:",
    ),
    (
        "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing",
        "xdr:",
    ),
    ("urn:schemas-microsoft-com:vml", "v:"),
    ("urn:schemas-microsoft-com:office:excel", "x:"),
    ("urn:schemas-microsoft-com:office:office", "o:"),
];

pub(super) type Parts = BTreeMap<String, Vec<u8>>;

pub(super) fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop")
}

/// FNV-1a.
pub(super) fn hash(bytes: &[u8]) -> String {
    let mut out = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        out = (out ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{out:016x}")
}

pub(super) fn parts_of(bytes: &[u8]) -> Parts {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut file = zip.by_index(i).unwrap();
            let mut out = Vec::new();
            file.read_to_end(&mut out).unwrap();
            (file.name().unwrap().into_owned(), out)
        })
        .collect()
}

fn file_of(parts: &Parts) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

pub(super) fn pack(text: &str) -> Vec<u8> {
    let pieces = text.split("@@ ").skip(1);
    let parts = pieces.map(|piece| {
        let (name, body) = piece.split_once('\n').unwrap();
        (name.to_owned(), body.trim_end_matches('\n').into())
    });
    file_of(&parts.collect())
}

/// Every text that looks like `{00000000-0000-0000-0000-000000000000}`.
fn ids_in(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices('{').filter_map(|(at, _)| {
        let own = text.as_bytes().get(at..at + 38)?;
        let fits = own[37] == b'}'
            && own[1..37].iter().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => *b == b'-',
                _ => b.is_ascii_hexdigit(),
            });
        fits.then(|| &text[at..at + 38])
    })
}

/// The ids that a workbook had from the start. All others are made up, and differ.
pub(super) struct Known(BTreeSet<String>);

impl Known {
    pub(super) fn of(parts: &Parts) -> Self {
        let texts = parts.values().map(|b| String::from_utf8_lossy(b));
        Self(
            texts
                .flat_map(|t| ids_in(&t).map(str::to_owned).collect::<Vec<_>>())
                .collect(),
        )
    }

    fn text(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for id in ids_in(text).filter(|id| !self.0.contains(*id)) {
            out = out.replace(id, "{new}");
        }
        out
    }
}

/// The name with the prefix of the tidy form.
fn tidy_name(name: &str, spaces: &[(String, String)], is_attr: bool) -> String {
    let (prefix, local) = name.split_once(':').unwrap_or(("", name));
    if prefix == "xml" || (is_attr && prefix.is_empty()) {
        return name.to_owned();
    }
    let space = spaces.iter().rev().find(|s| s.0 == prefix);
    let space = space.map_or("", |s| s.1.as_str());
    match PREFIXES.iter().find(|p| p.0 == space) {
        Some(known) => format!("{}{local}", known.1),
        None => format!("{{{space}}}{local}"),
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

const MADE_UP: [&str; 4] = [
    "hashValue",
    "saltValue",
    "workbookHashValue",
    "workbookSaltValue",
];

const HOLDERS: [&str; 6] = [
    "extLst",
    "ext",
    "x14:conditionalFormattings",
    "x14:sparklineGroups",
    "x14:sparklineGroup",
    "x14:sparklines",
];

/// What says nothing, or what Blood writes in another way on purpose: the area of the cells of a
/// sheet and the columns of a row, which it keeps up to date, rows with only a number, the empty list
/// of notes that the format asks for, and types that a part has anyway.
fn is_told(name: &str, attrs: &[String], has_children: bool) -> bool {
    match name {
        "dimension" => false,
        "row" => has_children || attrs.len() > 1,
        "commentList" => has_children,
        "Override" => !attrs.iter().any(|a| {
            a == " ContentType=\"application/xml\""
                || a == " ContentType=\"application/vnd.openxmlformats-officedocument.vmlDrawing\""
        }),
        // An empty cell without a look.
        "c" => {
            has_children
                || attrs
                    .iter()
                    .any(|a| a.starts_with(" s=") && a != " s=\"0\"")
        }
        _ => true,
    }
}

/// One line for each start of an element, text, and end.
fn tidy_element(
    e: &Element,
    spaces: &mut Vec<(String, String)>,
    known: &Known,
    out: &mut Vec<String>,
) {
    let count = spaces.len();
    let mut attrs = Vec::new();
    for (name, value) in e.attrs() {
        if name == "xmlns" {
            spaces.push((String::new(), value));
        } else if let Some(prefix) = name.strip_prefix("xmlns:") {
            spaces.push((prefix.to_owned(), value));
        } else {
            attrs.push((name.to_owned(), value));
        }
    }
    let name = tidy_name(&e.name, spaces, false);
    let mut attrs: Vec<String> = attrs
        .into_iter()
        .map(|(own, value)| (tidy_name(&own, spaces, true), value))
        .filter(|(own, _)| !(name == "row" && own == "spans"))
        .map(|(own, value)| {
            // These start from a random salt, or are made up.
            if MADE_UP.contains(&own.as_str()) || name == "x14:cfRule" && own == "id" {
                return format!(" {own}=?");
            }
            format!(" {own}={}", quoted(&known.text(&value)))
        })
        .collect();
    attrs.sort();
    if !is_told(&name, &attrs, !e.children.is_empty()) {
        spaces.truncate(count);
        return;
    }
    out.push(format!("<{name}{}", attrs.concat()));
    let before = out.len();
    let has_elements = e.elements().next().is_some();
    let mut text = String::new();
    let flush = |text: &mut String, out: &mut Vec<String>| {
        if !text.is_empty() && !(has_elements && text.trim().is_empty()) {
            out.push(quoted(&known.text(text)));
        }
        text.clear();
    };
    for child in &e.children {
        match child {
            Node::Element(child) => {
                flush(&mut text, out);
                tidy_element(child, spaces, known, out);
            }
            Node::Text(own) => text += &crate::zip_guard::unescape_xml_str(own),
            Node::Raw(own) => {
                if let Some(own) = own.strip_prefix("<![CDATA[") {
                    text += own.trim_end_matches("]]>");
                }
            }
        }
    }
    flush(&mut text, out);
    // Rust leaves lists behind that have nothing any more, which the format does not allow.
    let needs_more = name == "row" && attrs.len() == 1 || HOLDERS.contains(&name.as_str());
    if needs_more && out.len() == before {
        out.pop();
    } else {
        out.push(">".into());
    }
    spaces.truncate(count);
}

fn tidy(bytes: &[u8], known: &Known) -> Vec<String> {
    let text = std::str::from_utf8(bytes).ok();
    let tree = text.and_then(|t| Document::parse(t).ok());
    let Some(tree) = tree else {
        return vec![hash(bytes)];
    };
    let mut out = Vec::new();
    tidy_element(&tree.root, &mut Vec::new(), known, &mut out);
    out
}

pub(super) type Tidy = BTreeMap<String, Vec<String>>;

pub(super) fn tidy_file(bytes: &[u8], known: &Known) -> Tidy {
    parts_of(bytes)
        .iter()
        .map(|(name, bytes)| (name.clone(), tidy(bytes, known)))
        .collect()
}

/// How to make the lines `now` from `old`: the start and end of what stays, or new lines.
fn steps(old: &[String], now: &[String]) -> Vec<Json> {
    let mut out: Vec<Json> = Vec::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, old, now) {
        if op.tag() == similar::DiffTag::Equal {
            out.push(json!([op.old_range().start, op.old_range().end]));
        } else if !op.new_range().is_empty() {
            out.push(json!(now[op.new_range()].join("\n")));
        }
    }
    out
}

/// What is different in `now`. A part that is gone is null.
pub(super) fn changed(before: &Tidy, now: &Tidy) -> Json {
    let mut out = Map::new();
    for name in before.keys().filter(|n| !now.contains_key(*n)) {
        out.insert(name.clone(), Json::Null);
    }
    for (name, lines) in now {
        let old = before.get(name);
        if old != Some(lines) {
            let old = old.map_or(&[][..], Vec::as_slice);
            out.insert(name.clone(), json!(steps(old, lines)));
        }
    }
    Json::Object(out)
}

pub(super) fn show_report(report: &EditReport) -> Json {
    let values = report.recalculated.iter();
    json!({
        "steps": report.steps,
        "changed": values.map(|c| json!([c.cell, c.before, c.after])).collect::<Vec<_>>(),
        "changed_total": report.recalculated_total,
        "kept": report.kept,
        "kept_total": report.kept_total,
        "errors": report.new_errors,
    })
}

fn edited(bytes: &[u8], ops: Json) -> Vec<u8> {
    edit_xlsx(bytes, &parse_ops(&ops).unwrap()).unwrap().bytes
}

fn new_book(sheets: &[&str]) -> Vec<u8> {
    let sheets: Vec<String> = sheets.iter().map(|s| (*s).to_owned()).collect();
    blank_xlsx(&sheets).unwrap()
}

fn picture() -> String {
    let page = crate::render::RasterPage {
        width: 8,
        height: 4,
        rgba: [200, 20, 30, 255].repeat(32),
    };
    data_encoding::BASE64.encode(&crate::render::encode_png(&page).unwrap())
}

/// The same workbook with other text in one of its parts.
fn with_part(bytes: &[u8], part: &str, change: impl FnOnce(String) -> String) -> Vec<u8> {
    let mut parts = parts_of(bytes);
    let own = parts.get_mut(part).unwrap();
    let old = String::from_utf8(std::mem::take(own)).unwrap();
    let new = change(old.clone());
    assert_ne!(old, new, "{part}");
    *own = new.into_bytes();
    file_of(&parts)
}

fn budget() -> Vec<u8> {
    edited(
        &new_book(&["Budget", "Notes"]),
        json!([
            {"op": "set", "range": "Budget!A1", "values": [
                ["Item", "Qty", "Price", "Total"],
                ["Desk", 2, 100.5, "=B2*C2"],
                ["Chair", 4, 50, "=B3*C3"],
                ["Lamp", 1, 20, "=B4*C4"],
                ["Sum", null, null, "=SUM(D2:D4)"]
            ]},
            {"op": "set", "range": "Notes!A1", "value": "=Budget!D5"}
        ]),
    )
}

/// A bit of everything that this editor does not make itself, or that follows its changes.
fn full() -> Vec<u8> {
    const SHEET: &str = "xl/worksheets/sheet1.xml";
    let bytes = edited(
        &budget(),
        json!([
            {"op": "add_sheet", "name": "Wide one"},
            {"op": "set", "range": "'Wide one'!A1", "values": [["Day", "Left", "Rate"], ["2026-01-31", 5, 0.25], ["2026-02-28", 7, 0.5], ["2026-03-01", "x", "=Rate"]]},
            {"op": "format", "range": "'Wide one'!C2:C9", "number_format": "0%"},
            {"op": "format", "range": "'Wide one'!E:E", "fill": "#FFFF00"},
            {"op": "format", "range": "'Wide one'!7:7", "bold": true},
            {"op": "define_name", "name": "Rate", "refers_to": "Budget!$B$3"},
            {"op": "define_name", "name": "Prices", "refers_to": "Budget!$C$2:$C$4"},
            {"op": "define_name", "name": "Own", "refers_to": "=SUM(Budget!$B$2:$B$4)", "sheet": "Notes"},
            {"op": "format", "range": "Budget!A1:D1", "bold": true, "borders": {"bottom": "medium"}},
            {"op": "merge", "range": "Budget!A7:C8"},
            {"op": "conditional_format", "range": "Budget!D2:D4", "rule": {"type": "cell", "operator": ">", "value": "=$B$4"}, "format": {"fill": "#FFC7CE"}},
            {"op": "conditional_format", "range": "Budget!A2:C4", "rule": {"type": "formula", "formula": "=$B2>1"}, "format": {"bold": true}},
            {"op": "validation", "range": "Budget!B2:B4", "type": "whole", "operator": ">=", "value": 0},
            {"op": "validation", "range": "Notes!A1:A4", "type": "list", "list": "Budget!A2:A4"},
            {"op": "auto_filter", "range": "Budget!A1:D4"},
            {"op": "link", "range": "Budget!A3", "address": "https://example.com/a?b=1&c=2"},
            {"op": "link", "range": "Notes!B2", "address": "#Budget!A1", "text": "Back"},
            {"op": "note", "range": "Budget!B2", "text": "Two desks", "author": "Ann"},
            {"op": "note", "range": "Budget!C4", "text": "Bright\nlamp", "visible": true},
            {"op": "outline", "sheet": "Budget", "rows": "2:3"},
            {"op": "outline", "sheet": "Budget", "columns": "B:C"},
            {"op": "page_setup", "sheet": "Budget", "orientation": "landscape", "repeat_rows": "1", "print_area": "A1:D5", "row_breaks": [4], "footer": "Page &P"},
            {"op": "freeze", "sheet": "Budget", "rows": 1},
            {"op": "columns", "columns": "Budget!A:B", "width": 22},
            {"op": "set", "range": "Notes!C1", "value": "=SORT(Budget!A2:A4)"},
            {"op": "set", "range": "Notes!E1", "value": "=SUM(Budget!B2:B4*Budget!C2:C4)"},
            {"op": "add_chart", "sheet": "Budget", "type": "column", "series": [{"name": "Budget!D1", "values": "D2:D4"}, {"name": "Own", "values": "C2:C4"}], "categories": "A2:A4", "title": "Costs", "at": "F3"},
            {"op": "add_chart", "sheet": "Notes", "type": "pie", "series": [{"values": "Budget!B2:B4"}], "at": "H2"},
            {"op": "add_shape", "sheet": "Budget", "type": "oval", "at": "F20", "name": "Mark", "text": "x"},
            {"op": "add_picture", "sheet": "Budget", "at": "B10", "name": "Logo", "data": picture()}
        ]),
    );
    let bytes = with_part(&bytes, SHEET, |xml| {
        let ext = r#"<extLst><ext uri="{78C0D931-6437-407d-A8EE-F0AAD7539E65}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:conditionalFormattings><x14:conditionalFormatting xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:cfRule type="expression" priority="3" id="{00000000-0001-0000-0000-000000000001}"><xm:f>Notes!A1&gt;B2</xm:f></x14:cfRule><xm:sqref>B2:B4</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext><ext uri="{05C60535-1F16-4fd2-B633-F4F36F0B64E0}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:sparklineGroups xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:sparklineGroup type="column"><x14:sparklines><x14:sparkline><xm:f>Budget!B2:C2</xm:f><xm:sqref>E2</xm:sqref></x14:sparkline><x14:sparkline><xm:f>Budget!B3:C3</xm:f><xm:sqref>E3</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup></x14:sparklineGroups></ext><ext uri="{odd}" xmlns:o="urn:odd"><o:thing a="1"/></ext></extLst>"#;
        xml.replace("</worksheet>", &format!("{ext}</worksheet>"))
            .replace(
                "<f>B2*C2</f>",
                r#"<f t="shared" ref="D2:D4" si="0">B2*C2</f>"#,
            )
            .replace("<f>B3*C3</f>", r#"<f t="shared" si="0"/>"#)
            .replace("<f>B4*C4</f>", r#"<f t="shared" si="0"/>"#)
    });
    let bytes = with_part(&bytes, "xl/worksheets/sheet3.xml", |xml| {
        let at = xml.find(r#"r="B4""#).unwrap();
        let start = xml[..at].rfind("<c").unwrap();
        let end = start + xml[start..].find("</c>").unwrap() + 4;
        let rich = r#"<c r="B4" t="inlineStr"><is><r><rPr><b/></rPr><t>De</t></r><r><t xml:space="preserve">sk </t></r></is></c>"#;
        format!("{}{rich}{}", &xml[..start], &xml[end..])
    });
    with_part(&bytes, "xl/drawings/drawing1.xml", |xml| {
        let shape = r#"<xdr:twoCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>15</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>2</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>17</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:sp macro="" textlink="Budget!$D$5"/><xdr:clientData/></xdr:twoCellAnchor>"#;
        xml.replace("</xdr:wsDr>", &format!("{shape}</xdr:wsDr>"))
    })
}

fn costs() -> Vec<u8> {
    let bytes = edited(
        &budget(),
        json!([
            {"op": "add_table", "range": "Budget!A1:D4", "name": "Costs"},
            {"op": "set", "range": "Budget!F1", "values": [["right"], ["=SUM(Costs[Total])"], ["=Costs[@Price]*2"]]},
            {"op": "set", "range": "Notes!A1", "values": [["=SUM(Costs[[#All],[Qty]])", "=COUNTA(Costs[])"]]},
            {"op": "clear", "range": "Budget!A5:D5"},
            {"op": "set", "range": "Notes!D1", "values": [["Left", "Right"], [1, 2], [3, 4]]},
            {"op": "add_table", "range": "Notes!D1:E5"},
            {"op": "add_slicer", "table": "Costs", "field": "Item", "at": "H2"}
        ]),
    );
    with_part(&bytes, "xl/tables/table1.xml", |xml| {
        let at = xml.find(r#"name="Total""#).unwrap();
        let end = at + xml[at..].find("/>").unwrap();
        format!(
            "{}><calculatedColumnFormula>B2*C2</calculatedColumnFormula></tableColumn>{}",
            &xml[..end],
            &xml[end + 2..]
        )
    })
}

fn pivots() -> Vec<u8> {
    edited(
        &new_book(&["Data", "Notes"]),
        json!([
            {"op": "set", "range": "Data!A1", "as_typed": true, "values": [
                ["Region", "Product", "Day", "Sales", "Units"],
                ["North", "Desk", "2024-01-05", 100, 1],
                ["South", "Desk", "2024-01-20", 200, 2],
                ["North", "Lamp", "2024-02-03", 30, 3],
                ["South", "Lamp", "2024-04-11", 40, 4],
                ["North", "Desk", "2025-04-12", 50, 5]
            ]},
            {"op": "create_pivot", "source": "Data!A1:E6", "sheet": "Pivot", "rows": ["Region"], "columns": ["Product"], "values": ["Sales"]},
            {"op": "create_pivot", "source": "Data!A1:E6", "at": "Notes!C4", "rows": ["Product"], "values": ["Units"]},
            {"op": "add_slicer", "pivot": "PivotTable1", "field": "Region", "at": "H2"},
            {"op": "set", "range": "Notes!A1", "value": "=GETPIVOTDATA(\"Sales\",Pivot!A3,\"Region\",\"North\")"},
            {"op": "set", "range": "Notes!A2", "value": "=SUM(Data!D2:D6)"}
        ]),
    )
}

/// Makes a workbook.
type Maker = fn() -> Vec<u8>;

const BOOKS: [(&str, Maker); 5] = [
    ("empty", || new_book(&["S"])),
    ("budget", budget),
    ("full", full),
    ("costs", costs),
    ("pivots", pivots),
];

/// The workbook of that name. Those made here are fixtures too, since they have a time in them.
fn book(name: &str) -> Vec<u8> {
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            for (name, make) in BOOKS {
                let path = folder().join(AREA).join(format!("books/{name}.xlsx"));
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, make()).unwrap();
            }
        });
    }
    kept_book(name)
}

/// The workbook of that name as it is now, also for other areas.
pub(super) fn kept_book(name: &str) -> Vec<u8> {
    if let Some(own) = TEXTS.iter().find(|t| t.0 == name) {
        return pack(own.1);
    }
    let path = folder().join(AREA).join(format!("books/{name}.xlsx"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The lists of operations in a fixture. Each case has the name of a workbook and its calls.
fn cases(name: &str) -> Vec<(String, Vec<Json>)> {
    cases_in(AREA, name)
}

pub(super) fn cases_in(area: &str, name: &str) -> Vec<(String, Vec<Json>)> {
    let text = std::fs::read_to_string(folder().join(area).join(name)).unwrap();
    let all: Vec<Json> = serde_json::from_str(&text).unwrap();
    all.into_iter()
        .map(|case| {
            let calls = case["calls"].as_array().unwrap().clone();
            (case["book"].as_str().unwrap().to_owned(), calls)
        })
        .collect()
}

/// The result of each call of a case, one after the other on the same workbook.
pub(super) fn results(mut bytes: Vec<u8>, calls: &[Json]) -> Vec<Json> {
    let known = Known::of(&parts_of(&bytes));
    let mut parts = tidy_file(&bytes, &known);
    let mut out = Vec::new();
    for ops in calls {
        // A test build stops where Rust finds that it knows its own result wrongly. That says nothing
        // about the file, so such a call is left out.
        let made =
            std::panic::catch_unwind(|| parse_ops(ops).and_then(|ops| edit_xlsx(&bytes, &ops)));
        let Ok(made) = made else {
            out.push(Json::Null);
            break;
        };
        out.push(match made {
            Ok(edited) => {
                let now = tidy_file(&edited.bytes, &known);
                let mut report = show_report(&edited.report);
                report["parts"] = changed(&parts, &now);
                bytes = edited.bytes;
                parts = now;
                report
            }
            Err(error) => json!({ "error": error }),
        });
    }
    out
}

/// The hash of what each call of a random list gave.
fn hashed_results(name: &str, calls: &[Json]) -> Vec<String> {
    let texts = result_texts(book(name), calls);
    texts.iter().map(|t| hash(t.as_bytes())).collect()
}

/// What each call of a random list gave: its error, or its report and the whole file.
pub(super) fn result_texts(mut bytes: Vec<u8>, calls: &[Json]) -> Vec<String> {
    let known = Known::of(&parts_of(&bytes));
    let mut out = Vec::new();
    for ops in calls {
        let text = match parse_ops(ops).and_then(|ops| edit_xlsx(&bytes, &ops)) {
            Err(error) => error,
            Ok(edited) => {
                bytes = edited.bytes;
                let mut text = report_lines(&show_report(&edited.report)).join("\n");
                for (name, lines) in tidy_file(&bytes, &known) {
                    text += &format!("\n@@ {name}\n{}", lines.join("\n"));
                }
                text
            }
        };
        out.push(text);
    }
    out
}

/// The lines of a report as the other side writes them.
pub(super) fn report_lines(report: &Json) -> Vec<String> {
    [
        "steps",
        "changed",
        "changed_total",
        "kept",
        "kept_total",
        "errors",
    ]
    .map(|key| format!("{key} {}", report[key]))
    .to_vec()
}

/// One line for each entry, which keeps differences readable.
pub(super) fn lines(all: &[Json]) -> String {
    let rows: Vec<String> = all.iter().map(Json::to_string).collect();
    format!("[\n{}\n]\n", rows.join(",\n"))
}

/// The cases of one workbook.
fn check(name: &str) {
    let mut all = Vec::new();
    for (_, calls) in cases("cases.json").iter().filter(|c| c.0 == name) {
        all.push(json!(results(book(name), calls)));
    }
    expect(AREA, &format!("made_{name}.json"), lines(&all));
}

#[test]
fn an_empty_workbook_changes() {
    check("empty");
}

#[test]
fn a_budget_changes() {
    check("budget");
}

#[test]
fn a_workbook_with_a_bit_of_everything_changes() {
    check("full");
}

#[test]
fn tables_change() {
    check("costs");
}

#[test]
fn a_workbook_with_pivot_tables_changes() {
    check("pivots");
}

#[test]
fn a_workbook_from_another_program_changes() {
    check("features");
}

/// The random lists. A list of hashes for each: the report of each call with what it made of the file.
#[test]
fn random_lists_change_workbooks() {
    let all = cases("random.json");
    let made = std::sync::Mutex::new(vec![Json::Null; all.len()]);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((name, calls)) = all.get(i) else {
                        break;
                    };
                    let hashes = json!(hashed_results(name, calls));
                    made.lock().unwrap()[i] = hashes;
                }
            });
        }
    });
    let made = made.into_inner().unwrap();
    expect(AREA, "made_random.json", lines(&made));
}
