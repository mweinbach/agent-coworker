//! Fixtures for `blood/documents`, see [`super`]: how files of all formats read, as a whole, by blocks and by pages.
//!
//! The files are those of the other areas and a few more. The Blood side makes the same questions of a file, in the same
//! order. Texts are kept as their size, the start of their SHA-256, and two digits for each line, so that a test can say which
//! line is another.

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read as _, Write as _};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::expect;
use crate::docs::create::{NewDocument, create};
use crate::docs::edit::{EditOptions, apply, read_ops};
use crate::docs::read::{ReadOptions, blocks, outline, preview};
use crate::docs::{open_any, to_docx, to_text};

const AREA: &str = "documents";

type Parts = BTreeMap<String, Vec<u8>>;

fn fixture(path: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn json_of(path: &str) -> Value {
    serde_json::from_slice(&fixture(path)).expect("JSON")
}

fn zipped(parts: &Parts) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .expect("a part");
        zip.write_all(bytes).expect("a part");
    }
    zip.finish().expect("an archive").into_inner()
}

fn unzipped(bytes: &[u8]) -> Parts {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).expect("an archive");
    (0..zip.len())
        .map(|i| {
            let mut file = zip.by_index(i).expect("a part");
            let mut out = Vec::new();
            file.read_to_end(&mut out).expect("a part");
            (file.name().expect("a name").into_owned(), out)
        })
        .collect()
}

fn hash(bytes: &[u8]) -> String {
    let all = Sha256::digest(bytes);
    all[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn kept(text: &str) -> String {
    let lines: String = text
        .split('\n')
        .map(|line| format!("{:02x}", Sha256::digest(line.as_bytes())[0]))
        .collect();
    format!("{} {} {lines}", text.len(), hash(text.as_bytes()))
}

/// Puts `new` where the value of an attribute is.
fn with_value(text: &str, name: &str, new: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(name) {
        let from = at + name.len();
        let len = rest[from..].find('"').unwrap_or(0);
        out.push_str(&rest[..from]);
        out.push_str(new);
        rest = &rest[from + len..];
    }
    out + rest
}

/// The document with only the font that both sides have, and only signs that are in it. Lines that `blood/doc_layout` breaks
/// better on purpose are out too.
fn settled(bytes: &[u8]) -> Option<Vec<u8>> {
    let whole = match to_docx(bytes) {
        Some(made) => made.ok()?.bytes,
        None => bytes.to_vec(),
    };
    let mut parts = unzipped(&whole);
    for (name, part) in &mut parts {
        if !name.starts_with("word/") || !name.ends_with(".xml") {
            continue;
        }
        let Ok(mut text) = String::from_utf8(part.clone()) else {
            continue;
        };
        for attribute in [
            "typeface=\"",
            "w:ascii=\"",
            "w:hAnsi=\"",
            "w:cs=\"",
            "w:eastAsia=\"",
            "w:font=\"",
        ] {
            text = with_value(&text, attribute, "Noto Sans");
        }
        text = with_value(&text, "w:char=\"", "41");
        for (from, to) in [
            ("m:oMath", "m:other"),
            ("<w:noBreakHyphen/>", ""),
            ("w:sep=\"1\"", ""),
            ("cx=\"-5\" cy=\"x\"", "cx=\"254000\" cy=\"127000\""),
        ] {
            text = text.replace(from, to);
        }
        let known = |c: char| c < '\u{500}' || "–—‘’“”…€".contains(c);
        let text: String = text
            .chars()
            .map(|c| if known(c) { c } else { 'm' })
            .collect();
        *part = text.into_bytes();
    }
    Some(zipped(&parts))
}

/// What was asked, and the answer.
type Answers = Vec<(String, String)>;

fn said(answer: Result<String, String>) -> String {
    answer.unwrap_or_else(|e| format!("problem: {e}"))
}

/// The ids of the blocks, going by what [`blocks`] shows.
fn ids_in(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let (number, rest) = line.split_once(" [")?;
            let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
            is_number.then(|| rest.split(']').next().unwrap_or_default().to_owned())
        })
        .collect()
}

/// The first words after the name of a style, which is how headings are found.
fn names_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some((start, rest)) = line.split_once("> ") else {
            continue;
        };
        if !start.contains("] <") {
            continue;
        }
        let words: Vec<&str> = rest.split(' ').take(2).collect();
        let name = words.join(" ").to_uppercase();
        if !name.is_ascii() || name.trim().is_empty() || out.contains(&name) {
            continue;
        }
        out.push(name);
        if out.len() == 4 {
            break;
        }
    }
    out
}

fn look(formatting: bool, comments: bool, changes: bool) -> ReadOptions {
    ReadOptions {
        formatting,
        comments,
        changes,
        limit: 1_000_000,
        ..ReadOptions::default()
    }
}

/// Everything about how a file reads that doesn't depend on fonts.
fn read_answers(bytes: &[u8]) -> Answers {
    let mut out = vec![("markdown".to_owned(), said(to_text(bytes, "")))];
    let (docx, notes) = match open_any(bytes) {
        Ok(opened) => opened,
        Err(e) => {
            out.push(("open".into(), e));
            return out;
        }
    };
    out.push(("notes".into(), notes.join("\n")));
    let mut ask = |what: &str, options: &ReadOptions| {
        let text = said(blocks(&docx, options));
        out.push((what.to_owned(), text.clone()));
        text
    };
    let plain = ask("blocks", &look(false, false, false));
    let formatted = ask("formatting", &look(true, false, false));
    ask("comments", &look(false, true, false));
    ask("changes", &look(false, false, true));
    let every = look(true, true, true);
    ask("everything", &every);
    ask(
        "short",
        &ReadOptions {
            limit: 700,
            ..every.clone()
        },
    );
    let ids = ids_in(&plain);
    let count = ids.len();
    let mut wanted = names_in(&plain);
    if count > 0 {
        wanted.push(ids[count / 2].to_lowercase());
        wanted.push(format!(" {} ", ids[count - 1]));
    }
    let inner = formatted.lines().rfind(|l| l.starts_with("      r"));
    if let Some((_, rest)) = inner.and_then(|l| l.split_once('[')) {
        wanted.push(rest.split(']').next().unwrap_or_default().to_owned());
    }
    for name in wanted {
        ask(
            &format!("block {name}"),
            &ReadOptions {
                block: Some(name.clone()),
                ..every.clone()
            },
        );
        ask(
            &format!("two from {name}"),
            &ReadOptions {
                block: Some(name),
                count: Some(2),
                ..every.clone()
            },
        );
    }
    for (start, count) in [
        (0, Some(0)),
        (2, None),
        (count / 2, Some(2)),
        (count + 1, None),
    ] {
        ask(
            &format!("from {start} count {}", count.unwrap_or(99)),
            &ReadOptions {
                start: Some(start),
                count,
                ..every.clone()
            },
        );
    }
    out.push(("preview".into(), preview(&docx, &ids, 6000)));
    out.push(("short preview".into(), preview(&docx, &ids, 300)));
    out
}

/// What depends on the pages.
fn page_answers(bytes: &[u8]) -> Answers {
    let Some((docx, _)) = settled(bytes).and_then(|b| open_any(&b).ok()) else {
        return Vec::new();
    };
    let shown = said(outline(&docx));
    let count = shown.split(' ').next().and_then(|n| n.parse().ok());
    let count: usize = count.expect("a number of pages");
    let mut out = vec![("outline".to_owned(), shown)];
    let mut done = Vec::new();
    for pages in [
        (1, 1),
        (1, 2),
        (2, 2),
        (2, 3),
        (count / 2, count / 2),
        (count, count),
        (count, count + 5),
        (count + 1, count + 1),
        (0, 1),
    ] {
        if done.contains(&pages) {
            continue;
        }
        done.push(pages);
        let options = ReadOptions {
            pages: Some(pages),
            limit: 1_000_000,
            ..ReadOptions::default()
        };
        out.push((
            format!("pages {}-{}", pages.0, pages.1),
            said(blocks(&docx, &options)),
        ));
    }
    out
}

fn write(name: &str, files: Vec<(String, Vec<u8>)>, with_pages: bool) {
    let mut out = String::new();
    for (file, bytes) in files {
        out.push_str(&format!("# {file}\n"));
        let mut answers = read_answers(&bytes);
        if with_pages {
            answers.extend(page_answers(&bytes));
        }
        for (what, text) in answers {
            // To see a text that is another in Blood.
            if std::env::var("COWORK_SHOW_INTEROP").is_ok_and(|w| w == format!("{file}: {what}")) {
                eprintln!("{text}");
            }
            out.push_str(&format!("{}\t{what}\n", kept(&text)));
        }
    }
    expect(AREA, name, out);
}

fn text_parts(all: &Value) -> Parts {
    let mut out = Parts::new();
    for (name, value) in all.as_object().expect("parts") {
        out.insert(name.clone(), part_of(value));
    }
    out
}

/// Parts are text, or numbers when they are none.
fn part_of(value: &Value) -> Vec<u8> {
    match value {
        Value::String(text) => text.clone().into_bytes(),
        Value::Array(bytes) => bytes
            .iter()
            .map(|b| b.as_u64().expect("a byte") as u8)
            .collect(),
        _ => panic!("no part"),
    }
}

#[test]
fn files_of_doc_files() {
    let all = json_of("interop/doc_files/documents.json");
    let mut shared = Parts::new();
    for p in all["parts"].as_array().expect("parts") {
        shared.insert(p[0].as_str().expect("a name").to_owned(), part_of(&p[1]));
    }
    let files = all["documents"].as_array().expect("documents").iter();
    let files = files.map(|d| {
        let mut parts = shared.clone();
        parts.insert("word/document.xml".into(), part_of(&d["document"]));
        (
            d["name"].as_str().expect("a name").to_owned(),
            zipped(&parts),
        )
    });
    write("doc_files.txt", files.collect(), true);
}

#[test]
fn files_of_doc_layout() {
    let names = String::from_utf8(fixture("interop/doc_layout/names.txt")).expect("text");
    let files = names.split_whitespace().map(|n| {
        (
            n.to_owned(),
            fixture(&format!("interop/doc_layout/{n}.docx")),
        )
    });
    write("doc_layout.txt", files.collect(), true);
}

#[test]
fn files_of_doc_rtf() {
    let folder =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop/doc_rtf/source");
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(folder)
        .expect("the folder")
        .map(|entry| entry.expect("a file").path())
        .filter(|path| path.extension().is_some_and(|e| e == "rtf"))
        .map(|path| {
            let name = path.file_stem().expect("a name").to_string_lossy();
            (name.into_owned(), std::fs::read(&path).expect("a file"))
        })
        .collect();
    files.sort();
    write("doc_rtf.txt", files, true);
}

#[test]
fn files_of_doc_older() {
    let archive = unzipped(&fixture("interop/doc_older/files.zip"));
    // The random ones are large, and much alike.
    let chosen = |name: &str| {
        let number = name.trim_end_matches(".doc").rsplit('_').next();
        let is_random = name.starts_with("wild") || name.starts_with("early");
        !is_random || number.is_some_and(|n| n.len() == 1)
    };
    let mut files: Vec<_> = archive.into_iter().filter(|(n, _)| chosen(n)).collect();
    for name in ["macros.doc", "made-by-textutil.doc"] {
        files.push((name.to_owned(), fixture(name)));
    }
    write("doc_older.txt", files, true);
}

const NAMES: &str = r#"xmlns:office="o" xmlns:style="s" xmlns:text="t" xmlns:table="b" xmlns:draw="d" xmlns:fo="f" xmlns:svg="v" xmlns:xlink="x" xmlns:dc="c" xmlns:meta="m""#;

#[test]
fn files_of_doc_odt() {
    let text = String::from_utf8(fixture("interop/doc_odt/cases.txt")).expect("text");
    let mut files = Vec::new();
    for case in text.split("=== ").skip(1) {
        let (name, rest) = case.split_once('\n').expect("a name");
        let given: HashMap<&str, &str> = rest
            .split("--- ")
            .skip(1)
            .filter_map(|p| p.split_once('\n'))
            .collect();
        let get = |name: &str| given.get(name).copied().unwrap_or_default();
        let content = given.get("content").map_or_else(
            || {
                format!(
                    "<office:document-content {NAMES}><office:automatic-styles>{}</office:automatic-styles><office:body><office:text>{}</office:text></office:body></office:document-content>",
                    get("styles"),
                    get("body")
                )
            },
            |whole| (*whole).to_owned(),
        );
        let shared = format!(
            "<office:document-styles {NAMES}>{}</office:document-styles>",
            get("shared")
        );
        let mut parts = Parts::from([
            (
                "mimetype".to_owned(),
                b"application/vnd.oasis.opendocument.text".to_vec(),
            ),
            ("content.xml".to_owned(), content.into_bytes()),
            ("styles.xml".to_owned(), shared.into_bytes()),
            (
                "Pictures/a.png".to_owned(),
                fixture("interop/doc_odt/a.png"),
            ),
        ]);
        for (part, text) in &given {
            if let Some(file) = part.strip_prefix("file ") {
                parts.insert(file.into(), text.as_bytes().to_vec());
            }
        }
        files.push((name.to_owned(), zipped(&parts)));
    }
    write("doc_odt.txt", files, true);
}

fn edit_options(all: &Value, track: bool) -> EditOptions {
    EditOptions {
        author: "Ada Editor".into(),
        date: "2026-01-02T03:04:05Z".into(),
        track: Some(track),
        pictures: all.get("dot").map_or_else(HashMap::new, |dot| {
            HashMap::from([("dot.png".to_owned(), Arc::from(part_of(dot)))])
        }),
    }
}

#[test]
fn files_of_doc_edit() {
    let mut files = Vec::new();
    let mut changed = Vec::new();
    for name in ["rich", "foreign"] {
        let all = json_of(&format!("interop/doc_edit/{name}.json"));
        let file = zipped(&text_parts(&all["parts"]));
        for (i, case) in all["cases"].as_array().expect("cases").iter().enumerate() {
            // Every second one, and what `blood/doc_edit` does better.
            if i % 2 == 0 {
                continue;
            }
            if name == "foreign" && i == 19 {
                continue;
            }
            let ops = read_ops(&case["ops"]);
            let edited = ops.and_then(|ops| apply(&file, &ops, edit_options(&all, i % 4 == 1)));
            if let Ok(edited) = edited {
                changed.push((format!("{name} {i}"), edited.bytes));
            }
        }
        files.push((name.to_owned(), file));
    }
    let lists = json_of("interop/doc_edit/lists.json");
    for (i, case) in lists["cases"].as_array().expect("cases").iter().enumerate() {
        files.push((format!("lists {i}"), zipped(&text_parts(&case["parts"]))));
    }
    let new = json_of("interop/doc_edit/new.json");
    for (i, case) in new["cases"].as_array().expect("cases").iter().enumerate() {
        let spec = serde_json::from_value::<NewDocument>(case["spec"].clone());
        let made = spec.map_err(|e| e.to_string());
        let made = made.and_then(|spec| create(&spec, edit_options(&new, false)));
        if let Ok(made) = made {
            files.push((format!("new {i}"), made.bytes));
        }
    }
    write("doc_edit.txt", files, true);
    write("changed.txt", changed, false);
}

/// Documents for this area: long ones, with sections, notes that are shown, links to email addresses, and changes.
fn own_documents() -> Value {
    let mut long = String::from("Start of it all.\n\n");
    for n in 1..=14 {
        long.push_str(&format!("# Chapter {n}\n\n"));
        long.push_str(&"Words that fill the lines of this page, one after another. ".repeat(24));
        long.push_str("\n\n");
        for part in 1..=3 {
            long.push_str(&format!(
                "## Part {n}.{part}\n\nText of the part.\n\n1. first\n2. second\n   - inner\n\n"
            ));
        }
    }
    let rows: String = (0..160)
        .map(|n| format!("| row {n} | {} | *n* |\n", n * 7))
        .collect();
    let table =
        format!("Before\n\n| Name | Number | Note |\n|---|--:|:-:|\n{rows}\nAfter it\n\n# End\n");
    let one = "One paragraph that goes on for several pages without an end. ".repeat(400);
    json!([
        {"name": "long", "spec": {"markdown": long, "header": {"left": "Plan", "right": "{PAGE}"}}},
        {"name": "small pages", "spec": {"markdown": long, "page": {"size": "a5", "columns": 2}}},
        {"name": "table", "spec": {"markdown": table}},
        {"name": "one paragraph", "spec": {"markdown": format!("Before\n\n{one}\n\nAfter\n\n# Last\n\nEnd")}},
        {"name": "addresses", "spec": {"markdown": "Write to [ann@example.com](mailto:ann@example.com) or [Bob](mailto:bob@example.com), and see <https://example.com>.\n\n| Who | Where |\n|---|---|\n| Ann | [ann@example.com](mailto:ann@example.com) |\n\nNot a link: ann@example.com"}},
        {"name": "contents", "spec": {"title": "Plan", "cover": true, "table_of_contents": true, "markdown": long}, "settled": true, "ops": [{"op": "update_table_of_contents"}]},
        {"name": "changed", "spec": {"markdown": table}, "ops": [
            {"op": "replace_text", "find": "row 1", "replace": "line 1"},
            {"op": "insert", "at": "start", "markdown": "# New\n\nInserted *before* all."},
            {"op": "add_comment", "find": "Before", "text": "Is this\nright?", "block": "Before"},
            {"op": "replace_text", "find": "After it", "replace": "Behind it", "expect": 1}
        ]},
        {"name": "sections", "spec": {"blocks": [
            {"type": "heading", "level": 1, "text": "Upright"},
            {"type": "paragraph", "text": "a ".repeat(3000)},
            {"type": "section_break"},
            {"type": "heading", "level": 1, "text": "Across"},
            {"type": "paragraph", "text": "b ".repeat(3000)},
            {"type": "page_break"},
            {"type": "paragraph", "text": "c"}
        ], "page": {"orientation": "landscape"}}}
    ])
}

#[test]
fn own_files() {
    let all = own_documents();
    let mut files = Vec::new();
    let nothing = Value::Object(Map::new());
    for one in all.as_array().expect("documents") {
        let name = one["name"].as_str().expect("a name");
        let spec: NewDocument = serde_json::from_value(one["spec"].clone()).expect("a document");
        let mut bytes = create(&spec, edit_options(&nothing, false))
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .bytes;
        // The numbers of pages depend on the fonts.
        if one.get("settled").is_some() {
            bytes = settled(&bytes).expect("a document");
        }
        if let Some(ops) = one.get("ops") {
            for op in ops.as_array().expect("operations") {
                let ops = read_ops(&json!([op])).unwrap_or_else(|e| panic!("{name}: {e}"));
                // One without a place that is there says so, on both sides.
                if let Ok(edited) = apply(&bytes, &ops, edit_options(&nothing, true)) {
                    bytes = edited.bytes;
                }
            }
        }
        files.push((name.to_owned(), bytes));
    }
    super::expect_json(AREA, "own.json", &all);
    write("own.txt", files, true);
}

const WORDS: &str = "the plan for next year says that costs of the new house grow slower than rent and people like it when rooms have light ";

/// The documents of `blood/documents/src/benches.blood`: plain text, text with many looks and fonts, and a table with borders.
fn long_documents() -> Vec<(&'static str, Vec<u8>)> {
    let mut plain = String::new();
    for n in 0..7000 {
        if n % 50 == 0 {
            plain.push_str(&format!("# Chapter {}\n\n", n / 50 + 1));
        }
        plain.push_str(&format!("{WORDS}**bold** {WORDS}*red* café {WORDS}\n\n"));
    }
    let spec = NewDocument {
        markdown: Some(plain),
        ..NewDocument::default()
    };
    let mut looks = String::new();
    for n in 0..5000 {
        looks.push_str(r#"<w:p><w:pPr><w:spacing w:after="120"/></w:pPr>"#);
        for (i, word) in WORDS.split_whitespace().enumerate() {
            let look = [
                "<w:b/>",
                "<w:i/>",
                r#"<w:u w:val="single"/>"#,
                "<w:strike/>",
                r#"<w:color w:val="C80000"/>"#,
                r#"<w:color w:val="005AA0"/>"#,
                r#"<w:highlight w:val="yellow"/>"#,
                "<w:b/><w:i/>",
            ][(n + i) % 8];
            let font = ["Arial", "Times New Roman", "Courier New", "Georgia"][(n + i / 3) % 4];
            let size = 18 + (i % 5) * 2;
            looks.push_str(&format!(
                r#"<w:r><w:rPr><w:rFonts w:ascii="{font}" w:hAnsi="{font}"/>{look}<w:sz w:val="{size}"/></w:rPr><w:t xml:space="preserve">{word} {word} </w:t></w:r>"#
            ));
        }
        looks.push_str("</w:p>");
    }
    let sides = ["top", "left", "bottom", "right", "insideH", "insideV"];
    let borders = sides.map(|s| format!(r#"<w:{s} w:val="single" w:sz="4" w:color="808080"/>"#));
    let mut table = format!(
        "<w:tbl><w:tblPr><w:tblBorders>{}</w:tblBorders></w:tblPr><w:tblGrid>{}</w:tblGrid>",
        borders.concat(),
        r#"<w:gridCol w:w="1500"/>"#.repeat(6)
    );
    for n in 0..20_000 {
        table.push_str("<w:tr>");
        for i in 0..6 {
            let side = r#"<w:bottom w:val="double" w:sz="8" w:color="C80000"/>"#;
            let own = if (n + i) % 7 == 0 { side } else { "" };
            table.push_str(&format!(
                r#"<w:tc><w:tcPr><w:tcW w:w="1500" w:type="dxa"/><w:tcBorders>{own}</w:tcBorders></w:tcPr><w:p><w:r><w:t>{}.{i} light rooms</w:t></w:r></w:p></w:tc>"#,
                n * 7 % 1000
            ));
        }
        table.push_str("</w:tr>");
    }
    table.push_str("</w:tbl>");
    vec![
        (
            "plain",
            create(&spec, EditOptions::default()).expect("a file").bytes,
        ),
        ("looks", with_body(&looks)),
        ("table", with_body(&table)),
    ]
}

/// A small document with this body.
fn with_body(body: &str) -> Vec<u8> {
    let types = "http://schemas.openxmlformats.org/package/2006";
    let main = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
    let parts = [
        (
            "[Content_Types].xml",
            format!(
                r#"<Types xmlns="{types}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<Relationships xmlns="{types}/relationships"><Relationship Id="rId1" Type="{main}" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        (
            "word/document.xml",
            format!(
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:p/></w:body></w:document>"#
            ),
        ),
    ];
    zipped(
        &parts
            .map(|(n, text)| (n.to_owned(), text.into_bytes()))
            .into(),
    )
}

/// Prints how long the pages and the PDF of long documents take, as the medians of several times. With `COWORK_SPEED_FOLDER`
/// the files are written there, or read when they are there already. `cargo test --release -p cowork-office --lib
/// blood_interop::documents::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    use crate::docs::layout;
    use crate::render::{PageSelection, PdfMetadata, write_pdf};
    use std::time::Instant;

    let folder = std::env::var_os("COWORK_SPEED_FOLDER").map(PathBuf::from);
    let files = match &folder {
        Some(f) if f.join("table.docx").exists() => ["plain", "looks", "table"]
            .map(|n| {
                (
                    n,
                    std::fs::read(f.join(format!("{n}.docx"))).expect("a file"),
                )
            })
            .to_vec(),
        _ => long_documents(),
    };
    for (name, bytes) in files {
        if let Some(f) = &folder {
            std::fs::write(f.join(format!("{name}.docx")), &bytes).expect("a file");
        }
        let mut times = [const { Vec::new() }; 4];
        let mut about = (0, 0);
        for _ in 0..9 {
            let start = Instant::now();
            let (docx, _) = open_any(&bytes).expect("a document");
            let opened = start.elapsed();
            let pages = layout::Pages::all(&docx, layout::Options::default());
            let laid_out = start.elapsed();
            let drawn = pages.paint(PageSelection::ALL).into_laid_out();
            let painted = start.elapsed();
            let list: Vec<_> = drawn.pages.iter().map(|p| &p.page).collect();
            let pdf = write_pdf(&list, &PdfMetadata::default()).expect("a PDF");
            let written = start.elapsed();
            about = (list.len(), pdf.len());
            for (list, time) in times.iter_mut().zip([
                opened,
                laid_out - opened,
                painted - laid_out,
                written - painted,
            ]) {
                list.push(time.as_secs_f64() * 1000.0);
            }
        }
        let [open, lay_out, paint, write] = times.map(|mut t| {
            t.sort_by(f64::total_cmp);
            t[t.len() / 2]
        });
        println!(
            "{name}: {} pages, {} bytes: open {open:.1}, lay out {lay_out:.1}, paint {paint:.1}, write {write:.1} ms",
            about.0, about.1
        );
    }
}
