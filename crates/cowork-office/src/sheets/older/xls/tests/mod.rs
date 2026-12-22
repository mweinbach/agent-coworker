mod build;
mod charts;

use self::build::*;
use crate::sheets::binary::PASSWORD_PROTECTED;
use crate::sheets::model::{Value, Workbook};
use crate::sheets::older::Converted;
use crate::sheets::package::Package;
use crate::sheets::xml::Element;

const RED: u16 = 10;

fn convert(bytes: &[u8]) -> Result<Converted, String> {
    super::convert(bytes, true)
}

fn read(bytes: &[u8]) -> Workbook {
    crate::sheets::read(bytes, "a.xls").unwrap()
}

fn usual_formats() -> Vec<Vec<u8>> {
    let mut out: Vec<_> = (0..4).map(|_| font(10, 400, 0x7FFF, "Arial")).collect();
    out.push(font(14, 700, RED, "Times New Roman"));
    out.push(data().u16(&[164]).long_text("0.0 \"kg\"").record(0x41E));
    out.extend((0..15).map(|_| format(true, 0, 0, [0, 0], 0x20C0)));
    out.push(format(false, 0, 0, [0, 0], 0x20C0));
    // Bold and red with a yellow fill and thin lines, and a format of its own.
    out.push(format(false, 5, 0, [0x2040_1111, 0x0400_2040], 0x200D));
    out.push(format(false, 0, 164, [0, 0], 0x20C0));
    out
}

/// The workbook itself among the ones that formulas use, and its only sheet.
fn own_links() -> Vec<Vec<u8>> {
    vec![
        data().u16(&[1, 0x0401]).record(0x1AE),
        data().u16(&[1, 0, 0, 0]).record(0x17),
    ]
}

fn sheet(records: Vec<Vec<u8>>) -> SheetPart {
    SheetPart {
        name: "Data",
        kind: 0,
        records,
    }
}

fn part_of(file: &[u8], name: &str) -> Element {
    let mut package = Package::open(file).unwrap();
    package.document(name).unwrap().expect(name).root
}

/// The first element with a name anywhere inside.
fn find(e: &Element, name: &str) -> Element {
    let mut found = None;
    e.walk(&mut |e| {
        if found.is_none() && e.name == name {
            found = Some(e.clone());
        }
    });
    found.unwrap_or_else(|| panic!("no {name}"))
}

fn count(e: &Element, name: &str) -> usize {
    let mut count = 0;
    e.walk(&mut |e| count += usize::from(e.name == name));
    count
}

fn table() -> Vec<Vec<u8>> {
    let mut cells = vec![label(0, 0, 16, "City"), label(0, 1, 16, "Weight")];
    for (row, (city, weight)) in [("Bern", 12.0), ("Oslo", 31.5), ("Rome", 24.0)]
        .into_iter()
        .enumerate()
    {
        cells.push(label(row as u16 + 1, 0, 15, city));
        cells.push(number(row as u16 + 1, 1, 17, weight));
    }
    cells
}

fn column_chart() -> Vec<Vec<u8>> {
    let blue = data()
        .u32(&[0xC0_4020, 0xFF_FFFF])
        .u16(&[1, 0, 8, 9])
        .record(0x100A);
    let look = part(data().u16(&[0xFFFF, 0, 0, 0]).record(0x1006), &[blue]);
    let bars = data().u16(&[0, 80, 0]).record(0x1017);
    let legend = data().u32(&[0; 4]).u8(&[3, 1]).u16(&[0x1F]).record(0x1015);
    let inner = [
        series("Weight", 1, (1, 3), &[look]),
        axes(vec![bars, legend]),
        chart_text([1, 0, 0], "Weights & sizes", 0, 0),
        chart_text([4, 0, 0xFFFF], "", 4, 1),
        data().u16(&[0x0002, 0]).record(0x1044),
    ];
    let values: Vec<_> = [12.0, 31.5, 24.0]
        .iter()
        .enumerate()
        .map(|(i, v)| number(i as u16, 0, 0, *v))
        .collect();
    chart(&inner, &values)
}

fn drawn_workbook() -> Vec<u8> {
    let macro_name = data()
        .u16(&[0x000E])
        .u8(&[0, 5])
        .u16(&[0, 0, 0])
        .u8(&[0; 4])
        .text("Click")
        .record(0x18);
    let mut chart_records = vec![object(5, 4, &[])];
    chart_records.push(start(0x600, 0x20));
    chart_records.extend(column_chart());
    chart_records.push(record(0x0A, &[]));
    let mut boxed = vec![object(6, 1, &[])];
    boxed.extend(text("Hello world", &[(0, 0), (6, 5)]));
    let mut button = vec![object(7, 3, &[0x43, 1, 0, 0, 0])];
    button.extend(text("Run", &[(0, 0)]));
    let mut remark = vec![object(0x19, 6, &[])];
    remark.extend(text("Ann:\nCheck this", &[(0, 5), (4, 0)]));
    let shapes = [
        (
            shape(
                1,
                202,
                &[(0x181, 0x00CC_FFFF), (0x1C0, 0x0800_000A)],
                [3, 0, 5, 3],
            ),
            boxed,
        ),
        (
            shape(2, 75, &[(0x4104, 1)], [3, 4, 4, 8]),
            vec![object(8, 2, &[])],
        ),
        (shape(3, 201, &[], [5, 4, 6, 6]), button),
        (shape(4, 201, &[], [0, 9, 5, 24]), chart_records),
        (shape(6, 202, &[(0x181, 0x0800_0050)], [2, 1, 4, 5]), remark),
        (
            shape(7, 20, &[(0x1CB, 25_400)], [5, 7, 7, 9]),
            vec![object(1, 7, &[])],
        ),
    ];
    let mut records = vec![data().u16(&[0, 0, 5_120, 15, 0, 0]).record(0x7D)];
    records.extend(table());
    records.extend(drawing(&shapes));
    records.push(note(1, 1, 6, "Ann"));
    let after = [own_links(), vec![macro_name, picture_store([0, 128, 0])]].concat();
    workbook(
        0x600,
        &usual_formats(),
        &after,
        &[
            sheet(records),
            SheetPart {
                name: "Chart1",
                kind: 2,
                records: column_chart(),
            },
        ],
    )
}

#[test]
fn shapes_pictures_notes_and_charts_come_along() {
    let new = convert(&drawn_workbook()).unwrap();
    assert_eq!(new.notes, Vec::<String>::new());
    let drawing = part_of(&new.bytes, "xl/drawings/drawing1.xml");
    let text = drawing.text();
    let has = |words: &str| text.contains(words);
    assert!(has("Hello") && has("Run") && !has("Check"), "{text}");
    assert_eq!(count(&drawing, "xdr:twoCellAnchor"), 5);
    let boxed = find(&drawing, "xdr:sp");
    let fill = find(&boxed, "a:solidFill");
    assert_eq!(
        find(&fill, "a:srgbClr").attr("val").as_deref(),
        Some("FFFFCC")
    );
    let button = drawing.elements().nth(2).unwrap();
    assert_eq!(
        find(button, "xdr:sp").attr("macro").as_deref(),
        Some("[0]!Click")
    );
    let picture = find(&drawing, "a:blip")
        .attr("r:embed")
        .map(|v| v.to_string());
    assert_eq!(picture.as_deref(), Some("rId1"));
    let book = crate::sheets::read(&new.bytes, "a.xlsx").unwrap();
    let note = &book.sheets[0].comments[0];
    assert!(
        note.text.contains("Check this") && note.author == "Ann",
        "{note:?}"
    );
    let chart = part_of(&new.bytes, "xl/charts/chart1.xml");
    assert!(find(&chart, "c:title").text().contains("Weights & sizes"));
    // The second sheet is only a chart.
    assert_eq!(book.sheets[1].name, "Chart1");
    assert_eq!(book.sheets[1].drawings.len(), 1);
}

#[test]
fn values_formulas_and_formats_are_read() {
    let book = read(include_bytes!("../../../../../tests/fixtures/workbook.xls"));
    let names: Vec<_> = book.sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names[..2], ["Sales", "Notes & more"]);
    let shown = |row, col| book.shown(book.sheets[0].cell(row, col).unwrap()).text;
    let row: Vec<_> = (0..4).map(|c| shown(1, c)).collect();
    assert_eq!(row, ["North", "2026-01-15", "$1,234.50", "25.0%"]);
    let total = book.sheets[0].cell(5, 2).unwrap();
    assert_eq!(total.formula.as_deref(), Some("SUM(C2:C5)"));
    assert_eq!(total.value, Value::Number(99579.93));
    assert_eq!(book.sheets[1].merges[0].to_string(), "C4:D4");
    let lines = &book.sheets[1].cell(2, 4).unwrap().value;
    assert_eq!(*lines, Value::text("First line\nSecond   line"));
}

/// The start of a reference to one cell that counts from the cell with the formula.
const OFFSET: u8 = 0x4C;
const TIMES: u8 = 5;

#[test]
fn shared_and_array_formulas_keep_their_areas() {
    let mut cells: Vec<_> = (0..3).map(|row| number(row, 0, 15, 7.0)).collect();
    // The cells of a shared formula only point at its first one.
    let shared = |row: u16| formula(row, 1, 14.0, &[1, 0, 0, 1, 0]);
    cells.insert(1, shared(0));
    let area = data().u16(&[0, 2]).u8(&[1, 1, 0, 3]);
    let tokens = data()
        .u8(&[OFFSET])
        .u16(&[0])
        .u8(&[0xFF, 0xC0, 0x1E, 2, 0, TIMES]);
    let start = area.u16(&[tokens.0.len() as u16]).u8(&tokens.0);
    cells.insert(2, start.record(0x4BC));
    cells.insert(4, shared(1));
    cells.push(shared(2));
    // An array over two cells of the first row.
    let array = |col: u16| formula(4, col, 49.0, &[1, 4, 0, 2, 0]);
    let side = data().u8(&[0x65]).u16(&[0, 2]).u8(&[0, 0xC0, 0, 0xC0]).0;
    let tokens = [side.clone(), side, vec![TIMES]].concat();
    let whole = data()
        .u16(&[4, 4])
        .u8(&[2, 3])
        .u16(&[0, 0, 0, tokens.len() as u16])
        .u8(&tokens);
    cells.extend([array(2), whole.record(0x221), array(3)]);
    let file = workbook(0x600, &usual_formats(), &[], &[sheet(cells)]);
    let book = read(&file);
    let cell = |row, col| book.sheets[0].cell(row, col).unwrap();
    let formulas: Vec<_> = (0..3)
        .map(|r| cell(r, 1).formula.as_deref().unwrap())
        .collect();
    assert_eq!(formulas, ["A1*2", "A2*2", "A3*2"]);
    assert_eq!(cell(4, 2).formula.as_deref(), Some("A1:A3*A1:A3"));
    assert_eq!(cell(4, 2).array().unwrap().to_string(), "C5:D5");
    assert_eq!(
        (&cell(4, 3).formula, &cell(4, 3).value),
        (&None, &Value::Number(49.0))
    );
    assert_eq!(book.notes, Vec::<String>::new());
}

#[test]
fn formulas_with_unknown_parts_keep_their_value() {
    let cells = vec![
        formula(0, 0, 5.0, &[0x7F, 1, 2]),
        formula(1, 0, 6.0, &[TIMES]),
    ];
    let book = read(&workbook(0x600, &usual_formats(), &[], &[sheet(cells)]));
    let cell = book.sheets[0].cell(0, 0).unwrap();
    assert_eq!((&cell.formula, &cell.value), (&None, &Value::Number(5.0)));
    assert!(
        book.notes[0].starts_with("2 formulas could not be read"),
        "{:?}",
        book.notes
    );
}

#[test]
fn settings_of_the_sheet_come_along() {
    let mut records = vec![
        // Three rows and one column that stay in view.
        data().u16(&[0x06BE, 0, 0, 64, 0, 0, 0, 0, 0]).record(0x23E),
        data().u16(&[1, 3, 3, 1, 0]).record(0x41),
        data().u16(&[1, 2, 2_560, 15, 0x0101, 0]).record(0x7D),
        data().u16(&[2, 0, 1, 900, 0, 0, 0x0160, 15]).record(0x208),
        data().u16(&[1]).record(0x12),
        data().u16(&[1, 5, 5, 0, 2]).record(0xE5),
        data()
            .u16(&[1, 80, 1, 1, 1, 0, 600, 600])
            .f64(&[0.3, 0.3])
            .u16(&[1])
            .record(0xA1),
    ];
    records.extend(table());
    // A rule that colors cells above 20, and a list to choose from.
    let area = data().u16(&[1, 1, 3, 1, 1]);
    let head = data().u16(&[1, 3, 1, 3, 1, 1]).u8(&area.0).record(0x1B0);
    let fill = data()
        .u8(&[1, 5])
        .u16(&[3, 0])
        .u32(&[0x203F_FFFF])
        .u16(&[0x8002])
        .u16(&[0, 0x200D])
        .u8(&[0x1E, 20, 0]);
    records.extend([head, fill.record(0x1B1)]);
    records.push(data().u16(&[4]).u32(&[0, 0, u32::MAX, 1]).record(0x1B2));
    let choice = data()
        .u32(&[0x000C_0183])
        .long_text("Pick")
        .long_text("\0")
        .long_text("\0")
        .long_text("\0")
        .u16(&[8, 0])
        .u8(&[0x17, 5, 0])
        .u8(b"a\0b\0c")
        .u16(&[0, 0])
        .u16(&[1, 1, 3, 0, 0]);
    records.push(choice.record(0x1BE));
    let filter = data()
        .u16(&[0x20])
        .u8(&[0, 1])
        .u16(&[11, 0, 1])
        .u8(&[0; 4])
        .u8(&[0, 0x0D, 0x3B])
        .u16(&[0, 0, 3, 0, 1])
        .record(0x18);
    let after = [own_links(), vec![filter]].concat();
    let new = convert(&workbook(
        0x600,
        &usual_formats(),
        &after,
        &[sheet(records)],
    ))
    .unwrap();
    let root = part_of(&new.bytes, "xl/worksheets/sheet1.xml");
    let attr = |name: &str, key: &str| find(&root, name).attr(key).map(|v| v.to_string());
    assert_eq!(attr("pane", "topLeftCell").as_deref(), Some("B4"));
    assert_eq!(attr("pane", "state").as_deref(), Some("frozen"));
    assert_eq!(attr("col", "min").as_deref(), Some("2"));
    assert_eq!(attr("col", "hidden").as_deref(), Some("1"));
    assert_eq!(attr("col", "outlineLevel").as_deref(), Some("1"));
    assert_eq!(attr("mergeCell", "ref").as_deref(), Some("A6:C6"));
    assert_eq!(attr("sheetProtection", "sheet").as_deref(), Some("1"));
    assert_eq!(attr("pageSetup", "scale").as_deref(), Some("80"));
    assert_eq!(
        attr("conditionalFormatting", "sqref").as_deref(),
        Some("B2:B4")
    );
    assert_eq!(attr("cfRule", "operator").as_deref(), Some("greaterThan"));
    assert_eq!(find(&root, "cfRule").text(), "20");
    assert_eq!(attr("dataValidation", "type").as_deref(), Some("list"));
    assert_eq!(attr("dataValidation", "sqref").as_deref(), Some("A2:A4"));
    let row = root
        .path(&["sheetData"])
        .unwrap()
        .all("row")
        .nth(2)
        .unwrap();
    assert_eq!(row.attr("ht").as_deref(), Some("45"));
    let styles = part_of(&new.bytes, "xl/styles.xml");
    let mark = find(&styles, "dxf");
    assert_eq!(count(&mark, "fill"), 1);
    assert_eq!(new.notes, Vec::<String>::new());
}

#[test]
fn workbooks_from_before_excel_97_are_read() {
    let old_font = |name: &str| {
        data()
            .u16(&[200, 0, 0x7FFF, 400, 0])
            .u8(&[0, 2, 0, 0, name.len() as u8])
            .u8(name.as_bytes())
            .record(0x31)
    };
    let old_format = |number: u16, is_style: bool| {
        data()
            .u16(&[0, number, if is_style { 0xFFF5 } else { 1 }])
            .u8(&[0x20, 0])
            .u32(&[0x20C0, 0])
            .record(0xE0)
    };
    let mut before = vec![data().u16(&[1_252]).record(0x42)];
    before.extend((0..4).map(|_| old_font("Arial")));
    before.push(data().u16(&[164]).u8(&[4]).u8(b"0.00").record(0x41E));
    before.extend((0..15).map(|_| old_format(0, true)));
    before.extend([old_format(0, false), old_format(164, false)]);
    let label = data().u16(&[0, 0, 15, 4]).u8(b"Caf\xE9").record(0x204);
    let sum = formula(2, 1, 3.5, &[0x25, 0, 0xC0, 1, 0xC0, 1, 1, 0x19, 0x10, 0, 0]);
    let note = data().u16(&[0, 0, 4]).u8(b"Warm").record(0x1C);
    let cells = vec![
        label,
        number(0, 1, 16, 1.5),
        number(1, 1, 16, 2.0),
        sum,
        note,
    ];
    let book = read(&workbook(0x500, &before, &[], &[sheet(cells)]));
    let cell = |row, col| book.sheets[0].cell(row, col).unwrap();
    assert_eq!(cell(0, 0).value, Value::text("Café"));
    assert_eq!(book.shown(cell(0, 1)).text, "1.50");
    assert_eq!(cell(2, 1).formula.as_deref(), Some("SUM(B1:B2)"));
    assert_eq!(book.sheets[0].comments[0].text, "Warm");
}

#[test]
fn protected_and_damaged_workbooks_say_so() {
    let error = |bytes: &[u8]| convert(bytes).err().unwrap();
    assert_eq!(
        error(&container("EncryptedPackage", b"x")),
        PASSWORD_PROTECTED
    );
    let locked = workbook(
        0x600,
        &[record(0x2F, &[1, 0, 1, 0])],
        &[],
        &[sheet(Vec::new())],
    );
    assert_eq!(error(&locked), PASSWORD_PROTECTED);
    assert_eq!(
        error(&container("WordDocument", b"x")),
        "The file has no workbook in it."
    );
    assert!(error(&container("Workbook", b"nothing")).contains("cannot be read"));
}

#[test]
fn sheets_that_share_their_records_are_refused() {
    // Many entries of the list that all point at the same large sheet.
    let mut stream = start(0x600, 5);
    let cells: Vec<u8> = (0..500).flat_map(|r| number(r, 0, 0, 1.0)).collect();
    let entry = |place: usize| {
        data()
            .u32(&[place as u32])
            .u8(&[0, 0])
            .short_text("S")
            .record(0x85)
    };
    let place = stream.len() + entry(0).len() * 40 + 4;
    (0..40).for_each(|_| stream.extend(entry(place)));
    stream.extend(record(0x0A, &[]));
    stream.extend(start(0x600, 0x10));
    stream.extend(cells);
    stream.extend(record(0x0A, &[]));
    let error = convert(&container("Workbook", &stream)).err().unwrap();
    assert_eq!(error, "The workbook is damaged and cannot be read.");
}

/// Numbers that look random and are the same each time.
pub fn noise(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed | 1;
    move |limit| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit.max(1) as u64) as usize
    }
}

#[test]
fn random_damage_never_stops_the_reader() {
    let stream_of = |bytes: &[u8]| {
        let mut file = super::Container::open(std::io::Cursor::new(bytes)).unwrap();
        super::stream(&mut file, "/Workbook").unwrap()
    };
    let samples = [
        stream_of(&drawn_workbook()),
        stream_of(&charts::every_kind()),
        stream_of(include_bytes!("../../../../../tests/fixtures/workbook.xls")),
    ];
    for round in 0..1_500 {
        let mut random = noise(0x9E37_79B9 * (round + 1));
        let mut stream = samples[round as usize % samples.len()].clone();
        for _ in 0..=random(12) {
            let at = random(stream.len());
            match random(5) {
                0 => stream[at] = 0xFF,
                1 => stream[at] = 0,
                2 => {
                    let size = random(12);
                    stream.drain(at..(at + size).min(stream.len()));
                }
                _ => stream[at] = random(256) as u8,
            }
        }
        if let Ok(new) = convert(&container("Workbook", &stream)) {
            let read = crate::sheets::read(&new.bytes, "a.xlsx");
            assert!(read.is_ok(), "round {round}: {:?}", read.err());
        }
    }
}
