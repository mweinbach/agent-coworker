//! Fixtures for `blood/drawing_pictures`: metafiles, PICT and SVG with everything that Rust knows of them, the drawing
//! steps that Rust makes, and the pixels.

use serde_json::{Value, json};

use super::{expect, expect_like};
use crate::render::{
    Color, Fill, GradientStop, LineCap, LineJoin, Op, Page, Path, PathBuilder, RasterPage, Rect,
    Stroke, Transform, encode_png, fonts, image, pattern, text,
};
use image::ImageData;
use tiny_skia::PathSegment;

// The steps of a picture are only known inside of `render`, so its files are read again here.
#[allow(clippy::duplicate_mod)]
#[path = "../render/metafile.rs"]
mod metafile;
#[allow(clippy::duplicate_mod)]
#[path = "../render/pict.rs"]
mod pict;

mod symbols {
    pub fn is_symbol_family(family: &str) -> bool {
        family.trim().eq_ignore_ascii_case("symbol")
    }
    pub use crate::render::symbols::unicode;
}

const AREA: &str = "drawing_pictures";

fn color(c: Color) -> Value {
    json!([c.r, c.g, c.b, c.a])
}

/// Four digits are enough to compare, and keep the files small.
fn number(v: f32) -> Value {
    json!((f64::from(v) * 10_000.0).round() / 10_000.0)
}

fn numbers(values: &[f32]) -> Value {
    values.iter().map(|v| number(*v)).collect()
}

fn rect(r: Rect) -> Value {
    numbers(&[r.x, r.y, r.w, r.h])
}

fn path(path: &Path) -> Value {
    let mut out = Vec::new();
    for segment in path.segments() {
        let (name, points) = match segment {
            PathSegment::MoveTo(p) => ("M", vec![p]),
            PathSegment::LineTo(p) => ("L", vec![p]),
            PathSegment::QuadTo(a, p) => ("Q", vec![a, p]),
            PathSegment::CubicTo(a, b, p) => ("C", vec![a, b, p]),
            PathSegment::Close => ("Z", vec![]),
        };
        out.push(json!(name));
        out.extend(points.iter().flat_map(|p| [number(p.x), number(p.y)]));
    }
    Value::Array(out)
}

fn stops(stops: &[GradientStop]) -> Value {
    let one = |s: &GradientStop| json!([number(s.offset), color(s.color)]);
    stops.iter().map(one).collect()
}

/// The size of a picture and its bytes, which are few in these files.
fn pixels(image: &ImageData) -> Value {
    let hex = data_encoding::HEXLOWER.encode(&image.rgba);
    json!({ "size": [image.width, image.height], "rgba": hex })
}

fn fill(fill: &Fill) -> Value {
    match fill {
        Fill::Solid(c) => json!({ "solid": color(*c) }),
        Fill::Linear {
            from,
            to,
            stops: all,
        } => json!({ "linear": numbers(&[from.0, from.1, to.0, to.1]), "stops": stops(all) }),
        Fill::Radial {
            center,
            radius,
            stops: all,
        } => json!({ "radial": numbers(&[center.0, center.1, *radius]), "stops": stops(all) }),
        Fill::Tile {
            image,
            tile,
            smooth,
        } => json!({ "tile": rect(*tile), "picture": pixels(image), "smooth": smooth }),
    }
}

fn stroke(s: &Stroke) -> Value {
    json!({
        "color": color(s.color),
        "width": number(s.width),
        "dash": numbers(&s.dash),
        "cap": match s.cap { LineCap::Butt => "butt", LineCap::Round => "round", LineCap::Square => "square" },
        "join": match s.join { LineJoin::Round => "round", LineJoin::Bevel => "bevel", _ => "miter" },
    })
}

fn steps(ops: &[Op]) -> Value {
    let one = |op: &Op| match op {
        Op::Path {
            path: p,
            fill: f,
            even_odd,
            stroke: s,
        } => json!({
            "path": path(p),
            "fill": f.as_ref().map(fill),
            "evenOdd": even_odd,
            "stroke": s.as_ref().map(stroke),
        }),
        Op::Image {
            image,
            rect: r,
            crop,
            opacity,
        } => json!({
            "picture": pixels(image),
            "rect": rect(*r),
            "crop": crop.map(rect),
            "opacity": opacity,
        }),
        Op::Group {
            transform: t,
            clip,
            opacity,
            ops,
        } => json!({
            "group": steps(ops),
            "transform": numbers(&[t.sx, t.ky, t.kx, t.sy, t.tx, t.ty]),
            "clip": clip.as_ref().map(path),
            "opacity": opacity,
        }),
        Op::Glyphs(run) => json!({
            "text": run.text,
            "at": numbers(&[run.x, run.y]),
            "width": number(run.width),
            "size": number(run.size),
            "color": color(run.color),
        }),
        Op::Shadow { .. } | Op::Link { .. } => unreachable!("not in these pictures"),
    };
    ops.iter().map(one).collect()
}

fn png(image: &ImageData) -> Vec<u8> {
    encode_png(&RasterPage {
        width: image.width,
        height: image.height,
        rgba: image.rgba.clone(),
    })
    .unwrap()
}

fn expect_picture(name: &str, bytes: &[u8]) -> ImageData {
    let drawn = ImageData::decode(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    expect(AREA, name, bytes);
    expect_like(AREA, &format!("{name}.png"), &png(&drawn), pixels_differ);
    drawn
}

/// How two PNGs differ. Processors round the powers and curves of filters differently, so a color may be
/// off by [`ROUNDING`].
pub(super) fn pixels_differ(kept: &[u8], made: &[u8]) -> Option<String> {
    const ROUNDING: u8 = 2;
    let (Ok(kept), Ok(made)) = (ImageData::decode(kept), ImageData::decode(made)) else {
        return Some("One of them is no picture".to_owned());
    };
    if (kept.width, kept.height) != (made.width, made.height) {
        return Some(format!("{kept:?} is now {made:?}"));
    }
    let off = |(a, b): (&u8, &u8)| a.abs_diff(*b);
    let offs = || kept.rgba.iter().zip(&made.rgba).map(off);
    let most = offs().max().unwrap_or(0);
    let count = offs().filter(|off| *off > ROUNDING).count();
    (count > 0).then(|| format!("{count} colors differ, by up to {most}"))
}

/// Writes a picture, its steps, and its pixels.
fn expect_steps(name: &str, bytes: &[u8]) {
    let page: Page = if metafile::is_emf(bytes) || metafile::is_wmf(bytes) {
        metafile::to_page(bytes).unwrap()
    } else {
        assert!(pict::is_pict(bytes));
        pict::to_page(bytes).unwrap()
    };
    let made = json!({ "size": numbers(&[page.width, page.height]), "steps": steps(&page.ops) });
    expect(AREA, &format!("{name}.json"), format!("{made}\n"));
    expect_picture(name, bytes);
}

fn words(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn shorts(values: &[i32]) -> Vec<u8> {
    let short = |v: &i32| (*v as u16).to_le_bytes();
    values.iter().flat_map(short).collect()
}

fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn joined(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// An EMF of 200 by 100 pixels whose device has 100 of them in an inch.
#[derive(Default)]
struct Emf(Vec<u8>);

impl Emf {
    fn add(&mut self, kind: i32, body: &[u8]) -> &mut Self {
        self.0.extend(words(&[kind, body.len() as i32 + 8]));
        self.0.extend(body);
        self
    }

    fn put(&mut self, kind: i32, values: &[i32]) -> &mut Self {
        self.add(kind, &words(values))
    }

    /// One list of points, with 32 bits for kinds below 80 and 16 above.
    fn points(&mut self, kind: i32, points: &[i32]) -> &mut Self {
        let head = words(&[0, 0, 0, 0, points.len() as i32 / 2]);
        let list = if kind < 80 {
            words(points)
        } else {
            shorts(points)
        };
        self.add(kind, &joined(&[&head, &list]))
    }

    /// Several lists of points with these lengths.
    fn lists(&mut self, kind: i32, counts: &[i32], points: &[i32]) -> &mut Self {
        let all = counts.iter().sum();
        let mut body = words(&[0, 0, 0, 0, counts.len() as i32, all]);
        body.extend(words(counts));
        body.extend(if kind < 80 {
            words(points)
        } else {
            shorts(points)
        });
        self.add(kind, &body)
    }

    fn pen(&mut self, slot: i32, style: i32, width: i32, color: i32) -> &mut Self {
        self.put(38, &[slot, style, width, 0, color])
            .put(37, &[slot])
    }

    fn brush(&mut self, slot: i32, style: i32, color: i32, hatch: i32) -> &mut Self {
        self.put(39, &[slot, style, color, hatch]).put(37, &[slot])
    }

    /// `StretchDIBits` with a bitmap, from a part of it.
    fn stretch(
        &mut self,
        to: [i32; 4],
        from: [i32; 4],
        rop: i32,
        (header, bits): (&[u8], &[u8]),
    ) -> &mut Self {
        let (h, b) = (header.len() as i32, bits.len() as i32);
        let mut body = words(&[0, 0, 0, 0, to[0], to[1], from[0], from[1], from[2], from[3]]);
        body.extend(words(&[80, h, 80 + h, b, 0, rop, to[2], to[3]]));
        self.add(81, &joined(&[&body, header, bits]))
    }

    /// `BitBlt` and its relatives.
    fn blit(
        &mut self,
        kind: i32,
        to: [i32; 4],
        rop: i32,
        from: [i32; 4],
        (header, bits): (&[u8], &[u8]),
    ) -> &mut Self {
        let (h, b) = (header.len() as i32, bits.len() as i32);
        let at = if h == 0 { 0 } else { 108 };
        let mut body = words(&[
            0, 0, 0, 0, to[0], to[1], to[2], to[3], rop, from[0], from[1],
        ]);
        body.extend(floats(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
        body.extend(words(&[0, 0, at, h, at + h, b, from[2], from[3]]));
        self.add(kind, &joined(&[&body, header, bits]))
    }

    fn finish(&mut self) -> Vec<u8> {
        let mut header = words(&[0, 0, 199, 99, 0, 0, 5080, 2540]);
        header.extend(b" EMF");
        header.extend(words(&[0x10000, 0, 0, 0, 0, 0, 0, 1000, 1000, 254, 254]));
        let mut out = Self::default();
        out.add(1, &header);
        let mut out = out.0;
        out.append(&mut self.0);
        out.extend(words(&[14, 20, 0, 16, 20]));
        out
    }
}

/// The header and pixels of a bitmap with 24 bits and rows from the bottom.
fn bitmap(width: i32, height: i32, at: impl Fn(i32, i32) -> [u8; 3]) -> (Vec<u8>, Vec<u8>) {
    let header = words(&[40, width, height, 1 | 24 << 16, 0, 0, 0, 0, 0, 0]);
    let mut bits = Vec::new();
    for y in (0..height).rev() {
        for x in 0..width {
            let [r, g, b] = at(x, y);
            bits.extend([b, g, r]);
        }
        bits.resize(bits.len().next_multiple_of(4), 0);
    }
    (header, bits)
}

fn quarters(x: i32, y: i32) -> [u8; 3] {
    match (x < 2, y < 2) {
        (true, true) => [230, 30, 30],
        (false, true) => [30, 170, 60],
        (true, false) => [30, 60, 220],
        (false, false) => [250, 220, 40],
    }
}

#[test]
fn emf_shapes() {
    let mut e = Emf::default();
    e.pen(1, 0, 2, 0x00aa_5500);
    e.brush(2, 0, 0x0033_ccff, 0);
    e.points(3, &[5, 5, 30, 8, 25, 30, 8, 24]);
    e.points(86, &[35, 5, 60, 8, 55, 30, 38, 24]);
    e.points(4, &[5, 35, 15, 45, 25, 35, 35, 45]);
    e.points(87, &[45, 35, 55, 45, 65, 35, 75, 45]);
    e.points(2, &[5, 50, 15, 60, 25, 40, 35, 50, 40, 55, 45, 55, 50, 50]);
    e.points(85, &[55, 50, 60, 60, 70, 40, 75, 50]);
    e.put(27, &[5, 60]);
    e.points(5, &[10, 70, 20, 55, 25, 65]);
    e.points(88, &[30, 70, 40, 55, 45, 65]);
    e.points(6, &[50, 70, 55, 60]).points(89, &[60, 70, 65, 60]);
    e.put(54, &[75, 70]);
    e.lists(7, &[2, 3], &[80, 5, 90, 15, 95, 5, 105, 15, 95, 20]);
    e.lists(90, &[2, 1, 2], &[80, 25, 90, 30, 0, 0, 95, 25, 105, 30]);
    let star = [
        110, 5, 140, 5, 140, 35, 110, 35, 118, 12, 132, 12, 132, 28, 118, 28,
    ];
    e.lists(8, &[4, 4], &star);
    // The same with the other rule: both turn the same way, so the hole is gone.
    e.put(19, &[2])
        .brush(2, 0, 0x0080_80ff, 0)
        .lists(91, &[4, 4], &star.map(|v| v + 35));
    e.put(19, &[1]);
    e.put(42, &[5, 75, 35, 95]);
    e.put(43, &[60, 75, 40, 95]);
    e.put(44, &[65, 75, 95, 95, 10, 8]);
    for (i, kind) in [45, 46, 47].into_iter().enumerate() {
        let x = 100 + i as i32 * 30;
        e.put(kind, &[x, 72, x + 25, 97, x + 25, 85, x + 5, 72]);
    }
    e.put(45, &[185, 50, 199, 64, 199, 57, 199, 57]);
    expect_steps("emf-shapes.emf", &e.finish());
}

#[test]
fn emf_pens_and_brushes() {
    let mut e = Emf::default();
    let styles = [
        0, 1, 2, 3, 4, 5, 6, 0x102, 0x201, 0x1000, 0x2000, 0x2100, 0x12203,
    ];
    for (i, style) in styles.into_iter().enumerate() {
        let y = 4 + i as i32 * 6;
        e.pen(1, style, 1 + i as i32 % 3, 0x0010_2030);
        e.points(4, &[4, y, 40, y, 50, y + 4]);
    }
    // Pens with more to say: their own dashes, and one that draws nothing.
    let body = [1, 0, 0, 0, 0, 0x207, 2, 0, 0x0000_00ff, 0, 4, 6, 2, 1, 2];
    e.put(95, &body).put(37, &[1]).points(4, &[4, 85, 50, 85]);
    e.put(95, &[1, 0, 0, 0, 0, 0, 2, 1, 0x0000_00ff, 0, 0]);
    e.put(37, &[1]).points(4, &[4, 95, 50, 95]);
    e.put(37, &[i32::MIN + 8]);
    e.put(25, &[0x00c0_ffff]);
    for hatch in 0..6 {
        let x = 60 + hatch * 22;
        e.brush(2, 2, 0x0080_0000, hatch)
            .put(18, &[2])
            .put(43, &[x, 5, x + 20, 25]);
        e.put(18, &[1]).put(43, &[x, 30, x + 20, 50]);
    }
    for (i, stock) in [0, 1, 2, 3, 4, 5, 18].into_iter().enumerate() {
        let x = 60 + i as i32 * 18;
        e.put(37, &[i32::MIN + stock]).put(43, &[x, 55, x + 16, 65]);
    }
    for (i, stock) in [6, 7, 8, 19, 7].into_iter().enumerate() {
        let x = 60 + i as i32 * 18;
        e.put(37, &[i32::MIN + stock]).put(43, &[x, 70, x + 16, 80]);
    }
    // A brush made of a picture, with 24 bits and with one.
    let (header, bits) = bitmap(4, 4, quarters);
    let (h, b) = (header.len() as i32, bits.len() as i32);
    let head = words(&[3, 0, 32, h, 32 + h, b]);
    e.add(94, &joined(&[&head, &header, &bits]))
        .put(37, &[3])
        .put(43, &[60, 85, 90, 98]);
    let header = joined(&[
        &words(&[40, 8, 2, 1 | 1 << 16, 0, 0, 0, 0, 0, 0]),
        &words(&[0x00ff_0000, 0x0000_ff00]),
    ]);
    let bits = [0xaa, 0, 0, 0, 0x55, 0, 0, 0];
    let h = header.len() as i32;
    let head = words(&[4, 0, 32, h, 32 + h, 8]);
    e.add(93, &joined(&[&head, &header, &bits]))
        .put(37, &[4])
        .put(43, &[95, 85, 125, 98]);
    // What was removed can't be selected, and what isn't there neither.
    e.put(40, &[3]).put(37, &[3]).put(37, &[77]);
    e.put(43, &[130, 85, 160, 98]);
    expect_steps("emf-pens.emf", &e.finish());
}

#[test]
fn emf_paths_and_clips() {
    let mut e = Emf::default();
    e.pen(1, 0, 1, 0x0000_0000).brush(2, 0, 0x00ff_aa33, 0);
    // One figure of a line and curves, and a box after it.
    e.put(59, &[]).put(27, &[10, 10]);
    e.put(54, &[40, 10])
        .points(88, &[60, 20, 60, 30, 40, 40])
        .put(54, &[10, 40])
        .put(61, &[]);
    e.put(43, &[20, 20, 30, 30]).put(60, &[]).put(63, &[]);
    for (x, kind) in [(60, 62), (90, 64)] {
        e.put(59, &[]).put(42, &[x, 10, x + 25, 40]);
        e.put(60, &[]).put(kind, &[]);
    }
    // Nothing is left of a path that was drawn or given up.
    e.put(63, &[]);
    e.put(59, &[])
        .put(43, &[0, 0, 200, 100])
        .put(68, &[])
        .put(63, &[]);
    // A line after a closed figure begins where that began.
    e.put(59, &[]).put(27, &[120, 10]).put(54, &[140, 10]);
    e.put(54, &[140, 20])
        .put(61, &[])
        .put(54, &[125, 30])
        .put(60, &[])
        .put(64, &[]);

    e.put(33, &[]);
    e.put(30, &[10, 50, 50, 90]).put(43, &[0, 40, 40, 80]);
    e.put(59, &[]).put(42, &[20, 40, 60, 95]).put(60, &[]);
    e.put(67, &[1]).put(43, &[30, 60, 70, 100]);
    e.put(59, &[]).put(42, &[60, 50, 90, 90]).put(60, &[]);
    e.put(67, &[5]).put(43, &[50, 40, 80, 100]);
    e.put(33, &[]).put(30, &[60, 50, 70, 60]);
    e.put(34, &[-1]).put(43, &[70, 70, 100, 100]);
    // Boxes in pixels of the device, one of them turned around.
    let boxes = [
        100, 50, 120, 70, 120, 70, 140, 90, 150, 60, 145, 50, 150, 50, 160, 95,
    ];
    let region = joined(&[
        &words(&[96, 5, 32, 1, 4, 64, 100, 50, 160, 95]),
        &words(&boxes),
    ]);
    e.add(75, &region).put(43, &[95, 45, 170, 100]);
    e.put(75, &[0, 5]).put(43, &[170, 50, 180, 60]);
    e.put(34, &[1]).put(43, &[185, 50, 195, 95]);
    // Too far back, and to nothing.
    e.put(34, &[-5]).put(34, &[0]).put(34, &[9]);
    expect_steps("emf-paths.emf", &e.finish());
}

#[test]
fn emf_places() {
    let mut e = Emf::default();
    e.pen(1, 0, 3, 0x0000_80ff).brush(2, 0, 0x00dd_ddcc, 0);
    for (mode, size) in [(2, 40), (3, 400), (4, 150), (5, 1500), (6, 220)] {
        e.put(17, &[mode])
            .put(12, &[mode * 25 - 45, 30])
            .put(43, &[0, 0, size, size]);
    }
    e.put(17, &[7]);
    e.put(9, &[100, 50])
        .put(10, &[10, 10])
        .put(11, &[80, 80])
        .put(12, &[5, 40]);
    e.put(42, &[10, 10, 40, 40]);
    e.put(17, &[8]).put(42, &[60, 10, 90, 40]);
    e.put(31, &[1, 2, 3, 4]).put(43, &[90, 10, 110, 30]);
    e.put(32, &[2, 1, 1, 2]).put(43, &[200, 10, 240, 20]);
    e.put(31, &[1, 0, 3, 4]).put(32, &[1, 2, 1, 0]);
    // Mirrored
    e.put(9, &[100, 50]).put(10, &[0, 0]);
    e.put(11, &[-60, 40]).put(12, &[190, 50]);
    e.points(3, &[10, 5, 60, 5, 10, 45]);
    e.put(17, &[1]).put(10, &[0, 0]).put(12, &[0, 0]);
    let matrix = |e: &mut Emf, kind: i32, m: [f32; 6], how: &[i32]| {
        e.add(kind, &joined(&[&floats(&m), &words(how)]));
        e.put(43, &[0, 0, 20, 10]);
    };
    matrix(&mut e, 35, [0.8, 0.6, -0.6, 0.8, 130.0, 10.0], &[]);
    matrix(&mut e, 36, [0.5, 0.0, 0.0, 0.5, 30.0, 5.0], &[2]);
    matrix(&mut e, 36, [1.0, 0.0, 0.0, 1.0, 0.0, 30.0], &[3]);
    matrix(&mut e, 36, [1.0, 0.2, 0.0, 2.0, 160.0, 60.0], &[4]);
    matrix(&mut e, 36, [9.0; 6], &[1]);
    matrix(&mut e, 35, [f32::NAN, 0.0, 0.0, 1.0, 100.0, 60.0], &[]);
    e.put(9, &[0, 0]).put(17, &[8]).put(43, &[150, 5, 160, 15]);
    expect_steps("emf-places.emf", &e.finish());
}

#[test]
fn emf_pictures() {
    let mut e = Emf::default();
    let four = bitmap(4, 4, quarters);
    let four = (&four.0[..], &four.1[..]);
    const COPY: i32 = 0x00cc_0020;
    e.stretch([5, 5, 30, 30], [0, 0, 4, 4], COPY, four);
    e.stretch([40, 5, 30, 30], [1, 1, 2, 2], COPY, four);
    e.stretch([75, 5, 30, 30], [2, 3, 9, 9], COPY, four);
    e.stretch([140, 5, -30, 30], [0, 0, 4, 4], COPY, four);
    e.blit(76, [145, 5, 4, 4], COPY, [0; 4], four);
    e.blit(77, [155, 5, 20, 30], COPY, [2, 0, 2, 4], four);
    e.blit(78, [180, 5, 4, 4], COPY, [0; 4], four);
    // The mask and the picture of an icon.
    let mask = bitmap(4, 4, |x, y| if x == y { [255; 3] } else { [0; 3] });
    let mask = (&mask.0[..], &mask.1[..]);
    e.brush(2, 0, 0x00ff_ff00, 0).put(43, &[0, 38, 110, 72]);
    e.stretch([5, 40, 30, 30], [0, 0, 4, 4], 0x0088_00c6, mask);
    e.stretch([5, 40, 30, 30], [0, 0, 4, 4], 0x0066_0046, four);
    // A mask alone, and a picture in the way of one.
    e.stretch([40, 40, 30, 30], [0, 0, 4, 4], 0x0088_00c6, mask);
    e.stretch([75, 40, 30, 30], [0, 0, 4, 4], 0x00ee_0086, four);
    // With an opacity, and with an alpha of its own.
    e.blit(114, [115, 40, 30, 30], 0x0080_0000, [0, 0, 4, 4], four);
    let header = words(&[40, 2, -2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0]);
    let bits = [
        0, 0, 255, 255, 0, 64, 0, 64, 100, 0, 0, 128, 255, 255, 255, 0,
    ];
    let own = (&header[..], &bits[..]);
    e.blit(114, [150, 40, 30, 30], 0x01ff_0000, [0, 0, 2, 2], own);
    // Without a picture
    let none: (&[u8], &[u8]) = (&[], &[]);
    e.put(37, &[i32::MIN + 8]);
    for (i, rop) in [0x42, 0x00ff_0062, 0x00f0_0021, 0x55_0009]
        .into_iter()
        .enumerate()
    {
        e.blit(76, [5 + i as i32 * 20, 75, 15, 10], rop, [0; 4], none);
    }
    // 1, 4, 8 and 16 bits, runs, masks, and the oldest header.
    let old = joined(&[&words(&[12]), &shorts(&[2, 1, 1, 24])]);
    e.stretch(
        [90, 75, 10, 10],
        [0, 0, 2, 1],
        COPY,
        (&old, &[1, 2, 200, 90, 180, 3, 0, 0]),
    );
    let colors = words(&[0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0x00ff_ffff]);
    let indexed = |bits: i32, how: i32, size: i32| {
        joined(&[
            &words(&[40, 4, 2, 1 | bits << 16, how, size, 0, 0, 4, 0]),
            &colors,
        ])
    };
    e.stretch(
        [105, 75, 10, 10],
        [0, 0, 4, 2],
        COPY,
        (&indexed(4, 0, 0), &[0x01, 0x23, 0, 0, 0x32, 0x10, 0, 0]),
    );
    e.stretch(
        [120, 75, 10, 10],
        [0, 0, 4, 2],
        COPY,
        (&indexed(8, 0, 0), &[0, 1, 2, 3, 3, 2, 1, 0]),
    );
    e.stretch(
        [135, 75, 10, 10],
        [0, 0, 4, 2],
        COPY,
        (&indexed(8, 1, 10), &[4, 2, 0, 0, 2, 1, 2, 3, 0, 1]),
    );
    let fields = joined(&[
        &words(&[40, 2, 1, 1 | 16 << 16, 3, 0, 0, 0, 0, 0]),
        &words(&[0xf800, 0x07e0, 0x001f]),
    ]);
    e.stretch(
        [150, 75, 10, 10],
        [0, 0, 2, 1],
        COPY,
        (&fields, &[0x00, 0xf8, 0xe0, 0x07]),
    );
    // A PNG inside
    let inner = png(&ImageData {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 255, 0, 0, 255, 128],
    });
    let header = words(&[40, 2, 1, 1, 5, inner.len() as i32, 0, 0, 0, 0]);
    e.stretch([165, 75, 20, 10], [0, 0, 2, 1], COPY, (&header, &inner));
    expect_steps("emf-pictures.emf", &e.finish());
}

#[test]
fn emf_gradients() {
    let mut e = Emf::default();
    let vertex = |x: i32, y: i32, [r, g, b]: [i32; 3]| {
        joined(&[&words(&[x, y]), &shorts(&[r << 8, g << 8, b << 8, 0])])
    };
    let all = [
        vertex(10, 10, [255, 0, 0]),
        vertex(90, 50, [0, 0, 255]),
        vertex(100, 10, [255, 255, 0]),
        vertex(190, 50, [0, 128, 0]),
        vertex(50, 95, [10, 20, 30]),
    ]
    .concat();
    let gradient = |mode: i32, shapes: &[i32], each: usize| {
        let head = words(&[0, 0, 0, 0, 5, (shapes.len() / each) as i32, mode]);
        joined(&[&head, &all, &words(shapes)])
    };
    e.add(118, &gradient(0, &[0, 1], 2));
    e.add(118, &gradient(1, &[2, 3], 2));
    e.add(118, &gradient(2, &[0, 1, 4, 1, 3, 4, 0, 9, 1], 3));
    expect_steps("emf-gradients.emf", &e.finish());
}

/// A `LOGFONT` for an EMF.
fn wide_font(family: &str, height: i32, angle: i32, weight: i32, flags: [u8; 4]) -> Vec<u8> {
    let mut out = words(&[height, 0, angle, 0, weight]);
    out.extend(flags);
    out.extend([0; 4]);
    out.extend(family.encode_utf16().flat_map(u16::to_le_bytes));
    out.resize(92, 0);
    out
}

#[test]
fn emf_text() {
    let mut e = Emf::default();
    let write = |e: &mut Emf, at: [i32; 2], options: i32, text: &str, widths: &[i32]| {
        let units: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let count = units.len() as i32 / 2;
        let after = if widths.is_empty() {
            0
        } else {
            76 + units.len() as i32
        };
        let mut body = words(&[0, 0, 0, 0, 1, 0, 0, at[0], at[1], count, 76, options]);
        body.extend(words(&[at[0], at[1], at[0] + 60, at[1] + 12, after]));
        e.add(84, &joined(&[&body, &units, &words(widths)]));
    };
    let font = |e: &mut Emf, height, angle, weight, flags| {
        let font = wide_font("Noto Sans", height, angle, weight, flags);
        e.add(82, &joined(&[&words(&[1]), &font])).put(37, &[1]);
    };
    font(&mut e, -12, 0, 400, [0; 4]);
    e.put(24, &[0x0000_00c0]).put(25, &[0x00cc_ffff]);
    write(&mut e, [5, 5], 0, "Solid", &[]);
    e.put(18, &[1]);
    write(&mut e, [50, 5], 2, "Boxed", &[]);
    write(&mut e, [120, 5], 0, "Wide", &[14, 14, 14, 14]);
    font(&mut e, 14, 0, 700, [1, 1, 1, 0]);
    write(&mut e, [5, 25], 0, "Heavy é", &[]);
    font(&mut e, -12, 300, 400, [0; 4]);
    write(&mut e, [80, 60], 0, "Turned", &[]);
    font(&mut e, -10, 0, 400, [0; 4]);
    for (i, align) in [0, 2, 6, 8, 24, 30].into_iter().enumerate() {
        let at = [130 + 40 * (i as i32 % 2), 30 + 12 * (i as i32 / 2)];
        e.put(22, &[align]);
        write(&mut e, at, 0, "align", &[]);
    }
    // Text that goes on from the current point.
    e.put(22, &[1]).put(27, &[5, 80]);
    write(&mut e, [0, 0], 0, "one ", &[]);
    write(&mut e, [0, 0], 0, "two", &[]);
    // Bytes instead of characters
    e.put(22, &[0]);
    let mut body = words(&[0, 0, 0, 0, 1, 0, 0, 80, 80, 4, 76, 0, 0, 0, 0, 0, 0]);
    body.extend(b"\x80\x96ab");
    e.add(83, &body);
    // Glyph numbers aren't text.
    write(&mut e, [150, 80], 0x10, "ab", &[]);
    font(&mut e, 0, 0, 400, [0; 4]);
    write(&mut e, [150, 80], 0, "none", &[]);
    expect_steps("emf-text.emf", &e.finish());
}

/// A WMF whose window is 200 by 100.
#[derive(Default)]
struct Wmf(Vec<u8>);

impl Wmf {
    fn add(&mut self, kind: i32, body: &[u8]) -> &mut Self {
        assert!(body.len().is_multiple_of(2));
        self.0.extend(words(&[body.len() as i32 / 2 + 3]));
        self.0.extend(shorts(&[kind]));
        self.0.extend(body);
        self
    }

    fn put(&mut self, kind: i32, values: &[i32]) -> &mut Self {
        self.add(kind, &shorts(values))
    }

    fn finish(&mut self, placeable: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if placeable {
            out.extend([0xd7, 0xcd, 0xc6, 0x9a]);
            out.extend(shorts(&[0, 0, 0, 2000, 1000, 1000, 0, 0, 0]));
        }
        out.extend(shorts(&[1, 9, 0x300, 0, 0, 9, 0, 0, 0]));
        out.append(&mut self.0);
        out.extend(shorts(&[3, 0, 0]));
        out
    }
}

#[test]
fn wmf_shapes() {
    let mut w = Wmf::default();
    w.put(0x020b, &[0, 0]).put(0x020c, &[100, 200]);
    // A pen, a brush, and things that only take a place.
    w.put(0x02fa, &[0, 2, 0, 0x5500, 0x00aa]);
    w.put(0x02fc, &[0, 0xccff, 0x0033, 0])
        .put(0x00f7, &[0, 0])
        .put(0x02fc, &[2, 0x0080, 0, 4]);
    w.put(0x012d, &[0]).put(0x012d, &[1]);
    w.put(0x0324, &[4, 5, 5, 30, 8, 25, 30, 8, 24]);
    w.put(0x0325, &[3, 5, 35, 15, 45, 25, 35]);
    let star = [40, 5, 70, 5, 70, 35, 40, 35, 48, 12, 62, 12, 62, 28, 48, 28];
    w.add(0x0538, &joined(&[&shorts(&[2, 4, 4]), &shorts(&star)]));
    w.put(0x0106, &[2]);
    let star = star.map(|v| v + 35);
    w.add(0x0538, &joined(&[&shorts(&[2, 4, 4]), &shorts(&star)]));
    w.put(0x0106, &[1]);
    w.put(0x0214, &[60, 5])
        .put(0x0213, &[70, 30])
        .put(0x0213, &[60, 30]);
    w.put(0x0418, &[95, 30, 75, 5])
        .put(0x041b, &[95, 60, 75, 35]);
    w.put(0x061c, &[8, 10, 95, 90, 75, 65]);
    for (i, kind) in [0x0817, 0x0830, 0x081a].into_iter().enumerate() {
        let x = 120 + i as i32 * 26;
        w.put(kind, &[5, x + 5, 15, x + 24, 29, x + 24, 5, x]);
    }
    w.put(0x012d, &[3]).put(0x0201, &[0xffc0, 0x0000]);
    w.put(0x041b, &[60, 140, 40, 120]).put(0x0102, &[1]);
    w.put(0x041b, &[60, 165, 40, 145]);
    w.put(0x001e, &[]).put(0x0416, &[90, 150, 70, 120]);
    w.put(0x041b, &[95, 140, 60, 100]).put(0x0127, &[-1]);
    // The first free place is the one of the brush.
    w.put(0x01f0, &[1]).put(0x02fc, &[0, 0x00ff, 0, 0]);
    w.put(0x012d, &[1]).put(0x041b, &[95, 170, 80, 155]);
    w.put(0x020f, &[10, 20]).put(0x041b, &[95, 210, 80, 195]);
    w.put(0x061d, &[0x0042, 0, 10, 10, 60, 200]);
    expect_steps("wmf-shapes.wmf", &w.finish(true));
}

#[test]
fn wmf_pictures() {
    let mut w = Wmf::default();
    w.put(0x020b, &[-10, -20]).put(0x020c, &[100, 200]);
    let (header, bits) = bitmap(4, 4, quarters);
    let four = joined(&[&header, &bits]);
    let copy = [0x0020, 0x00cc];
    let with = |values: &[i32]| joined(&[&shorts(&copy), &shorts(values), &four]);
    // The sizes and places are from the last to the first.
    w.add(0x0940, &with(&[0, 0, 4, 4, 0, 0]));
    w.add(0x0b41, &with(&[4, 2, 0, 1, 30, 30, 0, 10]));
    w.add(0x0f43, &with(&[0, 4, 4, 0, 0, 30, 30, 0, 45]));
    w.add(0x0142, &joined(&[&shorts(&[3, 0]), &four]));
    w.put(0x012d, &[0]).put(0x041b, &[80, 80, 40, 0]);
    // A brush whose picture is damaged draws nothing.
    w.put(0x0142, &[3, 0, 40, 0]).put(0x012d, &[1]);
    w.put(0x041b, &[80, 120, 40, 90]);
    w.put(0x0940, &[0x0042, 0, 0, 0, 0, 20, 30, 40, 130]);
    w.put(0x0b41, &[0x0062, 0x00ff, 0, 0, 0, 0, 20, 30, 65, 130]);
    expect_steps("wmf-pictures.wmf", &w.finish(false));
}

#[test]
fn wmf_text() {
    let mut w = Wmf::default();
    w.put(0x020b, &[0, 0]).put(0x020c, &[100, 200]);
    let mut font = shorts(&[-14, 0, 0, 0, 400]);
    font.extend([0; 8]);
    font.extend(b"Noto Sans\0");
    w.add(0x02fb, &font).put(0x012d, &[0]);
    w.put(0x0209, &[0x8000, 0x0000]).put(0x0102, &[1]);
    w.add(
        0x0521,
        &joined(&[&shorts(&[3]), b"Out\0", &shorts(&[10, 5])]),
    );
    w.add(
        0x0a32,
        &joined(&[&shorts(&[30, 5, 4, 0]), b"Text", &shorts(&[10, 9, 8, 7])]),
    );
    w.put(0x0201, &[0xffc0, 0x0000]);
    let back = shorts(&[50, 5, 2, 2, 5, 50, 80, 70]);
    w.add(0x0a32, &joined(&[&back, b"\x93q"]));
    w.put(0x012e, &[6]).put(0x0102, &[2]);
    w.add(
        0x0521,
        &joined(&[&shorts(&[6]), b"Middle", &shorts(&[40, 140])]),
    );
    expect_steps("wmf-text.wmf", &w.finish(true));
}

fn big(values: &[i32]) -> Vec<u8> {
    let short = |v: &i32| (*v as u16).to_be_bytes();
    values.iter().flat_map(short).collect()
}

/// A PICT of 200 by 100 with commands of two bytes.
#[derive(Default)]
struct Pict(Vec<u8>);

impl Pict {
    fn add(&mut self, command: i32, values: &[i32], more: &[u8]) -> &mut Self {
        self.0.extend(big(&[command]));
        self.0.extend(big(values));
        self.0.extend(more);
        self.0.resize(self.0.len().next_multiple_of(2), 0);
        self
    }

    fn put(&mut self, command: i32, values: &[i32]) -> &mut Self {
        self.add(command, values, &[])
    }

    fn front(&mut self, [r, g, b]: [u8; 3]) -> &mut Self {
        self.add(0x1a, &[], &[r, r, g, g, b, b])
    }

    fn finish(&mut self) -> Vec<u8> {
        let mut out = big(&[0, 0, 0, 100, 200, 0x11, 0x2ff, 0xc00, -2, 0]);
        out.extend(big(&[72, 0, 72, 0, 0, 0, 100, 200, 0, 0]));
        out.append(&mut self.0);
        out.extend(big(&[0xff]));
        out
    }
}

#[test]
fn pict_shapes() {
    let mut p = Pict::default();
    p.front([0, 90, 200])
        .add(0x1b, &[], &[255, 0, 240, 0, 200, 0]);
    p.add(0x0a, &[], &[0x88, 0, 0x22, 0, 0x88, 0, 0x22, 0]);
    p.add(0x02, &[], &[0xaa, 0x55, 0xaa, 0x55, 0xaa, 0x55, 0xaa, 0x55]);
    p.add(0x09, &[], &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]);
    p.put(0x07, &[2, 4]).put(0x0b, &[8, 12]);
    // The five things to do with each kind of shape, and the last one again.
    for (row, first) in [0x30, 0x40, 0x50, 0x60].into_iter().enumerate() {
        let y = 4 + row as i32 * 16;
        for what in 0..5 {
            let x = 4 + what * 20;
            let mut values = vec![y, x, y + 14, x + 17];
            if first == 0x60 {
                values.extend([-30, 120 + what * 60]);
            }
            p.put(first + what, &values);
        }
        let again: &[i32] = if first == 0x60 { &[90, -200] } else { &[] };
        p.put(first + 8, again).put(first + 13, again);
    }
    let polygon = [
        34, 5, 110, 50, 150, 5, 110, 45, 120, 50, 150, 20, 140, 5, 110,
    ];
    p.put(0x70, &polygon);
    p.put(0x71, &polygon.map(|v| if v == 5 { 40 } else { v }));
    p.put(0x7a, &[]);
    p.put(0x20, &[60, 110, 70, 150]).put(0x21, &[60, 160]);
    p.add(0x22, &[75, 110], &[20, 10])
        .add(0x23, &[], &[20, 0xf6]);
    p.put(0x07, &[0, 0]).put(0x20, &[0, 0, 100, 200]);
    // The old colors
    p.put(0x07, &[1, 1]);
    for (i, old) in [30, 205, 341, 409, 273, 137, 69, 33]
        .into_iter()
        .enumerate()
    {
        let x = 4 + i as i32 * 12;
        p.put(0x0e, &[0, old]).put(0x31, &[75, x, 85, x + 10]);
    }
    p.put(0x0f, &[0, 409]).put(0x32, &[88, 4, 98, 40]);
    // What draws nothing is skipped by its length.
    p.put(0xa0, &[1]).add(0xa1, &[1, 3], b"abc").put(0x1e, &[]);
    p.add(0x24, &[2], b"ab").add(0xd0, &[0, 2], b"ab");
    p.put(0x0200, &[1, 2]).put(0x05, &[1]).put(0x06, &[1, 2]);
    p.put(0x10, &[1, 1, 1, 1])
        .put(0x1f, &[1, 2, 3])
        .put(0x80ff, &[]);
    p.put(0x31, &[88, 60, 98, 90]);
    expect_steps("pict-shapes.pict", &p.finish());
}

#[test]
fn pict_regions() {
    let mut p = Pict::default();
    let last = 32_767;
    // A box from 20 to 80 with a hole, and one next to it.
    let holed = [
        44, 20, 20, 80, 80, 20, 20, 80, last, 40, 40, 60, last, 60, 40, 60, last, 80, 20, 80, last,
        last,
    ];
    p.front([200, 60, 0]);
    p.put(0x81, &holed).put(0x80, &holed);
    p.put(0x01, &holed).front([0, 120, 60]);
    p.put(0x31, &[50, 0, 100, 200]);
    p.put(0x01, &[10, 10, 110, 60, 160])
        .put(0x51, &[0, 100, 70, 170]);
    p.put(0x01, &[10, 5, 5, 5, 5]).put(0x31, &[0, 0, 99, 99]);
    p.put(0x01, &[10, -32_767, -32_767, last, last]);
    p.put(0x8c, &[]).put(0x31, &[80, 180, 95, 195]);
    expect_steps("pict-regions.pict", &p.finish());
}

/// The start of a pixel map with this depth, and what follows its bounds.
fn pixel_map(row: i32, [w, h]: [i32; 2], packing: i32, depth: i32, parts: i32) -> Vec<u8> {
    let mut out = big(&[row | 0x8000, 0, 0, h, w, 0, packing, 0, 0, 72, 0, 72, 0]);
    out.extend(big(&[0, depth, parts, 8, 0, 0, 0, 0, 0, 0]));
    out
}

fn color_table(flags: i32) -> Vec<u8> {
    let mut out = big(&[0, 0, flags, 3]);
    let colors = [[-1, 0, 0], [0, -1, 0], [0, 0, -1], [-1, -1, -1]];
    for (i, [r, g, b]) in colors.into_iter().enumerate() {
        out.extend(big(&[i as i32, r, g, b]));
    }
    out
}

#[test]
fn pict_pixels() {
    let mut p = Pict::default();
    p.front([40, 0, 90]);
    let area = |[w, h]: [i32; 2], x: i32, y: i32, mode: i32| {
        big(&[0, 0, h, w, y, x, y + 20, x + 25, mode])
    };
    // Two colors, not packed and packed, with a mode where white covers nothing.
    let bits = big(&[2, 0, 0, 2, 16]);
    p.add(
        0x90,
        &[],
        &joined(&[&bits, &area([16, 2], 5, 5, 0), &[0xf0, 0x0f, 0xaa, 0xaa]]),
    );
    p.add(
        0x90,
        &[],
        &joined(&[&bits, &area([8, 2], 35, 5, 1), &[0xf0, 0x0f, 0xaa, 0xaa]]),
    );
    let bits = big(&[8, 0, 0, 2, 64]);
    let packed = [2, 0xf9, 0xf0, 5, 3, 1, 2, 3, 4, 0xfd];
    p.add(
        0x98,
        &[],
        &joined(&[&bits, &area([64, 2], 65, 5, 0), &packed]),
    );
    // Indexes with 8, 4 and 2 bits.
    let size = [2, 2];
    let map = joined(&[&pixel_map(8, size, 0, 8, 1), &color_table(0)]);
    let rows = [5, 1, 0, 1, 0xfb, 0, 5, 1, 2, 3, 0xfb, 0];
    p.add(0x98, &[], &joined(&[&map, &area(size, 95, 5, 0), &rows]));
    let map = joined(&[&pixel_map(2, size, 0, 4, 1), &color_table(0x8000)]);
    p.add(
        0x90,
        &[],
        &joined(&[&map, &area(size, 125, 5, 36), &[0x01, 0, 0x23, 0]]),
    );
    let map = joined(&[&pixel_map(2, size, 0, 2, 1), &color_table(0)]);
    p.add(
        0x90,
        &[],
        &joined(&[&map, &area(size, 155, 5, 0), &[0x10, 0, 0xb0, 0]]),
    );
    // Direct colors: 16 bits in runs, 32 bits in parts, without padding, and as they are.
    let direct = |row: i32, packing: i32, depth: i32, parts: i32, w: i32| {
        joined(&[
            &big(&[0, 0xff]),
            &pixel_map(row, [w, 1], packing, depth, parts),
        ])
    };
    p.add(
        0x9a,
        &[],
        &joined(&[
            &direct(8, 3, 16, 3, 4),
            &area([4, 1], 5, 35, 0),
            &[8, 1, 0x7c, 0, 0x03, 0xe0, 0xff, 0, 0x1f],
        ]),
    );
    p.add(
        0x9a,
        &[],
        &joined(&[
            &direct(8, 4, 32, 3, 2),
            &area([2, 1], 35, 35, 0),
            &[7, 5, 0xff, 0x80, 0, 0x80, 0x80, 0],
        ]),
    );
    p.add(
        0x9a,
        &[],
        &joined(&[
            &direct(8, 4, 32, 4, 2),
            &area([2, 1], 65, 35, 0),
            &[9, 7, 9, 9, 0xff, 0x80, 0, 0x80, 0x80, 0],
        ]),
    );
    p.add(
        0x9a,
        &[],
        &joined(&[
            &direct(8, 2, 32, 3, 2),
            &area([2, 1], 95, 35, 0),
            &[250, 100, 0, 0, 100, 250],
        ]),
    );
    p.add(
        0x9a,
        &[],
        &joined(&[
            &direct(8, 1, 32, 3, 2),
            &area([2, 1], 125, 35, 0),
            &[0, 10, 200, 90, 0, 200, 10, 90],
        ]),
    );
    // A mask, and a part of the picture.
    let mask = big(&[10, 35, 160, 45, 170]);
    let map = joined(&[&pixel_map(8, size, 0, 8, 1), &color_table(0)]);
    p.add(
        0x99,
        &[],
        &joined(&[&map, &big(&[0, 1, 2, 2, 35, 155, 55, 180, 0]), &mask, &rows]),
    );
    // Patterns made of a picture and of a color.
    let dots = [0xff; 8];
    let map = joined(&[&pixel_map(8, size, 0, 8, 1), &color_table(0)]);
    p.add(0x14, &[1], &joined(&[&dots, &map, &rows]))
        .put(0x34, &[60, 5, 80, 30]);
    p.add(0x13, &[2], &joined(&[&dots, &[90, 0, 200, 0, 10, 0]]))
        .put(0x31, &[60, 35, 80, 60]);
    p.add(0x12, &[0], &[0xf0; 8]).put(0x32, &[60, 65, 80, 90]);
    // A picture that QuickTime packed
    let inner = png(&ImageData {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 255, 0, 160, 0, 255],
    });
    let mut data = big(&[0]);
    for v in [20, 0, 0, 0, 20, 0, 100, 60, 1] {
        data.extend(big(&[v, 0]));
    }
    data.extend(big(&[0, 0, 0, 0, 1, 2, 0, 0, 0, 1, 2, 0, 0, 0, 0]));
    data.extend(big(&[0, 8, 0, 0]));
    data.extend(&inner);
    p.add(0x8200, &[0, data.len() as i32], &data);
    expect_steps("pict-pixels.pict", &p.finish());
}

#[test]
fn pict_of_the_first_version() {
    let mut bytes = big(&[0, 10, 20, 110, 220]);
    bytes.extend([
        0x11, 1, 0x0a, 0xaa, 0x55, 0xaa, 0x55, 0xaa, 0x55, 0xaa, 0x55,
    ]);
    bytes.push(0x54);
    bytes.extend(big(&[10, 20, 110, 220]));
    bytes.push(0x38);
    bytes.push(0x31);
    bytes.extend(big(&[50, 60, 70, 100]));
    bytes.push(0xff);
    expect_steps("pict-first.pict", &bytes);
}

#[test]
fn pict_text() {
    let mut p = Pict::default();
    let mut name = big(&[12, 99]);
    name.extend(b"\x09Noto Sans");
    p.add(0x2c, &[], &name).put(0x03, &[99]).put(0x0d, &[14]);
    p.front([150, 0, 50])
        .add(0x28, &[20, 10], b"\x05\x80bc\x07d");
    p.add(0x04, &[], &[5]).add(0x2b, &[], b"\x0a\x14\x04next");
    p.add(0x04, &[], &[2]).add(0x29, &[], b"\x32\x02on");
    p.add(0x2a, &[], b"\x14\x04down").put(0x0d, &[0]);
    p.add(0x28, &[90, 10], b"\x05plain");
    expect_steps("pict-text.pict", &p.finish());
}

#[test]
fn packed_bitmaps() {
    let (header, bits) = bitmap(4, 4, quarters);
    let bytes = joined(&[&header, &bits]);
    let made = ImageData::decode_bitmap(&bytes).unwrap();
    expect(AREA, "bitmap.dib", &bytes);
    expect(AREA, "bitmap.dib.png", png(&made));
    assert!(ImageData::decode_bitmap(&bytes[..30]).is_none());
}

/// The pixels of files that are kept as they are, as they are easy to read and to change.
fn expect_kept(names: &[&str]) {
    for name in names {
        let name = format!("svg-{name}.svg");
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/interop")
            .join(AREA)
            .join(&name);
        expect_picture(&name, &std::fs::read(path).unwrap());
    }
}

#[test]
fn svg_shapes() {
    expect_kept(&[
        "shapes", "paths", "strokes", "colors", "css", "groups", "bounds", "ratio",
    ]);
}

#[test]
fn svg_paint_and_layers() {
    expect_kept(&["gradients", "patterns", "clips", "masks", "markers"]);
}

#[test]
fn svg_copies_and_pictures() {
    expect_kept(&["use", "nested", "images"]);
}

#[test]
fn svg_effects() {
    expect_kept(&["filters", "surfaces", "blends"]);
}

/// Files as Office, drawing programs and chart libraries write them.
#[test]
fn svg_of_programs() {
    expect_kept(&["icon", "illustrator", "figma", "inkscape", "chart"]);
}

#[test]
fn svg_text() {
    expect_kept(&["text", "text-paint", "text-vertical", "labels"]);
}
