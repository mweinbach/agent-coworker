//! Windows metafiles (EMF and WMF), which older Office files embed for charts, equations, and
//! drawings. The records are replayed into drawing steps, so nothing is read past the file's own
//! bytes. EMF+ drawing is skipped; most files that have it repeat the picture in plain EMF.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::fonts::FontBook;
use super::image::ImageData;
use super::text::{ParagraphOptions, TextRun, TextStyle, layout_paragraph};
use super::{
    Color, Fill, GradientStop, LineCap, LineJoin, Op, Page, Path, PathBuilder, Rect, Stroke,
    Transform, pattern,
};

const MAX_RECORDS: usize = 200_000;
const MAX_POINTS: usize = 2_000_000;
const MAX_OPS: usize = 100_000;
const MAX_OBJECTS: usize = 65_536;
const MAX_SAVED: usize = 256;
const MAX_CLIPS: usize = 8;
const MAX_TEXT: usize = 4_096;
/// Longest side of the picture in points.
const MAX_SIDE: f32 = 3_000.0;

pub(super) fn is_emf(bytes: &[u8]) -> bool {
    bytes.starts_with(&[1, 0, 0, 0]) && bytes.get(40..44) == Some(b" EMF")
}

pub(super) fn is_wmf(bytes: &[u8]) -> bool {
    bytes.starts_with(&PLACEABLE)
        || (matches!(bytes.get(..4), Some([1 | 2, 0, 9, 0]))
            && matches!(bytes.get(4..6), Some([0, 1 | 3])))
}

const PLACEABLE: [u8; 4] = [0xd7, 0xcd, 0xc6, 0x9a];

/// Reads little-endian values. Every method returns `None` past the end.
#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn array<const N: usize>(self, at: usize) -> Option<[u8; N]> {
        self.0.get(at..)?.first_chunk().copied()
    }
    fn u8(self, at: usize) -> Option<u8> {
        self.0.get(at).copied()
    }
    fn u16(self, at: usize) -> Option<u16> {
        self.array(at).map(u16::from_le_bytes)
    }
    fn i16(self, at: usize) -> Option<i16> {
        self.array(at).map(i16::from_le_bytes)
    }
    fn u32(self, at: usize) -> Option<u32> {
        self.array(at).map(u32::from_le_bytes)
    }
    fn size(self, at: usize) -> Option<usize> {
        usize::try_from(self.u32(at)?).ok()
    }
    fn i32(self, at: usize) -> Option<f32> {
        self.array(at).map(|b| i32::from_le_bytes(b) as f32)
    }
    fn f32(self, at: usize) -> Option<f32> {
        self.array(at)
            .map(f32::from_le_bytes)
            .filter(|v| v.is_finite())
    }
    fn part(self, at: usize, len: usize) -> Option<&'a [u8]> {
        self.0.get(at..at.checked_add(len)?)
    }
    /// `0x00BBGGRR`
    fn color(self, at: usize) -> Option<Color> {
        let [r, g, b, _] = self.array(at)?;
        Some(Color::rgb(r, g, b))
    }
    fn transform(self, at: usize) -> Option<Transform> {
        Some(Transform::from_row(
            self.f32(at)?,
            self.f32(at + 4)?,
            self.f32(at + 8)?,
            self.f32(at + 12)?,
            self.f32(at + 16)?,
            self.f32(at + 20)?,
        ))
    }
    /// `count` points of 16-bit or 32-bit coordinates.
    fn points(self, at: usize, count: usize, short: bool) -> Option<Vec<(f32, f32)>> {
        let step = if short { 4 } else { 8 };
        let data = Bytes(self.part(at, count.checked_mul(step)?)?);
        (0..count)
            .map(|i| {
                Some(if short {
                    (f32::from(data.i16(i * 4)?), f32::from(data.i16(i * 4 + 2)?))
                } else {
                    (data.i32(i * 8)?, data.i32(i * 8 + 4)?)
                })
            })
            .collect()
    }
    /// Left, top, right, and bottom.
    fn edges(self, at: usize) -> Option<[f32; 4]> {
        Some([
            self.i32(at)?,
            self.i32(at + 4)?,
            self.i32(at + 8)?,
            self.i32(at + 12)?,
        ])
    }
}

#[derive(Clone)]
struct Pen {
    /// `None` draws nothing.
    color: Option<Color>,
    /// Logical units. Zero for the thinnest line.
    width: f32,
    /// In multiples of the line width.
    dash: Vec<f32>,
    cap: LineCap,
    join: LineJoin,
}

impl Pen {
    fn new(color: Color, style: u32, width: f32) -> Self {
        let dash = match style & 0xf {
            1 => vec![3.0, 1.0],
            2 => vec![1.0, 1.0],
            3 => vec![3.0, 1.0, 1.0, 1.0],
            4 => vec![3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            _ => Vec::new(),
        };
        Self {
            color: (style & 0xf != 5).then_some(color),
            width: width.abs(),
            dash,
            cap: match style & 0xf00 {
                0x100 => LineCap::Square,
                0x200 => LineCap::Butt,
                _ => LineCap::Round,
            },
            join: match style & 0xf000 {
                0x1000 => LineJoin::Bevel,
                0x2000 => LineJoin::Miter,
                _ => LineJoin::Round,
            },
        }
    }
}

#[derive(Clone)]
enum Brush {
    None,
    Solid(Color),
    Hatch(&'static str, Color),
    Picture(Arc<ImageData>),
}

impl Brush {
    fn new(style: u32, color: Color, hatch: u32) -> Self {
        match style {
            0 => Self::Solid(color),
            2 => Self::Hatch(
                match hatch {
                    0 => "horz",
                    1 => "vert",
                    2 => "dnDiag",
                    3 => "upDiag",
                    4 => "cross",
                    _ => "diagCross",
                },
                color,
            ),
            _ => Self::None,
        }
    }
}

#[derive(Clone)]
struct Font {
    family: String,
    /// Logical units. Negative for the letter size, positive for the line height.
    height: f32,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    /// Degrees counterclockwise.
    angle: f32,
}

impl Font {
    /// Reads a LOGFONT with 32-bit (EMF) or 16-bit (WMF) numbers.
    fn read(data: Bytes<'_>, wide: bool) -> Option<Self> {
        let number = |i: usize| match wide {
            true => data.i32(i * 4),
            false => data.i16(i * 2).map(f32::from),
        };
        let flags = if wide { 20 } else { 10 };
        let name = flags + 8;
        let family = if wide {
            let units = (0..32).map_while(|i| data.u16(name + i * 2).filter(|u| *u != 0));
            char::decode_utf16(units)
                .map(|c| c.unwrap_or('?'))
                .collect()
        } else {
            (0..32)
                .map_while(|i| data.u8(name + i).filter(|b| *b != 0))
                .map(windows_char)
                .collect::<String>()
        };
        Some(Self {
            family,
            height: number(0)?,
            angle: number(2)? / 10.0,
            bold: number(4)? >= 600.0,
            italic: data.u8(flags)? != 0,
            underline: data.u8(flags + 1)? != 0,
            strike: data.u8(flags + 2)? != 0,
        })
    }
}

/// Windows-1252, the usual encoding of WMF text.
fn windows_char(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '?', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '?', 'Ž', '?', '?', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '?', 'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

#[derive(Clone)]
enum Object {
    Pen(Pen),
    Brush(Brush),
    Font(Font),
    /// Takes a slot but is not drawn with, such as a palette.
    Other,
}

#[derive(Clone)]
struct State {
    world: Transform,
    mode: u32,
    window: (f32, f32),
    window_size: (f32, f32),
    viewport: (f32, f32),
    viewport_size: (f32, f32),
    pen: Pen,
    brush: Brush,
    font: Font,
    text_color: Color,
    back_color: Color,
    opaque: bool,
    align: u32,
    even_odd: bool,
    position: (f32, f32),
    clips: Vec<Rc<Path>>,
}

struct Player {
    /// From device pixels to points.
    to_page: Transform,
    /// Device pixels per millimeter, for the fixed map modes.
    per_mm: (f32, f32),
    state: State,
    saved: Vec<State>,
    objects: HashMap<u32, Object>,
    /// Open between BeginPath and EndPath. Points are already on the page.
    recording: Option<PathBuilder>,
    finished: Option<Path>,
    ops: Vec<Op>,
    /// Steps drawn since the clip last changed.
    pending: Vec<Op>,
    points: usize,
    /// The place of the last black mask in `pending` and where it was drawn.
    mask: Option<(usize, Transform, ImageData)>,
}

impl Player {
    fn new(to_page: Transform, per_mm: (f32, f32)) -> Self {
        Self {
            to_page,
            per_mm,
            state: State {
                world: Transform::identity(),
                mode: 1,
                window: (0.0, 0.0),
                window_size: (1.0, 1.0),
                viewport: (0.0, 0.0),
                viewport_size: (1.0, 1.0),
                pen: Pen::new(Color::BLACK, 0, 0.0),
                brush: Brush::Solid(Color::WHITE),
                font: Font {
                    family: "Arial".into(),
                    height: -12.0,
                    bold: false,
                    italic: false,
                    underline: false,
                    strike: false,
                    angle: 0.0,
                },
                text_color: Color::BLACK,
                back_color: Color::WHITE,
                opaque: true,
                align: 0,
                even_odd: true,
                position: (0.0, 0.0),
                clips: Vec::new(),
            },
            saved: Vec::new(),
            objects: HashMap::new(),
            recording: None,
            finished: None,
            ops: Vec::new(),
            pending: Vec::new(),
            points: 0,
            mask: None,
        }
    }

    /// From logical units to points.
    fn transform(&self) -> Transform {
        let s = &self.state;
        let ratio = |view: f32, window: f32| if window == 0.0 { 1.0 } else { view / window };
        let fixed = |unit: f32| (self.per_mm.0 * unit, -self.per_mm.1 * unit);
        let (sx, sy) = match s.mode {
            2 => fixed(0.1),
            3 => fixed(0.01),
            4 => fixed(0.254),
            5 => fixed(0.0254),
            6 => fixed(25.4 / 1440.0),
            7 | 8 => {
                let sx = ratio(s.viewport_size.0, s.window_size.0);
                let sy = ratio(s.viewport_size.1, s.window_size.1);
                if s.mode == 7 {
                    let both = sx.abs().min(sy.abs());
                    (both.copysign(sx), both.copysign(sy))
                } else {
                    (sx, sy)
                }
            }
            _ => (1.0, 1.0),
        };
        let to_device = Transform::from_row(
            sx,
            0.0,
            0.0,
            sy,
            s.viewport.0 - s.window.0 * sx,
            s.viewport.1 - s.window.1 * sy,
        );
        s.world.post_concat(to_device).post_concat(self.to_page)
    }

    fn flush(&mut self) {
        self.mask = None;
        let mut ops = std::mem::take(&mut self.pending);
        if ops.is_empty() {
            return;
        }
        for clip in self.state.clips.iter().rev() {
            ops = vec![Op::Group {
                transform: Transform::identity(),
                clip: Some(clip.as_ref().clone()),
                opacity: 1.0,
                ops,
            }];
        }
        self.ops.append(&mut ops);
    }

    fn push(&mut self, op: Op) {
        self.mask = None;
        if self.ops.len() + self.pending.len() < MAX_OPS {
            self.pending.push(op);
        }
    }

    fn save(&mut self) {
        if self.saved.len() < MAX_SAVED {
            self.saved.push(self.state.clone());
        }
    }

    /// A negative number counts back from the newest saved state; a positive one from the first.
    fn restore(&mut self, which: i32) {
        let len = self.saved.len();
        let keep = if which < 0 {
            len.checked_sub(which.unsigned_abs() as usize)
        } else {
            (which as usize).checked_sub(1)
        };
        if let Some(keep) = keep.filter(|k| *k < len) {
            self.flush();
            self.saved.truncate(keep + 1);
            if let Some(state) = self.saved.pop() {
                self.state = state;
            }
        }
    }

    fn select(&mut self, index: u32) {
        let object = if index & 0x8000_0000 == 0 {
            self.objects.get(&index).cloned()
        } else {
            let gray = |v| Object::Brush(Brush::Solid(Color::rgb(v, v, v)));
            match index & 0x7fff_ffff {
                0 => Some(gray(255)),
                1 => Some(gray(192)),
                2 => Some(gray(128)),
                3 => Some(gray(64)),
                4 | 18 => Some(gray(0)),
                5 => Some(Object::Brush(Brush::None)),
                6 => Some(Object::Pen(Pen::new(Color::WHITE, 0, 0.0))),
                7 | 19 => Some(Object::Pen(Pen::new(Color::BLACK, 0, 0.0))),
                8 => Some(Object::Pen(Pen::new(Color::BLACK, 5, 0.0))),
                _ => None,
            }
        };
        match object {
            Some(Object::Pen(pen)) => self.state.pen = pen,
            Some(Object::Brush(brush)) => self.state.brush = brush,
            Some(Object::Font(font)) => self.state.font = font,
            Some(Object::Other) | None => {}
        }
    }

    fn insert(&mut self, index: u32, object: Object) {
        if self.objects.len() < MAX_OBJECTS {
            self.objects.insert(index, object);
        }
    }

    fn fill(&self) -> Option<Fill> {
        match &self.state.brush {
            Brush::None => None,
            Brush::Solid(color) => Some(Fill::Solid(*color)),
            Brush::Hatch(name, color) => {
                let back = if self.state.opaque {
                    self.state.back_color
                } else {
                    Color {
                        a: 0,
                        ..Color::WHITE
                    }
                };
                pattern::fill(name, *color, back)
            }
            Brush::Picture(image) => {
                let (sx, sy) = self.to_page.get_scale();
                Some(Fill::Tile {
                    image: image.clone(),
                    tile: Rect::new(0.0, 0.0, image.width as f32 * sx, image.height as f32 * sy),
                    smooth: true,
                })
            }
        }
    }

    fn stroke(&self) -> Option<Stroke> {
        let pen = &self.state.pen;
        let ts = self.transform();
        let scale = (ts.sx * ts.sy - ts.kx * ts.ky).abs().sqrt();
        let pixel = self.to_page.get_scale().0;
        let width = (pen.width * scale).max(pixel).max(0.25);
        Some(Stroke {
            color: pen.color?,
            width,
            dash: pen.dash.iter().map(|d| d * width.max(0.75)).collect(),
            cap: pen.cap,
            join: pen.join,
        })
    }

    /// Draws a path in logical units, or adds it to the path being recorded.
    fn draw(&mut self, path: PathBuilder, fill: bool, stroke: bool) {
        let Some(path) = path.finish().and_then(|p| p.transform(self.transform())) else {
            return;
        };
        if let Some(recording) = &mut self.recording {
            recording.push_path(&path);
        } else {
            self.paint(path, fill, stroke);
        }
    }

    fn paint(&mut self, path: Path, fill: bool, stroke: bool) {
        let fill = fill.then(|| self.fill()).flatten();
        let stroke = stroke.then(|| self.stroke()).flatten();
        if fill.is_some() || stroke.is_some() {
            self.push(Op::Path {
                path,
                fill,
                even_odd: self.state.even_odd,
                stroke,
            });
        }
    }

    /// Whether `count` more points stay within the limit.
    fn allow(&mut self, count: usize) -> bool {
        self.points = self.points.saturating_add(count);
        self.points <= MAX_POINTS
    }

    fn polygon(&mut self, points: &[(f32, f32)], close: bool) {
        self.polygons(std::iter::once(points), close);
    }

    fn polygons<'p>(&mut self, all: impl Iterator<Item = &'p [(f32, f32)]>, close: bool) {
        let mut path = PathBuilder::new();
        for points in all {
            if points.len() < 2 || !self.allow(points.len()) {
                continue;
            }
            path.move_to(points[0].0, points[0].1);
            for p in &points[1..] {
                path.line_to(p.0, p.1);
            }
            if close {
                path.close();
            }
        }
        self.draw(path, close, true);
    }

    /// Continues from the current point. In a recorded path that keeps the figure in one piece.
    fn extend(&mut self, points: &[(f32, f32)], curves: bool) {
        let Some(&last) = points.last() else { return };
        if !self.allow(points.len()) {
            return;
        }
        let ts = self.transform();
        let map = |(x, y): (f32, f32)| {
            let mut p = tiny_skia::Point::from_xy(x, y);
            ts.map_point(&mut p);
            p
        };
        let start = map(self.state.position);
        let mut fresh = PathBuilder::new();
        let recording = self.recording.is_some();
        let path = self.recording.as_mut().unwrap_or(&mut fresh);
        if path.last_point() != Some(start) {
            path.move_to(start.x, start.y);
        }
        if curves {
            for c in points.as_chunks::<3>().0 {
                let [a, b, p] = c.map(map);
                path.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y);
            }
        } else {
            for p in points {
                let p = map(*p);
                path.line_to(p.x, p.y);
            }
        }
        if !recording && let Some(path) = fresh.finish() {
            self.paint(path, false, true);
        }
        self.state.position = last;
    }

    fn move_to(&mut self, to: (f32, f32)) {
        self.state.position = to;
    }

    fn rectangle(&mut self, [l, t, r, b]: [f32; 4]) {
        self.polygon(&[(l, t), (r, t), (r, b), (l, b)], true);
    }

    fn ellipse(&mut self, [l, t, r, b]: [f32; 4]) {
        let mut path = PathBuilder::new();
        if let Some(rect) = tiny_skia::Rect::from_ltrb(l.min(r), t.min(b), l.max(r), t.max(b)) {
            path.push_oval(rect);
        }
        self.draw(path, true, true);
    }

    fn round_rectangle(&mut self, [l, t, r, b]: [f32; 4], corner: (f32, f32)) {
        const K: f32 = 0.447_715;
        let (l, r, t, b) = (l.min(r), l.max(r), t.min(b), t.max(b));
        let rx = (corner.0.abs() / 2.0).min((r - l) / 2.0);
        let ry = (corner.1.abs() / 2.0).min((b - t) / 2.0);
        let mut p = PathBuilder::new();
        p.move_to(l + rx, t);
        p.line_to(r - rx, t);
        p.cubic_to(r - rx * K, t, r, t + ry * K, r, t + ry);
        p.line_to(r, b - ry);
        p.cubic_to(r, b - ry * K, r - rx * K, b, r - rx, b);
        p.line_to(l + rx, b);
        p.cubic_to(l + rx * K, b, l, b - ry * K, l, b - ry);
        p.line_to(l, t + ry);
        p.cubic_to(l, t + ry * K, l + rx * K, t, l + rx, t);
        p.close();
        self.draw(p, true, true);
    }

    /// An arc from the direction of `from` to that of `to`, counterclockwise on screen.
    fn arc(&mut self, [l, t, r, b]: [f32; 4], from: (f32, f32), to: (f32, f32), shape: Arc3) {
        let (cx, cy) = ((l + r) / 2.0, (t + b) / 2.0);
        let (rx, ry) = ((r - l).abs() / 2.0, (b - t).abs() / 2.0);
        if rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let angle = |p: (f32, f32)| ((p.1 - cy) / ry).atan2((p.0 - cx) / rx);
        let start = angle(from);
        let mut sweep = angle(to) - start;
        if sweep >= -1e-4 {
            sweep -= std::f32::consts::TAU;
        }
        let at = |a: f32| (cx + rx * a.cos(), cy + ry * a.sin());
        let steps = 8;
        let step = sweep / steps as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut path = PathBuilder::new();
        let first = at(start);
        if shape == Arc3::Pie {
            path.move_to(cx, cy);
            path.line_to(first.0, first.1);
        } else {
            path.move_to(first.0, first.1);
        }
        for i in 0..steps {
            let (a, b) = (start + step * i as f32, start + step * (i + 1) as f32);
            let (p, q) = (at(a), at(b));
            path.cubic_to(
                p.0 - rx * k * a.sin(),
                p.1 + ry * k * a.cos(),
                q.0 + rx * k * b.sin(),
                q.1 - ry * k * b.cos(),
                q.0,
                q.1,
            );
        }
        if shape != Arc3::Open {
            path.close();
        }
        self.draw(path, shape != Arc3::Open, true);
    }

    fn clip(&mut self, path: Option<Path>, replace: bool) {
        self.flush();
        if replace {
            self.state.clips.clear();
        }
        if let Some(path) = path
            && self.state.clips.len() < MAX_CLIPS
        {
            self.state.clips.push(Rc::new(path));
        }
    }

    fn clip_rectangle(&mut self, [l, t, r, b]: [f32; 4]) {
        let path = tiny_skia::Rect::from_ltrb(l.min(r), t.min(b), l.max(r), t.max(b))
            .map(PathBuilder::from_rect)
            .and_then(|p| p.transform(self.transform()));
        self.clip(path, false);
    }

    fn text(&mut self, text: &str, at: (f32, f32), advance: Option<f32>) {
        if text.trim().is_empty() || self.recording.is_some() {
            return;
        }
        let ts = self.transform();
        let font = self.state.font.clone();
        let height = |v: f32| v * (ts.kx * ts.kx + ts.sy * ts.sy).sqrt();
        let across = (ts.sx * ts.sx + ts.ky * ts.ky).sqrt();
        let book = FontBook::shared();
        let mut size = height(font.height.abs());
        if font.height > 0.0 {
            let m = book
                .face(&font.family, font.bold, font.italic)
                .line_metrics();
            size /= (m.ascent + m.descent).max(0.5);
        }
        if font.height == 0.0 {
            size = 10.0;
        }
        if !(0.1..=MAX_SIDE).contains(&size) {
            return;
        }
        let style = TextStyle {
            family: font.family,
            size,
            bold: font.bold,
            italic: font.italic,
            underline: font.underline,
            strike: font.strike,
            color: self.state.text_color,
            ..TextStyle::default()
        };
        let layout = layout_paragraph(
            book,
            &[TextRun::new(text, style)],
            &ParagraphOptions::default(),
        );
        let Some(line) = layout.lines.first() else {
            return;
        };
        // The file's own widths win over those of a substitute font.
        let natural = line.width.max(0.01);
        let stretch = advance
            .map(|a| a * across / natural)
            .filter(|s| (0.4..=2.5).contains(s))
            .unwrap_or(1.0);
        let align = self.state.align;
        let x = match align & 6 {
            2 => -natural,
            6 => -natural / 2.0,
            _ => 0.0,
        };
        let y = match align & 24 {
            24 => -line.baseline,
            8 => -line.height,
            _ => 0.0,
        };
        let mut ops = Vec::new();
        if self.state.opaque {
            let back = Rect::new(x, y, natural, line.height);
            ops.extend(Op::fill_rect(back, self.state.back_color));
        }
        layout.draw(x, y, &mut ops);
        let origin = if align & 1 != 0 {
            self.state.position
        } else {
            at
        };
        let mut place = tiny_skia::Point::from_xy(origin.0, origin.1);
        ts.map_point(&mut place);
        let turned = ts.ky.atan2(ts.sx).to_degrees();
        // A mirrored page still shows readable text.
        let turned = if ts.sx < 0.0 && ts.ky == 0.0 {
            0.0
        } else {
            turned
        };
        self.push(Op::Group {
            transform: Transform::from_translate(place.x, place.y)
                .pre_concat(Transform::from_rotate(turned - font.angle))
                .pre_scale(stretch, 1.0),
            clip: None,
            opacity: 1.0,
            ops,
        });
        if align & 1 != 0 && across > 0.0 {
            self.state.position.0 += natural * stretch / across;
        }
    }

    /// Draws a picture into the box at `(x, y)` of size `(w, h)` in logical units.
    fn picture(&mut self, image: ImageData, crop: Option<Rect>, to: [f32; 4], rop: u32) {
        let [x, y, w, h] = to;
        let place = self
            .transform()
            .pre_concat(Transform::from_row(w, 0.0, 0.0, h, x, y));
        let picture = |image: ImageData| Op::Group {
            transform: place,
            clip: None,
            opacity: 1.0,
            ops: vec![Op::Image {
                image: Arc::new(image),
                rect: Rect::new(0.0, 0.0, 1.0, 1.0),
                crop,
                opacity: 1.0,
            }],
        };
        match rop {
            // SRCAND: a mask that is black where the next picture goes.
            0x0088_00c6 => {
                let mut black = image.clone();
                for p in black.rgba.as_chunks_mut::<4>().0 {
                    let light = p[..3].iter().map(|c| u16::from(*c)).sum::<u16>() / 3;
                    *p = [0, 0, 0, 255 - light as u8];
                }
                self.push(picture(black));
                self.mask = Some((self.pending.len().saturating_sub(1), place, image));
            }
            // SRCPAINT and SRCINVERT: the picture for that mask.
            0x00ee_0086 | 0x0066_0046 => {
                let mut image = image;
                match self.mask.take() {
                    Some((at, under, mask))
                        if under == place
                            && (mask.width, mask.height) == (image.width, image.height)
                            && at + 1 == self.pending.len() =>
                    {
                        self.pending.pop();
                        let masks = mask.rgba.as_chunks::<4>().0;
                        for (p, m) in image.rgba.as_chunks_mut::<4>().0.iter_mut().zip(masks) {
                            p[3] = 255 - m[0];
                        }
                    }
                    _ => {
                        // Black adds nothing to what is below.
                        for p in image.rgba.as_chunks_mut::<4>().0 {
                            p[3] = p[0].max(p[1]).max(p[2]);
                        }
                    }
                }
                self.push(picture(image));
            }
            _ => self.push(picture(image)),
        }
    }

    /// A blit without a picture: a filled box.
    fn blit_brush(&mut self, [x, y, w, h]: [f32; 4], rop: u32) {
        let fill = match rop {
            0x0000_0042 => Some(Fill::Solid(Color::BLACK)),
            0x00ff_0062 => Some(Fill::Solid(Color::WHITE)),
            0x00f0_0021 => self.fill(),
            _ => None,
        };
        let path =
            tiny_skia::Rect::from_ltrb(x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h))
                .map(PathBuilder::from_rect)
                .and_then(|p| p.transform(self.transform()));
        if let (Some(path), Some(_)) = (path, &fill) {
            self.push(Op::Path {
                path,
                fill,
                even_odd: false,
                stroke: None,
            });
        }
    }

    fn finish(mut self, width: f32, height: f32) -> Result<Page, String> {
        self.flush();
        if self.ops.is_empty() {
            return Err("The metafile has no drawing that can be shown.".into());
        }
        let mut page = Page::new(width, height);
        page.background = Color {
            a: 0,
            ..Color::WHITE
        };
        page.ops = self.ops;
        Ok(page)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Arc3 {
    Open,
    Chord,
    Pie,
}

/// Decodes a bitmap stored as a header with colors, then pixels.
fn bitmap(header: &[u8], pixels: &[u8]) -> Option<ImageData> {
    let info = Bytes(header);
    // Embedded PNG and JPEG
    if info.u32(0)? >= 40 && matches!(info.u32(16)?, 4 | 5) {
        return ImageData::decode(pixels).ok();
    }
    let offset = 14 + header.len();
    let mut file = Vec::with_capacity(offset + pixels.len());
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&u32::try_from(offset + pixels.len()).ok()?.to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&u32::try_from(offset).ok()?.to_le_bytes());
    file.extend_from_slice(header);
    file.extend_from_slice(pixels);
    ImageData::decode(&file).ok()
}

/// Length of the header and color table of a packed bitmap.
fn header_length(data: Bytes<'_>) -> Option<usize> {
    let size = data.size(0)?;
    if size == 12 {
        let bits = data.u16(10)?;
        let colors = if bits <= 8 { 1usize << bits } else { 0 };
        return Some(12 + colors * 3);
    }
    let bits = data.u16(14)?;
    let used = data.size(32)?;
    let colors = match (used, bits) {
        (0, ..=8) => 1usize << bits,
        (used, _) => used.min(256),
    };
    let masks = if size == 40 && data.u32(16)? == 3 {
        12
    } else {
        0
    };
    size.checked_add(masks + colors * 4)
}

pub(super) fn packed_bitmap(data: &[u8]) -> Option<ImageData> {
    let (header, pixels) = data.split_at_checked(header_length(Bytes(data))?)?;
    bitmap(header, pixels)
}

/// Pixels with their own transparency, which the usual decoder ignores.
fn bitmap_with_alpha(header: &[u8], pixels: &[u8]) -> Option<ImageData> {
    let info = Bytes(header);
    let mut image = bitmap(header, pixels)?;
    if info.u16(14)? != 32 || info.u32(16)? != 0 {
        return Some(image);
    }
    let top_down = info.i32(8)? < 0.0;
    let row = image.width as usize * 4;
    let height = image.height as usize;
    for (y, out) in image.rgba.chunks_exact_mut(row).enumerate() {
        let from = if top_down { y } else { height - 1 - y };
        let source = pixels.get(from * row..(from + 1) * row)?;
        for (out, p) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(source.as_chunks::<4>().0)
        {
            let [b, g, r, a] = *p;
            let straight = |c: u8| (u16::from(c) * 255 / u16::from(a.max(1))).min(255) as u8;
            *out = [straight(r), straight(g), straight(b), a];
        }
    }
    Some(image)
}

/// The part of the picture that a blit reads, or `None` for all of it.
fn source_area(image: &ImageData, [x, y, w, h]: [f32; 4]) -> Option<Rect> {
    let (width, height) = (image.width as f32, image.height as f32);
    let whole = x == 0.0 && y == 0.0 && w == width && h == height;
    if whole || w <= 0.0 || h <= 0.0 || x < 0.0 || y < 0.0 || x + w > width || y + h > height {
        return None;
    }
    Some(Rect::new(x / width, y / height, w / width, h / height))
}

/// Replays a metafile into one page of its natural size.
pub(super) fn to_page(bytes: &[u8]) -> Result<Page, String> {
    let page = if is_emf(bytes) {
        play_emf(bytes)
    } else {
        play_wmf(bytes)
    };
    page.ok_or("The metafile is damaged.")?
}

fn play_emf(bytes: &[u8]) -> Option<Result<Page, String>> {
    let data = Bytes(bytes);
    let bounds = data.edges(8)?;
    let frame = data.edges(24)?;
    let device = (data.i32(72)?, data.i32(76)?);
    let size_mm = (data.i32(80)?, data.i32(84)?);
    let per_mm = |pixels: f32, mm: f32| {
        if pixels > 0.0 && mm > 0.0 {
            pixels / mm
        } else {
            96.0 / 25.4
        }
    };
    let per_mm = (per_mm(device.0, size_mm.0), per_mm(device.1, size_mm.1));
    let [mut l, mut t, mut r, mut b] = [
        frame[0] / 100.0 * per_mm.0,
        frame[1] / 100.0 * per_mm.1,
        frame[2] / 100.0 * per_mm.0,
        frame[3] / 100.0 * per_mm.1,
    ];
    if r - l < 1.0 || b - t < 1.0 {
        [l, t, r, b] = [bounds[0], bounds[1], bounds[2] + 1.0, bounds[3] + 1.0];
    }
    if r - l < 1.0 || b - t < 1.0 {
        return None;
    }
    let mut width = (r - l) / per_mm.0 / 25.4 * 72.0;
    let mut height = (b - t) / per_mm.1 / 25.4 * 72.0;
    let shrink = (MAX_SIDE / width.max(height)).min(1.0);
    width *= shrink;
    height *= shrink;
    let to_page = Transform::from_row(
        width / (r - l),
        0.0,
        0.0,
        height / (b - t),
        -l * width / (r - l),
        -t * height / (b - t),
    );
    let mut player = Player::new(to_page, per_mm);
    let mut at = 0usize;
    for _ in 0..MAX_RECORDS {
        let (Some(kind), Some(size)) = (data.u32(at), data.size(at + 4)) else {
            break;
        };
        if size < 8 || kind == 14 {
            break;
        }
        let Some(record) = data.part(at, size) else {
            break;
        };
        // A record that does not make sense is skipped, as Windows does.
        let _ = emf_record(&mut player, kind, Bytes(record));
        at += size;
    }
    Some(player.finish(width, height))
}

fn emf_record(p: &mut Player, kind: u32, r: Bytes<'_>) -> Option<()> {
    let pair = |at: usize| Some((r.i32(at)?, r.i32(at + 4)?));
    match kind {
        // Shapes with one list of points
        2..=6 | 85..=89 => {
            let short = kind >= 85;
            let points = r.points(28, r.size(24)?, short)?;
            match if short { kind - 83 } else { kind } {
                2 => {
                    let start = *points.first()?;
                    let before = p.state.position;
                    p.state.position = start;
                    p.extend(&points[1..], true);
                    p.state.position = before;
                }
                3 => p.polygon(&points, true),
                4 => p.polygon(&points, false),
                5 => p.extend(&points, true),
                _ => p.extend(&points, false),
            }
        }
        // Shapes with several
        7 | 8 | 90 | 91 => {
            let groups = r.size(24)?;
            let points = r.points(
                32usize.checked_add(groups.checked_mul(4)?)?,
                r.size(28)?,
                kind >= 90,
            )?;
            let mut rest = points.as_slice();
            let mut parts = Vec::new();
            for i in 0..groups {
                let (part, after) = rest.split_at_checked(r.size(32 + i * 4)?)?;
                parts.push(part);
                rest = after;
            }
            p.polygons(parts.into_iter(), matches!(kind, 8 | 91));
        }
        9 => p.state.window_size = pair(8)?,
        10 => p.state.window = pair(8)?,
        11 => p.state.viewport_size = pair(8)?,
        12 => p.state.viewport = pair(8)?,
        17 => p.state.mode = r.u32(8)?,
        18 => p.state.opaque = r.u32(8)? == 2,
        19 => p.state.even_odd = r.u32(8)? != 2,
        22 => p.state.align = r.u32(8)?,
        24 => p.state.text_color = r.color(8)?,
        25 => p.state.back_color = r.color(8)?,
        27 => p.move_to(pair(8)?),
        30 => p.clip_rectangle(r.edges(8)?),
        31 | 32 => {
            let ratio = |at: usize| Some(r.i32(at)? / r.i32(at + 4).filter(|v| *v != 0.0)?);
            let (x, y) = (ratio(8)?, ratio(16)?);
            let size = if kind == 31 {
                &mut p.state.viewport_size
            } else {
                &mut p.state.window_size
            };
            *size = (size.0 * x, size.1 * y);
        }
        33 => p.save(),
        34 => p.restore(r.i32(8)? as i32),
        35 => p.state.world = r.transform(8)?,
        36 => {
            let change = r.transform(8)?;
            p.state.world = match r.u32(32)? {
                1 => Transform::identity(),
                2 => p.state.world.pre_concat(change),
                3 => p.state.world.post_concat(change),
                _ => change,
            };
        }
        37 => p.select(r.u32(8)?),
        38 => {
            let pen = Pen::new(r.color(24)?, r.u32(12)?, r.i32(16)?);
            p.insert(r.u32(8)?, Object::Pen(pen));
        }
        39 => {
            let brush = Brush::new(r.u32(12)?, r.color(16)?, r.u32(20)?);
            p.insert(r.u32(8)?, Object::Brush(brush));
        }
        40 => {
            p.objects.remove(&r.u32(8)?);
        }
        42 => p.ellipse(r.edges(8)?),
        43 => p.rectangle(r.edges(8)?),
        44 => p.round_rectangle(r.edges(8)?, pair(24)?),
        45..=47 => {
            let shape = [Arc3::Open, Arc3::Chord, Arc3::Pie][kind as usize - 45];
            p.arc(r.edges(8)?, pair(24)?, pair(32)?, shape);
        }
        54 => p.extend(&[pair(8)?], false),
        59 => p.recording = Some(PathBuilder::new()),
        60 => p.finished = p.recording.take().and_then(PathBuilder::finish),
        61 => {
            if let Some(path) = &mut p.recording {
                path.close();
            }
        }
        62..=64 => {
            if let Some(path) = p.finished.take() {
                p.paint(path, kind != 64, kind != 62);
            }
        }
        67 => {
            let path = p.finished.take();
            p.clip(path, r.u32(8)? == 5);
        }
        68 => {
            p.recording = None;
            p.finished = None;
        }
        75 => {
            let (length, mode) = (r.size(8)?, r.u32(12)?);
            let mut path = PathBuilder::new();
            if length >= 32 {
                // The rectangles are in device pixels.
                for i in 0..r.size(24)?.min(10_000) {
                    let [l, t, right, b] = r.edges(48 + i * 16)?;
                    if let Some(rect) = tiny_skia::Rect::from_ltrb(l, t, right, b) {
                        path.push_rect(rect);
                    }
                }
            }
            let path = path.finish().and_then(|path| path.transform(p.to_page));
            if matches!(mode, 1 | 5) {
                p.clip(path, mode == 5);
            }
        }
        // BitBlt, StretchBlt, MaskBlt, and AlphaBlend
        76 | 77 | 78 | 114 => {
            let to = [r.i32(24)?, r.i32(28)?, r.i32(32)?, r.i32(36)?];
            let rop = r.u32(40)?;
            let (header, header_len) = (r.size(84)?, r.size(88)?);
            let (pixels, pixels_len) = (r.size(92)?, r.size(96)?);
            if header_len == 0 {
                p.blit_brush(to, rop);
                return Some(());
            }
            let (header, pixels) = (r.part(header, header_len)?, r.part(pixels, pixels_len)?);
            let from = (r.i32(44)?, r.i32(48)?);
            let from_size = if matches!(kind, 77 | 114) {
                (r.i32(100)?, r.i32(104)?)
            } else {
                (to[2], to[3])
            };
            let from = [from.0, from.1, from_size.0, from_size.1];
            if kind == 114 {
                // The third byte is the opacity; the fourth tells whether pixels have their own.
                let mut image = if rop >> 24 == 1 {
                    bitmap_with_alpha(header, pixels)?
                } else {
                    bitmap(header, pixels)?
                };
                let opacity = (rop >> 16) & 0xff;
                for pixel in image.rgba.as_chunks_mut::<4>().0 {
                    pixel[3] = (u32::from(pixel[3]) * opacity / 255) as u8;
                }
                let crop = source_area(&image, from);
                p.picture(image, crop, to, 0);
            } else {
                let image = bitmap(header, pixels)?;
                let crop = source_area(&image, from);
                p.picture(image, crop, to, rop);
            }
        }
        // StretchDIBits
        81 => {
            let image = bitmap(
                r.part(r.size(48)?, r.size(52)?)?,
                r.part(r.size(56)?, r.size(60)?)?,
            )?;
            let to = [r.i32(24)?, r.i32(28)?, r.i32(72)?, r.i32(76)?];
            let (w, h) = (r.i32(40)?, r.i32(44)?);
            // Rows are counted from the bottom.
            let y = image.height as f32 - r.i32(36)? - h;
            let crop = source_area(&image, [r.i32(32)?, y, w, h]);
            p.picture(image, crop, to, r.u32(68)?);
        }
        82 => {
            let font = Font::read(Bytes(r.0.get(12..)?), true)?;
            p.insert(r.u32(8)?, Object::Font(font));
        }
        83 | 84 => {
            let at = pair(36)?;
            let count = r.size(44)?.min(MAX_TEXT);
            let options = r.u32(52)?;
            let offset = r.size(48)?;
            // Glyph numbers only make sense in the original font.
            if options & 0x10 != 0 {
                return None;
            }
            if options & 2 != 0 {
                let [l, t, right, b] = r.edges(56)?;
                let back = std::mem::replace(&mut p.state.brush, Brush::Solid(p.state.back_color));
                p.blit_brush([l, t, right - l, b - t], 0x00f0_0021);
                p.state.brush = back;
            }
            let text: String = if kind == 84 {
                let units = Bytes(r.part(offset, count * 2)?);
                char::decode_utf16((0..count).filter_map(|i| units.u16(i * 2)))
                    .map(|c| c.unwrap_or('?'))
                    .collect()
            } else {
                r.part(offset, count)?
                    .iter()
                    .map(|b| windows_char(*b))
                    .collect()
            };
            let widths = r.size(72)?;
            let advance = (widths != 0)
                .then(|| {
                    (0..count)
                        .map(|i| r.i32(widths + i * 4))
                        .sum::<Option<f32>>()
                })
                .flatten()
                .filter(|a| *a > 0.0);
            p.text(&text, at, advance);
        }
        93 | 94 => {
            let image = bitmap(
                r.part(r.size(16)?, r.size(20)?)?,
                r.part(r.size(24)?, r.size(28)?)?,
            )?;
            p.insert(r.u32(8)?, Object::Brush(Brush::Picture(Arc::new(image))));
        }
        95 => {
            let style = r.u32(28)?;
            let mut pen = Pen::new(r.color(40)?, style, r.i32(32)?);
            if r.u32(36)? == 1 {
                pen.color = None;
            }
            if style & 0xf == 7 {
                let width = pen.width.max(1.0);
                pen.dash = (0..r.size(48)?.min(16))
                    .map(|i| Some(r.i32(52 + i * 4)? / width))
                    .collect::<Option<_>>()?;
            }
            p.insert(r.u32(8)?, Object::Pen(pen));
        }
        118 => gradient(p, r)?,
        _ => {}
    }
    Some(())
}

fn gradient(p: &mut Player, r: Bytes<'_>) -> Option<()> {
    let (vertices, shapes) = (r.size(24)?, r.size(28)?);
    let mode = r.u32(32)?;
    let vertex = |i: usize| {
        let at = 36usize.checked_add(i.checked_mul(16)?)?;
        let channel = |c: usize| Some((r.u16(at + 8 + c * 2)? >> 8) as u8);
        let color = Color::rgb(channel(0)?, channel(1)?, channel(2)?);
        (i < vertices).then_some(((r.i32(at)?, r.i32(at + 4)?), color))
    };
    let list = 36usize.checked_add(vertices.checked_mul(16)?)?;
    let ts = p.transform();
    for i in 0..shapes.min(MAX_OPS) {
        let (points, fill) = if mode == 2 {
            let corner = |c: usize| vertex(r.size(list + i * 12 + c * 4)?);
            let (a, b, c) = (corner(0)?, corner(1)?, corner(2)?);
            let mean = |f: fn(Color) -> u8| {
                ((u16::from(f(a.1)) + u16::from(f(b.1)) + u16::from(f(c.1))) / 3) as u8
            };
            let color = Color::rgb(mean(|c| c.r), mean(|c| c.g), mean(|c| c.b));
            (vec![a.0, b.0, c.0], Fill::Solid(color))
        } else {
            let (a, b) = (
                vertex(r.size(list + i * 8)?)?,
                vertex(r.size(list + i * 8 + 4)?)?,
            );
            let end = if mode == 0 {
                (b.0.0, a.0.1)
            } else {
                (a.0.0, b.0.1)
            };
            let map = |(x, y): (f32, f32)| {
                let mut p = tiny_skia::Point::from_xy(x, y);
                ts.map_point(&mut p);
                (p.x, p.y)
            };
            let fill = Fill::Linear {
                from: map(a.0),
                to: map(end),
                stops: vec![
                    GradientStop {
                        offset: 0.0,
                        color: a.1,
                    },
                    GradientStop {
                        offset: 1.0,
                        color: b.1,
                    },
                ],
            };
            let (l, t, right, bottom) = (a.0.0, a.0.1, b.0.0, b.0.1);
            (vec![(l, t), (right, t), (right, bottom), (l, bottom)], fill)
        };
        let mut path = PathBuilder::new();
        path.move_to(points[0].0, points[0].1);
        for q in &points[1..] {
            path.line_to(q.0, q.1);
        }
        path.close();
        if let Some(path) = path.finish().and_then(|path| path.transform(ts)) {
            p.push(Op::Path {
                path,
                fill: Some(fill),
                even_odd: false,
                stroke: None,
            });
        }
    }
    Some(())
}

fn play_wmf(bytes: &[u8]) -> Option<Result<Page, String>> {
    let data = Bytes(bytes);
    let mut frame = None;
    let mut start = 0;
    if bytes.starts_with(&PLACEABLE) {
        let edge = |i: usize| data.i16(6 + i * 2).map(f32::from);
        let (l, t, r, b) = (edge(0)?, edge(1)?, edge(2)?, edge(3)?);
        let inch = f32::from(data.u16(14)?.max(1));
        frame = Some(((r - l).abs() / inch * 72.0, (b - t).abs() / inch * 72.0));
        start = 22;
    }
    start += usize::from(data.u16(start + 2)?) * 2;

    // Everything is placed relative to the first window, which is the picture's own area.
    let (mut origin, mut size) = (None, None);
    for (kind, record) in wmf_records(data, start) {
        let pair = || Some((f32::from(record.i16(8)?), f32::from(record.i16(6)?)));
        match kind {
            0x020b if origin.is_none() => origin = pair(),
            0x020c if size.is_none() => size = pair(),
            _ => {}
        }
        if origin.is_some() && size.is_some() {
            break;
        }
    }
    let area = match (size, frame) {
        (Some(size), _) => size,
        (None, Some(frame)) => frame,
        (None, None) => return None,
    };
    if area.0 == 0.0 || area.1 == 0.0 {
        return None;
    }
    let (mut width, mut height) = frame
        .filter(|f| f.0 >= 1.0 && f.1 >= 1.0)
        // Without a frame only the shape is known.
        .unwrap_or_else(|| {
            let scale = 300.0 / area.0.abs().max(area.1.abs());
            (area.0.abs() * scale, area.1.abs() * scale)
        });
    let shrink = (MAX_SIDE / width.max(height)).min(1.0);
    width *= shrink;
    height *= shrink;

    let mut player = Player::new(Transform::identity(), (72.0 / 25.4, 72.0 / 25.4));
    player.state.mode = 8;
    player.state.window = origin.unwrap_or_default();
    player.state.window_size = area;
    player.state.viewport_size = (width, height);
    for (kind, record) in wmf_records(data, start) {
        let _ = wmf_record(&mut player, kind, record);
    }
    Some(player.finish(width, height))
}

/// The function number and bytes of each record.
fn wmf_records(data: Bytes<'_>, start: usize) -> impl Iterator<Item = (u16, Bytes<'_>)> {
    let mut at = start;
    std::iter::from_fn(move || {
        let size = data.size(at)?.checked_mul(2)?;
        let kind = data.u16(at + 4)?;
        if size < 6 || kind == 0 {
            return None;
        }
        let record = data.part(at, size)?;
        at += size;
        Some((kind, Bytes(record)))
    })
    .take(MAX_RECORDS)
}

fn wmf_record(p: &mut Player, kind: u16, r: Bytes<'_>) -> Option<()> {
    // Parameters are 16-bit words, mostly stored last to first.
    let word = |i: usize| r.i16(6 + i * 2).map(f32::from);
    let point = |i: usize| Some((word(i + 1)?, word(i)?));
    let edges = |i: usize| Some([word(i + 3)?, word(i + 2)?, word(i + 1)?, word(i)?]);
    let add = |p: &mut Player, object: Object| {
        let slot = (0..MAX_OBJECTS as u32).find(|i| !p.objects.contains_key(i));
        if let Some(slot) = slot {
            p.insert(slot, object);
        }
    };
    match kind {
        0x0102 => p.state.opaque = r.u16(6)? == 2,
        0x0106 => p.state.even_odd = r.u16(6)? != 2,
        0x012e => p.state.align = r.u16(6)?.into(),
        0x0201 => p.state.back_color = r.color(6)?,
        0x0209 => p.state.text_color = r.color(6)?,
        0x020b => p.state.window = point(0)?,
        0x020c => p.state.window_size = point(0)?,
        0x020f => {
            let by = point(0)?;
            p.state.window.0 += by.0;
            p.state.window.1 += by.1;
        }
        0x0213 => p.extend(&[point(0)?], false),
        0x0214 => p.move_to(point(0)?),
        0x0416 => p.clip_rectangle(edges(0)?),
        0x0418 => p.ellipse(edges(0)?),
        0x041b => p.rectangle(edges(0)?),
        0x061c => p.round_rectangle(edges(2)?, point(0)?),
        0x0817 | 0x0830 | 0x081a => {
            let shape = match kind {
                0x0817 => Arc3::Open,
                0x0830 => Arc3::Chord,
                _ => Arc3::Pie,
            };
            p.arc(edges(4)?, point(2)?, point(0)?, shape);
        }
        0x061d => {
            let to = [word(5)?, word(4)?, word(3)?, word(2)?];
            p.blit_brush(to, r.u32(6)?);
        }
        0x001e => p.save(),
        0x0127 => p.restore(r.i16(6)?.into()),
        0x0324 | 0x0325 => {
            let points = r.points(8, r.u16(6)?.into(), true)?;
            p.polygon(&points, kind == 0x0324);
        }
        0x0538 => {
            let groups = usize::from(r.u16(6)?);
            let mut at = 8 + groups * 2;
            let mut parts = Vec::new();
            for i in 0..groups {
                let count = usize::from(r.u16(8 + i * 2)?);
                parts.push(r.points(at, count, true)?);
                at += count * 4;
            }
            p.polygons(parts.iter().map(Vec::as_slice), true);
        }
        0x012d => p.select(r.u16(6)?.into()),
        0x01f0 => {
            p.objects.remove(&r.u16(6)?.into());
        }
        0x02fa => {
            let pen = Pen::new(r.color(12)?, r.u16(6)?.into(), word(1)?);
            add(p, Object::Pen(pen));
        }
        0x02fb => {
            let font = Font::read(Bytes(r.0.get(6..)?), false)?;
            add(p, Object::Font(font));
        }
        0x02fc => {
            let brush = Brush::new(r.u16(6)?.into(), r.color(8)?, r.u16(12)?.into());
            add(p, Object::Brush(brush));
        }
        0x0142 => {
            let brush = packed_bitmap(r.0.get(10..)?)
                .map_or(Brush::None, |image| Brush::Picture(Arc::new(image)));
            add(p, Object::Brush(brush));
        }
        // Palettes, regions, and old bitmaps still take a slot.
        0x00f7 | 0x06ff | 0x01f9 | 0x02fd | 0x06fe => add(p, Object::Other),
        0x0521 => {
            let count = usize::from(r.u16(6)?).min(MAX_TEXT);
            let text: String = r.part(8, count)?.iter().map(|b| windows_char(*b)).collect();
            let after = 8 + count.next_multiple_of(2);
            let at = (f32::from(r.i16(after + 2)?), f32::from(r.i16(after)?));
            p.text(&text, at, None);
        }
        0x0a32 => {
            let at = point(0)?;
            let count = usize::from(r.u16(10)?).min(MAX_TEXT);
            let options = r.u16(12)?;
            let mut offset = 14;
            if options & 6 != 0 {
                let edge = |i: usize| r.i16(14 + i * 2).map(f32::from);
                if options & 2 != 0 {
                    let (l, t, right, b) = (edge(0)?, edge(1)?, edge(2)?, edge(3)?);
                    let back =
                        std::mem::replace(&mut p.state.brush, Brush::Solid(p.state.back_color));
                    p.blit_brush([l, t, right - l, b - t], 0x00f0_0021);
                    p.state.brush = back;
                }
                offset += 8;
            }
            let text: String = r
                .part(offset, count)?
                .iter()
                .map(|b| windows_char(*b))
                .collect();
            let widths = offset + count.next_multiple_of(2);
            let advance = (0..count)
                .map(|i| r.i16(widths + i * 2).map(f32::from))
                .sum::<Option<f32>>()
                .filter(|a| *a > 0.0);
            p.text(&text, at, advance);
        }
        // DibBitBlt, DibStretchBlt, and StretchDib. Without a picture they fill with the brush.
        0x0940 | 0x0b41 | 0x0f43 => {
            let rop = r.u32(6)?;
            let extra = usize::from(kind == 0x0f43);
            let stretched = kind != 0x0940;
            let fixed = 2 + extra + if stretched { 8 } else { 6 };
            let i = 2 + extra;
            let picture = packed_bitmap(r.0.get(6 + fixed * 2..)?);
            let (source, to) = if stretched {
                (
                    [word(i + 3)?, word(i + 2)?, word(i + 1)?, word(i)?],
                    [word(i + 7)?, word(i + 6)?, word(i + 5)?, word(i + 4)?],
                )
            } else {
                let to = [word(i + 5)?, word(i + 4)?, word(i + 3)?, word(i + 2)?];
                ([word(i + 1)?, word(i)?, to[2], to[3]], to)
            };
            match picture {
                Some(image) => {
                    let crop = source_area(&image, source);
                    p.picture(image, crop, to, rop);
                }
                None => {
                    let to = if stretched {
                        to
                    } else {
                        // One unused word comes before the size.
                        [word(i + 6)?, word(i + 5)?, word(i + 4)?, word(i + 3)?]
                    };
                    p.blit_brush(to, rop);
                }
            }
        }
        _ => {}
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[i32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn record(kind: u32, body: &[u8]) -> Vec<u8> {
        let mut out = words(&[kind as i32, body.len() as i32 + 8]);
        out.extend_from_slice(body);
        out
    }

    /// An EMF whose device is 100 dpi, so one inch is 100 pixels.
    fn emf(records: &[Vec<u8>]) -> Vec<u8> {
        let mut header = words(&[0, 0, 199, 99, 0, 0, 5080, 2540]);
        header.extend_from_slice(b" EMF");
        header.extend(words(&[0x10000, 0, 0, 0, 0, 0, 0, 1000, 1000, 254, 254]));
        let mut out = record(1, &header);
        for record in records {
            out.extend_from_slice(record);
        }
        out.extend(record(14, &words(&[0, 16, 20])));
        out
    }

    fn sample_emf() -> Vec<u8> {
        let mut font = words(&[1, -20, 0, 0, 0, 400]);
        font.extend([0; 8]);
        font.extend("Arial".encode_utf16().flat_map(u16::to_le_bytes));
        font.resize(4 + 92, 0);
        let mut text = words(&[0, 0, 0, 0, 1, 0, 0, 120, 60, 2, 76, 0, 0, 0, 0, 0, 0]);
        text.extend("Hi".encode_utf16().flat_map(u16::to_le_bytes));
        // A 2x1 picture: red, then blue
        let header = words(&[40, 2, 1, 1 | 24 << 16, 0, 8, 0, 0, 0, 0]);
        let pixels = [0, 0, 255, 255, 0, 0, 0, 0];
        let mut picture = words(&[
            0,
            0,
            0,
            0,
            100,
            0,
            0,
            0,
            2,
            1,
            80,
            40,
            120,
            8,
            0,
            0x00cc_0020,
            40,
            20,
        ]);
        picture.extend(header);
        picture.extend(pixels);
        emf(&[
            record(39, &words(&[2, 0, 0x0000_ff00, 0])),
            record(37, &words(&[2])),
            record(37, &words(&[0x8000_0008_u32 as i32])),
            record(43, &words(&[10, 10, 60, 90])),
            record(82, &font),
            record(37, &words(&[1])),
            record(18, &words(&[1])),
            record(84, &text),
            record(81, &picture),
        ])
    }

    #[test]
    fn emf_shapes_text_and_pictures_are_drawn_in_place() {
        let bytes = sample_emf();
        assert!(is_emf(&bytes));
        let page = to_page(&bytes).unwrap();
        assert!((page.width - 144.0).abs() < 0.1 && (page.height - 72.0).abs() < 0.1);
        assert_eq!(page.text(), "Hi");
        let image = ImageData::decode(&bytes).unwrap();
        assert_eq!((image.width, image.height), (512, 256));
        // Coordinates in the file are hundredths of an inch.
        let at = |x: u32, y: u32| {
            let i = (y * 256 / 100 * 512 + x * 512 / 200) as usize * 4;
            image.rgba[i..i + 4].to_vec()
        };
        assert_eq!(at(30, 50), [0, 255, 0, 255], "green box");
        assert_eq!(at(105, 10)[0], 255, "red half of the picture");
        assert_eq!(at(135, 10)[2], 255, "blue half of the picture");
        assert_eq!(at(80, 90)[3], 0, "nothing drawn");
    }

    fn wmf(records: &[&[i16]]) -> Vec<u8> {
        let mut out = PLACEABLE.to_vec();
        let shorts = |values: &[i16]| {
            values
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<u8>>()
        };
        out.extend(shorts(&[0, 0, 0, 1440, 720, 1440, 0, 0, 0]));
        out.extend(shorts(&[1, 9, 0x300, 0, 0, 2, 0, 0, 0]));
        for record in records {
            out.extend((record.len() as u32 + 2).to_le_bytes());
            out.extend(shorts(record));
        }
        out.extend(shorts(&[3, 0, 0]));
        out
    }

    fn sample_wmf() -> Vec<u8> {
        wmf(&[
            &[0x020b, 0, 0],
            &[0x020c, 720, 1440],
            // Red brush, no pen, and a box over the left half
            &[0x02fc, 0, 0x00ff, 0, 0],
            &[0x012d, 0],
            &[0x02fa, 5, 0, 0, 0, 0],
            &[0x012d, 1],
            &[0x041b, 720, 720, 0, 0],
            &[0x0521, 2, 0x6b4f, 100, 800],
        ])
    }

    #[test]
    fn wmf_is_scaled_to_its_frame() {
        let bytes = sample_wmf();
        assert!(is_wmf(&bytes));
        let page = to_page(&bytes).unwrap();
        assert_eq!((page.width, page.height), (72.0, 36.0));
        assert_eq!(page.text(), "Ok");
        let image = ImageData::decode(&bytes).unwrap();
        let at = |x: usize, y: usize| &image.rgba[(y * image.width as usize + x) * 4..][..4];
        assert_eq!(at(100, 128), [255, 0, 0, 255]);
        assert_eq!(at(500, 250)[3], 0);
    }

    #[test]
    fn damaged_metafiles_never_panic() {
        for bytes in [sample_emf(), sample_wmf()] {
            for end in (0..bytes.len()).step_by(3) {
                let _ = to_page(&bytes[..end]);
            }
            for at in 0..bytes.len() {
                for value in [0x00, 0x7f, 0x80, 0xff] {
                    let mut changed = bytes.clone();
                    changed[at] = value;
                    if let Ok(page) = to_page(&changed) {
                        assert!(page.width <= MAX_SIDE + 1.0 && page.height <= MAX_SIDE + 1.0);
                    }
                }
            }
        }
    }
}
