use super::super::zip_guard::read_zip_bytes;
use super::*;

fn package(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, data) in entries {
        writer
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn part(bytes: &[u8], name: &str) -> String {
    read_zip_text(&mut open_bounded_zip(bytes).unwrap(), name).unwrap()
}

fn docx(contents: &str) -> Vec<u8> {
    let xml = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="rel"><w:body>{contents}</w:body></w:document>"#
    );
    package(&[
        ("word/document.xml", &xml),
        ("word/media/sample.png", "binary-image"),
        ("word/_rels/document.xml.rels", "<Relationships/>"),
    ])
}

fn replace(id: &str, text: &str) -> OfficeChange {
    OfficeChange {
        id: id.to_owned(),
        text: Some(text.to_owned()),
        ..Default::default()
    }
}

#[test]
fn docx_edits_keep_run_formatting_links_images_and_table_structure() {
    let input = docx(
        r#"<w:p><w:pPr><w:pStyle w:val="Title"/><w:jc w:val="center"/></w:pPr><w:r><w:t>See </w:t></w:r><w:hyperlink r:id="rId7"><w:r><w:rPr><w:b/><w:color w:val="E24547"/></w:rPr><w:t>link</w:t></w:r></w:hyperlink><w:r><w:t> now.</w:t></w:r></w:p><w:p><w:r><w:drawing><image r:id="rId5"/></w:drawing></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>X</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
    );
    let old = read_office(&input, "word").unwrap().blocks;
    assert_eq!(old.len(), 3);
    assert_eq!(old[0].style.as_deref(), Some("Title"));
    assert_eq!(
        old[0].ranges,
        vec![OfficeRange {
            start: 4,
            end: 8,
            bold: Some(true),
            ..Default::default()
        }]
    );
    assert_eq!(old[1].text, "");
    assert_eq!(old[2].label, "Table 1 · Cell 1,1");
    let changes = [
        OfficeChange {
            style: Some("Heading2".into()),
            ..replace("w0-0", "Please see link now.")
        },
        replace("w0-1", "Caption"),
        replace("w0-2", " Café & <tea>\t🚲 "),
    ];
    let out = edit_office(&input, "word", &changes, None).unwrap();
    let blocks = read_office(&out, "word").unwrap().blocks;
    assert_eq!(blocks[0].style.as_deref(), Some("Heading2"));
    assert_eq!(blocks[0].text, "Please see link now.");
    assert_eq!(blocks[0].ranges[0].start, 11);
    assert_eq!(blocks[0].ranges[0].end, 15);
    assert_eq!(blocks[1].text, "Caption");
    assert_eq!(blocks[2].text, " Café & <tea>\t🚲 ");
    let xml = part(&out, "word/document.xml");
    assert!(xml.contains(r#"<w:jc w:val="center"/>"#));
    assert!(xml.contains(r#"<w:hyperlink r:id="rId7"><w:r><w:rPr><w:b/><w:color w:val="E24547"/></w:rPr><w:t>link</w:t></w:r></w:hyperlink>"#));
    assert!(xml.contains(r#"<w:drawing><image r:id="rId5"/></w:drawing>"#));
    for name in ["word/media/sample.png", "word/_rels/document.xml.rels"] {
        assert_eq!(
            read_zip_bytes(&mut open_bounded_zip(&input).unwrap(), name).unwrap(),
            read_zip_bytes(&mut open_bounded_zip(&out).unwrap(), name).unwrap()
        );
    }
}

#[test]
fn blank_document_and_empty_paragraph_accept_multiline_content() {
    for input in [
        docx(""),
        docx("<w:sectPr><w:pgSz w:w='6000'/></w:sectPr>"),
        docx("<w:p/>"),
        package(&[(
            "word/document.xml",
            r#"<b:document xmlns:b="ns"><b:body/></b:document>"#,
        )]),
    ] {
        let first = read_office(&input, "word").unwrap();
        assert_eq!(first.blocks[0].id, "w0-0");
        let replacement = OfficeChange {
            bold: Some(true),
            ..replace("w0-0", "First\n\nLast")
        };
        let out = edit_office(&input, "word", &[replacement], None).unwrap();
        let blocks = read_office(&out, "word").unwrap().blocks;
        assert_eq!(
            blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
            ["First", "", "Last"]
        );
        assert!(blocks.iter().all(|b| b.bold));
        if part(&input, "word/document.xml").contains("pgSz") {
            assert_eq!(part(&out, "word/document.xml").matches("pgSz").count(), 1);
        }
    }
}

#[test]
fn utf8_style_offsets_use_updated_text_and_override_whole_block_marks() {
    let input = docx(
        r#"<w:p><w:r><w:rPr><w:rFonts w:ascii="Arial"/><w:b/><w:color w:val="FF0000"/></w:rPr><w:t>old</w:t></w:r></w:p>"#,
    );
    let change = OfficeChange {
        bold: Some(false),
        italic: Some(true),
        ranges: vec![OfficeRange {
            start: 2,
            end: 6,
            bold: Some(true),
            italic: Some(false),
            underline: Some(true),
        }],
        ..replace("w0-0", "é🚲 wow")
    };
    let out = edit_office(&input, "word", std::slice::from_ref(&change), None).unwrap();
    let result = read_office(&out, "word").unwrap().blocks.remove(0);
    assert_eq!(result.text, "é🚲 wow");
    assert!(result.italic && !result.bold && !result.underline);
    assert_eq!(result.ranges, change.ranges);
    assert_eq!(part(&out, "word/document.xml").matches("Arial").count(), 3);
    let mut invalid = change.clone();
    invalid.ranges[0].start = 1;
    assert!(edit_office(&input, "word", &[invalid], None).is_err());
    let mut overlapping = change.clone();
    overlapping.ranges.push(change.ranges[0]);
    assert!(edit_office(&input, "word", &[overlapping], None).is_err());
}

#[test]
fn unknown_blocks_invalid_changes_and_signed_files_are_rejected() {
    let input = docx(
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><w:t>OK</w:t></w:r></w:p>"#,
    );
    assert_eq!(read_office(&input, "word").unwrap().blocks.len(), 1);
    let ch = replace("w0-1", "Updated");
    for changes in [
        vec![replace("w0-0", "field")],
        vec![replace("w0-1", "bad\0xml")],
        vec![ch.clone(), ch.clone()],
        vec![OfficeChange {
            style: Some("<invalid/>".into()),
            ..ch.clone()
        }],
    ] {
        assert!(edit_office(&input, "word", &changes, None).is_err());
    }
    assert_eq!(edit_office(&input, "word", &[], None).unwrap(), input);
    assert!(edit_office(&input, "word", &[], Some(&[])).is_err());
    assert!(read_office(&input, "slides").is_err());
    assert!(read_office(b"bogus", "word").is_err());
    let signed = package(&[
        ("word/document.xml", &part(&input, "word/document.xml")),
        ("_xmlsignatures/sig1.xml", "<signature/>"),
    ]);
    assert!(edit_office(&signed, "word", &[ch], None).is_err());
}

fn deck() -> Vec<u8> {
    let first = r#"<p:sld xmlns:p="ppt" xmlns:a="drawing"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr name="Heading 1"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="100" y="100"/><a:ext cx="300" cy="250"/></a:xfrm></p:spPr><p:txBody><a:p><a:pPr><a:defRPr b="1"/></a:pPr><a:r><a:rPr lang="en" i="1"><a:latin typeface="Calibri"/></a:rPr><a:t>First slide</a:t></a:r><a:endParaRPr/></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
    let second = r#"<p:sld xmlns:p="ppt" xmlns:a="drawing"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr name="My textbox"/></p:nvSpPr><p:txBody><a:p><a:r><a:t>Second slide</a:t></a:r></a:p><a:p><a:endParaRPr lang="en"/></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
    let notes = r#"<p:notes xmlns:p="ppt" xmlns:a="drawing"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Presenter notes</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#;
    package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation xmlns:p="ppt" xmlns:r="rel"><p:sldIdLst><p:sldId id="345" r:id="rId4"/><p:sldId id="299" r:id="rId3"/></p:sldIdLst><p:sldSz cx="1000" cy="500"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="rId4" Type="rel/slide" Target="slides/slide2.xml"/><Relationship Id="rId3" Type="rel/slide" Target="slides/slide1.xml"/></Relationships>"#,
        ),
        ("ppt/slides/slide2.xml", first),
        ("ppt/slides/slide1.xml", second),
        (
            "ppt/slides/_rels/slide2.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Type="rel/notesSlide" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#,
        ),
        ("ppt/notesSlides/notesSlide1.xml", notes),
        ("ppt/media/image1.png", "image data"),
    ])
}

#[test]
fn edits_and_reorders_slides_without_renaming_parts_or_detaching_notes() {
    let input = deck();
    let old = read_office(&input, "slides").unwrap();
    assert_eq!(old.page_count, 2);
    assert_eq!(old.blocks[0].label, "Title");
    assert!(old.blocks[0].bold && old.blocks[0].italic);
    let r = old.blocks[0].rect.unwrap();
    assert_eq!((r.x, r.y), (0.1, 0.2));
    assert!((r.width - 0.3).abs() < 1e-10 && (r.height - 0.5).abs() < 1e-10);
    assert_eq!(old.blocks[1].label, "Notes");
    assert_eq!(old.blocks[2].label, "My textbox");
    assert!(old.blocks[2].rect.is_none());
    let changes = [
        OfficeChange {
            italic: Some(false),
            ranges: vec![OfficeRange {
                start: 0,
                end: 3,
                underline: Some(true),
                ..Default::default()
            }],
            ..replace(&old.blocks[0].id, "New title\nQ&A")
        },
        replace(&old.blocks[1].id, "New notes"),
        replace(&old.blocks[3].id, "Last line"),
    ];
    let out = edit_office(&input, "slides", &changes, Some(&[1, 0])).unwrap();
    let updated = read_office(&out, "slides").unwrap();
    assert_eq!(updated.blocks[0].text, "Second slide");
    assert_eq!(updated.blocks[1].text, "Last line");
    assert_eq!(updated.blocks[2].text, "New title\nQ&A");
    assert!(!updated.blocks[2].italic && updated.blocks[2].underline);
    assert_eq!(updated.blocks[2].ranges[0].start, 3);
    assert_eq!(updated.blocks[3].text, "New notes");
    assert_eq!(updated.blocks[3].page, 1);
    assert_eq!(
        part(&out, "ppt/_rels/presentation.xml.rels"),
        part(&input, "ppt/_rels/presentation.xml.rels")
    );
    assert!(part(&out, "ppt/slides/slide2.xml").contains("Calibri"));
    assert!(part(&out, "ppt/slides/slide2.xml").contains("<a:br/>"));
    assert!(part(&out, "ppt/slides/slide1.xml").contains(r#"</a:r><a:endParaRPr lang="en"/>"#));
    for order in [&[0, 0][..], &[1], &[1, 2], &[0, 1, 2]] {
        assert!(edit_office(&input, "slides", &changes, Some(order)).is_err());
    }
    assert_eq!(
        edit_office(&input, "slides", &[], Some(&[0, 1])).unwrap(),
        input
    );
}

#[test]
fn blank_and_inherited_title_slides_only_materialize_text_after_an_edit() {
    let input = package(&[
        (
            "ppt/slides/slide1.xml",
            r#"<p:sld xmlns:p="ppt"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="7"/></p:nvGrpSpPr><p:grpSpPr/><p:extLst/></p:spTree></p:cSld></p:sld>"#,
        ),
        (
            "ppt/slides/slide2.xml",
            r#"<p:sld xmlns:p="ppt"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp></p:spTree></p:cSld></p:sld>"#,
        ),
        (
            "ppt/slides/slide3.xml",
            r#"<p:sld xmlns:p="ppt" xmlns:a="drawing"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:endParaRPr lang="en"/></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
        ),
    ]);
    let blocks = read_office(&input, "slides").unwrap().blocks;
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0].label, "Text box");
    assert_eq!(blocks[1].label, "Title");
    assert_eq!(blocks[2].label, "Title");
    assert_eq!(edit_office(&input, "slides", &[], None).unwrap(), input);
    let output = edit_office(
        &input,
        "slides",
        &[
            replace(&blocks[0].id, "Hello"),
            replace(&blocks[1].id, "New title"),
        ],
        None,
    )
    .unwrap();
    let edited = read_office(&output, "slides").unwrap().blocks;
    assert_eq!(edited[0].text, "Hello");
    assert_eq!(edited[1].text, "New title");
    let slide = part(&output, "ppt/slides/slide1.xml");
    assert!(slide.contains(r#"id="8""#));
    assert!(slide.contains("</p:sp><p:extLst/>"));
    assert_eq!(
        part(&output, "ppt/slides/slide3.xml"),
        part(&input, "ppt/slides/slide3.xml")
    );
}

#[test]
fn styling_a_line_break_does_not_split_a_numbered_paragraph() {
    let input = docx(
        "<w:p><w:pPr><w:numPr><w:numId w:val='1'/></w:numPr></w:pPr><w:r><w:t>First</w:t><w:br/><w:t>later</w:t></w:r></w:p>",
    );
    let change = OfficeChange {
        italic: Some(true),
        ..replace("w0-0", "First\nsecond")
    };
    let output = edit_office(&input, "word", &[change], None).unwrap();
    let blocks = read_office(&output, "word").unwrap().blocks;
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "First\nsecond");
    assert!(blocks[0].italic);
    let xml = part(&output, "word/document.xml");
    assert_eq!(xml.matches("<w:numPr>").count(), 1);
    assert_eq!(xml.matches("<w:br/>").count(), 1);
}
