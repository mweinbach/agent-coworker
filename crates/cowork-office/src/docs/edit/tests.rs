//! Edits checked through what a reader of the saved file sees.

use serde_json::{Value, json};

use super::*;
use crate::docs::content::Block;
use crate::docs::create::{NewDocument, create};
use crate::docs::read::{self, ReadOptions, to_markdown};

pub fn options(track: bool) -> EditOptions {
    EditOptions {
        author: "Ada Editor".into(),
        date: "2026-01-02T03:04:05Z".into(),
        track: Some(track),
        pictures: HashMap::from([("dot.png".to_owned(), dot())]),
    }
}

/// A 40 by 20 pixel picture.
fn dot() -> Arc<[u8]> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 40, 20);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[90; 800]).unwrap();
    writer.finish().unwrap();
    out.into()
}

pub fn document(markdown: &str) -> Vec<u8> {
    let spec = NewDocument {
        markdown: Some(markdown.into()),
        footer: Some(BandSpec::default()),
        ..NewDocument::default()
    };
    create(&spec, options(false)).unwrap().bytes
}

/// Ids of the body's blocks.
pub fn ids(bytes: &[u8]) -> Vec<String> {
    let docx = Docx::open(bytes).unwrap();
    docx.body_blocks()
        .iter()
        .map(|b| b.id().to_owned())
        .collect()
}

fn text(bytes: &[u8]) -> String {
    to_markdown(&Docx::open(bytes).unwrap())
}

fn run_tracked(bytes: &[u8], ops: Value, track: bool) -> Result<Edited, String> {
    let edited = apply(bytes, &read_ops(&ops)?, options(track))?;
    // Whatever the edit was, the result must lay out.
    crate::docs::layout(&edited.bytes, "a.docx", crate::render::PageSelection::ALL).unwrap();
    Ok(edited)
}

pub fn run(bytes: &[u8], ops: Value) -> Edited {
    run_tracked(bytes, ops, false).unwrap()
}

fn fails(bytes: &[u8], ops: Value) -> String {
    run_tracked(bytes, ops, false).map(|_| ()).unwrap_err()
}

pub fn body_xml(bytes: &[u8]) -> String {
    let docx = Docx::open(bytes).unwrap();
    docx.xml(&docx.main).outer(docx.body())
}

/// Puts other XML in place of the body's contents.
pub fn with_body(bytes: &[u8], inner: &str) -> Vec<u8> {
    let mut docx = Docx::open(bytes).unwrap();
    let main = docx.main.clone();
    let source = docx.xml(&main).write().unwrap();
    let start = source.find("<w:body>").unwrap() + 8;
    let end = source.rfind("<w:sectPr").unwrap();
    let new = format!("{}{inner}{}", &source[..start], &source[end..]);
    docx.package.put(&main, new.into_bytes());
    docx.package.save().unwrap()
}

#[test]
fn an_edit_leaves_everything_else_as_it_was() {
    let odd = r#"<w:p w:rsidR="00AA11BB"><w:pPr><w:spacing w:after = '0'/></w:pPr><w:r><w:t>Keep &#x201C;me&#x201D;</w:t></w:r><x:thing xmlns:x="urn:other" x:a="1"><x:b/></x:thing></w:p>"#;
    let bytes = with_body(
        &document("x"),
        &format!("{odd}<w:p><w:r><w:t>Change me</w:t></w:r></w:p>"),
    );
    let id = ids(&bytes)[1].clone();
    let edited = run(
        &bytes,
        json!([{"op": "set_text", "block": id, "text": "Changed"}]),
    );
    let xml = body_xml(&edited.bytes);
    assert!(xml.contains(r#"<w:pPr><w:spacing w:after = '0'/></w:pPr><w:r><w:t>Keep &#x201C;me&#x201D;</w:t></w:r><x:thing xmlns:x="urn:other" x:a="1"><x:b/></x:thing>"#), "{xml}");
    assert!(text(&edited.bytes).contains("Changed"));
    // Ids given out before the edit still work after it.
    assert_eq!(ids(&edited.bytes)[1], id);
}

#[test]
fn set_text_keeps_the_formatting_of_words_that_stay() {
    let bytes = document("The **quick** fox [jumps](https://example.com/) over it.");
    let id = &ids(&bytes)[0];
    let edited = run(
        &bytes,
        json!([{"op": "set_text", "block": id, "text": "The quick red fox jumps over them."}]),
    );
    let docx = Docx::open(&edited.bytes).unwrap();
    let Block::Para(p) = &docx.body_blocks()[0] else {
        panic!("not a paragraph");
    };
    assert_eq!(p.text, "The quick red fox jumps over them.");
    let bold: String = p
        .pieces
        .iter()
        .filter(|x| x.props.bold == Some(true))
        .map(|x| &p.text[x.start..x.end])
        .collect();
    let link: String = p
        .pieces
        .iter()
        .filter(|x| x.link.is_some())
        .map(|x| &p.text[x.start..x.end])
        .collect();
    assert_eq!((bold.as_str(), link.as_str()), ("quick", "jumps"));
}

#[test]
fn replace_text_works_across_runs_and_counts() {
    let bytes = document(
        "Acme **Cor**poration and acme corporation.\n\n| Acme Corporation | 2 |\n|---|---|\n| x | y |",
    );
    let edited = run(
        &bytes,
        json!([{"op": "replace_text", "find": "Acme Corporation", "replace": "Zenith", "expect": 3}]),
    );
    assert_eq!(text(&edited.bytes).matches("Zenith").count(), 3);
    let error = fails(
        &bytes,
        json!([{"op": "replace_text", "find": "Acme Corporation", "replace": "Z", "match_case": true, "expect": 3}]),
    );
    assert!(error.contains("found 2"), "{error}");
    let swapped = run(
        &bytes,
        json!([{"op": "replace_text", "find": r"(\w+) and (\w+)", "replace": "$2 and $1", "regex": true}]),
    );
    assert!(
        text(&swapped.bytes).contains("acme and Corporation"),
        "{}",
        text(&swapped.bytes)
    );
    assert!(
        fails(
            &bytes,
            json!([{"op": "replace_text", "find": "absent", "replace": ""}])
        )
        .contains("not found")
    );
}

#[test]
fn blocks_can_be_inserted_moved_replaced_and_deleted() {
    let bytes = document("One\n\nTwo\n\nThree\n\nFour");
    let b = ids(&bytes);
    let edited = run(
        &bytes,
        json!([
            {"op": "move", "block": b[0], "to": b[1], "after": b[3]},
            {"op": "replace", "block": b[2], "markdown": "## New\n\n- a\n- b"},
            {"op": "insert", "at": "start", "blocks": [{"type": "paragraph", "runs": [{"text": "Zero", "italic": true}]}]},
            {"op": "delete", "block": b[3]},
        ]),
    );
    let shown = text(&edited.bytes);
    assert_eq!(shown, "Zero\n\n## New\n\n- a\n- b\n\nOne\n\nTwo\n");
    assert_eq!(edited.outcomes[1].blocks.len(), 3);
}

#[test]
fn a_failed_operation_says_which_and_why() {
    let bytes = document("One");
    let id = &ids(&bytes)[0];
    let error = fails(
        &bytes,
        json!([
            {"op": "set_text", "block": id, "text": "Two"},
            {"op": "set_text", "block": "DEADBEEF", "text": "x"},
        ]),
    );
    assert!(
        error.contains("operations[1]") && error.contains("DEADBEEF"),
        "{error}"
    );
    let error = fails(&bytes, json!([{"op": "set_text", "block": id, "txt": "x"}]));
    assert!(
        error.contains("operations[0] (set_text)") && error.contains("txt"),
        "{error}"
    );
    let error = fails(
        &bytes,
        json!([{"op": "format_paragraph", "block": id, "paragraph_format": {"style": "Nope"}}]),
    );
    assert!(
        error.contains("Heading") || error.contains("Quote"),
        "{error}"
    );
}

#[test]
fn typing_splitting_and_joining() {
    let bytes = document("Hello **world**");
    let id = &ids(&bytes)[0];
    let edited = run(
        &bytes,
        json!([
            {"op": "insert_text", "block": id, "offset": 11, "text": "!"},
            {"op": "insert_text", "block": id, "offset": 0, "text": "Oh. "},
            {"op": "split_block", "block": id, "offset": 11},
            {"op": "delete_text", "block": id, "start": 0, "end": 4},
        ]),
    );
    assert_eq!(text(&edited.bytes), "Hello w\n\norld!\n");
    let joined = run(&edited.bytes, json!([{"op": "join_blocks", "block": id}]));
    assert_eq!(text(&joined.bytes), "Hello world!\n");
    let docx = Docx::open(&joined.bytes).unwrap();
    let Block::Para(p) = &docx.body_blocks()[0] else {
        panic!("not a paragraph");
    };
    let bold: String = p
        .pieces
        .iter()
        .filter(|x| x.props.bold == Some(true))
        .map(|x| &p.text[x.start..x.end])
        .collect();
    assert_eq!(bold, "world!");
}

#[test]
fn enter_at_the_end_of_a_heading_starts_body_text() {
    let bytes = document("Intro\n\n## Head\n\nBody");
    let id = &ids(&bytes)[1];
    let edited = run(
        &bytes,
        json!([
            {"op": "split_block", "block": id, "offset": 4},
        ]),
    );
    let new = &edited.outcomes[0].blocks[1];
    let typed = run(
        &edited.bytes,
        json!([{"op": "insert_text", "block": new, "offset": 0, "text": "After"}]),
    );
    assert_eq!(text(&typed.bytes), "Intro\n\n## Head\n\nAfter\n\nBody\n");
}

#[test]
fn text_after_a_link_or_page_number_is_outside_it() {
    let bytes = document("See [here](https://example.com/)");
    let id = &ids(&bytes)[0];
    let edited = run(
        &bytes,
        json!([{"op": "insert_text", "block": id, "offset": 8, "text": " now"}]),
    );
    let docx = Docx::open(&edited.bytes).unwrap();
    let Block::Para(p) = &docx.body_blocks()[0] else {
        panic!("not a paragraph");
    };
    let last = p.pieces.last().unwrap();
    assert_eq!(&p.text[last.start..last.end], " now");
    assert_eq!((last.link.is_none(), last.props.underline), (true, None));
}

/// Tracked edits, once accepted, give what plain edits give, and once rejected give the original.
#[test]
fn tracked_changes_accept_and_reject_cleanly() {
    let source = "Intro with **bold** and [link](https://example.com/) text.\n\nSecond paragraph.\n\n- item one\n- item two\n\n| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\nLast one.";
    let bytes = document(source);
    let b = ids(&bytes);
    let cases = [
        json!([{"op": "set_text", "block": b[0], "text": "Intro with bold words and a link."}]),
        json!([{"op": "replace_text", "find": "paragraph", "replace": "passage"}, {"op": "delete", "block": b[2]}]),
        json!([{"op": "insert", "after": b[1], "markdown": "New one\n\nNew two"}, {"op": "delete", "block": b[0], "to": b[1]}]),
        json!([{"op": "move", "block": b[1], "after": b[3]}]),
        json!([{"op": "set_cells", "table": b[4], "cells": [{"row": 2, "column": 1, "text": "one"}]}, {"op": "insert_rows", "table": b[4], "after_row": 2, "rows": [["5", "6"]]}, {"op": "delete_rows", "table": b[4], "row": 4}]),
        json!([{"op": "split_block", "block": b[1], "offset": 6}]),
        json!([{"op": "join_blocks", "block": b[0]}]),
        json!([{"op": "format_text", "block": b[0], "find": "Intro", "text_format": {"bold": true}}, {"op": "format_paragraph", "block": b[1], "paragraph_format": {"align": "center"}}]),
        json!([{"op": "replace", "block": b[0], "markdown": "# Fresh"}]),
    ];
    for case in cases {
        let plain = run_tracked(&bytes, case.clone(), false).unwrap();
        let tracked = run_tracked(&bytes, case.clone(), true).unwrap();
        let listed = changes(&tracked.docx);
        assert!(
            !listed.is_empty() && listed.iter().all(|c| c.author == "Ada Editor"),
            "{case}"
        );
        let accepted = run(&tracked.bytes, json!([{"op": "accept_changes"}]));
        assert_eq!(text(&accepted.bytes), text(&plain.bytes), "accept {case}");
        assert!(changes(&accepted.docx).is_empty(), "{case}");
        let rejected = run(&tracked.bytes, json!([{"op": "reject_changes"}]));
        assert_eq!(text(&rejected.bytes), text(&bytes), "reject {case}");
        assert!(changes(&rejected.docx).is_empty(), "{case}");
    }
}

/// Files from other programs can use one id for all changes.
#[test]
fn changes_that_share_an_id_are_settled_one_at_a_time() {
    let bytes = document("one two three");
    let ops = json!([
        {"op": "replace_text", "find": "one", "replace": "1"},
        {"op": "replace_text", "find": "three", "replace": "3"}
    ]);
    let mut docx = run_tracked(&bytes, ops, true).unwrap().docx;
    let main = docx.main.clone();
    let xml = docx.xml_mut(&main);
    for node in xml.descendants(xml.root()) {
        if change_kind(xml, node).is_some() {
            xml.set_attr(node, "id", "0");
        }
    }
    let bytes = docx.save().unwrap();
    let listed = changes(&Docx::open(&bytes).unwrap());
    let names: std::collections::HashSet<&String> = listed.iter().map(|c| &c.id).collect();
    assert_eq!((listed.len(), names.len()), (4, 4));
    // Each id keeps naming the same change while the operations run, and when read again.
    let first: Vec<&String> = listed[..2].iter().map(|c| &c.id).collect();
    let last: Vec<&String> = listed[2..].iter().map(|c| &c.id).collect();
    let edited = run(
        &bytes,
        json!([{"op": "accept_changes", "changes": first}, {"op": "reject_changes", "changes": last}]),
    );
    assert_eq!(text(&edited.bytes).trim(), "1 two three");
}

#[test]
fn tables_can_be_reshaped() {
    let bytes = document("| A | B | C |\n|---|---|---|\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |");
    let t = &ids(&bytes)[0];
    let edited = run(
        &bytes,
        json!([
            {"op": "insert_columns", "table": t, "after_column": 1, "columns": [["X", "x1", "x2"]]},
            {"op": "insert_rows", "table": t, "after_row": 3, "rows": [["7", "", "8", {"text": "9", "fill": "FFEECC"}]]},
            {"op": "delete_columns", "table": t, "column": 3},
            {"op": "set_cells", "table": t, "cells": [{"row": 1, "column": 1, "text": "First"}]},
        ]),
    );
    assert_eq!(
        text(&edited.bytes),
        "| First | X | C |\n| --- | --- | --- |\n| 1 | x1 | 3 |\n| 4 | x2 | 6 |\n| 7 |  | 9 |\n"
    );
    let merged = run(
        &edited.bytes,
        json!([
            {"op": "merge_cells", "table": t, "row": 2, "column": 1, "row_count": 2, "column_count": 2},
        ]),
    );
    let docx = Docx::open(&merged.bytes).unwrap();
    let shown = read::blocks(&docx, &ReadOptions::default()).unwrap();
    assert!(
        shown.contains("r2 | 1 / x1 / 4 / x2 | < | 3\n    r3 | ^ | < | 6"),
        "{shown}"
    );
    // Rows added inside a merged cell join it, and the merge outlives its first row.
    let grown = run(
        &merged.bytes,
        json!([
            {"op": "insert_rows", "table": t, "after_row": 2, "count": 1},
            {"op": "delete_rows", "table": t, "row": 2},
            {"op": "unmerge_cells", "table": t, "row": 2, "column": 1},
        ]),
    );
    assert!(
        text(&grown.bytes).contains("| 1 / x1 / 4 / x2 |  |  |"),
        "{}",
        text(&grown.bytes)
    );
    let error = fails(
        &bytes,
        json!([{"op": "set_cells", "table": t, "cells": [{"row": 9, "column": 1, "text": ""}]}]),
    );
    assert!(error.contains("3 rows and 3 columns"), "{error}");
}

#[test]
fn a_table_id_works_through_a_list_of_operations() {
    let bytes = document("| A |\n|---|\n| 1 |");
    let t = &ids(&bytes)[0];
    let edited = run(
        &bytes,
        json!([
            {"op": "insert_rows", "table": t, "after_row": 0, "rows": [["top"]]},
            {"op": "set_cells", "table": t, "cells": [{"row": 3, "column": 1, "text": "2"}]},
        ]),
    );
    assert!(text(&edited.bytes).starts_with("| top |\n| --- |\n| A |\n| 2 |"));
    let now = &edited.outcomes[1].blocks[0];
    assert!(ids(&edited.bytes).contains(now));
}

#[test]
fn comments_have_threads() {
    let bytes = document("Check this number: 42.");
    let id = &ids(&bytes)[0];
    let edited = run(
        &bytes,
        json!([
            {"op": "add_comment", "block": id, "find": "42", "text": "Source?"},
            {"op": "reply_comment", "comment": "0", "text": "The annual report."},
            {"op": "resolve_comment", "comment": "0"},
            {"op": "add_comment", "block": id, "text": "Whole block"},
        ]),
    );
    let found = comments(&edited.docx);
    assert_eq!(found.len(), 3);
    assert_eq!((found[0].quote.as_str(), found[0].resolved), ("42", true));
    assert_eq!(
        (found[1].parent.as_deref(), found[1].text.as_str()),
        (Some("0"), "The annual report.")
    );
    assert_eq!(found[2].block.as_deref(), Some(id.as_str()));
    let after = run(
        &edited.bytes,
        json!([{"op": "delete_comment", "comment": "0"}]),
    );
    let left = comments(&after.docx);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].text, "Whole block");
    // Deleting the text takes its comment along.
    let gone = run(
        &after.bytes,
        json!([{"op": "insert", "after": id, "markdown": "x"}, {"op": "delete", "block": id}]),
    );
    assert!(comments(&gone.docx).is_empty());
    assert!(!body_xml(&gone.bytes).contains("comment"));
}

#[test]
fn lists_continue_and_restart() {
    let bytes = document("1. a\n2. b\n\npause\n\nc\n\nd");
    let b = ids(&bytes);
    let edited = run(
        &bytes,
        json!([
            {"op": "set_list", "block": b[3], "to": b[4], "kind": "number"},
            {"op": "set_list", "block": b[2], "kind": "number"},
            {"op": "set_list", "block": b[4], "kind": "bullet", "level": 1},
        ]),
    );
    assert_eq!(text(&edited.bytes), "1. a\n2. b\n3. pause\n1. c\n  - d\n");
    let off = run(
        &edited.bytes,
        json!([{"op": "set_list", "block": b[0], "to": b[4], "kind": "none"}]),
    );
    assert_eq!(text(&off.bytes), "a\n\nb\n\npause\n\nc\n\nd\n");
}

#[test]
fn a_table_of_contents_lists_headings_with_their_pages() {
    let bytes = document("Intro\n\n# First\n\ntext\n\n# Second\n\n## Part");
    let b = ids(&bytes);
    let edited = run(
        &bytes,
        json!([
            {"op": "insert", "at": "start", "blocks": [{"type": "table_of_contents"}]},
            {"op": "insert", "before": b[3], "blocks": [{"type": "page_break"}]},
            {"op": "set_text", "block": b[1], "text": "Renamed"},
        ]),
    );
    let shown = text(&edited.bytes);
    assert!(
        shown.starts_with("Contents\n\nRenamed\t1\n\nSecond\t2\n\nPart\t2\n"),
        "{shown}"
    );
    let again = run(
        &edited.bytes,
        json!([
            {"op": "delete", "block": b[4]},
            {"op": "update_table_of_contents"},
        ]),
    );
    assert!(
        text(&again.bytes).starts_with("Contents\n\nRenamed\t1\n\nSecond\t2\n\nIntro"),
        "{}",
        text(&again.bytes)
    );
}

#[test]
fn sections_headers_and_page_setup() {
    let bytes = document("Portrait\n\nWide\n\nPortrait again");
    let b = ids(&bytes);
    let edited = run(
        &bytes,
        json!([
            {"op": "insert", "after": b[0], "blocks": [{"type": "section_break", "page": {"orientation": "landscape"}}]},
            {"op": "insert", "after": b[1], "blocks": [{"type": "section_break", "page": {"orientation": "portrait"}}]},
            {"op": "set_header", "content": {"left": "Report", "right": "{PAGE} of {NUMPAGES}"}},
            {"op": "page_setup", "section": 2, "page": {"size": "a4", "margin_left": 50}},
        ]),
    );
    let sections = edited.docx.sections();
    let wide: Vec<bool> = sections.iter().map(|s| s.width > s.height).collect();
    assert_eq!(wide, [false, true, false]);
    assert_eq!(sections[1].margins[1], 50.0);
    assert!(sections.iter().all(|s| s.headers.len() == 1));
    let laid =
        crate::docs::layout(&edited.bytes, "a.docx", crate::render::PageSelection::ALL).unwrap();
    assert_eq!(laid.total, 3);
    let words = laid.pages[2].page.text();
    let words: Vec<&str> = words.split_whitespace().collect();
    assert_eq!(words[..4].join(" "), "Report 3 of 3");
}

#[test]
fn deleting_the_end_of_a_section_keeps_the_section() {
    let bytes = document("One\n\nTwo\n\nThree");
    let b = ids(&bytes);
    let split = run(
        &bytes,
        json!([{"op": "insert", "after": b[1], "blocks": [{"type": "section_break", "page": {"orientation": "landscape"}}]}]),
    );
    let ending = &split.outcomes[0].blocks[0];
    let edited = run(&split.bytes, json!([{"op": "delete", "block": ending}]));
    let sections = edited.docx.sections();
    assert_eq!(sections.len(), 2);
    assert!(sections[0].width < sections[0].height && sections[1].width > sections[1].height);
    assert_eq!(text(&edited.bytes), "One\n\nTwo\n\nThree\n");
}

#[test]
fn pictures_notes_and_styles() {
    let bytes = document("Look");
    let id = &ids(&bytes)[0];
    let edited = run(
        &bytes,
        json!([
            {"op": "insert", "after": id, "blocks": [{"type": "image", "path": "dot.png", "alt": "A dot", "caption": "Figure 1"}]},
            {"op": "add_footnote", "block": id, "text": "A source."},
            {"op": "define_style", "name": "Lead", "based_on": "Normal", "text_format": {"size": 14, "color": "#336699"}, "paragraph_format": {"space_after": 20}},
            {"op": "format_paragraph", "block": id, "paragraph_format": {"style": "Lead"}},
        ]),
    );
    let shown = text(&edited.bytes);
    assert!(
        shown.contains("Look[^1]")
            && shown.contains("[picture: A dot]")
            && shown.contains("[^1]: A source."),
        "{shown}"
    );
    let picture = format!("{}#1", edited.outcomes[0].blocks[0]);
    let resized = run(
        &edited.bytes,
        json!([
            {"op": "format_image", "image": picture, "width": 90, "alt": "Bigger"},
            // Pictures and notes stay when only the words change.
            {"op": "set_text", "block": id, "text": "See"},
        ]),
    );
    let docx = &resized.docx;
    let shown = read::blocks(docx, &ReadOptions::default()).unwrap();
    assert!(
        shown.contains("90 x 45 pt: Bigger") && shown.contains("<Lead> See[^1]"),
        "{shown}"
    );
    let without = run(
        &resized.bytes,
        json!([{"op": "delete_image", "image": picture}]),
    );
    assert!(!text(&without.bytes).contains("picture"));
}

#[test]
fn signed_documents_are_refused_and_untouched_ones_stay_identical() {
    let bytes = document("One");
    let mut docx = Docx::open(&bytes).unwrap();
    assert_eq!(docx.save().unwrap(), bytes);
    let id = &ids(&bytes)[0];
    docx.package
        .put("_xmlsignatures/sig1.xml", b"<x/>".to_vec());
    let signed = docx.package.save().unwrap();
    assert!(
        fails(
            &signed,
            json!([{"op": "set_text", "block": id, "text": "x"}])
        )
        .contains("signed")
    );
}

/// A paragraph with these runs, or other XML, in it.
pub fn para(inner: &str) -> String {
    format!("<w:p>{inner}</w:p>")
}

pub fn words(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

pub fn field_mark(kind: &str) -> String {
    format!(r#"<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>"#)
}

/// A field over three paragraphs, with `after` behind its end.
fn long_field(code: &str, after: &str) -> String {
    let start = format!(
        r#"{}<w:r><w:instrText xml:space="preserve"> {code} </w:instrText></w:r>{}{}"#,
        field_mark("begin"),
        field_mark("separate"),
        words("Entry one")
    );
    let end = format!("{}{after}", field_mark("end"));
    [start, words("Entry two"), end].map(|p| para(&p)).concat()
}

#[test]
fn original_text_in_a_split_paragraph_is_never_removed_untracked() {
    let bytes = document("Hello world\n\nlast");
    let id = &ids(&bytes)[0];
    let edited = run_tracked(
        &bytes,
        json!([{"op": "split_block", "block": id, "offset": 6}, {"op": "delete", "block": id}]),
        true,
    )
    .unwrap();
    let accepted = run(&edited.bytes, json!([{"op": "accept_changes"}]));
    assert_eq!(text(&accepted.bytes), "world\n\nlast\n");
    let rejected = run(&edited.bytes, json!([{"op": "reject_changes"}]));
    assert_eq!(text(&rejected.bytes), text(&bytes));
}

#[test]
fn splitting_and_joining_leaves_no_tracked_change() {
    let plain = [para(&words("Hello world")), para(&words("last"))].concat();
    let bytes = with_body(&document("x"), &plain);
    let id = &ids(&bytes)[0];
    let edited = run_tracked(
        &bytes,
        json!([{"op": "split_block", "block": id, "offset": 6}, {"op": "join_blocks", "block": id}]),
        true,
    )
    .unwrap();
    assert!(changes(&edited.docx).is_empty());
    assert_eq!(text(&edited.bytes), text(&bytes));
}

#[test]
fn updating_the_contents_changes_only_their_entries() {
    let heading =
        r#"<w:p><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:r><w:t>Chapter</w:t></w:r></w:p>"#;
    let update = |field: &str| {
        let bytes = with_body(&document("x"), &format!("{field}{heading}"));
        run_tracked(&bytes, json!([{"op": "update_table_of_contents"}]), false)
    };
    let code = r#"TOC \o "1-3" \u"#;
    let kept = update(&long_field(code, &words("Important"))).unwrap();
    let shown = text(&kept.bytes);
    assert!(shown.starts_with("Chapter\t1"), "{shown}");
    assert!(
        shown.contains("Important") && !shown.contains("Entry"),
        "{shown}"
    );

    let page = r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="15840" w:h="12240"/></w:sectPr></w:pPr>"#;
    let field = long_field(code, "");
    let last = field.rfind("<w:p>").unwrap();
    let ending = format!("{}{page}{}", &field[..last], &field[last + 5..]);
    assert_eq!(update(&ending).unwrap().docx.sections().len(), 2);

    // A table of figures is no list of headings.
    let figures = long_field(r#"TOC \h \z \c "Figure""#, "");
    assert!(update(&figures).is_err());
    let both = update(&format!("{figures}{field}")).unwrap();
    let shown = text(&both.bytes);
    assert!(shown.starts_with("Entry one\n\nEntry two\n"), "{shown}");
    assert_eq!(shown.matches("Entry").count(), 2, "{shown}");
}

#[test]
fn a_field_keeps_both_its_marks_or_none() {
    let field = long_field(r#"TOC \o "1-3""#, "");
    let (before, after) = (para(&words("before")), para(&words("after")));
    let bytes = with_body(&document("x"), &format!("{before}{field}{after}"));
    let b = ids(&bytes);
    let count = |bytes: &[u8]| {
        let xml = body_xml(bytes);
        ["begin", "separate", "end"].map(|k| xml.matches(&format!("\"{k}\"")).count())
    };
    for (first, last, left) in [(0, 1, 1), (1, 2, 1), (3, 4, 1), (3, 3, 1), (1, 3, 0)] {
        let ops = json!([{"op": "delete", "block": b[first], "to": b[last]}]);
        let edited = run(&bytes, ops.clone());
        assert_eq!(count(&edited.bytes), [left; 3], "{first} to {last}");
        let tracked = run_tracked(&bytes, ops, true).unwrap();
        let rejected = run(&tracked.bytes, json!([{"op": "reject_changes"}]));
        assert_eq!(text(&rejected.bytes), text(&bytes), "{first} to {last}");
        let accepted = run(&tracked.bytes, json!([{"op": "accept_changes"}]));
        assert_eq!(count(&accepted.bytes), [left; 3], "{first} to {last}");
    }
}

#[test]
fn both_halves_of_a_move_are_settled_together() {
    let who = r#"w:author="Bob" w:date="2026-01-01T00:00:00Z""#;
    let half = |id: usize, name: &str, way: &str| {
        let (text, change) = (words(name), id + 1);
        format!(
            r#"<w:move{way}RangeStart w:id="{id}" {who} w:name="{name}"/><w:move{way} w:id="{change}" {who}>{text}</w:move{way}><w:move{way}RangeEnd w:id="{id}"/>"#
        )
    };
    let moved = |id: usize, name: &str| {
        let (from, to) = (half(id, name, "From"), half(id + 2, name, "To"));
        para(&format!("{from}{}{to}", words(" mid ")))
    };
    let added = format!(r#"<w:ins w:id="90" {who}>{}</w:ins>"#, words("new"));
    let inner = [moved(10, "alpha"), moved(20, "beta"), para(&added)].concat();
    let bytes = with_body(&document("x"), &inner);
    let found = changes(&Docx::open(&bytes).unwrap());
    let kinds: Vec<_> = found.iter().map(|c| c.kind).collect();
    let pair = ["moved from here", "moved here"];
    assert_eq!(kinds, [&pair[..], &pair[..], &["insertion"][..]].concat());

    let settle = |id: &str, accept: bool| {
        let op = ["reject_changes", "accept_changes"][usize::from(accept)];
        run(&bytes, json!([{"op": op, "changes": [id]}])).bytes
    };
    assert_eq!(body_xml(&settle("90", true)).matches("Range").count(), 8);
    for id in ["11", "13"] {
        let kept = settle(id, false);
        let shown = text(&kept);
        assert!(shown.starts_with("alpha mid"), "{shown}");
        assert_eq!(shown.matches("alpha").count(), 1, "{shown}");
        assert_eq!(body_xml(&kept).matches("Range").count(), 4);
        let shown = text(&settle(id, true));
        assert!(shown.trim_start().starts_with("mid alpha"), "{shown}");
    }
}

#[test]
fn a_table_can_be_edited_after_its_first_row_or_column_is_deleted() {
    let bytes = document("| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |");
    let t = &ids(&bytes)[0];
    for first in [
        json!({"op": "delete_rows", "table": t, "row": 1}),
        json!({"op": "delete_columns", "table": t, "column": 1}),
    ] {
        let now = run(&bytes, json!([first])).outcomes[0].blocks[0].clone();
        assert_ne!(&now, t);
        for id in [t, &now] {
            let more = json!({"op": "insert_rows", "table": id, "after_row": 1, "rows": [["new"]]});
            let edited = run(&bytes, json!([first, more]));
            assert!(text(&edited.bytes).contains("| new |"));
        }
    }
}

/// A numbered list with a second level, and numbers that no other list has.
pub fn articles() -> Vec<u8> {
    let bytes = document("1. a\n   1. b\n\npause\n\nc\n\nd");
    let b = ids(&bytes);
    let ops = json!([
        {"op": "set_list", "block": b[2], "to": b[3], "kind": "number"},
        {"op": "set_list", "block": b[2], "kind": "none"},
    ]);
    let bytes = run(&bytes, ops).bytes;
    let mut docx = Docx::open(&bytes).unwrap();
    let part = "word/numbering.xml";
    let old = String::from_utf8(docx.package.read(part).unwrap().to_vec()).unwrap();
    let own = old.replace(r#"w:val="%1.""#, r#"w:val="Article %1""#);
    assert_ne!(own, old);
    docx.package.put(part, own.into_bytes());
    docx.package.save().unwrap()
}

#[test]
fn a_change_of_level_keeps_the_list() {
    let bytes = articles();
    let label = |docx: &Docx| match &docx.body_blocks()[1] {
        Block::Para(p) => p.label.as_ref().map(|l| l.text.clone()),
        Block::Table(_) => None,
    };
    let before = label(&Docx::open(&bytes).unwrap());
    let id = &ids(&bytes)[1];
    let up = json!({"op": "set_list", "block": id, "kind": "number", "level": 0});
    let down = json!({"op": "set_list", "block": id, "kind": "number", "level": 1});
    let edited = run(&bytes, json!([up]));
    assert_eq!(label(&edited.docx).as_deref(), Some("Article 2"));
    let edited = run(&bytes, json!([up, down]));
    assert_eq!(label(&edited.docx), before);
}

#[test]
fn a_comment_in_an_empty_paragraph_starts_before_it_ends() {
    let inner = [para(&words("one")), para(""), para(&words("two"))].concat();
    let bytes = with_body(&document("x"), &inner);
    let id = &ids(&bytes)[1];
    let edited = run(
        &bytes,
        json!([{"op": "add_comment", "block": id, "text": "Why?"}]),
    );
    let xml = body_xml(&edited.bytes);
    let at = |tag: &str| xml.find(tag).unwrap();
    assert!(at("commentRangeStart") < at("commentRangeEnd"), "{xml}");
    assert!(at("commentRangeEnd") < at("commentReference"), "{xml}");
    let Block::Para(two) = &edited.docx.body_blocks()[2] else {
        panic!("not a paragraph");
    };
    assert!(two.comments.is_empty());
}

#[test]
fn a_deleted_text_box_takes_its_older_form_along() {
    let content = format!("<w:txbxContent>{}</w:txbxContent>", para(&words("boxed")));
    let shape = format!(
        r#"<w:r><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml"><mc:Choice Requires="wps"><w:drawing><wp:inline><wp:extent cx="914400" cy="914400"/><wp:docPr id="1" name="Box"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:spPr/><wps:txbx>{content}</wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></mc:Choice><mc:Fallback><w:pict><v:rect style="width:72pt;height:72pt"><v:textbox>{content}</v:textbox></v:rect></w:pict></mc:Fallback></mc:AlternateContent></w:r>"#
    );
    let inner = para(&format!("{}{shape}", words("a")));
    let bytes = with_body(&document("x"), &inner);
    let id = &ids(&bytes)[0];
    let edited = run(
        &bytes,
        json!([{"op": "delete_text", "block": id, "start": 1, "end": 2}]),
    );
    let xml = body_xml(&edited.bytes);
    assert!(!xml.contains("boxed") && !xml.contains("mc:"), "{xml}");
    assert!(xml.contains(">a<"), "{xml}");
}

/// Every part of a text with a link in it can be replaced.
#[test]
fn a_replacement_may_start_or_end_in_a_link() {
    for source in [
        "ab[cd](https://example.com/)ef",
        "[ab](https://example.com/)c**d**e[f](https://example.com/2)",
    ] {
        let bytes = document(source);
        let id = &ids(&bytes)[0];
        let shown = |bytes: &[u8]| {
            let docx = Docx::open(bytes).unwrap();
            let blocks = docx.body_blocks();
            let Block::Para(p) = &blocks[0] else {
                panic!("not a paragraph");
            };
            p.text.clone()
        };
        for start in 0..6 {
            for end in start + 1..=6 {
                let find = &"abcdef"[start..end];
                let wanted = "abcdef".replace(find, "XY");
                let ops = json!([{"op": "replace_text", "find": find, "replace": "XY"}]);
                let edited = run(&bytes, ops.clone());
                assert_eq!(shown(&edited.bytes), wanted, "{source}: {find}");
                let tracked = run_tracked(&bytes, ops, true).unwrap().bytes;
                for (op, result) in [("accept_changes", &*wanted), ("reject_changes", "abcdef")] {
                    let settled = run(&tracked, json!([{ "op": op }]));
                    assert_eq!(shown(&settled.bytes), result, "{source}: {find}, {op}");
                }
            }
        }
        let edited = run(
            &bytes,
            json!([{"op": "set_text", "block": id, "text": "new"}]),
        );
        assert_eq!(shown(&edited.bytes), "new");
    }
}
