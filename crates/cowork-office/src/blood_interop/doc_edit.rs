//! Fixtures for `blood/doc_edit`, see [`super`].
//!
//! A case is a document and operations. What Rust makes of it is kept as what changed in the parts
//! of the file, see `steps`.

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read as _};
use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::expect;
use crate::docs::Docx;
use crate::docs::create::{NewDocument, create};
use crate::docs::edit::{self, At, EditOptions, Editor, read_ops};
use crate::docs::layout::{Options, Pages};
use crate::html;

const AREA: &str = "doc_edit";

type Parts = BTreeMap<String, Vec<u8>>;

/// The start of a text, and an offset in it.
type Spot = (&'static str, usize);

/// A 40 by 20 pixel picture.
fn dot() -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 40, 20);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[90; 800]).unwrap();
    writer.finish().unwrap();
    out
}

fn options(track: Option<bool>) -> EditOptions {
    EditOptions {
        author: "Ada Editor".into(),
        date: "2026-01-02T03:04:05Z".into(),
        track,
        pictures: HashMap::from([("dot.png".to_owned(), Arc::from(dot()))]),
    }
}

fn parts_of(bytes: &[u8]) -> Parts {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut file = zip.by_index(i).unwrap();
            let mut out = Vec::new();
            file.read_to_end(&mut out).unwrap();
            (file.name().unwrap().into_owned(), out)
        })
        .collect()
}

fn file_of(parts: &Parts) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut writer, bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// The parts as JSON. Pictures are lists of numbers.
fn show_parts(parts: &Parts) -> Value {
    let shown = parts.iter().map(|(name, bytes)| {
        let value = match std::str::from_utf8(bytes) {
            Ok(text) => json!(text),
            Err(_) => json!(bytes),
        };
        (name.clone(), value)
    });
    Value::Object(shown.collect())
}

/// How to make `now` from `old`: the start and end of what stays, or new text.
fn steps(old: &str, now: &str) -> Vec<Value> {
    let olds: Vec<&str> = old.split_inclusive('>').collect();
    let news: Vec<&str> = now.split_inclusive('>').collect();
    let mut starts = vec![0];
    for piece in &olds {
        starts.push(starts[starts.len() - 1] + piece.len());
    }
    let mut out: Vec<Value> = Vec::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &olds, &news) {
        if op.tag() == similar::DiffTag::Equal {
            let kept = op.old_range();
            out.push(json!([starts[kept.start], starts[kept.end]]));
        } else if !op.new_range().is_empty() {
            out.push(json!(news[op.new_range()].concat()));
        }
    }
    out
}

/// What is different in `now`, see the top of this file. A part that is gone is null, and for a new
/// one that isn't text there is only its length.
fn changed(before: &Parts, now: &Parts) -> Value {
    let mut out = Map::new();
    for name in before.keys().filter(|n| !now.contains_key(*n)) {
        out.insert(name.clone(), Value::Null);
    }
    for (name, bytes) in now {
        if before.get(name) == Some(bytes) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            out.insert(name.clone(), json!(bytes.len()));
            continue;
        };
        let old = before.get(name).map_or("", |b| {
            std::str::from_utf8(b).expect("text that was text before")
        });
        out.insert(name.clone(), json!(steps(old, text)));
    }
    Value::Object(out)
}

/// The pages of paragraphs by their ids, for tables of contents.
fn pages(docx: &Docx) -> Value {
    let pages = Pages::all(docx, Options::default());
    let starts: BTreeMap<String, String> = pages
        .starts()
        .into_iter()
        .filter_map(|(id, page)| Some((id, pages.number(page)?)))
        .collect();
    json!(starts)
}

/// Every block of the body, with those in cells, and the start of its text.
fn blocks(docx: &Docx) -> Vec<String> {
    docx.body_blocks()
        .iter()
        .map(|b| b.id().to_owned())
        .collect()
}

/// Replaces `#3` with the id of the fourth block, `%3` with that of the picture in it, and `@Some text` with the id of the paragraph that
/// starts with that text.
fn with_ids(value: &Value, docx: &Docx, bytes: &[u8]) -> Value {
    match value {
        Value::Array(list) => list.iter().map(|v| with_ids(v, docx, bytes)).collect(),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), with_ids(v, docx, bytes)))
                .collect(),
        ),
        Value::String(text) => {
            let index = text.strip_prefix('#').filter(|n| n.len() < 3);
            let index = index.and_then(|n| n.parse::<usize>().ok());
            if let Some(index) = index {
                return json!(blocks(docx)[index]);
            }
            if let Some(index) = text.strip_prefix('%').and_then(|n| n.parse::<usize>().ok()) {
                return json!(format!("{}#1", blocks(docx)[index]));
            }
            match text.strip_prefix('@') {
                Some(start) => json!(para_with(bytes, start)),
                None => value.clone(),
            }
        }
        _ => value.clone(),
    }
}

/// The id of a paragraph anywhere in the document, found by a comment on its text.
fn para_with(bytes: &[u8], text: &str) -> String {
    let docx = Docx::open(bytes).unwrap();
    let content = docx.content();
    let mut found = None;
    crate::docs::layout::each_para(&content.blocks, &mut |para| {
        if found.is_none() && para.text.starts_with(text) {
            found = Some(para.id.clone());
        }
    });
    found.unwrap_or_else(|| panic!("no paragraph starts with {text:?}"))
}

fn read_spec(spec: Value) -> NewDocument {
    serde_json::from_value(spec).expect("a new document")
}

fn run(bytes: &[u8], ops: &Value, track: Option<bool>) -> Result<edit::Edited, String> {
    edit::apply(bytes, &read_ops(ops)?, options(track))
}

fn words(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn field_mark(kind: &str) -> String {
    format!(r#"<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>"#)
}

fn para(inner: &str) -> String {
    format!("<w:p>{inner}</w:p>")
}

/// A document of this crate with most of what a body can hold.
fn rich() -> Vec<u8> {
    let spec = read_spec(
        json!({"footer": {}, "markdown": "# Title\n\nSome **bold** and [linked](https://example.com) words\n\nsee here\n\n1. First\n   1. Sub\n2. Second\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nWide \u{1F469}\u{200D}\u{1F4BB} text"}),
    );
    let made = create(&spec, options(Some(false))).unwrap();
    let ops = json!([
        {"op": "add_footnote", "block": "#2", "find": "see", "text": "The note."},
        {"op": "add_comment", "block": "#2", "find": "here", "text": "Where?"},
        {"op": "reply_comment", "comment": "0", "text": "There."},
        {"op": "resolve_comment", "comment": "0"},
        {"op": "insert", "after": "#7", "blocks": [{"type": "section_break", "page": {"orientation": "landscape"}}]},
        {"op": "insert", "after": "#2", "blocks": [{"type": "image", "path": "dot.png", "alt": "Dot"}]},
    ]);
    let ops = with_ids(&ops, &made.docx, &made.bytes);
    let made = run(&made.bytes, &ops, Some(false)).unwrap();
    let mut parts = parts_of(&made.bytes);
    let more = [
        para(
            &[
                words("Page "),
                field_mark("begin"),
                r#"<w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>"#.into(),
                field_mark("separate"),
                words("12"),
                field_mark("end"),
                r#"<w:bookmarkStart w:id="70" w:name="mark"/>"#.into(),
                words(" of many"),
                r#"<w:bookmarkEnd w:id="70"/>"#.into(),
            ]
            .concat(),
        ),
        format!(
            "<w:sdt><w:sdtPr/><w:sdtContent>{}</w:sdtContent></w:sdt>",
            para(&words("In a control"))
        ),
        para(&words("Last one")),
    ]
    .concat();
    let body = String::from_utf8(parts["word/document.xml"].clone()).unwrap();
    let at = body.rfind("<w:sectPr").unwrap();
    let body = format!("{}{more}{}", &body[..at], &body[at..]);
    parts.insert("word/document.xml".into(), body.into_bytes());
    file_of(&parts)
}

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:example""#;

fn cell(props: &str, inner: &str) -> String {
    format!(r#"<w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/>{props}</w:tcPr>{inner}</w:tc>"#)
}

/// A document of another program: merged cells, changes of others, a list of its own, a nested
/// table, a text box, and things that nobody knows.
fn foreign() -> Vec<u8> {
    let by = r#"w:author="Bob" w:date="2020-01-01T00:00:00Z""#;
    let body = [
        format!(r#"<w:p w14:paraId="0A0A0A0A" x:keep="1"><w:pPr><w:pStyle w:val="Heading1"/><x:odd/></w:pPr>{}</w:p>"#, words("Old heading")),
        format!(r#"<w:p><w:pPr><w:jc w:val="center"/><w:rPr><w:i/></w:rPr></w:pPr>{}<w:ins w:id="3" {by}>{}</w:ins><w:del w:id="4" {by}><w:r><w:rPr><w:b/></w:rPr><w:delText xml:space="preserve">gone </w:delText></w:r></w:del>{}</w:p>"#, words("Kept "), words("added "), words("after it")),
        r#"<w:p><w:r><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial"/><w:sz w:val="28"/></w:rPr><w:t>Big</w:t><w:tab/><w:t>tab</w:t><w:br/><w:t>line</w:t></w:r><w:smartTag w:uri="x" w:element="y"><w:r><w:t xml:space="preserve"> smart words</w:t></w:r></w:smartTag><w:r><w:noBreakHyphen/><w:sym w:font="Wingdings" w:char="F04A"/></w:r><x:odd a="b"/></w:p>"#.into(),
        format!(r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="5"/></w:numPr></w:pPr>{}</w:p>"#, words("Item one")),
        format!(r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="5"/></w:numPr></w:pPr>{}</w:p>"#, words("Item inner")),
        format!(r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="5"/></w:numPr></w:pPr>{}</w:p>"#, words("Item two")),
        [
            r#"<w:tbl><w:tblPr><w:tblW w:w="6000" w:type="dxa"/><w:tblLook w:val="04A0"/></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>"#.into(),
            format!("<w:tr>{}{}</w:tr>", cell(r#"<w:gridSpan w:val="2"/>"#, &para(&words("Wide cell"))), cell("", &para(&words("Right")))),
            format!("<w:tr>{}{}{}</w:tr>", cell(r#"<w:vMerge w:val="restart"/>"#, &para(&words("Tall"))), cell("", &para(&words("Middle"))), cell("", &para(&words("Side")))),
            format!("<w:tr>{}{}{}</w:tr>", cell("<w:vMerge/>", "<w:p/>"), cell("", &format!("<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w=\"900\"/></w:tblGrid><w:tr>{}</w:tr></w:tbl><w:p/>", cell("", &para(&words("Nested"))))), cell(r#"<w:shd w:val="clear" w:fill="FFEE00"/>"#, &para(&words("Yellow")))),
            "</w:tbl>".into(),
        ].concat(),
        r#"<w:p><w:hyperlink r:id="rId9" w:history="1"><w:r><w:t>Site</w:t></w:r></w:hyperlink><w:r><w:t xml:space="preserve"> and more text to find, more text to count</w:t></w:r></w:p>"#.into(),
        format!(r#"<w:p><w:r><w:pict><v:shape id="box" style="width:100pt;height:50pt"><v:textbox><w:txbxContent>{}</w:txbxContent></v:textbox></v:shape></w:pict></w:r>{}</w:p>"#, para(&words("In the box")), words("Beside it")),
        format!(r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr></w:pPr>{}</w:p>"#, words("End of section")),
        r#"<x:strange><x:thing/></x:strange>"#.into(),
        format!("<w:p>{}</w:p>", words("The end")),
    ].concat();
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {W}><w:body>{body}<w:sectPr><w:headerReference w:type="default" r:id="rId3"/><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1800" w:bottom="1440" w:left="1800"/></w:sectPr></w:body></w:document>"#
    );
    let ns = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;
    let kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let types = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let level = |n: usize, format: &str, text: &str| {
        format!(
            r#"<w:lvl w:ilvl="{n}"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{}" w:hanging="360"/></w:pPr></w:lvl>"#,
            720 * (n + 1)
        )
    };
    let parts = [
        (
            "[Content_Types].xml",
            format!(
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{types}.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="{types}.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="{types}.numbering+xml"/><Override PartName="/word/header1.xml" ContentType="{types}.header+xml"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<Relationships {ns}><Relationship Id="rId1" Type="{kind}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<Relationships {ns}><Relationship Id="rId1" Type="{kind}/styles" Target="styles.xml"/><Relationship Id="rId2" Type="{kind}/numbering" Target="numbering.xml"/><Relationship Id="rId3" Type="{kind}/header" Target="header1.xml"/><Relationship Id="rId9" Type="{kind}/hyperlink" Target="https://example.org/" TargetMode="External"/></Relationships>"#
            ),
        ),
        (
            "word/header1.xml",
            format!(r#"<w:hdr {W}><w:p>{}</w:p></w:hdr>"#, words("Old header")),
        ),
        (
            "word/styles.xml",
            format!(
                r#"<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:sz w:val="32"/></w:rPr></w:style><w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:name w:val="Normal Table"/></w:style></w:styles>"#
            ),
        ),
        (
            "word/numbering.xml",
            format!(
                r#"<w:numbering {W}><w:abstractNum w:abstractNumId="2"><w:multiLevelType w:val="multilevel"/>{}{}</w:abstractNum><w:num w:numId="5"><w:abstractNumId w:val="2"/></w:num></w:numbering>"#,
                level(0, "decimal", "%1)"),
                level(1, "lowerLetter", "%2.")
            ),
        ),
        ("word/document.xml", document),
    ];
    file_of(
        &parts
            .into_iter()
            .map(|(name, text)| (name.to_owned(), text.into_bytes()))
            .collect(),
    )
}

/// Operations on the rich document.
fn rich_cases() -> Vec<Value> {
    let page =
        json!({"orientation": "landscape", "margin_left": 0.5, "columns": 2, "column_gap": 0.3});
    vec![
        json!([{"op": "insert", "after": "#1", "blocks": [{"type": "paragraph", "text": "One\ttab\nline"}, {"type": "heading", "level": 2, "runs": ["Plain ", {"text": "bold", "bold": true}]}]}]),
        json!([{"op": "insert", "before": "#0", "markdown": "A *new* start\n\n- a\n- b\n  1. c\n\n> quoted\n\n```\ncode\n  two\n```\n\n---\n\n| X | Y |\n|:-:|--:|\n| 1 | **2** |"}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "callout", "title": "Note", "text": "Mind this"}, {"type": "divider"}, {"type": "page_break"}, {"type": "quote", "text": "So it is"}, {"type": "code", "text": "a\n\tb"}]}]),
        json!([{"op": "insert", "at": "start", "blocks": [{"type": "table", "rows": [["a", {"text": "b", "column_span": 2}], ["c", "d", {"text": "e", "fill": "FFEEAA", "text_format": {"bold": true}}]], "widths": [1, 2, 1.5], "column_align": ["left", "center", "right"], "caption": "Numbers"}]}]),
        json!([{"op": "insert", "after": "#2", "blocks": [{"type": "list", "ordered": true, "start": 4, "items": ["four", {"text": "inner", "level": 1}, {"runs": [{"text": "five", "italic": true}]}]}]}]),
        json!([{"op": "insert", "after": "#4", "blocks": [{"type": "list", "ordered": true, "items": ["between"]}, {"type": "list", "items": ["dot"]}]}]),
        json!([{"op": "insert", "after": "#3", "blocks": [{"type": "image", "path": "dot.png", "width": 2, "alt": "Again", "align": "center", "caption": "A dot"}]}]),
        json!([{"op": "insert", "after": "#1", "blocks": [{"type": "section_break", "begins": "continuous", "page": page.clone()}]}]),
        json!([{"op": "insert", "before": "#1", "blocks": [{"type": "table_of_contents", "title": "What is here", "levels": 2}]}, {"op": "insert", "at": "end", "blocks": [{"type": "heading", "level": 1, "text": "Second"}, {"type": "heading", "level": 2, "text": "Third"}]}]),
        json!([{"op": "delete", "block": "#1"}]),
        json!([{"op": "delete", "block": "#2"}]),
        json!([{"op": "delete", "block": "#3"}]),
        json!([{"op": "delete", "block": "#4", "to": "#7"}]),
        json!([{"op": "delete", "block": "#7"}]),
        json!([{"op": "delete", "block": "@In a control"}]),
        json!([{"op": "move", "block": "#1", "after": "#5"}]),
        json!([{"op": "move", "block": "#7", "before": "#0"}]),
        json!([{"op": "move", "block": "#2", "to": "#3", "after": "@Last one"}]),
        json!([{"op": "replace", "block": "#1", "blocks": [{"type": "paragraph", "text": "Instead"}]}]),
        json!([{"op": "replace", "block": "#4", "to": "#7", "markdown": "Only **this**"}]),
        json!([{"op": "set_text", "block": "#1", "text": "Some bold and other words"}]),
        json!([{"op": "set_text", "block": "#1", "runs": ["Some ", {"text": "red", "color": "FF0000", "size": 14}, " words"]}]),
        json!([{"op": "set_text", "block": "#2", "text": "see there"}]),
        json!([{"op": "set_text", "block": "@Page", "text": "Page 12 of a few"}]),
        json!([{"op": "set_text", "block": "@Wide", "text": ""}]),
        json!([{"op": "replace_text", "find": "WORDS", "replace": "things"}]),
        json!([{"op": "replace_text", "find": "e", "replace": "ee", "match_case": true}]),
        json!([{"op": "replace_text", "find": "s(e+)", "replace": "[$1]", "regex": true, "block": "#1", "to": "#2"}]),
        json!([{"op": "replace_text", "find": "o", "replace": "", "expect": 9}]),
        json!([{"op": "replace_text", "find": "see", "replace": "look\nhere\t!", "whole_word": true, "expect": 1}]),
        json!([{"op": "format_text", "block": "#1", "find": "and", "text_format": {"bold": true, "underline": true, "highlight": "yellow"}}]),
        json!([{"op": "format_text", "block": "#1", "start": 2, "end": 20, "text_format": {"font": "Georgia", "size": 11.5, "color": "#336699", "italic": true, "strike": true}}]),
        json!([{"op": "format_text", "block": "#0", "to": "#2", "text_format": {"bold": false, "superscript": true}}]),
        json!([{"op": "format_text", "block": "#1", "find": "bold", "text_format": {"clear": true}}]),
        json!([{"op": "format_text", "block": "#1", "find": "words", "text_format": {"link": "https://example.net/a?b&c"}}]),
        json!([{"op": "format_text", "block": "#1", "find": "linked", "text_format": {"link": ""}}]),
        json!([{"op": "format_text", "block": "#1", "text_format": {"style": "Strong"}}]),
        json!([{"op": "format_paragraph", "block": "#1", "to": "#2", "paragraph_format": {"align": "justify", "space_before": 6, "space_after": 12, "line_spacing": 1.5, "indent_left": 0.5, "first_line": -18, "tabs": [{"position": 100, "align": "right", "leader": "dot"}], "shading": "EEEEEE"}}]),
        json!([{"op": "format_paragraph", "block": "#1", "paragraph_format": {"style": "Heading 3"}}]),
        json!([{"op": "format_paragraph", "block": "#4", "paragraph_format": {"style": "Normal"}}]),
        json!([{"op": "format_paragraph", "block": "#7", "paragraph_format": {"align": "center", "keep_with_next": true}}]),
        json!([{"op": "set_list", "block": "#1", "to": "#2", "kind": "bullet"}]),
        json!([{"op": "set_list", "block": "#4", "to": "#6", "kind": "none"}]),
        json!([{"op": "set_list", "block": "#6", "kind": "number", "level": 1}]),
        json!([{"op": "set_list", "block": "#1", "kind": "number", "start": 7}]),
        json!([{"op": "define_style", "name": "Shout", "based_on": "Normal", "next": "Normal", "text_format": {"bold": true, "color": "C00000"}, "paragraph_format": {"align": "right"}}, {"op": "format_paragraph", "block": "#1", "paragraph_format": {"style": "Shout"}}]),
        json!([{"op": "define_style", "name": "Heading 1", "text_format": {"size": 30}}]),
        json!([{"op": "set_cells", "table": "#7", "cells": [{"row": 1, "column": 1, "text": "First"}, {"row": 2, "column": 2, "runs": [{"text": "b", "bold": true}, "c"]}]}]),
        json!([{"op": "insert_rows", "table": "#7", "after_row": 1, "rows": [["3", "4"], ["5"]]}]),
        json!([{"op": "insert_rows", "table": "#7", "after_row": 0, "count": 2}]),
        json!([{"op": "delete_rows", "table": "#7", "row": 2}]),
        json!([{"op": "delete_rows", "table": "#7", "row": 1, "count": 2}]),
        json!([{"op": "insert_columns", "table": "#7", "after_column": 1, "columns": [["C", "3"]]}]),
        json!([{"op": "insert_columns", "table": "#7", "after_column": 0}]),
        json!([{"op": "delete_columns", "table": "#7", "column": 1}]),
        json!([{"op": "format_table", "table": "#7", "widths": [1, 3], "align": "center", "header": false, "banded": true, "border": {"color": "0000FF", "width": 1.5}}]),
        json!([{"op": "format_table", "table": "#7", "style": "Table Grid"}]),
        json!([{"op": "format_cells", "table": "#7", "row": 1, "cell_format": {"fill": "DDEEFF", "vertical_align": "center", "text_format": {"bold": true}, "align": "right"}}]),
        json!([{"op": "format_cells", "table": "#7", "column": 2, "row": 2, "cell_format": {"border": {"color": "FF0000"}, "text_format": {"color": "00AA00"}}}]),
        json!([{"op": "merge_cells", "table": "#7", "row": 1, "column": 1, "row_count": 1, "column_count": 2}]),
        json!([{"op": "merge_cells", "table": "#7", "row": 1, "column": 1, "row_count": 2, "column_count": 2}, {"op": "unmerge_cells", "table": "#7", "row": 1, "column": 1}]),
        json!([{"op": "format_image", "image": "%3", "width": 90, "alt": "Small & round"}]),
        json!([{"op": "format_image", "image": "%3", "path": "dot.png", "height": 33}]),
        json!([{"op": "delete_image", "image": "%3"}]),
        json!([{"op": "page_setup", "page": {"size": "a4", "margin_top": 2, "first_page_number": 5}}]),
        json!([{"op": "page_setup", "section": 1, "page": page}]),
        json!([{"op": "set_header", "content": {"left": "Name", "center": "Page {PAGE} of {NUMPAGES}", "right": "2026"}}]),
        json!([{"op": "set_header", "pages": "first", "content": {"center": "Only once"}}, {"op": "set_footer", "pages": "even", "content": {"right": "{PAGE}"}}]),
        json!([{"op": "set_footer", "section": 1, "content": {"left": "Second part"}}]),
        json!([{"op": "set_footer"}]),
        json!([{"op": "add_comment", "block": "#1", "find": "bold", "text": "Why?\nReally"}]),
        json!([{"op": "add_comment", "block": "#1", "start": 0, "end": 4, "text": "a"}, {"op": "add_comment", "block": "@Wide", "text": "b"}]),
        json!([{"op": "reply_comment", "comment": "0", "text": "More"}, {"op": "resolve_comment", "comment": "0", "resolved": false}]),
        json!([{"op": "delete_comment", "comment": "0"}]),
        json!([{"op": "delete_comment", "comment": "1"}]),
        json!([{"op": "add_footnote", "block": "#1", "text": "At the end"}, {"op": "add_footnote", "block": "#0", "find": "Tit", "text": "Early"}]),
        json!([{"op": "set_properties", "title": "New & old", "author": "Ada", "subject": "S", "keywords": "a, b"}]),
        json!([{"op": "insert_text", "block": "#1", "offset": 5, "text": "very "}, {"op": "insert_text", "block": "#1", "offset": 10, "text": "\n", "text_format": {"italic": true}}]),
        json!([{"op": "insert_text", "block": "#1", "offset": 0, "text": "x"}, {"op": "insert_text", "block": "#1", "offset": 1, "text": "y"}, {"op": "delete_text", "block": "#1", "start": 0, "end": 1}]),
        json!([{"op": "delete_text", "block": "#1", "start": 3, "end": 17}]),
        json!([{"op": "delete_text", "block": "#2", "start": 1, "end": 9}]),
        json!([{"op": "split_block", "block": "#1", "offset": 7}]),
        json!([{"op": "split_block", "block": "#4", "offset": 5}, {"op": "split_block", "block": "#0", "offset": 5}]),
        json!([{"op": "split_block", "block": "@Page", "offset": 7}]),
        json!([{"op": "join_blocks", "block": "#1"}]),
        json!([{"op": "join_blocks", "block": "#0"}, {"op": "join_blocks", "block": "#4"}]),
    ]
}

/// Operations on the document of another program.
fn foreign_cases() -> Vec<Value> {
    vec![
        json!([{"op": "set_text", "block": "@Kept", "text": "Kept and changed after it"}]),
        json!([{"op": "accept_changes"}]),
        json!([{"op": "reject_changes", "author": "Bob"}]),
        json!([{"op": "accept_changes", "changes": ["3"]}]),
        json!([{"op": "replace_text", "find": "added after", "replace": "put before"}]),
        json!([{"op": "replace_text", "find": "more text", "replace": "less"}]),
        json!([{"op": "format_text", "block": "@Kept", "text_format": {"bold": true}}]),
        json!([{"op": "delete_text", "block": "@Kept", "start": 2, "end": 12}]),
        json!([{"op": "split_block", "block": "@Kept", "offset": 8}]),
        json!([{"op": "join_blocks", "block": "@Old heading"}]),
        json!([{"op": "set_text", "block": "@Big", "text": "Big\ttable\nline smart wards"}]),
        json!([{"op": "delete_text", "block": "@Big", "start": 2, "end": 14}]),
        json!([{"op": "insert_text", "block": "@Big", "offset": 4, "text": "no "}]),
        json!([{"op": "format_paragraph", "block": "@Big", "to": "@Item two", "paragraph_format": {"space_after": 4}}]),
        json!([{"op": "insert", "after": "@Item one", "blocks": [{"type": "list", "ordered": true, "items": ["new item"]}]}]),
        json!([{"op": "set_list", "block": "@Item inner", "kind": "bullet", "level": 0}]),
        json!([{"op": "set_list", "block": "@Big", "kind": "number"}]),
        json!([{"op": "insert_rows", "table": "#6", "after_row": 1, "rows": [["x", "y"]]}]),
        json!([{"op": "insert_rows", "table": "#6", "after_row": 0, "count": 1}]),
        json!([{"op": "delete_rows", "table": "#6", "row": 2}]),
        json!([{"op": "delete_rows", "table": "#6", "row": 1}]),
        json!([{"op": "insert_columns", "table": "#6", "after_column": 0, "count": 1}]),
        json!([{"op": "insert_columns", "table": "#6", "after_column": 2, "columns": [["1", "2", "3"]]}]),
        json!([{"op": "delete_columns", "table": "#6", "column": 1}]),
        json!([{"op": "delete_columns", "table": "#6", "column": 2, "count": 2}]),
        json!([{"op": "merge_cells", "table": "#6", "row": 2, "column": 2, "row_count": 1, "column_count": 2}]),
        json!([{"op": "unmerge_cells", "table": "#6", "row": 1, "column": 1}, {"op": "unmerge_cells", "table": "#6", "row": 2, "column": 1}]),
        json!([{"op": "format_table", "table": "#6", "style": "Normal Table", "widths": [1, 1, 2], "header": true}]),
        json!([{"op": "format_cells", "table": "#6", "row": 2, "column": 1, "row_count": 2, "column_count": 3, "cell_format": {"fill": "none", "border": {"color": "112233", "width": 0.5}}}]),
        json!([{"op": "set_cells", "table": "#6", "cells": [{"row": 2, "column": 1, "text": "Taller"}, {"row": 3, "column": 3, "text": "Blue"}]}]),
        json!([{"op": "set_text", "block": "@Nested", "text": "Nested text"}]),
        json!([{"op": "delete", "block": "#6"}]),
        json!([{"op": "move", "block": "#6", "after": "#8"}]),
        json!([{"op": "format_text", "block": "@Site", "find": "Site", "text_format": {"link": "https://example.com/"}}]),
        json!([{"op": "delete_text", "block": "@Site", "start": 0, "end": 8}]),
        json!([{"op": "set_text", "block": "#8", "text": "Beside that"}]),
        json!([{"op": "insert", "after": "@End of section", "blocks": [{"type": "paragraph", "text": "In the second"}]}]),
        json!([{"op": "delete", "block": "@End of section"}]),
        json!([{"op": "join_blocks", "block": "@End of section"}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "heading", "level": 3, "text": "Low"}, {"type": "table", "rows": [["h"], ["b"]]}, {"type": "quote", "text": "q"}]}]),
        json!([{"op": "set_header", "content": {"left": "New header"}}]),
        json!([{"op": "set_header", "section": 1, "content": {"left": "First part"}}]),
        json!([{"op": "page_setup", "section": 2, "page": {"size": "letter", "orientation": "landscape"}}]),
        json!([{"op": "insert", "before": "#0", "blocks": [{"type": "table_of_contents"}]}]),
        json!([{"op": "add_footnote", "block": "@The end", "text": "A note"}, {"op": "add_comment", "block": "@Big", "find": "smart", "text": "hm"}]),
        json!([{"op": "set_properties", "title": "T"}]),
        json!([{"op": "insert", "after": "@The end", "blocks": [{"type": "image", "path": "dot.png"}]}]),
        json!([{"op": "define_style", "name": "Mine", "text_format": {"size": 9}}, {"op": "format_paragraph", "block": "@Big", "paragraph_format": {"style": "Mine"}}]),
    ]
}

fn outcomes(edited: &edit::Edited) -> Value {
    let list = edited.outcomes.iter();
    list.map(|o| json!([o.summary, o.blocks])).collect()
}

/// The parts after a change that comes to nothing, which gives all paragraphs of the body their ids.
/// Most changes do that, so what they do is short compared to these parts.
fn named_parts(bytes: &[u8]) -> Parts {
    let docx = Docx::open(bytes).unwrap();
    let ops = with_ids(
        &json!([{"op": "split_block", "block": "#0", "offset": 1}, {"op": "join_blocks", "block": "#0"}]),
        &docx,
        bytes,
    );
    parts_of(&run(bytes, &ops, Some(false)).unwrap().bytes)
}

/// What a case makes: without tracking, as tracked changes, and with those accepted or rejected.
fn show_case(bytes: &[u8], before: &Parts, ops: &Value, needs_pages: bool) -> Value {
    let mut out = Map::new();
    out.insert("ops".into(), ops.clone());
    for (name, track, then) in [
        ("plain", false, None),
        ("tracked", true, None),
        ("accepted", true, Some("accept_changes")),
        ("rejected", true, Some("reject_changes")),
    ] {
        let mut all = ops.as_array().unwrap().clone();
        if let Some(op) = then {
            all.push(json!({"op": op}));
        }
        let shown = match run(bytes, &Value::Array(all), Some(track)) {
            Err(error) => json!({"error": error}),
            Ok(edited) => {
                let mut shown = json!({"parts": changed(before, &parts_of(&edited.bytes))});
                if then.is_none() {
                    shown["outcomes"] = outcomes(&edited);
                    shown["notes"] = json!(edited.notes);
                }
                if needs_pages {
                    shown["pages"] = pages(&edited.docx);
                }
                shown
            }
        };
        // That accepting is the same as not tracking is most of the cases.
        let same = then.is_some() && out["plain"]["parts"] == shown["parts"];
        out.insert(name.into(), if same { json!("plain") } else { shown });
    }
    Value::Object(out)
}

/// Writes JSON with a line for each case, as readable JSON would take too much room.
fn write(name: &str, value: &Value) {
    let mut text = String::from("{");
    for (index, (key, value)) in value.as_object().unwrap().iter().enumerate() {
        text.push_str(if index == 0 { "\n" } else { ",\n" });
        text.push_str(&format!("{}: ", json!(key)));
        match value {
            Value::Array(list) if key != "dot" => {
                let lines: Vec<String> = list.iter().map(Value::to_string).collect();
                text.push_str(&format!("[\n{}\n]", lines.join(",\n")));
            }
            _ => text.push_str(&value.to_string()),
        }
    }
    text.push_str("\n}\n");
    expect(AREA, &format!("{name}.json"), text);
}

#[test]
fn operations() {
    for (name, bytes, cases) in [
        ("rich", rich(), rich_cases()),
        ("foreign", foreign(), foreign_cases()),
    ] {
        let docx = Docx::open(&bytes).unwrap();
        let before = named_parts(&bytes);
        let cases: Vec<Value> = cases
            .iter()
            .map(|ops| {
                let needs_pages = ops.to_string().contains("contents");
                let ops = with_ids(ops, &docx, &bytes);
                show_case(&bytes, &before, &ops, needs_pages)
            })
            .collect();
        let shown = json!({"dot": dot(), "parts": show_parts(&parts_of(&bytes)), "named": changed(&parts_of(&bytes), &before), "cases": cases});
        write(name, &shown);
    }
}

/// Operations that fail, or that are read in ways of their own, on the rich document.
#[test]
fn errors() {
    let bytes = rich();
    let docx = Docx::open(&bytes).unwrap();
    let cases = [
        json!([]),
        json!({}),
        json!("delete"),
        json!([1]),
        json!([{}]),
        json!([{"op": "fly"}]),
        json!([{"op": "delete"}]),
        json!([{"op": "delete", "block": 4}]),
        json!([{"op": "delete", "block": "#1", "extra": true}]),
        json!([{"op": "delete", "block": "NOPE"}]),
        json!([{"op": "delete", "block": "#5", "to": "#1"}]),
        json!([{"op": "insert"}]),
        json!([{"op": "insert", "blocks": [{"type": "paragraph"}]}]),
        json!([{"op": "insert", "at": "middle", "markdown": "x"}]),
        json!([{"op": "insert", "at": "end", "after": "#1", "markdown": "x"}]),
        json!([{"op": "insert", "at": "end", "blocks": []}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "poem"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"text": "no type"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "heading", "level": 0, "text": "x"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "heading", "level": 12, "text": "x"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "heading", "level": -1, "text": "x"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "heading", "level": 1.5, "text": "x"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "table", "rows": []}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "table", "rows": [[]]}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "table", "rows": [["a", "b"], ["c"]]}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "table", "rows": [["a"]], "widths": [1, 2]}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "table", "rows": [["a"]], "style": "Fancy"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "list", "items": []}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "list", "items": [{"text": "a", "level": 9}]}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "image", "path": "missing.png"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "section_break", "begins": "later"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "section_break", "page": {"size": "a99"}}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "paragraph", "text": "x", "style": "Nowhere"}]}]),
        json!([{"op": "insert", "at": "end", "blocks": [{"type": "table_of_contents", "levels": 12}]}]),
        json!([{"op": "move", "block": "#1"}]),
        json!([{"op": "move", "block": "#1", "to": "#3", "after": "#2"}]),
        json!([{"op": "move", "block": "#1", "after": "#1"}]),
        json!([{"op": "replace", "block": "#1"}]),
        json!([{"op": "set_text", "block": "#7", "text": "a table"}]),
        json!([{"op": "set_text", "block": "#1"}]),
        json!([{"op": "replace_text", "find": "", "replace": "x"}]),
        json!([{"op": "replace_text", "find": "absent", "replace": "x"}]),
        json!([{"op": "replace_text", "find": "o", "replace": "x", "expect": 2}]),
        json!([{"op": "format_text", "block": "#1", "find": "absent", "text_format": {"bold": true}}]),
        json!([{"op": "format_text", "block": "#1", "text_format": {}}]),
        json!([{"op": "format_text", "block": "#1", "start": 9, "end": 3, "text_format": {"bold": true}}]),
        json!([{"op": "format_text", "block": "#1", "start": 1, "end": 999, "text_format": {"bold": true}}]),
        json!([{"op": "format_text", "block": "#1", "text_format": {"color": "reddish"}}]),
        json!([{"op": "format_text", "block": "#1", "text_format": {"highlight": "mauve"}}]),
        json!([{"op": "format_text", "block": "#1", "text_format": {"size": 0}}]),
        json!([{"op": "format_text", "block": "#1", "text_format": {"size": 9999}}]),
        json!([{"op": "format_text", "block": "#1", "text_format": {"bold": "yes"}}]),
        json!([{"op": "format_text", "block": "#1", "text_format": {"underline": "wavy"}}]),
        json!([{"op": "format_paragraph", "block": "#1", "paragraph_format": {}}]),
        json!([{"op": "format_paragraph", "block": "#1", "paragraph_format": {"align": "middle"}}]),
        json!([{"op": "format_paragraph", "block": "#1", "paragraph_format": {"line_spacing": 0}}]),
        json!([{"op": "format_paragraph", "block": "#1", "paragraph_format": {"space_before": -4}}]),
        json!([{"op": "format_paragraph", "block": "#1", "paragraph_format": {"tabs": [{"position": 5, "align": "up"}]}}]),
        json!([{"op": "set_list", "block": "#1", "kind": "roman"}]),
        json!([{"op": "set_list", "block": "#1", "kind": "bullet", "level": 10}]),
        json!([{"op": "define_style", "name": ""}]),
        json!([{"op": "define_style", "name": "A", "based_on": "Nothing"}]),
        json!([{"op": "set_cells", "table": "#7", "cells": []}]),
        json!([{"op": "set_cells", "table": "#7", "cells": [{"row": 0, "column": 1, "text": "x"}]}]),
        json!([{"op": "set_cells", "table": "#7", "cells": [{"row": 1, "column": 3, "text": "x"}]}]),
        json!([{"op": "set_cells", "table": "#1", "cells": [{"row": 1, "column": 1, "text": "x"}]}]),
        json!([{"op": "insert_rows", "table": "#7", "after_row": 3}]),
        json!([{"op": "insert_rows", "table": "#7", "after_row": 1, "rows": [["1", "2", "3"]]}]),
        json!([{"op": "insert_rows", "table": "#7", "after_row": 1, "count": 0}]),
        json!([{"op": "delete_rows", "table": "#7", "row": 0}]),
        json!([{"op": "delete_rows", "table": "#7", "row": 2, "count": 2}]),
        json!([{"op": "delete_rows", "table": "#7", "row": 1, "count": 2}]),
        json!([{"op": "insert_columns", "table": "#7", "after_column": 3}]),
        json!([{"op": "delete_columns", "table": "#7", "column": 3}]),
        json!([{"op": "delete_columns", "table": "#7", "column": 1, "count": 2}]),
        json!([{"op": "format_table", "table": "#7"}]),
        json!([{"op": "format_table", "table": "#7", "widths": [1]}]),
        json!([{"op": "format_cells", "table": "#7", "cell_format": {}}]),
        json!([{"op": "format_cells", "table": "#7", "row": 5, "cell_format": {"fill": "FF0000"}}]),
        json!([{"op": "format_cells", "table": "#7", "cell_format": {"vertical_align": "sideways"}}]),
        json!([{"op": "merge_cells", "table": "#7", "row": 1, "column": 1, "row_count": 1, "column_count": 1}]),
        json!([{"op": "merge_cells", "table": "#7", "row": 1, "column": 1, "row_count": 3, "column_count": 1}]),
        json!([{"op": "unmerge_cells", "table": "#7", "row": 1, "column": 1}]),
        json!([{"op": "format_image", "image": "%3"}]),
        json!([{"op": "format_image", "image": "nothing", "width": 10}]),
        json!([{"op": "format_image", "image": "%3", "width": 0}]),
        json!([{"op": "delete_image", "image": "%1"}]),
        json!([{"op": "page_setup", "page": {}}]),
        json!([{"op": "page_setup", "section": 9, "page": {"size": "a4"}}]),
        json!([{"op": "page_setup", "page": {"orientation": "tilted"}}]),
        json!([{"op": "page_setup", "page": {"margin_left": 900}}]),
        json!([{"op": "page_setup", "page": {"columns": 0}}]),
        json!([{"op": "set_header", "section": 0, "content": {"left": "x"}}]),
        json!([{"op": "set_header", "pages": "odd", "content": {"left": "x"}}]),
        json!([{"op": "update_table_of_contents"}]),
        json!([{"op": "add_comment", "block": "#1", "text": ""}]),
        json!([{"op": "add_comment", "block": "#1", "find": "absent", "text": "x"}]),
        json!([{"op": "add_comment", "block": "#7", "text": "x"}]),
        json!([{"op": "reply_comment", "comment": "77", "text": "x"}]),
        json!([{"op": "resolve_comment", "comment": "77"}]),
        json!([{"op": "delete_comment", "comment": "x"}]),
        json!([{"op": "accept_changes"}]),
        json!([{"op": "reject_changes", "changes": ["12"]}]),
        json!([{"op": "accept_changes", "author": "Nobody"}]),
        json!([{"op": "add_footnote", "block": "#1", "text": ""}]),
        json!([{"op": "add_footnote", "block": "#1", "find": "absent", "text": "x"}]),
        json!([{"op": "set_properties"}]),
        json!([{"op": "insert_text", "block": "#1", "offset": 999, "text": "x"}]),
        json!([{"op": "insert_text", "block": "@Wide", "offset": 6, "text": "x"}]),
        json!([{"op": "insert_text", "block": "#1", "offset": 1, "text": ""}]),
        json!([{"op": "delete_text", "block": "#1", "start": 5, "end": 5}]),
        json!([{"op": "delete_text", "block": "#1", "start": 5, "end": 500}]),
        json!([{"op": "delete_text", "block": "@Wide", "start": 6, "end": 9}]),
        json!([{"op": "split_block", "block": "#1", "offset": 999}]),
        json!([{"op": "split_block", "block": "@Wide", "offset": 6}]),
        json!([{"op": "join_blocks", "block": "#6"}]),
        json!([{"op": "join_blocks", "block": "#7"}]),
        json!([{"op": "join_blocks", "block": "@Last one"}]),
        json!([{"op": "delete", "block": "#1"}, {"op": "set_text", "block": "#1", "text": "x"}]),
    ];
    let shown: Vec<Value> = cases
        .iter()
        .map(|ops| {
            let ops = with_ids(ops, &docx, &bytes);
            let result = match run(&bytes, &ops, None) {
                Ok(edited) => json!(outcomes(&edited)),
                Err(error) => json!(error),
            };
            json!([ops, result])
        })
        .collect();
    let all = json!({"dot": dot(), "parts": show_parts(&parts_of(&bytes)), "cases": shown});
    write("errors", &all);
}

const MARKDOWN: &str = "Report\n======\n\nHello *there*, **bold _both_** and `code`  \nnew line\\\nagain <br> & &amp; ~~gone~~\nsoft\n\n## Part\n\n1. one\n2. two\n\n   more of two\n   - inner\n     - deeper\n\n5) five\n6) six\n\n- [x] done\n- [ ] to do\n\n> quote\n> - with list\n>\n> end\n\n```rust\nfn main() {}\n\n\tx\n```\n\n    indented\n\n| a | b |\n|:--|:-:|\n| **x** | [l](https://example.com/?a=1&b=2 \"t\") |\n| only |\n\n![Alt *text*](dot.png)\n\nText ![in](dot.png) between.\n\n<div>html</div>\n\n***\n\n### Third\n\n###### Sixth\n\n<https://example.org> and [ref]\n\n[ref]: https://example.net \"T\"\n";

#[test]
fn new_documents() {
    let mut specs = vec![
        json!({"markdown": "Plain"}),
        json!({}),
        json!({"title": "Only a title"}),
        json!({"markdown": MARKDOWN}),
        json!({"title": "A plan", "subtitle": "For all", "author": "Ada", "date": "May 2026", "cover": true, "table_of_contents": true, "markdown": "# One\n\ntext\n\n## Two\n\n# Three", "header": {"left": "Plan", "right": "{PAGE}"}}),
        json!({"title": "Wide", "page": {"size": "letter", "orientation": "landscape", "columns": 2}, "footer": {"center": "{PAGE} / {NUMPAGES}"}, "blocks": [{"type": "table", "rows": [["a", "b"], ["1", "2"]]}, {"type": "callout", "text": "c"}]}),
        json!({"look": "nothing like this"}),
        json!({"titel": "x"}),
        json!({"page": {"size": "huge"}}),
        json!({"blocks": [{"type": "image", "path": "none.png"}]}),
    ];
    for (name, _) in crate::docs::create::looks() {
        specs.push(json!({"look": name, "title": "Look", "cover": true, "blocks": [{"type": "heading", "level": 1, "text": "H"}, {"type": "quote", "text": "q"}, {"type": "code", "text": "c"}, {"type": "list", "items": ["i"]}, {"type": "table", "rows": [["h"], ["b"]]}]}));
    }
    let made = |spec: &Value| {
        let spec: NewDocument = serde_json::from_value(spec.clone()).map_err(|e| e.to_string())?;
        create(&spec, options(None))
    };
    let before = parts_of(&made(&specs[0]).unwrap().bytes);
    let cases: Vec<Value> = specs
        .iter()
        .map(|spec| match made(spec) {
            Err(error) => json!({"spec": spec, "error": error}),
            Ok(edited) => json!({
                "spec": spec,
                "parts": changed(&before, &parts_of(&edited.bytes)),
                "outcomes": outcomes(&edited),
                "notes": edited.notes,
                "pages": pages(&edited.docx),
            }),
        })
        .collect();
    let all = json!({"dot": dot(), "parts": show_parts(&before), "cases": cases});
    write("new", &all);
}

/// The paragraphs of the body with their texts, those in tables too.
fn paragraphs(docx: &Docx) -> Vec<(String, String)> {
    let content = docx.content();
    let mut out = Vec::new();
    crate::docs::layout::each_para(&content.blocks, &mut |para| {
        out.push((para.id.clone(), para.text.clone()));
    });
    out
}

/// The text from a place in one paragraph to a place in another one, by how the paragraphs start.
fn ranges(docx: &Docx, from: (&str, usize), to: (&str, usize)) -> Vec<(String, usize, usize)> {
    let all = paragraphs(docx);
    let at = |start: &str| all.iter().position(|p| p.1.starts_with(start)).unwrap();
    let (first, last) = (at(from.0), at(to.0));
    (first..=last)
        .map(|i| {
            let start = if i == first { from.1 } else { 0 };
            let end = if i == last { to.1 } else { all[i].1.len() };
            (all[i].0.clone(), start, end)
        })
        .collect()
}

const HTML: &[&str] = &[
    "<p>One</p>",
    "just <b>bold</b> and <i style='color:#c00;font-size:14pt'>red</i>",
    "<h2>Title</h2><p align=center>mid <a href='https://example.com/x?a&amp;b'>link</a></p><ul><li>a<ul><li>b</li></ul></li><li>c</li></ul><ol start=3><li>three<li>four</ol>",
    "<table border=1><tr><th colspan=2>Head</th><th>x</th></tr><tr><td rowspan=2>tall</td><td style='background:#ffee00'>1</td><td>2</td></tr><tr><td>3</td><td>4</td></tr></table><p>after</p>",
    "<p>a<br>b</p><pre>c\n  d</pre><hr><blockquote>q</blockquote><p style='margin-left:36pt;text-align:right;line-height:200%'>r</p>",
];

/// Copying within a document and to another one, and formatted text of other programs.
#[test]
fn clips() {
    let files = [("rich", rich()), ("foreign", foreign())];
    let mut cases = Vec::new();
    let picks: [(usize, Spot, Spot); 13] = [
        (0, ("Some", 2), ("Some", 14)),
        (0, ("Some", 0), ("Some", 26)),
        (0, ("Title", 0), ("Wide", 4)),
        (0, ("Some", 5), ("First", 3)),
        (0, ("First", 0), ("Second", 6)),
        (0, ("B", 0), ("2", 1)),
        (0, ("Page", 2), ("Last", 4)),
        (0, ("see", 1), ("see", 9)),
        (1, ("Kept", 2), ("Big", 9)),
        // From the middle of the first one, Rust counts the half before it too.
        (1, ("Item one", 0), ("Item two", 6)),
        (1, ("Big", 0), ("The end", 7)),
        (1, ("Tall", 0), ("Nested", 3)),
        (1, ("Site", 1), ("End of", 6)),
    ];
    for (source, from, to) in picks {
        for target in 0..2 {
            let from_editor =
                Editor::new(Docx::open(&files[source].1).unwrap(), options(Some(false)));
            let ranges = ranges(&from_editor.docx, from, to);
            let picked: Vec<(At, usize, usize)> = ranges
                .iter()
                .map(|(id, start, end)| (from_editor.find_para(id).unwrap(), *start, *end))
                .collect();
            let copied = from_editor.copy(&picked).unwrap();
            let (id, offset) = [("Some", 7), ("Kept", 5)]
                .map(|(start, offset)| {
                    let docx = Docx::open(&files[target].1).unwrap();
                    let all = paragraphs(&docx);
                    let found = all.iter().find(|p| p.1.starts_with(start));
                    found.map(|p| (p.0.clone(), offset))
                })
                .into_iter()
                .flatten()
                .next()
                .unwrap();
            let mut shown = json!({
                "from": files[source].0,
                "to": files[target].0,
                "ranges": ranges,
                "at": [id, offset],
                "html": html::write(&copied.rich()),
            });
            for (name, track, as_rich) in [
                ("plain", false, false),
                ("tracked", true, false),
                ("rich", false, true),
            ] {
                let docx = Docx::open(&files[target].1).unwrap();
                let mut editor = Editor::new(docx, options(Some(track)));
                let at = editor.find_para(&id).unwrap();
                let end = if as_rich {
                    editor.paste_rich(&at, offset, &copied.rich())
                } else {
                    editor.paste(&at, offset, &copied, source == target)
                };
                shown[name] = pasted(editor, end, &named_parts(&files[target].1));
            }
            cases.push(shown);
        }
    }
    let mut foreign_text = Vec::new();
    for (index, text) in HTML.iter().enumerate() {
        for (name, bytes) in &files {
            let docx = Docx::open(bytes).unwrap();
            let all = paragraphs(&docx);
            // At the start, inside and at the end of a paragraph, also of one in a table.
            let at = [
                ("Title", 0),
                ("Some", 5),
                ("1", 1),
                ("Second", 6),
                ("Wide", 0),
            ][index];
            let other = [
                ("Old", 0),
                ("Kept", 5),
                ("Tall", 4),
                ("Item one", 8),
                ("The", 7),
            ][index];
            let find = |at: (&str, usize)| {
                all.iter()
                    .find(|p| p.1.starts_with(at.0))
                    .map(|p| (p.0.clone(), at.1))
            };
            let (id, offset) = find(at).or_else(|| find(other)).unwrap();
            let mut editor = Editor::new(docx, options(Some(index % 2 == 1)));
            let at = editor.find_para(&id).unwrap();
            let end = editor.paste_rich(&at, offset, &html::read(text));
            let result = pasted(editor, end, &named_parts(bytes));
            foreign_text.push(json!({"html": text, "to": name, "at": [id, offset], "track": index % 2 == 1, "result": result}));
        }
    }
    let all = json!({"dot": dot(), "cases": cases, "html": foreign_text});
    write("clips", &all);
}

/// What a document is after a paste, and where the paste ended.
fn pasted(mut editor: Editor, end: Result<(At, usize), String>, before: &Parts) -> Value {
    match end {
        Err(error) => json!({"error": error}),
        Ok((at, offset)) => {
            let id = editor.id_of(&at.part, at.node);
            editor.finish().unwrap();
            let bytes = editor.docx.save().unwrap();
            json!({"end": [id, offset], "parts": changed(before, &parts_of(&bytes))})
        }
    }
}

/// The comments and the tracked changes that a document lists.
#[test]
fn lists() {
    let foreign = foreign();
    let docx = Docx::open(&foreign).unwrap();
    let ops = json!([
        {"op": "add_comment", "block": "@Kept", "text": "All of it"},
        {"op": "add_comment", "block": "@Site", "find": "more text", "text": "Which?\nThis"},
        {"op": "reply_comment", "comment": "1", "text": "Both"},
        {"op": "set_text", "block": "@Big", "text": "Bigger tab words"},
        {"op": "split_block", "block": "@Item two", "offset": 4},
        {"op": "insert_rows", "table": "#6", "after_row": 1},
        {"op": "delete_rows", "table": "#6", "row": 4},
        {"op": "format_text", "block": "#8", "text_format": {"bold": true}},
        {"op": "move", "block": "@The end", "before": "@Old"},
        {"op": "add_footnote", "block": "#8", "text": "Note"},
        {"op": "delete", "block": "@Item inner"},
    ]);
    let edited = run(&foreign, &with_ids(&ops, &docx, &foreign), Some(true)).unwrap();
    let cases: Vec<Value> = [rich(), foreign, edited.bytes]
        .iter()
        .map(|bytes| {
            let docx = Docx::open(bytes).unwrap();
            let comments: Vec<Value> = edit::comments(&docx)
                .iter()
                .map(|c| {
                    json!([
                        c.id, c.author, c.date, c.text, c.resolved, c.parent, c.block, c.quote
                    ])
                })
                .collect();
            let changes: Vec<Value> = edit::changes(&docx)
                .iter()
                .map(|c| json!([c.id, c.kind, c.author, c.date, c.block, c.text, c.joined]))
                .collect();
            json!({"parts": show_parts(&parts_of(bytes)), "comments": comments, "changes": changes})
        })
        .collect();
    write("lists", &json!({"cases": cases}));
}
