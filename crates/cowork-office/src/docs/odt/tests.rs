use std::io::{Cursor, Write};

use super::super::convert::tests::{around, drawn, png, words};
use super::super::wml::Parts;
use super::super::{Docx, plain, read as reading, to_docx};
use super::*;

const NAMES: &str = r#"xmlns:office="o" xmlns:style="s" xmlns:text="t" xmlns:table="b" xmlns:draw="d" xmlns:fo="f" xmlns:svg="v" xmlns:xlink="x" xmlns:dc="c" xmlns:meta="m""#;

/// Styles like the ones that LibreOffice writes for direct formatting.
const STYLES: &str = r##"<style:style style:name="P1" style:family="paragraph" style:parent-style-name="Standard"><style:paragraph-properties fo:margin-left="0.5in" fo:margin-right="0.5in" fo:margin-top="6pt" fo:line-height="150%" fo:text-align="justify" fo:background-color="#ddebf7" fo:border-left="1.5pt solid #c00000" fo:border-right="none" fo:border-top="none" fo:border-bottom="none" fo:padding="4pt"/></style:style>
<style:style style:name="P2" style:family="paragraph" style:parent-style-name="Standard" style:list-style-name="L1"/>
<style:style style:name="P3" style:family="paragraph" style:parent-style-name="Standard"><style:paragraph-properties><style:tab-stops><style:tab-stop style:position="3in" style:type="right" style:leader-style="dotted" style:leader-text="."/></style:tab-stops></style:paragraph-properties></style:style>
<style:style style:name="P4" style:family="paragraph" style:parent-style-name="Standard" style:master-page-name="Wide"><style:paragraph-properties style:page-number="7"/></style:style>
<style:style style:name="P5" style:family="paragraph" style:parent-style-name="Standard"><style:paragraph-properties fo:break-before="page"/></style:style>
<style:style style:name="T1" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>
<style:style style:name="T2" style:family="text"><style:text-properties fo:font-weight="normal" fo:color="#c00000" fo:font-size="50%"/></style:style>
<style:style style:name="T3" style:family="text"><style:text-properties text:display="none"/></style:style>
<style:style style:name="T4" style:family="text"><style:text-properties fo:background-color="#ffff00" style:text-underline-style="wave" style:text-position="super 58%"/></style:style>
<style:style style:name="Table1" style:family="table"><style:table-properties style:width="6in" table:align="margins"/></style:style>
<style:style style:name="Table1.A" style:family="table-column"><style:table-column-properties style:column-width="2in"/></style:style>
<style:style style:name="Table1.A1" style:family="table-cell"><style:table-cell-properties fo:padding="0.04in" fo:border="0.5pt solid #000000" fo:background-color="#ddebf7" style:vertical-align="middle"/></style:style>
<style:style style:name="Table1.A2" style:family="table-cell"><style:table-cell-properties fo:padding="0.04in" fo:border="0.5pt solid #000000"/></style:style>
<style:style style:name="fr1" style:family="graphic" style:parent-style-name="Frame"><style:graphic-properties style:wrap="left" style:horizontal-pos="right" style:horizontal-rel="paragraph" style:vertical-pos="from-top" style:vertical-rel="paragraph" fo:margin-left="0.1in" fo:border="1pt solid #c00000" fo:padding="0.05in" fo:background-color="#fff2cc" draw:fill="solid" draw:fill-color="#fff2cc"/></style:style>
<style:style style:name="gr1" style:family="graphic"><style:graphic-properties draw:fill="solid" draw:fill-color="#70ad47" draw:stroke="solid" svg:stroke-width="1pt" svg:stroke-color="#000000" style:wrap="run-through" style:run-through="background" style:vertical-pos="from-top" style:horizontal-pos="from-left"/></style:style>
<style:style style:name="Sect1" style:family="section"><style:section-properties><style:columns fo:column-count="2" fo:column-gap="0.3in"><style:column-sep style:width="0.01in"/><style:column style:rel-width="4000*" fo:start-indent="0in" fo:end-indent="0.15in"/><style:column style:rel-width="4000*" fo:start-indent="0.15in" fo:end-indent="0in"/></style:columns></style:section-properties></style:style>
<text:list-style style:name="L1"><text:list-level-style-number text:level="1" style:num-suffix="." style:num-format="1"><style:list-level-properties text:list-level-position-and-space-mode="label-alignment"><style:list-level-label-alignment text:label-followed-by="listtab" text:list-tab-stop-position="0.5in" fo:text-indent="-0.25in" fo:margin-left="0.5in"/></style:list-level-properties></text:list-level-style-number>
<text:list-level-style-number text:level="2" style:num-suffix=")" style:num-format="a" text:display-levels="1"><style:list-level-properties text:list-level-position-and-space-mode="label-alignment"><style:list-level-label-alignment text:label-followed-by="listtab" fo:text-indent="-0.25in" fo:margin-left="1in"/></style:list-level-properties></text:list-level-style-number></text:list-style>
<text:list-style style:name="L2"><text:list-level-style-bullet text:level="1" text:bullet-char="•"><style:list-level-properties text:space-before="0.25in" text:min-label-width="0.25in"/></text:list-level-style-bullet></text:list-style>"##;

/// Every kind of thing that the reader knows.
const BODY: &str = r##"<text:tracked-changes text:track-changes="true"><text:changed-region xml:id="ct1" text:id="ct1"><text:insertion><office:change-info><dc:creator>Ada Lane</dc:creator><dc:date>2024-03-05T10:30:00.123</dc:date></office:change-info></text:insertion></text:changed-region><text:changed-region xml:id="ct2" text:id="ct2"><text:deletion><office:change-info><dc:creator>Ada Lane</dc:creator><dc:date>2024-03-05T10:31:00</dc:date></office:change-info><text:p>Removed.</text:p></text:deletion></text:changed-region></text:tracked-changes>
<text:h text:style-name="Heading_20_1" text:outline-level="1"><text:bookmark-start text:name="the plan"/>The plan<text:bookmark-end text:name="the plan"/></text:h>
<text:p text:style-name="Standard">Some  <text:span text:style-name="T1">bold <text:span text:style-name="T2">small</text:span></text:span>, <text:span text:style-name="Emphasis">styled</text:span>, <text:span text:style-name="T4">marked</text:span><text:s text:c="2"/><text:a xlink:type="simple" xlink:href="https://example.com/a" text:style-name="Internet_20_link">link</text:a><text:span text:style-name="T3">secret</text:span>.<text:note text:id="ftn1" text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p text:style-name="Footnote">A first note.</text:p></text:note-body></text:note> More<text:note text:id="ftn2" text:note-class="endnote"><text:note-citation>i</text:note-citation><text:note-body><text:p text:style-name="Standard">An end note.</text:p></text:note-body></text:note></text:p>
<text:p text:style-name="P1">A quoted paragraph with a border at the left, shading, wide line spacing, and enough words in it to need a second line on the page.</text:p>
<text:p text:style-name="Standard"><office:annotation office:name="c1"><dc:creator>Ada Lane</dc:creator><dc:date>2024-03-05T10:30:00</dc:date><meta:creator-initials>AL</meta:creator-initials><text:p>Is this right?</text:p></office:annotation>Checked<office:annotation-end office:name="c1"/> words. <text:change-start text:change-id="ct1"/>Added.<text:change-end text:change-id="ct1"/><text:change text:change-id="ct2"/> See <text:bookmark-ref text:reference-format="text" text:ref-name="the plan">The plan</text:bookmark-ref>.</text:p>
<text:p text:style-name="P3">Contents<text:tab/>5</text:p>
<text:list xml:id="list1" text:style-name="L1"><text:list-item><text:p text:style-name="P2">First</text:p><text:p text:style-name="P2">More of the first</text:p><text:list><text:list-item><text:p text:style-name="P2">Inner</text:p></text:list-item></text:list></text:list-item><text:list-item><text:p text:style-name="P2">Second</text:p></text:list-item></text:list>
<text:list text:style-name="L2"><text:list-item><text:p text:style-name="Standard">A dot</text:p></text:list-item></text:list>
<text:list text:continue-list="list1" text:style-name="L1"><text:list-item><text:p text:style-name="P2">Third</text:p></text:list-item><text:list-item text:start-value="9"><text:p text:style-name="P2">Ninth</text:p></text:list-item></text:list>
<text:list text:style-name="L1"><text:list-item><text:p text:style-name="P2">First again</text:p></text:list-item></text:list>
<table:table table:name="Table1" table:style-name="Table1"><table:table-column table:style-name="Table1.A" table:number-columns-repeated="3"/><table:table-header-rows><table:table-row><table:table-cell table:style-name="Table1.A1"><text:p text:style-name="Standard">City</text:p></table:table-cell><table:table-cell table:style-name="Table1.A1" table:number-columns-spanned="2"><text:p text:style-name="Standard">Rooms</text:p></table:table-cell><table:covered-table-cell/></table:table-row></table:table-header-rows>
<table:table-row><table:table-cell table:style-name="Table1.A2" table:number-rows-spanned="2"><text:p text:style-name="Standard">Tall</text:p></table:table-cell><table:table-cell table:style-name="Table1.A2"><text:p text:style-name="Standard">One</text:p></table:table-cell><table:table-cell table:style-name="Table1.A2"><table:table table:style-name="Table1"><table:table-column table:style-name="Table1.A" table:number-columns-repeated="2"/><table:table-row><table:table-cell table:style-name="Table1.A2"><text:p text:style-name="Standard">in1</text:p></table:table-cell><table:table-cell table:style-name="Table1.A2"><text:p text:style-name="Standard">in2</text:p></table:table-cell></table:table-row></table:table></table:table-cell></table:table-row>
<table:table-row><table:covered-table-cell/><table:table-cell table:style-name="Table1.A2"><text:p text:style-name="Standard">Two</text:p></table:table-cell><table:table-cell table:style-name="Table1.A2"><text:p text:style-name="Standard">Three</text:p></table:table-cell></table:table-row></table:table>
<text:p text:style-name="Standard"><draw:frame draw:style-name="fr1" draw:name="Frame1" text:anchor-type="paragraph" svg:y="0.1in" svg:width="2in" draw:z-index="0"><draw:text-box fo:min-height="0.6in"><text:p text:style-name="Standard">Text in a box</text:p></draw:text-box></draw:frame><draw:custom-shape text:anchor-type="paragraph" draw:z-index="1" draw:style-name="gr1" svg:width="0.8in" svg:height="0.4in" svg:x="1in" svg:y="0.5in"><text:p/><draw:enhanced-geometry svg:viewBox="0 0 21600 21600" draw:type="right-arrow"/></draw:custom-shape>Beside the box there is text that goes around it, because the frame says so, <draw:frame text:anchor-type="as-char" svg:width="0.3in" svg:height="0.15in"><draw:image xlink:href="Pictures/a.png"/><svg:desc>Logo</svg:desc></draw:frame> with a picture<draw:frame><draw:image xlink:href="https://example.com/b.png"/></draw:frame>.</text:p>
<text:section text:style-name="Sect1" text:name="Section1"><text:p text:style-name="Standard">Left column text that is long enough to go on.</text:p><text:p text:style-name="Standard">Right column text.</text:p></text:section>
<text:p text:style-name="Standard">One column again.</text:p>
<text:p text:style-name="P5">On the second page.</text:p>
<text:p text:style-name="P4">A wide page.</text:p>"##;

/// The styles and pages of the whole document.
const SHARED: &str = r##"<office:styles><style:default-style style:family="paragraph"><style:paragraph-properties style:tab-stop-distance="0.4925in"/><style:text-properties style:font-name="Liberation Serif" fo:font-size="12pt" fo:language="en" fo:country="US"/></style:default-style>
<style:style style:name="Standard" style:family="paragraph" style:class="text"><style:paragraph-properties fo:margin-bottom="6pt"/><style:text-properties fo:font-size="11pt"/></style:style>
<style:style style:name="Heading_20_1" style:display-name="Heading 1" style:family="paragraph" style:parent-style-name="Standard" style:next-style-name="Standard" style:default-outline-level="1"><style:paragraph-properties fo:margin-top="12pt" fo:keep-with-next="always"/><style:text-properties fo:font-size="150%" fo:font-weight="bold" style:font-name="Arial"/></style:style>
<style:style style:name="Header" style:family="paragraph" style:parent-style-name="Standard"/><style:style style:name="Footnote" style:family="paragraph" style:parent-style-name="Standard"><style:text-properties fo:font-size="9pt"/></style:style>
<style:style style:name="Emphasis" style:family="text"><style:text-properties fo:font-style="italic"/></style:style><style:style style:name="Internet_20_link" style:display-name="Internet link" style:family="text"><style:text-properties fo:color="#000080" style:text-underline-style="solid"/></style:style>
<style:style style:name="Frame" style:family="graphic"><style:graphic-properties text:anchor-type="paragraph"/></style:style>
<text:outline-style style:name="Outline"><text:outline-level-style text:level="1" style:num-format=""/></text:outline-style><text:notes-configuration text:note-class="footnote" style:num-format="1"/><text:notes-configuration text:note-class="endnote" style:num-format="i"/></office:styles>
<office:automatic-styles><style:style style:name="P1" style:family="paragraph" style:parent-style-name="Header"><style:paragraph-properties fo:text-align="end"/></style:style>
<style:page-layout style:name="Mpm1"><style:page-layout-properties fo:page-width="21cm" fo:page-height="29.7cm" style:print-orientation="portrait" fo:margin="2cm" fo:margin-top="1cm"/><style:header-style><style:header-footer-properties fo:min-height="0.5cm" fo:margin-bottom="0.5cm"/></style:header-style><style:footer-style/></style:page-layout>
<style:page-layout style:name="Mpm2"><style:page-layout-properties fo:page-width="29.7cm" fo:page-height="21cm" style:print-orientation="landscape" fo:margin="2cm" style:num-format="i"/></style:page-layout></office:automatic-styles>
<office:master-styles><style:master-page style:name="Standard" style:page-layout-name="Mpm1"><style:header><text:p text:style-name="P1">All pages, page <text:page-number text:select-page="current">1</text:page-number></text:p></style:header><style:header-first><text:p text:style-name="Header">First page header</text:p></style:header-first></style:master-page><style:master-page style:name="Wide" style:page-layout-name="Mpm2"/></office:master-styles>"##;

fn file(content: &str, shared: &str, others: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let kind = b"application/vnd.oasis.opendocument.text".as_slice();
    let own = [
        ("mimetype", kind),
        ("content.xml", content.as_bytes()),
        ("styles.xml", shared.as_bytes()),
    ];
    for (name, bytes) in own.iter().chain(others) {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn content(styles: &str, body: &str) -> String {
    format!(
        "<office:document-content {NAMES}><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:text>{body}</office:text></office:body></office:document-content>"
    )
}

fn shared(inner: &str) -> String {
    format!("<office:document-styles {NAMES}>{inner}</office:document-styles>")
}

fn whole() -> Vec<u8> {
    let about = format!(
        "<office:document-meta {NAMES}><office:meta><dc:title>Yearly plan</dc:title><dc:creator>Ada Lane</dc:creator></office:meta></office:document-meta>"
    );
    let picture = png(4, 2);
    let others: [(&str, &[u8]); 2] = [("Pictures/a.png", &picture), ("meta.xml", about.as_bytes())];
    file(&content(STYLES, BODY), &shared(SHARED), &others)
}

fn parts(bytes: &[u8]) -> Parts {
    read(bytes).unwrap().unwrap().0
}

fn body(styles: &str, body: &str) -> String {
    parts(&file(&content(styles, body), "", &[])).body.xml
}

fn has(xml: &str, wanted: &[&str]) {
    for part in wanted {
        assert!(xml.contains(part), "{part} is missing in\n{xml}");
    }
}

#[test]
fn text_has_the_formatting_of_its_styles_and_its_own() {
    let all = parts(&whole());
    let xml = &all.body.xml;
    let small = around(xml, "small", "<w:r>");
    has(
        small,
        &[r#"<w:color w:val="C00000"/>"#, r#"<w:sz w:val="11"/>"#],
    );
    assert!(!small.contains("<w:b"), "the inner style turns bold off");
    has(around(xml, "bold ", "<w:r>"), &["<w:b/>"]);
    let styled = around(xml, "styled", "<w:r>");
    assert!(
        styled.ends_with(r#"<w:rPr><w:rStyle w:val="Emphasis"/></w:rPr><w:t xml:space="preserve""#)
    );
    has(
        around(xml, "marked", "<w:r>"),
        &[
            r#"<w:u w:val="wave"/>"#,
            r#"w:fill="FFFF00""#,
            r#"w:val="superscript""#,
        ],
    );
    has(around(xml, "secret", "<w:r>"), &["<w:vanish/>"]);
    let quoted = around(xml, QUOTED, "<w:p>");
    has(
        quoted,
        &[
            r#"<w:left w:val="single" w:sz="12" w:space="4" w:color="C00000"/>"#,
            r#"<w:shd w:val="clear" w:color="auto" w:fill="DDEBF7"/>"#,
            r#"<w:spacing w:before="120" w:line="360" w:lineRule="auto"/>"#,
            r#"<w:ind w:left="720" w:right="720"/>"#,
            r#"<w:jc w:val="both"/>"#,
        ],
    );
    let heading = all.styles.iter().find(|s| s.name == "heading 1").unwrap();
    let xml = heading.chars.xml();
    has(&xml, &["<w:b/>", r#"w:ascii="Arial""#]);
    assert!(
        xml.contains(r#"<w:sz w:val="33"/>"#),
        "150% of 11 points: {xml}"
    );
    assert_eq!(heading.para.outline, Some(0));
    assert_eq!(all.properties.title, "Yearly plan");
}

const QUOTED: &str = "A quoted paragraph with a border at the left, shading, wide line spacing, and enough words in it to need a second line on the page.";

#[test]
fn spaces_count_as_the_format_says() {
    let xml = body(
        "",
        "<text:p>\n  One  <text:span> two</text:span>\n<text:s text:c=\"3\"/> three<text:tab/> <text:line-break/>four</text:p>",
    );
    has(&xml, &["One two ", "    three", "<w:tab/>", "<w:br/>"]);
    assert_eq!(words(&xml), "One two     three four");
}

#[test]
fn notes_comments_bookmarks_and_changes_come_along() {
    let all = parts(&whole());
    let xml = &all.body.xml;
    assert_eq!(words(&all.footnotes[0].text.xml), " A first note.");
    assert_eq!(words(&all.endnotes[0].text.xml), " An end note.");
    assert_eq!(all.note_formats, [Some("decimal"), Some("lowerRoman")]);
    let comment = &all.comments[0];
    assert_eq!(
        (comment.by.author.as_str(), comment.initials.as_str()),
        ("Ada Lane", "AL")
    );
    assert_eq!(comment.by.date.as_deref(), Some("2024-03-05T10:30:00Z"));
    assert_eq!(words(&comment.text.xml), "Is this right?");
    has(
        xml,
        &[
            r#"<w:footnoteReference w:id="1"/>"#,
            r#"<w:endnoteReference w:id="1"/>"#,
            r#"w:name="the_plan"/>"#,
            r" REF the_plan \h ",
            r#" HYPERLINK "https://example.com/a" "#,
            r#"<w:commentRangeStart w:id="0"/>"#,
        ],
    );
    let added = around(xml, "Added.", "<w:ins");
    has(
        added,
        &[r#"w:author="Ada Lane" w:date="2024-03-05T10:30:00Z""#],
    );
    let at = xml.find("<w:delText").unwrap();
    has(&xml[at..], &["Removed.</w:delText>"]);
    assert!(all.track_changes);
}

#[test]
fn text_deleted_over_two_paragraphs_stays_in_two() {
    let changes = r#"<text:tracked-changes><text:changed-region text:id="a"><text:deletion><office:change-info><dc:creator>Ada</dc:creator></office:change-info><text:p>end one</text:p><text:p>start two</text:p></text:deletion></text:changed-region></text:tracked-changes>"#;
    let xml = body(
        "",
        &format!(r#"{changes}<text:p>Kept <text:change text:change-id="a"/>rest</text:p>"#),
    );
    assert_eq!(xml.matches("</w:p>").count(), 2);
    assert_eq!(xml.matches("<w:delText").count(), 2);
    assert!(xml.find("end one") < xml.find("</w:p>"));
}

#[test]
fn lists_keep_their_numbers() {
    let all = parts(&whole());
    let xml = &all.body.xml;
    let number = |text: &str| {
        let of = around(xml, text, "<w:p>");
        let id = of.split("<w:numId w:val=\"").nth(1)?;
        id.split('"').next()?.parse::<usize>().ok()
    };
    assert_eq!(number("First"), number("Second"));
    assert_eq!(number("First"), number("Third"), "the list goes on");
    assert_eq!(number("More of the first"), None, "an item has one number");
    has(
        around(xml, "More of the first", "<w:p>"),
        &[r#"<w:ind w:left="720" w:firstLine="0"/>"#],
    );
    has(around(xml, "Inner", "<w:p>"), &[r#"<w:ilvl w:val="1"/>"#]);
    let start = |text: &str| {
        let list = &all.list_uses[number(text).unwrap() - 1];
        list.changes.first().and_then(|c| c.1)
    };
    assert_eq!((start("Ninth"), start("First again")), (Some(9), Some(1)));
    assert_eq!(start("First"), None);
}

#[test]
fn a_heading_has_the_number_of_the_outline() {
    let outline = r#"<office:styles><style:style style:name="H" style:family="paragraph"/><text:outline-style style:name="Outline"><text:outline-level-style text:level="1" style:num-format=""/><text:outline-level-style text:level="2" style:num-format="1" style:num-suffix="."/></text:outline-style></office:styles>"#;
    let text = r#"<text:h text:outline-level="1">Plain</text:h><text:h text:outline-level="2">Counted</text:h><text:h text:outline-level="2" text:is-list-header="true">Without</text:h>"#;
    let xml = parts(&file(&content("", text), &shared(outline), &[]))
        .body
        .xml;
    assert!(!around(&xml, "Plain", "<w:p>").contains("numPr"));
    has(
        around(&xml, "Counted", "<w:p>"),
        &[r#"<w:ilvl w:val="1"/>"#, r#"<w:outlineLvl w:val="1"/>"#],
    );
    assert!(!around(&xml, "Without", "<w:p>").contains("numPr"));
}

#[test]
fn tables_keep_merged_cells_borders_and_tables_inside() {
    let xml = parts(&whole()).body.xml;
    let table = &xml[xml.find("<w:tbl>").unwrap()..];
    has(
        around(table, "Rooms", "<w:tc>"),
        &[
            r#"<w:tcW w:w="5760" w:type="dxa"/><w:gridSpan w:val="2"/>"#,
            r#"w:fill="DDEBF7""#,
            r#"<w:vAlign w:val="center"/>"#,
            r#"<w:top w:val="single" w:sz="4" w:space="0" w:color="000000"/>"#,
        ],
    );
    has(around(table, "City", "<w:tr>"), &["<w:tblHeader/>"]);
    has(
        around(table, "Tall", "<w:tc>"),
        &[r#"<w:vMerge w:val="restart"/>"#],
    );
    assert_eq!(table.matches("<w:vMerge/>").count(), 1);
    // The inner table is as wide as its cell, not as wide as it says.
    has(
        around(table, "in1", "<w:tc>"),
        &[r#"<w:tcW w:w="1382" w:type="dxa"/>"#],
    );
}

#[test]
fn rows_without_their_covered_cells_still_line_up() {
    let row = |cells: &str| format!("<table:table-row>{cells}</table:table-row>");
    let cell = |more: &str, text: &str| {
        format!("<table:table-cell {more}><text:p>{text}</text:p></table:table-cell>")
    };
    let table = [
        r#"<table:table><table:table-column table:number-columns-repeated="3"/>"#.to_owned(),
        row(&(cell(
            r#"table:number-rows-spanned="2" table:number-columns-spanned="2""#,
            "Big",
        ) + &cell("", "a"))),
        row(&cell("", "b")),
        "</table:table>".into(),
    ];
    let xml = body("", &table.concat());
    // No row needs the line between the first two columns.
    assert_eq!(
        xml.matches(r#"<w:tcW w:w="6000" w:type="dxa"/>"#).count(),
        2
    );
    assert_eq!(
        xml.matches(r#"<w:tcW w:w="3000" w:type="dxa"/>"#).count(),
        2
    );
    let below = &xml[xml.find("<w:vMerge/>").unwrap()..];
    assert_eq!(words(below), "\nb");
}

#[test]
fn pages_have_their_size_and_headers() {
    let all = parts(&whole());
    let bands: Vec<_> = all.bands.iter().map(|b| words(&b.1.xml)).collect();
    assert_eq!(bands, ["All pages, page 1", "First page header", ""]);
    has(&all.bands[0].1.xml, &[" PAGE ", r#"<w:jc w:val="right"/>"#]);
    let xml = &all.body.xml;
    let sections: Vec<_> = xml.split("<w:sectPr>").skip(1).collect();
    assert_eq!(sections.len(), 3);
    has(
        sections[0],
        &[r#"<w:pgSz w:w="11906" w:h="16838"/>"#, "<w:titlePg/>"],
    );
    has(
        sections[1],
        &[
            r#"w:val="continuous""#,
            r#"<w:cols w:num="2" w:sep="1" w:space="432"/>"#,
        ],
    );
    assert!(!sections[2].starts_with("<w:cols"));
    has(
        around(xml, "On the second page.", "<w:p>"),
        &["<w:pageBreakBefore/>"],
    );
    has(
        &all.section,
        &[
            r#"w:orient="landscape""#,
            r#"<w:pgNumType w:fmt="lowerRoman" w:start="7"/>"#,
        ],
    );
    assert_eq!(drawn(&whole()), 3);
}

#[test]
fn drawings_keep_their_place_and_nothing_is_fetched() {
    let (all, notes) = read(&whole()).unwrap().unwrap();
    assert_eq!(notes, ["1 picture is left out because it can't be read."]);
    let xml = &all.body.xml;
    let anchors: Vec<_> = xml.split("<wp:anchor ").skip(1).collect();
    assert_eq!(anchors.len(), 2);
    has(
        anchors[0],
        &[
            "<wp:align>right</wp:align>",
            r#"<wp:wrapSquare wrapText="left"/>"#,
            "Text in a box",
            r#"<a:srgbClr val="FFF2CC"/>"#,
        ],
    );
    has(
        anchors[1],
        &[r#"behindDoc="1""#, r#"prst="rightArrow""#, "<wp:wrapNone/>"],
    );
    has(
        xml,
        &[r#"descr="Logo""#, r#"<wp:extent cx="274320" cy="137160"/>"#],
    );
}

#[test]
fn pictures_are_cut_and_turned_and_groups_come_apart() {
    let styles = r#"<style:style style:name="c" style:family="graphic"><style:graphic-properties fo:clip="rect(0in, 0.25in, 0.1in, 0in)"/></style:style>"#;
    // At 96 pixels to the inch, the picture is 1 by 0.5 inches.
    let image = r#"<draw:image xlink:href="./Pictures/a.png"/>"#;
    let text = format!(
        r#"<text:p><draw:frame draw:style-name="c" text:anchor-type="as-char" svg:width="1in" svg:height="1in">{image}</draw:frame><draw:frame text:anchor-type="paragraph" svg:width="2in" svg:height="1in" draw:transform="rotate (1.5707963) translate (1in 3in)">{image}</draw:frame><draw:g text:anchor-type="paragraph"><draw:rect svg:x="1in" svg:y="1in" svg:width="1in" svg:height="1in"><text:p>In a group</text:p></draw:rect><draw:line svg:x1="3in" svg:y1="1in" svg:x2="1in" svg:y2="2in"/></draw:g><draw:frame><draw:object xlink:href="./Object 1"/>{image}</draw:frame></text:p>"#
    );
    let picture = png(96, 48);
    let bytes = file(&content(styles, &text), "", &[("Pictures/a.png", &picture)]);
    let (all, notes) = read(&bytes).unwrap().unwrap();
    let xml = &all.body.xml;
    assert_eq!(notes, ["Embedded objects show as pictures."]);
    assert_eq!(
        xml.matches(r#"r:embed="rIdM0""#).count(),
        3,
        "the same picture is in the file once"
    );
    has(xml, &[r#"<a:srcRect l="0" t="0" r="25000" b="20000"/>"#]);
    let turned = xml.split("<wp:anchor ").nth(1).unwrap();
    // A quarter turn to the left, with the bottom left corner where the top left one was.
    has(
        turned,
        &[
            r#"rot="16200000""#,
            "<wp:posOffset>457200</wp:posOffset>",
            "<wp:posOffset>1371600</wp:posOffset>",
        ],
    );
    has(xml, &["In a group", r#"flipH="1""#, r#"prst="line""#]);
}

#[test]
fn files_of_apple_programs_look_as_they_do_there() {
    // From what textutil writes. The mark stands at the first tab.
    let styles = r#"<style:style style:name="P5" style:family="paragraph"><style:paragraph-properties fo:margin-left="0.5000in" fo:text-indent="-0.5000in"><style:tab-stops><style:tab-stop style:position="0.1528in"/><style:tab-stop style:position="0.5000in"/></style:tab-stops></style:paragraph-properties></style:style><text:list-style style:name="L1"><text:list-level-style-bullet text:level="1" text:bullet-char="•"><style:list-level-properties text:space-before="0.25in" text:min-label-width="0.25in"/></text:list-level-style-bullet></text:list-style>"#;
    let text = r#"<text:list text:style-name="L1"><text:list-item><text:p text:style-name="P5">Dot</text:p></text:list-item></text:list>"#;
    let about = format!(
        "<office:document-meta {NAMES}><office:meta><meta:generator>CocoaODFWriter/2775.4</meta:generator></office:meta></office:document-meta>"
    );
    let bytes = file(
        &content(styles, text),
        "",
        &[("meta.xml", about.as_bytes())],
    );
    let xml = parts(&bytes).body.xml;
    has(
        around(&xml, "Dot", "<w:p>"),
        &["<w:numPr>", r#"<w:ind w:left="720" w:hanging="500"/>"#],
    );
}

#[test]
fn the_text_of_a_document_can_be_searched_and_read() {
    let made = to_docx(&whole()).unwrap().unwrap();
    let docx = Docx::open(&made.bytes).unwrap();
    let all = reading::to_markdown(&docx);
    has(&all, &["# The plan", "bold", "Rooms"]);
    assert!(!all.contains("secret") && !all.contains("Removed."));
    let text = plain::text(&whole()).unwrap().unwrap();
    has(&text, &["The plan", "Rooms"]);
}

#[test]
fn a_document_with_a_password_says_so() {
    let list = b"<manifest:file-entry><manifest:encryption-data/></manifest:file-entry>";
    let bytes = file("not readable", "", &[("META-INF/manifest.xml", list)]);
    let error = to_docx(&bytes).unwrap().unwrap_err();
    assert!(error.contains("password"), "{error}");
    assert_eq!(plain::text(&bytes).unwrap().unwrap_err(), error);
}

#[test]
fn a_document_that_is_too_long_is_not_cut_short() {
    let bold = r#"<style:style style:name="B" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>"#;
    let text = r#"a<text:span text:style-name="B">b</text:span>"#.repeat(150_000);
    let bytes = file(&content(bold, &format!("<text:p>{text}</text:p>")), "", &[]);
    let error = to_docx(&bytes).unwrap().unwrap_err();
    assert!(error.contains("too long"), "{error}");
}

#[test]
fn damaged_and_hostile_files_do_no_harm() {
    let text = content(STYLES, BODY);
    let pages = shared(SHARED);
    // Moves values to other places, so that the file still reads as XML.
    let values = |source: &str| -> Vec<(usize, usize)> {
        let quotes: Vec<usize> = source.match_indices('"').map(|m| m.0).collect();
        quotes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[a, b]| (a + 1, *b))
            .collect()
    };
    let odd = [
        "-99999999in",
        "99999999999999",
        "NaN%",
        "",
        "1e308pt",
        "#",
        "0",
    ];
    let mut seed = 7_u64;
    let mut next = |below: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % below
    };
    for _ in 0..200 {
        let mut both = [text.clone(), pages.clone()];
        for source in &mut both {
            for _ in 0..12 {
                let all = values(source);
                let (from, to) = (all[next(all.len())], all[next(all.len())]);
                let new = match next(2) {
                    0 => odd[next(odd.len())].to_owned(),
                    _ => source[from.0..from.1].to_owned(),
                };
                source.replace_range(to.0..to.1, &new);
            }
        }
        let bytes = file(&both[0], &both[1], &[("Pictures/a.png", b"no picture")]);
        if let Some(Ok(made)) = to_docx(&bytes) {
            Docx::open(&made.bytes).unwrap();
            drawn(&bytes);
        }
    }
    let nest = |name: &str, deep: usize| {
        format!("<{name}>").repeat(deep) + &format!("</{name}>").repeat(deep)
    };
    let wide = r#"<table:table><table:table-row table:number-rows-repeated="99999999"><table:table-cell table:number-columns-repeated="99999999" table:number-rows-spanned="99999999"/></table:table-row></table:table>"#;
    let circle = r#"<style:style style:name="A" style:family="paragraph" style:parent-style-name="B"/><style:style style:name="B" style:family="paragraph" style:parent-style-name="A"/>"#;
    let cases = [
        (String::new(), nest("text:section", 100_000)),
        (String::new(), nest("text:list", 5000)),
        (
            String::new(),
            format!("<text:p>{}</text:p>", nest("text:span", 5000)),
        ),
        (
            String::new(),
            format!("<text:p>{}</text:p>", nest("draw:g", 5000)),
        ),
        (String::new(), wide.repeat(20)),
        (
            circle.into(),
            r#"<text:p text:style-name="A">x</text:p>"#.into(),
        ),
        (String::new(), "<text:p>".into()),
        (
            String::new(),
            r#"<text:p><text:s text:c="999999999"/></text:p>"#.repeat(100),
        ),
    ];
    for (styles, body) in cases {
        let start = std::time::Instant::now();
        drop(to_docx(&file(&content(&styles, &body), "", &[])).unwrap());
        let spent = start.elapsed();
        assert!(spent.as_secs() < 60, "{spent:?}");
    }
    let bytes = whole();
    for end in (0..bytes.len()).step_by(37) {
        drop(to_docx(&bytes[..end]));
    }
}
