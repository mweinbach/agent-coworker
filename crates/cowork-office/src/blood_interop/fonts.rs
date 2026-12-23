//! Fixtures for `blood/drawing_fonts` and `blood/system_fonts`.

use fontdb::{Database, FaceInfo, ID, Source, Stretch, Style, Weight};
use serde_json::{Value, json};
use skrifa::GlyphId;
use skrifa::font::glyph::outline::{DrawOptions, PathSink};

use super::expect_json;
use crate::render::fonts::FontBook;

/// An outline as text, with every number in half units, as those are what whole points give.
#[derive(Default)]
struct Text(String);

impl Text {
    fn add(&mut self, step: char, numbers: &[f32]) {
        self.0.push(step);
        for n in numbers {
            self.0.push_str(&format!("{} ", (n * 2.0).round() as i64));
        }
    }
}

impl PathSink for Text {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add('M', &[x, y]);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.add('L', &[x, y]);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.add('Q', &[cx, cy, x, y]);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.add('C', &[ax, ay, bx, by, x, y]);
    }
    fn close(&mut self) {
        self.0.push('Z');
    }
}

/// None when the glyph is missing or damaged.
fn outline(font: &skrifa::Font, glyph: u32) -> Option<String> {
    let mut text = Text::default();
    font.outline_glyphs()
        .get(GlyphId::new(glyph))?
        .draw(
            &DrawOptions::default(),
            skrifa::DrawMemory::Scratch,
            &mut text,
        )
        .ok()?;
    Some(text.0)
}

/// FNV-1a, as a fixture shouldn't hold every outline.
fn hash(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// What both versions say about a font. `glyphs` are those to compare.
fn describe(font: &skrifa::Font, glyphs: &[u32], whole: bool) -> Value {
    let widths = font.glyph_metrics();
    let advances: Vec<f32> = glyphs
        .iter()
        .map(|g| widths.h_advance(GlyphId::new(*g)))
        .collect();
    let outlines: Vec<Value> = glyphs
        .iter()
        .map(|g| match outline(font, *g) {
            Some(text) if whole => json!(text),
            Some(text) => json!(hash(&text)),
            None => Value::Null,
        })
        .collect();
    json!({
        "unitsPerEm": font.units_per_em(),
        "glyphs": font.num_glyphs(),
        "advances": advances,
        "outlines": outlines,
    })
}

/// Every character with its glyph, in one line for each run of characters.
fn characters(font: &skrifa::Font) -> Vec<String> {
    let map = font.charmap();
    let mut runs: Vec<String> = Vec::new();
    let mut last = u32::MAX - 1;
    for c in (0..0x11_0000).filter_map(char::from_u32) {
        let Some(glyph) = map.map_unicode(c).filter(|g| g.to_u32() != 0) else {
            continue;
        };
        if u32::from(c) == last + 1 {
            let run = runs.last_mut().expect("a run");
            run.push_str(&format!(" {}", glyph.to_u32()));
        } else {
            runs.push(format!("{} {}", u32::from(c), glyph.to_u32()));
        }
        last = u32::from(c);
    }
    runs
}

#[test]
fn bundled_fonts() {
    let book = FontBook::bundled_only();
    for (name, bold, italic) in [
        ("regular", false, false),
        ("bold", true, false),
        ("italic", false, true),
        ("bold-italic", true, true),
    ] {
        let face = book.face("Noto Sans", bold, italic);
        let all: Vec<u32> = (0..face.font.num_glyphs() + 2).collect();
        let mut made = describe(&face.font, &all, false);
        made["characters"] = json!(characters(&face.font));
        made["sample"] = json!(outline(
            &face.font,
            face.font
                .charmap()
                .map_unicode('\u{e4}')
                .map_or(0, |g| g.to_u32())
        ));
        let mut text = serde_json::to_string(&made).expect("JSON");
        text.push('\n');
        super::expect("fonts", &format!("{name}.json"), text);
    }
}

#[test]
fn bundled_faces() {
    let book = FontBook::bundled_only();
    let made: Vec<Value> = [
        "Noto Sans",
        " noto sans ",
        "Calibri",
        "Aptos Narrow",
        "Times New Roman",
        "Whatever Mono",
        "",
    ]
    .into_iter()
    .flat_map(|family| {
        [(false, false), (true, false), (false, true), (true, true)]
            .map(|(bold, italic)| (family, bold, italic))
    })
    .map(|(family, bold, italic)| {
        let face = book.face(family, bold, italic);
        let lines = face.line_metrics();
        json!({
            "asked": family, "bold": bold, "italic": italic,
            "family": face.family, "xScale": face.x_scale, "unitsPerEm": face.units_per_em(),
            "fakeBold": face.fake_bold, "fakeItalic": face.fake_italic,
            "lines": [lines.ascent, lines.descent, lines.line_gap],
            "a": face.font.glyph_metrics().h_advance(face.font.charmap().map_unicode('a').expect("a")),
        })
    })
    .collect();
    expect_json("fonts", "faces.json", &made);
}

/// Which of some installed fonts is the best, for many sets of them.
#[test]
fn choices() {
    let mut seed: u32 = 7;
    let mut next = |below: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 16) % below
    };
    let styles = [Style::Normal, Style::Italic, Style::Oblique];
    let stretches = [
        Stretch::UltraCondensed,
        Stretch::ExtraCondensed,
        Stretch::Condensed,
        Stretch::SemiCondensed,
        Stretch::Normal,
        Stretch::SemiExpanded,
        Stretch::Expanded,
        Stretch::ExtraExpanded,
        Stretch::UltraExpanded,
    ];
    let mut made = Vec::new();
    for _ in 0..300 {
        let mut db = Database::new();
        let mut fonts = Vec::new();
        for _ in 0..1 + next(7) {
            let weight = [100, 200, 300, 350, 400, 450, 500, 600, 700, 800, 900][next(11) as usize];
            let style = next(3);
            // Most fonts have the normal width.
            let width = if next(2) == 0 { 5 } else { 1 + next(9) };
            fonts.push(json!([weight, style, width]));
            db.push_face_info(FaceInfo {
                id: ID::dummy(),
                source: Source::File("none.ttf".into()),
                index: 0,
                families: vec![("Any".into(), fontdb::Language::English_UnitedStates)],
                post_script_name: "Any".into(),
                style: styles[style as usize],
                weight: Weight(weight),
                stretch: stretches[width as usize - 1],
                monospaced: false,
            });
        }
        let ids: Vec<ID> = db.faces().map(|f| f.id).collect();
        let picked: Vec<Option<usize>> = [(400, false), (700, false), (400, true), (700, true)]
            .map(|(weight, italic)| {
                let id = db.query(&fontdb::Query {
                    families: &[fontdb::Family::Name("Any")],
                    weight: Weight(weight),
                    stretch: Stretch::Normal,
                    style: if italic { Style::Italic } else { Style::Normal },
                })?;
                ids.iter().position(|i| *i == id)
            })
            .into();
        made.push(json!({ "fonts": fonts, "picked": picked }));
    }
    let mut text = serde_json::to_string(&made).expect("JSON");
    text.push('\n');
    super::expect("fonts", "choices.json", text);
}

/// Fonts made here, for what the bundled ones don't have, as those of others can't be in the repository.
mod small {
    pub(super) fn w(numbers: &[i32]) -> Vec<u8> {
        numbers
            .iter()
            .flat_map(|n| (*n as u16).to_be_bytes())
            .collect()
    }

    pub(super) fn l(numbers: &[u32]) -> Vec<u8> {
        numbers.iter().flat_map(|n| n.to_be_bytes()).collect()
    }

    pub(super) type Tables = Vec<(&'static [u8; 4], Vec<u8>)>;

    pub(super) fn file(kind: u32, tables: &Tables) -> Vec<u8> {
        let mut tables = tables.clone();
        tables.sort();
        let mut head = l(&[kind]);
        head.extend(w(&[tables.len() as i32, 0, 0, 0]));
        let mut data = Vec::new();
        for (tag, table) in &tables {
            head.extend(*tag);
            let at = 12 + tables.len() * 16 + data.len();
            head.extend(l(&[0, at as u32, table.len() as u32]));
            data.extend(table);
            data.resize(data.len().next_multiple_of(4), 0);
        }
        head.extend(data);
        head
    }

    /// The tables that every font has, with widths of 500, 510 and so on for all glyphs but the last two.
    pub(super) fn base(glyphs: i32) -> Tables {
        let mut head = vec![0; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[50..52].copy_from_slice(&1u16.to_be_bytes());
        let mut maxp = l(&[0x10000]);
        maxp.extend(w(&[glyphs]));
        maxp.resize(32, 0);
        let mut hhea = w(&[1, 0, 800, -200, 90]);
        hhea.resize(34, 0);
        let own = (glyphs - 2).max(1);
        hhea.extend(w(&[own]));
        let mut hmtx = Vec::new();
        for i in 0..own {
            hmtx.extend(w(&[500 + i * 10, i]));
        }
        hmtx.extend(w(&vec![7; (glyphs - own) as usize]));
        vec![
            (b"head", head),
            (b"maxp", maxp),
            (b"hhea", hhea),
            (b"hmtx", hmtx),
        ]
    }

    pub(super) fn cmap(subtables: &[(i32, i32, Vec<u8>)]) -> (&'static [u8; 4], Vec<u8>) {
        let mut head = w(&[0, subtables.len() as i32]);
        let mut data: Vec<u8> = Vec::new();
        for (platform, encoding, table) in subtables {
            head.extend(w(&[*platform, *encoding]));
            head.extend(l(&[(4 + subtables.len() * 8 + data.len()) as u32]));
            data.extend(table);
        }
        head.extend(data);
        (b"cmap", head)
    }

    /// Characters from `first` on, for the glyphs from 1 on.
    pub(super) fn cmap4(first: i32, count: i32) -> Vec<u8> {
        let mut t = w(&[4, 48, 0, 6, 0, 0, 0]);
        // One segment by adding, one with a list, and the end.
        t.extend(w(&[first + 1, first + count - 1, 0xffff, 0]));
        t.extend(w(&[first, first + 2, 0xffff]));
        t.extend(w(&[1 - first, 1, 1]));
        t.extend(w(&[0, 4, 0]));
        t.extend((2..count).flat_map(|i| w(&[if i == 4 { 0 } else { i }])));
        let len = (t.len() as u16).to_be_bytes();
        t[2..4].copy_from_slice(&len);
        t
    }

    pub(super) fn glyf(glyphs: &[Vec<u8>]) -> Tables {
        let (mut data, mut loca) = (Vec::new(), l(&[0]));
        for g in glyphs {
            data.extend(g);
            data.resize(data.len().next_multiple_of(4), 0);
            loca.extend(l(&[data.len() as u32]));
        }
        vec![(b"glyf", data), (b"loca", loca)]
    }

    /// A glyph with one contour of points (on the curve, x, y).
    pub(super) fn contour(points: &[(bool, i32, i32)]) -> Vec<u8> {
        let mut g = w(&[1, 0, 0, 0, 0, points.len() as i32 - 1, 0]);
        g.extend(points.iter().map(|p| u8::from(p.0)));
        for axis in [|p: &(bool, i32, i32)| p.1, |p: &(bool, i32, i32)| p.2] {
            let mut last = 0;
            for p in points {
                g.extend(w(&[axis(p) - last]));
                last = axis(p);
            }
        }
        g
    }

    pub(super) fn composite(parts: &[&[i32]]) -> Vec<u8> {
        let mut g = w(&[-1, 0, 0, 0, 0]);
        for p in parts {
            g.extend(w(p));
        }
        g
    }

    /// A list of the format of PostScript, with a count of four bytes in the second version.
    pub(super) fn index(items: &[Vec<u8>], two: bool) -> Vec<u8> {
        let mut out = if two {
            l(&[items.len() as u32])
        } else {
            w(&[items.len() as i32])
        };
        if items.is_empty() {
            return out;
        }
        out.push(2);
        let mut at = 1;
        out.extend(w(&[at]));
        for i in items {
            at += i.len() as i32;
            out.extend(w(&[at]));
        }
        out.extend(items.concat());
        out
    }

    /// A program of a glyph: numbers, and operators as names.
    pub(super) fn program(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for word in text.split_whitespace() {
            let op: &[u8] = match word {
                "hstem" => &[1],
                "vstem" => &[3],
                "vmoveto" => &[4],
                "rlineto" => &[5],
                "hlineto" => &[6],
                "vlineto" => &[7],
                "rrcurveto" => &[8],
                "callsubr" => &[10],
                "return" => &[11],
                "endchar" => &[14],
                "vsindex" => &[15],
                "blend" => &[16],
                "hstemhm" => &[18],
                "hintmask" => &[19],
                "cntrmask" => &[20],
                "rmoveto" => &[21],
                "hmoveto" => &[22],
                "vstemhm" => &[23],
                "rcurveline" => &[24],
                "rlinecurve" => &[25],
                "vvcurveto" => &[26],
                "hhcurveto" => &[27],
                "callgsubr" => &[29],
                "vhcurveto" => &[30],
                "hvcurveto" => &[31],
                "div" => &[12, 12],
                "add" => &[12, 10],
                "neg" => &[12, 14],
                "exch" => &[12, 28],
                "hflex" => &[12, 34],
                "flex" => &[12, 35],
                "hflex1" => &[12, 36],
                "flex1" => &[12, 37],
                _ => {
                    if let Some(hex) = word.strip_prefix('#') {
                        out.push(u8::from_str_radix(hex, 16).expect("hex"));
                    } else if word.contains('.') {
                        let n: f64 = word.parse().expect("a number");
                        out.push(255);
                        out.extend(((n * 65536.0) as i32).to_be_bytes());
                    } else {
                        number(&mut out, word.parse().expect("a number"));
                    }
                    continue;
                }
            };
            out.extend(op);
        }
        out
    }

    fn number(out: &mut Vec<u8>, n: i32) {
        match n {
            -107..=107 => out.push((n + 139) as u8),
            108..=1131 => out.extend([((n - 108) / 256 + 247) as u8, ((n - 108) % 256) as u8]),
            -1131..=-108 => out.extend([((-n - 108) / 256 + 251) as u8, ((-n - 108) % 256) as u8]),
            _ => {
                out.push(28);
                out.extend(w(&[n]));
            }
        }
    }

    /// An entry of a dictionary, whose numbers always take five bytes.
    fn entry(numbers: &[usize], op: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for n in numbers {
            out.push(29);
            out.extend(l(&[*n as u32]));
        }
        out.extend(op);
        out
    }

    pub(super) fn cff(glyphs: &[&str], names: &[i32], subrs: &[&str], globals: &[&str]) -> Vec<u8> {
        let programs =
            |all: &[&str]| index(&all.iter().map(|t| program(t)).collect::<Vec<_>>(), false);
        let mut out = vec![1, 0, 4, 2];
        out.extend(index(&[b"T".to_vec()], false));
        let mut rest = index(&[], false);
        rest.extend(programs(globals));
        let start = out.len() + 7 + 5 * 4 + 3 + rest.len();
        let mut charset = vec![0];
        charset.extend(w(names));
        let chars = programs(glyphs);
        let private = entry(&[6], &[19]);
        let top = [
            entry(&[start], &[15]),
            entry(&[start + charset.len()], &[17]),
            entry(&[private.len(), start + charset.len() + chars.len()], &[18]),
        ]
        .concat();
        let top = index(&[top], false);
        assert_eq!(out.len() + top.len() + rest.len(), start);
        out.extend(top);
        out.extend(rest);
        out.extend(charset);
        out.extend(chars);
        out.extend(private);
        out.extend(programs(subrs));
        out
    }

    /// One axis from 100 over 400 to 900, and a bend in it.
    pub(super) fn axes() -> Tables {
        let mut fvar = w(&[1, 0, 16, 2, 1, 20, 0, 8]);
        fvar.extend(b"wght");
        fvar.extend(l(&[100 << 16, 400 << 16, 900 << 16]));
        fvar.extend(w(&[0, 256]));
        let mut avar = w(&[1, 0, 0, 1, 4]);
        avar.extend(w(&[-0x4000, -0x4000, 0, 0, 0x2000, 0x1000, 0x4000, 0x4000]));
        vec![(b"fvar", fvar), (b"avar", avar)]
    }

    /// Changes for two regions: the lighter half, and the bolder one.
    pub(super) fn changes(rows: &[[i32; 2]]) -> Vec<u8> {
        let mut out = w(&[1]);
        out.extend(l(&[12]));
        out.extend(w(&[1]));
        out.extend(l(&[28]));
        out.extend(w(&[1, 2, -0x4000, -0x4000, 0, 0, 0x4000, 0x4000]));
        out.extend(w(&[
            rows.len() as i32,
            if rows.is_empty() { 0 } else { 1 },
            2,
            0,
            1,
        ]));
        for [a, b] in rows {
            out.extend(w(&[*a]));
            out.push(*b as i8 as u8);
        }
        out
    }

    pub(super) fn cff2(glyphs: &[&str]) -> Vec<u8> {
        let mut store = changes(&[]);
        let mut sized = w(&[store.len() as i32]);
        sized.append(&mut store);
        let chars = index(&glyphs.iter().map(|t| program(t)).collect::<Vec<_>>(), true);
        let start = 5 + 6 + 6 + 7 + 4;
        let fonts_at = start + sized.len() + chars.len();
        // A dictionary of a font without anything private.
        let fonts = index(&[entry(&[0, 0], &[18])], true);
        let top = [
            entry(&[start + sized.len()], &[17]),
            entry(&[start], &[24]),
            entry(&[fonts_at], &[12, 36]),
        ]
        .concat();
        let mut out = vec![2, 0, 5];
        out.extend(w(&[top.len() as i32]));
        out.extend(top);
        out.extend(l(&[0]));
        assert_eq!(out.len(), start);
        out.extend(sized);
        out.extend(chars);
        out.extend(fonts);
        out
    }

    pub(super) fn hvar(rows: &[[i32; 2]]) -> Vec<u8> {
        let mut out = l(&[0x10000, 20, 0, 0, 0]);
        out.extend(changes(rows));
        out
    }

    /// Changes of glyphs, each with its data as it is in the file.
    pub(super) fn gvar(glyphs: &[Vec<u8>]) -> Vec<u8> {
        let mut out = w(&[1, 0, 1, 1]);
        let offsets = 20 + (glyphs.len() + 1) * 4;
        out.extend(l(&[offsets as u32]));
        out.extend(w(&[glyphs.len() as i32, 1]));
        out.extend(l(&[offsets as u32 + 2]));
        let mut at = 0;
        out.extend(l(&[0]));
        for g in glyphs {
            at += g.len() as u32;
            out.extend(l(&[at]));
        }
        // The shared place: the boldest.
        out.extend(w(&[0x4000]));
        out.extend(glyphs.concat());
        out
    }

    /// The start of a PNG file, which has its size.
    pub(super) fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        out.extend(l(&[width, height]));
        out.extend([8, 6, 0, 0, 0, 1, 2, 3, 4]);
        out
    }

    pub(super) fn sbix(strikes: &[(i32, Vec<Vec<u8>>)]) -> Vec<u8> {
        let mut out = w(&[1, 1]);
        out.extend(l(&[strikes.len() as u32]));
        let mut data = Vec::new();
        for (ppem, glyphs) in strikes {
            out.extend(l(&[(8 + strikes.len() * 4 + data.len()) as u32]));
            data.extend(w(&[*ppem, 72]));
            let mut at = 4 + (glyphs.len() as u32 + 1) * 4;
            data.extend(l(&[at]));
            for g in glyphs {
                at += g.len() as u32;
                data.extend(l(&[at]));
            }
            data.extend(glyphs.concat());
        }
        out.extend(data);
        out
    }

    pub(super) fn sbix_glyph(x: i32, y: i32, kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [w(&[x, y]), kind.to_vec(), data.to_vec()].concat()
    }

    /// Pictures of one size. Each list has its first and last glyph and its data, whose start is in `CBDT`.
    pub(super) fn cbdt(depth: u8, lists: &[(i32, i32, Vec<u8>)], pictures: &[u8]) -> Tables {
        let mut list = w(&[3, 0]);
        list.extend(l(&[1, 56, 0, lists.len() as u32, 0]));
        list.extend([0; 24]);
        list.extend(w(&[0, 100]));
        list.extend([100, 100, depth, 1]);
        let mut at = lists.len() as u32 * 8;
        for (first, last, data) in lists {
            list.extend(w(&[*first, *last]));
            list.extend(l(&[at]));
            at += data.len() as u32;
        }
        for (_, _, data) in lists {
            list.extend(data);
        }
        let mut data = w(&[3, 0]);
        data.extend(pictures);
        vec![(b"CBLC", list), (b"CBDT", data)]
    }
}

fn small_fonts() -> Vec<(&'static str, Vec<u8>)> {
    use small::*;
    let square = contour(&[
        (true, 0, 0),
        (true, 400, 0),
        (true, 400, 600),
        (true, 0, 600),
    ]);
    let round = contour(&[
        (false, 0, 0),
        (false, 300, 0),
        (true, 300, 300),
        (false, 0, 301),
    ]);
    let off = contour(&[
        (false, 0, 0),
        (false, 301, 0),
        (false, 301, 301),
        (false, 0, 301),
    ]);
    let truetype = |more: Tables| {
        let glyphs = [
            square.clone(),
            round.clone(),
            off.clone(),
            Vec::new(),
            // Moved, and half as big.
            composite(&[&[0x0023, 0, 100, 50], &[0x000b, 1, -20, 30, 0x2000]]),
            // Turned, with a composite in it.
            composite(&[&[0x0083, 4, 10, 20, 0, 0x4000, -0x4000, 0]]),
            // Itself.
            composite(&[&[0x0003, 6, 0, 0]]),
            // Points that meet, and different scales for x and y.
            composite(&[&[0x0021, 0, 0, 0], &[0x0041, 1, 2, 2, 0x4000, 0x2000]]),
            // A glyph that isn't there.
            composite(&[&[0x0003, 99, 0, 0]]),
        ];
        let mut t = base(9);
        t.extend(glyf(&glyphs));
        t.extend(more);
        file(0x10000, &t)
    };
    let mut all = vec![("composites", truetype(vec![]))];

    let mut bytes = w(&[0, 262, 0]);
    bytes.extend((0..=255u8).map(|c| {
        if (65..70).contains(&c) || c == 0x8a {
            1 + c % 7
        } else {
            0
        }
    }));
    let mut trimmed = w(&[6, 20, 0, 0x3b1, 5]);
    trimmed.extend(w(&[1, 2, 0, 4, 5]));
    let mut wide = w(&[10, 0]);
    wide.extend(l(&[26, 0, 0x1f600, 3]));
    wide.extend(w(&[1, 0, 3]));
    let groups = |format: i32| {
        let mut t = w(&[format, 0]);
        t.extend(l(&[40, 0, 2, 0x41, 0x43, 1, 0x1f600, 0x1f603, 4]));
        t
    };
    let mut selectors = w(&[14]);
    selectors.extend(l(&[21 + 11, 2]));
    selectors.extend([0, 0xfe, 0x0f]);
    selectors.extend(l(&[32, 40]));
    selectors.extend([0x0e, 0x01, 0x00]);
    selectors.extend(l(&[0, 40]));
    selectors.extend(l(&[1]));
    selectors.extend([0, 0, 0x41, 1]);
    selectors.extend(l(&[2]));
    selectors.extend([0, 0, 0x43, 0, 7, 0, 0x26, 0x3a, 0, 6]);
    for (name, tables) in [
        ("characters 0", vec![(1, 0, bytes.clone())]),
        ("characters 4", vec![(3, 1, cmap4(0x41, 7)), (1, 0, bytes)]),
        ("characters 6", vec![(0, 3, trimmed)]),
        ("characters 10", vec![(3, 10, wide)]),
        (
            "characters 12",
            vec![(3, 1, cmap4(0x61, 7)), (3, 10, groups(12))],
        ),
        ("characters 13", vec![(0, 6, groups(13))]),
        (
            "characters 14",
            vec![(0, 5, selectors), (3, 1, cmap4(0x41, 7))],
        ),
        ("symbols", vec![(3, 0, cmap4(0xf041, 7))]),
    ] {
        all.push((name, truetype(vec![cmap(&tables)])));
    }

    let glyphs = [
        "endchar",
        "20 10 20 hstem 100 200 rmoveto 300 hlineto -107 callsubr endchar",
        "50 60 rmoveto 10.5 20.25 30 40 50.75 60 rrcurveto -107 callgsubr endchar",
        // An accent on a letter.
        "50 100 65 194 endchar",
        "1 2 3 4 hstemhm 5 6 7 8 hintmask #f0 10 hmoveto 10 20 30 40 50 vhcurveto 1 2 3 4 5 6 7 8 9 hvcurveto \
         1 2 3 4 5 6 7 8 rcurveline 1 2 3 4 5 6 7 8 rlinecurve 9 1 2 3 4 vvcurveto 9 1 2 3 4 hhcurveto \
         10 20 30 40 50 60 70 80 90 11 12 13 50 flex 1 2 3 4 5 6 7 hflex 1 2 3 4 5 6 7 8 9 hflex1 \
         10 2 30 4 50 6 70 8 90 10 11 flex1 cntrmask #f0 5 vmoveto 1 2 3 4 5 6 7 hlineto 1 2 3 vlineto endchar",
        // Numbers that are worked out, as in old fonts.
        "100 3 div 200 rmoveto 7 8 add 9 neg rlineto 10 20 exch rlineto endchar",
        // A piece that calls itself.
        "0 0 rmoveto -106 callsubr endchar",
        // No end, and too little for a curve.
        "10 10 rmoveto 10 20 30 rrcurveto 5 5 rlineto",
    ];
    let subrs = ["0 400 rlineto return", "5 5 rlineto -106 callsubr return"];
    let globals = ["100 vlineto -50 hlineto"];
    let mut t = base(8);
    t.push((
        b"CFF ",
        cff(&glyphs, &[34, 125, 171, 5, 6, 7, 8], &subrs, &globals),
    ));
    all.push(("postscript", file(0x4f54_544f, &t)));

    let mut t = base(4);
    t.extend(axes());
    t.push((
        b"CFF2",
        cff2(&[
            "100 200 rmoveto 50 hlineto 50 vlineto",
            "100 200 -20 40 10 30 2 blend rmoveto 300 -50 80 1 blend hlineto 200 10 -20 1 blend vlineto",
            "0 vsindex 10 hmoveto 1 2 3 4 5 6 -1 1 -2 2 -3 3 -4 4 -5 5 -6 6 6 blend rrcurveto",
            "",
        ]),
    ));
    t.push((b"HVAR", hvar(&[[0, 0], [-100, 90], [5, -5], [300, 7]])));
    all.push(("postscript with weights", file(0x4f54_544f, &t)));

    // For the first glyph, all of its eight points in the boldest, and two of them in the lightest.
    let bytes = |all: &[i8]| all.iter().map(|b| *b as u8).collect::<Vec<u8>>();
    let square_changes = [
        w(&[2, 14, 16, 0x2000, 12, 0xa000, -0x4000]),
        bytes(&[0, 7, 0, 50, 60, 0, 0, 80, 0, 0, -125, 3, 10, 20, 0, 0]),
        bytes(&[2, 1, 0, 2, 1, -10, -40, 0x41]),
        w(&[30, -40]),
    ]
    .concat();
    // The places of both parts and the four points after them.
    let part_changes = [
        w(&[1, 8, 12, 0x2000]),
        bytes(&[0, 5, 10, 20, 0, 40, 0, 0, 1, 5, 6, -125]),
    ]
    .concat();
    let changes = gvar(&[
        square_changes,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        part_changes,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ]);
    let mut more = axes();
    more.push((b"gvar", changes));
    all.push(("weights", truetype(more)));

    let pictures = sbix(&[
        (
            50,
            vec![
                Vec::new(),
                sbix_glyph(1, 2, b"png ", &png(50, 40)),
                Vec::new(),
            ],
        ),
        (
            100,
            vec![
                sbix_glyph(3, -4, b"png ", &png(100, 90)),
                Vec::new(),
                sbix_glyph(9, 9, b"dupe", &[0, 0]),
            ],
        ),
    ]);
    let mut t = base(3);
    t.extend(glyf(&[square.clone(), Vec::new(), Vec::new()]));
    t.push((b"sbix", pictures));
    all.push(("pictures", file(0x10000, &t)));

    let one =
        |format: i32, image: i32, more: Vec<u8>| [w(&[format, image]), l(&[4]), more].concat();
    let sized = |w: u8, h: u8| [vec![h, w, 5, 90, 110], l(&[33]), png(w.into(), h.into())].concat();
    let pngs = [sized(100, 90), sized(80, 70), sized(60, 50)].concat();
    for (name, depth, lists, data) in [
        (
            "listed pictures 1",
            32,
            vec![(1, 3, one(1, 17, l(&[0, 42, 84, 126])))],
            pngs.clone(),
        ),
        (
            "listed pictures 3",
            32,
            vec![(1, 3, one(3, 17, w(&[0, 42, 84, 126])))],
            pngs.clone(),
        ),
        (
            "listed pictures 4",
            32,
            vec![(
                1,
                6,
                one(4, 17, [l(&[2]), w(&[2, 0, 5, 42, 0, 84])].concat()),
            )],
            pngs,
        ),
        (
            "listed pictures 5",
            32,
            vec![(
                1,
                9,
                one(
                    5,
                    19,
                    [
                        l(&[37]),
                        vec![20, 30, 1, 25, 40, 0, 0, 0],
                        l(&[2]),
                        w(&[3, 7]),
                    ]
                    .concat(),
                ),
            )],
            [l(&[33]), png(30, 20), l(&[33]), png(30, 20)].concat(),
        ),
        (
            "listed pixels",
            32,
            vec![(
                1,
                2,
                one(2, 1, [l(&[13]), vec![1, 2, 0, 1, 2, 0, 0, 0]].concat()),
            )],
            vec![
                1, 2, 3, 4, 5, 10, 20, 30, 255, 5, 6, 7, 128, 2, 1, 250, 9, 9, 0, 0, 0, 0, 100, 50,
                25, 200,
            ],
        ),
        (
            "black pictures",
            1,
            vec![(
                1,
                2,
                one(2, 1, [l(&[6]), vec![1, 2, 0, 1, 2, 0, 0, 0]].concat()),
            )],
            vec![1, 2, 3, 4, 5, 0xc0, 1, 2, 3, 4, 5, 0x40],
        ),
    ] {
        let mut t = base(10);
        t.extend(glyf(&vec![square.clone(); 10]));
        t.extend(cbdt(depth, &lists, &data));
        all.push((name, file(0x10000, &t)));
    }
    all
}

#[test]
fn small_fonts_are_read() {
    use skrifa::font::glyph::bitmap::Pixels;
    let mut made = Vec::new();
    for (name, bytes) in small_fonts() {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let font = skrifa::Font::new(bytes, 0).expect("a font");
        let glyphs: Vec<u32> = (0..font.num_glyphs() + 1).collect();
        let mut c = json!({
            "name": name, "font": hex, "plain": describe(&font, &glyphs, true),
            "characters": characters(&font),
        });
        let map = font.charmap();
        let variants: Vec<Value> = [
            (0x41, 0xfe0f),
            (0x42, 0xfe0f),
            (0x43, 0xfe0f),
            (0x43, 0xe0100),
            (0x263a, 0xfe0f),
            (0x43, 0xfe0e),
        ]
        .into_iter()
        .map(|(c, s): (u32, u32)| json!([c, s, map.map_unicode_variant(c, s).map(|g| g.to_u32())]))
        .collect();
        c["variants"] = json!(variants);
        if !font.axes().is_empty() {
            for weight in [100, 250, 650, 700, 900] {
                let font = font
                    .instance_builder()
                    .variations([("wght", weight as f32)])
                    .build();
                c[format!("weight {weight}")] = describe(&font, &glyphs, true);
            }
        }
        let strikes = font.bitmap_strikes();
        let pictures: Vec<Value> = glyphs
            .iter()
            .map(|g| {
                let Some(b) = strikes.select_bitmap(GlyphId::new(*g), None) else {
                    return Value::Null;
                };
                let e = b.extents();
                let (kind, len) = match b.pixels() {
                    Pixels::Png(bytes) => ("png", bytes.len()),
                    Pixels::Bgra(pixels) => ("pixels", (pixels.width() * pixels.height()) as usize),
                    Pixels::Mask(_) => return Value::Null,
                };
                json!([e.x_bearing, e.y_bearing, e.width, e.height, kind, len])
            })
            .collect();
        c["pictures"] = json!(pictures);
        made.push(c);
    }
    let mut text = serde_json::to_string(&made).expect("JSON");
    text.push('\n');
    super::expect("fonts", "small.json", text);
}

/// Writes what this version says about the fonts of this computer, for the Blood tests of the same name. Fonts of others
/// can't be in the repository, so the file goes to a temporary folder, and only when it's asked for. The Blood tests skip
/// it when it isn't there.
#[test]
fn installed_fonts() {
    let Some(folder) = std::env::var_os("COWORK_FONTS_OF_THIS_COMPUTER") else {
        return;
    };
    let folder = std::path::PathBuf::from(folder);
    let book = FontBook::shared();
    // The same fonts as in the book, which keeps its list to itself.
    let mut db = Database::new();
    db.load_system_fonts();
    let office = "/Applications/Microsoft Word.app/Contents/Resources/DFonts";
    if std::path::Path::new(office).is_dir() {
        db.load_fonts_dir(office);
    }
    let mut lines = String::new();
    let mut count = 0;
    for face in db.faces() {
        let Source::File(path) = &face.source else {
            continue;
        };
        let names: Vec<&str> = face.families.iter().map(|f| f.0.as_str()).collect();
        let mut made = json!({
            "path": path, "index": face.index, "families": names, "weight": face.weight.0,
            "style": format!("{:?}", face.style), "width": face.stretch.to_number(),
        });
        let data = std::fs::read(path).expect("the font");
        if let Some(font) = skrifa::Font::new(data, face.index) {
            let total = font.num_glyphs();
            let glyphs: Vec<u32> = (0..12).map(|i| (total / 12) * i + count % 7).collect();
            made["font"] = describe(&font, &glyphs, true);
            made["sample"] = json!(glyphs);
            let map = font.charmap();
            made["characters"] = json!(
                [
                    0x20, 0x41, 0xe9, 0xf0, 0x3b1, 0x430, 0x5d0, 0x627, 0x915, 0x3042, 0x4e2d,
                    0xac00, 0x2713, 0x1f600
                ]
                .map(|c| map
                    .map_unicode(char::from_u32(c).expect("a character"))
                    .map_or(0, |g| g.to_u32()))
            );
            if font
                .axes()
                .iter()
                .any(|a| a.tag() == skrifa::Tag::new(b"wght"))
            {
                let bold = font
                    .instance_builder()
                    .variations([("wght", 700.0)])
                    .build();
                made["bold"] = describe(&bold, &glyphs, true);
            }
            let strikes = font.bitmap_strikes();
            if !strikes.is_empty() {
                let places: Vec<Value> = glyphs
                    .iter()
                    .map(|g| {
                        strikes
                            .select_bitmap(GlyphId::new(*g), None)
                            .map_or(Value::Null, |b| {
                                let e = b.extents();
                                json!([e.x_bearing, e.y_bearing, e.width, e.height])
                            })
                    })
                    .collect();
                made["pictures"] = json!(places);
            }
        }
        count += 1;
        lines.push_str(&serde_json::to_string(&made).expect("JSON"));
        lines.push('\n');
    }
    std::fs::write(folder.join("fonts.jsonl"), lines).expect("write the fonts");
    let mut faces = Vec::new();
    for family in [
        "Calibri",
        "Aptos",
        "Cambria",
        "Arial",
        "Helvetica Neue",
        "Times New Roman",
        "Consolas",
        "Segoe UI",
        "Wingdings",
        "Garamond",
        "Unknown",
        "Some Serif",
        "Menlo",
        "Courier New",
    ] {
        for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
            let face = book.face(family, bold, italic);
            let lines = face.line_metrics();
            faces.push(json!({
                "asked": family, "bold": bold, "italic": italic, "family": face.family,
                "xScale": face.x_scale, "fakeBold": face.fake_bold, "fakeItalic": face.fake_italic,
                "lines": [lines.ascent, lines.descent, lines.line_gap],
            }));
        }
    }
    for c in "aéжאع中あ가😀✓☃अก\u{10ffff}𒀀ꙮ⌘".chars() {
        for bold in [false, true] {
            let face = book.fallback(c, bold, false);
            faces.push(json!({
                "character": u32::from(c), "bold": bold,
                "family": face.as_ref().map(|f| f.family.clone()),
                "pictureAdvance": face.as_ref().and_then(|f| {
                    f.bitmap_advance(f.font.charmap().map_unicode(c)?.to_u32())
                }),
            }));
        }
    }
    let text = serde_json::to_string_pretty(&faces).expect("JSON");
    std::fs::write(folder.join("faces.json"), text).expect("write the faces");
}
