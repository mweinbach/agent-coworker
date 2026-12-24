//! Fixtures for `blood/sheet_ods`, see [`super`].
//!
//! `cases.txt` holds the files as text that can be edited: `=== ` and the name of a file, its tables, and
//! after `--- ` the name and the text of each other part. The first two are the styles that all files
//! have. Both this and the tests in Blood read it.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::expect;
use crate::sheets::older::{Converted, convert_for};

const AREA: &str = "sheet_ods";
const CASES: &str = include_str!("../../tests/fixtures/interop/sheet_ods/cases.txt");
/// How many damaged files are compared.
const DAMAGED: u64 = 3000;
/// Texts that are put where they do not belong.
const PIECES: [&str; 32] = [
    "0",
    "-1",
    "1",
    "99999999999",
    "1e308",
    "NaN",
    "'",
    "[",
    "]",
    "#REF!",
    ";",
    "(",
    ")",
    "é",
    "",
    " ",
    "A",
    "A.A1:A.C9",
    "$A.$B$2",
    ".",
    ":",
    "true",
    "false",
    "1cm",
    "-5in",
    "#00ff00",
    "of:=",
    "\"\"",
    "{",
    "|",
    "..",
    "&#10;",
];

/// The files of `cases.txt`: the name of each, the tables and the parts.
type Case = (
    &'static str,
    &'static str,
    Vec<(&'static str, &'static str)>,
);

fn cases() -> Vec<Case> {
    CASES
        .strip_prefix("=== ")
        .expect("a case")
        .strip_suffix('\n')
        .expect("an end")
        .split("\n=== ")
        .map(|case| {
            let mut parts = case.split("\n--- ").map(|part| {
                let (name, text) = part.split_once('\n').expect("a name");
                (name, text)
            });
            let (name, tables) = parts.next().expect("the tables");
            (name, tables, parts.collect())
        })
        .collect()
}

/// The parts of an OpenDocument file.
fn file_parts(all: &[Case], case: &Case) -> Vec<(String, String)> {
    let mut automatic = all[1].1.to_owned();
    let mut parts = vec![("styles.xml".to_owned(), all[0].1.to_owned())];
    for (name, text) in &case.2 {
        match *name {
            "automatic" => {
                let end = "</office:automatic-styles>";
                automatic = automatic.replace(end, &format!("{text}{end}"));
            }
            "styles.xml" => parts[0].1 = (*text).to_owned(),
            _ => parts.push(((*name).to_owned(), (*text).to_owned())),
        }
    }
    let tables = case.1;
    parts.push((
        "content.xml".to_owned(),
        format!(
            "<office:document-content>{automatic}<office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"
        ),
    ));
    parts
}

fn file_of(parts: &[(String, String)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .last_modified_time(zip::DateTime::default())
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in parts {
        writer.start_file(name.as_str(), options).unwrap();
        let content = match text.strip_prefix("hex:") {
            Some(picture) => (0..picture.len() / 2)
                .map(|i| u8::from_str_radix(&picture[2 * i..2 * i + 2], 16).expect("hex"))
                .collect(),
            None => text.clone().into_bytes(),
        };
        std::io::Write::write_all(&mut writer, &content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn parts_of(file: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(file)).unwrap();
    let mut parts: Vec<_> = (0..archive.len())
        .map(|i| {
            let mut entry = archive.by_index(i).unwrap();
            let mut content = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut content).unwrap();
            (entry.name().unwrap().into_owned(), content)
        })
        .collect();
    parts.sort();
    parts
}

fn converted(file: &[u8]) -> Result<Converted, String> {
    convert_for(file, "a.ods", false).expect("an .ods")
}

/// One value on each line.
fn lines(values: &[Value]) -> String {
    let lines: Vec<String> = values.iter().map(Value::to_string).collect();
    format!("[\n{}\n]\n", lines.join(",\n"))
}

/// The new workbook, or what is wrong with the file. A part that an earlier workbook has too is the
/// number of that workbook, and a long one a checksum.
fn outcome(
    index: usize,
    made: Result<Converted, String>,
    seen: &mut HashMap<(String, Vec<u8>), usize>,
) -> Value {
    let made = match made {
        Ok(made) => made,
        Err(message) => return json!(message),
    };
    let parts: Vec<Value> = parts_of(&made.bytes)
        .into_iter()
        .map(|(name, content)| {
            if let Some(i) = seen.get(&(name.clone(), content.clone())) {
                return json!([name, i]);
            }
            seen.insert((name.clone(), content.clone()), index);
            match String::from_utf8(content) {
                Ok(text) if text.len() < 60_000 => json!([name, text]),
                Ok(text) => json!([name, text.len(), checksum(text.as_bytes())]),
                Err(e) => json!([name, e.as_bytes().len(), checksum(e.as_bytes())]),
            }
        })
        .collect();
    json!([made.notes, made.has_macros, parts])
}

/// A checksum. Of a very long part it is the one of its length and both of its ends.
fn checksum(bytes: &[u8]) -> String {
    const END: usize = 1 << 20;
    if bytes.len() <= 2 * END {
        return crate::sha256_hex(bytes)[..12].to_owned();
    }
    let mut ends = bytes.len().to_string().into_bytes();
    ends.extend_from_slice(&bytes[..END]);
    ends.extend_from_slice(&bytes[bytes.len() - END..]);
    crate::sha256_hex(&ends)[..12].to_owned()
}

#[test]
fn workbooks() {
    let all = cases();
    let mut seen = HashMap::new();
    let file = include_bytes!("../../tests/fixtures/workbook.ods");
    let mut made = vec![outcome(0, converted(file), &mut seen)];
    for case in &all[2..] {
        let file = file_of(&file_parts(&all, case));
        made.push(outcome(made.len(), converted(&file), &mut seen));
    }
    expect(AREA, "workbooks.json", lines(&made));
}

/// Numbers that look random and are the same in Blood.
struct Noise(u64);

impl Noise {
    fn pick(&mut self, limit: usize) -> usize {
        self.0 = (self.0 * 1_103_515_245 + 12_345) & 0xFFFF_FFFF;
        ((self.0 >> 8) % limit as u64) as usize
    }
}

/// Where the values of attributes are, and where elements begin.
fn places(text: &str) -> (Vec<(usize, usize)>, Vec<usize>) {
    let (mut values, mut elements) = (Vec::new(), Vec::new());
    let mut open = None;
    for (at, byte) in text.bytes().enumerate() {
        match (byte, open) {
            (b'"', None) if at > 0 && text.as_bytes()[at - 1] == b'=' => open = Some(at + 1),
            (b'"', Some(from)) => {
                values.push((from, at));
                open = None;
            }
            (b'<', None) => elements.push(at),
            _ => {}
        }
    }
    (values, elements)
}

/// Damages the text of a part.
fn damage(n: &mut Noise, text: &mut String) {
    let (values, elements) = places(text);
    if values.is_empty() || elements.is_empty() {
        return;
    }
    match n.pick(12) {
        // Values that are something else, which keeps the XML whole.
        0..=4 => {
            let (from, to) = values[n.pick(values.len())];
            text.replace_range(from..to, PIECES[n.pick(PIECES.len())]);
        }
        5..=7 => {
            let (from, to) = values[n.pick(values.len())];
            let (other, end) = values[n.pick(values.len())];
            let other = text[other..end].to_owned();
            text.replace_range(from..to, &other);
        }
        8 => {
            let (from, to) = values[n.pick(values.len())];
            text.insert_str(if n.pick(2) == 0 { from } else { to }, PIECES[n.pick(12)]);
        }
        // An attribute with another name.
        9 => {
            let (from, _) = values[n.pick(values.len())];
            text.insert(from - 2, 'x');
        }
        // A part of the text again, or missing.
        10 => {
            let first = n.pick(elements.len());
            let last = (first + 2 * n.pick(3)).min(elements.len() - 1);
            let part = text[elements[first]..elements[last]].to_owned();
            if n.pick(2) == 0 {
                text.insert_str(elements[first], &part);
            } else {
                text.replace_range(elements[first]..elements[last], "");
            }
        }
        _ if n.pick(4) == 0 => text.truncate(elements[n.pick(elements.len())]),
        _ => text.insert(values[n.pick(values.len())].0, 'é'),
    }
}

#[test]
fn damaged_workbooks() {
    let all = cases();
    let sums: Vec<Value> = (0..DAMAGED)
        .map(|seed| {
            let mut noise = Noise(seed * 48271 + 11);
            // The last one is slow, because it repeats cells without an end.
            let case = &all[2 + seed as usize % (all.len() - 3)];
            let mut parts = file_parts(&all, case);
            for _ in 0..noise.pick(5) + 1 {
                let part = noise.pick(parts.len() + 2).min(parts.len() - 1);
                damage(&mut noise, &mut parts[part].1);
            }
            let Ok(made) = converted(&file_of(&parts)) else {
                return json!("wrong");
            };
            let mut all = made.notes.concat().into_bytes();
            for (name, content) in parts_of(&made.bytes) {
                all.extend_from_slice(name.as_bytes());
                all.extend_from_slice(&content);
            }
            json!(checksum(&all))
        })
        .collect();
    expect(AREA, "damaged.json", lines(&sums));
}
