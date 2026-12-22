//! Pivot tables whose data is outside the workbook, used the way a person uses them.

use std::io::{Cursor, Read, Write};

use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use super::pivots::*;
use super::*;

/// The sales with a pivot table that reads them from a database.
fn outside(kind: &str) -> AppState {
    let state = with_pivot(json!({"rows": ["Region"]}));
    let bytes = view(&state).unwrap().file.bytes();
    let mut old = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut new = ZipWriter::new(Cursor::new(Vec::new()));
    for at in 0..old.len() {
        let mut part = old.by_index(at).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut text = String::new();
        part.read_to_string(&mut text).unwrap();
        if name.contains("pivotCacheDefinition") && !name.contains("_rels") {
            let (start, rest) = text.split_once("<cacheSource").unwrap();
            let end = rest.split_once("</cacheSource>").unwrap().1;
            text = format!(r#"{start}<cacheSource type="external" connectionId="1"/>{end}"#);
            if kind == "cube" {
                text = text.replacen("<cacheField ", r#"<cacheField hierarchy="1" "#, 1);
                text = text.replacen(
                    "</cacheFields>",
                    r#"</cacheFields><cacheHierarchies count="1"><cacheHierarchy uniqueName="[Sales]" caption="Sales"/></cacheHierarchies>"#,
                    1,
                );
            }
        }
        new.start_file(name, SimpleFileOptions::default()).unwrap();
        new.write_all(text.as_bytes()).unwrap();
    }
    super::state("book.xlsx", new.finish().unwrap().into_inner())
}

fn choose(rt: &mut Rt, path: Option<&Path>) {
    let (_, options) = rt.file_dialog().expect("a dialog for the file");
    assert_eq!(options.title, "Choose the file with the data of Sums");
    rt.resolve_file_dialog(path.map(Path::to_path_buf)).unwrap();
    settle(rt);
}

#[test]
fn the_data_is_refreshed_from_a_file_that_the_person_chooses() {
    let folder = tempfile::tempdir().unwrap();
    let new = folder.path().join("may.csv");
    std::fs::write(
        &new,
        "Region,Item,Year,Sales\nNorth,Tea,2026,500\nWest,Tea,2026,1\n",
    )
    .unwrap();
    let wrong = folder.path().join("people.csv");
    std::fs::write(&wrong, "Name,Age\nA,1\n").unwrap();

    let mut rt = wide(outside("database"));
    click(&mut rt, "G3");
    assert!(says(&rt, "comes from a connection outside the workbook"));
    // The layout can be changed with the copy in the file.
    press_on(&mut rt, "sheet-pivot-add-columns");
    pick(&mut rt, "Year");
    assert_eq!(shown(&rt, "G2"), "2024");
    key(&mut rt, Key::Command('z'), CMD);

    // Nothing changes without a file, or with the wrong one.
    press_on(&mut rt, "sheet-pivot-refresh");
    choose(&mut rt, None);
    assert_eq!(shown(&rt, "G3"), "40");
    press_on(&mut rt, "sheet-pivot-refresh");
    choose(&mut rt, Some(&wrong));
    assert!(says(&rt, "people.csv has no column \"Region\""));
    assert_eq!(shown(&rt, "G3"), "40");

    press_on(&mut rt, "sheet-pivot-refresh");
    choose(&mut rt, Some(&new));
    assert_eq!([shown(&rt, "F2"), shown(&rt, "G2")], ["North", "500"]);
    key(&mut rt, Key::Command('z'), CMD);
    assert_eq!(shown(&rt, "G3"), "40");
}

#[test]
fn a_file_with_several_sheets_asks_which_one() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("years.xlsx");
    let blank = blank_xlsx(&["2025".to_owned(), "2026".to_owned()]).unwrap();
    let ops = json!([
        {"op": "set", "range": "'2025'!A1", "values": [["Region", "Sales"], ["North", 1]]},
        {"op": "set", "range": "'2026'!A1", "values": [["Region", "Sales"], ["North", 2]]}
    ]);
    let file = edit_file(&blank, "a.xlsx", "a.xlsx", &parse_ops(&ops).unwrap(), None).unwrap();
    std::fs::write(&path, file.bytes).unwrap();

    let mut rt = wide(outside("database"));
    click(&mut rt, "G3");
    press_on(&mut rt, "sheet-pivot-refresh");
    choose(&mut rt, Some(&path));
    assert!(says(&rt, "2025, 2026. Say which one beside the cells."));
    press_on(&mut rt, "sheet-pivot-source");
    type_ahead(&mut rt, "2026");
    press_on(&mut rt, "sheet-pivot-submit");
    assert_eq!(shown(&rt, "G3"), "2");
    assert!(!has(&rt, "sheet-pivot-source") && has(&rt, "sheet-pivot-refresh"));
    // The path stays on this computer.
    let request = sent(&rt).last().unwrap().to_string();
    let folder = folder.path().to_string_lossy();
    assert!(request.contains("years.xlsx") && !request.contains(&*folder));
}

#[test]
fn a_cube_says_that_only_excel_can_change_it() {
    let mut rt = wide(outside("cube"));
    click(&mut rt, "G3");
    assert!(says(&rt, "can only be changed in Excel"));
    assert!(!has(&rt, "sheet-pivot-add-rows"));
    press_on(&mut rt, "sheet-pivot-refresh");
    assert!(rt.file_dialog().is_none());
}
