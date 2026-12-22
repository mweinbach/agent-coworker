//! Cells that are cut and put in another place.

use super::*;

fn moved(bytes: &[u8], from: &str, to: &str) -> Vec<u8> {
    let edited = edit(bytes, json!([{"op": "move", "from": from, "to": to}])).bytes;
    check_package(&edited);
    edited
}

fn refused(bytes: &[u8], from: &str, to: &str) -> String {
    let result = try_edit(bytes, json!([{"op": "move", "from": from, "to": to}]));
    result
        .err()
        .unwrap_or_else(|| panic!("{from} moved to {to}"))
}

fn sheet<'a>(book: &'a Workbook, name: &str) -> &'a Sheet {
    &book.sheets[book.sheet_index(name).unwrap()]
}

#[test]
fn formulas_on_every_sheet_follow_moved_cells() {
    let bytes = moved(&budget(), "Budget!D2:D5", "F3");
    let book = read(&bytes);
    let budget_sheet = sheet(&book, "Budget");
    assert_eq!(formula(budget_sheet, "F3"), "B2*C2");
    assert_eq!(formula(budget_sheet, "F6"), "SUM(F3:F5)");
    assert_eq!(formula(sheet(&book, "Notes"), "A1"), "Budget!F6");
    assert_eq!(shown(&book, "Budget", "F3:F6"), ["201", "200", "20", "421"]);
    assert_eq!(shown(&book, "Budget", "D2:D5"), ["", "", "", ""]);
    assert_eq!(shown(&book, "Notes", "A1"), ["421"]);

    // The two places can overlap.
    let bytes = moved(&budget(), "Budget!B2:C4", "C3");
    let book = read(&bytes);
    assert_eq!(shown(&book, "Budget", "C3:C5"), ["2", "4", "1"]);
    assert_eq!(formula(sheet(&book, "Budget"), "D2"), "C3*D3");
}

#[test]
fn formulas_keep_their_cells_when_either_side_goes_to_another_sheet() {
    let bytes = moved(&budget(), "Budget!B2:B4", "Notes!C7");
    let book = read(&bytes);
    assert_eq!(formula(sheet(&book, "Budget"), "D3"), "Notes!C8*C3");
    assert_eq!(shown(&book, "Budget", "D2:D5"), ["201", "200", "20", "421"]);

    let bytes = moved(&budget(), "Budget!D2:D4", "Notes!B1");
    let book = read(&bytes);
    let notes = sheet(&book, "Notes");
    assert_eq!(formula(notes, "B1"), "Budget!B2*Budget!C2");
    assert_eq!(formula(sheet(&book, "Budget"), "D5"), "SUM(Notes!B1:B3)");
    assert_eq!(shown(&book, "Notes", "A1:B1"), ["421", "201"]);

    // A formula that arrives where its cells are needs no name for them.
    let bytes = moved(&budget(), "Budget!D5", "Notes!D5");
    let bytes = moved(&bytes, "Budget!D2:D4", "Notes!D2");
    let book = read(&bytes);
    assert_eq!(formula(sheet(&book, "Notes"), "D5"), "SUM(Notes!D2:D4)");
    assert_eq!(shown(&book, "Notes", "D5"), ["421"]);
}

#[test]
fn ranges_grow_with_their_end_and_lose_what_is_replaced() {
    let total = |from: &str, to: &str| {
        let bytes = moved(&budget(), from, to);
        formula(sheet(&read(&bytes), "Budget"), "D5")
    };
    assert_eq!(total("Budget!D4", "D8"), "SUM(D2:D8)");
    assert_eq!(total("Budget!D2", "D1"), "SUM(D1:D4)");
    assert_eq!(total("Budget!D3", "F3"), "SUM(D2:D4)");
    assert_eq!(total("Budget!A2:A4", "D2"), "SUM(#REF!)");
    let bytes = moved(&budget(), "Budget!A2", "B2");
    let book = read(&bytes);
    assert_eq!(formula(sheet(&book, "Budget"), "D2"), "#REF!*C2");
    assert_eq!(shown(&book, "Budget", "D2"), ["#REF!"]);
}

#[test]
fn names_charts_and_rules_follow_moved_cells() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "define_name", "name": "Prices", "refers_to": "Budget!$C$2:$C$4"},
            {"op": "add_chart", "sheet": "Budget", "type": "column", "series": [{"values": "C2:C4"}], "categories": "A2:A4", "at": "J20"},
            {"op": "conditional_format", "range": "Budget!C2:C4", "rule": {"type": "formula", "formula": "=C2>$B2"}, "format": {"fill": "#FF0000"}},
            {"op": "validation", "range": "Budget!B2:B4", "type": "list", "list": "=$C$2:$C$4"},
            {"op": "set", "range": "Notes!A2", "value": "=SUM(Prices)"}
        ]),
    )
    .bytes;
    for (to, name, part, prefix) in [
        (
            "Budget!F12",
            "Budget!$F$12:$F$14",
            "xl/worksheets/sheet1.xml",
            "",
        ),
        (
            "Notes!F12",
            "Notes!$F$12:$F$14",
            "xl/worksheets/sheet2.xml",
            "Notes!",
        ),
    ] {
        let bytes = moved(&bytes, "Budget!C2:C4", to);
        let book = read(&bytes);
        assert_eq!(shown(&book, "Notes", "A2"), ["170.5"], "{to}");
        let workbook = text(&bytes, "xl/workbook.xml");
        assert!(
            workbook.contains(&format!(">{name}</definedName>")),
            "{workbook}"
        );
        let chart = text(&bytes, "xl/charts/chart1.xml");
        assert!(chart.contains(&format!("<c:f>{name}</c:f>")), "{chart}");
        let own = rule_texts(&bytes, "xl/worksheets/sheet1.xml", "formula1");
        assert_eq!(own, [name]);
        let xml = text(&bytes, part);
        assert!(xml.contains(r#"sqref="F12:F14""#), "{xml}");
        let away = if prefix.is_empty() {
            "$B2"
        } else {
            "Budget!$B2"
        };
        let rule = rule_texts(&bytes, part, "formula");
        assert_eq!(rule, [format!("F12>{away}")], "{xml}");
    }
}

#[test]
fn a_part_of_a_rule_moves_and_the_rest_stays() {
    let bytes = edit(
        &budget(),
        json!([{"op": "conditional_format", "range": "Budget!B2:B4", "rule": {"type": "formula", "formula": "=B2>1"}, "format": {"bold": true}}]),
    )
    .bytes;
    let bytes = moved(&bytes, "Budget!B2", "Budget!G9");
    let xml = text(&bytes, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(r#"sqref="B3:B4""#) && xml.contains(r#"sqref="G9""#),
        "{xml}"
    );
    let mut rules = rule_texts(&bytes, "xl/worksheets/sheet1.xml", "formula");
    rules.sort();
    assert_eq!(rules.len(), 2);
    assert!(
        rules[0].starts_with("B3") && rules[1].starts_with("G9"),
        "{rules:?}"
    );
}

#[test]
fn looks_merges_links_and_notes_go_along() {
    let bytes = edit(
        &annotated(),
        json!([
            {"op": "format", "range": "Budget!A2", "fill": "#00FF00"},
            {"op": "merge", "range": "Budget!A7:B8"},
            {"op": "set", "range": "Budget!A7", "value": "Wide"}
        ]),
    )
    .bytes;
    let bytes = moved(&bytes, "Budget!A2:B8", "Budget!H12");
    let xml = text(&bytes, "xl/worksheets/sheet1.xml");
    for part in [r#"<mergeCell ref="H17:I18""#, r#"<hyperlink ref="H12""#] {
        assert!(xml.contains(part), "{part}: {xml}");
    }
    assert!(text(&bytes, "xl/comments1.xml").contains(r#"ref="H12""#));
    let note = text(&bytes, "xl/drawings/vmlDrawing1.vml");
    assert!(
        note.contains("<x:Row>11</x:Row>") && note.contains("<x:Column>7</x:Column>"),
        "{note}"
    );
    let book = read(&bytes);
    let own = sheet(&book, "Budget");
    assert_eq!(own.cell(11, 7).unwrap().rich().len(), 2);
    let style = |row, col| own.cell(row, col).map_or(0, |c| c.style);
    assert_ne!(style(11, 7), 0);
    assert_eq!(style(1, 0), 0);
    assert_eq!(shown(&book, "Budget", "H17"), ["Wide"]);
}

#[test]
fn links_and_notes_reach_another_sheet() {
    let bytes = edit(
        &budget(),
        json!([{"op": "link", "range": "Budget!A2", "address": "https://example.com/desk"}]),
    )
    .bytes;
    let bytes = moved(&bytes, "Budget!A2", "Notes!C3");
    let own = text(&bytes, "xl/worksheets/sheet1.xml");
    assert!(!own.contains("hyperlink"), "{own}");
    let xml = text(&bytes, "xl/worksheets/sheet2.xml");
    assert!(
        xml.contains(r#"ref="C3""#) && xml.contains("r:id="),
        "{xml}"
    );
    let links = text(&bytes, "xl/worksheets/_rels/sheet2.xml.rels");
    assert!(links.contains("https://example.com/desk"), "{links}");

    let noted = |sheet: &Sheet| -> Vec<(u32, u32, String, String)> {
        let list = sheet.comments.iter();
        list.map(|c| (c.row, c.col, c.author.clone(), c.text.clone()))
            .collect()
    };
    let start = annotated();
    let bytes = moved(&start, "Budget!A2:B2", "Notes!B5");
    let book = read(&bytes);
    let own = |row, col| (row, col, "A".to_owned(), "About the desk".to_owned());
    assert_eq!(noted(sheet(&book, "Budget")), []);
    assert_eq!(noted(sheet(&book, "Notes")), [own(4, 1)]);
    let note = text(&bytes, "xl/drawings/vmlDrawing2.vml");
    assert!(
        note.contains("<x:Row>4</x:Row><x:Column>1</x:Column>"),
        "{note}"
    );
    assert!(!text(&bytes, "xl/drawings/vmlDrawing1.vml").contains("ClientData"));
    assert!(text(&bytes, "xl/worksheets/sheet2.xml").contains("legacyDrawing"));
    let talk = text(&bytes, "xl/threadedComments/threadedComment2.xml");
    assert!(talk.contains(r#"ref="B5" id="{1}""#), "{talk}");

    // Back again, in the parts that are there now. A note under the cells is replaced.
    let back = moved(&bytes, "Notes!B5", "Budget!A2");
    assert_eq!(noted(sheet(&read(&back), "Budget")), [own(1, 0)]);
    assert_eq!(
        text(&back, "xl/drawings/vmlDrawing1.vml")
            .matches("ClientData>")
            .count(),
        1
    );
    let names = Package::open(&back).unwrap().part_names();
    assert_eq!(names.iter().filter(|n| n.contains("omments")).count(), 4);
    let covered = moved(&bytes, "Budget!A3", "Notes!B5");
    assert_eq!(noted(sheet(&read(&covered), "Notes")), []);
}

#[test]
fn a_whole_table_moves_with_what_uses_it() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "clear", "range": "Budget!A5:D5"},
            {"op": "add_table", "range": "Budget!A1:D4", "name": "Costs"},
            {"op": "set", "range": "Notes!A1", "value": "=SUM(Costs[Total])"}
        ]),
    )
    .bytes;
    for (to, name) in [("Budget!F3", "Budget"), ("Notes!F3", "Notes")] {
        let bytes = moved(&bytes, "Budget!A1:D4", to);
        let table = text(&bytes, "xl/tables/table1.xml");
        assert!(table.contains(r#"ref="F3:I6""#), "{table}");
        assert!(!table.contains("A1:D4"), "{table}");
        let book = read(&bytes);
        assert_eq!(shown(&book, "Notes", "A1"), ["421"], "{to}");
        assert_eq!(formula(sheet(&book, name), "I4"), "G4*H4");
        let counts: Vec<usize> = ["xl/worksheets/sheet1.xml", "xl/worksheets/sheet2.xml"]
            .map(|part| text(&bytes, part).matches("<tablePart ").count())
            .into();
        assert_eq!(counts, if name == "Budget" { [1, 0] } else { [0, 1] });
    }
    let error = refused(&bytes, "Budget!A1:D2", "Budget!J1");
    assert!(error.contains("only a part of table \"Costs\""), "{error}");
    let error = refused(&bytes, "Notes!A1:D9", "Budget!A1");
    assert!(error.contains("in the way"), "{error}");
    // Cells between the header and the end of the table are cells like any other.
    let bytes = moved(&bytes, "Budget!B3", "Budget!B9");
    assert_eq!(formula(sheet(&read(&bytes), "Budget"), "D3"), "B9*C3");
}

#[test]
fn moves_that_would_tear_something_apart_are_refused() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "merge", "range": "Budget!F1:G2"},
            {"op": "set", "range": "Budget!I1:I3", "value": 1}
        ]),
    )
    .bytes;
    let bytes = with_part(&bytes, "xl/worksheets/sheet1.xml", |xml| {
        xml.replace(
            r#"<c r="I1"><v>1</v></c>"#,
            r#"<c r="I1"><f t="array" ref="I1:I3">B2:B4*2</f><v>1</v></c>"#,
        )
    });
    for (from, to, expected) in [
        ("Budget!F1", "Budget!K1", "part of the merged cells F1:G2"),
        ("Budget!A1", "Budget!G2", "part of the merged cells F1:G2"),
        ("Budget!I2", "Budget!K1", "fills I1:I3"),
        ("Budget!A1", "Budget!I3", "fills I1:I3"),
        ("Budget!A1:B2", "Budget!XFD1", "past the edge"),
        ("Budget!A1:B2", "Budget!K1:K9", "does not fit"),
    ] {
        let error = refused(&bytes, from, to);
        assert!(error.contains(expected), "{from} to {to}: {error}");
    }
    let bytes = moved(&bytes, "Budget!F1:I3", "Budget!K5");
    let book = read(&bytes);
    assert_eq!(shown(&book, "Budget", "N5:N7"), ["4", "8", "2"]);
    let xml = text(&bytes, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(r#"ref="N5:N7""#) && xml.contains(r#"ref="K5:L6""#),
        "{xml}"
    );
}

#[test]
fn arrays_that_fill_by_themselves_fill_again_at_the_new_place() {
    let bytes = edit(
        &budget(),
        json!([{"op": "set", "range": "Budget!F1", "value": "=SORT(B2:B4)"}, {"op": "set", "range": "Budget!G1", "value": "=SUM(F1#)"}]),
    )
    .bytes;
    let bytes = moved(&bytes, "Budget!F1", "Notes!B4");
    let book = read(&bytes);
    assert_eq!(shown(&book, "Notes", "B4:B6"), ["1", "2", "4"]);
    assert_eq!(shown(&book, "Budget", "F1:G1"), ["", "7"]);
    assert_eq!(shown(&book, "Budget", "F2:F3"), ["", ""]);
}

#[test]
fn whole_columns_move_with_their_width() {
    let bytes = edit(
        &budget(),
        json!([{"op": "columns", "sheet": "Budget", "columns": "B", "width": 30}]),
    )
    .bytes;
    let bytes = moved(&bytes, "Budget!B:B", "Budget!H:H");
    let book = read(&bytes);
    let own = sheet(&book, "Budget");
    assert_eq!(formula(own, "D2"), "H2*C2");
    assert_eq!(shown(&book, "Budget", "D5"), ["421"]);
    let xml = text(&bytes, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(r#"min="8" max="8""#) || xml.contains(r#"max="8" min="8""#),
        "{xml}"
    );
    assert!(!xml.contains(r#"min="2""#), "{xml}");
}

#[test]
fn filters_and_charts_on_top_follow_a_block() {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "auto_filter", "range": "Budget!A1:D4"},
            {"op": "add_chart", "sheet": "Budget", "type": "pie", "series": [{"values": "D2:D4"}], "at": "B2"}
        ]),
    )
    .bytes;
    let bytes = moved(&bytes, "Budget!A1:D5", "Budget!C11");
    let xml = text(&bytes, "xl/worksheets/sheet1.xml");
    assert!(xml.contains(r#"<autoFilter ref="C11:F14""#), "{xml}");
    let workbook = text(&bytes, "xl/workbook.xml");
    assert!(workbook.contains("Budget!$C$11:$F$14"), "{workbook}");
    let drawing = text(&bytes, "xl/drawings/drawing1.xml");
    assert!(
        drawing.contains("<xdr:col>3</xdr:col>") && drawing.contains("<xdr:row>11</xdr:row>"),
        "{drawing}"
    );
}

#[test]
fn large_blocks_move_quickly() {
    let bytes = edit(
        &budget(),
        json!([{"op": "set", "range": "Budget!F1:J4000", "value": "=B2*2"}]),
    )
    .bytes;
    let start = std::time::Instant::now();
    let bytes = moved(&bytes, "Budget!F1:J4000", "Notes!F1");
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    let book = read(&bytes);
    assert_eq!(formula(sheet(&book, "Notes"), "F1"), "Budget!B2*2");
}

#[test]
fn what_a_move_does_not_touch_stays_as_it_was() {
    let odd = r#"<extLst><ext uri="{odd}" xmlns:o="urn:odd"><o:thing a="1"/></ext></extLst>"#;
    let bytes = with_part(&budget(), "xl/worksheets/sheet1.xml", |xml| {
        xml.replace("</worksheet>", &format!("{odd}</worksheet>"))
    });
    for to in ["Budget!H1", "Notes!H1"] {
        let xml = text(&moved(&bytes, "Budget!A1", to), "xl/worksheets/sheet1.xml");
        assert!(xml.contains(odd), "{xml}");
    }
    let same = moved(&bytes, "Budget!A1:B2", "Budget!A1");
    let part = "xl/worksheets/sheet1.xml";
    assert_eq!(text(&same, part), text(&bytes, part));
}

#[test]
fn small_charts_and_newer_rules_follow_to_another_sheet() {
    let ext = r#"<extLst><ext uri="{78C0D931-6437-407d-A8EE-F0AAD7539E65}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:conditionalFormattings><x14:conditionalFormatting xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:cfRule type="expression" priority="3" id="{00000000-0001-0000-0000-000000000001}"><xm:f>Notes!A1&gt;B2</xm:f></x14:cfRule><xm:sqref>B2:B4</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext><ext uri="{05C60535-1F16-4fd2-B633-F4F36F0B64E0}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:sparklineGroups xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:sparklineGroup type="column"><x14:sparklines><x14:sparkline><xm:f>Budget!B2:C2</xm:f><xm:sqref>F2</xm:sqref></x14:sparkline><x14:sparkline><xm:f>Budget!B3:C3</xm:f><xm:sqref>F3</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup></x14:sparklineGroups></ext></extLst>"#;
    let bytes = with_part(&budget(), "xl/worksheets/sheet1.xml", |xml| {
        xml.replace("</worksheet>", &format!("{ext}</worksheet>"))
    });
    let bytes = moved(&bytes, "Budget!B2:F2", "Notes!B5");
    let own = text(&bytes, "xl/worksheets/sheet1.xml");
    let other = text(&bytes, "xl/worksheets/sheet2.xml");
    assert!(own.contains("<xm:sqref>B3:B4</xm:sqref>"), "{own}");
    assert!(
        own.contains("<xm:sqref>F3</xm:sqref>") && !own.contains("<xm:sqref>F2<"),
        "{own}"
    );
    assert!(other.contains("<xm:sqref>B5</xm:sqref>"), "{other}");
    assert!(other.contains("<xm:sqref>F5</xm:sqref>"), "{other}");
    assert!(other.contains("<xm:f>Notes!B5:C5</xm:f>"), "{other}");
    assert!(other.contains(r#"type="column""#), "{other}");
}

#[test]
fn many_notes_move_to_another_sheet_quickly() {
    const COUNT: usize = 20_000;
    let list = |entry: &dyn Fn(usize) -> String| (0..COUNT).map(entry).collect::<String>();
    let bytes = with_part(&annotated(), "xl/comments1.xml", |_| {
        let authors = list(&|i| format!("<author>Desk {i}</author>"));
        let notes = list(&|i| {
            let row = i + 1;
            format!(
                r#"<comment ref="F{row}" authorId="{i}"><text><t>Note {i}</t></text></comment>"#
            )
        });
        format!(
            r#"<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><authors>{authors}</authors><commentList>{notes}</commentList></comments>"#
        )
    });
    // The last number that a box can have must not stop the count.
    let bytes = with_part(&bytes, "xl/drawings/vmlDrawing1.vml", |xml| {
        let start = xml.find("<v:shape ").unwrap();
        let end = xml.rfind("</v:shape>").unwrap() + "</v:shape>".len();
        let one = &xml[start..end];
        let boxes = list(&|i| {
            one.replace("<x:Row>1<", &format!("<x:Row>{i}<"))
                .replace("<x:Column>0<", "<x:Column>5<")
        });
        let odd = r#"<v:shape id="_x0000_s18446744073709551615"/>"#;
        format!("{}{odd}{boxes}{}", &xml[..start], &xml[end..])
    });
    let start = std::time::Instant::now();
    let bytes = moved(&bytes, "Budget!F1:F20000", "Notes!B1");
    let took = start.elapsed();
    assert!(took.as_secs() < 20, "{took:?}");
    let book = read(&bytes);
    let notes = &sheet(&book, "Notes").comments;
    assert_eq!(notes.len(), COUNT);
    let last = notes.iter().find(|c| c.row == 19_999).unwrap();
    assert_eq!((last.col, last.author.as_str()), (1, "Desk 19999"));
    let boxes = text(&bytes, "xl/drawings/vmlDrawing2.vml");
    assert_eq!(boxes.matches("</x:ClientData>").count(), COUNT);
}

#[test]
fn broken_notes_are_refused_or_leave_a_sound_file() {
    let bytes = annotated();
    let mut seed = 5u64;
    let mut random = |below: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % below
    };
    let mut made = 0;
    for round in 0..300 {
        let part = [
            "xl/comments1.xml",
            "xl/drawings/vmlDrawing1.vml",
            "xl/threadedComments/threadedComment1.xml",
        ][round % 3];
        let broken = with_part(&bytes, part, |xml| {
            let mut xml = xml.into_bytes();
            for _ in 0..=random(2) {
                let at = random(xml.len());
                match random(3) {
                    0 => xml[at] = b' ' + random(90) as u8,
                    1 => drop(xml.drain(at..(at + random(20)).min(xml.len()))),
                    _ => {
                        let piece = xml[at..(at + random(60)).min(xml.len())].to_vec();
                        xml.splice(at..at, piece);
                    }
                }
            }
            String::from_utf8_lossy(&xml).into_owned()
        });
        let op = json!([{"op": "move", "from": "Budget!A2:B2", "to": "Notes!B5"}]);
        if let Ok(new) = try_edit(&broken, op) {
            made += 1;
            Package::open(&new.bytes).unwrap();
            read(&new.bytes);
        }
    }
    assert!(made > 20, "{made}");
}
