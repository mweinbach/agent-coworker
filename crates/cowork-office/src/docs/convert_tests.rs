use std::io::{Cursor, Write};

use super::super::layout::{Cache, Options, lay_out};
use super::super::read;
use super::*;
use crate::html::{Align, Block, Inline, Kind, Paragraph};

const RTF: &str = r#"{\rtf1\ansi\ansicpg1252\paperw11906\paperh16838\margl1440\margr1440
{\fonttbl{\f0\fswiss Arial;}{\f1 Times-Bold;}}{\colortbl;\red192\green0\blue0;\red255\green255\blue0;}
{\stylesheet{\s0 Normal;}{\s1\b heading 1;}}{\info{\title Hidden title}}{\header Hidden header}
\pard\s1\b\fs36 Plan\par
\pard\plain\qc\f0\fs22 Some {\b bold} {\i\cf1 red} {\field{\*\fldinst{HYPERLINK "https://example.com/a"}}{\fldrslt link}} Caf\'e9 \u8364?5{\footnote A note}\par
\pard\ls1\ilvl0{\listtext\'95\tab}Dot\par
\pard\ls2\ilvl0{\listtext 3.\tab}Three\par
\ls2\ilvl0{\listtext 4.\tab}Four\par
\pard{\pntext a)\tab}{\*\pn\pnlvlbody}Old list\par
\trowd\trhdr\clbrdrt\brdrs\cellx2000\clcbpat2\cellx4000\pard\intbl City\cell Rooms\cell\row
\trowd\clvmgf\cellx2000\cellx4000\pard\intbl Tall\cell One\cell\row
\trowd\clvmrg\cellx2000\cellx4000\pard\intbl\cell Two\cell\row
\trowd\cellx4000\pard\intbl Wide\cell\row
\pard\page After {\v secret}\par}"#;

fn paragraphs(blocks: &[Block]) -> Vec<&Paragraph> {
    let mut found = Vec::new();
    for block in blocks {
        if let Block::Paragraph(p) = block {
            found.push(p);
        }
    }
    found
}

fn text(p: &Paragraph) -> String {
    let of = |i: &Inline| match i {
        Inline::Text(s) => s.text.clone(),
        Inline::Picture(_) => "[picture]".into(),
    };
    p.inlines.iter().map(of).collect()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![128; (width * height) as usize])
        .unwrap();
    writer.finish().unwrap();
    out
}

fn converted(bytes: &[u8]) -> Docx {
    let made = to_docx(bytes).expect("a known format").unwrap();
    Docx::open(&made.bytes).unwrap()
}

fn odt_file(content: &str, styles: &str, picture: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let kind = b"application/vnd.oasis.opendocument.text".as_slice();
    for (name, bytes) in [
        ("mimetype", kind),
        ("content.xml", content.as_bytes()),
        ("styles.xml", styles.as_bytes()),
        ("Pictures/a.png", picture),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const NAMES: &str =
    r#"xmlns:o="o" xmlns:s="s" xmlns:t="t" xmlns:b="b" xmlns:f="f" xmlns:d="d" xmlns:x="x""#;

fn odt_content(body: &str) -> String {
    format!(
        r##"<o:document-content {NAMES}><o:automatic-styles>
<s:style s:name="P1" s:family="paragraph" s:parent-style-name="Standard"><s:paragraph-properties f:text-align="center" f:break-before="page"/></s:style>
<s:style s:name="T1" s:family="text"><s:text-properties f:font-weight="bold" f:color="#c00000" f:font-size="50%"/></s:style>
<s:style s:name="T2" s:family="text"><s:text-properties t:display="none"/></s:style>
<s:style s:name="C1" s:family="table-cell"><s:table-cell-properties f:border="0.5pt solid #000000" f:background-color="#ffff00"/></s:style>
<s:style s:name="W1" s:family="table-column"><s:table-column-properties s:column-width="2in"/></s:style>
<t:list-style s:name="L1"><t:list-level-style-number t:level="1" s:num-format="1" t:start-value="3"/><t:list-level-style-bullet t:level="2"/></t:list-style>
</o:automatic-styles><o:body><o:text>{body}</o:text></o:body></o:document-content>"##
    )
}

fn odt_styles() -> String {
    format!(
        r#"<o:document-styles {NAMES}><o:styles><s:default-style s:family="paragraph"><s:text-properties f:font-size="10pt" s:font-name="Arial"/></s:default-style>
<s:style s:name="Standard" s:family="paragraph"/><s:style s:name="Quotations" s:family="paragraph"/></o:styles>
<o:automatic-styles><s:page-layout s:name="pm"><s:page-layout-properties f:page-width="21cm" f:page-height="29.7cm" f:margin="2cm"/></s:page-layout></o:automatic-styles>
<o:master-styles><s:master-page s:name="Standard" s:page-layout-name="pm"/></o:master-styles></o:document-styles>"#
    )
}

const ODT_BODY: &str = r#"<t:tracked-changes><t:p>gone</t:p></t:tracked-changes><t:h t:outline-level="2">Head</t:h>
<t:p t:style-name="P1">Some  <t:span t:style-name="T1">bold</t:span><t:s t:c="2"/><t:a x:href="https://example.com/a">link</t:a><t:span t:style-name="T2">secret</t:span><o:annotation><t:p>remark</t:p></o:annotation><t:note><t:note-citation>1</t:note-citation><t:note-body><t:p>A note</t:p></t:note-body></t:note></t:p>
<t:p t:style-name="Quotations">Said</t:p>
<t:list t:style-name="L1"><t:list-item><t:p>Three</t:p><t:list><t:list-item><t:p>Inner</t:p></t:list-item></t:list></t:list-item><t:list-item><t:p>Four</t:p></t:list-item></t:list>
<b:table><b:table-column b:style-name="W1" b:number-columns-repeated="2"/><b:table-header-rows><b:table-row><b:table-cell b:style-name="C1" b:number-columns-spanned="2"><t:p>Wide</t:p></b:table-cell><b:covered-table-cell/></b:table-row></b:table-header-rows><b:table-row><b:table-cell><t:p>x</t:p></b:table-cell><b:table-cell><t:p>y</t:p></b:table-cell></b:table-row></b:table>
<t:p><d:frame f:width="1in"><d:image x:href="Pictures/a.png"/><d:desc>Logo</d:desc></d:frame><d:frame><d:image x:href="https://example.com/b.png"/></d:frame></t:p>"#;

#[test]
fn rich_text_keeps_its_basic_formatting() {
    let source = rtf::read(RTF.as_bytes());
    assert_eq!(source.page.width, Some(595.3));
    let found = paragraphs(&source.content.blocks);
    let all: Vec<String> = found.iter().map(|p| text(p)).collect();
    assert_eq!(
        all,
        [
            "Plan",
            "Some bold red link Caf\u{e9} \u{20ac}5 [A note]",
            "Dot",
            "Three",
            "Four",
            "Old list",
            "After "
        ]
    );
    assert_eq!(found[0].kind, Kind::Heading(1));
    assert_eq!(found[1].align, Some(Align::Center));
    assert!(found[6].page_break);
    let span = |name: &str| {
        let mut spans = found[1].inlines.iter().filter_map(|i| match i {
            Inline::Text(s) => Some(s),
            Inline::Picture(_) => None,
        });
        spans.find(|s| s.text == name).unwrap()
    };
    assert!(span("bold").look.bold && !span("red").look.bold);
    assert_eq!(span("red").look.color, Some([192, 0, 0]));
    assert_eq!(span("bold").look.font.as_deref(), Some("Arial"));
    assert_eq!(span("bold").look.size, Some(11.0));
    assert_eq!(span("link").link.as_deref(), Some("https://example.com/a"));
    let marks = found[2..6].iter().map(|p| p.list.unwrap());
    let ordered: Vec<_> = marks.map(|m| (m.ordered, m.start)).collect();
    assert_eq!(
        ordered,
        [(false, None), (true, Some(3)), (true, None), (true, None)]
    );

    let table = source.content.blocks.iter().find_map(|b| match b {
        Block::Table(t) => Some(t),
        _ => None,
    });
    let table = table.unwrap();
    let shape: Vec<Vec<(usize, usize)>> = (table.rows.iter())
        .map(|r| r.iter().map(|c| (c.columns, c.rows)).collect())
        .collect();
    assert_eq!(
        shape,
        [
            vec![(1, 1), (1, 1)],
            vec![(1, 2), (1, 1)],
            vec![(1, 1)],
            vec![(2, 1)]
        ]
    );
    assert_eq!(table.rows[0][1].fill, Some([255, 255, 0]));
    assert_eq!(table.widths, [100.0, 100.0]);
    assert!(table.has_borders && table.header_rows == 1);
}

#[test]
fn rich_text_brings_its_pictures() {
    let hex: String = png(4, 2).iter().map(|b| format!("{b:02x}")).collect();
    let source = [
        r"{\rtf1 A{\*\shppict{\pict\pngblip\picwgoal1440\pichgoal720 ",
        &hex,
        r"}}{\nonshppict{\pict\wmetafile8 00}}{\pict\wmetafile8 0011}B\par}",
    ]
    .concat();
    let read = rtf::read(source.as_bytes()).content;
    assert_eq!(read.skipped_pictures, 1);
    let notes = to_docx(source.as_bytes()).unwrap().unwrap().notes;
    assert!(notes[0].starts_with("1 picture is left out"));
    assert_eq!(text(paragraphs(&read.blocks)[0]), "A[picture]B");
    let docx = converted(source.as_bytes());
    let rels = docx.package.rels_of(&docx.main);
    assert_eq!(rels.iter().filter(|r| r.kind == "image").count(), 1);
}

#[test]
fn open_document_text_keeps_its_basic_formatting() {
    let bytes = odt_file(&odt_content(ODT_BODY), &odt_styles(), &png(4, 2));
    let source = odt::read(&bytes).unwrap().unwrap();
    assert!((source.page.width.unwrap() - 595.3).abs() < 0.1);
    assert!((source.page.margin_left.unwrap() - 56.7).abs() < 0.1);
    assert_eq!(source.content.skipped_pictures, 1, "nothing is fetched");
    let found = paragraphs(&source.content.blocks);
    let all: Vec<String> = found.iter().map(|p| text(p)).collect();
    assert_eq!(
        all,
        [
            "Head",
            "Some bold  link [A note]",
            "Said",
            "Three",
            "Inner",
            "Four",
            "[picture]"
        ]
    );
    assert_eq!(found[0].kind, Kind::Heading(2));
    assert_eq!(found[2].kind, Kind::Quote);
    assert!(found[1].page_break && found[1].align == Some(Align::Center));
    let Inline::Text(bold) = &found[1].inlines[1] else {
        panic!("no text");
    };
    assert!(bold.look.bold);
    assert_eq!(bold.look.size, Some(5.0), "half of the default size");
    assert_eq!(bold.look.font.as_deref(), Some("Arial"));
    let marks = found[3..6].iter().map(|p| p.list.unwrap());
    let marks: Vec<_> = marks.map(|m| (m.level, m.ordered, m.start)).collect();
    assert_eq!(
        marks,
        [(0, true, Some(3)), (1, false, None), (0, true, None)]
    );

    let docx = converted(&bytes);
    let rels = docx.package.rels_of(&docx.main);
    assert!(rels.iter().any(|r| r.target == "https://example.com/a"));
    let all = read::to_markdown(&docx);
    for part in ["## Head", "bold", "Wide", "Logo"] {
        assert!(all.contains(part), "{part} is missing:\n{all}");
    }
    for part in ["secret", "remark", "gone"] {
        assert!(!all.contains(part), "{part} shows:\n{all}");
    }
}

#[test]
fn converted_documents_can_be_drawn() {
    let odt = odt_file(&odt_content(ODT_BODY), &odt_styles(), &png(4, 2));
    for bytes in [RTF.as_bytes(), &odt, br"{\rtf1}", br"{\rtf1"] {
        let docx = converted(bytes);
        let laid_out = lay_out(&docx, Options::default(), &mut Cache::default()).unwrap();
        assert!(laid_out.total >= 1);
    }
    let fonts = br"{\rtf1{\fonttbl{\f0 Georgia;}{\f1 Arial;}}{\f1 a} \f0 longer\par}";
    let source = rtf::read(fonts);
    assert_eq!(
        main_font(&source.content.blocks).as_deref(),
        Some("Georgia")
    );
    assert!(to_docx(b"plain").is_none());
    assert!(to_docx(b"PK\x03\x04").is_none());
    let made = to_docx(br"{\rtf1 x}").unwrap().unwrap();
    assert!(
        to_docx(&made.bytes).is_none(),
        "a Word file is not converted"
    );
}

#[test]
fn a_document_that_is_too_long_is_not_cut_short() {
    let source = format!(r"{{\rtf1 {}", r"{\b a}{\i b}".repeat(150_000));
    let error = to_docx(source.as_bytes()).unwrap().unwrap_err();
    assert!(error.contains("too long"), "{error}");
}

#[test]
fn damaged_and_hostile_files_do_no_harm() {
    for end in 0..RTF.len() {
        rtf::read(&RTF.as_bytes()[..end]);
    }
    let mut seed = 7_u64;
    for _ in 0..200 {
        let mut bytes = RTF.as_bytes().to_vec();
        for _ in 0..12 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let at = (seed >> 33) as usize % bytes.len();
            let from = (seed >> 13) as usize % bytes.len();
            bytes[at] = bytes[from];
        }
        if let Some(Ok(made)) = to_docx(&bytes) {
            Docx::open(&made.bytes).unwrap();
        }
    }
    let row = r"\trowd\cellx-99999999999999999999\cellx99999999999\intbl a\cell b\cell\row ";
    for source in [
        "{".repeat(200_000),
        row.repeat(3_000),
        r"\par".repeat(200_000),
        r"{\b a}{\i b}".repeat(100_000),
        r"\ls1{\listtext 9223372036854775807.}a\par ".repeat(2_000),
        r"\bin99999999999 ".into(),
    ] {
        let start = std::time::Instant::now();
        drop(to_docx(format!(r"{{\rtf1 {source}").as_bytes()).unwrap());
        let spent = start.elapsed();
        assert!(spent.as_secs() < 60, "{spent:?}");
    }
    let deep = "<t:section>".repeat(100_000) + &"</t:section>".repeat(100_000);
    let wide = r#"<b:table><b:table-row><b:table-cell b:number-columns-repeated="99999999" b:number-rows-spanned="99999999"/></b:table-row></b:table>"#;
    for body in [deep, wide.repeat(500), "<t:p>".into()] {
        let bytes = odt_file(&odt_content(&body), "", b"");
        drop(to_docx(&bytes).unwrap());
    }
}
