//! Formatted content of other programs, and copies in other documents, checked in the saved file.

use super::tests::{body_xml, with_body, words};
use super::*;
use crate::docs::create::{NewDocument, create};
use crate::docs::read::to_markdown;
use crate::docs::session::{Clip, Motion, Session, Side};
use crate::docs::styles::StyleKind;
use crate::html::{self, Align, Block, Inline, Kind};

fn document(markdown: &str) -> Vec<u8> {
    let spec = NewDocument {
        markdown: Some(markdown.into()),
        ..NewDocument::default()
    };
    create(&spec, EditOptions::default()).unwrap().bytes
}

fn open(markdown: &str) -> Session {
    Session::open(&document(markdown), "Ada Editor").unwrap()
}

fn text(session: &Session) -> String {
    to_markdown(session.docx()).trim().to_owned()
}

/// Saves the document, reads the file again, and gives its body.
fn saved(session: &Session) -> (Docx, String) {
    let bytes = crate::docs::session::save(session.snapshot()).unwrap();
    let docx = Docx::open(&bytes).unwrap();
    (docx, body_xml(&bytes))
}

fn all(session: &mut Session) -> Clip {
    session.select_all();
    session.copy().unwrap()
}

fn end(session: &mut Session) {
    session.go(Motion::Document(Side::Forward), false);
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

fn data_url(bytes: &[u8]) -> String {
    format!(
        "data:image/png;base64,{}",
        data_encoding::BASE64.encode(bytes)
    )
}

#[test]
fn a_web_page_is_pasted_with_the_styles_of_the_document() {
    let mut s = open("Before\n\nLast");
    end(&mut s);
    s.enter().unwrap();
    let rich = html::read(
        r##"<h2 style="font-family:Georgia;font-size:30px;color:#c00">Plan</h2>
        <p style="font-family:Georgia">Some <b>bold</b>, <a href="https://example.com/a?b=1&amp;c=2">a link</a>,
        <a href="#nowhere">a dead one</a>, and <span style="background:#ffff00">marked</span>
        <span style="background-color:#ffeecc">shaded</span>.</p>
        <ul><li>one</li><li>two<ol><li>deep</li><li>deeper</li></ol></li></ul>
        <ol start="4"><li>four</li><li>five</li></ol>
        <blockquote>Said</blockquote><pre>let x;
  y</pre><hr>"##,
    );
    assert_eq!(s.paste_rich(&rich).unwrap(), None);
    let shown = text(&s);
    for part in [
        "Before\n\nLast\n\n## Plan",
        "- one\n- two",
        "a. deep",
        "4. four\n5. five",
        "Said",
    ] {
        assert!(shown.contains(part), "{part} in {shown}");
    }
    let (docx, xml) = saved(&s);
    assert!(xml.contains("<w:b/>"));
    let heading = &xml[xml.find("Heading2").unwrap()..xml.find("Plan").unwrap()];
    assert!(!heading.contains("w:color") && !heading.contains("Georgia"));
    assert!(xml.contains(r#"w:ascii="Georgia""#));
    assert!(xml.contains(r#"<w:highlight w:val="yellow"/>"#) && xml.contains("FFEECC"));
    assert_eq!(xml.matches("<w:hyperlink").count(), 1);
    let link = |r: &crate::docs::package::Relationship| r.kind == "hyperlink";
    let links = docx.package.rels_of(&docx.main).iter().find(|r| link(r));
    assert_eq!(links.unwrap().target, "https://example.com/a?b=1&c=2");
    assert!(
        docx.formats
            .styles
            .find("Code", StyleKind::Paragraph)
            .is_some()
    );
    s.undo().unwrap();
    assert_eq!(text(&s), "Before\n\nLast");
}

#[test]
fn a_few_words_join_the_paragraph_and_take_its_font() {
    let inner = r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Papyrus"/><w:sz w:val="50"/></w:rPr><w:t>one two</w:t></w:r></w:p>"#;
    let mut s = Session::open(&with_body(&document("# x"), inner), "Ada").unwrap();
    (0..3).for_each(|_| s.go(Motion::Character(Side::Forward), false));
    s.paste_rich(&html::read("<p>&nbsp;and <i>more</i></p>"))
        .unwrap();
    let (_, xml) = saved(&s);
    assert_eq!(text(&s).replace('\u{a0}', " "), "# one and more two");
    assert_eq!(
        xml.matches("<w:p>").count() + xml.matches("<w:p ").count(),
        1
    );
    assert_eq!(xml.matches("Papyrus").count(), xml.matches("<w:t").count());
    s.insert("!").unwrap();
    assert!(text(&s).contains("more! two"));
}

#[test]
fn a_pasted_table_keeps_its_shape() {
    let mut s = open("Top");
    end(&mut s);
    s.enter().unwrap();
    let rich = html::read(
        r##"<table border="1"><tr><th colspan="2">Wide</th><th rowspan="3" bgcolor="#ddeeff">Tall</th></tr>
        <tr><td rowspan="2" style="vertical-align:middle">Side</td><td align="right">1</td></tr>
        <tr><td>2<table><tr><td>inner</td></tr></table></td></tr>
        <tr><td colspan="900">All</td></tr></table>
        <table><tr><td>Next</td></tr></table>"##,
    );
    s.paste_rich(&rich).unwrap();
    let (docx, xml) = saved(&s);
    let blocks = docx.body_blocks();
    let tables: Vec<_> = blocks
        .iter()
        .filter_map(|b| match b {
            crate::docs::content::Block::Table(t) => Some(t),
            crate::docs::content::Block::Para(_) => None,
        })
        .collect();
    assert_eq!(tables.len(), 2, "tables that touch are one table in Word");
    let shape: Vec<Vec<(usize, usize, usize)>> = tables[0]
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| (c.column, c.span, c.rows)).collect())
        .collect();
    assert_eq!(
        shape,
        [
            vec![(0, 2, 1), (2, 1, 3)],
            vec![(0, 1, 2), (1, 1, 1), (2, 1, 0)],
            vec![(0, 1, 0), (1, 1, 1), (2, 1, 0)],
            vec![(0, 3, 1)],
        ]
    );
    let cell = &tables[0].rows[0].cells[1];
    assert_eq!(cell.fill, Some(crate::render::Color::rgb(0xdd, 0xee, 0xff)));
    assert!(cell.borders.top.is_some_and(|b| b.width > 0.0));
    assert!(
        tables[1].rows[0].cells[0]
            .borders
            .top
            .is_none_or(|b| b.width == 0.0)
    );
    let width: f32 = tables[0].grid.iter().sum();
    assert!(width <= 470.0, "{width}");
    assert!(xml.contains("inner") && xml.contains(r#"<w:jc w:val="right"/>"#));
    // A cell ends with a paragraph, also after a table in it.
    assert!(!xml.contains("</w:tbl></w:tc>"));

    let wide = format!("<table><tr>{}</tr></table>", "<td>x</td>".repeat(80));
    let before = text(&s);
    let error = s.paste_rich(&html::read(&wide)).unwrap_err();
    assert!(error.contains("80 columns"), "{error}");
    assert_eq!(text(&s), before);
}

#[test]
fn pictures_fit_the_page_and_missing_ones_are_told() {
    let mut s = open("Top");
    end(&mut s);
    let picture = data_url(&png(2000, 1000));
    let rich = html::read(&format!(
        r#"<p>See <a href="https://example.com/"><img src="{picture}" alt="A plan"></a><img src="https://example.com/x.png"></p>"#
    ));
    let note = s.paste_rich(&rich).unwrap().unwrap();
    assert!(note.starts_with("A picture was left out"), "{note}");
    let (docx, xml) = saved(&s);
    assert!(xml.contains(r#"descr="A plan""#));
    let para = &docx.body_blocks()[0];
    let crate::docs::content::Block::Para(p) = para else {
        panic!("a paragraph");
    };
    let picture = p.pieces.iter().find_map(|p| match &p.kind {
        crate::docs::content::PieceKind::Object(o) => Some((o.width, o.height, p.link.clone())),
        _ => None,
    });
    let (width, height, link) = picture.unwrap();
    assert!(width <= 469.0 && (width / height - 2.0).abs() < 0.02);
    assert_eq!(link.as_deref(), Some("https://example.com/"));
}

#[test]
fn numbers_go_on_or_start_again_as_they_did() {
    let mut s = open("");
    let rich = html::read(
        "<ul><li>a<ol><li>x</li><li>y</li></ol></li><li>b<ol><li>z</li></ol></li></ul>\
         <ol><li>one<ol start=3><li>c</li></ol></li><li>two</li><li value=9>nine</li><li>ten</li></ol>",
    );
    s.paste_rich(&rich).unwrap();
    let (docx, _) = saved(&s);
    let labels: Vec<String> = docx
        .body_blocks()
        .iter()
        .filter_map(|b| match b {
            crate::docs::content::Block::Para(p) => {
                Some(format!("{} {}", p.label.as_ref()?.text, p.text))
            }
            crate::docs::content::Block::Table(_) => None,
        })
        .collect();
    assert_eq!(
        labels,
        [
            "\u{2022} a",
            "a. x",
            "b. y",
            "\u{2022} b",
            "a. z",
            "1. one",
            "c. c",
            "2. two",
            "9. nine",
            "10. ten"
        ]
    );
}

#[test]
fn a_tracked_paste_can_be_rejected() {
    for html in [
        "<p>word</p>",
        "<h1>One</h1><ul><li>two</li></ul><table><tr><td>3</td></tr></table>",
    ] {
        let mut s = open("Start\n\nend");
        s.set_tracking(true).unwrap();
        s.go(Motion::Line(Side::Forward), false);
        s.paste_rich(&html::read(html)).unwrap();
        saved(&s);
        assert!(!s.changes().is_empty());
        s.settle_changes(false, Vec::new()).unwrap();
        assert_eq!(text(&s), "Start\n\nend", "{html}");
    }
}

#[test]
fn other_programs_get_the_formatting() {
    let mut s = open(
        "# Title\n\nSome **bold** [link](https://example.com).\n\n3. three\n4. four\n\n- dot\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n> Said",
    );
    let clip = all(&mut s);
    let html = clip.html().unwrap().to_owned();
    assert!(clip.is_on_clipboard(clip.text(), Some(&html)));
    assert!(!clip.is_on_clipboard("other", Some(&html)));
    assert!(!clip.is_on_clipboard(clip.text(), None));
    assert!(!all(&mut s).is_on_clipboard(clip.text(), Some(&html)));
    let rich = html::read(&html);
    let kinds: Vec<Kind> = rich
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Paragraph(p) if !p.inlines.is_empty() => Some(p.kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            Kind::Title,
            Kind::Body,
            Kind::Body,
            Kind::Body,
            Kind::Body,
            Kind::Quote
        ]
    );
    let Block::Paragraph(p) = &rich.blocks[2] else {
        panic!("a list item");
    };
    let mark = p.list.unwrap();
    assert_eq!((mark.ordered, mark.start), (true, Some(3)));
    // And back in, as if it came from another program.
    let mut other = open("");
    other.paste_rich(&rich).unwrap();
    assert_eq!(
        text(&other).split_whitespace().collect::<Vec<_>>(),
        text(&s).split_whitespace().collect::<Vec<_>>()
    );
}

/// A document with a style, a list, a picture, a note, and more that another one doesn't have.
fn source() -> Vec<u8> {
    let ops: Vec<Op> = serde_json::from_value(serde_json::json!([
        {"op": "define_style", "name": "Base Box", "text_format": {"color": "123456"}},
        {"op": "define_style", "name": "Fancy", "based_on": "Base Box", "text_format": {"size": 17}},
    ]))
    .unwrap();
    let options = EditOptions::default();
    let bytes = apply(&document("1. first\n2. second"), &ops, options)
        .unwrap()
        .bytes;
    let mut s = Session::open(&bytes, "Ada").unwrap();
    end(&mut s);
    s.enter().unwrap();
    s.enter().unwrap();
    s.set_style("Fancy").unwrap();
    s.insert("Fancy words").unwrap();
    s.insert_picture("a.png", png(40, 20).into()).unwrap();
    crate::docs::session::save(s.snapshot()).unwrap()
}

#[test]
fn a_copy_brings_its_styles_lists_and_pictures_to_another_document() {
    let mut from = Session::open(&source(), "Ada").unwrap();
    let clip = all(&mut from);
    let mut to = open("1. own\n2. list\n\nEnd");
    end(&mut to);
    to.enter().unwrap();
    let before = saved(&to).1;
    assert_eq!(to.paste(&clip).unwrap(), None);
    let (docx, xml) = saved(&to);
    let shown = text(&to);
    assert!(shown.contains("1. own\n2. list"), "{shown}");
    assert!(shown.contains("1. first\n2. second"), "{shown}");
    let styles = &docx.formats.styles;
    let fancy = styles.find("Fancy", StyleKind::Paragraph).unwrap();
    let chain: Vec<&str> = styles
        .chain(&fancy.id)
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(&chain[..2], ["Fancy", "Base Box"]);
    assert_eq!(xml.matches("<w:drawing").count(), 1);
    // Everything that was there is as it was.
    let own = &before[before.find("<w:p").unwrap()..before.find("End").unwrap()];
    assert!(xml.contains(own));

    // Again: nothing is brought twice.
    let count = styles.list.len();
    end(&mut to);
    to.paste(&clip).unwrap();
    assert_eq!(saved(&to).0.formats.styles.list.len(), count);
    to.undo().unwrap();
    to.undo().unwrap();
    assert_eq!(saved(&to).1, before);
}

#[test]
fn a_style_of_the_same_name_is_the_one_of_the_document() {
    let ops: Vec<Op> = serde_json::from_value(serde_json::json!([
        {"op": "define_style", "name": "Fancy", "text_format": {"size": 30}},
    ]))
    .unwrap();
    let bytes = apply(&document("x"), &ops, EditOptions::default())
        .unwrap()
        .bytes;
    let mut to = Session::open(&bytes, "Ada").unwrap();
    let mut from = Session::open(&source(), "Ada").unwrap();
    end(&mut to);
    to.enter().unwrap();
    to.paste(&all(&mut from)).unwrap();
    let docx = saved(&to).0;
    let styles = &docx.formats.styles;
    let fancy: Vec<_> = styles.list.iter().filter(|s| s.name == "Fancy").collect();
    assert_eq!(fancy.len(), 1);
    assert_eq!(fancy[0].run.size, Some(30.0));
    assert!(styles.find("Base Box", StyleKind::Paragraph).is_none());
}

#[test]
fn notes_come_along_and_comments_stay() {
    let mut from = open("Some words here\n\nmore");
    from.go(Motion::Line(Side::Forward), false);
    let id = from.focus().block.clone();
    let ops: Vec<Op> = serde_json::from_value(serde_json::json!([
        {"op": "add_footnote", "block": id, "text": "The note"},
    ]))
    .unwrap();
    let bytes = crate::docs::session::save(from.snapshot()).unwrap();
    let bytes = apply(&bytes, &ops, EditOptions::default()).unwrap().bytes;
    let mut from = Session::open(&bytes, "Ada").unwrap();
    from.go(Motion::Word(Side::Forward), true);
    from.comment("Really?").unwrap();
    let clip = all(&mut from);
    let mut to = open("x");
    end(&mut to);
    to.enter().unwrap();
    to.paste(&clip).unwrap();
    let (docx, xml) = saved(&to);
    assert_eq!(xml.matches("<w:footnoteReference").count(), 1);
    assert!(!xml.contains("comment"), "{xml}");
    let notes = docx.related("footnotes").unwrap();
    let notes = docx.xml(&notes);
    assert!(notes.outer(notes.root()).contains("The note"));
}

#[test]
fn a_copy_that_does_not_fit_keeps_basic_formatting() {
    let mut docx = Docx::open(&document("x")).unwrap();
    let main = docx.main.clone();
    let part = "word/activeX/a.xml";
    docx.package
        .add_part(part, "application/xml", "<a/>")
        .unwrap();
    let id = docx.package.relate(&main, "control", part, false).unwrap();
    let inner = format!(
        r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Loud</w:t></w:r><w:r><w:object><w:control r:id="{id}" w:name="Box"/></w:object></w:r></w:p>"#
    );
    let bytes = with_body(&docx.package.save().unwrap(), &inner);
    let mut from = Session::open(&bytes, "Ada").unwrap();
    let clip = all(&mut from);
    let mut to = open("");
    let note = to.paste(&clip).unwrap().unwrap();
    assert!(
        note.starts_with("Only basic formatting was kept."),
        "{note}"
    );
    assert_eq!(text(&to), "Loud");
    assert!(saved(&to).1.contains("<w:b/>"));
    // In its own document it is all there.
    end(&mut from);
    assert_eq!(from.paste(&clip).unwrap(), None);
    assert_eq!(saved(&from).1.matches("<w:control").count(), 2);
}

#[test]
fn a_chart_comes_with_the_parts_it_needs() {
    let chart = |name: &str| {
        let mut docx = Docx::open(&document("x")).unwrap();
        let main = docx.main.clone();
        let package = &mut docx.package;
        let (part, book) = ("word/charts/chart1.xml", "word/embeddings/book.xlsx");
        let kind = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
        package
            .add_part(
                part,
                kind,
                &format!("<c:chartSpace xmlns:c=\"c\"><{name}/></c:chartSpace>"),
            )
            .unwrap();
        package.add_part(book, "application/x-book", name).unwrap();
        package.relate(part, "package", book, false).unwrap();
        let id = package.relate(&main, "chart", part, false).unwrap();
        let inner = format!(
            r#"<w:p><w:bookmarkStart w:id="0" w:name="{name}"/><w:r><w:t>Chart</w:t></w:r><w:bookmarkEnd w:id="0"/><w:r><w:drawing><wp:inline><wp:extent cx="900000" cy="900000"/><wp:docPr id="1" name="C"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="{id}"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
        );
        with_body(&package.save().unwrap(), &inner)
    };
    let mut from = Session::open(&chart("theirs"), "Ada").unwrap();
    let mut to = Session::open(&chart("ours"), "Ada").unwrap();
    let clip = all(&mut from);
    end(&mut to);
    to.enter().unwrap();
    assert_eq!(to.paste(&clip).unwrap(), None);
    let (docx, xml) = saved(&to);
    let charts: Vec<String> = docx
        .package
        .rels_of(&docx.main)
        .iter()
        .filter(|r| r.kind == "chart")
        .map(|r| r.target.clone())
        .collect();
    assert_eq!(charts.len(), 2);
    for (part, name) in charts.iter().zip(["ours", "theirs"]) {
        let bytes = docx.package.read(part).unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains(name), "{part}");
        let mut package = docx.package.clone();
        let book = package.rels(part)[0].target.clone();
        assert_eq!(&*docx.package.read(&book).unwrap(), name.as_bytes());
    }
    assert!(xml.contains(r#"w:name="ours""#) && xml.contains(r#"w:name="theirs""#));
    let starts = xml.matches("<w:bookmarkStart").count();
    let first = xml.matches(r#"<w:bookmarkStart w:id="0""#).count();
    assert_eq!(
        (starts, first),
        (2, 1),
        "bookmarks have numbers of their own"
    );
}

#[test]
fn right_to_left_text_keeps_its_side() {
    let mut s = open("");
    s.paste_rich(&html::read(
        r#"<p dir="rtl" align="left">\u{5d0}</p><p dir="rtl">\u{5d1}</p>"#,
    ))
    .unwrap();
    let rich = html::read(all(&mut s).html().unwrap());
    let sides: Vec<_> = rich
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Paragraph(p) => Some((p.right_to_left, p.align)),
            _ => None,
        })
        .collect();
    assert_eq!(
        sides,
        [(true, Some(Align::Left)), (true, Some(Align::Right))]
    );
}

#[test]
fn a_very_large_or_hostile_page_is_pasted_in_time() {
    let lists = "<ul><li>a<ol><li>b</li></ol></li></ul>".repeat(6_000);
    let cells = format!("<tr>{}</tr>", "<td>1</td>".repeat(30)).repeat(600);
    let deep = "<table><tr><td>".repeat(500);
    let spans = "<table><tr><td colspan=1000 rowspan=1000>x</td><td>y".repeat(50);
    let links = "<a href='https://example.com/'>x</a><p>".repeat(8_000);
    for page in [lists, format!("<table>{cells}</table>"), deep, spans, links] {
        let start = std::time::Instant::now();
        let mut s = open("x");
        drop(s.paste_rich(&html::read(&page)));
        let spent = start.elapsed();
        assert!(spent.as_secs() < 60, "{spent:?} for {:.60}", page);
        saved(&s);
    }
}

#[test]
fn every_kind_of_inline_is_read() {
    let inner = [
        "<w:p>",
        r#"<w:r><w:rPr><w:caps/></w:rPr><w:t>loud</w:t></w:r><w:r><w:br/><w:tab/></w:r>"#,
        &words("end"),
        "</w:p>",
    ]
    .concat();
    let mut s = Session::open(&with_body(&document("x"), &inner), "Ada").unwrap();
    let rich = html::read(all(&mut s).html().unwrap());
    let Block::Paragraph(p) = &rich.blocks[0] else {
        panic!("a paragraph");
    };
    assert_eq!(p.text(), "LOUD\n\tend");
    assert!(p.inlines.iter().all(|i| matches!(i, Inline::Text(_))));
}
