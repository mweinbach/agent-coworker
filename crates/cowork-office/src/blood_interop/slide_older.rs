//! Fixtures for `blood/slide_older`, see [`super`].
//!
//! The older files are in `source` next to the results. Those named `test_…` were written once by the tests of
//! `slides/ppt`, and the others are made here.

use std::collections::BTreeMap;
use std::io::{Cursor, Read as _};
use std::path::PathBuf;

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::{expect, expect_json};
use crate::render::image::ImageData;

const AREA: &str = "slide_older";

#[path = "../slides/ppt/tests/writer.rs"]
#[allow(dead_code, clippy::duplicate_mod)]
mod writer;

use self::writer::*;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A part as text. Pictures that were made anew are compared by their pixels, as programs pack them in their own ways.
fn shown(name: &str, bytes: &[u8]) -> String {
    if name.ends_with(".png")
        && let Ok(image) = ImageData::decode(bytes)
    {
        return format!("{} by {}: {}", image.width, image.height, hex(&image.rgba));
    }
    match String::from_utf8(bytes.to_vec()) {
        Ok(text) if name.ends_with(".xml") || name.ends_with(".rels") => text,
        _ => hex(bytes),
    }
}

/// Fields show the day on which the deck is made.
fn without_today(text: &str) -> String {
    let today = chrono::Local::now().format("%-m/%-d/%Y").to_string();
    text.replace(&format!("<a:t>{today}</a:t>"), "<a:t>TODAY</a:t>")
}

/// Every part of the deck that Rust makes of a file, or why it makes none.
fn converted(bytes: &[u8]) -> Result<(Vec<String>, BTreeMap<String, String>), String> {
    let made = crate::slides::ppt::convert(bytes)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(made.deck.save()?)).unwrap();
    let mut parts = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        let name = entry.name().unwrap().into_owned();
        let text = without_today(&shown(&name, &bytes));
        parts.insert(name, text);
    }
    Ok((made.notes, parts))
}

/// The results of several files. Parts are often the same, so each text is there once.
#[derive(Default)]
struct Results {
    texts: Vec<String>,
    places: BTreeMap<String, usize>,
    files: Vec<Value>,
}

impl Results {
    /// Long parts are kept as their SHA-256, or the results would be larger than the older files.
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

    fn add(&mut self, name: &str, bytes: &[u8]) {
        let (notes, parts) = match converted(bytes) {
            Ok(made) => made,
            Err(problem) => {
                self.files.push(json!({ "file": name, "problem": problem }));
                return;
            }
        };
        let mut own = Map::new();
        for (part, text) in parts {
            let at = self.place(text);
            own.insert(part, at.into());
        }
        self.files
            .push(json!({ "file": name, "notes": notes, "parts": own }));
    }

    fn write(self) -> Value {
        json!({ "texts": self.texts, "files": self.files })
    }
}

fn page(number: u32, shapes: &[Vec<u8>], extra: Vec<Vec<u8>>) -> Page {
    let mut items = vec![
        slide_atom(16, 0x8000_0000, 0, 7),
        drawing(&[(0x181, 0x800_0002)], shapes),
    ];
    items.extend(extra);
    Page {
        number,
        record: list(1006, &items),
        outline: Vec::new(),
    }
}

fn file(slides: Vec<Page>) -> File {
    let scheme = [
        0xffffff, 0x000000, 0x808080, 0x102030, 0x00cc99, 0x3333cc, 0x0000ff, 0x800080,
    ];
    let record = list(
        1016,
        &[
            slide_atom(1, 0, 0, 0),
            drawing(&[(0x181, 0x800_0000)], &[]),
            colors(scheme),
        ],
    );
    File {
        masters: vec![Page {
            number: 0x8000_0000,
            record,
            outline: Vec::new(),
        }],
        slides,
        ..File::default()
    }
}

/// Shapes in rows, each with the settings that `make` gives for its number.
fn many(count: u32, make: impl Fn(Shape, u32) -> Shape) -> Vec<Vec<u8>> {
    (0..count)
        .map(|i| {
            let (x, y) = ((i % 20) as i16 * 280 + 20, (i / 20) as i16 * 200 + 20);
            let area = [x, y, x + 200 + i as i16, y + 120];
            make(Shape::new(1, 0x801 + i, area), i).write()
        })
        .collect()
}

/// Each kind of shape as it is, and with other adjustments.
fn every_shape() -> File {
    let plain = many(203, |mut shape, i| {
        shape.kind = i as u16;
        shape
    });
    let adjusted = many(203, |mut shape, i| {
        shape.kind = i as u16;
        let turn = (i * 7 % 360) << 16;
        shape.flagged(if i % 3 == 0 { 0x40 } else { 0x80 }).with(&[
            (0x4, turn),
            (0x147, 3_000 + i * 50),
            (0x148, 7_000),
            (0x149, 15_000),
            (0x14a, 12_345),
        ])
    });
    file(vec![
        page(256, &plain, Vec::new()),
        page(257, &adjusted, Vec::new()),
    ])
}

/// Fills, lines, ends of lines and shadows of every kind.
fn every_look() -> File {
    let fills = many(90, |shape, i| {
        shape.with(&[
            (0x180, i % 10),
            (
                0x181,
                [0x33_66ff, 0x800_0004, 0x1000_0005, 0x1000_02f0][i as usize % 4],
            ),
            (0x182, 0x10000 - i * 300),
            (0x183, [0xff0000, 0x800_0006, 0x1000_01f0][i as usize % 3]),
            (0x184, 0x8000 + i * 100),
            (0x18b, (i * 13) << 16),
            (0x18c, [0, 50, 100, 0xffff_ffce][i as usize % 4]),
            (0x18d, i << 12),
            (0x18e, i << 11),
            (0x18f, 0x10000 - (i << 9)),
            (0x190, 0x10000 - (i << 8)),
            (0x1bf, 0x10_0010),
        ])
    });
    let shades = many(20, |shape, i| {
        let mut stops = vec![3, 0, 3, 0, 8, 0];
        stops.extend(longs(&[
            0x0000ff,
            0,
            0x00ff00,
            0x4000 + i * 0x400,
            0x800_0005,
            0x10000,
        ]));
        shape
            .with(&[
                (0x180, 4 + i % 4),
                (0x18b, (i * 45) << 16),
                (0x18c, i * 10),
                (0x1bf, 0x10_0010),
            ])
            .with_list(0x197, stops)
    });
    let lines = many(120, |mut shape, i| {
        shape.kind = [20, 32, 33, 34, 1, 37, 38][i as usize % 7];
        shape.with(&[
            (0x1c0, 0x800_0000 + i % 8),
            (0x1c1, 0x10000 - i * 200),
            (0x1cb, i * 1_500),
            (0x1cd, i % 6),
            (0x1ce, i % 12),
            (0x1d0, i % 7),
            (0x1d1, (i / 2) % 7),
            (0x1d2, i % 3),
            (0x1d3, (i / 3) % 3),
            (0x1d4, (i / 2) % 3),
            (0x1d5, (i / 5) % 3),
            (0x1d6, i % 4),
            (0x1d7, i % 3),
            (0x1ff, 0x8_0008),
        ])
    });
    let shadows = many(60, |shape, i| {
        shape.with(&[
            (0x200, i % 7),
            (0x201, 0x808080 + i),
            (0x204, 0x10000 - i * 500),
            (0x205, (i * 1_000).wrapping_sub(20_000)),
            (0x206, 30_000_u32.wrapping_sub(i * 1_100)),
            (0x21c, i * 700),
            (0x23f, 0x2_0002),
        ])
    });
    file(vec![
        page(256, &fills, Vec::new()),
        page(257, &shades, Vec::new()),
        page(258, &lines, Vec::new()),
        page(259, &shadows, Vec::new()),
    ])
}

/// Free forms with every kind of step in their paths, and formulas.
fn every_path() -> File {
    let shapes = many(60, |mut shape, i| {
        shape.kind = 0;
        let mut points = vec![8, 0, 8, 0, 8, 0];
        for n in 0..8_u32 {
            let far = if n == i % 8 {
                0x8000_0000 + i % 5
            } else {
                n * 13
            };
            points.extend(longs(&[far, n * n * 2 + i]));
        }
        let steps: [u16; 6] = [
            0x4000,
            [
                0x0001, 0x2001, 0xa202, 0xa304, 0xa504, 0xa702, 0xa801, 0xaa00, 0xac00, 0x0003,
            ][i as usize % 10],
            [0x0002, 0xad00, 0xa101, 0x2001][i as usize % 4],
            if i % 3 == 0 { 0x6001 } else { 0x0001 },
            0x6000,
            0x8000,
        ];
        let mut path = vec![6, 0, 6, 0, 2, 0];
        path.extend(steps.iter().flat_map(|s| s.to_le_bytes()));
        let mut formulas = vec![5, 0, 5, 0, 8, 0];
        for n in 0..5_u16 {
            let kind = (i as u16 + n * 3) % 17;
            let formula = [kind | 0x2000, 0x147, 100 + n, 50];
            formulas.extend(formula.iter().flat_map(|v| v.to_le_bytes()));
        }
        shape
            .with(&[(0x142, 100), (0x143, 100 + i), (0x144, 4), (0x147, 5_400)])
            .with_list(0x145, points)
            .with_list(0x146, path)
            .with_list(0x156, formulas)
    });
    file(vec![page(256, &shapes, Vec::new())])
}

/// The style of a text of `length` letters: one paragraph and two runs with every setting, in the order of the file.
fn every_mark(i: u32, length: u32) -> Vec<u8> {
    let n = i as i16;
    let mut style = longs(&[length + 1]);
    style.extend((i as u16 % 5).to_le_bytes());
    // Some paragraphs leave a few settings out.
    let left_out = if i % 5 == 4 { 0x1010 << (i % 3) } else { 0 };
    let marks = 0x3f_ffff & !0x200 & !left_out;
    style.extend(longs(&[marks]));
    let has = |bit: u32| marks >> bit & 1 != 0;
    let mut put = |bit: u32, bytes: Vec<u8>| {
        if has(bit) {
            style.extend(bytes);
        }
    };
    put(0, shorts(&[n % 16]));
    put(7, shorts(&[if n % 9 == 0 { 0x6c } else { 0x2022 + n }]));
    put(4, shorts(&[n % 3]));
    put(6, shorts(&[if n % 2 == 0 { 75 + n } else { -n }]));
    put(
        5,
        longs(&[[0xfe00_80ff, 0x0500_0000, 0x0600_0000][i as usize % 3]]),
    );
    put(11, shorts(&[n % 7]));
    put(12, shorts(&[if n % 3 == 0 { -200 } else { 90 + n }]));
    put(13, shorts(&[if n % 4 == 0 { -40 } else { 20 }]));
    put(14, shorts(&[n % 60]));
    put(8, shorts(&[n * 20]));
    put(10, shorts(&[n * 10]));
    put(15, shorts(&[576]));
    put(20, shorts(&[2, 500, n % 4, 900, 1]));
    put(16, shorts(&[n % 4]));
    put(17, shorts(&[n % 8]));
    put(21, shorts(&[n % 2]));
    // Two runs of letters
    style.extend(longs(&[4, 0xef_ffff]));
    style.extend(shorts(&[n * 37, n % 2, 0, 1, 1, 12 + n]));
    style.extend(longs(&[0xfe00_0000 | (i * 1_000)]));
    style.extend(shorts(&[(n % 3) * 30 - 30]));
    style.extend(longs(&[length.saturating_sub(3), 0x2_0002]));
    style.extend(shorts(&[2, 20]));
    style
}

/// Numbered lists of every kind, and bullets that are pictures.
fn every_list() -> File {
    let shapes = many(100, |mut shape, i| {
        shape.kind = 202;
        let n = i as i16;
        let mut newer = longs(&[[0x380_0000, 0x300_0000, 0x200_0000, 0x80_0000][i as usize % 4]]);
        let values = [n % 3, 1, n % 44, n];
        match i % 4 {
            0 => newer.extend(shorts(&values)),
            1 => newer.extend(shorts(&values[1..])),
            2 => newer.extend(shorts(&values[1..2])),
            _ => newer.extend(shorts(&[n % 3])),
        }
        newer.extend(longs(&[0, 0]));
        shape
            .holds(extension("___PPT9", &[atom(4012, &newer)]))
            .says(text(4, "Some words", &every_mark(i + i / 4, 10)))
    });
    // Each kind of number, and each picture and one that isn't there
    let plain = many(48, |mut shape, i| {
        shape.kind = 202;
        let n = i as i16;
        let mut newer = longs(&[if i < 44 { 0x300_0000 } else { 0x80_0000 }]);
        if i < 44 {
            newer.extend(shorts(&[1, n, 1 + n % 3]));
        } else {
            newer.extend(shorts(&[n - 45]));
        }
        newer.extend(longs(&[0, 0]));
        let mut style = longs(&[11]);
        style.extend([0, 0]);
        style.extend(longs(&[1]));
        style.extend(shorts(&[1]));
        style.extend(longs(&[11, 0]));
        shape
            .holds(extension("___PPT9", &[atom(4012, &newer)]))
            .says(text(4, "Some words", &style))
    });
    let mut made = file(vec![
        page(256, &shapes, Vec::new()),
        page(257, &plain, Vec::new()),
    ]);
    let bullets: Vec<Vec<u8>> = [0_u16, 1]
        .iter()
        .map(|n| {
            let mut data = vec![0, 0];
            data.extend(blip());
            atom_of(2041, *n, &data)
        })
        .collect();
    made.extra = vec![list(2000, &[extension("___PPT9", &[list(2040, &bullets)])])];
    made
}

/// A picture of one red dot, in the way that the file stores pictures.
fn blip() -> Vec<u8> {
    let mut data = vec![1; 16];
    data.push(0xff);
    let mut dot = Vec::new();
    let mut encoder = png::Encoder::new(&mut dot, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[255, 0, 0, 255]).unwrap();
    drop(writer);
    data.extend(dot);
    atom_of(0xf01e, 0x6e0, &data)
}

/// The bytes of a file whose own list of information counts. The writer puts an empty one before it.
fn with_own_info(file: &File) -> Vec<u8> {
    let mut bytes = file.write();
    let has_own = file.extra.iter().any(|r| r[2..4] == 2000_u16.to_le_bytes());
    if has_own {
        let empty = list(2000, &[]);
        let at = bytes.windows(8).position(|w| w == empty).unwrap();
        bytes[at + 2..at + 4].copy_from_slice(&2001_u16.to_le_bytes());
    }
    bytes
}

/// Clicks that do every action, on shapes and in text, with links to every sort of address.
fn every_link() -> File {
    let addresses = [
        ("https://example.com/a?b=1&c=<2>", ""),
        ("mailto:someone@example.com", "part"),
        ("C:\\My files\\a b.xls", "Sheet1!A1"),
        ("\\\\server\\share\\100%.doc", ""),
        ("..\\up\\file.ppt", "3,2,Third"),
        ("", "257,2,Second"),
        ("", "999,2,Nowhere"),
        ("", "Not a slide"),
        ("javascript:alert(1)", ""),
        ("file:///C:/x.txt", ""),
        ("www.example.com", ""),
        ("", ""),
    ];
    let mut links = vec![atom(1034, &longs(&[50]))];
    for (i, (address, place)) in addresses.iter().enumerate() {
        links.push(list(
            4055,
            &[
                atom(4051, &longs(&[i as u32 + 1])),
                string(1, address),
                string(3, place),
            ],
        ));
    }
    let shapes = many(240, |mut shape, i| {
        let mut data = longs(&[i % 5 / 4, 1 + i % 13]);
        data.extend([
            (i / 13 % 9) as u8,
            0,
            (i % 9) as u8,
            (i % 3) as u8,
            [8, 7, 9, 10, 0xff][i as usize % 5],
            0,
            0,
            0,
        ]);
        let name = ["Short", "Module1.Run"][i as usize % 2];
        let click = list(4082, &[atom(4083, &data), string(2, name)]);
        if i % 2 == 0 {
            return shape.holds(click);
        }
        shape.kind = 202;
        let mut linked = text(4, "Visit us", &[]);
        linked.push(click);
        linked.push(atom(4063, &longs(&[i % 4, 3 + i % 7])));
        shape.says(linked)
    });
    let mut made = file(vec![
        page(256, &shapes, Vec::new()),
        page(257, &[], Vec::new()),
    ]);
    let show = |name: &str| {
        list(
            0x411,
            &[string(0, name), atom(0x412, &longs(&[257, 256, 99]))],
        )
    };
    made.extra = vec![
        list(1033, &links),
        sounds(),
        list(0x410, &[show("Other"), show("Short")]),
    ];
    made
}

fn sounds() -> Vec<u8> {
    let wave = b"RIFF\x04\0\0\0WAVE";
    let sound = |number: &str, name: &str, data: &[u8]| {
        list(
            2022,
            &[string(0, name), string(2, number), atom(2023, data)],
        )
    };
    list_of(
        2020,
        5,
        &[
            sound("1", "ding & dong.wav", wave),
            sound("2", "", b"RIFF"),
            sound("3", "none", b"XXXX"),
        ],
    )
}

/// Objects, movies, sounds and controls of every kind.
fn every_object() -> File {
    let head = |number: u32| atom(4035, &longs(&[1, 0, number, 3, 100 + number % 3, 0]));
    let media = |number: u32| atom(4100, &longs(&[number, 0]));
    let path = |text: &str| atom(4026, &wide(text));
    let mut inner = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    inner.create_stream("/Contents").unwrap();
    let inner = inner.into_inner().into_inner();
    let objects = [
        atom(1034, &longs(&[20])),
        list(
            4044,
            &[head(1), string(1, "A <sheet>"), string(2, "Excel.Sheet.8")],
        ),
        list(4044, &[head(2), string(2, "MSGraph.Chart.8")]),
        list(4044, &[head(3)]),
        list(4046, &[head(4)]),
        list(4078, &[head(5)]),
        list(4102, &[list(4101, &[media(6), path("C:\\film one.avi")])]),
        list(4103, &[list(4101, &[media(7), path("film.mpg")])]),
        list(4111, &[media(8), atom(4115, &longs(&[1, 1_000]))]),
        list(4111, &[media(9), atom(4115, &longs(&[3, 1_000]))]),
        list(4112, &[media(10), path("\\\\server\\a.wav")]),
    ];
    let shapes = many(26, |mut shape, i| {
        shape.kind = 75;
        shape
            .with(&[(0x4104, 1 + i / 13 * 4), (0x102, 0x1000)])
            .holds(atom(3009, &longs(&[i % 13])))
    });
    let mut made = file(vec![page(256, &shapes, Vec::new())]);
    made.pictures = vec![blip()];
    made.objects = vec![
        atom_of(4113, 0, &inner),
        atom_of(4113, 0, &inner),
        atom_of(4113, 0, b"none"),
    ];
    made.extra = vec![list(1033, &objects), sounds()];
    made
}

/// Every arrangement of placeholders, on a master with a style for every kind of text.
fn every_layout() -> File {
    let mut slides = Vec::new();
    for i in 0..20_u32 {
        let mut shapes = Vec::new();
        let mut outline = Vec::new();
        for (n, kind) in [13_u8, 14, 19, 20, 21, 22, 23, 24, 7, 8, 9, 10]
            .into_iter()
            .enumerate()
        {
            let (n, y) = (n as u32, n as i16 * 300);
            if (i + n) % 5 == 4 {
                continue;
            }
            let text_kind = [0, 1, 7, 8, 5, 6, 4, 4][(i + n) as usize % 8];
            let mut shape =
                Shape::new(1, 0x801 + n, [100, y, 2_000 + i as i16, y + 250]).place(n, kind);
            if n < 4 {
                shape = shape.says(vec![atom(3998, &longs(&[n]))]);
                let mut own = text(text_kind, &format!("Text {n}"), &every_mark(i + n, 6));
                own[0] = atom_of(3999, n as u16, &longs(&[text_kind]));
                outline.extend(own);
            } else if n % 2 == 0 {
                shape = shape.says(text(text_kind, "Own", &[]));
            }
            shapes.push(shape.write());
        }
        let mut flags = shorts(&[(i % 14) as i16]);
        flags.extend((i as u16 * 7 % 64).to_le_bytes());
        let footers = list(
            4057,
            &[
                atom(4058, &flags),
                string(0, "Some day"),
                string(1, "Top"),
                string(2, "Bottom"),
            ],
        );
        slides.push(Page {
            number: 256 + i,
            record: list(
                1006,
                &[
                    slide_atom(i, 0x8000_0000, 0, (i % 8) as u16),
                    footers,
                    drawing(&[(0x181, 0x0000_ff00 + i)], &shapes),
                    colors([i * 9, 1, 2, 3, 4, 5, 6, 7]),
                ],
            ),
            outline,
        });
    }
    let level = |i: u32| {
        let n = i as i16;
        look(
            0x3d00,
            &[n % 4, 80 + n, 10 + n, n * 30, n * 15],
            0x7_0007,
            &[
                i as u8 % 8,
                0,
                i as u8 % 2,
                0,
                (10 + i) as u8,
                0,
                0,
                0,
                0,
                i as u8 % 8,
            ],
        )
    };
    let mut items = vec![slide_atom(1, 0, 0, 0)];
    for kind in 0..9_u16 {
        if kind != 3 {
            let levels: Vec<Vec<u8>> = (0..5).map(|n| level(u32::from(kind) * 5 + n)).collect();
            items.push(master_style(kind, &levels));
        }
    }
    let ruler = {
        let mut data = longs(&[0x1fff]);
        data.extend(shorts(&[
            5, 576, 1, 700, 2, 10, 5, 200, 100, 300, 150, 400, 250, 500, 350,
        ]));
        data
    };
    let mut body = text(1, "Click to edit", &[]);
    body.push(atom(4006, &ruler));
    let places = [
        (1_u8, [288, 173, 5_472, 893], text(0, "Title", &[])),
        (2, [288, 1_008, 5_472, 3_859], body),
        (
            7,
            [100, 3_900, 1_000, 4_200],
            text(4, "*", &every_mark(3, 1)),
        ),
        (9, [1_100, 3_900, 3_000, 4_200], text(4, "*", &[])),
        (
            8,
            [3_100, 3_900, 5_000, 4_200],
            text(4, "*", &every_mark(8, 1)),
        ),
    ];
    let shapes: Vec<Vec<u8>> = places
        .into_iter()
        .enumerate()
        .map(|(i, (kind, area, words))| {
            Shape::new(1, 0x402 + i as u32, area)
                .place(i as u32, kind)
                .says(words)
                .write()
        })
        .collect();
    items.push(drawing(&[(0x180, 7), (0x183, 0xff_8000)], &shapes));
    items.push(colors([
        0xffffff, 0x000000, 0x808080, 0x102030, 0x00cc99, 0x3333cc, 0x0000ff, 0x800080,
    ]));
    let mut made = file(slides);
    made.masters[0].record = list(1016, &items);
    made.first_number = 7;
    made
}

/// Numbers that look like chance and are the same each time.
struct Chance(u64);

impl Chance {
    fn below(&mut self, end: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((self.0 >> 33) % u64::from(end)) as u32
    }

    /// A value of a setting: a switch, a number, a fraction or words.
    fn value(&mut self, number: u16) -> Vec<u8> {
        let kind = self.below(4);
        let mut out = vec![kind as u8];
        match kind {
            0 => out.push(self.below(2) as u8),
            1 => out.extend((self.below(25) as i32 - 1).to_le_bytes()),
            2 => out.extend(self.fraction().to_le_bytes()),
            _ => {
                let words = [
                    "visible",
                    "#FF8000",
                    "M 0 0 L 1 1 E",
                    "a & \"b\"",
                    "#ppt_x*2",
                ];
                out.extend(wide(words[self.below(5) as usize]));
                out.extend([0, 0]);
            }
        }
        atom_of(0xf142, number, &out)
    }

    fn fraction(&mut self) -> f32 {
        [
            0.0,
            0.5,
            1.0,
            -1.25,
            0.1,
            1e-7,
            3.4e10,
            123_456.79,
            1.5e30,
            0.333_333_34,
            -90.0,
            1_000.0,
        ][self.below(12) as usize]
    }

    fn settings(&mut self) -> Vec<u8> {
        let count = self.below(8);
        let mut items = Vec::new();
        for _ in 0..count {
            let number = self.below(27) as u16;
            items.push(self.value(number));
        }
        list(0xf13d, &items)
    }

    fn target(&mut self) -> Vec<u8> {
        if self.below(8) == 0 {
            return list(0xf13c, &[atom(0x2b01, &longs(&[1]))]);
        }
        let from = self.below(12);
        let parts = [
            self.below(9),
            if self.below(9) == 0 { 2 } else { 1 },
            0x801 + self.below(4),
            from,
            from + self.below(12),
        ];
        list(0xf13c, &[atom(0x2afb, &longs(&parts))])
    }

    fn condition(&mut self) -> Vec<u8> {
        let of = self.below(4);
        let delay = [0, 500, u32::MAX, 1_250][self.below(4) as usize];
        // A step can only wait for the first ones, which are always there.
        let head = atom(
            0xf128,
            &longs(&[of, self.below(13), 1 + self.below(2), delay]),
        );
        let target = self.target();
        list_of(0xf125, 1 + self.below(5) as u16, &[head, target])
    }

    fn behavior(&mut self) -> Vec<u8> {
        let kind = 0xf12b + self.below(8) as u16;
        let mut head = longs(&[self.below(64), self.below(64)]);
        for _ in 0..12 {
            let whole = self.below(4);
            head.extend(if (0xf12e..=0xf130).contains(&kind) {
                let value = self.fraction();
                // PowerPoint doesn't open files with angles that need more than 32 bits. Rust writes them.
                let is_angle = kind == 0xf12f && value.abs() > 30_000.0;
                if is_angle { 45.0 } else { value }.to_le_bytes()
            } else {
                whole.to_le_bytes()
            });
        }
        let names: Vec<Vec<u8>> = (0..self.below(3))
            .map(|n| {
                let mut data = vec![3];
                data.extend(wide(["ppt_x", "fillcolor"][n as usize]));
                data.extend([0, 0]);
                atom_of(0xf142, 0, &data)
            })
            .collect();
        let common = list(
            0xf12a,
            &[
                atom(0xf133, &longs(&[self.below(8), self.below(2), 0, 0])),
                list_of(0xf13e, 1, &names),
                self.settings(),
                self.target(),
            ],
        );
        let mut points = Vec::new();
        for i in 0..self.below(4) {
            points.push(atom(0xf143, &longs(&[i * 400])));
            points.push(self.value(0));
            points.push(self.value(1));
        }
        let mut items = vec![atom(kind + 9, &head), list(0xf13f, &points), common];
        for number in 1..4 {
            let value = self.value(number);
            // How much of an effect is shown has to be a fraction. Rust writes other values too.
            items.push(if kind == 0xf12d && number == 2 {
                let mut data = vec![2];
                data.extend(0.25_f32.to_le_bytes());
                atom_of(0xf142, number, &data)
            } else {
                value
            });
        }
        list(kind, &items)
    }

    fn step(&mut self, depth: u32) -> Vec<u8> {
        let kind = if depth < 3 {
            self.below(2)
        } else {
            [3, 3, 3, 4][self.below(4) as usize]
        };
        let length = [0, 500, u32::MAX][self.below(3) as usize];
        let head = longs(&[
            0,
            self.below(5),
            kind,
            self.below(5),
            0,
            0,
            length,
            8 | self.below(32),
        ]);
        let mut items = vec![atom(0xf127, &head), self.settings()];
        for _ in 0..self.below(3) {
            items.push(self.condition());
        }
        for number in 0..self.below(7) {
            let mut value = self.fraction();
            // Blood leaves out a speed that is rounded to nothing.
            if number == 2 && value == 1e-7 {
                value = 0.5;
            }
            let mut data = longs(&[number]);
            data.extend(value.to_le_bytes());
            items.push(atom(0xf129, &data));
        }
        if self.below(3) == 0 {
            let parts = [
                self.below(100),
                self.below(4),
                self.below(2),
                self.below(2),
                self.below(16),
            ];
            items.push(atom(0xf140, &longs(&parts)));
        }
        items.push(atom(
            0xf141,
            &longs(&[1, 1, self.below(2), 0, self.below(8)]),
        ));
        if depth < 3 {
            for _ in 0..1 + self.below(3) {
                items.push(self.step(depth + 1));
            }
        } else if kind == 4 {
            items.push(self.target());
        } else {
            items.push(self.behavior());
        }
        if self.below(5) == 0 {
            let head = atom(0xf127, &longs(&[0, 0, 4, 0, 0, 0, 0, 8]));
            items.push(list_of(0xf145, 1, &[head, self.settings(), self.target()]));
        }
        list_of(0xf144, 1, &items)
    }
}

/// Trees of time steps with settings of every kind.
fn every_step() -> File {
    let mut chance = Chance(20_260_725);
    let slides = (0..14)
        .map(|i| {
            let shapes = many(4, |shape, _| {
                shape.says(text(4, "One\rand two\rthree", &[]))
            });
            let head = atom(0xf127, &longs(&[0, 3, 0, 0, 0, 0, u32::MAX, 0x1a]));
            let mut items = vec![head];
            items.extend((0..3).map(|_| chance.step(1)));
            let builds: Vec<Vec<u8>> = (0..4)
                .map(|n| {
                    let mut how = longs(&[chance.below(4), chance.below(12)]);
                    how.extend((0..4).map(|_| chance.below(2) as u8));
                    how.extend(longs(&[250]));
                    let head = longs(&[1, chance.below(2), 0x801 + n, 0x101]);
                    list(0x2b08, &[atom(0x2b03, &head), atom(0x2b09, &how)])
                })
                .collect();
            let steps = [list_of(0xf144, 1, &items), list(0x2b02, &builds)];
            page(256 + i, &shapes, vec![extension("___PPT10", &steps)])
        })
        .collect();
    let mut made = file(slides);
    made.extra = vec![sounds()];
    made
}

/// Boxes of text with every setting of the box, of paragraphs and of letters.
fn every_text() -> File {
    let boxes = many(60, |mut shape, i| {
        shape.kind = 202;
        shape
            .with(&[
                (0x81, i * 1_000),
                (0x82, i * 900),
                (0x83, i * 800),
                (0x84, i * 700),
                (0x85, i % 5),
                (0x87, i % 10),
                (0x88, i % 6),
                (0x8a, i % 4),
                (
                    0xbf,
                    [0x1_0001, 0x2_0002, 0x4_0004, 0x8_0008][i as usize % 4],
                ),
            ])
            .says(text(4, &format!("Box {i}\u{b}and more"), &[]))
    });
    let paragraphs = many(80, |mut shape, i| {
        shape.kind = 202;
        shape.says(text(4, "Some\twords", &every_mark(i, 11)))
    });
    let mut fields = text(
        4,
        "* * * * * *\rBetween & <after> \"quotes\" \u{1f600}",
        &[],
    );
    for (i, kind) in [4056_u16, 4087, 4088, 4089, 4090].iter().enumerate() {
        let mut data = longs(&[i as u32 * 2]);
        data.extend([i as u8, 0, 0, 0]);
        fields.push(atom(*kind, &data));
    }
    let fields = Shape::new(202, 0x801, [100, 100, 3_000, 700]).says(fields);
    let art = many(60, |mut shape, i| {
        shape.kind = 136 + (i % 40) as u16;
        shape
            .with(&[
                (0x181, 0x800_0004),
                (0xc3, (20 + i) << 16),
                (0xff, 0x20_0000 * (i % 2) + 0x20 * (i % 2)),
            ])
            .with_list(0xc0, wide(&format!("Sale {i}\0")))
            .with_list(0xc5, wide("Georgia\0"))
    });
    file(vec![
        page(256, &boxes, Vec::new()),
        page(257, &paragraphs, Vec::new()),
        page(258, &[fields.write()], Vec::new()),
        page(259, &art, Vec::new()),
    ])
}

/// Each older effect with each of its directions, one after the other, and transitions of every kind.
fn every_effect() -> File {
    let mut shapes = Vec::new();
    for i in 0..600_u32 {
        let (effect, turn) = (
            (i / 30) as u8 + if i >= 450 { 11 } else { 0 },
            (i % 30) as u8,
        );
        if effect != 12 && turn > 9 {
            continue;
        }
        let mut data = longs(&[0xfe00_80ff, (0x4 * (i % 3)) | (0x40 * (i % 2)), 0, i * 10]);
        data.extend(shorts(&[i as i16 % 50, 1]));
        data.extend([1, effect, turn, (i % 4) as u8, (i % 3) as u8, 0, 0, 0]);
        let shape = Shape::new(1, 0x900 + i, [100, 100, 700, 700])
            .holds(list(4116, &[atom(4081, &data)]))
            .says(text(4, "Moves", &[]));
        shapes.push(shape.write());
    }
    let mut slides = vec![page(256, &shapes, Vec::new())];
    for i in 0..60_u32 {
        let mut data = longs(&[i * 100, 0]);
        data.extend([(i % 9) as u8, (i % 30) as u8]);
        data.extend((if i % 2 == 0 { 0x401_u16 } else { 0x100 }).to_le_bytes());
        data.extend([(i % 4) as u8, 0, 0, 0]);
        slides.push(page(300 + i, &[], vec![atom(1017, &data)]));
    }
    file(slides)
}

#[test]
fn older_presentations_become_the_same_decks() {
    let made = [
        ("every_shape", every_shape()),
        ("every_look", every_look()),
        ("every_path", every_path()),
        ("every_text", every_text()),
        ("every_effect", every_effect()),
        ("every_list", every_list()),
        ("every_link", every_link()),
        ("every_object", every_object()),
        ("every_layout", every_layout()),
        ("every_step", every_step()),
    ];
    for (name, file) in &made {
        expect(AREA, &format!("source/{name}.ppt"), with_own_info(file));
    }
    let folder = fixtures().join("interop").join(AREA).join("source");
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .expect("the older files")
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    let mut results = Results::default();
    for name in &names {
        let path = format!("interop/{AREA}/source/{name}");
        results.add(&path, &std::fs::read(folder.join(name)).unwrap());
    }
    for name in ["deck.ppt", "macros.ppt"] {
        results.add(name, &std::fs::read(fixtures().join(name)).unwrap());
    }
    expect_json(AREA, "decks.json", &results.write());
}

#[test]
#[ignore = "writes what Rust makes of every file in the folder OLDER_FILES"]
fn describes_a_folder() {
    let folder = PathBuf::from(std::env::var_os("OLDER_FILES").expect("a folder"));
    let mut names: Vec<PathBuf> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "ppt"))
        .collect();
    names.sort();
    for path in names {
        let mut out = String::new();
        match converted(&std::fs::read(&path).unwrap()) {
            Err(problem) => out = format!("problem: {problem}\n"),
            Ok((notes, parts)) => {
                notes
                    .iter()
                    .for_each(|n| out.push_str(&format!("note: {n}\n")));
                for (name, text) in parts {
                    out.push_str(&format!("== {name}\n{text}\n"));
                }
            }
        }
        std::fs::write(path.with_extension("rust"), out).unwrap();
    }
}
