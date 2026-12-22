mod hostile;
mod motion;
mod rare;
mod writer;

use serde_json::{Value, json};

use self::writer::*;
use super::{Deck, convert};
use crate::slides::tests::{assert_sound, slide};

const PLAIN_COLORS: [u32; 8] = [
    0xffffff, 0x000000, 0x808080, 0x102030, 0x00cc99, 0x3333cc, 0x0000ff, 0x800080,
];

/// A main master with a title in Arial 44 and text in Georgia 32, with a bullet on its first level
/// and a dash on its second.
fn master() -> Page {
    master_with(Vec::new(), Vec::new())
}

/// The same with more settings for the place of the text, and for the line below the title.
fn master_with(body_client: Vec<Vec<u8>>, line_client: Vec<Vec<u8>>) -> Page {
    // Centered; then the font, size, and color.
    let title = look(0x800, &[1], 0x7_0000, &[0, 0, 44, 0, 0, 0, 0, 3]);
    // A bullet, the space between lines and before them, and where text and bullet start.
    let first = look(
        0x3581,
        &[1, 0x2022, 100, 20, 216, 0],
        0x7_0000,
        &[1, 0, 32, 0, 0, 0, 0, 1],
    );
    let second = look(0x581, &[1, 0x2013, 468, 288], 0x2_0000, &[28, 0]);
    let title_box = Shape::new(1, 0x402, [288, 173, 5_472, 893])
        .with(&[(0x87, 1), (0x1bf, 0x10_0000), (0x1ff, 0x8_0000)])
        .place(0, 1)
        .says(text(0, "Click to edit Master title style", &[]));
    let mut body = Shape::new(1, 0x403, [288, 1_008, 5_472, 3_859])
        .with(&[(0x1bf, 0x10_0000), (0x1ff, 0x8_0000)])
        .place(1, 2)
        .says(text(
            1,
            "Click to edit Master text styles\rSecond level",
            &[],
        ));
    let number = Shape::new(1, 0x404, [4_128, 3_936, 5_472, 4_224])
        .with(&[(0x1bf, 0x10_0000), (0x1ff, 0x8_0000)])
        .place(4, 8)
        .says(vec![
            atom(3999, &longs(&[4])),
            atom(4000, &wide("*")),
            atom(4056, &longs(&[0])),
        ]);
    let footer = Shape::new(1, 0x406, [1_968, 3_936, 3_792, 4_224])
        .with(&[(0x1bf, 0x10_0000), (0x1ff, 0x8_0000)])
        .place(3, 9)
        .says(vec![
            atom(3999, &longs(&[4])),
            atom(4000, &wide("*")),
            atom(4090, &longs(&[0])),
        ]);
    let mut line = Shape::new(20, 0x405, [288, 900, 5_472, 900]).with(&[(0x1c0, 0x800_0004)]);
    body.client.extend(body_client);
    line.client.extend(line_client);
    Page {
        number: 0x8000_0000,
        record: list(
            1016,
            &[
                slide_atom(1, 0, 0, 0),
                master_style(0, &[title]),
                master_style(1, &[first, second]),
                drawing(
                    &[(0x181, 0x800_0000)],
                    &[
                        title_box.write(),
                        body.write(),
                        number.write(),
                        footer.write(),
                        line.write(),
                    ],
                ),
                colors(PLAIN_COLORS),
            ],
        ),
        outline: Vec::new(),
    }
}

fn page(number: u32, arrangement: u32, outline: Vec<Vec<u8>>, shapes: &[Vec<u8>]) -> Page {
    page_with(number, arrangement, outline, shapes, Vec::new())
}

fn page_with(
    number: u32,
    arrangement: u32,
    outline: Vec<Vec<u8>>,
    shapes: &[Vec<u8>],
    extra: Vec<Vec<u8>>,
) -> Page {
    let mut items = vec![
        // Notes pages, if any, have the number of their slide.
        slide_atom(arrangement, 0x8000_0000, number, 7),
        drawing(&[], shapes),
        colors(PLAIN_COLORS),
    ];
    items.extend(extra);
    Page {
        number,
        record: list(1006, &items),
        outline,
    }
}

/// A title and text that follow the master, with their words in the outline.
fn placeholders() -> Vec<Vec<u8>> {
    placeholders_with(Vec::new(), Vec::new())
}

/// The same with more settings for the title and the text.
fn placeholders_with(title_client: Vec<Vec<u8>>, body_client: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut title = Shape::new(1, 0x802, [288, 173, 5_472, 893])
        .flagged(0x20)
        .with(&[(0x301, 0x402)])
        .place(0, 13)
        .says(vec![atom(3998, &longs(&[0]))]);
    let mut body = Shape::new(1, 0x803, [288, 1_008, 5_472, 3_859])
        .flagged(0x20)
        .with(&[(0x301, 0x403)])
        .place(1, 14)
        .says(vec![atom(3998, &longs(&[1]))]);
    title.client.extend(title_client);
    body.client.extend(body_client);
    vec![title.write(), body.write()]
}

fn words(title: &str, body: &str, style: &[u8]) -> Vec<Vec<u8>> {
    let mut out = text(0, title, &[]);
    let mut body = text(1, body, style);
    // Texts of the outline are numbered.
    body[0] = atom_of(3999, 1, &longs(&[1]));
    out.extend(body);
    out
}

fn file(slides: Vec<Page>) -> File {
    File {
        masters: vec![master()],
        slides,
        ..File::default()
    }
}

/// Converts a file, saves the result, and opens that, so every test covers all three.
fn open(file: &File) -> (Deck, Vec<String>) {
    let made = convert(&file.write()).unwrap();
    let deck = Deck::open(&made.deck.save().unwrap()).unwrap();
    assert_sound(&deck);
    // Where the test's shapes are is no mistake of the converter.
    let mut issues = deck.issues(None).unwrap();
    issues.retain(|i| i["kind"] != "overlap" && i["kind"] != "low_contrast");
    assert_eq!(issues, Vec::<Value>::new());
    (deck, made.notes)
}

fn source(deck: &Deck, part: &str) -> String {
    String::from_utf8(deck.package.bytes(part).unwrap().to_vec()).unwrap()
}

#[test]
fn text_keeps_its_levels_and_formatting() {
    // Two paragraphs, the second one level down; then "One" in bold red 40.
    let mut style = longs(&[4]);
    style.extend([0, 0]);
    style.extend(longs(&[0, 4]));
    style.extend([1, 0]);
    style.extend(longs(&[0]));
    style.extend(longs(&[3, 0x6_0001]));
    style.extend([1, 0, 40, 0, 0xff, 0, 0, 0xfe]);
    style.extend(longs(&[5, 0]));
    let (deck, notes) = open(&file(vec![page(
        256,
        1,
        words("Plan", "One\rTwo", &style),
        &placeholders(),
    )]));
    assert_eq!(notes, Vec::<String>::new());
    let read = slide(&deck, 1);
    assert_eq!(read["shapes"][0]["text"], "Plan");
    assert_eq!(
        read["shapes"][1]["paragraphs"],
        json!([{ "text": "One", "level": 1 }, { "text": "Two", "level": 2 }])
    );
    let xml = source(&deck, "ppt/slides/slide1.xml");
    assert!(xml.contains(r#"sz="4000" b="1""#), "{xml}");
    assert!(xml.contains(r#"<a:srgbClr val="FF0000"/>"#), "{xml}");
    // The rest comes from the master, which has the bullets, sizes, and fonts.
    assert!(!xml.contains("buChar"), "{xml}");
    assert_eq!(xml.matches("<a:off").count(), 1, "{xml}");
    let master = source(&deck, "ppt/slideMasters/slideMaster1.xml");
    assert!(master.contains(r#"<a:buChar char="•"/>"#), "{master}");
    assert!(master.contains(r#"<a:buChar char="–"/>"#), "{master}");
    assert!(master.contains(r#"sz="4400""#), "{master}");
    let theme = source(&deck, "ppt/theme/theme1.xml");
    assert!(
        theme.contains(r#"<a:dk2><a:srgbClr val="102030"/></a:dk2>"#),
        "{theme}"
    );
    assert!(
        theme.contains(r#"<a:latin typeface="Georgia"/>"#),
        "{theme}"
    );
}

/// Shapes on an empty slide.
fn shapes(list: &[Vec<u8>]) -> File {
    file(vec![page(256, 16, Vec::new(), list)])
}

#[test]
fn shapes_keep_their_form_and_look() {
    let arrow = Shape::new(13, 0x801, [576, 576, 1_728, 1_152])
        .flagged(0x40)
        .with(&[
            (0x4, 30 << 16),
            (0x147, 10_800),
            (0x148, 5_400),
            (0x181, 0x0033_66ff),
            (0x182, 0x8000),
            (0x1bf, 0x10_0010),
            (0x1c0, 0x800_0005),
            (0x1cb, 25_400),
            (0x1ce, 6),
            (0x1ff, 0x8_0008),
            (0x201, 0x808080),
            (0x205, 38_100),
            (0x206, 0),
            (0x23f, 0x2_0002),
        ]);
    let shade = Shape::new(1, 0x802, [2_000, 576, 3_000, 1_152]).with(&[
        (0x180, 7),
        (0x181, 0x0000ff),
        (0x183, 0xff0000),
        (0x18b, (-90_i32 << 16) as u32),
        (0x18c, 100),
        (0x1bf, 0x10_0010),
    ]);
    let (deck, _) = open(&shapes(&[arrow.write(), shade.write()]));
    let xml = source(&deck, "ppt/slides/slide1.xml");
    for part in [
        r#"<a:xfrm rot="1800000" flipH="1"><a:off x="914400" y="914400"/><a:ext cx="1828800" cy="914400"/>"#,
        r#"<a:prstGeom prst="rightArrow"><a:avLst><a:gd name="adj1" fmla="val 50000"/><a:gd name="adj2" fmla="val 100000"/>"#,
        r#"<a:srgbClr val="FF6633"><a:alpha val="50000"/></a:srgbClr>"#,
        r#"<a:ln w="25400""#,
        r#"<a:schemeClr val="accent2"/></a:solidFill><a:prstDash val="dash"/>"#,
        r#"dist="38100" dir="0""#,
        // Red is the first color, and a focus of 100 puts that at the end.
        r#"<a:gs pos="0"><a:srgbClr val="0000FF"/></a:gs><a:gs pos="100000"><a:srgbClr val="FF0000"/></a:gs></a:gsLst><a:lin ang="0""#,
    ] {
        assert!(xml.contains(part), "{part}\n{xml}");
    }
}

/// A drawn shape, a group of two, and a line that holds on to both of them.
fn some_shapes() -> Vec<Vec<u8>> {
    let triangle = {
        let mut points = vec![3, 0, 3, 0, 8, 0];
        points.extend(longs(&[0, 100, 50, 0, 100, 100]));
        points
    };
    let member = |id: u32, area: [i16; 4]| Shape {
        is_member: true,
        ..Shape::new(3, id, area)
    };
    let free = Shape::new(0, 0x801, [100, 100, 1_000, 1_000])
        .with(&[(0x142, 100), (0x143, 100)])
        .with_list(0x145, triangle);
    let head = Shape::new(0, 0x802, [2_000, 1_000, 4_000, 2_000]).flagged(1);
    let both = group(
        &head,
        &[
            member(0x803, [2_000, 1_000, 2_500, 1_500]).write(),
            member(0x804, [3_500, 1_500, 4_000, 2_000]).write(),
        ],
    );
    let link = Shape::new(32, 0x805, [2_500, 1_250, 3_500, 1_750]).with(&[(0x1d1, 1)]);
    vec![free.write(), both, link.write()]
}

#[test]
fn drawings_groups_and_connectors_stay_editable() {
    let mut slide_one = page(256, 16, Vec::new(), &[]);
    slide_one.record = list(
        1006,
        &[
            slide_atom(16, 0x8000_0000, 0, 7),
            drawing_with(&[], &some_shapes(), &[[0x803, 0x804, 0x805, 4, 0]]),
        ],
    );
    let (deck, _) = open(&file(vec![slide_one]));
    let xml = source(&deck, "ppt/slides/slide1.xml");
    for part in [
        r#"<a:path w="100" h="100">"#,
        r#"<a:moveTo><a:pt x="0" y="100"/></a:moveTo><a:lnTo><a:pt x="50" y="0"/></a:lnTo>"#,
        "<p:grpSp>",
        r#"<a:chOff x="3175000" y="1587500"/>"#,
        r#"<a:tailEnd type="triangle""#,
    ] {
        assert!(xml.contains(part), "{part}\n{xml}");
    }
    let read = slide(&deck, 1);
    assert_eq!(read["shapes"][2]["group"], "3");
    assert!(
        xml.contains(r#"<a:stCxn id="4" idx="4"/><a:endCxn id="5" idx="0"/>"#),
        "{xml}"
    );
}

const DOT: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0,
    1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49, 0x44, 0x41, 0x54,
    0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0, 5, 0, 1, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0, 0,
    0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn pictures() -> Vec<Vec<u8>> {
    let mut png = vec![1; 16];
    png.push(0xff);
    png.extend(DOT);
    // A bitmap without its file header: two by one, 24 bits.
    let mut bitmap = vec![2; 16];
    bitmap.push(0xff);
    bitmap.extend(longs(&[40, 2, 1, 24 << 16 | 1, 0, 0, 0, 0, 0, 0]));
    bitmap.extend([0, 0, 255, 0, 255, 0, 0, 0]);
    vec![
        atom_of(0xf01e, 0x6e0, &png),
        atom_of(0xf01f, 0x7a8, &bitmap),
    ]
}

fn picture(id: u32, number: u32) -> Vec<u8> {
    Shape::new(75, id, [100, 100, 700, 700])
        .with(&[(0x102, 0x4000), (0x4104, number)])
        .write()
}

#[test]
fn pictures_come_along() {
    let mut made = shapes(&[picture(0x801, 1), picture(0x802, 2), picture(0x803, 1)]);
    made.pictures = pictures();
    let (deck, notes) = open(&made);
    assert_eq!(notes, Vec::<String>::new());
    assert_eq!(*deck.package.bytes("ppt/media/image1.png").unwrap(), *DOT);
    // The same picture is stored once.
    let media = deck.package.part_names();
    assert_eq!(
        media.iter().filter(|n| n.starts_with("ppt/media/")).count(),
        2
    );
    let xml = source(&deck, "ppt/slides/slide1.xml");
    assert_eq!(xml.matches("<p:pic>").count(), 3);
    assert!(xml.contains(r#"<a:srcRect l="25000""#), "{xml}");
}

/// A click that does an action, for text or a shape.
fn click(link: u32, action: u8, jump: u8, kind: u8) -> Vec<u8> {
    let mut data = longs(&[0, link]);
    data.extend([action, 0, jump, 0, kind, 0, 0, 0]);
    list(4082, &[atom(4083, &data)])
}

#[test]
fn links_lead_to_pages_and_slides() {
    let link = |number: u32, target: &str, place: &str| {
        list(
            4055,
            &[
                atom(4051, &longs(&[number])),
                string(1, target),
                string(3, place),
            ],
        )
    };
    let mut linked = text(4, "Visit us", &[]);
    linked.push(click(1, 4, 0, 8));
    linked.push(atom(4063, &longs(&[0, 5])));
    let shown = Shape::new(202, 0x801, [100, 100, 2_000, 700]).says(linked);
    let next = Shape::new(1, 0x802, [100, 1_000, 700, 1_300]).holds(click(0, 3, 1, 0xff));
    let there = Shape::new(1, 0x803, [100, 2_000, 700, 2_300]).holds(click(2, 4, 0, 7));
    let mut made = file(vec![
        page(
            256,
            16,
            Vec::new(),
            &[shown.write(), next.write(), there.write()],
        ),
        page(300, 1, words("End", "That is all", &[]), &placeholders()),
    ]);
    made.extra.push(list(
        1033,
        &[
            atom(1034, &longs(&[3])),
            link(1, "https://example.com/a?b=1&c=2", ""),
            link(2, "", "300,2,End"),
        ],
    ));
    let (deck, _) = open(&made);
    let xml = source(&deck, "ppt/slides/slide1.xml");
    assert!(
        xml.contains("ppaction://hlinkshowjump?jump=nextslide"),
        "{xml}"
    );
    assert!(xml.contains("ppaction://hlinksldjump"), "{xml}");
    assert!(xml.contains("<a:t>Visit</a:t>"), "{xml}");
    let targets: Vec<String> = deck
        .package
        .rels("ppt/slides/slide1.xml")
        .into_iter()
        .map(|r| r.target)
        .collect();
    assert!(
        targets.contains(&"https://example.com/a?b=1&c=2".to_owned()),
        "{targets:?}"
    );
    assert!(
        targets.contains(&"ppt/slides/slide2.xml".to_owned()),
        "{targets:?}"
    );
}

fn some_table() -> Vec<u8> {
    let cell = |id: u32, area: [i16; 4], words: &str| {
        Shape {
            is_member: true,
            ..Shape::new(1, id, area)
        }
        .with(&[(0x181, 0x800_0004), (0x1bf, 0x10_0010), (0x1ff, 0x8_0000)])
        .says(text(4, words, &[]))
        .write()
    };
    let line = Shape {
        is_member: true,
        ..Shape::new(20, 0x810, [1_000, 1_000, 3_000, 1_000])
    }
    .with(&[(0x1c0, 0x0000ff), (0x1cb, 12_700), (0x1ff, 0x8_0008)]);
    let head = Shape::new(0, 0x801, [1_000, 1_000, 3_000, 2_000])
        .flagged(1)
        .with(&[(0x39f, 1)]);
    group(
        &head,
        &[
            cell(0x802, [1_000, 1_000, 3_000, 1_400], "Costs"),
            cell(0x803, [1_000, 1_400, 1_800, 2_000], "Rent"),
            cell(0x804, [1_800, 1_400, 3_000, 2_000], "10"),
            line.write(),
        ],
    )
}

#[test]
fn a_grid_of_boxes_becomes_a_table() {
    let (deck, notes) = open(&shapes(&[some_table()]));
    assert_eq!(notes, Vec::<String>::new());
    let read = slide(&deck, 1);
    assert_eq!(
        read["shapes"][0]["rows"],
        json!([["Costs", null], ["Rent", "10"]])
    );
    let xml = source(&deck, "ppt/slides/slide1.xml");
    for part in [
        r#"<a:gridCol w="1270000"/><a:gridCol w="1905000"/>"#,
        r#"gridSpan="2""#,
        r#"<a:lnT w="12700""#,
    ] {
        assert!(xml.contains(part), "{part}\n{xml}");
    }
}

/// Two slides with everything around them, and one with a shape of every sort.
fn everything() -> File {
    let mut transition = longs(&[2_500, 0]);
    transition.extend([1, 10, 0x05, 0x04, 1, 0, 0, 0]);
    let comment = |index: u32, words: &str| {
        let mut data = longs(&[index]);
        data.extend(shorts(&[2003, 4, 0, 9, 14, 5, 6, 0]));
        data.extend(longs(&[100, 200]));
        list(
            0x2ee0,
            &[
                string(0, "Reviewer"),
                string(1, words),
                string(2, "R"),
                atom(0x2ee1, &data),
            ],
        )
    };
    let footers = {
        let mut on = shorts(&[0]);
        on.extend(0x28_u16.to_le_bytes());
        list(4057, &[atom(4058, &on), string(2, "For the board")])
    };
    let first = page_with(
        256,
        1,
        words("Plan", "One", &[]),
        &placeholders(),
        vec![
            atom(1017, &transition),
            footers,
            extension(
                "___PPT10",
                &[
                    comment(1, "Check this"),
                    comment(2, "And <this>"),
                    motion::fades(0x803, 0, 3),
                    motion::builds(0x803),
                ],
            ),
        ],
    );
    let moving = placeholders_with(
        vec![motion::info([0x10, 1], 1, [1, 12, 0, 1], 0)],
        vec![motion::info([0x4000, 1], 2, [2, 2, 1, 3], 1)],
    );
    let second = page(257, 1, words("End", "Two", &[]), &moving);
    let said = Shape::new(1, 0x901, [432, 2_736, 3_888, 5_328])
        .place(1, 12)
        .says(text(2, "Say hello\rand bye", &[]));
    let mut made = file(vec![first, second]);
    made.notes = vec![Page {
        number: 257,
        record: list(
            1008,
            &[
                record(1, 0, 1009, &longs(&[257, 7])),
                drawing(&[], &[said.write()]),
                colors(PLAIN_COLORS),
            ],
        ),
        outline: Vec::new(),
    }];
    made.first_number = 5;
    made.extra = vec![motion::sounds()];
    made.extra.push(list(
        0x410,
        &[list(
            0x411,
            &[string(0, "Short"), atom(0x412, &longs(&[257, 99]))],
        )],
    ));
    let title = {
        let text = b"Yearly plan\0";
        // One section with one text property.
        let mut out = vec![0xfe, 0xff, 0, 0];
        out.extend([0; 20]);
        out.extend(longs(&[1]));
        out.extend([0; 16]);
        out.extend(longs(&[48]));
        out.extend(longs(&[
            8 + 8 + 8 + text.len() as u32,
            1,
            2,
            16,
            30,
            text.len() as u32,
        ]));
        out.extend(text);
        out
    };
    made.streams.push(("/\u{5}SummaryInformation", title));
    made.pictures = pictures();
    let mut linked = text(4, "Visit us", &[]);
    linked.push(click(1, 4, 0, 8));
    linked.push(atom(4063, &longs(&[0, 5])));
    let mut sorts = some_shapes();
    sorts.push(some_table());
    sorts.push(picture(0x821, 1));
    sorts.push(picture(0x822, 2));
    sorts.push(
        Shape::new(202, 0x823, [100, 100, 2_000, 700])
            .says(linked)
            .write(),
    );
    let art = Shape::new(136, 0x824, [100, 100, 2_000, 700]).with_list(0xc0, wide("Sale\0"));
    sorts.push(art.write());
    made.slides.push(page(258, 16, Vec::new(), &sorts));
    made
}

/// The same file for the tests of the tools and the app.
const SAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/deck.ppt");

#[test]
#[ignore = "writes tests/fixtures/deck.ppt again after a change to everything()"]
fn writes_the_sample() {
    std::fs::write(SAMPLE, everything().write()).unwrap();
}

#[test]
fn the_sample_is_up_to_date() {
    let sample = convert(&std::fs::read(SAMPLE).unwrap()).unwrap().deck;
    let (deck, _) = open(&everything());
    let slides = |deck: &Deck| -> Vec<Value> { (1..=3).map(|n| slide(deck, n)).collect() };
    assert_eq!(slides(&sample), slides(&deck));
}

#[test]
fn the_show_comments_and_notes_come_along() {
    let made = everything();
    let (deck, notes) = open(&made);
    assert_eq!(notes, Vec::<String>::new());

    let xml = source(&deck, "ppt/slides/slide1.xml");
    let transition = r#"<p:transition spd="med" advTm="2500"><p:wipe dir="u"/></p:transition>"#;
    assert!(xml.contains(transition), "{xml}");
    let read = deck.motion("ppt/slides/slide1.xml").unwrap().transition;
    let read = read.unwrap();
    assert_eq!((read.name.as_str(), read.after), ("wipe", Some(2.5)));
    assert!(xml.contains(r#" show="0""#), "{xml}");
    assert!(xml.contains("For the board"), "{xml}");
    assert!(xml.contains(r#"type="slidenum"><a:t>5</a:t>"#), "{xml}");
    let comments = source(&deck, "ppt/comments/comment1.xml");
    assert!(
        comments.contains(r#"dt="2003-04-09T14:05:06.000" idx="1""#),
        "{comments}"
    );
    assert!(comments.contains("And &lt;this&gt;"), "{comments}");
    assert_eq!(slide(&deck, 2)["notes"], "Say hello\nand bye");
    let main = source(&deck, "ppt/presentation.xml");
    assert!(main.contains(r#"firstSlideNum="5""#), "{main}");
    assert!(
        main.contains(r#"<p:custShow name="Short" id="0"><p:sldLst><p:sld r:id="#),
        "{main}"
    );
    let core = source(&deck, "docProps/core.xml");
    assert!(core.contains("<dc:title>Yearly plan</dc:title>"), "{core}");
}

#[test]
fn what_stays_behind_is_named() {
    let mut made = file(vec![page(
        256,
        1,
        words("Plan", "One", &[]),
        &placeholders(),
    )]);
    made.macros = true;
    let (_, notes) = open(&made);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("acros"), "{notes:?}");
}

#[test]
fn files_that_cannot_be_read_say_why() {
    let fails = |bytes: &[u8]| convert(bytes).err().unwrap();
    let mut locked = file(vec![page(256, 16, Vec::new(), &[])]);
    locked.is_encrypted = true;
    assert!(fails(&locked.write()).contains("password"));
    let mut container = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
    container.create_stream("/PP40").unwrap();
    let old = container.into_inner().into_inner();
    assert!(fails(&old).contains("PowerPoint 95"));
    assert!(fails(&old[..600]).contains("damaged"));
    let empty = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
    assert!(fails(&empty.into_inner().into_inner()).contains("not a PowerPoint file"));
}

#[test]
fn a_converted_deck_can_be_edited() {
    let made = file(vec![page(
        256,
        1,
        words("Plan", "One", &[]),
        &placeholders(),
    )]);
    let mut deck = convert(&made.write()).unwrap().deck;
    let operations = json!([
        { "op": "set_text", "slide": 1, "shape": "2", "text": "New plan" },
        { "op": "add_slide", "layout": "Two Content", "title": "More" },
        { "op": "duplicate_slide", "slide": 1, "position": 3 },
        { "op": "copy_slides", "from_file": "other.ppt", "all": true },
    ]);
    let files = [("other.ppt".to_owned(), everything().write())].into();
    deck.edit(operations.as_array().unwrap(), &files).unwrap();
    let deck = Deck::open(&deck.save().unwrap()).unwrap();
    assert_sound(&deck);
    assert_eq!(slide(&deck, 1)["shapes"][0]["text"], "New plan");
    assert_eq!(slide(&deck, 2)["layout"], "Two Content");
    assert_eq!(slide(&deck, 3)["shapes"][0]["text"], "New plan");
    assert_eq!(slide(&deck, 5)["notes"], "Say hello\nand bye");
}
