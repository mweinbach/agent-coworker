//! Reading and pagination, checked on small documents made here.

use super::create::{NewDocument, create};
use super::edit::{BandSpec, EditOptions};
use super::layout::{self, Cache, Options, Placed};
use super::{Docx, to_text};

fn document(markdown: &str) -> Vec<u8> {
    let spec = NewDocument {
        markdown: Some(markdown.into()),
        footer: Some(BandSpec::default()),
        ..NewDocument::default()
    };
    create(&spec, EditOptions::default()).unwrap().bytes
}

/// A document whose body is this XML.
fn with_body(inner: &str) -> Vec<u8> {
    let mut docx = Docx::open(&document("x")).unwrap();
    let main = docx.main.clone();
    let source = docx.xml(&main).write().unwrap();
    let start = source.find("<w:body>").unwrap() + 8;
    let end = source.find("<w:sectPr").unwrap();
    let new = format!("{}{inner}{}", &source[..start], &source[end..]);
    docx.package.put(&main, new.into_bytes());
    docx.package.save().unwrap()
}

fn lay(bytes: &[u8]) -> Placed {
    let docx = Docx::open(bytes).unwrap();
    let options = Options {
        places: true,
        ..Options::default()
    };
    layout::lay_out(&docx, options, &mut Cache::default()).unwrap()
}

fn words(count: usize) -> String {
    vec!["word"; count].join(" ")
}

/// Text of the lines of each page.
fn lines(placed: &Placed) -> Vec<usize> {
    placed.pages.iter().map(|p| p.lines.len()).collect()
}

#[test]
fn a_heading_stays_with_the_text_after_it() {
    // Filler that leaves room for one more line or so at the bottom of the page.
    for filler in 24..34 {
        let mut text = "x\n\n".repeat(filler);
        text.push_str("# Head\n\nfirst\n\n# Other");
        let bytes = document(&text);
        let placed = lay(&bytes);
        let docx = Docx::open(&bytes).unwrap();
        let blocks = docx.body_blocks();
        let page = |i: usize| placed.starts[blocks[i].id()];
        assert_eq!(page(filler), page(filler + 1), "with {filler} lines before");
    }
}

#[test]
fn no_paragraph_leaves_one_line_alone() {
    for filler in 20..32 {
        let text = format!("{}{}", "x\n\n".repeat(filler), words(80));
        let placed = lay(&document(&text));
        let last = placed.pages.last().unwrap();
        let block = last.lines.last().unwrap().block.clone();
        for page in &placed.pages {
            let count = page.lines.iter().filter(|l| l.block == block).count();
            assert_ne!(count, 1, "with {filler} lines before: {:?}", lines(&placed));
        }
    }
}

#[test]
fn short_text_in_columns_starts_in_the_first_one() {
    let columns = r#"<w:p><w:pPr><w:sectPr><w:type w:val="continuous"/><w:cols w:num="2" w:space="720"/></w:sectPr></w:pPr><w:r><w:t>Right</w:t></w:r></w:p>"#;
    let one = r#"<w:pPr><w:sectPr><w:type w:val="continuous"/></w:sectPr></w:pPr>"#;
    // Text after the columns makes them come out even. At the top of a page they always start right.
    let body = format!(
        r#"<w:p>{one}<w:r><w:t>Before</w:t></w:r></w:p><w:p><w:r><w:t>Left</w:t></w:r></w:p>{columns}<w:p>{one}<w:r><w:t>After</w:t></w:r></w:p>"#
    );
    let placed = lay(&with_body(&body));
    let lines = &placed.pages[0].lines;
    let (left, right) = (&lines[1].rect, &lines[2].rect);
    assert!(left.x < 100.0, "{left:?}");
    assert!(right.x > left.x + 100.0, "{right:?}");
    assert!((right.y - left.y).abs() < 1.0);
}

#[test]
fn table_headings_repeat_on_every_page() {
    let rows: String = (0..90).map(|n| format!("| row {n} | {n} |\n")).collect();
    let bytes = document(&format!("| Name | Number |\n|---|---|\n{rows}"));
    let laid = super::layout(&bytes, "a.docx", crate::render::PageSelection::ALL).unwrap();
    assert!(laid.total >= 3);
    for page in &laid.pages {
        assert!(
            page.page.text().contains("Number"),
            "page {}",
            page.index + 1
        );
    }
    let all: String = laid.pages.iter().map(|p| p.page.text()).collect();
    assert!((0..90).all(|n| all.contains(&format!("row {n}"))));
}

#[test]
fn every_character_has_a_place() {
    let bytes = document(
        "Some *mixed* text with a [link](https://example.com/), **bold**, and enough words to wrap onto a second line of the page.\n\n- item",
    );
    let docx = Docx::open(&bytes).unwrap();
    let placed = lay(&bytes);
    layout::each_para(&docx.body_blocks(), &mut |p| {
        let mut at = Vec::new();
        for line in placed.pages[0].lines.iter().filter(|l| l.block == p.id) {
            assert!(
                line.carets
                    .windows(2)
                    .all(|w| w[0].0 < w[1].0 && w[0].1 <= w[1].1)
            );
            at.extend(line.carets.iter().map(|c| c.0));
        }
        at.dedup();
        let wanted: Vec<usize> = p
            .text
            .char_indices()
            .map(|c| c.0)
            .chain([p.text.len()])
            .collect();
        assert_eq!(at, wanted, "{}", p.text);
    });
}

#[test]
fn numbering_fields_and_changes_read_as_people_see_them() {
    let body = r#"<w:p><w:r><w:t xml:space="preserve">Page </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>7</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:del w:id="1" w:author="a"><w:r><w:delText> gone</w:delText></w:r></w:del><w:ins w:id="2" w:author="a"><w:r><w:t xml:space="preserve"> new</w:t></w:r></w:ins><w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r><w:r><w:tab/><w:t>end</w:t><w:br/><w:sym w:font="Wingdings" w:char="F0FC"/></w:r></w:p>"#;
    assert_eq!(
        to_text(&with_body(body), "a.docx").unwrap(),
        "Page 7 new\tend\n\u{2714}\n"
    );
}

/// Some programs write only the one part, or leave out the namespace.
#[test]
fn the_smallest_documents_open() {
    use std::io::Write as _;
    let namespace = r#" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    for declared in [namespace, ""] {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("word/document.xml", options).unwrap();
        let xml = format!(
            "<w:document{declared}><w:body><w:p><w:r><w:t>Only text</w:t></w:r></w:p></w:body></w:document>"
        );
        zip.write_all(xml.as_bytes()).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        assert_eq!(to_text(&bytes, "a.docx").unwrap(), "Only text\n");
        assert_eq!(lay(&bytes).total, 1);
    }
}

/// Damaged and hostile files give an error or a drawing, never a panic or a hang.
#[test]
fn damaged_files_are_handled() {
    let bytes =
        document("# Title\n\ntext **bold**\n\n1. a\n2. b\n\n| A | B |\n|---|---|\n| 1 | 2 |");
    let mut docx = Docx::open(&bytes).unwrap();
    let mut random = 0x1234_5678_u32;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize % below.max(1)
    };
    let parts = [
        "word/document.xml",
        "word/styles.xml",
        "word/numbering.xml",
        "word/settings.xml",
    ];
    let sources: Vec<String> = parts
        .iter()
        .map(|p| String::from_utf8(docx.package.read(p).unwrap().to_vec()).unwrap())
        .collect();
    let values = [
        "-1",
        "0",
        "99999999999",
        "NaN",
        "",
        "1e30",
        "-2147483648",
        "65535",
        "inf",
        "9223372036854775807",
    ];
    for round in 0..400 {
        let which = round % parts.len();
        let mut text = sources[which].clone();
        for _ in 0..3 {
            // Change a value, or take out or repeat an element's tag.
            let quotes: Vec<usize> = text.match_indices("=\"").map(|m| m.0 + 2).collect();
            let from = quotes[next(quotes.len())];
            let Some(len) = text[from..].find('"') else {
                continue;
            };
            match next(3) {
                0 | 1 => text.replace_range(from..from + len, values[next(values.len())]),
                _ => {
                    let tag = text[..from].rfind('<').unwrap_or(0);
                    let end = tag + text[tag..].find('>').unwrap_or(0) + 1;
                    let copy = text[tag..end].to_owned();
                    if next(2) == 0 {
                        text.replace_range(tag..end, "");
                    } else {
                        text.insert_str(end, &copy);
                    }
                }
            }
        }
        docx.package.put(parts[which], text.into_bytes());
        let damaged = docx.package.save().unwrap();
        docx.package
            .put(parts[which], sources[which].clone().into_bytes());
        let _ = to_text(&damaged, "a.docx");
        let _ = super::layout(&damaged, "a.docx", crate::render::PageSelection::ALL);
    }
}

#[test]
fn a_cell_inside_a_cell_inside_a_cell_ends_somewhere() {
    let mut body = "<w:p/>".to_owned();
    for _ in 0..80 {
        body = format!("<w:tbl><w:tr><w:tc>{body}<w:p/></w:tc></w:tr></w:tbl>");
    }
    let bytes = with_body(&body);
    let _ = super::layout(&bytes, "a.docx", crate::render::PageSelection::ALL);
    let _ = to_text(&bytes, "a.docx");
}
