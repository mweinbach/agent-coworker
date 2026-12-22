use super::super::Docx;
use super::super::read::to_markdown;
use super::fixture::*;

fn part(docx: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(docx)).unwrap();
    let mut out = String::new();
    let mut file = zip.by_name(name).unwrap();
    std::io::Read::read_to_string(&mut file, &mut out).unwrap();
    out
}

fn convert(maker: Maker) -> Vec<u8> {
    let (parts, notes) = super::read(&maker.build()).unwrap();
    assert_eq!(notes, Vec::<String>::new());
    parts.build().unwrap()
}

fn body(docx: &[u8]) -> String {
    let xml = part(docx, "word/document.xml");
    // What this writes, the editor must be able to open and lay out.
    let opened = Docx::open(docx).unwrap();
    to_markdown(&opened);
    super::super::layout(docx, "a.docx", crate::render::PageSelection::ALL).unwrap();
    xml
}

#[track_caller]
fn has(xml: &str, wanted: &str) {
    assert!(xml.contains(wanted), "{wanted}\nis not in\n{xml}");
}

#[test]
fn text_has_the_formatting_of_its_styles_and_its_own() {
    let mut doc = Maker::new();
    let heading = StyleSpec {
        known: 1,
        is_para: true,
        base: 0,
        name: "\u{dc}berschrift 1",
        para: [b2(0xa413, 240), b1(0x2406, 1)].concat(),
        chars: [b1(0x0835, 1), b2(0x4a43, 32)].concat(),
    };
    let strong = StyleSpec {
        known: 0x0ffe,
        is_para: false,
        base: 0x0fff,
        name: "Loud,Shout",
        para: Vec::new(),
        chars: b1(0x0836, 1),
    };
    doc.styles = styles(&[normal(), heading, strong], [0, 0, 0]);
    // 0x81 turns bold off where the style has it on.
    doc.para(
        BODY,
        1,
        &[],
        &[("Head ", &[]), ("light", &b1(0x0835, 0x81))],
    );
    doc.para(
        BODY,
        0,
        &[b1(0x2461, 1), b2(0x845e, 720), b4(0x6412, 360 | 1 << 16)].concat(),
        &[
            ("plain \u{3b1}\u{1f6a2} ", &[]),
            ("loud", &b2(0x4a30, 2)),
            ("blue", &[b4(0x6870, 0x00ff_0000), b2(0x4a4f, 2)].concat()),
        ],
    );
    let docx = convert(doc);
    let xml = body(&docx);
    has(&xml, r#"<w:pStyle w:val="Heading1"/>"#);
    has(&xml, r#"<w:b w:val="0"/>"#);
    has(&xml, r#"<w:jc w:val="center"/>"#);
    has(&xml, r#"w:line="360" w:lineRule="auto""#);
    has(&xml, "plain \u{3b1}\u{1f6a2} ");
    has(&xml, r#"<w:rStyle w:val="Loud"/>"#);
    has(&xml, r#"w:ascii="Verdana""#);
    has(&xml, r#"<w:color w:val="0000FF"/>"#);
    let styles = part(&docx, "word/styles.xml");
    has(&styles, r#"<w:name w:val="heading 1"/>"#);
    has(&styles, "Garamond");
    let read = to_markdown(&Docx::open(&docx).unwrap());
    has(&read, "# Head light");
}

/// One level of a list: start, number format, text with levels as their index, and indents.
fn level(start: u32, format: u8, text: &str) -> Vec<u8> {
    let mut out = start.to_le_bytes().to_vec();
    out.extend([format, 0]);
    out.extend([1, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.push(0);
    out.extend([0; 8]);
    let para = [b2(0x845e, 720), b2(0x8460, -360)].concat();
    out.extend([0, para.len() as u8, 0, 0]);
    out.extend(para);
    out.extend(wide(text));
    out
}

#[test]
fn lists_keep_their_numbers_and_what_a_use_changes() {
    let mut doc = Maker::new();
    let head =
        |id: u32, simple: u8| [&longs(&[id, 0])[..], &shorts(&[0x0fff; 9]), &[simple, 0]].concat();
    let mut lists = shorts(&[2]);
    lists.extend(head(77, 1));
    lists.extend(head(78, 1));
    lists.extend(level(3, 2, "\0)"));
    lists.extend(level(1, 23, "\u{f0b7}"));
    doc.table(73, lists);
    // The third use starts the first list again at 9.
    let mut uses = longs(&[3]);
    for (id, changed) in [(77, 0), (78, 0), (77, 1)] {
        uses.extend(longs(&[id, 0, 0, changed]));
    }
    uses.extend(longs(&[u32::MAX, u32::MAX, u32::MAX, 9, 0x10]));
    doc.table(74, uses);
    let list = |index: i16| [b1(0x260a, 0), b2(0x460b, index)].concat();
    doc.para(BODY, 0, &list(1), &[("third", &[])]);
    doc.para(BODY, 0, &list(2), &[("dot", &[])]);
    doc.para(BODY, 0, &list(1), &[("fourth", &[])]);
    doc.para(BODY, 0, &list(3), &[("ninth", &[])]);
    let docx = convert(doc);
    body(&docx);
    let laid = super::super::layout(&docx, "a.docx", crate::render::PageSelection::ALL).unwrap();
    let text = laid.pages[0].page.text();
    for wanted in ["iii)", "iv)", "ix)"] {
        has(&text, wanted);
    }
}

/// A row definition: edges of the cells, and for each its flags and four borders.
fn cells(edges: &[i16], flags: &[u16]) -> Vec<u8> {
    let mut value = vec![flags.len() as u8];
    value.extend(shorts(edges));
    for flags in flags {
        value.extend(flags.to_le_bytes());
        value.extend([0; 2]);
        value.extend([8, 1, 6, 0].repeat(4));
    }
    let mut out = 0xd608_u16.to_le_bytes().to_vec();
    out.extend((value.len() as u16 + 1).to_le_bytes());
    out.extend(value);
    out
}

#[test]
fn tables_keep_merged_cells_borders_and_shading() {
    let mut doc = Maker::new();
    let blue = [0, 0, 0, 0xff, 0x10, 0x20, 0xf0, 0, 0, 0];
    let first = [
        cells(&[-108, 2000, 4000, 6000], &[0x60, 0, 0]),
        sized(
            0xd612,
            &[blue, [0, 0, 0, 0xff, 0, 0, 0, 0xff, 0, 0]].concat(),
        ),
        b1(0x3404, 1),
        b2(0x9407, -500),
    ]
    .concat();
    doc.row(&["A", "B", "C"], &first);
    // The first cell goes on, and the other two are one.
    doc.row(
        &["", "wide", ""],
        &cells(&[-108, 2000, 4000, 6000], &[0x20, 2, 1]),
    );
    doc.para(BODY, 0, &[], &[("after", &[])]);
    let xml = body(&convert(doc));
    has(&xml, r#"<w:vMerge w:val="restart"/>"#);
    has(&xml, r#"<w:gridSpan w:val="2"/>"#);
    has(&xml, r#"w:fill="1020F0""#);
    has(&xml, "<w:tblHeader/>");
    has(&xml, r#"w:hRule="exact""#);
    has(&xml, r#"<w:tblInd w:w="-108""#);
    assert_eq!(xml.matches("<w:tr>").count(), 2, "{xml}");
    assert_eq!(xml.matches("<w:tc>").count(), 5, "{xml}");
    has(
        &xml,
        r#"w:val="single" w:sz="8" w:space="0" w:color="FF0000""#,
    );
}

#[test]
fn a_table_in_a_table_stays_inside_its_cell() {
    let mut doc = Maker::new();
    let depth = |n| [b1(0x2416, 1), b4(0x6649, n)].concat();
    let inner = [depth(2), b1(0x244b, 1)].concat();
    doc.para(BODY, 0, &depth(1), &[("outer", &[])]);
    doc.para(BODY, 0, &inner, &[("inner", &[])]);
    let end = [
        depth(2),
        b1(0x244b, 1),
        b1(0x244c, 1),
        cells(&[0, 1000], &[0]),
    ]
    .concat();
    doc.para(BODY, 0, &end, &[("", &[])]);
    doc.ending(BODY, 0, &depth(1), &[("below", &[])], 7);
    let end = [depth(1), b1(0x2417, 1), cells(&[0, 5000], &[0])].concat();
    doc.ending(BODY, 0, &end, &[("", &[])], 7);
    doc.para(BODY, 0, &[], &[("after", &[])]);
    let xml = body(&convert(doc));
    let order = [
        "outer", "<w:tbl>", "inner", "</w:tbl>", "below", "</w:tbl>", "after",
    ];
    let mut rest = &xml[xml.find("<w:tbl>").unwrap() + 7..];
    for wanted in order {
        let at = rest
            .find(wanted)
            .unwrap_or_else(|| panic!("{wanted}: {xml}"));
        rest = &rest[at + wanted.len()..];
    }
}

#[test]
fn sections_have_their_page_columns_and_headers() {
    let mut doc = Maker::new();
    doc.ending(BODY, 0, &[], &[("one", &[])], 0x0c);
    doc.sections.push((
        doc.at(BODY),
        [
            b2(0xb01f, 11906),
            b2(0xb020, 16838),
            b2(0xb021, 1000),
            b1(0x300a, 1),
        ]
        .concat(),
    ));
    doc.para(BODY, 0, &[], &[("two\u{e}three", &[])]);
    doc.last_section = [b2(0x500b, 1), b2(0x900c, 500), b1(0x3009, 0)].concat();
    // Six lines for notes, then for each section: even, odd, even, odd, first, first.
    let mut ends = vec![0; 8];
    doc.para(HEADERS, 0, &[], &[("Top", &[])]);
    doc.para(HEADERS, 0, &[], &[("", &[])]);
    ends.extend([doc.at(HEADERS); 2]);
    doc.para(HEADERS, 0, &[], &[("Page \u{13} PAGE \u{14}1\u{15}", &[])]);
    doc.para(HEADERS, 0, &[], &[("", &[])]);
    ends.extend([doc.at(HEADERS); 10]);
    let nothing = vec![Vec::new(); ends.len() - 1];
    doc.table(11, plc(&ends, &nothing));
    doc.settings[0] = 1;
    let docx = convert(doc);
    let xml = body(&docx);
    has(&xml, r#"<w:pgSz w:w="11906" w:h="16838"/>"#);
    has(&xml, r#"w:left="1000""#);
    has(&xml, r#"w:num="2""#);
    has(&xml, r#"<w:type w:val="continuous"/>"#);
    has(&xml, r#"<w:br w:type="column"/>"#);
    has(&xml, "<w:titlePg/>");
    assert_eq!(xml.matches("Reference ").count(), 2, "{xml}");
    has(&part(&docx, "word/header1.xml"), "Top");
    has(&part(&docx, "word/footer2.xml"), " PAGE ");
    has(&part(&docx, "word/settings.xml"), "<w:evenAndOddHeaders/>");
}

/// 31 January 2003, 14:05.
const DATE: u32 = 5 | 14 << 6 | 31 << 11 | 1 << 16 | 103 << 20;

#[test]
fn notes_comments_bookmarks_and_changes_come_along() {
    let mut doc = Maker::new();
    let special = b1(0x0855, 1);
    let (from, added) = (
        doc.at(BODY),
        [b1(0x0801, 1), b2(0x4804, 1), b4(0x6805, DATE)].concat(),
    );
    doc.para(
        BODY,
        0,
        &[],
        &[
            ("Text\u{2}", &special),
            (" more\u{2}", &special),
            ("\u{5}", &special),
            ("new", &added),
            ("old", &[b1(0x0800, 1), b2(0x4863, 1)].concat()),
            (" end", &[]),
        ],
    );
    doc.para(FOOTNOTES, 0, &[], &[("\u{2} Foot", &special)]);
    doc.table(2, plc(&[from + 4, doc.at(BODY)], &[vec![1, 0]]));
    doc.table(3, plc(&[0, doc.at(FOOTNOTES), doc.at(FOOTNOTES)], &[]));
    doc.para(ENDNOTES, 0, &[], &[("\u{2} Last", &special)]);
    doc.table(46, plc(&[from + 10, doc.at(BODY)], &[vec![1, 0]]));
    doc.table(47, plc(&[0, doc.at(ENDNOTES), doc.at(ENDNOTES)], &[]));
    doc.para(COMMENTS, 0, &[], &[("\u{5}Why?", &special)]);
    let mut head = wide("AB");
    head.resize(20, 0);
    head.extend(shorts(&[1, 0, 0]));
    head.extend(longs(&[42]));
    doc.table(4, plc(&[from + 11, doc.at(BODY)], &[head]));
    doc.table(5, plc(&[0, doc.at(COMMENTS), doc.at(COMMENTS)], &[]));
    doc.table(36, [wide("Someone"), wide("Ann")].concat());
    let tag = [&[0, 1][..], &longs(&[42, 0])].concat();
    doc.table(37, names(&[("", &tag)]));
    doc.table(42, plc(&[from, doc.at(BODY)], &[vec![0; 4]]));
    doc.table(43, plc(&[from + 4, doc.at(BODY)], &[]));
    doc.table(112, [longs(&[DATE]), vec![0; 14]].concat());
    doc.table(51, names(&[("Unknown", &[]), ("Bo", &[])]));
    doc.table(21, names(&[("spot", &[])]));
    doc.table(22, plc(&[from + 2, doc.at(BODY)], &[vec![0; 4]]));
    doc.table(23, plc(&[from + 8, doc.at(BODY)], &[]));
    let docx = convert(doc);
    let xml = body(&docx);
    has(&xml, r#"<w:footnoteReference w:id="1"/>"#);
    has(&xml, r#"<w:endnoteReference w:id="1"/>"#);
    has(&xml, r#"<w:commentRangeStart w:id="0"/>"#);
    has(&xml, r#"<w:commentReference w:id="0"/>"#);
    has(&xml, r#"w:name="spot"/>"#);
    has(&xml, r#"w:author="Bo" w:date="2003-01-31T14:05:00Z""#);
    has(&xml, "<w:delText xml:space=\"preserve\">old");
    has(&part(&docx, "word/footnotes.xml"), " Foot");
    has(&part(&docx, "word/endnotes.xml"), " Last");
    let comments = part(&docx, "word/comments.xml");
    has(&comments, "Why?");
    has(
        &comments,
        r#"w:author="Ann" w:initials="AB" w:date="2003-01-31T14:05:00Z""#,
    );
}

#[test]
fn fields_keep_their_code_and_form_boxes_show_their_state() {
    let mut doc = Maker::new();
    let special = b1(0x0855, 1);
    // The settings of a check box that is on.
    let mut form = vec![0; 68];
    form[4] = 68;
    form.extend(longs(&[u32::MAX]));
    form.extend(shorts(&[1 | 1 << 2, 0, 0]));
    form.extend(wide("box"));
    form.extend([0; 2]);
    form.extend(shorts(&[0]));
    form[0] = form.len() as u8;
    doc.data = form;
    let settings = [b4(0x6a03, 0), b1(0x0806, 1), special.clone()].concat();
    doc.para(
        BODY,
        0,
        &[],
        &[
            (
                "See \u{13} HYPERLINK \"https://example.com/a\" \u{14}here\u{15}. ",
                &special,
            ),
            ("\u{13} FORMCHECKBOX ", &special),
            ("\u{1}", &settings),
            ("\u{14}\u{15} agreed", &special),
        ],
    );
    let docx = convert(doc);
    let xml = body(&docx);
    assert!(!xml.contains("FORMCHECKBOX"), "{xml}");
    has(&xml, "\u{2612}");
    has(&xml, r#" HYPERLINK "https://example.com/a" "#);
}

#[test]
fn a_fast_saved_file_reads_in_the_order_of_its_pieces() {
    let mut doc = Maker::new();
    doc.para(BODY, 0, &[], &[("second first ", &[])]);
    // The text is stored as "second first " and the pieces turn it around. The first has
    // changes of its own, and the second is bold.
    let shared = vec![[b1(0x0836, 1), b2(0x4a43, 40)].concat()];
    let order = [piece(7, 1), piece(0, 85 << 1 | 1 << 8), piece(13, 0)];
    doc.table(33, clx(&shared, &[0, 6, 13, 15], &order));
    let xml = body(&convert(doc));
    let first = xml.find("first ").unwrap();
    let second = xml.find("second ").unwrap();
    assert!(first < second, "{xml}");
    let (before, after) = xml.split_at(first);
    has(before, r#"<w:sz w:val="40"/>"#);
    has(&after[..second - first], "<w:b/>");
}

#[test]
fn left_to_right_is_said_only_over_a_style_from_right_to_left() {
    let hebrew = StyleSpec {
        known: 0x0ffe,
        is_para: true,
        base: 0,
        name: "Hebrew",
        para: b1(0x2441, 1),
        chars: Vec::new(),
    };
    let make = |list: &[StyleSpec<'_>]| {
        let mut doc = Maker::new();
        doc.styles = styles(list, [0, 0, 0]);
        let last = list.len() as u16 - 1;
        doc.para(BODY, last, &b1(0x2441, 0), &[("Left", &[])]);
        doc.para(BODY, 0, &b1(0x2441, 1), &[("Right", &[])]);
        body(&convert(doc))
    };
    let plain = make(&[normal()]);
    assert!(!plain.contains(r#"<w:bidi w:val="0"/>"#), "{plain}");
    has(&plain, "<w:bidi/>");
    has(&make(&[normal(), hebrew]), r#"<w:bidi w:val="0"/>"#);
}

/// macOS made this file. Its container has a mistake that stricter readers refuse.
#[test]
fn a_file_from_another_program_opens() {
    let file = include_bytes!("../../../tests/fixtures/made-by-textutil.doc");
    let (parts, _) = super::read(file).unwrap();
    let docx = parts.build().unwrap();
    let xml = body(&docx);
    has(
        &xml,
        "\u{41a}\u{438}\u{440}\u{438}\u{43b}\u{43b}\u{438}\u{446}\u{430}",
    );
    has(&xml, r#"<w:vMerge w:val="restart"/>"#);
    has(&xml, r#"w:ascii="Georgia""#);
    // It says of every paragraph that it is not right to left. Repeating that would make other
    // programs of Apple show it from right to left.
    assert!(!xml.contains("<w:bidi"), "{xml}");
    let read = to_markdown(&Docx::open(&docx).unwrap());
    has(&read, "| Merged across |");
}

#[test]
fn a_document_that_is_too_long_still_reads_as_text() {
    let mut doc = Maker::new();
    for _ in 0..40_000 {
        // Every other word is bold, so the formatting takes far more room than the text.
        let bold = b1(0x0835, 1);
        doc.para(
            BODY,
            0,
            &[],
            &[("word ", &bold), ("other ", &[]), ("end", &bold)],
        );
    }
    let bytes = doc.build();
    let error = super::super::to_docx(&bytes).unwrap().unwrap_err();
    assert!(error.contains("too long"), "{error}");
    let text = super::super::to_text(&bytes, "a.doc").unwrap();
    assert_eq!(text.matches("word other end").count(), 40_000);
}

#[test]
fn files_that_cannot_be_read_say_why() {
    let error = |maker: Maker| super::read(&maker.build()).err().unwrap();
    let mut locked = Maker::new();
    locked.flags = 0x0100;
    assert!(error(locked).contains("password"));
    let mut ancient = Maker::new();
    ancient.version = 0x0021;
    assert!(error(ancient).contains("before 6"));
    let empty = container(&[("Workbook", b"x")]);
    assert_eq!(
        super::read(&empty).err().unwrap(),
        "This is not a Word document."
    );
}

fn png() -> Vec<u8> {
    let page = crate::render::RasterPage {
        width: 4,
        height: 2,
        rgba: [200, 40, 40, 255].repeat(8),
    };
    crate::render::encode_png(&page).unwrap()
}

/// A picture record with the mark that comes before the bytes.
fn blip(bytes: &[u8]) -> Vec<u8> {
    record(0, 0x6e0, 0xf01e, &[&[7; 16][..], &[0xff], bytes].concat())
}

fn options(list: &[(u16, u32)]) -> Vec<u8> {
    let values = list.iter();
    let data: Vec<u8> = values
        .flat_map(|(id, value)| [&id.to_le_bytes()[..], &value.to_le_bytes()].concat())
        .collect();
    record(3, list.len() as u16, 0xf00b, &data)
}

fn shape(kind: u16, id: u32, flags: u32, more: &[Vec<u8>]) -> Vec<u8> {
    let head = record(2, kind, 0xf00a, &longs(&[id, flags]));
    record(15, 0, 0xf004, &[head, more.concat()].concat())
}

/// The drawing layer with these stored pictures and shapes of the body.
fn drawings(pictures: &[Vec<u8>], shapes: &[Vec<u8>]) -> Vec<u8> {
    let store = record(15, pictures.len() as u16, 0xf001, &pictures.concat());
    let page = shape(0, 1024, 5, &[record(1, 0, 0xf009, &[0; 16])]);
    let group = record(15, 0, 0xf003, &[page, shapes.concat()].concat());
    let mut out = record(15, 0, 0xf000, &store);
    out.push(0);
    out.extend(record(15, 0, 0xf002, &group));
    out
}

/// The place of a shape in the text: its number, area, and flags.
fn spot(id: u32, area: [i32; 4], flags: u16) -> Vec<u8> {
    let mut out = id.to_le_bytes().to_vec();
    out.extend(area.iter().flat_map(|v| v.to_le_bytes()));
    out.extend(flags.to_le_bytes());
    out.extend([0; 4]);
    out
}

#[test]
fn a_picture_in_the_text_keeps_its_size_and_cut() {
    let mut doc = Maker::new();
    // 2 by 1 inches at half height, with a quarter cut from the left.
    let mut picture = vec![0; 68];
    picture[4] = 68;
    picture[6] = 0x64;
    picture[28..36].copy_from_slice(&shorts(&[2880, 1440, 1000, 500]));
    let settings = options(&[(0x4104, 1), (0x0102, 0x4000)]);
    picture.extend(shape(75, 9, 0xa00, &[settings]));
    picture.extend(blip(&png()));
    let size = picture.len() as u32;
    picture[..4].copy_from_slice(&size.to_le_bytes());
    doc.data = [vec![0; 10], picture].concat();
    let look = [b4(0x6a03, 10), b1(0x0855, 1)].concat();
    doc.para(BODY, 0, &[], &[("Here ", &[]), ("\u{1}", &look)]);
    let docx = convert(doc);
    let xml = body(&docx);
    has(&xml, r#"<wp:extent cx="1828800" cy="457200"/>"#);
    has(&xml, r#"<a:srcRect l="25000""#);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&docx)).unwrap();
    assert_eq!(
        zip.by_name("word/media/image0.png").unwrap().size(),
        png().len() as u64
    );
}

#[test]
fn shapes_keep_their_place_and_text_boxes_their_text() {
    let mut doc = Maker::new();
    let bold = b1(0x0835, 1);
    doc.para(BOXES, 0, &[], &[("Inside ", &[]), ("the box", &bold)]);
    let ends = [0, doc.at(BOXES), doc.at(BOXES) + 1];
    doc.para(BOXES, 0, &[], &[("", &[])]);
    let mut about = vec![0; 22];
    about[14..18].copy_from_slice(&1025_u32.to_le_bytes());
    doc.table(56, plc(&ends, &[about, vec![0; 22]]));
    // The first picture is in the main stream, and the second one with its entry.
    doc.pictures = blip(&png());
    let mut entry = vec![6; 36];
    entry[28..32].copy_from_slice(&(PICTURES as u32).to_le_bytes());
    entry[33] = 0;
    let settings = options(&[
        (0x0080, 0x1_0000),
        (0x0181, 0x0000_ff00),
        (0x01c0, 0x0000_00ff),
        (0x01cb, 19050),
    ]);
    let picture = options(&[(0x4104, 1), (0x0391, 1), (0x0392, 1)]);
    let shapes = [
        shape(202, 1025, 0xa00, &[settings]),
        shape(75, 1026, 0xa00, &[picture]),
    ];
    doc.table(50, drawings(&[record(2, 6, 0xf007, &entry)], &shapes));
    let special = b1(0x0855, 1);
    doc.para(BODY, 0, &[], &[("A\u{8}B\u{8}", &special)]);
    let spots = [
        spot(1025, [1440, 720, 4320, 2160], 2 << 1 | 2 << 3 | 2 << 5),
        spot(1026, [0, 0, 1440, 1440], 1 << 1 | 1 << 3 | 3 << 5 | 1 << 14),
    ];
    doc.table(40, plc(&[1, 3, 4], &spots));
    let docx = convert(doc);
    let xml = body(&docx);
    has(&xml, "<w:txbxContent>");
    has(&xml, "Inside ");
    assert_eq!(xml.matches("the box").count(), 1, "{xml}");
    has(&xml, "00FF00");
    has(&xml, r#"<a:ln w="19050">"#);
    has(
        &xml,
        r#"<wp:positionH relativeFrom="column"><wp:posOffset>914400</wp:posOffset>"#,
    );
    has(&xml, "<wp:wrapSquare");
    has(&xml, r#"behindDoc="1""#);
    has(
        &xml,
        r#"<wp:positionV relativeFrom="page"><wp:align>top</wp:align>"#,
    );
    has(&xml, r#"r:embed="rIdM0""#);
}

#[test]
fn text_of_a_box_that_is_in_no_shape_is_not_lost() {
    let mut doc = Maker::new();
    doc.para(BODY, 0, &[], &[("Body", &[])]);
    doc.para(BOXES, 0, &[], &[("Adrift", &[])]);
    doc.table(56, plc(&[0, doc.at(BOXES)], &[vec![0; 22]]));
    has(&body(&convert(doc)), "Adrift");
}

#[test]
fn metafiles_and_bitmaps_become_files_of_their_own() {
    use std::io::Write as _;
    // A Windows metafile, packed, with nothing in it but its end.
    let mut metafile = shorts(&[1, 9, 0x300, 12, 0, 0, 3, 0, 0]);
    metafile.extend(shorts(&[3, 0, 0]));
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
    packed.write_all(&metafile).unwrap();
    let packed = packed.finish().unwrap();
    let mut data = vec![7; 16];
    data.extend(longs(&[
        metafile.len() as u32,
        0,
        0,
        1000,
        500,
        914_400,
        457_200,
    ]));
    data.extend(longs(&[packed.len() as u32]));
    data.extend([0, 0xfe]);
    data.extend(packed);
    let metafile = record(0, 0x216, 0xf01b, &data);
    // Two pixels of 24 bits.
    let mut bitmap = longs(&[40, 2, 1, 1 | 24 << 16, 0, 8, 0, 0, 0, 0]);
    bitmap.extend([255, 0, 0, 0, 255, 0, 0, 0]);
    let bitmap = record(0, 0x7a8, 0xf01f, &[&[7; 16][..], &[0xff], &bitmap].concat());
    let mut doc = Maker::new();
    let shapes = [1, 2].map(|n| shape(75, 1024 + n, 0xa00, &[options(&[(0x4104, n)])]));
    doc.table(50, drawings(&[metafile, bitmap], &shapes));
    doc.para(BODY, 0, &[], &[("\u{8}\u{8}", &b1(0x0855, 1))]);
    let spots = [1025, 1026].map(|id| spot(id, [0, 0, 1000, 1000], 0));
    doc.table(40, plc(&[0, 1, 2], &spots));
    let docx = convert(doc);
    body(&docx);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&docx)).unwrap();
    let mut start = |name: &str| {
        let mut out = [0; 4];
        std::io::Read::read_exact(&mut zip.by_name(name).unwrap(), &mut out).unwrap();
        out
    };
    assert_eq!(start("word/media/image0.wmf"), [0xd7, 0xcd, 0xc6, 0x9a]);
    assert_eq!(start("word/media/image1.bmp")[..2], *b"BM");
}

/// A file of Word 6: text of one byte a character, and changes with codes of one byte.
fn word_6(paras: &[(&[u8], &[u8], &[u8])]) -> Vec<u8> {
    let mut main = vec![0; 0x300];
    let mut positions = vec![main.len()];
    for (text, _, _) in paras {
        main.extend(*text);
        positions.push(main.len());
    }
    let length = main.len() - 0x300;
    let set = |main: &mut Vec<u8>, at: usize, value: &[u8]| {
        main[at..at + value.len()].copy_from_slice(value);
    };
    // One page for characters and one for paragraphs, which no list names.
    for (index, is_para) in [(0, false), (1, true)] {
        main.resize(main.len().next_multiple_of(512), 0);
        let page = main.len();
        main.resize(page + 512, 0);
        set(
            &mut main,
            0x18a + index * 2,
            &((page / 512) as u16).to_le_bytes(),
        );
        set(&mut main, 0x18e + index * 2, &[1, 0]);
        let mut free = 510;
        for (index, position) in positions.iter().enumerate() {
            set(
                &mut main,
                page + index * 4,
                &(*position as u32).to_le_bytes(),
            );
        }
        for (index, (_, para, chars)) in paras.iter().enumerate() {
            let entry = if is_para {
                let mut own = [&[0, 0][..], para].concat();
                own.resize(own.len().next_multiple_of(2), 0);
                [&[(own.len() / 2) as u8][..], &own].concat()
            } else {
                [&[chars.len() as u8][..], chars].concat()
            };
            free = (free - entry.len()) & !1;
            set(&mut main, page + free, &entry);
            let place = positions.len() * 4 + index * if is_para { 7 } else { 1 };
            main[page + place] = (free / 2) as u8;
        }
        main[page + 511] = paras.len() as u8;
    }
    // Fonts: a Western and a Cyrillic one.
    let mut fonts = vec![0, 0];
    for (set, name) in [(0, "Times"), (204, "Times Cyr")] {
        let entry = [&[0, 0, 0, set, 0][..], name.as_bytes(), &[0]].concat();
        fonts.push(entry.len() as u8);
        fonts.extend(entry);
    }
    let size = fonts.len() as u16;
    fonts[..2].copy_from_slice(&size.to_le_bytes());
    let at = main.len() as u32;
    set(&mut main, 0x58 + 15 * 8, &longs(&[at, fonts.len() as u32]));
    main.extend(fonts);
    set(&mut main, 0, &shorts(&[0x5dc_u16 as i16 | 0x2000, 0x0065]));
    set(&mut main, 0x18, &longs(&[0x300, 0x300 + length as u32]));
    set(&mut main, 0x34, &longs(&[length as u32]));
    container(&[("WordDocument", &main)])
}

#[test]
fn files_of_word_6_keep_their_formatting_and_code_page() {
    // Bullets that are kept in the paragraph.
    let mut bullet = vec![0; 52];
    bullet[1] = 1;
    bullet[20] = b'*';
    let bullet = [&[13, 11, 12, 52][..], &bullet].concat();
    let mut table = vec![2];
    table.extend(shorts(&[-108, 3000, 6000]));
    table.extend([0; 20]);
    let mut row = vec![24, 1, 25, 1, 190];
    row.extend((table.len() as u16 + 1).to_le_bytes());
    row.extend(table);
    let file = word_6(&[
        (b"Caf\xe9 bold\r", &[5, 1], &[85, 1, 99, 48, 0]),
        (b"\xcf\xf0\xe8\xe2\xe5\xf2\r", &[], &[93, 1, 0]),
        (b"dot\r", &bullet, &[]),
        (b"left\x07", &[24, 1], &[]),
        (b"right\x07", &[24, 1], &[]),
        (b"\x07", &row, &[]),
        (b"end\r", &[], &[]),
    ]);
    let (parts, notes) = super::read(&file).unwrap();
    assert_eq!(notes, Vec::<String>::new());
    let docx = parts.build().unwrap();
    let xml = body(&docx);
    has(&xml, "Caf\u{e9} bold");
    has(&xml, r#"<w:jc w:val="center"/>"#);
    has(&xml, r#"<w:sz w:val="48"/>"#);
    has(&xml, "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}");
    has(&xml, "<w:numPr>");
    assert_eq!(xml.matches("<w:tc>").count(), 2, "{xml}");
    has(
        &part(&docx, "word/numbering.xml"),
        r#"<w:lvlText w:val="*"/>"#,
    );
}

/// The same numbers every time, so that a failure can be looked at.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit.max(1) as u64) as usize
    }
}

#[test]
fn damaged_files_fail_or_open_but_never_crash() {
    let mut doc = Maker::new();
    let blue = [0, 0, 0, 0xff, 0x10, 0x20, 0xf0, 0, 0, 0];
    let row = [cells(&[0, 2000, 4000], &[0x60, 0]), sized(0xd612, &blue)].concat();
    doc.row(&["A", "B"], &row);
    let special = b1(0x0855, 1);
    let link = "x\u{2}\u{8}\u{13} PAGE \u{14}1\u{15}";
    doc.para(
        BODY,
        0,
        &b2(0x460b, 1),
        &[(link, &special), ("b", &b1(0x0835, 1))],
    );
    doc.para(FOOTNOTES, 0, &[], &[("\u{2}n", &special)]);
    doc.table(2, plc(&[6, doc.at(BODY)], &[vec![1, 0]]));
    doc.table(3, plc(&[0, doc.at(FOOTNOTES), doc.at(FOOTNOTES)], &[]));
    let mut lists = shorts(&[1]);
    lists.extend([&longs(&[7, 0])[..], &shorts(&[0x0fff; 9]), &[1, 0]].concat());
    lists.extend(level(1, 0, "\0."));
    doc.table(73, lists);
    doc.table(74, longs(&[1, 7, 0, 0, 0, 0]));
    let settings = options(&[(0x4104, 1)]);
    doc.table(
        50,
        drawings(&[blip(&png())], &[shape(75, 1025, 0xa00, &[settings])]),
    );
    doc.table(40, plc(&[7, 8], &[spot(1025, [0, 0, 900, 900], 0)]));
    let good = doc.build();
    let old = word_6(&[(b"a\x07", &[24, 1], &[85, 1]), (b"b\r", &[5, 1], &[])]);
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let mut opened = 0;
    for round in 0..3000 {
        let mut bytes = if round % 4 == 0 {
            old.clone()
        } else {
            good.clone()
        };
        // Most of the file is empty space, so aim at what is not.
        for _ in 0..=random.below(12) {
            let mut at = random.below(bytes.len());
            for _ in 0..200 {
                if bytes[at] != 0 {
                    break;
                }
                at = random.below(bytes.len());
            }
            bytes[at] = match random.below(3) {
                0 => 0xff,
                1 => 0,
                _ => random.below(256) as u8,
            };
        }
        if round % 50 == 0 {
            bytes.truncate(random.below(bytes.len()));
        }
        let _ = super::plain_text(&bytes);
        let Ok((parts, _)) = super::read(&bytes) else {
            continue;
        };
        let docx = parts.build().unwrap();
        Docx::open(&docx).unwrap_or_else(|e| panic!("round {round}: {e}"));
        let _ = super::super::layout(&docx, "a.docx", crate::render::PageSelection::one(0));
        opened += 1;
    }
    assert!(opened > 1000, "{opened} opened");
}
