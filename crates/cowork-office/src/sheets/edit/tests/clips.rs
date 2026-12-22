//! Copies of charts, pictures, and shapes, within a workbook and from one to another.

use data_encoding::BASE64;

use super::*;
use crate::render::{RasterPage, encode_png};
use crate::sheets::charts::Chart;
use crate::sheets::layout::{Metrics, drawing_rect};

const STYLE: &str = "application/vnd.ms-office.chartstyle+xml";
const SHAPES: &str = r#"<xdr:twoCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>8</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>3</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>12</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:grpSp macro="[0]!Run"><xdr:nvGrpSpPr><xdr:cNvPr id="7" name="Flow"/><xdr:cNvGrpSpPr/></xdr:nvGrpSpPr><xdr:grpSpPr/><xdr:sp macro="" textlink="Budget!$A$1"><xdr:nvSpPr><xdr:cNvPr id="8" name="A"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr/></xdr:sp><xdr:cxnSp macro=""><xdr:nvCxnSpPr><xdr:cNvPr id="9" name="Line"/><xdr:cNvCxnSpPr><a:stCxn id="8" idx="1"/></xdr:cNvCxnSpPr></xdr:nvCxnSpPr><xdr:spPr/></xdr:cxnSp></xdr:grpSp><xdr:clientData/></xdr:twoCellAnchor>"#;

fn sheet_names(book: &Workbook) -> Vec<String> {
    book.sheets.iter().map(|s| s.name.clone()).collect()
}

pub(super) fn picture(red: u8) -> Vec<u8> {
    let page = RasterPage {
        width: 8,
        height: 4,
        rgba: [red, 20, 30, 255].repeat(32),
    };
    encode_png(&page).unwrap()
}

/// A chart with parts of its own, a picture, and a group of shapes.
fn full() -> Vec<u8> {
    let bytes = edit(
        &budget(),
        json!([
            {"op": "add_chart", "sheet": "Budget", "type": "column", "range": "A1:C4", "title": "Costs", "at": "F2"},
            {"op": "add_picture", "sheet": "Budget", "at": "B7", "name": "Logo", "alt_text": "The \"logo\"", "data": BASE64.encode(&picture(200))}
        ]),
    )
    .bytes;
    let mut package = Package::open(&bytes).unwrap();
    let chart = "xl/charts/chart1.xml";
    package
        .add_part(
            "xl/charts/style1.xml",
            STYLE,
            "<cs:chartStyle xmlns:cs=\"s\"/>",
        )
        .unwrap();
    package
        .add_relationship(
            chart,
            "http://schemas.microsoft.com/office/2011/relationships/chartStyle",
            "xl/charts/style1.xml",
        )
        .unwrap();
    let drawing = "xl/drawings/drawing1.xml";
    let xml = package.text(drawing).unwrap().unwrap();
    let end = xml.rfind("</").unwrap();
    package.set(drawing, format!("{}{SHAPES}{}", &xml[..end], &xml[end..]));
    let bytes = package.save().unwrap();
    check_package(&bytes);
    bytes
}

fn names(book: &Workbook, sheet: usize) -> Vec<&str> {
    let drawings = book.sheets[sheet].drawings.iter();
    drawings.map(|d| d.name.as_str()).collect()
}

fn chart_of(book: &Workbook, sheet: usize, name: &str) -> Chart {
    let drawing = book.sheets[sheet].drawings.iter().find(|d| d.name == name);
    match &drawing.unwrap().kind {
        DrawingKind::Chart(chart) => (**chart).clone(),
        other => panic!("{other:?}"),
    }
}

fn clip(bytes: &[u8], name: &str) -> DrawingClip {
    let which = Which {
        sheet: 0,
        name,
        nth: None,
    };
    DrawingClip::read(bytes, &read(bytes), &which).unwrap()
}

fn paste(bytes: &[u8], at: &str, clip: &DrawingClip) -> Edited {
    let clip = serde_json::to_value(clip).unwrap();
    let new = edit(
        bytes,
        json!([{"op": "paste_drawing", "at": at, "clip": clip}]),
    );
    check_package(&new.bytes);
    new
}

#[test]
fn a_copied_chart_is_a_chart_of_its_own() {
    let bytes = full();
    let new = edit(
        &bytes,
        json!([
            {"op": "copy_drawing", "sheet": "Budget", "name": "Chart 1"},
            {"op": "copy_drawing", "sheet": "Budget", "name": "Chart 1", "to": "Notes!C3"},
            {"op": "change_chart", "sheet": "Budget", "name": "Chart 2", "title": "Other"}
        ]),
    );
    check_package(&new.bytes);
    let book = read(&new.bytes);
    assert_eq!(names(&book, 0), ["Chart 1", "Logo", "Flow", "Chart 2"]);
    assert_eq!(names(&book, 1), ["Chart 1"]);
    let (first, second) = (chart_of(&book, 0, "Chart 1"), chart_of(&book, 0, "Chart 2"));
    assert_eq!(
        (first.title.as_str(), second.title.as_str()),
        ("Costs", "Other")
    );
    assert_eq!(first.plots, second.plots);
    // The one on another sheet still shows the cells of the first.
    let third = chart_of(&book, 1, "Chart 1");
    assert_eq!(
        third.plots[0].series[0].values_ref.as_deref(),
        Some("Budget!$B$2:$B$4")
    );
    let place = &book.sheets[1].drawings[0].anchor.from;
    assert_eq!((place.row, place.col), (2, 2));
    // Each has the parts that only it uses.
    let parts = Package::open(&new.bytes).unwrap().part_names();
    let styles = parts.iter().filter(|p| p.contains("charts/style"));
    assert_eq!(styles.count(), 3);
    assert!(text(&new.bytes, "[Content_Types].xml").contains("/xl/charts/style2.xml"));
    let new = edit(
        &new.bytes,
        json!([{"op": "delete_drawing", "sheet": "Budget", "name": "Chart 1"}]),
    );
    check_package(&new.bytes);
    assert_eq!(chart_of(&read(&new.bytes), 0, "Chart 2").title, "Other");
}

#[test]
fn copies_of_a_picture_share_its_file() {
    let bytes = full();
    let count = |bytes: &[u8]| {
        let names = Package::open(bytes).unwrap().part_names();
        names.iter().filter(|n| n.starts_with("xl/media/")).count()
    };
    let new = edit(
        &bytes,
        json!([
            {"op": "copy_drawing", "sheet": "Budget", "name": "Logo", "to": "Notes!B2", "dx": 3},
            {"op": "add_picture", "sheet": "Notes", "at": "D4", "width": 40, "data": BASE64.encode(&picture(200))},
            {"op": "add_picture", "sheet": "Notes", "at": "D9", "data": BASE64.encode(&picture(10))}
        ]),
    )
    .bytes;
    check_package(&new);
    let book = read(&new);
    assert_eq!((count(&bytes), count(&new)), (1, 2));
    assert_eq!(names(&book, 1), ["Logo", "Picture 1", "Picture 2"]);
    let sizes: Vec<_> = book.sheets[1]
        .drawings
        .iter()
        .map(|d| d.anchor.size.unwrap())
        .collect();
    assert_eq!(sizes, [(6.0, 3.0), (40.0, 20.0), (6.0, 3.0)]);
    assert_eq!(book.sheets[1].drawings[0].anchor.from.dx, 3.0);
    assert!(text(&new, "xl/drawings/drawing2.xml").contains("descr=\"The &quot;logo&quot;\""));
    let new = edit(
        &new,
        json!([{"op": "delete_drawing", "sheet": "Budget", "name": "Logo"}]),
    )
    .bytes;
    check_package(&new);
    assert_eq!(count(&new), 2);
    // Pasted in the same workbook, it is found there again.
    assert_eq!(
        count(&paste(&new, "Budget!A9", &clip(&bytes, "Logo")).bytes),
        2
    );

    for (data, expected) in [
        ("?", "base64"),
        ("R0lG", "cannot be used"),
        ("", "cannot be used"),
    ] {
        let op = json!([{"op": "add_picture", "at": "Notes!A1", "data": data}]);
        let error = try_edit(&bytes, op).err().unwrap();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn shapes_in_a_group_stay_connected() {
    let bytes = full();
    let new = edit(
        &bytes,
        json!([{"op": "copy_drawing", "sheet": "Budget", "name": "Flow"}]),
    )
    .bytes;
    check_package(&new);
    let doc = Document::parse(&text(&new, "xl/drawings/drawing1.xml")).unwrap();
    let mut ids = Vec::new();
    doc.root.walk(&mut |e| {
        if e.local() == "cNvPr" {
            ids.extend(e.index("id"));
        }
    });
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 8);
    let copy = doc.root.elements().last().unwrap();
    let shape = copy.path(&["grpSp", "sp", "nvSpPr", "cNvPr"]).unwrap();
    let line = copy
        .path(&["grpSp", "cxnSp", "nvCxnSpPr", "cNvCxnSpPr", "stCxn"])
        .unwrap();
    assert_eq!(shape.attr("id"), line.attr("id"));
    assert_eq!(
        copy.path(&["grpSp"]).unwrap().attr("macro").as_deref(),
        Some("[0]!Run")
    );
    let book = read(&new);
    let rects: Vec<_> = book.sheets[0]
        .drawings
        .iter()
        .filter(|d| d.name.starts_with("Flow"))
        .collect();
    let metrics = Metrics::new(&book, &book.sheets[0]);
    let [(x, y, w, h), (x2, y2, w2, h2)] = [0, 1].map(|i| drawing_rect(&metrics, &rects[i].anchor));
    for (a, b) in [(x + 12.0, x2), (y + 12.0, y2), (w, w2), (h, h2)] {
        assert!((a - b).abs() < 0.01, "{a} {b}");
    }
}

#[test]
fn a_chart_from_another_workbook_keeps_its_values_and_leads_back() {
    let source = with_part(&full(), "xl/charts/chart1.xml", |xml| {
        let title = r#"<c:tx><c:strRef><c:f>[3]Old!$A$1</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>From a cell</c:v></c:pt></c:strCache></c:strRef></c:tx>"#;
        let start = xml.find("<c:tx>").unwrap();
        let end = xml.find("</c:tx>").unwrap() + "</c:tx>".len();
        format!("{}{title}{}", &xml[..start], &xml[end..])
            .replace("<c:chart>", "<c:pivotSource><c:name>[a.xlsx]S!P</c:name><c:fmtId val=\"0\"/></c:pivotSource><c:chart>")
            .replacen("Budget!$C$2:$C$4", "Budget!$C$2:$C$4*2", 1)
    });
    let source = edit(
        &source,
        json!([{"op": "rename_sheet", "sheet": "Budget", "name": "My budget"}]),
    )
    .bytes;
    let book = read(&source);
    let taken = clip(&source, "Chart 1")
        .from_file("file:///Users/Shared/My%20costs.xlsx", sheet_names(&book));
    assert!(taken.has_formulas());
    let target = edit(
        &new_book(&["Report"]),
        json!([{"op": "set", "range": "A1", "value": 1}]),
    )
    .bytes;
    let new = paste(&target, "Report!B3", &taken);
    assert!(
        new.report.steps[0].contains("My costs.xlsx"),
        "{:?}",
        new.report.steps
    );
    let chart = chart_of(&read(&new.bytes), 0, "Chart 1");
    assert_eq!(chart.title, "From a cell");
    let series = &chart.plots[0].series;
    assert_eq!(
        series[0].values_ref.as_deref(),
        Some("'[1]My budget'!$B$2:$B$4")
    );
    assert_eq!(series[0].categories, ["Desk", "Chair", "Lamp"]);
    assert_eq!(series[0].values, [Some(2.0), Some(4.0), Some(1.0)]);
    // What is no plain range keeps its values and loses the formula.
    assert_eq!(series[1].values_ref, None);
    assert_eq!(series[1].values, [Some(100.5), Some(50.0), Some(20.0)]);
    let xml = text(&new.bytes, "xl/charts/chart1.xml");
    assert!(!xml.contains("pivotSource"), "{xml}");
    let link = text(&new.bytes, "xl/externalLinks/externalLink1.xml");
    assert!(
        link.contains(r#"<sheetName val="My budget"/><sheetName val="Notes"/>"#),
        "{link}"
    );
    assert!(text(&new.bytes, "xl/workbook.xml").contains("<externalReference "));

    // The second one uses the same link, and changes elsewhere leave the values alone.
    let shapes =
        clip(&source, "Flow").from_file("file:///Users/Shared/My%20costs.xlsx", sheet_names(&book));
    let again = paste(
        &paste(&new.bytes, "Report!B30", &taken).bytes,
        "Report!H3",
        &shapes,
    );
    assert_eq!(again.report.steps[0], "Added \"Flow\" at Report!H3.");
    assert!(!text(&again.bytes, "xl/drawings/drawing1.xml").contains("[0]!Run"));
    let book = read(&again.bytes);
    assert_eq!(names(&book, 0), ["Chart 1", "Chart 2", "Flow"]);
    assert_eq!(chart_of(&book, 0, "Chart 2").plots, chart.plots);
    let later = edit(
        &again.bytes,
        json!([{"op": "rename_sheet", "sheet": "Report", "name": "My budget"}, {"op": "set", "range": "B2", "value": 99}, {"op": "insert_rows", "at": 1}]),
    );
    assert_eq!(
        chart_of(&read(&later.bytes), 0, "Chart 1").plots,
        chart.plots
    );
}

#[test]
fn a_cut_chart_comes_back_as_it_was() {
    let bytes = full();
    let taken = clip(&bytes, "Chart 1");
    let without = edit(
        &bytes,
        json!([{"op": "delete_drawing", "sheet": "Budget", "name": "Chart 1"}]),
    );
    let new = paste(&without.bytes, "Notes!A1", &taken);
    assert_eq!(
        chart_of(&read(&new.bytes), 1, "Chart 1"),
        Chart {
            part: "xl/charts/chart1.xml".into(),
            ..chart_of(&read(&bytes), 0, "Chart 1")
        }
    );
    assert!(text(&new.bytes, "xl/charts/style1.xml").contains("chartStyle"));
}

#[test]
fn objects_that_need_more_than_their_entry_are_refused() {
    let bytes = with_part(&full(), "xl/drawings/drawing1.xml", |xml| {
        xml.replace(
            "<xdr:grpSpPr/>",
            "<xdr:grpSpPr><x:compatExt spid=\"1\"/></xdr:grpSpPr>",
        )
    });
    let error = try_edit(
        &bytes,
        json!([{"op": "copy_drawing", "sheet": "Budget", "name": "Flow"}]),
    );
    assert!(error.err().unwrap().contains("Form controls"));
    let error = try_edit(
        &bytes,
        json!([{"op": "copy_drawing", "sheet": "Budget", "name": "Chart 1", "from_file": "b.xlsx"}]),
    );
    assert!(error.err().unwrap().contains("Another workbook"));
}

#[test]
fn broken_clips_are_refused_or_leave_a_sound_file() {
    let bytes = full();
    let target = new_book(&["S"]);
    let whole = serde_json::to_string(
        &clip(&bytes, "Chart 1").from_file("b.xlsx", sheet_names(&read(&bytes))),
    )
    .unwrap();
    for (from, to) in [
        ("xl/charts/style1.xml", "xl/worksheets/sheet1.xml"),
        ("xl/charts/style1.xml", "xl/charts/../../evil.xml"),
        ("{\"part\":1}", "{\"part\":99}"),
        ("{\"part\":1}", "{\"same\":\"xl/workbook.xml\"}"),
        ("Anchor", "Thing"),
        ("\"width\":480.0", "\"width\":-1"),
    ] {
        assert!(whole.contains(from), "{from}");
        let clip: Json = serde_json::from_str(&whole.replace(from, to)).unwrap();
        let op = json!([{"op": "paste_drawing", "at": "A1", "clip": clip}]);
        assert!(try_edit(&target, op).is_err(), "{from}");
    }
    let mut seed = 11u64;
    let mut random = |below: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % below
    };
    let mut made = 0;
    for _ in 0..600 {
        let mut broken = whole.clone().into_bytes();
        for _ in 0..=random(3) {
            let at = random(broken.len());
            match random(3) {
                0 => broken[at] = b' ' + random(90) as u8,
                1 => drop(broken.drain(at..(at + random(30)).min(broken.len()))),
                _ => {
                    let piece = broken[at..(at + random(60)).min(broken.len())].to_vec();
                    broken.splice(at..at, piece);
                }
            }
        }
        let Ok(clip) = serde_json::from_slice::<Json>(&broken) else {
            continue;
        };
        if let Ok(new) = try_edit(
            &target,
            json!([{"op": "paste_drawing", "at": "A1", "clip": clip}]),
        ) {
            made += 1;
            check_package(&new.bytes);
            read(&new.bytes);
        }
    }
    assert!(made > 20, "{made}");
}
