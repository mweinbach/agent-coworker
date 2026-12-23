//! Fixtures and tables for `blood/code_pages`.
//!
//! [`tables`] makes `blood/code_pages/src/tables.blood` from what `encoding_rs` decodes. The other
//! tests list what `encoding_rs` gives for every byte, every pair and every character, as a hash
//! for each row, and for bytes that are no text.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use encoding_rs::*;

use super::expect_json;
use crate::docs::codepage;

/// The encodings that have one byte for each character, in the order of the table.
const SINGLE: [(&str, &Encoding); 27] = [
    ("Ibm866", IBM866),
    ("Windows874", WINDOWS_874),
    ("Windows1250", WINDOWS_1250),
    ("Windows1251", WINDOWS_1251),
    ("Windows1252", WINDOWS_1252),
    ("Windows1253", WINDOWS_1253),
    ("Windows1254", WINDOWS_1254),
    ("Windows1255", WINDOWS_1255),
    ("Windows1256", WINDOWS_1256),
    ("Windows1257", WINDOWS_1257),
    ("Windows1258", WINDOWS_1258),
    ("Macintosh", MACINTOSH),
    ("MacCyrillic", X_MAC_CYRILLIC),
    ("Koi8R", KOI8_R),
    ("Koi8U", KOI8_U),
    ("Iso8859p2", ISO_8859_2),
    ("Iso8859p3", ISO_8859_3),
    ("Iso8859p4", ISO_8859_4),
    ("Iso8859p5", ISO_8859_5),
    ("Iso8859p6", ISO_8859_6),
    ("Iso8859p7", ISO_8859_7),
    ("Iso8859p8", ISO_8859_8),
    ("Iso8859p10", ISO_8859_10),
    ("Iso8859p13", ISO_8859_13),
    ("Iso8859p14", ISO_8859_14),
    ("Iso8859p15", ISO_8859_15),
    ("Iso8859p16", ISO_8859_16),
];
/// The pages that `encoding_rs` does not have, by their number.
const DOS: [(&str, u16); 3] = [("Ibm437", 437), ("Ibm850", 850), ("Ibm858", 858)];

const DOUBLE: [(&str, &Encoding); 6] = [
    ("ShiftJis", SHIFT_JIS),
    ("EucJp", EUC_JP),
    ("Gbk", GBK),
    ("Gb18030", GB18030),
    ("EucKr", EUC_KR),
    ("Big5", BIG5),
];

fn all() -> impl Iterator<Item = (&'static str, &'static Encoding)> {
    SINGLE.into_iter().chain(DOUBLE)
}

/// The one character that the bytes stand for.
fn character(encoding: &'static Encoding, bytes: &[u8]) -> Option<u32> {
    let text = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
    let mut chars = text.chars();
    let only = chars.next()?;
    chars.next().is_none().then_some(only.into())
}

/// A byte from 0x80 of a page with the number `page`.
fn dos(page: u16, byte: u8) -> Option<u32> {
    // Rust reads page 858 as 850, but 858 is 850 with the euro sign.
    if (page, byte) == (858, 0xd5) {
        return Some(0x20ac);
    }
    codepage::decode(&[byte], page)
        .chars()
        .next()
        .map(u32::from)
}

/// Characters in a block of the table.
const BLOCK: usize = 32;
/// Digits in a line of the table.
const LINE: usize = 96;
/// The digits: what is printable and needs no escape in Blood, from 0 on.
fn digit(value: u32) -> char {
    let byte = b'%' + u8::try_from(value).expect("a digit");
    char::from(if byte >= b'\\' { byte + 1 } else { byte })
}

fn three_digits(value: u32) -> [char; 3] {
    [
        digit(value >> 12),
        digit(value >> 6 & 63),
        digit(value & 63),
    ]
}

fn lines(digits: &str) -> String {
    let lines: Vec<&str> = (0..digits.len())
        .step_by(LINE)
        .map(|at| &digits[at..digits.len().min(at + LINE)])
        .collect();
    lines.join("\n")
}

fn const_list(out: &mut String, about: &str, name: &str, values: &[u32]) {
    _ = writeln!(
        out,
        "\n/// {about}\npriv const {name}: [u32; {}] = [",
        values.len()
    );
    for line in values.chunks(16) {
        let line: Vec<String> = line.iter().map(u32::to_string).collect();
        _ = writeln!(out, "    {},", line.join(", "));
    }
    out.push_str("]\n");
}

const LICENSE: &str = include_str!("code_pages_license.txt");

/// The table of `blood/code_pages`. Compares it with the file, or writes that.
#[test]
fn tables() {
    // All indexes in a row, each from the start of a block on.
    let mut cells: Vec<Option<u32>> = Vec::new();
    let mut starts = Vec::new();
    let mut add = |name: &'static str, index: Vec<Option<u32>>| {
        starts.push((name, cells.len()));
        cells.extend(index);
        cells.resize(cells.len().next_multiple_of(BLOCK), None);
    };
    let mut single = Vec::new();
    for (_, encoding) in SINGLE {
        single.extend((0x80..=0xff).map(|b| character(encoding, &[b])));
    }
    for (_, page) in DOS {
        single.extend((0x80..=0xff).map(|b| dos(page, b)));
    }
    add("SINGLE", single);
    let pair =
        |encoding, lead: usize, trail: usize| character(encoding, &[lead as u8, trail as u8]);
    let double = |encoding: &'static Encoding, width: usize, trail: fn(usize) -> usize| {
        let pointers = 0..126 * width;
        let read = pointers.map(|p| pair(encoding, 0x81 + p / width, trail(p % width)));
        read.collect::<Vec<_>>()
    };
    let jis0208 = (0..60 * 188).map(|p| {
        let (lead, trail) = (p / 188, p % 188);
        let lead = lead + if lead < 0x1f { 0x81 } else { 0xc1 };
        pair(
            SHIFT_JIS,
            lead,
            trail + if trail < 0x3f { 0x40 } else { 0x41 },
        )
    });
    add("JIS0208", jis0208.collect());
    let jis0212 = (0..94 * 94).map(|p| {
        character(
            EUC_JP,
            &[0x8f, 0xa1 + (p / 94) as u8, 0xa1 + (p % 94) as u8],
        )
    });
    add("JIS0212", jis0212.collect());
    add(
        "GBK",
        double(GB18030, 190, |t| t + if t < 0x3f { 0x40 } else { 0x41 }),
    );
    add("EUC_KR", double(EUC_KR, 190, |t| t + 0x41));
    add(
        "BIG5",
        double(BIG5, 157, |t| t + if t < 0x3f { 0x40 } else { 0x62 }),
    );

    // Blocks whose characters are close to each other take a digit for each, and others three.
    let (mut far, mut near) = (String::new(), String::new());
    let mut known: HashMap<String, usize> = HashMap::new();
    let mut blocks = Vec::new();
    for block in cells.chunks(BLOCK) {
        let base = block.iter().flatten().min().copied().unwrap_or(0);
        let top = block.iter().flatten().max().copied().unwrap_or(0);
        let is_near = top - base < 88;
        let made: String = if is_near {
            let value = |c: &Option<u32>| c.map_or(0, |c| c - base + 1);
            block.iter().map(|c| digit(value(c))).collect()
        } else {
            block
                .iter()
                .flat_map(|c| three_digits(c.unwrap_or(0)))
                .collect()
        };
        let to = if is_near { &mut near } else { &mut far };
        let at = *known.entry(made).or_insert_with_key(|made| {
            to.push_str(made);
            (to.len() - made.len()) / BLOCK
        });
        blocks.push((is_near.then_some(base), at));
    }
    let far_slots = far.len() / BLOCK;
    let mut directory = String::new();
    for (base, at) in blocks {
        // A base of 0 says that the block has three digits for a character.
        let is_empty = base == Some(0);
        let slot = at + if base.is_some() { far_slots } else { 0 };
        directory.extend(three_digits(if is_empty { 1 } else { base.unwrap_or(0) }));
        directory.extend(three_digits(slot as u32));
    }

    // What GB18030 writes with four bytes: runs of characters in the order of their number.
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for pointer in (0..39_420).filter(|p| *p != 7_457) {
        let code = character(GB18030, &four_bytes(pointer)).expect("a character");
        if runs.last().is_none_or(|(p, c)| code - c != pointer - p) {
            runs.push((pointer, code));
        }
    }

    let mut out = String::from(
        "// The mappings of the old encodings. `cargo test -p cowork-office blood_interop::code_pages` compares this file with\n\
         // `encoding_rs`, and writes it if COWORK_WRITE_INTEROP_FIXTURE=1 is set. Don't change it by hand.\n//\n\
         // How it is read is in `index.blood`.\n//\n",
    );
    for line in LICENSE.lines() {
        _ = writeln!(out, "{}", format!("// {line}").trim_end());
    }
    out.push_str("namespace code_pages\n");
    for (name, start) in starts {
        _ = write!(out, "\npriv const {name}: u64 = {start}\n");
    }
    const_list(
        &mut out,
        "Where runs of characters begin among the four bytes of GB18030.",
        "RUN_POINTERS",
        &runs.iter().map(|r| r.0).collect::<Vec<_>>(),
    );
    const_list(
        &mut out,
        "The first character of each run.",
        "RUN_CODES",
        &runs.iter().map(|r| r.1).collect::<Vec<_>>(),
    );
    far.push_str(&near);
    for (about, name, digits) in [
        (
            "For each block of 32 characters: its lowest character, or 0, and where its digits are.",
            "BLOCKS",
            &directory,
        ),
        (
            "The digits of the blocks. A block with a lowest character has one for each of its characters, and others three.",
            "DIGITS",
            &far,
        ),
    ] {
        _ = write!(
            out,
            "\n/// {about}\npriv const {name}: str = \"\"\"\n{}\n\"\"\"\n",
            lines(digits)
        );
    }

    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../blood/code_pages/src/tables.blood");
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() {
        std::fs::write(&path, out).expect("write the table");
        return;
    }
    let kept = std::fs::read_to_string(&path).expect("the table");
    assert!(
        kept.replace("\r\n", "\n") == out,
        "{} is out of date",
        path.display()
    );
}

fn four_bytes(pointer: u32) -> [u8; 4] {
    [
        0x81 + (pointer / 12_600) as u8,
        0x30 + (pointer / 1_260 % 10) as u8,
        0x81 + (pointer / 10 % 126) as u8,
        0x30 + (pointer % 10) as u8,
    ]
}

/// FNV-1a, which the Blood test has too.
struct Hash(u64);

impl Hash {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    /// Adds bytes, and a sign that ends them.
    fn add(&mut self, bytes: &[u8]) {
        for byte in bytes.iter().chain(&[0xff]) {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn hex(&self) -> String {
        format!("{:016x}", self.0)
    }
}

fn hash_of<const N: usize>(
    encoding: &'static Encoding,
    all: impl Iterator<Item = [u8; N]>,
) -> String {
    let mut hash = Hash::new();
    for bytes in all {
        let text = encoding.decode_without_bom_handling(&bytes).0;
        hash.add(text.as_bytes());
    }
    hash.hex()
}

#[test]
fn decoding() {
    let mut made = BTreeMap::new();
    for (name, encoding) in SINGLE {
        let high: Vec<u8> = (0x80..=0xff).collect();
        let text = encoding.decode_without_bom_handling(&high).0;
        made.insert(name.to_owned(), serde_json::json!(text));
    }
    for (name, page) in DOS {
        let text: String = (0x80..=0xff)
            .filter_map(|b| char::from_u32(dos(page, b)?))
            .collect();
        made.insert(name.to_owned(), serde_json::json!(text));
    }
    for (name, encoding) in DOUBLE {
        let singles: Vec<_> = (0x80..=0xff_u8)
            .map(|b| encoding.decode_without_bom_handling(&[b]).0.into_owned())
            .collect();
        let rows: Vec<_> = (0x80..=0xff_u8)
            .map(|lead| hash_of(encoding, (0..=255).map(|trail| [lead, trail])))
            .collect();
        made.insert(
            name.to_owned(),
            serde_json::json!({ "singles": singles, "rows": rows }),
        );
    }
    let rows: Vec<_> = (0x80..=0xff_u8)
        .map(|lead| hash_of(EUC_JP, (0..=255).map(|trail| [0x8f, lead, trail])))
        .collect();
    made.insert("EucJp three bytes".into(), serde_json::json!(rows));
    // The numbers of the characters of the first plane, and a part of those above.
    let rows: Vec<_> = (0..40_320)
        .step_by(1_260)
        .map(|from| hash_of(GB18030, (from..from + 1_260).map(four_bytes)))
        .collect();
    made.insert("Gb18030 four bytes".into(), serde_json::json!(rows));
    let above = (0..1_587_600).step_by(397).map(four_bytes);
    made.insert(
        "Gb18030 every 397th".into(),
        serde_json::json!(hash_of(GB18030, above)),
    );
    expect_json("code_pages", "decoding.json", &made);
}

/// For each encoding, the blocks of 256 characters with something in them.
#[test]
fn encoding() {
    let mut made = BTreeMap::new();
    for (name, encoding) in all() {
        let mut blocks = BTreeMap::new();
        for block in 0..0x1100_u32 {
            // Only GB18030 has characters above the third plane, and there it is a calculation.
            if block >= 0x300 && (name != "Gb18030" || !block.is_multiple_of(0x55)) {
                continue;
            }
            let mut hash = Hash::new();
            let mut has_some = false;
            for code in block << 8..(block + 1) << 8 {
                let text = char::from_u32(code).map(String::from).unwrap_or_default();
                let (bytes, _, is_lost) = encoding.encode(&text);
                has_some |= !is_lost && !bytes.is_empty();
                hash.add(if is_lost { b"" } else { &bytes });
            }
            if has_some {
                blocks.insert(format!("{block:03x}"), hash.hex());
            }
        }
        made.insert(name, blocks);
    }
    expect_json("code_pages", "encoding.json", &made);
}

/// Bytes that are no text, or only in part.
#[test]
fn damaged() {
    const BYTES: [u8; 24] = [
        0x00, 0x0a, 0x30, 0x35, 0x39, 0x3a, 0x40, 0x41, 0x5c, 0x7e, 0x7f, 0x80, 0x81, 0x8e, 0x8f,
        0x9f, 0xa0, 0xa1, 0xc8, 0xdc, 0xe0, 0xfc, 0xfe, 0xff,
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |count: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % count as u64) as usize
    };
    // Each is read by all encodings.
    let inputs: Vec<Vec<u8>> = (0..4_000)
        .map(|_| {
            let bytes = (0..=next(12)).map(|_| match next(3) {
                0 => next(256) as u8,
                _ => BYTES[next(BYTES.len())],
            });
            bytes.collect()
        })
        .collect();
    let more = [
        ("Utf8", UTF_8),
        ("Utf16Le", UTF_16LE),
        ("Utf16Be", UTF_16BE),
    ];
    let mut made = BTreeMap::new();
    for (name, encoding) in all().chain(more) {
        let decode = |bytes: &Vec<u8>| {
            let text = encoding.decode_without_bom_handling(bytes).0;
            text.into_owned()
        };
        let rows: Vec<_> = inputs
            .chunks(100)
            .map(|inputs| {
                let mut hash = Hash::new();
                inputs.iter().for_each(|i| hash.add(decode(i).as_bytes()));
                hash.hex()
            })
            .collect();
        // Some as text, to see what is wrong when a hash is.
        let shown = if DOUBLE.iter().any(|d| d.0 == name) {
            12
        } else {
            0
        };
        let shown: BTreeMap<_, _> = inputs[..shown]
            .iter()
            .map(|bytes| (data_encoding::HEXLOWER.encode(bytes), decode(bytes)))
            .collect();
        made.insert(name, serde_json::json!({ "rows": rows, "shown": shown }));
    }
    let made = serde_json::json!({
        "inputs": data_encoding::HEXLOWER.encode(&inputs[..100].concat()),
        "read": made,
    });
    expect_json("code_pages", "damaged.json", &made);
}

/// Which page a character set, a language, and a number stand for.
#[test]
fn pages() {
    let charsets: BTreeMap<_, _> = (0..=255)
        .filter_map(|c| Some((c, codepage::of_charset(c)?)))
        .collect();
    let mut languages = Hash::new();
    let mut names = BTreeMap::new();
    for id in 0..=u16::MAX {
        languages.add(codepage::of_language(id).to_string().as_bytes());
        if let Some(name) = codepage::language(id) {
            names.insert(id, name);
        }
    }
    let bytes: Vec<u8> = (0..=255).collect();
    let read: BTreeMap<_, _> = (0..=u16::MAX)
        .map(|page| (page, codepage::decode(&bytes, page)))
        .filter(|(page, text)| *page == 1252 || *text != codepage::decode(&bytes, 1252))
        .collect();
    let made = serde_json::json!({
        "charsets": charsets, "languages": languages.hex(), "names": names, "read": read,
    });
    expect_json("code_pages", "pages.json", &made);
}
