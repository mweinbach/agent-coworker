//! Fixtures for `blood/slide_edit`, see [`super`].
//!
//! The decks in `slide_edit/` and the changes in `slide_edit/cases.json` are given. This applies each change to a fresh copy
//! of its deck, and keeps what it answered, or why it was refused, and the parts that differ from before. All text in the
//! decks is in the font that comes with both sides, as others depend on the computer.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

use serde_json::{Value, json};

use super::expect;
use crate::slides::{Clip, Deck, Files, Source, WordsOf, create, open_any};

const AREA: &str = "slide_edit";

type Parts = BTreeMap<String, Vec<u8>>;

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(AREA)
}

fn read(name: &str) -> Vec<u8> {
    let path = folder().join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A sound of five seconds.
fn sound() -> Vec<u8> {
    let mut out = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(8000u32.to_le_bytes());
    out.extend(16_000u32.to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(80_000u32.to_le_bytes());
    out.resize(out.len() + 80_000, 0);
    out
}

fn unpack(bytes: &[u8]) -> Parts {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("an archive");
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).expect("a part");
            let mut content = Vec::new();
            file.read_to_end(&mut content).expect("bytes");
            (file.name().expect("a name").into_owned(), content)
        })
        .collect()
}

/// The parts of a deck, and those of the workbooks in it.
fn parts_of(deck: &Deck) -> Parts {
    let mut out = unpack(&deck.save().expect("bytes"));
    let books: Vec<String> = out
        .keys()
        .filter(|n| n.ends_with(".xlsx"))
        .cloned()
        .collect();
    for name in books {
        let book = out.remove(&name).expect("a workbook");
        for (inner, content) in unpack(&book) {
            out.insert(format!("{name}!{inner}"), content);
        }
    }
    out
}

/// Text as it is. Of everything else its length and a sum of its bytes.
fn content_value(name: &str, bytes: &[u8]) -> Value {
    if name.ends_with(".xml") || name.ends_with(".rels") {
        return String::from_utf8(bytes.to_vec()).expect("text").into();
    }
    let sum = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |sum, b| {
        (sum ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{} bytes, {sum:016x}", bytes.len()).into()
}

fn changes(before: &Parts, after: &Parts) -> Value {
    let mut out = serde_json::Map::new();
    for (name, bytes) in after {
        if name != "docProps/core.xml" && before.get(name) != Some(bytes) {
            out.insert(name.clone(), content_value(name, bytes));
        }
    }
    for name in before.keys().filter(|n| !after.contains_key(*n)) {
        out.insert(name.clone(), Value::Null);
    }
    out.into()
}

fn slide_id(deck: &Deck, position: &Value) -> String {
    let position = position.as_u64().expect("a position") as usize;
    deck.slides().expect("slides")[position - 1].id.clone()
}

fn texts(list: &Value) -> Vec<String> {
    let list = list.as_array().expect("a list").iter();
    list.map(|v| v.as_str().expect("text").to_owned()).collect()
}

fn apply(decks: &[Deck], deck: &mut Deck, case: &Value, files: &Files) -> Result<Value, String> {
    if let Some(operations) = case.get("ops") {
        return deck
            .edit(operations.as_array().expect("a list"), files)
            .map(Value::from);
    }
    if let Some(clip) = case.get("clip") {
        let from = &decks[clip["deck"].as_u64().expect("a deck") as usize];
        let clip = if clip["shapes"].is_array() {
            Clip::shapes(
                from,
                &slide_id(from, &clip["slide"]),
                &texts(&clip["shapes"]),
            )?
        } else {
            let slides = clip["slides"].as_array().expect("a list").iter();
            Clip::slides(from, &slides.map(|p| slide_id(from, p)).collect::<Vec<_>>())?
        };
        let slide = slide_id(deck, &case["on"]);
        return deck
            .paste(&clip, &slide)
            .map(|new| json!({ "text": clip.text(), "new": new }));
    }
    let own = &case["words"];
    let number = |v: &Value| v.as_u64().expect("a number") as usize;
    let of = WordsOf {
        shape: own["shape"].as_str().expect("a shape").to_owned(),
        cell: own["cell"]
            .as_array()
            .map(|c| (number(&c[0]), number(&c[1]))),
        hide: false,
    };
    let slide = slide_id(deck, &own["slide"]);
    if let Some(format) = own.get("format") {
        let span = number(&own["span"][0])..number(&own["span"][1]);
        return deck
            .format_words(&slide, &of, span, format)
            .map(|()| Value::Null);
    }
    let sources: Vec<Source> = own["sources"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|s| Source {
            at: number(&s[0]),
            is_old: s[1] == true,
        })
        .collect();
    deck.retype(&slide, &of, own["text"].as_str().expect("text"), &sources)
        .map(|()| Value::Null)
}

fn results(cases: &[Value]) -> Vec<Value> {
    let names: Vec<String> =
        serde_json::from_slice(&read("decks.json")).expect("the names of the decks");
    let decks: Vec<Deck> = names
        .iter()
        .map(|n| open_any(&read(n)).expect("a deck").0)
        .collect();
    let before: Vec<Parts> = decks.iter().map(parts_of).collect();
    let files = Files::from([
        ("photo.png".to_owned(), read("photo.png")),
        ("talk.wav".to_owned(), sound()),
        ("notes.txt".to_owned(), b"These are only words.".to_vec()),
        ("other.pptx".to_owned(), read(&names[1])),
        (
            "other.ppt".to_owned(),
            include_bytes!("../../tests/fixtures/deck.ppt").to_vec(),
        ),
    ]);
    let one = |case: &Value| {
        if let Some(outline) = case.get("create") {
            return match create(outline.as_object().expect("an outline"), &files) {
                Ok((deck, slides)) => {
                    json!({ "answer": slides, "parts": changes(&Parts::new(), &parts_of(&deck)) })
                }
                Err(error) => json!({ "error": error }),
            };
        }
        let at = case["deck"].as_u64().expect("a deck") as usize;
        let mut deck = decks[at].clone();
        match apply(&decks, &mut deck, case, &files) {
            Ok(answer) => {
                json!({ "answer": answer, "parts": changes(&before[at], &parts_of(&deck)) })
            }
            Err(error) => json!({ "error": error }),
        }
    };
    cases
        .iter()
        .map(|case| {
            catch_unwind(AssertUnwindSafe(|| one(case)))
                .unwrap_or_else(|_| json!({ "panic": true }))
        })
        .collect()
}

fn packed(results: &[Value]) -> Vec<u8> {
    let lines: Vec<String> = results.iter().map(Value::to_string).collect();
    let mut out = flate2::GzBuilder::new().write(Vec::new(), flate2::Compression::best());
    out.write_all(format!("[\n{}\n]\n", lines.join(",\n")).as_bytes())
        .expect("bytes");
    out.finish().expect("bytes")
}

#[test]
fn changes_to_decks() {
    // A long list of cases from elsewhere, for looking for differences by hand.
    if let Some(path) = std::env::var_os("COWORK_SLIDE_CASES") {
        let path = PathBuf::from(path);
        let cases: Vec<Value> =
            serde_json::from_slice(&std::fs::read(&path).expect("cases")).expect("JSON");
        std::fs::write(path.with_extension("out.gz"), packed(&results(&cases))).expect("written");
        return;
    }
    let cases: Vec<Value> = serde_json::from_slice(&read("cases.json")).expect("JSON");
    expect(AREA, "results.json.gz", packed(&results(&cases)));
}

/// How long the changes take that `blood/slide_edit/src/benches_tests.blood` measures as well.
/// `cargo test --release -p cowork-office --lib slide_edit::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    let files = Files::new();
    let outline = |count: usize| {
        let slides: Vec<Value> = (0..count)
            .map(|i| {
                json!({ "title": format!("Slide {i}"), "body": ["One point", "Another point", { "text": "Deeper", "level": 2 }],
                    "add": [{ "op": "add_shape", "x": 700, "y": 400, "width": 100, "height": 60, "text": "Box" }] })
            })
            .collect();
        json!({ "theme": "clean", "fonts": { "heading": "Noto Sans", "body": "Noto Sans" }, "slides": slides })
    };
    let made = |count: usize| {
        let outline = outline(count);
        create(outline.as_object().expect("an outline"), &files)
            .expect("a deck")
            .0
    };
    let again = |deck: &Deck| Deck::open(&deck.save().expect("bytes")).expect("a deck");
    let shapes: Vec<Value> = (0..1000)
        .map(|i| {
            json!({ "op": "add_shape", "slide": 1, "x": i % 40 * 23 + 5, "y": i / 40 * 20 + 5, "width": 20, "height": 16, "text": "ab" })
        })
        .collect();
    let rows: Vec<Vec<String>> = (0..50)
        .map(|r| (0..20).map(|c| (r * c).to_string()).collect())
        .collect();
    let table = json!({ "op": "add_table", "slide": 1, "rows": rows, "x": 20, "y": 20, "width": 900, "height": 480 });
    let with = |operations: &[Value]| {
        let mut deck = made(2);
        deck.edit(operations, &files).expect("a change");
        again(&deck)
    };
    let long = again(&made(200));
    let full = with(&shapes);
    let wide = with(&[table]);

    let time = |name: &str, rounds: u32, act: &mut dyn FnMut(u32)| {
        if rounds > 1 {
            act(0);
        }
        let start = std::time::Instant::now();
        for i in 1..=rounds {
            act(i);
        }
        let one = start.elapsed().as_secs_f64() * 1000.0 / f64::from(rounds);
        println!("{name}: {one:.3} ms");
    };
    for (name, deck, at) in [
        ("long", &long, 99),
        ("shapes", &full, 0),
        ("table", &wide, 0),
    ] {
        let mut deck = deck.clone();
        let slide = deck.slides().expect("slides")[at].id.clone();
        let parts = parts_of(&deck);
        let doc = String::from_utf8_lossy(&parts[&format!("ppt/slides/slide{}.xml", at + 1)]);
        let id = doc.rsplit("<p:cNvPr id=\"").next().expect("a shape");
        let id = id.split('"').next().expect("an id").to_owned();
        let of = WordsOf {
            shape: id.clone(),
            cell: (name == "table").then_some((25, 10)),
            hide: false,
        };
        time(&format!("{name} letter"), 20, &mut |i| {
            let sources = [(0, true), (0, false)].map(|(at, is_old)| Source { at, is_old });
            let text = if i % 2 == 0 { "xy" } else { "xz" };
            deck.retype(&slide, &of, text, &sources).expect("typed");
        });
        time(&format!("{name} move"), 20, &mut |i| {
            let own = json!({ "op": "set_position", "slide": slide, "shape": id, "x": i % 100, "y": i % 70 });
            deck.edit(&[own], &files).expect("moved");
        });
        time(&format!("{name} color"), 20, &mut |i| {
            let fill = if i % 2 == 0 { "#0000FF" } else { "#0000AA" };
            let own = if name == "table" {
                json!({ "op": "set_table_cells", "slide": slide, "shape": id, "cells": [{ "row": 26, "column": 11, "fill": fill }] })
            } else {
                json!({ "op": "format_shape", "slide": slide, "shape": id, "fill": fill })
            };
            deck.edit(&[own], &files).expect("colored");
        });
    }
    let moves: Vec<Value> = (0..1000)
        .map(|i| json!({ "op": "set_position", "slide": 1, "shape": (6 + i).to_string(), "x": i % 90, "y": 7 }))
        .collect();
    time("1,000 moves", 1, &mut |_| {
        full.clone().edit(&moves, &files).expect("moved");
    });
    time("1,000 new shapes", 1, &mut |_| {
        long.clone().edit(&shapes, &files).expect("added");
    });
    let ids: Vec<String> = long.slides().expect("slides")[..100]
        .iter()
        .map(|s| s.id.clone())
        .collect();
    let clip = Clip::slides(&long, &ids).expect("a clip");
    let first = wide.slides().expect("slides")[0].id.clone();
    time("copying 100 slides", 3, &mut |_| {
        wide.clone().paste(&clip, &first).expect("pasted");
    });
    time("a new deck with 100 slides", 1, &mut |_| {
        made(100);
    });
}
