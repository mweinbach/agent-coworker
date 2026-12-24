//! Fixtures for `blood/doc_older`, see [`super`].
//!
//! `files.zip` has the older files, and `results.json` what Rust makes of them. Those named `test_…` were written once by
//! the tests of `docs/doc`, those named `textutil_…` by macOS, and the others are made here.

use std::collections::BTreeMap;
use std::io::{Cursor, Read as _, Write as _};
use std::path::PathBuf;

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::expect_json;

const AREA: &str = "doc_older";

// The readers are private in `docs`, so this loads those that only the plain text needs once more.
#[path = "../docs"]
#[allow(dead_code, unused_imports, clippy::duplicate_mod)]
mod docs {
    #[path = "codepage.rs"]
    pub mod codepage;
    #[path = "content.rs"]
    pub mod content;
    #[path = "document.rs"]
    pub mod document;
    #[path = "look.rs"]
    pub mod look;
    #[path = "macros.rs"]
    pub mod macros;
    #[path = "numbering.rs"]
    pub mod numbering;
    #[path = "package.rs"]
    pub mod package;
    #[path = "props.rs"]
    pub mod props;
    #[path = "shared.rs"]
    mod shared;
    #[path = "styles.rs"]
    pub mod styles;
    #[path = "theme.rs"]
    pub mod theme;
    #[path = "wml/mod.rs"]
    pub mod wml;
    #[path = "xml.rs"]
    pub mod xml;

    /// What `document.rs` needs of the editor.
    mod edit {
        use super::xml::{NodeId, Xml};

        pub fn change_kind(_: &Xml, _: NodeId) -> Option<&'static str> {
            None
        }
    }

    pub mod convert {
        pub const TOO_LONG: &str = "The document is too long to show with its formatting.";
        pub const MAX_BODY: usize = 8 * 1024 * 1024;
    }

    pub mod doc {
        mod bytes;
        mod details;
        mod file;
        pub mod fixture;
        mod lists;
        mod looks;
        mod old;
        mod pictures;
        mod rows;
        mod sections;
        mod sprm;
        mod streams;
        mod styles;
        mod text;
        mod walk;

        pub fn plain_text(bytes: &[u8]) -> Result<String, String> {
            let file = file::File::open(bytes)?;
            Ok(walk::plain(&file, &text::Text::read(&file)?))
        }
    }
}

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(AREA)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A part as text. The macros have the same content in another order in Blood, where its own tests look at them.
fn shown(name: &str, bytes: Vec<u8>) -> String {
    if name == "word/vbaProject.bin" {
        return "macros".into();
    }
    if name.ends_with(".xml") || name.ends_with(".rels") {
        return String::from_utf8(bytes).unwrap();
    }
    hex(&bytes)
}

/// Everything that is made of a file.
struct Made {
    notes: Vec<String>,
    parts: BTreeMap<String, String>,
}

fn made(bytes: &[u8]) -> Result<Made, String> {
    let made = crate::docs::to_docx(bytes).unwrap_or(Err("This is no older file.".into()))?;
    let mut archive = zip::ZipArchive::new(Cursor::new(made.bytes)).unwrap();
    let mut parts = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        let name = entry.name().unwrap().into_owned();
        let text = shown(&name, bytes);
        parts.insert(name, text);
    }
    Ok(Made {
        notes: made.notes,
        parts,
    })
}

/// The same as one text, for files of which only the hash is kept. The Blood tests write it the same way.
fn whole(bytes: &[u8]) -> String {
    let mut out = String::new();
    match made(bytes) {
        Ok(made) => {
            for note in made.notes {
                out += &format!("note {note}\n");
            }
            for (name, text) in made.parts {
                out += &format!("part {name}\n{text}\n");
            }
        }
        Err(problem) => out += &format!("problem {problem}\n"),
    }
    match docs::doc::plain_text(bytes) {
        Ok(text) => out += &format!("text\n{text}"),
        Err(problem) => out += &format!("no text {problem}\n"),
    }
    out
}

/// What the Blood tests compare with. Long texts are kept as their size and the start of their SHA-256.
#[derive(Default)]
struct Results {
    texts: Vec<String>,
    places: BTreeMap<String, usize>,
    files: Vec<Value>,
}

impl Results {
    fn place(&mut self, text: String) -> usize {
        let kept = if text.len() > 600 {
            format!("{} bytes, {}", text.len(), short_hash(&text))
        } else {
            text
        };
        *self.places.entry(kept.clone()).or_insert_with(|| {
            self.texts.push(kept);
            self.texts.len() - 1
        })
    }

    fn add(&mut self, name: &str, bytes: &[u8]) {
        let made = match made(bytes) {
            Ok(made) => made,
            Err(problem) => {
                let same = docs::doc::plain_text(bytes).err();
                assert_eq!(same.as_ref(), Some(&problem), "{name}");
                self.files.push(json!({ "file": name, "problem": problem }));
                return;
            }
        };
        let mut parts = Map::new();
        for (part, text) in made.parts {
            let at = self.place(text);
            parts.insert(part, at.into());
        }
        let text = self.place(docs::doc::plain_text(bytes).unwrap());
        self.files
            .push(json!({ "file": name, "notes": made.notes, "text": text, "parts": parts }));
    }
}

fn short_hash(text: &str) -> String {
    hex(&Sha256::digest(text)[..8])
}

fn contents(bytes: Vec<u8>) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        out.insert(entry.name().unwrap().into_owned(), bytes);
    }
    out
}

fn packed(files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_level(Some(9));
    for (name, bytes) in files {
        writer.start_file(name.as_str(), options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// How many files of each kind are made at random.
const MADE: u64 = 40;
/// How many damaged copies of those are compared.
const DAMAGED: u64 = 2000;

#[test]
fn older_documents() {
    let kept = std::fs::read(folder().join("files.zip")).unwrap();
    let kept = contents(kept);
    let mut files: BTreeMap<_, _> = kept
        .iter()
        .filter(|(name, _)| name.starts_with("test_") || name.starts_with("textutil_"))
        .map(|(name, bytes)| (name.clone(), bytes.clone()))
        .collect();
    let mut bases = Vec::new();
    for seed in 0..MADE {
        for (kind, file) in [
            ("wild", wild::file(seed)),
            ("early", wild::early_file(seed)),
        ] {
            bases.push(file.clone());
            files.insert(format!("{kind}_{seed}.doc"), file);
        }
    }
    // How a file is packed says nothing about it, so only what is inside has to be the same.
    if kept != files {
        super::expect(AREA, "files.zip", packed(&files));
    }

    let mut results = Results::default();
    for name in ["macros.doc", "made-by-textutil.doc"] {
        let path = folder().join("../..").join(name);
        results.add(name, &std::fs::read(path).unwrap());
    }
    for (name, bytes) in &files {
        results.add(name, bytes);
    }
    let hashes: Vec<String> = std::thread::scope(|scope| {
        let bases = &bases;
        let parts: Vec<_> = (0..4)
            .map(|part| {
                let rounds = DAMAGED / 4 * part..DAMAGED / 4 * (part + 1);
                scope.spawn(move || -> Vec<String> {
                    rounds
                        .map(|round| short_hash(&whole(&damaged(bases, round))))
                        .collect()
                })
            })
            .collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    });
    let hashes: Vec<String> = hashes.chunks(10).map(|c| c.join(" ")).collect();
    let made = json!({ "texts": results.texts, "files": results.files, "damaged": hashes });
    expect_json(AREA, "results.json", &made);
}

/// One of the files with a few mistakes.
fn damaged(bases: &[Vec<u8>], round: u64) -> Vec<u8> {
    let mut bytes = bases[round as usize % bases.len()].clone();
    let mut random = wild::Random(round + 0x2545_f491_4f6c_dd1d);
    damage(&mut bytes, &mut random, round.is_multiple_of(50));
    bytes
}

/// Changes some bytes of a file. The Blood tests do the same with the same numbers.
fn damage(bytes: &mut Vec<u8>, random: &mut wild::Random, is_cut: bool) {
    // Most of a file is empty space, so this aims at what is not.
    for _ in 0..=random.below(12) {
        let mut at = random.below(bytes.len());
        for _ in 0..200 {
            if bytes[at] != 0 {
                break;
            }
            at = random.below(bytes.len());
        }
        bytes[at] = match random.below(3) {
            0 => 0xff,
            1 => 0,
            _ => random.below(256) as u8,
        };
    }
    if is_cut {
        bytes.truncate(random.below(bytes.len()));
    }
}

/// Files of random things in a layout that is right, so that most of it is read. They have every setting with every value.
mod wild {
    use super::docs::doc::fixture::*;

    /// The same numbers every time, so that a failure can be looked at.
    pub struct Random(pub u64);

    impl Random {
        pub fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit.max(1) as u64) as usize
        }

        fn one_in(&mut self, count: usize) -> bool {
            self.below(count) == 0
        }

        fn pick<T: Copy>(&mut self, list: &[T]) -> T {
            list[self.below(list.len())]
        }

        fn bytes(&mut self, count: usize) -> Vec<u8> {
            (0..count)
                .map(|_| {
                    let any = self.below(256) as u8;
                    self.pick(&[0, 0, 1, 2, 255, any, any, any])
                })
                .collect()
        }

        /// A number that is mostly small.
        fn number(&mut self) -> i32 {
            let any = self.below(1 << 32) as u32 as i32;
            let small = self.below(4000) as i32;
            self.pick(&[0, 1, 2, small, small, small, small, -small, any])
        }
    }

    const CHARS: &[u16] = &[
        0x0800, 0x0801, 0x0806, 0x080a, 0x0835, 0x0836, 0x0837, 0x0838, 0x0839, 0x083a, 0x083b,
        0x083c, 0x0854, 0x0855, 0x0856, 0x0858, 0x085a, 0x085c, 0x085d, 0x2a0c, 0x2a33, 0x2a3e,
        0x2a42, 0x2a48, 0x2a53, 0x4804, 0x4845, 0x484b, 0x4852, 0x4863, 0x4866, 0x486d, 0x4873,
        0x4a30, 0x4a3d, 0x4a43, 0x4a4f, 0x4a50, 0x4a51, 0x4a5e, 0x4a61, 0x6805, 0x680e, 0x6864,
        0x6865, 0x6870, 0x6877, 0x6a03, 0x6a09, 0x8840, 0xca71, 0xca72,
    ];
    const PARAS: &[u16] = &[
        0x2403, 0x2405, 0x2406, 0x2407, 0x240c, 0x2416, 0x2423, 0x242a, 0x2431, 0x2441, 0x245b,
        0x245c, 0x2461, 0x246d, 0x2470, 0x2602, 0x260a, 0x261b, 0x2640, 0x442b, 0x442c, 0x442d,
        0x4600, 0x460b, 0x4610, 0x465f, 0x6412, 0x6424, 0x6425, 0x6426, 0x6427, 0x6428, 0x646b,
        0x6645, 0x6646, 0x840e, 0x840f, 0x8411, 0x8418, 0x8419, 0x841a, 0x842e, 0x842f, 0x845d,
        0x845e, 0x8460, 0xa413, 0xa414, 0xc60d, 0xc615, 0xc63e, 0xc64d, 0xc64e, 0xc64f, 0xc650,
        0xc651, 0xc652,
    ];
    const ROWS: &[u16] = &[
        0x3403, 0x3404, 0x3466, 0x360d, 0x3615, 0x5400, 0x548a, 0x560b, 0x5622, 0x5624, 0x5625,
        0x5664, 0x7621, 0x7623, 0x7629, 0x9407, 0x940e, 0x940f, 0x9410, 0x9411, 0x941e, 0x941f,
        0x9601, 0x9602, 0xd605, 0xd608, 0xd609, 0xd60c, 0xd612, 0xd613, 0xd616, 0xd61a, 0xd61b,
        0xd61c, 0xd61d, 0xd620, 0xd62b, 0xd62c, 0xd62d, 0xd62e, 0xd62f, 0xd632, 0xd633, 0xd634,
        0xd639, 0xf614,
    ];
    const SECTIONS: &[u16] = &[
        0x3005, 0x3009, 0x300a, 0x300e, 0x3011, 0x3013, 0x3014, 0x3019, 0x301a, 0x301d, 0x3228,
        0x500b, 0x5015, 0x501b, 0x501c, 0x5032, 0x5040, 0x5042, 0x522f, 0x702b, 0x702c, 0x702d,
        0x702e, 0x7044, 0x900c, 0x9016, 0x9023, 0x9024, 0x9031, 0xb017, 0xb018, 0xb01f, 0xb020,
        0xb021, 0xb022, 0xb025, 0xd234, 0xd235, 0xd236, 0xd237, 0xf203, 0xf204,
    ];
    const OPTIONS: &[u16] = &[
        4, 0x80, 0x81, 0x82, 0x83, 0x84, 0x87, 0x40c0, 0xc0c0, 0x100, 0x101, 0x102, 0x103, 0x4104,
        0x181, 0x1bf, 0x1c0, 0x1cb, 0x1ce, 0x1ff, 0xc380, 0xc381, 0x384, 0x385, 0x386, 0x387,
        0x38f, 0x390, 0x391, 0x392, 0x3bf,
    ];

    /// Some changes with a value for each.
    fn changes(r: &mut Random, codes: &[u16], count: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..r.below(count + 1) {
            let code = r.pick(codes);
            out.extend(code.to_le_bytes());
            match code >> 13 {
                0 | 1 => out.extend(r.bytes(1)),
                2 | 4 | 5 => match code {
                    // Fonts, styles, lists and authors that are there.
                    0x4a4f..=0x4a51 | 0x4a5e | 0x4a30 | 0x4600 | 0x460b | 0x4804 | 0x4863 => {
                        out.extend((r.below(7) as u16).to_le_bytes());
                    }
                    0x4a43 | 0x4a61 => out.extend((r.below(60) as u16).to_le_bytes()),
                    _ => out.extend((r.number() as i16).to_le_bytes()),
                },
                3 => match code {
                    0x6645 | 0x6646 | 0x646b | 0x6a03 => {
                        out.extend((r.below(8) as u32 * 2000).to_le_bytes());
                    }
                    0x6805 | 0x6864 => out.extend(DATE.to_le_bytes()),
                    0x6870 | 0x6877 => out.extend([r.bytes(3), vec![r.pick(&[0, 255])]].concat()),
                    _ => out.extend(r.bytes(4)),
                },
                7 => {
                    let value = r.below(4) as u8;
                    out.push(value);
                    out.extend(if code >> 8 == 0xf2 {
                        (r.number() as i16).to_le_bytes().to_vec()
                    } else {
                        r.bytes(2)
                    });
                }
                _ => sized_value(r, code, &mut out),
            }
        }
        out
    }

    fn sized_value(r: &mut Random, code: u16, out: &mut Vec<u8>) {
        let value = match code {
            0xd608 => {
                let count = r.below(6);
                let mut value = vec![count as u8];
                let mut edge = -108;
                for _ in 0..=count {
                    value.extend((edge as i16).to_le_bytes());
                    edge += r.below(3000) as i32;
                }
                for _ in 0..r.below(count + 2) {
                    value.extend(
                        (r.below(1 << 16) as u16 & r.pick(&[0, 0x63, 0xffff])).to_le_bytes(),
                    );
                    value.extend(r.bytes(2));
                    for _ in 0..4 {
                        value.extend([r.below(30) as u8, r.below(30) as u8]);
                        value.extend([r.below(20) as u8, r.below(40) as u8]);
                    }
                }
                out.extend((value.len() as u16 + 1).to_le_bytes());
                out.extend(value);
                return;
            }
            0xc60d | 0xc615 => {
                let mut value = Vec::new();
                let size = if code == 0xc615 { 2 } else { 1 };
                for part in [2 * size, 3] {
                    let count = r.below(4);
                    value.push(count as u8);
                    let more = part - 2;
                    for _ in 0..count {
                        value.extend((r.below(8) as u16 * 360).to_le_bytes());
                    }
                    if part == 3 {
                        value.extend(r.bytes(count));
                    } else {
                        for _ in 0..count * more / 2 {
                            value.extend((r.below(60) as u16).to_le_bytes());
                        }
                    }
                }
                value
            }
            0xc63e => {
                let size = r.pick(&[52, 84]);
                r.bytes(size)
            }
            0xc64d => r.bytes(10),
            0xc64e..=0xc652 | 0xd234..=0xd237 | 0xca72 => r.bytes(8),
            0xd61a..=0xd61d => {
                let count = r.below(5) * 4;
                r.bytes(count)
            }
            0xd612 | 0xd616 | 0xd60c => {
                let count = r.below(5) * 10;
                r.bytes(count)
            }
            0xd613 => r.bytes(48),
            0xd605 => r.bytes(24),
            0xd62f => {
                let mut value = vec![r.below(3) as u8, r.below(6) as u8, r.below(256) as u8];
                value.extend(r.bytes(8));
                value
            }
            0xd620 | 0xd62b | 0xd62c | 0xd62d | 0xd62e | 0xd632 | 0xd633 | 0xd634 | 0xd639 => {
                let mut value = vec![r.below(3) as u8, r.below(6) as u8];
                let more = r.pick(&[1, 3, 4, 5, 10]);
                value.extend(r.bytes(more));
                value
            }
            _ => {
                let size = r.below(24);
                r.bytes(size)
            }
        };
        let size = if r.one_in(30) {
            r.below(256)
        } else {
            value.len()
        };
        out.push(size as u8);
        out.extend(value);
    }

    pub const DATE: u32 = 5 | 14 << 6 | 31 << 11 | 1 << 16 | 103 << 20;

    /// The file as it is made, and where the text has shapes: the story, and the place in it.
    struct Pages {
        maker: Maker,
        shapes: Vec<(usize, usize)>,
    }

    impl std::ops::Deref for Pages {
        type Target = Maker;

        fn deref(&self) -> &Maker {
            &self.maker
        }
    }

    impl std::ops::DerefMut for Pages {
        fn deref_mut(&mut self) -> &mut Maker {
            &mut self.maker
        }
    }

    const WORDS: &[&str] = &[
        "Plain",
        " words ",
        "a",
        "\u{3b1}\u{1f6a2}",
        "\u{8}",
        "\u{8}",
        "\u{1}",
        "\u{1}",
        "\u{2}",
        "\u{5}",
        "\u{b}",
        "\u{c}",
        "\u{e}",
        "\u{1e}",
        "\u{1f}",
        "\u{28}",
        "\t",
        "\u{13} PAGE \u{14}1\u{15}",
        "\u{13} HYPERLINK \"https://example.com/\" \u{14}link\u{15}",
        "\u{13} FORMCHECKBOX \u{1}\u{14}\u{15}",
        "\u{13} FORMTEXT \u{1}\u{14}typed\u{15}",
        "\u{13}",
        "\u{14}",
        "\u{15}",
        "\u{13} TOC \\o \u{14}",
        " & < > ",
        "\u{13} SHAPE \\* MERGEFORMAT \u{14}\u{1}\u{15}",
        "\u{13}EMBED x\u{14}\u{1}\u{15}",
        "\u{0}",
        "\u{ffff}",
    ];

    /// The runs of a paragraph.
    fn runs(r: &mut Random) -> Vec<(String, Vec<u8>)> {
        (0..1 + r.below(5))
            .map(|_| {
                let text: String = (0..r.below(4)).map(|_| r.pick(WORDS)).collect();
                let mut look = changes(r, CHARS, 3);
                if !r.one_in(3) {
                    look.extend(b1(0x0855, 1));
                }
                if text.contains('\u{1}') {
                    look.extend(b4(0x6a03, r.below(8) as u32 * 2000));
                    if text.contains("FORM") {
                        look.extend(b1(0x0806, 1));
                    }
                }
                (text, look)
            })
            .collect()
    }

    fn paragraph(
        r: &mut Random,
        doc: &mut Pages,
        story: usize,
        styles: usize,
        end: u16,
        more: &[u8],
    ) {
        let mut list = runs(r);
        let mut own = changes(r, PARAS, 4);
        own.extend(more);
        // A page of formatting has room for two entries of this size.
        own.truncate(200);
        for run in &mut list {
            run.1.truncate(200);
        }
        let units = list.iter().flat_map(|(text, _)| text.encode_utf16());
        for (at, unit) in (doc.at(story)..).zip(units) {
            if unit == 8 {
                doc.shapes.push((story, at));
            }
        }
        let list: Vec<(&str, &[u8])> = list.iter().map(|(t, c)| (&t[..], &c[..])).collect();
        doc.ending(story, r.below(styles) as u16, &own, &list, end);
    }

    pub fn picture() -> Vec<u8> {
        let page = crate::render::RasterPage {
            width: 4,
            height: 2,
            rgba: [200, 40, 40, 255].repeat(8),
        };
        crate::render::encode_png(&page).unwrap()
    }

    fn packed(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut out = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
        out.write_all(bytes).unwrap();
        out.finish().unwrap()
    }

    /// A stored picture of any kind.
    fn blip(r: &mut Random) -> Vec<u8> {
        let mark = r.bytes(16);
        match r.below(6) {
            0 | 1 => record(0, 0x6e0, 0xf01e, &[&mark[..], &[255], &picture()].concat()),
            2 => record(
                0,
                0x6e1,
                0xf01e,
                &[&mark[..], &mark, &[255], &picture()].concat(),
            ),
            3 => {
                let mut bitmap = longs(&[40, 2, 1, 1 | 24 << 16, 0, 8, 0, 0, 0, 0]);
                bitmap.extend([255, 0, 0, 0, 255, 0, 0, 0]);
                record(0, 0x7a8, 0xf01f, &[&mark[..], &[255], &bitmap].concat())
            }
            4 => {
                let size = r.below(40);
                record(0, 0x46a, 0xf01d, &r.bytes(size))
            }
            _ => {
                let mut metafile = shorts(&[1, 9, 0x300, 12, 0, 0, 3, 0, 0]);
                metafile.extend(shorts(&[3, 0, 0]));
                if r.one_in(2) {
                    metafile = longs(&[1, 100, 0, 0, 9, 9, 0, 0, 900, 900, 0x464d_4520, 0x10000]);
                    metafile.resize(120, 0);
                }
                let (kind, code) = r.pick(&[(0x216, 0xf01b), (0x3d4, 0xf01a), (0x542, 0xf01c)]);
                let small = packed(&metafile);
                let mut data = mark;
                data.extend(longs(&[metafile.len() as u32]));
                for _ in 0..4 {
                    data.extend((r.number() as u32).to_le_bytes());
                }
                data.extend(longs(&[914_400, 457_200, small.len() as u32]));
                data.extend([0, 0xfe]);
                data.extend(small);
                record(0, kind, code, &data)
            }
        }
    }

    fn options(r: &mut Random, kind: u16) -> Vec<u8> {
        let mut list: Vec<u8> = Vec::new();
        let mut long: Vec<u8> = Vec::new();
        for _ in 0..r.below(8) {
            let id = r.pick(OPTIONS);
            let value = if id & 0x8000 != 0 {
                let text = r.pick(&["", "Name", "Two\rlines", "x < y\0\0"]);
                let text = wide(text).split_off(2);
                long.extend(&text);
                text.len() as u32
            } else {
                match id {
                    0x4104 => r.below(5) as u32,
                    0x80 => (r.below(5) as u32) << 16,
                    0x38f..=0x392 | 0x87 | 0x1ce => r.below(12) as u32,
                    0x1bf | 0x1ff | 0x3bf => r.below(1 << 32) as u32,
                    0x181 | 0x1c0 => (r.below(1 << 24) as u32) | r.pick(&[0, 2, 16, 8]) << 24,
                    _ => r.number() as u32,
                }
            };
            list.extend(id.to_le_bytes());
            list.extend(value.to_le_bytes());
        }
        let count = list.len() / 6;
        list.extend(long);
        record(3, count as u16, kind, &list)
    }

    fn area(r: &mut Random) -> Vec<u8> {
        let numbers: Vec<u32> = (0..4)
            .map(|i| (r.below(3000) + i / 2 * 2000) as u32)
            .collect();
        longs(&numbers)
    }

    fn shape(r: &mut Random, id: u32, depth: usize) -> Vec<u8> {
        let kind = r.pick(&[1, 2, 3, 20, 32, 75, 75, 136, 202, 202, 61, 0]);
        let flags = r.pick(&[0xa00, 0xa00, 0xa40, 0xa80, 0xa08]) | (u32::from(depth > 0) * 2);
        let mut out = record(2, kind, 0xf00a, &longs(&[id, flags]));
        out.extend(options(r, 0xf00b));
        if r.one_in(4) {
            out.extend(options(r, 0xf122));
        }
        if depth > 0 {
            out.extend(record(0, 0, 0xf00f, &area(r)));
        }
        record(15, 0, 0xf004, &out)
    }

    fn group(r: &mut Random, id: u32, depth: usize) -> Vec<u8> {
        let mut head = record(1, 0, 0xf009, &area(r));
        head.extend(record(
            2,
            0,
            0xf00a,
            &longs(&[id, 0x201 | (u32::from(depth > 0) * 2)]),
        ));
        head.extend(options(r, 0xf00b));
        if depth > 0 {
            head.extend(record(0, 0, 0xf00f, &area(r)));
        }
        let mut out = record(15, 0, 0xf004, &head);
        for i in 0..r.below(4) as u32 {
            out.extend(if depth < 3 && r.one_in(4) {
                group(r, id * 8 + i, depth + 1)
            } else {
                shape(r, id * 8 + i, depth + 1)
            });
        }
        record(15, 0, 0xf003, &out)
    }

    /// The drawing layer, and the places of the shapes with their numbers from 1025.
    fn drawings(r: &mut Random, count: usize) -> Vec<u8> {
        let mut store = Vec::new();
        for _ in 0..4 {
            let blip = blip(r);
            store.extend(if r.one_in(2) {
                let mut entry = vec![6; 36];
                entry[28..32].copy_from_slice(&r.pick(&[u32::MAX, 0, 0x600]).to_le_bytes());
                entry[33] = 0;
                if !r.one_in(3) {
                    entry.extend(blip);
                }
                record(2, 6, 0xf007, &entry)
            } else {
                blip
            });
        }
        let mut out = record(15, 0, 0xf000, &record(15, 4, 0xf001, &store));
        let head = [
            record(1, 0, 0xf009, &[0; 16]),
            record(2, 0, 0xf00a, &longs(&[1024, 5])),
        ];
        let mut page = record(15, 0, 0xf004, &head.concat());
        for i in 0..count as u32 {
            page.extend(if r.one_in(4) {
                group(r, 1025 + i, 0)
            } else {
                shape(r, 1025 + i, 0)
            });
        }
        out.push(0);
        out.extend(record(15, 0, 0xf002, &record(15, 0, 0xf003, &page)));
        out
    }

    /// The data stream has eight things that text names by their place, 2,000 bytes apart.
    fn data(r: &mut Random) -> Vec<u8> {
        let mut out = Vec::new();
        for index in 0..8 {
            let start = out.len();
            match r.below(4) {
                0 => {
                    let more = changes(r, PARAS, 6);
                    let more = &more[..more.len().min(1000)];
                    out.extend((more.len() as u16).to_le_bytes());
                    out.extend(more);
                }
                1 => out.extend(form(r)),
                _ => out.extend(inline(r)),
            }
            out.truncate(start + 2000);
            out.resize((index + 1) * 2000, 0);
        }
        out
    }

    fn form(r: &mut Random) -> Vec<u8> {
        let mut out = vec![0; 68];
        out[4] = 68;
        out.extend(longs(&[u32::MAX]));
        let kind = r.below(4) as i16;
        out.extend(shorts(&[kind | r.pick(&[0, 1, 2, 25]) << 2, 0, 0]));
        out.extend(wide("box"));
        out.extend([0; 2]);
        out.extend(shorts(&[r.below(3) as i16]));
        for text in ["", "a", "bc", "", ""] {
            out.extend(wide(text));
            out.extend([0; 2]);
        }
        out.extend(names(&[("One", &[]), ("Two", &[]), ("Three", &[])]));
        out[0] = out.len() as u8;
        out
    }

    fn inline(r: &mut Random) -> Vec<u8> {
        let mut out = vec![0; 68];
        out[4] = 68;
        out[6] = r.pick(&[0x64, 0x64, 0x64, 0x66, 8]);
        let shares = [0, 1000, 500, 1500];
        let sizes = [2880, 1440, r.pick(&shares), r.pick(&shares)];
        out[28..36].copy_from_slice(&shorts(&sizes));
        match out[6] {
            8 => out.extend(
                [
                    shorts(&[1, 9, 0x300, 12, 0, 0, 3, 0, 0]),
                    shorts(&[3, 0, 0]),
                ]
                .concat(),
            ),
            kind => {
                if kind == 0x66 {
                    out.extend(*b"\x03a.b");
                }
                out.extend(shape(r, 9, 0));
                out.extend(blip(r));
            }
        }
        let size = out.len() as u32;
        out[..4].copy_from_slice(&size.to_le_bytes());
        out
    }

    fn style_list(r: &mut Random) -> (Vec<u8>, usize) {
        let count = 1 + r.below(7);
        let mut list = vec![normal()];
        for index in 1..count {
            let any = r.below(110) as u16;
            list.push(StyleSpec {
                known: r.pick(&[index as u16, 0x0ffe, any]),
                is_para: !r.one_in(3),
                base: r.pick(&[0x0fff, 0, r.0 as u16 % count as u16]),
                name: r.pick(&["Own", "Own", "heading 1", "A,B", "x<y", "\u{dc}ber", ""]),
                para: changes(r, PARAS, 3),
                chars: changes(r, CHARS, 3),
            });
        }
        list[0].chars = changes(r, CHARS, 2);
        let fonts = [0; 3].map(|_| r.below(5) as i16);
        (styles(&list, fonts), count)
    }

    fn list_tables(r: &mut Random, doc: &mut Pages) {
        let count = 1 + r.below(3);
        let mut lists = shorts(&[count as i16]);
        let mut levels = Vec::new();
        for id in 0..count as u32 {
            let is_simple = r.one_in(2);
            lists.extend(longs(&[id + 7, 0]));
            for _ in 0..9 {
                lists.extend(shorts(&[r.pick(&[0x0fff, 0x0fff, 1, 2])]));
            }
            lists.extend([u8::from(is_simple), 0]);
            for _ in 0..if is_simple { 1 } else { 9 } {
                levels.extend(level(r));
            }
        }
        lists.extend(levels);
        doc.table(73, lists);
        let count = 1 + r.below(5);
        let mut heads = longs(&[count as u32]);
        let mut more = Vec::new();
        for _ in 0..count {
            let changed = r.pick(&[0, 0, 1, 2]);
            heads.extend(longs(&[r.below(4) as u32 + 7, 0, 0, changed]));
            more.extend(longs(&[u32::MAX]));
            for index in 0..changed {
                let flags = r.pick(&[0x10, 0x20, 0x30]);
                more.extend(longs(&[r.below(50) as u32, index | flags]));
                if flags & 0x20 != 0 {
                    more.extend(level(r));
                }
            }
        }
        heads.extend(more);
        doc.table(74, heads);
    }

    fn level(r: &mut Random) -> Vec<u8> {
        let mut out = longs(&[r.below(20) as u32]);
        out.extend([
            r.pick(&[0, 1, 2, 3, 4, 5, 22, 23, 60, 255]),
            r.below(256) as u8,
        ]);
        out.extend([1, 0, 0, 0, 0, 0, 0, 0, 0]);
        out.push(r.below(4) as u8);
        out.extend([0; 8]);
        let (para, chars) = (changes(r, PARAS, 2), changes(r, CHARS, 2));
        let (para, chars) = (&para[..para.len().min(255)], &chars[..chars.len().min(255)]);
        out.extend([chars.len() as u8, para.len() as u8, r.below(9) as u8, 0]);
        out.extend(para);
        out.extend(chars);
        out.extend(wide(r.pick(&[
            "\0.",
            "\0.\u{1}.\u{2}",
            "\u{f0b7}",
            "(\0)",
            "",
            "<\u{8}>",
        ])));
        out
    }

    fn row(r: &mut Random, doc: &mut Pages, styles: usize, depth: usize) {
        let inside = [
            b1(0x2416, 1),
            if depth > 1 {
                b4(0x6649, depth as u32)
            } else {
                Vec::new()
            },
        ]
        .concat();
        let is_inner = depth > 1;
        for _ in 0..1 + r.below(4) {
            if depth < 3 && r.one_in(6) {
                row(r, doc, styles, depth + 1);
            }
            if r.one_in(4) {
                paragraph(r, doc, BODY, styles, 0x0d, &inside);
            }
            let more = [
                &inside[..],
                &if is_inner { b1(0x244b, 1) } else { Vec::new() },
            ]
            .concat();
            paragraph(
                r,
                doc,
                BODY,
                styles,
                if is_inner { 0x0d } else { 0x07 },
                &more,
            );
        }
        let mut own = inside;
        own.extend(if is_inner {
            [b1(0x244b, 1), b1(0x244c, 1)].concat()
        } else {
            b1(0x2417, 1)
        });
        let mut value = Vec::new();
        value.extend(0xd608_u16.to_le_bytes());
        sized_value(r, 0xd608, &mut value);
        own.extend(value);
        if r.one_in(4) {
            for code in [0x360d, 0x940e, 0x940f, 0x9410, 0x9411, 0x941e, 0x941f] {
                let value = r.below(2000) as i16;
                own.extend(if code == 0x360d {
                    b1(code, value as u8)
                } else {
                    b2(code, value)
                });
            }
        }
        for _ in 0..4 {
            let next = changes(r, ROWS, 1);
            if own.len() + next.len() < 230 {
                own.extend(next);
            }
        }
        if own.len() < 240 {
            doc.ending(
                BODY,
                0,
                &own,
                &[("", &[])],
                if is_inner { 0x0d } else { 0x07 },
            );
        }
    }

    /// Two places in the body, in order.
    fn stretch(r: &mut Random, end: usize) -> (usize, usize) {
        let (a, b) = (r.below(end), r.below(end));
        (a.min(b), a.max(b))
    }

    /// Stories of a kind that the body has marks for, with the tables of their marks and places.
    fn stories(
        r: &mut Random,
        doc: &mut Pages,
        styles: usize,
        story: usize,
        count: usize,
    ) -> Vec<usize> {
        let mut ends = vec![0];
        for _ in 0..count {
            for _ in 0..1 + r.below(2) {
                paragraph(r, doc, story, styles, 0x0d, &[]);
            }
            ends.push(doc.at(story));
        }
        ends.push(doc.at(story) + r.below(2));
        ends
    }

    fn marks(
        r: &mut Random,
        end: usize,
        count: usize,
        entry: impl Fn(&mut Random) -> Vec<u8>,
    ) -> Vec<u8> {
        let mut places: Vec<usize> = (0..count).map(|_| r.below(end)).collect();
        places.sort_unstable();
        places.push(end);
        let entries: Vec<Vec<u8>> = (0..count).map(|_| entry(r)).collect();
        plc(&places, &entries)
    }

    pub fn file(seed: u64) -> Vec<u8> {
        let mut random =
            Random(0x9e37_79b9_7f4a_7c15 ^ (seed + 1).wrapping_mul(0x2545_f491_4f6c_dd1d));
        let r = &mut random;
        let mut doc = Pages {
            maker: Maker::new(),
            shapes: Vec::new(),
        };
        doc.settings = r.bytes(544);
        doc.data = data(r);
        doc.fonts = fonts(&["Garamond", "Symbol", "Verdana", "Two Words", "A<B"]);
        let (list, styles) = style_list(r);
        doc.styles = list;
        if !r.one_in(4) {
            list_tables(r, &mut doc);
        }
        for _ in 0..2 + r.below(6) {
            match r.below(8) {
                0 | 1 => {
                    for _ in 0..1 + r.below(3) {
                        row(r, &mut doc, styles, 1);
                    }
                }
                2 if doc.at(BODY) > 0 => {
                    paragraph(r, &mut doc, BODY, styles, 0x0c, &[]);
                    let setup = changes(r, SECTIONS, 12);
                    let end = doc.at(BODY);
                    doc.sections.push((end, setup));
                }
                _ => paragraph(r, &mut doc, BODY, styles, 0x0d, &[]),
            }
        }
        paragraph(r, &mut doc, BODY, styles, 0x0d, &[]);
        doc.last_section = changes(r, SECTIONS, 12);
        let end = doc.at(BODY);
        for (story, marks_at, texts_at) in [(FOOTNOTES, 2, 3), (ENDNOTES, 46, 47)] {
            let count = r.below(4);
            if count > 0 {
                let ends = stories(r, &mut doc, styles, story, count);
                doc.table(
                    marks_at,
                    marks(r, end, count, |r| vec![r.below(2) as u8, 0]),
                );
                doc.table(texts_at, plc(&ends, &[]));
            }
        }
        let count = r.below(4);
        if count > 0 {
            let ends = stories(r, &mut doc, styles, COMMENTS, count);
            let heads = marks(r, end, count, |r| {
                let mut head = wide(r.pick(&["AB", "", "LongerThanNine"]));
                head.truncate(20);
                head.resize(20, 0);
                head.extend(shorts(&[r.below(3) as i16, 0, 0]));
                head.extend(longs(&[r.below(3) as u32 + 41]));
                head
            });
            doc.table(4, heads);
            doc.table(5, plc(&ends, &[]));
            doc.table(36, [wide("Someone"), wide("A<n")].concat());
            let tags = [41, 42].map(|tag| [&[0, 1][..], &longs(&[tag, 0])].concat());
            doc.table(37, names(&[("", &tags[0]), ("", &tags[1])]));
            let (from, to) = stretch(r, end);
            doc.table(42, plc(&[from, to, end], &[vec![0; 4], vec![1, 0, 0, 0]]));
            doc.table(43, plc(&[from, to, end], &[]));
            doc.table(
                112,
                [longs(&[DATE]), vec![0; 14], longs(&[r.0 as u32])].concat(),
            );
        }
        doc.table(51, names(&[("Unknown", &[]), ("Bo", &[]), ("C & D", &[])]));
        let (from, to) = stretch(r, end);
        doc.table(21, names(&[("spot", &[]), ("_Toc1", &[]), ("", &[])]));
        doc.table(
            22,
            plc(
                &[from, from, to, end],
                &[vec![1, 0, 0, 0], vec![0; 4], vec![2, 0, 0, 0]],
            ),
        );
        doc.table(23, plc(&[to, to, end, end], &[]));
        if r.one_in(2) {
            let count = 6 + 6 * (doc.sections.len() + 1);
            let mut ends = vec![0];
            for _ in 0..count {
                if r.one_in(3) {
                    paragraph(r, &mut doc, HEADERS, styles, 0x0d, &[]);
                    paragraph(r, &mut doc, HEADERS, styles, 0x0d, &[]);
                }
                ends.push(doc.at(HEADERS));
            }
            ends.push(doc.at(HEADERS));
            doc.table(11, plc(&ends, &[]));
        }
        let count = 1 + r.below(3);
        let ends = stories(r, &mut doc, styles, BOXES, count);
        let about: Vec<Vec<u8>> = (0..ends.len() - 1)
            .map(|_| {
                let mut about = vec![0; 22];
                about[8] = u8::from(r.one_in(6));
                about[14..18].copy_from_slice(&r.pick(&[0, 1025, 1026, 1027_u32]).to_le_bytes());
                about
            })
            .collect();
        doc.table(56, plc(&ends, &about));
        doc.pictures = blip(r);
        let shapes = 1 + r.below(5);
        doc.table(50, drawings(r, shapes));
        for table in [40, 41] {
            let story = if table == 40 { BODY } else { HEADERS };
            let text = doc.shapes.iter().filter(|s| s.0 == story);
            let text: Vec<usize> = text.map(|s| s.1).collect();
            if text.is_empty() {
                continue;
            }
            let spots: Vec<Vec<u8>> = text
                .iter()
                .map(|_| {
                    let mut out = longs(&[1025 + r.below(shapes) as u32]);
                    out.extend(area(r));
                    out.extend((r.below(1 << 16) as u16).to_le_bytes());
                    out.extend([0; 4]);
                    out
                })
                .collect();
            let places: Vec<usize> = text.iter().copied().chain([doc.at(story)]).collect();
            doc.table(table, plc(&places, &spots));
        }
        if r.one_in(3) {
            pieces(r, &mut doc);
        }
        doc.maker.build()
    }

    /// Turns the text around as fast saving does.
    fn pieces(r: &mut Random, doc: &mut Pages) {
        let all: usize = (0..8).map(|i| doc.at(i)).sum::<usize>() + 1;
        let shared = vec![changes(r, CHARS, 3), changes(r, PARAS, 3)];
        let mut ends = vec![0];
        let mut list = Vec::new();
        while *ends.last().unwrap() < all {
            let from = *ends.last().unwrap();
            let to = (from + 1 + r.below(all / 2)).min(all);
            let look = match r.below(4) {
                0 => 0,
                1 => 1 | (r.below(3) as u16) << 1,
                _ => (r.below(128) as u16) << 1 | (r.below(256) as u16) << 8,
            };
            let place = if r.one_in(5) { r.below(all) } else { from };
            list.push(piece(place, look));
            ends.push(to);
        }
        doc.table(33, clx(&shared, &ends, &list));
    }

    /// A part of the text of a file of Word 6.
    #[derive(Default)]
    struct Early {
        text: Vec<u8>,
        /// Where each run or paragraph ends, and its changes.
        runs: Vec<(usize, Vec<u8>)>,
        paras: Vec<(usize, Vec<u8>)>,
    }

    /// Changes with codes of one byte.
    fn early_changes(r: &mut Random, codes: &[u8], count: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..r.below(count + 1) {
            let code = r.pick(codes);
            out.push(code);
            match code {
                83 => {}
                2
                | 16..=19
                | 21
                | 22
                | 26..=28
                | 38..=43
                | 45..=49
                | 69
                | 72
                | 80
                | 93
                | 96
                | 97
                | 99
                | 101
                | 107
                | 140
                | 141
                | 144
                | 145
                | 148
                | 149
                | 154..=157
                | 160
                | 161
                | 164..=171
                | 182..=184
                | 189
                | 195
                | 197
                | 198 => {
                    let value = match code {
                        2 | 69 | 80 | 93 => r.below(4) as i16,
                        99 => r.below(60) as i16,
                        _ => r.number() as i16,
                    };
                    out.extend(value.to_le_bytes());
                }
                73 | 95 | 136 | 137 => {
                    out.push(r.below(3) as u8);
                    out.extend((r.below(3000) as u16).to_le_bytes());
                }
                70 => out.extend(DATE.to_le_bytes()),
                20 | 192 | 194 | 196 | 200 => {
                    out.extend([vec![r.below(3) as u8, r.below(4) as u8], r.bytes(2)].concat())
                }
                193 => out.extend([vec![r.below(3) as u8, r.below(4) as u8], r.bytes(3)].concat()),
                187 => out.extend(r.bytes(12)),
                190 => {
                    let count = r.below(4);
                    let mut value = vec![count as u8];
                    for edge in 0..=count as i16 {
                        value.extend((edge * 1500 - 108).to_le_bytes());
                    }
                    for _ in 0..count {
                        value.extend([r.below(4) as u8, 0]);
                        value.extend(r.bytes(8));
                    }
                    out.extend((value.len() as u16 + 1).to_le_bytes());
                    out.extend(value);
                }
                12 => {
                    let kind = r.below(13) as u8;
                    out.splice(out.len() - 1.., [13, kind, 12]);
                    let mut value = r.bytes(52);
                    value[1] = r.below(4) as u8;
                    value[2] = r.below(4) as u8;
                    for (index, byte) in value.iter_mut().skip(20).enumerate() {
                        *byte = b'(' + (index % 60) as u8;
                    }
                    out.push(52);
                    out.extend(value);
                }
                15 => {
                    out.extend([8, 1, 104, 1, 1, 208, 2, 1]);
                    let kind = r.below(9) as u8;
                    out.push(kind);
                }
                68 => {
                    out.push(4);
                    out.extend((r.below(3) as u32 * 0x200).to_le_bytes());
                }
                74 => out.extend([3, r.below(3) as u8, 0, r.below(256) as u8]),
                3 | 23 | 103 | 105 | 106 | 191 => {
                    let size = r.below(10);
                    out.push(size as u8);
                    out.extend(r.bytes(size));
                }
                13 => out.push(r.below(13) as u8),
                _ => out.push(r.pick(&[0, 1, 1, 2, 3, 129])),
            }
        }
        out
    }

    const EARLY_CHARS: &[u8] = &[
        65, 66, 67, 68, 69, 70, 71, 74, 75, 80, 83, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96,
        97, 98, 99, 101, 104, 107, 117, 118,
    ];
    const EARLY_PARAS: &[u8] = &[
        2, 4, 5, 7, 8, 9, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 26, 27, 28, 29, 37,
        38, 39, 40, 41, 42, 44, 45, 46, 47, 48, 49, 51,
    ];
    const EARLY_ROWS: &[u8] = &[
        182, 183, 184, 185, 186, 187, 189, 190, 191, 193, 194, 195, 196, 197, 198, 200,
    ];
    const EARLY_SECTIONS: &[u8] = &[
        136, 137, 138, 142, 143, 144, 145, 147, 150, 152, 153, 154, 155, 156, 157, 158, 159, 160,
        161, 162, 164, 165, 166, 167, 168, 169, 170,
    ];
    const EARLY_WORDS: &[&[u8]] = &[
        b"Plain",
        b" words",
        b"Caf\xe9 ",
        b"\xcf\xf0\xe8",
        b"\x01",
        b"\x02",
        b"\x05",
        b"\x0b",
        b"\x0c",
        b"\x0e",
        b"\x1e",
        b"\x1f",
        b"\x13 PAGE \x141\x15",
        b"\x13 TOC \x14",
        b"\x15",
        b"\x80\x81\x9f",
        b"\x28",
        b"\t",
    ];

    fn early_paragraph(r: &mut Random, out: &mut Early, end: u8, more: &[u8]) {
        for index in (0..1 + r.below(3)).rev() {
            for _ in 0..r.below(3) {
                out.text.extend(r.pick(EARLY_WORDS));
            }
            if index == 0 {
                out.text.push(end);
            }
            let mut look = early_changes(r, EARLY_CHARS, 3);
            if r.one_in(2) {
                look.extend([117, 1]);
            }
            out.runs.push((out.text.len(), look));
        }
        let mut own = vec![r.below(3) as u8, 0];
        own.extend(early_changes(r, EARLY_PARAS, 3));
        own.extend(more);
        out.paras.push((out.text.len(), own));
    }

    /// Pages of formatting, one entry on each.
    fn early_pages(
        main: &mut Vec<u8>,
        start: usize,
        list: &[(usize, Vec<u8>)],
        is_para: bool,
    ) -> Vec<u8> {
        let mut places = vec![start];
        let mut pages = Vec::new();
        let mut from = start;
        for (end, changes) in list {
            if start + end == from {
                continue;
            }
            main.resize(main.len().next_multiple_of(512), 0);
            pages.push(((main.len() / 512) as u16).to_le_bytes().to_vec());
            let mut page = vec![0; 512];
            page[..8].copy_from_slice(&longs(&[from as u32, (start + end) as u32]));
            from = start + end;
            let mut entry = changes.clone();
            entry.truncate(400);
            if is_para {
                entry.resize(entry.len().next_multiple_of(2), 0);
                entry.insert(0, (entry.len() / 2) as u8);
            } else {
                entry.truncate(255);
                entry.insert(0, entry.len() as u8);
            }
            let at = (510 - entry.len()) & !1;
            page[at..at + entry.len()].copy_from_slice(&entry);
            page[8] = (at / 2) as u8;
            page[511] = 1;
            places.push(from);
            main.extend(page);
        }
        plc(&places, &pages)
    }

    fn early_names(list: &[&str]) -> Vec<u8> {
        let mut out = vec![0, 0];
        for name in list {
            out.push(name.len() as u8);
            out.extend(name.as_bytes());
        }
        let size = out.len() as u16;
        out[..2].copy_from_slice(&size.to_le_bytes());
        out
    }

    fn early_styles(r: &mut Random) -> Vec<u8> {
        let mut out = shorts(&[14, 3, 8, 1, 75, 12, 0, 0]);
        for index in 0..3_u16 {
            let is_para = index < 2;
            let mut entry = shorts(&[r.pick(&[0, 1, 0x0ffe])]);
            let base = r.pick(&[0x0fff, 0_u16]);
            entry.extend((base << 4 | if is_para { 1 } else { 2 }).to_le_bytes());
            entry.extend((index << 4 | if is_para { 2 } else { 1 }).to_le_bytes());
            entry.extend([0; 2]);
            entry.extend(b"\x05Early\0");
            let mut parts = vec![early_changes(r, EARLY_CHARS, 3)];
            if is_para {
                parts.insert(
                    0,
                    [vec![index as u8, 0], early_changes(r, EARLY_PARAS, 2)].concat(),
                );
            }
            for part in parts {
                entry.resize(entry.len().next_multiple_of(2), 0);
                entry.extend((part.len() as u16).to_le_bytes());
                entry.extend(part);
            }
            entry.resize(entry.len().next_multiple_of(2), 0);
            out.extend((entry.len() as u16).to_le_bytes());
            out.extend(entry);
        }
        out
    }

    /// Where each of some stories in a part ends.
    fn early_stories(r: &mut Random, part: &mut Early, count: usize) -> Vec<u8> {
        let mut ends = vec![0];
        for _ in 0..count {
            early_paragraph(r, part, 0x0d, &[]);
            ends.push(part.text.len());
        }
        ends.push(part.text.len());
        plc(&ends, &[])
    }

    /// A file of Word 6 or 95.
    pub fn early_file(seed: u64) -> Vec<u8> {
        let mut random =
            Random(0x1234_5678_9abc_def1 ^ (seed + 1).wrapping_mul(0x2545_f491_4f6c_dd1d));
        let r = &mut random;
        let mut parts: [Early; 8] = Default::default();
        let mut sections = Vec::new();
        for _ in 0..2 + r.below(5) {
            let body = &mut parts[BODY];
            match r.below(6) {
                0 | 1 => {
                    for _ in 0..2 {
                        early_paragraph(r, body, 0x07, &[24, 1]);
                    }
                    let mut row = vec![24, 1, 25, 1];
                    row.extend(early_changes(r, &[190], 4));
                    row.extend(early_changes(r, EARLY_ROWS, 5));
                    body.text.push(0x07);
                    body.runs.push((body.text.len(), Vec::new()));
                    body.paras
                        .push((body.text.len(), [vec![0, 0], row].concat()));
                }
                2 => {
                    early_paragraph(r, body, 0x0c, &[]);
                    sections.push((body.text.len(), early_changes(r, EARLY_SECTIONS, 8)));
                }
                _ => early_paragraph(r, body, 0x0d, &[]),
            }
        }
        early_paragraph(r, &mut parts[BODY], 0x0d, &[]);
        let end = parts[BODY].text.len();
        sections.push((end, early_changes(r, EARLY_SECTIONS, 8)));
        let mut tables: Vec<(usize, Vec<u8>)> = vec![
            (1, early_styles(r)),
            (21, early_names(&["spot", "other"])),
            (22, plc(&[1, 2, end], &[vec![0, 0], vec![1, 0]])),
            (23, plc(&[3, end, end], &[])),
            (31, r.bytes(84)),
            (36, b"\x03Ann\x02Bo".to_vec()),
            (51, early_names(&["Unknown", "Bo"])),
        ];
        let count = 1 + r.below(2);
        tables.push((3, early_stories(r, &mut parts[FOOTNOTES], count)));
        tables.push((2, marks(r, end, count, |r| vec![r.below(2) as u8, 0])));
        tables.push((47, early_stories(r, &mut parts[ENDNOTES], count)));
        tables.push((46, marks(r, end, count, |r| vec![r.below(2) as u8, 0])));
        tables.push((5, early_stories(r, &mut parts[COMMENTS], count)));
        tables.push((
            4,
            marks(r, end, count, |r| {
                [&b"\x02AB"[..], &[0; 7], &[r.below(3) as u8, 0], &[0; 8]].concat()
            }),
        ));
        let count = r.below(6);
        tables.push((11, early_stories(r, &mut parts[HEADERS], count)));
        let mut fonts = vec![0, 0];
        for (set, name) in [(0, "Times"), (204, "Times Cyr"), (2, "Symbol")] {
            let entry = [&[0, 0, 0, set, 0][..], name.as_bytes(), &[0]].concat();
            fonts.push(entry.len() as u8);
            fonts.extend(entry);
        }
        let size = fonts.len() as u16;
        fonts[..2].copy_from_slice(&size.to_le_bytes());
        tables.push((15, fonts));
        // Pictures in the main stream, which characters name by their place.
        let mut main = vec![0; 0x800];
        for place in [0x200, 0x400] {
            let mut picture = vec![0; 58];
            picture[4] = 58;
            picture[6] = 8;
            picture[28..44].copy_from_slice(&shorts(&[
                2880,
                1440,
                1000,
                r.pick(&[500, 1000]),
                0,
                r.pick(&[0, 100]),
                0,
                0,
            ]));
            picture.extend(
                [
                    shorts(&[1, 9, 0x300, 12, 0, 0, 3, 0, 0]),
                    shorts(&[3, 0, 0]),
                ]
                .concat(),
            );
            let size = picture.len() as u32;
            picture[..4].copy_from_slice(&size.to_le_bytes());
            main[place..place + picture.len()].copy_from_slice(&picture);
        }
        let start = main.len();
        let (mut runs, mut paras) = (Vec::new(), Vec::new());
        let lengths = parts.each_ref().map(|p| p.text.len() as u32);
        for part in parts {
            let from = main.len() - start;
            main.extend(part.text);
            runs.extend(part.runs.into_iter().map(|(end, c)| (from + end, c)));
            paras.extend(part.paras.into_iter().map(|(end, c)| (from + end, c)));
        }
        main.push(0x0d);
        let text_end = main.len() as u32;
        tables.push((12, early_pages(&mut main, start, &runs, false)));
        tables.push((13, early_pages(&mut main, start, &paras, true)));
        let mut ends = vec![0];
        let mut entries = Vec::new();
        for (end, changes) in sections {
            entries.push([&[0, 0][..], &(main.len() as u32).to_le_bytes(), &[0; 6]].concat());
            main.extend((changes.len() as u16).to_le_bytes());
            main.extend(changes);
            ends.push(end);
        }
        tables.push((6, plc(&ends, &entries)));
        for (index, data) in tables {
            let at = 0x58 + index * 8 + if index > 37 { 10 } else { 0 };
            let place = longs(&[main.len() as u32, data.len() as u32]);
            main[at..at + 8].copy_from_slice(&place);
            main.extend(data);
        }
        main[..4].copy_from_slice(&[0xdc, 0xa5, r.pick(&[0x65, 0x68]), 0]);
        main[6..8].copy_from_slice(&r.pick(&[0x0409_u16, 0x0419, 0x0411]).to_le_bytes());
        main[0x18..0x20].copy_from_slice(&longs(&[start as u32, text_end]));
        main[0x34..0x54].copy_from_slice(&longs(&lengths));
        container(&[("WordDocument", &main)])
    }
}
