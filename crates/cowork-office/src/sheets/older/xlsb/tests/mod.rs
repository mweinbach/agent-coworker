mod build;

use self::build::*;
use crate::sheets::model::{Value, Workbook};
use crate::sheets::older::Converted;
use crate::sheets::older::tests::{Data, count, data, find, noise, part_of, project, run_and_save};
use crate::sheets::package::Package;

const DRAWING: &str = r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><xdr:twoCellAnchor><xdr:from><xdr:col>4</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>1</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>9</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>14</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="2" name="Chart 1"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r:id="rId1"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:twoCellAnchor><xdr:oneCellAnchor><xdr:from/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/drawing/2010/slicer"/></a:graphic></xdr:oneCellAnchor></xdr:wsDr>"#;
const CHART: &str = r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><c:pivotSource><c:name>P</c:name><c:fmtId val="0"/></c:pivotSource><c:chart><c:pivotFmts><c:pivotFmt><c:idx val="0"/></c:pivotFmt></c:pivotFmts><c:autoTitleDeleted val="1"/><c:plotArea><c:layout/><c:barChart><c:barDir val="col"/><c:grouping val="clustered"/><c:ser><c:idx val="0"/><c:order val="0"/><c:cat><c:strRef><c:f>Data!$A$2:$A$4</c:f></c:strRef></c:cat><c:val><c:numRef><c:f>Data!$B$2:$B$4</c:f></c:numRef></c:val></c:ser><c:axId val="1"/><c:axId val="2"/></c:barChart><c:catAx><c:axId val="1"/><c:crossAx val="2"/></c:catAx><c:valAx><c:axId val="2"/><c:crossAx val="1"/></c:valAx></c:plotArea></c:chart></c:chartSpace>"#;

fn convert(bytes: &[u8]) -> Result<Converted, String> {
    super::convert(bytes, true)
}

fn read(bytes: &[u8]) -> Workbook {
    crate::sheets::read(bytes, "a.xlsb").unwrap()
}

fn workbook_part() -> Vec<u8> {
    let entry = |state: u32, id: u32, link: &str, name: &str| {
        data().u32(&[state, id]).text(link).text(name).record(156)
    };
    // The first row of the first sheet, for its titles, and a number as a name of the other sheet.
    let titles = data()
        .u8(&[0x3B])
        .u16(&[0])
        .u32(&[0, 0])
        .u16(&[0, 0x3FFF])
        .0;
    [
        data().record(131),
        data()
            .u32(&[0x20, 153_222])
            .text("ThisWorkbook")
            .record(153),
        data()
            .u32(&[0, 0, 20_000, 9_000, 600, 0, 0])
            .u8(&[0x78])
            .record(158),
        data().record(143),
        entry(0, 1, "rId1", "Data"),
        entry(1, 2, "rId2", "Other one"),
        data().record(144),
        data().record(353),
        data().record(357),
        data().text("rId9").record(355),
        data().u32(&[3, 0, 0, 0, 0, 1, 1, 1, 0, 0]).record(362),
        data().record(354),
        data()
            .u32(&[0x20])
            .u8(&[0])
            .u32(&[0])
            .text("Print_Titles")
            .formula(&titles, &[])
            .u32(&[NONE])
            .record(39),
        data()
            .u32(&[0])
            .u8(&[0])
            .u32(&[NONE])
            .text("Rate")
            .formula(&[0x1E, 7, 0], &[])
            .text("How much")
            .record(39),
        data()
            .u32(&[191_029, 0, 50])
            .f64(&[0.01])
            .u32(&[1])
            .u16(&[0x2E])
            .record(157),
        data().record(132),
    ]
    .concat()
}

fn strings() -> Vec<u8> {
    let plain = |text: &str| data().u8(&[0]).text(text).record(19);
    [
        data().u32(&[5, 5]).record(159),
        plain("City"),
        plain("Weight"),
        plain("Bern"),
        data()
            .u8(&[1])
            .text("Oslo now")
            .u32(&[2])
            .u16(&[0, 0, 5, 1])
            .record(19),
        plain("Rome"),
        data().record(160),
    ]
    .concat()
}

fn cells() -> Vec<u8> {
    let shared = |col: u32, look: u32, index: u32| cell(col, look).u32(&[index]).record(7);
    let times_two = [place(1, 1), vec![0x1E, 2, 0, 0x05]].concat();
    // One column to the left of the cell, times three.
    let left = data()
        .u8(&[0x4C])
        .u32(&[0])
        .u16(&[0xFFFF])
        .u8(&[0x1E, 3, 0, 0x05])
        .0;
    let start = |row: u32| data().u8(&[0x01]).u32(&[row]).0;
    let own = |col: u32| col.to_le_bytes();
    // SUM of a range in the array way, a cell of another sheet, and one in another workbook.
    let total = data()
        .u8(&[0x45])
        .u32(&[1, 3])
        .u16(&[0xC001, 0xC001])
        .u8(&[0x42, 1, 4, 0])
        .0;
    let elsewhere = |sheet: u16| data().u8(&[0x5A]).u16(&[sheet]).u32(&[0]).u16(&[0xC000]).0;
    [
        data().record(145),
        row(0, 480, 0x20),
        shared(0, 1, 0),
        shared(1, 1, 1),
        row(1, 300, 0),
        shared(0, 0, 2),
        cell(1, 2).u32(&[12 << 2 | 2]).record(2),
        sum(2, 24.0, &times_two, &[]),
        sum(3, 72.0, &start(1), &own(3)),
        data().area([1, 3, 3, 3]).formula(&left, &[]).record(427),
        row(2, 300, 0),
        shared(0, 0, 3),
        cell(1, 2).f64(&[31.5]).record(5),
        sum(2, 63.0, &[0xFF], &[]),
        sum(3, 189.0, &start(1), &own(3)),
        // A hidden row on the first level.
        row(3, 300, 0x11),
        shared(0, 0, 4),
        cell(1, 2).f64(&[24.0]).record(5),
        sum(3, 0.0, &start(1), &own(3)),
        row(4, 300, 0),
        cell(0, 0).u8(&[1]).record(4),
        cell(1, 0).u8(&[0x07]).record(3),
        cell(2, 0).text(" own ").record(6),
        sum(3, 67.5, &start(4), &own(3)),
        data()
            .area([4, 3, 5, 3])
            .u8(&[0])
            .formula(&total, &[])
            .record(426),
        row(5, 300, 0),
        cell(1, 1).record(1),
        sum(2, 5.0, &elsewhere(1), &[]),
        sum(3, 67.5, &start(4), &own(3)),
        sum(4, 9.0, &elsewhere(2), &[]),
        data().record(146),
    ]
    .concat()
}

fn rules() -> Vec<u8> {
    let rule = |kind: u32, template: u32, change: u32, priority: u32, more: [u32; 3]| {
        data()
            .u32(&[kind, template, change, priority, more[0], 0, 0])
            .u16(&[0])
            .u32(&[more[1], more[2], 0])
    };
    let mark = |kind: u32, number: f64| data().u32(&[kind]).f64(&[number]).u32(&[1, 1, 0]);
    let id = [7u8; 16];
    let newer = |areas: &[[u32; 4]], formulas: &[&[u8]]| {
        let flags = u32::from(!areas.is_empty()) * 2 + u32::from(!formulas.is_empty()) * 4;
        let mut own = data().u32(&[flags]);
        if !areas.is_empty() {
            own = own.u32(&[1, 0]).areas(areas);
        }
        if !formulas.is_empty() {
            own = own.u32(&[formulas.len() as u32]);
            for formula in formulas {
                own = own.u32(&[0, formula.len() as u32, 0]).u8(formula);
            }
        }
        own
    };
    let numbers = [1, 1, 3, 1];
    let above = rule(1, 0, 0, 1, [5, 3, 0])
        .u32(&[NONE])
        .formula(&[0x1E, 20, 0], &[]);
    let bars = rule(4, 3, NONE, 2, [0; 3]).u32(&[NONE]);
    let newer_rule = |kind: u32, priority: u32, own: Data| {
        own.u32(&[kind, 0, 0, priority, 5, 0, 0])
            .u16(&[0])
            .u32(&[3, 0, 0, 0])
            .u8(&id)
            .u32(&[1, NONE])
    };
    let check = data()
        .u32(&[0x000C_0103])
        .areas(&[[1, 0, 3, 0]])
        .text("Wrong")
        .text("Choose a city.")
        .u32(&[NONE, NONE])
        .formula(&[0x17, 3, 0, b'A', 0, b',', 0, b'B', 0], &[])
        .formula(&[], &[]);
    [
        data().u32(&[2, 0]).areas(&[numbers]).record(461),
        above.record(463),
        data().record(464),
        bars.record(463),
        data().u8(&[10, 90, 1]).record(467),
        mark(2, 0.0).record(471),
        mark(3, 0.0).record(471),
        data().u8(&color(2, 0, [99, 142, 198])).record(564),
        data().record(468),
        data().u32(&[0]).u8(&id).record(1146),
        data().record(464),
        data().record(462),
        data().u32(&[0, 0, 0, 0, 1]).record(573),
        check.record(64),
        data().record(574),
        // The same bars as newer versions show them, and a rule that only they have.
        newer(&[numbers], &[]).u32(&[2, 0]).record(1046),
        newer_rule(4, NONE, newer(&[], &[])).record(1048),
        data()
            .u32(&[0])
            .u8(&[0, 100, 1, 1, 0, 0x05, 0])
            .record(1051),
        newer(&[], &[])
            .u32(&[8])
            .f64(&[0.0])
            .u32(&[1, 1, 0])
            .record(1050),
        newer(&[], &[])
            .u32(&[9])
            .f64(&[0.0])
            .u32(&[1, 1, 0])
            .record(1050),
        data().u32(&[0]).u8(&color(2, 0, [1, 2, 3])).record(1055),
        data().u32(&[0]).u8(&color(2, 0, [255, 0, 0])).record(1055),
        data().u32(&[0]).u8(&color(2, 0, [0, 0, 0])).record(1055),
        data().record(1049),
        newer_rule(1, 3, newer(&[], &[&elsewhere_first()])).record(1048),
        data().record(1049),
        data().record(1047),
    ]
    .concat()
}

/// The first cell of the other sheet.
fn elsewhere_first() -> Vec<u8> {
    data().u8(&[0x3A]).u16(&[1]).u32(&[0]).u16(&[0]).0
}

fn sheet_part() -> Vec<u8> {
    let selection = data().u32(&[2, 2, 1, 0]).areas(&[[2, 1, 2, 1]]);
    let sparkline = data()
        .u32(&[6, 1, 0, 1])
        .area([1, 9, 1, 9])
        .u32(&[1, 0, 15, 0])
        .u8(&[0x3B])
        .u16(&[0])
        .u32(&[1, 1])
        .u16(&[0xC001, 0xC003]);
    let mut charts = data().u32(&[0]).u16(&[0x1812]);
    for _ in 0..8 {
        charts = charts.u8(&color(2, 0, [55, 96, 146]));
    }
    let filter = [
        data().area([0, 0, 3, 1]).record(161),
        data().u32(&[1]).u16(&[0]).record(163),
        data().u32(&[1]).record(172),
        data().u8(&[4, 4]).f64(&[10.0]).record(174),
        data().record(173),
        data().record(164),
        data().record(162),
    ]
    .concat();
    let allowed = [1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1];
    [
        data().record(129),
        data()
            .u8(&[0xC1, 0x04, 0x02])
            .u8(&color(2, 0, [0, 128, 0]))
            .u32(&[NONE, NONE])
            .text("Sheet1")
            .record(147),
        data().area([0, 0, 5, 4]).record(148),
        data().record(133),
        data()
            .u16(&[0x07DC])
            .u32(&[0, 0, 0])
            .u8(&[64, 0, 0, 0])
            .u16(&[120, 0, 0, 0])
            .u32(&[0])
            .record(137),
        data().f64(&[0.0, 1.0]).u32(&[1, 0, 2]).u8(&[1]).record(151),
        selection.record(152),
        data().record(138),
        data().record(134),
        data()
            .u32(&[NONE])
            .u16(&[8, 300, 0])
            .u8(&[1, 0])
            .record(485),
        data().record(390),
        data().u32(&[0, 1, 5_120, 0]).u16(&[0x0002]).record(60),
        data().u32(&[6, 6, 2_560, 0]).u16(&[0x1103]).record(60),
        data().record(391),
        cells(),
        data().u16(&[0]).u32(&allowed).record(535),
        data()
            .u16(&[0])
            .areas(&[[1, 0, 3, 0]])
            .text("Cities")
            .u32(&[0])
            .record(536),
        filter,
        data().area([7, 0, 7, 2]).record(176),
        rules(),
        data()
            .area([1, 0, 1, 0])
            .text("rId3")
            .text("")
            .text("See more")
            .text("")
            .record(494),
        data()
            .area([2, 0, 2, 0])
            .u32(&[NONE])
            .text("Data!B2")
            .text("")
            .text("")
            .record(494),
        data().u16(&[0x09]).record(477),
        data().f64(&[0.5, 0.5, 1.0, 1.0, 0.3, 0.3]).record(476),
        // Two pages wide, across the paper.
        data()
            .u32(&[9, 80, 600, 600, 1, 1, 2, 0])
            .u16(&[0x02])
            .u32(&[NONE])
            .record(478),
        data()
            .u16(&[0x0C])
            .text("&CWeights")
            .text("&P")
            .u32(&[NONE; 4])
            .record(479),
        data().u32(&[1, 1]).record(392),
        data().u32(&[3, 0, 16_383, 1, 0]).record(396),
        data().record(393),
        data().u32(&[4]).areas(&[[1, 0, 3, 0]]).record(649),
        data().text("rId4").record(550),
        data().u32(&[1]).record(660),
        data().text("rId5").record(661),
        data().record(662),
        data().u32(&[1]).record(1059),
        charts.f64(&[0.0, 0.0, 0.75]).u32(&[1]).record(1041),
        sparkline.record(1043),
        data().record(1042),
        data().record(130),
    ]
    .concat()
}

fn table_part() -> Vec<u8> {
    let column = |id: u32, name: &str, total: u32| {
        data()
            .u32(&[id, total, NONE, NONE, NONE, 0])
            .text(name)
            .text(name)
            .u32(&[NONE; 4])
            .record(347)
    };
    [
        data()
            .area([10, 0, 12, 1])
            .u32(&[0, 1, 1, 0, 0])
            .u32(&[NONE; 6])
            .u32(&[0])
            .text("Sales")
            .text("Sales")
            .u32(&[NONE; 4])
            .record(343),
        data().area([10, 0, 12, 1]).record(161),
        data().record(162),
        data().u32(&[2]).record(345),
        column(1, "Name", 0),
        data().record(348),
        column(2, "Amount", 0),
        data().record(348),
        data().record(346),
        data().u16(&[0x04]).text("TableStyleMedium2").record(513),
        data().record(344),
    ]
    .concat()
}

fn notes_part() -> Vec<u8> {
    [
        data().text("Ann").record(632),
        data().u32(&[0]).area([1, 1, 1, 1]).u8(&[0; 16]).record(635),
        data()
            .u8(&[1])
            .text("Ann:\nLook")
            .u32(&[1])
            .u16(&[0, 1])
            .record(637),
    ]
    .concat()
}

fn outside_part() -> Vec<u8> {
    [
        data().u16(&[0]).text("rId1").u32(&[NONE]).record(360),
        data().u32(&[1]).text("Prices").record(359),
        data().text("Tax").record(577),
        data().u32(&[9]).u8(&[0x3A]).u16(&[0, 0, 4, 1]).record(585),
        data().u16(&[0]).u32(&[0]).record(586),
        data().record(587),
        data().u32(&[0]).u8(&[0]).record(363),
        data().u32(&[0]).record(366),
        data().u32(&[0]).f64(&[9.0]).record(368),
        data().record(364),
    ]
    .concat()
}

fn whole_workbook(with_macros: bool) -> Vec<u8> {
    const BINARY: &str = "application/vnd.ms-excel";
    let other = [
        data().area([0, 0, 0, 0]).record(148),
        data().record(145),
        row(0, 300, 0),
        cell(0, 0).f64(&[5.0]).record(5),
        data().record(146),
    ]
    .concat();
    let macros = if with_macros {
        vec![("rId8", "vbaProject", "xl/vbaProject.bin")]
    } else {
        Vec::new()
    };
    let mut parts = vec![
        part(
            "xl/workbook.bin",
            &format!("{BINARY}.sheet.binary.macroEnabled.main"),
            workbook_part(),
        )
        .with_links(&[
            ("rId1", "worksheet", "xl/worksheets/sheet1.bin"),
            ("rId2", "worksheet", "xl/worksheets/sheet2.bin"),
            ("rId3", "styles", "xl/styles.bin"),
            ("rId4", "sharedStrings", "xl/sharedStrings.bin"),
            ("rId5", "connections", "xl/connections.bin"),
            ("rId9", "externalLink", "xl/externalLinks/externalLink1.bin"),
        ])
        .with_links(&macros),
        part("xl/styles.bin", &format!("{BINARY}.styles"), styles()),
        part(
            "xl/sharedStrings.bin",
            &format!("{BINARY}.sharedStrings"),
            strings(),
        ),
        part(
            "xl/worksheets/sheet1.bin",
            &format!("{BINARY}.worksheet"),
            sheet_part(),
        )
        .with_links(&[
            ("rId1", "comments", "xl/comments1.bin"),
            ("rId2", "pivotTable", "xl/pivotTables/pivotTable1.bin"),
            ("rId3", "hyperlink", "https://example.com/more"),
            ("rId4", "drawing", "xl/drawings/drawing1.xml"),
            ("rId5", "table", "xl/tables/table1.bin"),
        ]),
        part(
            "xl/worksheets/sheet2.bin",
            &format!("{BINARY}.worksheet"),
            other,
        ),
        part(
            "xl/comments1.bin",
            &format!("{BINARY}.comments"),
            notes_part(),
        ),
        part(
            "xl/tables/table1.bin",
            &format!("{BINARY}.table"),
            table_part(),
        ),
        part(
            "xl/drawings/drawing1.xml",
            "application/vnd.openxmlformats-officedocument.drawing+xml",
            DRAWING.into(),
        )
        .with_links(&[("rId1", "chart", "xl/charts/chart1.xml")]),
        part(
            "xl/charts/chart1.xml",
            "application/vnd.openxmlformats-officedocument.drawingml.chart+xml",
            CHART.into(),
        ),
        part(
            "xl/externalLinks/externalLink1.bin",
            &format!("{BINARY}.externalLink"),
            outside_part(),
        )
        .with_links(&[(
            "rId1",
            "externalLinkPath",
            "https://example.com/prices.xlsx",
        )]),
    ];
    if with_macros {
        parts.push(part(
            "xl/vbaProject.bin",
            "application/vnd.ms-office.vbaProject",
            b"macros".to_vec(),
        ));
    }
    file(&parts)
}

#[test]
fn values_formulas_and_formats_are_read() {
    let book = read(&whole_workbook(false));
    let sheet = &book.sheets[0];
    let value = |row, col| sheet.cell(row, col).unwrap().value.clone();
    assert_eq!(value(1, 1), Value::Number(12.0));
    assert_eq!(value(2, 0), Value::text("Oslo now"));
    assert_eq!(value(4, 0), Value::Bool(true));
    assert_eq!(value(4, 2), Value::text(" own "));
    let formula = |row, col| {
        let cell = sheet.cell(row, col).unwrap();
        cell.formula.as_deref()
    };
    assert_eq!(formula(1, 2), Some("B2*2"));
    assert_eq!(formula(1, 3), Some("C2*3"));
    assert_eq!(formula(2, 3), Some("C3*3"));
    assert_eq!(formula(4, 3), Some("SUM(B2:B4)"));
    assert_eq!(formula(5, 2), Some("'Other one'!A1"));
    assert_eq!(formula(5, 4), Some("[1]Prices!A1"));
    // A formula that cannot be read leaves its value.
    assert_eq!((formula(2, 2), value(2, 2)), (None, Value::Number(63.0)));
}

fn sheet_of(file: &[u8]) -> crate::sheets::xml::Element {
    part_of(file, "xl/worksheets/sheet1.xml")
}

#[test]
fn looks_and_settings_come_along() {
    let new = convert(&whole_workbook(false)).unwrap();
    let styles = part_of(&new.bytes, "xl/styles.xml");
    let format = find(&styles, "cellXfs").elements().nth(1).unwrap().clone();
    let look = |list: &str, attr: &str| {
        let list = find(&styles, list);
        list.elements()
            .nth(format.index(attr).unwrap())
            .unwrap()
            .clone()
    };
    assert_eq!(
        find(&look("fonts", "fontId"), "name")
            .attr("val")
            .as_deref(),
        Some("Cambria")
    );
    assert_eq!(
        find(&look("fills", "fillId"), "fgColor")
            .attr("rgb")
            .as_deref(),
        Some("FFFFFF00")
    );
    assert_eq!(count(&look("borders", "borderId"), "color"), 4);
    assert_eq!(
        find(&format, "alignment").attr("wrapText").as_deref(),
        Some("1")
    );

    let sheet = sheet_of(&new.bytes);
    let check = |name: &str, attr: &str, expected: &str| {
        let value = find(&sheet, name).attr(attr);
        assert_eq!(value.as_deref(), Some(expected), "{name} {attr}");
    };
    check("tabColor", "rgb", "FF008000");
    check("sheetView", "zoomScale", "120");
    check("pane", "topLeftCell", "A2");
    check("col", "width", "20");
    check("selection", "activeCell", "B3");
    check("mergeCell", "ref", "A8:C8");
    check("sheetProtection", "formatCells", "0");
    check("protectedRange", "name", "Cities");
    check("customFilter", "operator", "greaterThan");
    check("dataValidation", "sqref", "A2:A4");
    check("hyperlink", "tooltip", "See more");
    check("pageSetup", "orientation", "landscape");
    check("pageSetup", "scale", "80");
    check("brk", "id", "3");
    check("ignoredError", "numberStoredAsText", "1");
    let hidden = find(&sheet, "sheetData").elements().nth(3).unwrap().clone();
    assert_eq!(hidden.attr("hidden").as_deref(), Some("1"));
    assert_eq!(hidden.attr("outlineLevel").as_deref(), Some("1"));

    let book = part_of(&new.bytes, "xl/workbook.xml");
    let names: Vec<String> = find(&book, "definedNames")
        .elements()
        .map(|e| e.text())
        .collect();
    assert_eq!(names, ["Data!$1:$1", "7"]);
    assert_eq!(
        find(&book, "calcPr").attr("calcMode").as_deref(),
        Some("manual")
    );
    let states: Vec<_> = find(&book, "sheets")
        .elements()
        .map(|s| s.attr("state"))
        .collect();
    assert_eq!(states, [None, Some("hidden".into())]);
}

#[test]
fn rules_and_small_charts_keep_their_newer_parts() {
    let sheet = sheet_of(&convert(&whole_workbook(false)).unwrap().bytes);
    let mut rules = Vec::new();
    sheet.walk(&mut |e| {
        if e.name == "cfRule" {
            rules.push((e.attr("type").unwrap().to_string(), e.attr("dxfId")));
        }
    });
    let change = |id: &str| Some(id.into());
    // The third rule has its look in a list of its own, which comes after the first list.
    assert_eq!(
        rules,
        [
            ("cellIs".to_string(), change("0")),
            ("dataBar".into(), None),
            ("cellIs".into(), change("1")),
        ]
    );
    let bar = find(&sheet, "x14:cfRule");
    assert_eq!(bar.attr("id").unwrap(), find(&sheet, "x14:id").text());
    assert_eq!(
        find(&bar, "x14:cfvo").attr("type").as_deref(),
        Some("autoMin")
    );
    assert_eq!(
        find(&bar, "x14:negativeFillColor").attr("rgb").as_deref(),
        Some("FFFF0000")
    );
    let chart = find(&sheet, "x14:sparkline");
    let parts: Vec<String> = chart.elements().map(|e| e.text()).collect();
    assert_eq!(parts, ["Data!B2:D2", "J2"]);
}

#[test]
fn drawings_tables_notes_and_other_workbooks_come_along() {
    let new = convert(&whole_workbook(false)).unwrap();
    let drawing = part_of(&new.bytes, "xl/drawings/drawing1.xml");
    assert_eq!(drawing.elements().count(), 1, "the slicer is gone");
    let chart = part_of(&new.bytes, "xl/charts/chart1.xml");
    assert_eq!(
        (count(&chart, "c:pivotSource"), count(&chart, "c:pivotFmts")),
        (0, 0)
    );
    assert_eq!(find(&chart, "c:f").text(), "Data!$A$2:$A$4");
    let table = part_of(&new.bytes, "xl/tables/table1.xml");
    let columns: Vec<_> = find(&table, "tableColumns")
        .elements()
        .map(|c| c.attr("name").unwrap().to_string())
        .collect();
    assert_eq!(columns, ["Name", "Amount"]);
    let link = part_of(&new.bytes, "xl/externalLinks/externalLink1.xml");
    assert_eq!(
        find(&link, "definedName").attr("refersTo").as_deref(),
        Some("=Prices!$B$5")
    );
    let book = read(&new.bytes);
    assert_eq!(book.sheets[0].comments[0].text, "Ann:\nLook");
    assert_eq!(
        new.notes,
        [
            "Connections to data outside of the workbook are left out.",
            "Slicers and timelines are left out.",
            "Pivot tables are now ordinary cells with the values they had.",
            "1 formula could not be read. The last value stays instead.",
        ]
    );
}

pub fn with_project(project: &[u8]) -> Vec<u8> {
    let file = whole_workbook(true);
    let mut package = Package::open(&file).unwrap();
    package.set("xl/vbaProject.bin", project.to_vec());
    package.save().unwrap()
}

#[test]
fn macros_run_and_go_into_the_new_file() {
    run_and_save(&with_project(&project()), "Old.xlsb");
}

#[test]
fn macros_are_kept_only_where_they_can_be() {
    let file = whole_workbook(true);
    let new = convert(&file).unwrap();
    assert!(new.has_macros);
    let mut package = Package::open(&new.bytes).unwrap();
    assert_eq!(
        package.bytes("xl/vbaProject.bin").unwrap().unwrap(),
        b"macros"
    );
    let without = super::convert(&file, false).unwrap();
    assert!(!without.has_macros);
    assert!(
        without.notes[0].contains("save as a file that ends in .xlsm"),
        "{:?}",
        without.notes
    );
}

#[test]
fn random_damage_never_stops_the_reader() {
    let file = whole_workbook(true);
    let mut package = Package::open(&file).unwrap();
    let names: Vec<String> = package
        .part_names()
        .into_iter()
        .filter(|n| n.ends_with(".bin") && !n.contains("vba"))
        .collect();
    let mut read = 0;
    for round in 0..1_500 {
        let mut random = noise(0x9E37_79B9 * (round + 1));
        let name = &names[random(names.len())];
        let old = package.bytes(name).unwrap().unwrap();
        let mut part = old.clone();
        for _ in 0..=random(8) {
            let at = random(part.len());
            match random(5) {
                0 => part[at] = 0xFF,
                1 => part[at] = 0,
                2 => {
                    let size = random(12);
                    part.drain(at..(at + size).min(part.len()));
                }
                _ => part[at] = random(256) as u8,
            }
            if part.is_empty() {
                break;
            }
        }
        package.set(name, part);
        let damaged = package.save().unwrap();
        package.set(name, old);
        if let Ok(new) = convert(&damaged) {
            let book = crate::sheets::read(&new.bytes, "a.xlsx");
            assert!(book.is_ok(), "round {round} {name}: {:?}", book.err());
            read += 1;
        }
    }
    assert!(read > 1_000, "{read} of the damaged files could be read");
}
