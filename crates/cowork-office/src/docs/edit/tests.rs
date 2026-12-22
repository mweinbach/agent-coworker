//! Edits checked through what a reader of the saved file sees.

use serde_json::{Value, json};

use super::*;
use crate::docs::content::Block;
use crate::docs::create::{NewDocument, create};
use crate::docs::read::{self, ReadOptions, to_markdown};

fn options(track: bool) -> EditOptions {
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

fn document(markdown: &str) -> Vec<u8> {
    let spec = NewDocument {
        markdown: Some(markdown.into()),
        footer: Some(BandSpec::default()),
        ..NewDocument::default()
    };
    create(&spec, options(false)).unwrap().bytes
}

/// Ids of the body's blocks.
fn ids(bytes: &[u8]) -> Vec<String> {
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

fn run(bytes: &[u8], ops: Value) -> Edited {
    run_tracked(bytes, ops, false).unwrap()
}

fn fails(bytes: &[u8], ops: Value) -> String {
    run_tracked(bytes, ops, false).map(|_| ()).unwrap_err()
}

fn body_xml(bytes: &[u8]) -> String {
    let docx = Docx::open(bytes).unwrap();
    docx.xml(&docx.main).outer(docx.body())
}

/// Puts other XML in place of the body's contents.
fn with_body(bytes: &[u8], inner: &str) -> Vec<u8> {
    let mut docx = Docx::open(bytes).unwrap();
    let main = docx.main.clone();
    let source = docx.xml(&main).write().unwrap();
    let start = source.find("<w:body>").unwrap() + 8;
    let end = source.find("<w:sectPr").unwrap();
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
