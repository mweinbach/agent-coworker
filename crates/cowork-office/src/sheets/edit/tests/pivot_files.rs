//! Pivot tables as other programs write them, also when they are damaged.

use super::pivots::{
    CACHE, RECORDS, Random, TABLE, apply, check_pivots, error, pivot, rows, simple,
};
use super::*;

/// Changes the text of a part.
pub fn patched(bytes: &[u8], part: &str, change: impl FnOnce(String) -> String) -> Vec<u8> {
    let mut package = Package::open(bytes).unwrap();
    let old = package.text(part).unwrap().unwrap();
    let new = change(old.clone());
    assert_ne!(old, new, "nothing to change in {part}");
    package.set(part, new);
    package.save().unwrap()
}

/// What Excel writes for sales by region with a filter for the year, where one region is hidden and
/// one is no longer in the data.
pub fn from_excel() -> Vec<u8> {
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let bytes = edit(
        &simple(),
        json!([{"op": "set", "range": "Data!A1", "values": [
            ["Region", "Year", "Sales"],
            ["East", 2023, 10], ["West", 2024, 20], ["East", 2024, 30], ["North", 2024, 40], ["West", 2024, 5.5]
        ]}, {"op": "clear", "range": "Data!D1:E6"}]),
    )
    .bytes;
    let bytes = patched(&bytes, CACHE, |old| {
        let id = old
            .split("r:id=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        format!(
            r##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pivotCacheDefinition xmlns="{MAIN}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" mc:Ignorable="xr" xmlns:xr="http://schemas.microsoft.com/office/spreadsheetml/2014/revision" r:id="{id}" xr:uid="{{00000000-000A-0000-FFFF-FFFF00000000}}" refreshedBy="Somebody" refreshedDate="45292.5" createdVersion="8" refreshedVersion="8" minRefreshableVersion="3" recordCount="5"><cacheSource type="worksheet"><worksheetSource ref="A1:C6" sheet="Data"/></cacheSource><cacheFields count="3"><cacheField name="Region" numFmtId="0"><sharedItems count="4"><s v="East"/><s v="West"/><s v="North"/><s v="Gone"/></sharedItems></cacheField><cacheField name="Year" numFmtId="0"><sharedItems containsSemiMixedTypes="0" containsString="0" containsNumber="1" containsInteger="1" minValue="2023" maxValue="2024" count="2"><n v="2023"/><n v="2024"/></sharedItems></cacheField><cacheField name="Sales" numFmtId="0"><sharedItems containsSemiMixedTypes="0" containsString="0" containsNumber="1" minValue="5.5" maxValue="40"/></cacheField></cacheFields><extLst><ext uri="{{725AE2AE-9491-48be-B2B4-4EB974FC3084}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:pivotCacheDefinition pivotCacheId="123"/></ext></extLst></pivotCacheDefinition>"##
        )
    });
    let bytes = patched(&bytes, RECORDS, |_| {
        let rows = [
            (0, 0, "10"),
            (1, 1, "20"),
            (0, 1, "30"),
            (2, 1, "40"),
            (1, 1, "5.5"),
        ];
        let rows: String = rows
            .iter()
            .map(|(a, b, c)| format!(r#"<r><x v="{a}"/><x v="{b}"/><n v="{c}"/></r>"#))
            .collect();
        format!(r#"<pivotCacheRecords xmlns="{MAIN}" count="5">{rows}</pivotCacheRecords>"#)
    });
    let bytes = patched(&bytes, TABLE, |_| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pivotTableDefinition xmlns="{MAIN}" name="PivotTable1" cacheId="1" applyNumberFormats="0" applyBorderFormats="0" applyFontFormats="0" applyPatternFormats="0" applyAlignmentFormats="0" applyWidthHeightFormats="1" dataCaption="Values" updatedVersion="8" minRefreshableVersion="3" useAutoFormatting="1" itemPrintTitles="1" createdVersion="8" indent="0" outline="1" outlineData="1" multipleFieldFilters="0" chartFormat="1"><location ref="A3:B6" firstHeaderRow="1" firstDataRow="1" firstDataCol="1" rowPageCount="1" colPageCount="1"/><pivotFields count="3"><pivotField axis="axisRow" showAll="0"><items count="5"><item x="0"/><item h="1" x="2"/><item x="1"/><item m="1" x="3"/><item t="default"/></items></pivotField><pivotField axis="axisPage" showAll="0"><items count="3"><item x="0"/><item x="1"/><item t="default"/></items></pivotField><pivotField dataField="1" showAll="0"/></pivotFields><rowFields count="1"><field x="0"/></rowFields><rowItems count="3"><i><x/></i><i><x v="2"/></i><i t="grand"><x/></i></rowItems><colItems count="1"><i/></colItems><pageFields count="1"><pageField fld="1" item="1" hier="-1"/></pageFields><dataFields count="1"><dataField name="Sum of Sales" fld="2" baseField="0" baseItem="0"/></dataFields><pivotTableStyleInfo name="PivotStyleMedium9" showRowHeaders="1" showColHeaders="1" showRowStripes="0" showColStripes="0" showLastColumn="1"/><extLst><ext uri="{{962EF5D1-5CA2-4c93-8EF4-DBF5C05439D2}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:pivotTableDefinition hideValuesRow="1"/></ext></extLst></pivotTableDefinition>"#
        )
    });
    // The cells of the table it replaces.
    apply(&bytes, json!({"op": "clear", "range": "Pivot!A7:D7"}))
}

#[test]
fn a_file_from_excel_is_understood_and_refreshed() {
    let bytes = from_excel();
    let own = pivot(&bytes);
    assert_eq!(own.why_fixed(), None);
    assert_eq!(own.frame().whole().to_string(), "A1:B6");
    assert_eq!(own.pages[0].item, Some(1));
    let hidden: Vec<bool> = own.fields[0].items.iter().map(|i| i.hidden).collect();
    assert_eq!(hidden, [false, true, false, false]);

    let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
    let expected = [
        "Year|2024",
        "",
        "Row Labels|Sum of Sales",
        "East|30",
        "West|25.5",
        "Grand Total|55.5",
    ];
    assert_eq!(rows(&bytes, "Pivot", "A1:B6"), expected);
    // What is not understood stays in the file.
    let cache = text(&bytes, CACHE);
    assert!(
        cache.contains("pivotCacheId=\"123\"") && cache.contains("xr:uid"),
        "{cache}"
    );
    let table = text(&bytes, TABLE);
    assert!(
        table.contains("chartFormat=\"1\"") && table.contains("PivotStyleMedium9"),
        "{table}"
    );
}

#[test]
fn a_file_without_its_own_copy_of_the_data_reads_the_source() {
    let bytes = from_excel();
    let mut package = Package::open(&bytes).unwrap();
    let link = package.relationships(CACHE).unwrap().remove(0);
    package.remove_relationship(CACHE, &link.id).unwrap();
    package.remove(RECORDS);
    let bytes = patched(&package.save().unwrap(), CACHE, |old| {
        let (start, rest) = old.split_once("r:id=\"").unwrap();
        format!("{start}saveData=\"0\" {}", rest.split_once('"').unwrap().1)
    });
    let bytes = apply(
        &bytes,
        json!({"op": "change_pivot", "name": "PivotTable1", "values": [{"field": "Sales", "function": "count"}]}),
    );
    assert_eq!(
        rows(&bytes, "Pivot", "A4:B6"),
        ["East|1", "West|2", "Grand Total|3"]
    );
}

#[test]
fn what_cannot_be_calculated_keeps_its_values_and_says_why() {
    let before = rows(&from_excel(), "Pivot", "A1:D8");
    let external = patched(&from_excel(), CACHE, |old| {
        let (start, rest) = old.split_once("<cacheSource").unwrap();
        let rest = rest.split_once("</cacheSource>").unwrap().1;
        format!("{start}<cacheSource type=\"external\" connectionId=\"1\"/>{rest}")
    });
    let workbook = patched(&from_excel(), CACHE, |old| {
        old.replace("<worksheetSource ", "<worksheetSource r:id=\"rId9\" ")
    });
    let cube = patched(&from_excel(), CACHE, |old| {
        old.replace(
            "</cacheFields>",
            "</cacheFields><cacheHierarchies count=\"1\"><cacheHierarchy uniqueName=\"[Region]\"/></cacheHierarchies>",
        )
    });
    let items = patched(&from_excel(), CACHE, |old| {
        old.replace(
            "</cacheFields>",
            "</cacheFields><calculatedItems count=\"1\"><calculatedItem formula=\"East+West\"/></calculatedItems>",
        )
    });
    for (bytes, reason) in [
        (external, "connection outside"),
        (workbook, "another workbook"),
        (cube, "OLAP"),
        (items, "calculated item"),
    ] {
        let book = read(&bytes);
        // The copy of data that is somewhere else is enough for changes.
        let is_fixed = pivot(&bytes).why_fixed().is_some();
        assert_eq!(is_fixed, reason == "OLAP" || reason == "calculated item");
        assert_eq!(book.notes.iter().any(|n| n.contains(reason)), is_fixed);
        let message = error(
            &bytes,
            json!({"op": "refresh_pivot", "name": "PivotTable1"}),
        );
        assert!(message.contains(reason), "{message}");
        // Refreshing everything goes on with the others.
        let bytes = apply(&bytes, json!({"op": "refresh_pivot"}));
        assert_eq!(rows(&bytes, "Pivot", "A1:D8"), before);
    }
}

#[test]
fn damaged_pivot_parts_never_stop_the_program() {
    let bytes = apply(
        &from_excel(),
        json!({"op": "change_pivot", "name": "PivotTable1", "rows": ["Region", "Year"], "filters": [],
            "fields": {"Year": {"group": {"by": 1}}}}),
    );
    let mut random = Random(11);
    let mut read_well = 0;
    for step in 0..600 {
        let part = [CACHE, RECORDS, TABLE][step % 3];
        let broken = patched_loosely(&bytes, part, |text| damage(text, &mut random));
        let Ok(file) = XlsxFile::open(&broken) else {
            continue;
        };
        let mut file = file;
        if file.read().is_err() {
            continue;
        }
        for op in [
            json!({"op": "refresh_pivot"}),
            json!({"op": "change_pivot", "name": "PivotTable1", "rows": ["Year"], "columns": ["Region"], "overwrite": true}),
            json!({"op": "delete_pivot", "name": "PivotTable1"}),
        ] {
            let Ok(edited) = try_edit(&broken, json!([op])) else {
                continue;
            };
            read(&edited.bytes);
            // A refresh writes everything again, so the damage is gone.
            let refresh =
                json!([{"op": "refresh_pivot", "name": "PivotTable1", "overwrite": true}]);
            if op["op"] == "change_pivot"
                && let Ok(edited) = try_edit(&edited.bytes, refresh)
            {
                check_pivots(&edited.bytes);
                read_well += 1;
            }
        }
    }
    assert!(
        read_well > 100,
        "only {read_well} files were still good enough to change"
    );
}

/// Changes a few values and elements of a part, or cuts it off.
pub fn damage(text: &mut String, random: &mut Random) {
    const WORDS: [&str; 10] = [
        "-1",
        "4294967295",
        "99999999999999999999",
        "0",
        "NaN",
        "1e308",
        "A1:XFD1048576",
        "",
        "x",
        "2",
    ];
    for _ in 0..=random.below(3) {
        match random.below(5) {
            // Another value for an attribute.
            0..=2 => {
                let quotes: Vec<usize> = text.match_indices("=\"").map(|m| m.0 + 2).collect();
                let at = quotes[random.below(quotes.len())];
                let Some(end) = text[at..].find('"') else {
                    continue;
                };
                text.replace_range(at..at + end, WORDS[random.below(WORDS.len())]);
            }
            // An element that is there twice or not at all.
            3 => {
                let starts: Vec<usize> = text.match_indices('<').map(|m| m.0).collect();
                let at = starts[random.below(starts.len())];
                let Some(end) = text[at..].find("/>") else {
                    continue;
                };
                let own = text[at..at + end + 2].to_owned();
                if own[1..].contains('<') {
                    continue;
                }
                let again = if random.below(2) == 0 {
                    own.repeat(3)
                } else {
                    String::new()
                };
                text.replace_range(at..at + end + 2, &again);
            }
            _ if random.below(8) == 0 => text.truncate(random.below(text.len())),
            _ => {}
        }
        if text.len() < 200 {
            break;
        }
    }
}

pub fn patched_loosely(bytes: &[u8], part: &str, change: impl FnOnce(&mut String)) -> Vec<u8> {
    let mut package = Package::open(bytes).unwrap();
    let mut text = package.text(part).unwrap().unwrap();
    change(&mut text);
    package.set(part, text);
    package.save().unwrap()
}
