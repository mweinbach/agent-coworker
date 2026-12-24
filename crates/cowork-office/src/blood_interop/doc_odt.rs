//! Fixtures for `blood/doc_odt`, see [`super`].
//!
//! `cases.txt` has the documents in a form that both languages read: `=== name` begins one, and `--- part` a part of it. The
//! parts `styles`, `body` and `shared` get what is around them in every document here. The results are what Rust makes of
//! them, and of copies where values were moved to other places.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Cursor, Read as _, Write as _};
use std::path::PathBuf;

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::{expect, expect_json};

const AREA: &str = "doc_odt";
const NAMES: &str = r#"xmlns:office="o" xmlns:style="s" xmlns:text="t" xmlns:table="b" xmlns:draw="d" xmlns:fo="f" xmlns:svg="v" xmlns:xlink="x" xmlns:dc="c" xmlns:meta="m""#;

/// How many damaged copies of each case the fixture has.
const COPIES: u64 = 25;
const ODD: [&str; 13] = [
    "-99999999in",
    "99999999999999",
    "NaN%",
    "",
    "1e308pt",
    "#",
    "0",
    "-1",
    "50%",
    "1.25cm",
    "true",
    "none",
    "3",
];

struct Case {
    name: String,
    /// The files in the archive.
    parts: BTreeMap<String, String>,
}

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop/doc_odt")
}

fn cases() -> Vec<Case> {
    let text = std::fs::read_to_string(folder().join("cases.txt")).unwrap();
    let mut out = Vec::new();
    for case in text.split("=== ").skip(1) {
        let (name, rest) = case.split_once('\n').unwrap();
        let given: BTreeMap<_, _> = rest
            .split("--- ")
            .skip(1)
            .map(|p| p.split_once('\n').unwrap())
            .collect();
        let get = |name: &str| given.get(name).copied().unwrap_or_default();
        let content = match given.get("content") {
            Some(whole) => (*whole).to_owned(),
            None => format!(
                "<office:document-content {NAMES}><office:automatic-styles>{}</office:automatic-styles><office:body><office:text>{}</office:text></office:body></office:document-content>",
                get("styles"),
                get("body")
            ),
        };
        let shared = format!(
            "<office:document-styles {NAMES}>{}</office:document-styles>",
            get("shared")
        );
        let mut parts = BTreeMap::from([("content.xml".into(), content)]);
        parts.insert("styles.xml".into(), shared);
        for (part, text) in given {
            if let Some(file) = part.strip_prefix("file ") {
                parts.insert(file.into(), text.into());
            }
        }
        out.push(Case {
            name: name.into(),
            parts,
        });
    }
    out
}

fn zipped(parts: &BTreeMap<String, String>, picture: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let mut add = |name: &str, bytes: &[u8]| {
        zip.start_file(name, options).unwrap();
        zip.write_all(bytes).unwrap();
    };
    add("mimetype", b"application/vnd.oasis.opendocument.text");
    for (name, text) in parts {
        add(name, text.as_bytes());
    }
    add("Pictures/a.png", picture);
    zip.finish().unwrap().into_inner()
}

/// The new document part by part, and what is said about it.
fn made_of(bytes: &[u8]) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
    let made = crate::docs::to_docx(bytes).expect("an .odt file")?;
    let mut archive = zip::ZipArchive::new(Cursor::new(made.bytes)).unwrap();
    let mut parts = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap_or_else(|e| hex(e.as_bytes()));
        parts.insert(entry.name().unwrap().into_owned(), text);
    }
    Ok((parts, made.notes))
}

/// The plain text, which this crate only gives for files that can't be converted. An element after the last one makes it one
/// of those, and says nothing.
fn plain_of(parts: &BTreeMap<String, String>) -> String {
    let mut parts = parts.clone();
    parts.get_mut("content.xml").unwrap().push_str("<x/>");
    let text = crate::docs::to_text(&zipped(&parts, b""), "a.odt");
    text.unwrap_or_else(|problem| format!("! {problem}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Everything about a file in one text.
fn whole(parts: &BTreeMap<String, String>, picture: &[u8]) -> String {
    let mut out = String::new();
    match made_of(&zipped(parts, picture)) {
        Ok((parts, notes)) => {
            for (name, text) in parts {
                write!(out, "=== {name}\n{text}\n").unwrap();
            }
            write!(out, "=== notes\n{}\n", notes.join("\n")).unwrap();
        }
        Err(problem) => write!(out, "=== problem\n{problem}\n").unwrap(),
    }
    write!(out, "=== plain\n{}", plain_of(parts)).unwrap();
    out
}

/// Puts values into the places of others, so that the file still reads as XML.
fn damage(source: &mut String, times: usize, next: &mut impl FnMut(usize) -> usize) {
    for _ in 0..times {
        let quotes: Vec<usize> = source.match_indices('"').map(|m| m.0).collect();
        let count = quotes.len() / 2;
        if count == 0 {
            return;
        }
        let (from, to) = (next(count), next(count));
        let new = match next(2) {
            0 => ODD[next(ODD.len())].to_owned(),
            _ => source[quotes[2 * from] + 1..quotes[2 * from + 1]].to_owned(),
        };
        source.replace_range(quotes[2 * to] + 1..quotes[2 * to + 1], &new);
    }
}

fn damaged(case: &Case, seed: u64) -> BTreeMap<String, String> {
    let mut state = seed;
    let mut next = |below: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % below
    };
    let mut parts = case.parts.clone();
    for name in ["content.xml", "styles.xml"] {
        let times = 1 + next(12);
        damage(parts.get_mut(name).unwrap(), times, &mut next);
    }
    parts
}

#[test]
fn texts_become_word_documents() {
    let picture = std::fs::read(folder().join("a.png")).unwrap();
    let mut texts: Vec<String> = Vec::new();
    let mut places: BTreeMap<String, usize> = BTreeMap::new();
    let mut place = |text: String| {
        *places.entry(text.clone()).or_insert_with(|| {
            texts.push(text);
            texts.len() - 1
        })
    };
    let mut files = Vec::new();
    for case in cases() {
        let bytes = zipped(&case.parts, &picture);
        let plain = plain_of(&case.parts);
        files.push(match made_of(&bytes) {
            Ok((parts, notes)) => {
                let parts: Map<String, Value> = parts
                    .into_iter()
                    .map(|(name, text)| (name, place(text).into()))
                    .collect();
                json!({ "name": case.name, "parts": parts, "notes": notes, "plain": plain })
            }
            Err(problem) => json!({ "name": case.name, "problem": problem, "plain": plain }),
        });
    }
    expect_json(
        AREA,
        "results.json",
        &json!({ "texts": texts, "files": files }),
    );
}

#[test]
fn damaged_texts_give_the_same() {
    let picture = std::fs::read(folder().join("a.png")).unwrap();
    let mut out = String::new();
    for case in cases() {
        for seed in 0..COPIES {
            let parts = damaged(&case, seed);
            let made = whole(&parts, &picture);
            writeln!(out, "{}", &hex(&Sha256::digest(&made))[..32]).unwrap();
        }
    }
    expect(AREA, "damaged.txt", out);
}
