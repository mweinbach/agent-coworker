//! Fixtures for `blood/presentations`, see [`super`].
//!
//! The older and newer decks of the other areas, also the damaged ones, are read as models read them, changed one operation
//! at a time with saving and opening in between, and read again. All text is in the font that comes with both sides, as
//! others depend on the computer.

use std::io::{Cursor, Read as _, Write as _};
use std::path::PathBuf;

use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

use super::expect;
use crate::render::{PageSelection, RasterPage, encode_png};
use crate::slides::{Deck, Files, ReadOptions, Slides, create, open_any, to_text};

#[path = "../slides/ppt/tests/writer.rs"]
#[allow(dead_code, clippy::duplicate_mod)]
mod writer;

use self::writer::{File, Page, Shape, atom_of, colors, drawing, group, list, slide_atom, text};

const AREA: &str = "presentations";
const FONT: &str = "Noto Sans";
/// Newer decks of the other areas.
const DECKS: [&str; 14] = [
    "interop/slide_edit/combined.pptx",
    "interop/slide_edit/furnished.pptx",
    "interop/slide_edit/marked.pptx",
    "interop/slide_edit/older.pptx",
    "interop/slide_edit/shared.pptx",
    "interop/slide_edit/unusual.pptx",
    "interop/slide_layout/drawings.pptx",
    "interop/slide_layout/tools_first.pptx",
    "interop/slide_layout/tools_last.pptx",
    "interop/slide_motion/captions.pptx",
    "interop/slide_motion/layouts.pptx",
    "interop/slide_motion/media.pptx",
    "interop/slide_shows/morphs.pptx",
    "interop/slide_shows/moves.pptx",
];
/// Damaged copies of each older file.
const DAMAGED: usize = 24;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn read(name: &str) -> Vec<u8> {
    let path = fixtures().join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn older() -> Vec<String> {
    let folder = "interop/slide_older/source";
    let mut out = vec!["deck.ppt".to_owned(), "macros.ppt".to_owned()];
    let files = std::fs::read_dir(fixtures().join(folder)).expect("a folder");
    for file in files {
        let name = file.expect("a file").file_name();
        out.push(format!("{folder}/{}", name.to_str().expect("a name")));
    }
    out[2..].sort();
    out
}

/// FNV-1a.
fn hash(text: &str) -> String {
    let state = text.bytes().fold(0xcbf2_9ce4_8422_2325, |state: u64, b| {
        (state ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{state:016x}")
}

fn packed(lines: &[Value]) -> Vec<u8> {
    let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
    packed_bytes(format!("[\n{}\n]\n", lines.join(",\n")).as_bytes())
}

fn packed_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = flate2::GzBuilder::new().write(Vec::new(), flate2::Compression::best());
    out.write_all(bytes).expect("bytes");
    out.finish().expect("bytes")
}

/// Fields of older files show the day on which the deck is made.
fn without_today(text: &str) -> String {
    let today = chrono::Local::now().format("%-m/%-d/%Y").to_string();
    text.replace(&today, "TODAY")
}

fn in_one_font(source: &str) -> String {
    const NAMED: &str = "typeface=\"";
    let mut pieces = source.split(NAMED);
    let mut out = pieces.next().unwrap_or_default().to_owned();
    for piece in pieces {
        let (family, rest) = piece.split_once('"').expect("a font");
        let keeps = family.is_empty() || family.starts_with('+');
        let family = if keeps { family } else { FONT };
        out.push_str(&format!("{NAMED}{family}\"{rest}"));
    }
    out
}

/// The same deck on every day and on every computer.
fn settled(deck: &Deck) -> Result<Deck, String> {
    let bytes = deck.save()?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("an archive");
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).expect("a part");
        let name = file.name().expect("a name").into_owned();
        let mut content = Vec::new();
        file.read_to_end(&mut content).expect("bytes");
        if name.ends_with(".xml") {
            let text = String::from_utf8(content).expect("text");
            content = in_one_font(&without_today(&text)).into_bytes();
        }
        writer
            .start_file(name.as_str(), SimpleFileOptions::default())
            .expect("a part");
        writer.write_all(&content).expect("bytes");
    }
    Deck::open(&writer.finish().expect("an archive").into_inner())
}

/// Everything that is told about a deck.
fn told(deck: &Deck) -> Value {
    let slides = match Slides::of(deck.clone()) {
        Ok(slides) => slides,
        Err(problem) => return json!({ "problem": problem }),
    };
    let formatting = ReadOptions { formatting: true };
    let all: Vec<Value> = (0..slides.len())
        .map(|i| match deck.read_slide(i, ReadOptions::default()) {
            Ok(plain) => {
                let full = deck.read_slide(i, formatting).expect("the slide again");
                let own = full["shapes"].as_array().expect("shapes").iter();
                let texts: Vec<Value> = own.map(|s| s["paragraphs"].clone()).collect();
                json!({ "slide": plain, "formatting": texts, "title": slides.title(i), "blocks": slides.text(i), "notes": slides.speaker_notes(i) })
            }
            Err(problem) => json!({ "problem": problem }),
        })
        .collect();
    let drawn = match slides.layout(PageSelection::ALL) {
        Ok(out) => {
            let labels: Vec<&String> = out.pages.iter().map(|p| &p.label).collect();
            json!({ "labels": labels, "notes": out.notes })
        }
        Err(problem) => json!({ "problem": problem }),
    };
    let or_problem = |v: Result<Value, String>| v.unwrap_or_else(|e| json!({ "problem": e }));
    json!({
        "outline": or_problem(deck.outline(0, 100)),
        "issues": or_problem(deck.issues(None).map(Value::from)),
        "slides": all,
        "drawn": drawn,
    })
}

/// What is done with a deck, one after the other. The shapes are those of its first slide.
fn operations(first: &Value) -> Vec<Value> {
    let none = Vec::new();
    let shapes = first["shapes"].as_array().unwrap_or(&none);
    let id = |of: &dyn Fn(&&Value) -> bool| shapes.iter().find(of).map(|s| s["id"].clone());
    let mut out = Vec::new();
    let words = |s: &&Value| {
        s["text"].as_str().is_some_and(|t| !t.is_empty()) || s["paragraphs"].is_array()
    };
    if let Some(shape) = id(&words) {
        out.extend([
            json!({ "op": "set_text", "slide": 1, "shape": shape, "text": "New words for this shape\nand a second line" }),
            json!({ "op": "format_text", "slide": 1, "shape": shape, "bold": true, "size": 19, "color": "accent2 lighter 40%" }),
            json!({ "op": "add_animation", "slide": 1, "shape": shape, "effect": "fade", "kind": "entrance" }),
        ]);
    }
    if let Some(shape) = id(&|_| true) {
        out.extend([
            json!({ "op": "set_position", "slide": 1, "shape": shape, "x": 40, "y": 50.5 }),
            json!({ "op": "duplicate_shape", "slide": 1, "shape": shape }),
            json!({ "op": "set_alt_text", "slide": 1, "shape": shape, "text": "The first" }),
        ]);
    }
    if let Some(shape) = id(&|s| s["type"] == "table") {
        out.push(json!({ "op": "insert_table_rows", "slide": 1, "shape": shape, "values": [["a", "b"]] }));
    }
    if let Some(shape) = shapes.last().map(|s| s["id"].clone()) {
        out.push(json!({ "op": "order_shape", "slide": 1, "shapes": [shape], "to": "back" }));
    }
    out.extend([
        json!({ "op": "add_shape", "slide": 1, "x": 300, "y": 200, "width": 200, "height": 90, "geometry": "star", "fill": "accent3", "text": "A star with words" }),
        json!({ "op": "add_table", "slide": 1, "rows": [["Item", "Q1"], ["Rent", 10], ["Food", 20.5]], "x": 60, "y": 150, "width": 300 }),
        json!({ "op": "add_chart", "slide": 1, "type": "column", "categories": ["a", "b"], "series": [{ "name": "North", "values": [1, 2.5] }], "x": 50, "y": 60, "width": 300, "height": 200 }),
        json!({ "op": "add_picture", "slide": 1, "path": "photo.png", "x": 10, "y": 12.5, "width": 100, "alt_text": "A photo" }),
        json!({ "op": "set_notes", "slide": 1, "text": "Say this" }),
        json!({ "op": "set_transition", "slide": 1, "type": "push", "direction": "from_left" }),
        json!({ "op": "duplicate_slide", "slide": 1 }),
        json!({ "op": "add_slide", "title": "A new slide", "body": ["One", { "text": "Two", "level": 2 }] }),
        json!({ "op": "set_background", "slide": 2, "fill": "accent1" }),
        json!({ "op": "hide_slide", "slide": 2 }),
        json!({ "op": "move_slide", "slide": 2, "position": 1 }),
        json!({ "op": "set_footer", "footer": "The end", "slide_numbers": true }),
        json!({ "op": "set_theme_colors", "colors": { "accent1": "#445566" } }),
        json!({ "op": "replace_text", "find": "a", "replace": "o" }),
    ]);
    out
}

fn files() -> Files {
    Files::from([("photo.png".to_owned(), read("interop/slide_edit/photo.png"))])
}

/// Does each operation on a file as the one before saved it.
fn changed(deck: Deck, files: &Files) -> (Vec<Value>, Deck) {
    let first = deck.read_slide(0, ReadOptions::default());
    let mut deck = deck;
    let mut out = Vec::new();
    for operation in operations(&first.unwrap_or_default()) {
        let mut next = deck.clone();
        let done = next.edit(std::slice::from_ref(&operation), files);
        out.push(match done {
            Ok(answer) => {
                deck = Deck::open(&next.save().expect("bytes")).expect("the saved deck");
                json!({ "operation": operation, "answer": answer })
            }
            Err(error) => json!({ "operation": operation, "error": error }),
        });
    }
    (out, deck)
}

fn one(name: &str, files: &Files) -> Value {
    let bytes = read(name);
    let (deck, notes) = match open_any(&bytes) {
        Ok(opened) => opened,
        Err(problem) => return json!({ "file": name, "problem": problem }),
    };
    let text = without_today(&to_text(&bytes, name).expect("the text"));
    let deck = match settled(&deck) {
        Ok(deck) => deck,
        Err(problem) => return json!({ "file": name, "text": text, "unsettled": problem }),
    };
    let before = told(&deck);
    let (changes, after) = changed(deck, files);
    json!({ "file": name, "text": text, "left_out": notes, "before": before, "changes": changes, "after": told(&after) })
}

#[test]
fn decks_are_read_and_changed() {
    let files = files();
    let names: Vec<String> = older()
        .into_iter()
        .chain(DECKS.map(str::to_owned))
        .filter(|n| fixtures().join(n).exists())
        .collect();
    // Each deck by itself takes long enough to share the work.
    let results: Vec<Value> = std::thread::scope(|scope| {
        let parts: Vec<_> = (0..4)
            .map(|k| {
                let (names, files) = (&names, &files);
                scope.spawn(move || {
                    let own = names.iter().skip(k).step_by(4);
                    own.map(|n| one(n, files)).collect::<Vec<_>>()
                })
            })
            .collect();
        let mut parts: Vec<_> = parts
            .into_iter()
            .map(|p| p.join().expect("a part").into_iter())
            .collect();
        (0..names.len())
            .map(|i| parts[i % 4].next().expect("a result"))
            .collect()
    });
    expect(AREA, "decks.json.gz", packed(&results));
}

struct Noise(u64);

impl Noise {
    fn pick(&mut self, limit: usize) -> usize {
        self.0 = (self.0 * 1_103_515_245 + 12_345) & 0xFFFF_FFFF;
        (self.0 >> 8) as usize % limit
    }
}

/// Changes some bytes after the head of a file.
fn damaged(bytes: &[u8], noise: &mut Noise) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for _ in 0..=noise.pick(8) {
        let at = 512 + noise.pick(out.len() - 512);
        out[at] = match noise.pick(3) {
            0 => 0xff,
            1 => noise.pick(256) as u8,
            _ => out[at].wrapping_add(1),
        };
    }
    out
}

/// What is told about a damaged file: why it doesn't open, or a sum of its text and outline.
fn damaged_result(bytes: &[u8]) -> String {
    let made = std::panic::catch_unwind(|| {
        let (deck, notes) = open_any(bytes)?;
        let outline = deck.outline(0, 100)?;
        let mut all = to_text(bytes, "")?;
        for slide in outline["slides"].as_array().expect("slides") {
            for key in ["slide", "title", "layout", "shapes", "hidden"] {
                all += &match &slide[key] {
                    Value::Null => "-\n".to_owned(),
                    Value::String(text) => format!("{text}\n"),
                    other => format!("{other}\n"),
                };
            }
        }
        // Blood reads more of a damaged project with macros.
        for note in notes.iter().filter(|n| !n.contains("macros")) {
            all += &format!("{note}\n");
        }
        Ok::<_, String>(hash(&without_today(&all)))
    });
    match made {
        Ok(Ok(sum)) => sum,
        Ok(Err(problem)) => problem,
        Err(_) => "panic".to_owned(),
    }
}

#[test]
fn damaged_older_decks_are_read() {
    let mut out = Vec::new();
    for name in older() {
        let bytes = read(&name);
        let mut noise = Noise(hash(&name).len() as u64 + bytes.len() as u64);
        let results: Vec<String> = (0..DAMAGED)
            .map(|_| damaged_result(&damaged(&bytes, &mut noise)))
            .collect();
        out.push(json!({ "file": name, "results": results }));
    }
    expect(AREA, "damaged.json.gz", packed(&out));
}

/// New decks as models ask for them.
#[test]
fn decks_are_made() {
    let cases: Vec<Value> =
        serde_json::from_slice(&read("interop/slide_edit/cases.json")).expect("JSON");
    let files = files();
    let results: Vec<Value> = cases
        .iter()
        .filter_map(|c| c.get("create"))
        .map(|outline| {
            let object = outline.as_object().expect("an outline");
            match create(object, &files) {
                Ok((deck, slides)) => json!({
                    "outline": outline,
                    "slides": slides,
                    "issues": deck.issues(None).expect("issues"),
                    "text": to_text(&deck.save().expect("bytes"), "").expect("text"),
                }),
                Err(error) => json!({ "outline": outline, "error": error }),
            }
        })
        .collect();
    expect(AREA, "made.json.gz", packed(&results));
}

const LONG: u32 = 200;
const LONG_WORDS: [&str; 12] = [
    "north",
    "river",
    "stone",
    "paper",
    "cloud",
    "green",
    "metal",
    "carries",
    "between",
    "following",
    "considerable",
    "of",
];

/// Words that look random and are the same in every run.
fn some_words(seed: &mut u64, count: usize) -> String {
    let words: Vec<&str> = (0..count)
        .map(|_| {
            *seed = *seed * 48_271 % 2_147_483_647;
            LONG_WORDS[(*seed % 12) as usize]
        })
        .collect();
    words.join(" ")
}

/// A picture with many colors. The one for decks that are made and the one in the older file are the same.
fn photo(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let (x, y) = (x * 255 / width, y * 255 / height);
            rgba.extend([x, y, x * y / 255, 255].map(|v| v as u8));
        }
    }
    let picture = RasterPage {
        width,
        height,
        rgba,
    };
    encode_png(&picture).expect("a picture")
}

/// An older file with 200 slides: each has a title and text, and by turns a picture, a table or many shapes.
fn long_older() -> Vec<u8> {
    let mut seed = 7;
    let mut png = vec![0; 17];
    png.extend(photo(300, 200));
    let mut slides = Vec::new();
    for i in 0..LONG {
        let mut shapes = vec![
            Shape::new(202, 0x802, [288, 100, 5_472, 700])
                .says(text(4, &some_words(&mut seed, 5), &[]))
                .write(),
            Shape::new(202, 0x803, [288, 800, 2_700, 3_900])
                .says(text(
                    4,
                    &[0; 5].map(|_| some_words(&mut seed, 9)).join("\r"),
                    &[],
                ))
                .write(),
        ];
        match i % 3 {
            0 => shapes.push(
                Shape::new(75, 0x804, [2_900, 900, 5_400, 2_560])
                    .with(&[(0x4104, 1)])
                    .write(),
            ),
            1 => {
                let cells: Vec<Vec<u8>> = (0..40)
                    .map(|c| {
                        let (x, y) = (2_900 + c as i16 % 4 * 600, 900 + c as i16 / 4 * 280);
                        let shape = Shape {
                            is_member: true,
                            ..Shape::new(1, 0x811 + c, [x, y, x + 600, y + 280])
                        };
                        shape
                            .with(&[(0x181, 0x800_0004), (0x1bf, 0x10_0010), (0x1ff, 0x8_0000)])
                            .says(text(4, &some_words(&mut seed, 1), &[]))
                            .write()
                    })
                    .collect();
                let head = Shape::new(0, 0x810, [2_900, 900, 5_300, 3_700])
                    .flagged(1)
                    .with(&[(0x39f, 1)]);
                shapes.push(group(&head, &cells));
            }
            _ => shapes.extend((0..24).map(|c| {
                let (x, y) = (2_900 + c as i16 % 6 * 420, 900 + c as i16 / 6 * 500);
                Shape::new(1 + c as u16 % 20, 0x810 + c, [x, y, x + 380, y + 440])
                    .with(&[(0x181, 0x800_0004 + c % 4), (0x1bf, 0x10_0010)])
                    .says(text(4, &c.to_string(), &[]))
                    .write()
            })),
        }
        slides.push(Page {
            number: 256 + i,
            record: list(
                1006,
                &[
                    slide_atom(16, 0x8000_0000, 0, 7),
                    drawing(&[(0x181, 0x800_0000)], &shapes),
                ],
            ),
            outline: Vec::new(),
        });
    }
    let scheme = [
        0xffffff, 0x000000, 0x808080, 0x102030, 0x00cc99, 0x3333cc, 0x0000ff, 0x800080,
    ];
    let master = [
        slide_atom(1, 0, 0, 0),
        drawing(&[(0x181, 0x800_0000)], &[]),
        colors(scheme),
    ];
    File {
        masters: vec![Page {
            number: 0x8000_0000,
            record: list(1016, &master),
            outline: Vec::new(),
        }],
        slides,
        pictures: vec![atom_of(0xf01e, 0x6e0, &png)],
        fonts: vec![FONT, FONT],
        ..File::default()
    }
    .write()
}

#[test]
fn a_long_older_deck_is_there_to_measure() {
    let bytes = long_older();
    let (deck, notes) = open_any(&bytes).expect("a deck");
    assert_eq!(deck.slides().expect("slides").len(), LONG as usize);
    assert_eq!(notes, Vec::<String>::new());
    let read = |i| deck.read_slide(i, ReadOptions::default()).expect("a slide");
    let kinds = [0, 1].map(|i| read(i)["shapes"][2]["type"].clone());
    assert_eq!(kinds, ["picture", "table"]);
    expect(AREA, "long.ppt.gz", packed_bytes(&bytes));
}

/// The outline of a deck with 200 slides, which have a list and by turns a picture, a table, a chart or nothing beside it.
fn long_outline() -> Value {
    let mut seed = 7;
    let slides: Vec<Value> = (0..LONG)
        .map(|i| {
            let title = some_words(&mut seed, 4);
            let body = [0; 5].map(|_| some_words(&mut seed, 8));
            let place = json!({ "x": 500, "y": 130, "width": 420, "height": 300 });
            let mut own = match i % 4 {
                0 => json!({ "op": "add_picture", "path": format!("photo{}.png", i % 5), "alt_text": "A photo" }),
                1 => {
                    let rows: Vec<Vec<String>> = (0..10)
                        .map(|_| (0..5).map(|_| some_words(&mut seed, 1)).collect())
                        .collect();
                    json!({ "op": "add_table", "rows": rows })
                }
                3 => {
                    let series: Vec<Value> = (0..3)
                        .map(|s| {
                            let values: Vec<u32> = (0..12).map(|v| (i * 7 + s * 13 + v * 5) % 50 + 1).collect();
                            json!({ "name": format!("Series {s}"), "values": values })
                        })
                        .collect();
                    let categories: Vec<String> = (1..=12).map(|c| format!("M{c}")).collect();
                    json!({ "op": "add_chart", "type": "column", "categories": categories, "series": series })
                }
                _ => return json!({ "title": title, "body": body }),
            };
            let fields = own.as_object_mut().expect("fields");
            for name in ["x", "y", "width", "height"] {
                fields.insert(name.to_owned(), place[name].clone());
            }
            json!({ "title": title, "body": body, "add": [own] })
        })
        .collect();
    json!({ "title": "Long", "theme": "clean", "fonts": { "heading": FONT, "body": FONT }, "slides": slides })
}

/// How long the steps take that `blood/presentations/src/benches_tests.blood` measures as well.
/// `cargo test --release -p cowork-office --lib presentations::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    use crate::render::{PdfMetadata, RasterOptions, rasterize, write_pdf};

    let files: Files = (0..5)
        .map(|i| (format!("photo{i}.png"), photo(1_200 + i, 800)))
        .collect();
    let outline = long_outline();
    let make = || {
        let made = create(outline.as_object().expect("an outline"), &files);
        made.expect("a deck").0.save().expect("bytes")
    };
    let new = make();
    let time = |name: &str, act: &mut dyn FnMut()| {
        // The best of a few, as others use the computer as well.
        let best = (0..5).map(|_| {
            let start = std::time::Instant::now();
            act();
            start.elapsed().as_secs_f64() * 1000.0
        });
        println!("{name}: {:.1} ms", best.fold(f64::MAX, f64::min));
    };
    println!(
        "{} KB and {} KB",
        new.len() / 1024,
        long_older().len() / 1024
    );
    time("create", &mut || drop(make()));
    for (kind, bytes) in [("pptx", new), ("ppt", long_older())] {
        time(&format!("{kind} text"), &mut || {
            assert!(to_text(&bytes, "").expect("text").len() > 10_000);
        });
        time(&format!("{kind} outline"), &mut || {
            let deck = open_any(&bytes).expect("a deck").0;
            deck.outline(0, 100).expect("an outline");
        });
        time(&format!("{kind} one slide"), &mut || {
            let deck = open_any(&bytes).expect("a deck").0;
            deck.read_slide(99, ReadOptions::default())
                .expect("a slide");
        });
        time(&format!("{kind} issues"), &mut || {
            let deck = open_any(&bytes).expect("a deck").0;
            deck.issues(None).expect("issues");
        });
        time(&format!("{kind} draw slide 100"), &mut || {
            let slides = Slides::open(&bytes).expect("slides");
            let drawn = slides.layout_slides(&[99]).expect("a page");
            slides.deck().issues(Some(&[99])).expect("issues");
            let options = RasterOptions {
                scale: 96.0 / 72.0,
                ..RasterOptions::default()
            };
            let picture = rasterize(&drawn.pages[0].page, options).expect("a picture");
            encode_png(&picture).expect("a file");
        });
        time(&format!("{kind} edit"), &mut || {
            let mut deck = open_any(&bytes).expect("a deck").0;
            let shape = deck
                .read_slide(99, ReadOptions::default())
                .expect("a slide")["shapes"][0]["id"]
                .clone();
            let own =
                json!({ "op": "set_text", "slide": 100, "shape": shape, "text": "Other words" });
            deck.edit(&[own], &files).expect("a change");
            deck.issues(Some(&[99])).expect("issues");
            deck.save().expect("bytes");
        });
        time(&format!("{kind} pdf"), &mut || {
            let all = crate::slides::layout(&bytes, "", PageSelection::ALL).expect("pages");
            let pages: Vec<_> = all.pages.iter().map(|p| &p.page).collect();
            let metadata = PdfMetadata {
                title: None,
                author: None,
            };
            write_pdf(&pages, &metadata).expect("a PDF");
        });
    }
}
