//! Fixtures for `blood/doc_rtf`, see [`super`].
//!
//! The files are in `source` next to the results. Those named `rust_…` are from the tests of `docs/rtf`, `textutil` made
//! those with its name from a page and a text, and the others go through what a file can have, one thing after another.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Cursor, Read as _};
use std::path::PathBuf;

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::expect_json;

/// The reader for the text alone, which nothing outside of `docs` can call.
#[path = "."]
mod docs {
    pub(crate) use crate::docs::codepage;

    #[path = "."]
    #[allow(dead_code, clippy::duplicate_mod)]
    pub mod rtf {
        #[path = "../docs/rtf/plain.rs"]
        pub mod plain;
        #[path = "../docs/rtf/tokens.rs"]
        mod tokens;

        mod header {
            pub fn page_of(charset: i32) -> Option<u16> {
                super::super::codepage::of_charset(u8::try_from(charset).ok()?)
            }
        }
    }
}

const AREA: &str = "doc_rtf";
/// Damaged files for each of the others.
const DAMAGED: u64 = 40;
/// Files with words that stand in for characters. Blood doesn't take these twice, so its plain text is another one.
const OTHER_TEXTS: [&str; 3] = ["rust_code_pages", "unicode", "unicode_words"];

fn sources() -> Vec<(String, Vec<u8>)> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(AREA)
        .join("source");
    let mut out: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "rtf"))
        .map(|path| {
            let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
            (name, std::fs::read(path).unwrap())
        })
        .collect();
    out.sort();
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct Made {
    notes: Vec<String>,
    parts: BTreeMap<String, String>,
}

/// Every part of the document that Rust makes of a file, or why it makes none.
fn converted(bytes: &[u8]) -> Result<Made, String> {
    let made = crate::docs::to_docx(bytes).expect("an RTF file")?;
    let mut archive = zip::ZipArchive::new(Cursor::new(made.bytes)).unwrap();
    let mut parts = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        let name = entry.name().unwrap().into_owned();
        let text = match String::from_utf8(bytes) {
            Ok(text) if name.ends_with(".xml") || name.ends_with(".rels") => text,
            Ok(text) => hex(text.as_bytes()),
            Err(e) => hex(e.as_bytes()),
        };
        parts.insert(name, text);
    }
    Ok(Made {
        notes: made.notes,
        parts,
    })
}

/// The text without the formatting. Text at the very end of a file is lost here, so a group ends after it.
fn plain(bytes: &[u8]) -> String {
    let bytes = [bytes, b"  }"].concat();
    docs::rtf::plain::plain_text(&bytes, crate::zip_guard::MAX_DOCUMENT_TEXT)
}

/// The results of several files. Parts are often the same, so each text is there once.
#[derive(Default)]
struct Results {
    texts: Vec<String>,
    places: BTreeMap<String, usize>,
}

impl Results {
    /// Long texts are kept as their SHA-256.
    fn place(&mut self, text: String) -> usize {
        let kept = if text.len() > 1_500 {
            format!("{} bytes, {}", text.len(), hex(&Sha256::digest(&text)))
        } else {
            text
        };
        *self.places.entry(kept.clone()).or_insert_with(|| {
            self.texts.push(kept);
            self.texts.len() - 1
        })
    }

    fn file(&mut self, name: &str, bytes: &[u8]) -> Value {
        let text = self.place(plain(bytes));
        match converted(bytes) {
            Ok(made) => {
                let mut parts = Map::new();
                for (part, text) in made.parts {
                    let at = self.place(text);
                    parts.insert(part, at.into());
                }
                json!({ "file": name, "text": text, "notes": made.notes, "parts": parts })
            }
            Err(problem) => json!({ "file": name, "text": text, "problem": problem }),
        }
    }
}

#[test]
fn documents() {
    let mut results = Results::default();
    let files: Vec<_> = sources()
        .iter()
        .map(|(name, bytes)| results.file(name, bytes))
        .collect();
    expect_json(
        AREA,
        "documents.json",
        &json!({ "texts": results.texts, "files": files }),
    );
}

/// Numbers that the Blood tests get in the same way.
struct Chance(u64);

impl Chance {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % end
    }
}

const BYTES: &[u8] = b"{}\\ ;-09'*abcf\n";
const PIECES: [&str; 32] = [
    "{",
    "}",
    "\\par ",
    "\\cell ",
    "\\row ",
    "{\\pict ",
    "\\'",
    "\\'93",
    "\\u-10179 ",
    "\\u8364 ",
    "\\uc0 ",
    "\\bin5 ",
    "{\\field ",
    "{\\*\\fldinst PAGE",
    "{\\footnote ",
    "{\\header ",
    "\\trowd",
    "\\cellx1000 ",
    "{\\shp{\\*\\shpinst",
    "{\\shptxt ",
    "\\plain ",
    "\\pard",
    "\\itap2 ",
    "\\intbl ",
    "\\nestcell ",
    "\\nestrow ",
    "\\ls2 ",
    "\\f3 ",
    "\\s1 ",
    "\\sect ",
    "999999999999",
    "-",
];

/// The file with some damage: pieces that move, that change, that are gone, and that are too much.
fn damaged(source: &[u8], seed: u64) -> Vec<u8> {
    let mut chance = Chance(seed);
    let mut bytes = source.to_vec();
    for _ in 0..=chance.below(8) {
        // What makes it a file of this kind stays.
        let at = 5 + chance.below(bytes.len().max(6) - 5);
        match chance.below(4) {
            0 => {
                let from = 5 + chance.below(bytes.len().max(6) - 5);
                let length = chance
                    .below(40)
                    .min(bytes.len().saturating_sub(at.max(from)));
                let end = bytes.len();
                bytes.copy_within(from.min(end)..(from + length).min(end), at);
            }
            1 => {
                let new = BYTES[chance.below(BYTES.len())];
                if let Some(byte) = bytes.get_mut(at) {
                    *byte = new;
                }
            }
            2 => {
                let end = (at + chance.below(30)).min(bytes.len());
                bytes.drain(at.min(end)..end);
            }
            _ => {
                let piece = PIECES[chance.below(PIECES.len())];
                let at = at.min(bytes.len());
                bytes.splice(at..at, piece.bytes());
            }
        }
    }
    bytes
}

/// All that Rust makes of a file, as one text. `text` is that without the formatting.
fn everything(bytes: &[u8], text: String) -> String {
    let mut out = text;
    match converted(bytes) {
        Ok(made) => {
            for note in made.notes {
                write!(out, "\n{note}").unwrap();
            }
            for (name, text) in made.parts {
                write!(out, "\n{name}\n{text}").unwrap();
            }
        }
        Err(problem) => write!(out, "\n{problem}").unwrap(),
    }
    out
}

#[test]
fn damaged_documents() {
    let folder = std::env::var_os("COWORK_RTF_FOLDER").map(PathBuf::from);
    let mut files = Map::new();
    for (name, source) in sources() {
        // Slow, and there is little in it to damage.
        if name == "deep" {
            continue;
        }
        let made = (0..DAMAGED).map(|seed| {
            let bytes = damaged(&source, seed);
            let text = if OTHER_TEXTS.contains(&&*name) {
                String::new()
            } else {
                plain(&bytes)
            };
            let text = everything(&bytes, text);
            if let Some(folder) = &folder {
                std::fs::write(folder.join(format!("{name}-{seed}.txt")), &text).unwrap();
            }
            hex(&Sha256::digest(&text)[..4])
        });
        let made: Vec<_> = made.collect();
        files.insert(name, made.join(" ").into());
    }
    expect_json(AREA, "damaged.json", &files);
}
