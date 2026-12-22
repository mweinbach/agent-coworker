//! Pictures of the old Mac OS (PICT), which presentations from a Mac can hold. The drawing commands
//! are replayed into drawing steps, so nothing is read past the file's own bytes.

use std::collections::HashMap;
use std::sync::Arc;

use super::fonts::FontBook;
use super::image::ImageData;
use super::text::{ParagraphOptions, TextRun, TextStyle, layout_paragraph};
use super::{
    Color, Fill, LineCap, LineJoin, Op, Page, Path, PathBuilder, Rect, Stroke, Transform, symbols,
};

const MAX_COMMANDS: usize = 200_000;
const MAX_OPS: usize = 100_000;
/// Corners of polygons and of the boxes that regions are made of, all together.
const MAX_POINTS: usize = 2_000_000;
/// Pixels of all pictures inside the file together.
const MAX_PIXELS: usize = 64 * 1024 * 1024;
/// Longest side of the picture in points.
const MAX_SIDE: f32 = 3_000.0;
/// Files on disk start with this much space for the program that made them.
const FILE_HEADER: usize = 512;

const OR: u16 = 1;
const SEE_THROUGH: u16 = 36;

pub(super) fn is_pict(bytes: &[u8]) -> bool {
    start(bytes).is_some()
}

/// Where the picture starts, and whether its commands have two bytes.
fn start(bytes: &[u8]) -> Option<(usize, bool)> {
    [0, FILE_HEADER].into_iter().find_map(|at| {
        let head = bytes.get(at..at.checked_add(14)?)?;
        let side = |i: usize| i16::from_be_bytes([head[i], head[i + 1]]);
        let is_box = side(2) < side(6) && side(4) < side(8);
        match head[10..] {
            [0, 0x11, 2, 0xff] if is_box => Some((at, true)),
            // Too few bytes to tell this apart from anything else, but for the end mark.
            [0x11, 1, ..] if is_box && bytes.contains(&0xff) => Some((at, false)),
            _ => None,
        }
    })
}

/// Reads big-endian values one after the other. Every method returns `None` past the end.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let part = self.data.get(self.at..end)?;
        self.at = end;
        Some(part)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.first_chunk().copied()
    }

    fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|b| b[0])
    }

    fn i8(&mut self) -> Option<f32> {
        self.u8().map(|b| f32::from(b.cast_signed()))
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_be_bytes)
    }

    fn i16(&mut self) -> Option<f32> {
        self.array().map(|b| f32::from(i16::from_be_bytes(b)))
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_be_bytes)
    }

    /// A number with 16 bits after the point.
    fn fixed(&mut self) -> Option<f32> {
        self.array()
            .map(|b| i32::from_be_bytes(b) as f32 / 65_536.0)
    }

    /// A point is stored with its vertical part first.
    fn point(&mut self) -> Option<(f32, f32)> {
        let y = self.i16()?;
        Some((self.i16()?, y))
    }

    fn area(&mut self) -> Option<Area> {
        let (left, top) = self.point()?;
        let (right, bottom) = self.point()?;
        Some(Area {
            left,
            top,
            right,
            bottom,
        })
    }

    /// The upper half of each 16-bit part.
    fn color(&mut self) -> Option<Color> {
        let [r, _, g, _, b, _] = self.array()?;
        Some(Color::rgb(r, g, b))
    }

    /// Data that starts with its own size.
    fn sized(&mut self) -> Option<Reader<'a>> {
        let size = usize::from(self.u16()?).checked_sub(2)?;
        Some(Reader {
            data: self.take(size)?,
            at: 0,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Area {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Area {
    fn width(&self) -> f32 {
        self.right - self.left
    }

    fn height(&self) -> f32 {
        self.bottom - self.top
    }

    fn inset(&self, (x, y): (f32, f32)) -> Self {
        Self {
            left: self.left + x,
            top: self.top + y,
            right: self.right - x,
            bottom: self.bottom - y,
        }
    }

    fn rect(&self) -> Option<tiny_skia::Rect> {
        tiny_skia::Rect::from_ltrb(self.left, self.top, self.right, self.bottom)
    }
}

/// What a command does with a shape. Each shape has these five commands in this order.
#[derive(Clone, Copy, PartialEq)]
enum Verb {
    Frame,
    Paint,
    Erase,
    Invert,
    Fill,
}

impl Verb {
    fn of(command: u16) -> Option<Self> {
        Some(match command & 7 {
            0 => Self::Frame,
            1 => Self::Paint,
            2 => Self::Erase,
            3 => Self::Invert,
            4 => Self::Fill,
            _ => return None,
        })
    }
}

/// Eight rows of eight dots, or a color that stands for something finer.
#[derive(Clone, Copy)]
enum Pattern {
    Dots([u8; 8]),
    Color(Color),
}

const FULL: Pattern = Pattern::Dots([0xff; 8]);
const EMPTY: Pattern = Pattern::Dots([0; 8]);

#[derive(Default)]
struct Shapes {
    rectangle: Area,
    rounded: Area,
    oval: Area,
    arc: Area,
    polygon: Vec<(f32, f32)>,
    region: Vec<Area>,
}

struct Player {
    to_page: Transform,
    ops: Vec<Op>,
    /// Steps drawn since the clip last changed.
    pending: Vec<Op>,
    clip: Option<Path>,
    points: usize,
    pixels: usize,
    front: Color,
    back: Color,
    pen: (f32, f32),
    pen_pattern: Pattern,
    fill_pattern: Pattern,
    back_pattern: Pattern,
    pen_at: (f32, f32),
    corner: (f32, f32),
    fonts: HashMap<u16, String>,
    font: u16,
    face: u8,
    size: f32,
    text_at: (f32, f32),
    last: Shapes,
}

impl Player {
    fn flush(&mut self) {
        let ops = std::mem::take(&mut self.pending);
        if ops.is_empty() {
            return;
        }
        match &self.clip {
            None => self.ops.extend(ops),
            Some(clip) => self.ops.push(Op::Group {
                transform: Transform::identity(),
                clip: Some(clip.clone()),
                opacity: 1.0,
                ops,
            }),
        }
    }

    fn push(&mut self, op: Op) {
        if self.ops.len() + self.pending.len() < MAX_OPS {
            self.pending.push(op);
        }
    }

    /// The color that a pattern has from far enough away.
    fn mixed(&self, pattern: Pattern) -> Color {
        let dots = match pattern {
            Pattern::Color(color) => return color,
            Pattern::Dots(dots) => dots,
        };
        let count: u32 = dots.iter().map(|row| row.count_ones()).sum();
        let mix =
            |a: u8, b: u8| ((u32::from(a) * count + u32::from(b) * (64 - count) + 32) / 64) as u8;
        let (a, b) = (self.front, self.back);
        Color::rgb(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b))
    }

    fn stroke(&self) -> Option<Stroke> {
        let width = (self.pen.0 + self.pen.1) / 2.0;
        let scale = self.to_page.get_scale().0;
        (width > 0.0).then(|| Stroke {
            color: self.mixed(self.pen_pattern),
            width: (width * scale).max(0.25),
            dash: Vec::new(),
            cap: LineCap::Square,
            join: LineJoin::Miter,
        })
    }

    fn draw(&mut self, verb: Verb, path: PathBuilder) {
        let Some(path) = path.finish().and_then(|p| p.transform(self.to_page)) else {
            return;
        };
        let fill = match verb {
            Verb::Frame => None,
            Verb::Paint => Some(self.pen_pattern),
            Verb::Erase => Some(self.back_pattern),
            Verb::Fill => Some(self.fill_pattern),
            // Only screens with two colors can do this well.
            Verb::Invert => return,
        };
        let fill = fill.map(|pattern| Fill::Solid(self.mixed(pattern)));
        let stroke = if verb == Verb::Frame {
            self.stroke()
        } else {
            None
        };
        if fill.is_some() || stroke.is_some() {
            self.push(Op::Path {
                path,
                fill,
                even_odd: true,
                stroke,
            });
        }
    }

    /// The pen draws a frame inside of its box.
    fn framed(&self, verb: Verb, area: Area) -> Area {
        if verb == Verb::Frame {
            area.inset((self.pen.0 / 2.0, self.pen.1 / 2.0))
        } else {
            area
        }
    }

    fn rectangle(&mut self, verb: Verb, area: Area) {
        let mut path = PathBuilder::new();
        if let Some(rect) = self.framed(verb, area).rect() {
            path.push_rect(rect);
        }
        self.draw(verb, path);
    }

    fn oval(&mut self, verb: Verb, area: Area) {
        let mut path = PathBuilder::new();
        if let Some(rect) = self.framed(verb, area).rect() {
            path.push_oval(rect);
        }
        self.draw(verb, path);
    }

    fn rounded(&mut self, verb: Verb, area: Area) {
        /// How far the handles of a quarter circle stay away from its corner.
        const K: f32 = 0.447_715;
        let area = self.framed(verb, area);
        let Area {
            left: l,
            top: t,
            right: r,
            bottom: b,
        } = area;
        if l >= r || t >= b {
            return;
        }
        let x = (self.corner.0.abs() / 2.0).min(area.width() / 2.0);
        let y = (self.corner.1.abs() / 2.0).min(area.height() / 2.0);
        let mut path = PathBuilder::new();
        path.move_to(l + x, t);
        path.line_to(r - x, t);
        path.cubic_to(r - x * K, t, r, t + y * K, r, t + y);
        path.line_to(r, b - y);
        path.cubic_to(r, b - y * K, r - x * K, b, r - x, b);
        path.line_to(l + x, b);
        path.cubic_to(l + x * K, b, l, b - y * K, l, b - y);
        path.line_to(l, t + y);
        path.cubic_to(l, t + y * K, l + x * K, t, l + x, t);
        path.close();
        self.draw(verb, path);
    }

    /// Part of an oval. Angles are degrees clockwise from the top.
    fn arc(&mut self, verb: Verb, area: Area, from: f32, sweep: f32) {
        const STEPS: u8 = 8;
        let area = self.framed(verb, area);
        let (x, y) = (
            area.left + area.width() / 2.0,
            area.top + area.height() / 2.0,
        );
        let (rx, ry) = (area.width() / 2.0, area.height() / 2.0);
        if rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let step = sweep.clamp(-360.0, 360.0).to_radians() / f32::from(STEPS);
        let reach = 4.0 / 3.0 * (step / 4.0).tan();
        let at = |angle: f32| {
            let (sin, cos) = angle.sin_cos();
            // The place, and the direction that the arc has there.
            ((x + rx * sin, y - ry * cos), (rx * cos, ry * sin))
        };
        let mut path = PathBuilder::new();
        let ((px, py), _) = at(from.to_radians());
        if verb == Verb::Frame {
            path.move_to(px, py);
        } else {
            path.move_to(x, y);
            path.line_to(px, py);
        }
        for i in 0..STEPS {
            let angle = from.to_radians() + step * f32::from(i);
            let ((ax, ay), (adx, ady)) = at(angle);
            let ((bx, by), (bdx, bdy)) = at(angle + step);
            path.cubic_to(
                ax + adx * reach,
                ay + ady * reach,
                bx - bdx * reach,
                by - bdy * reach,
                bx,
                by,
            );
        }
        if verb != Verb::Frame {
            path.close();
        }
        self.draw(verb, path);
    }

    fn polygon(&mut self, verb: Verb) {
        let mut path = PathBuilder::new();
        // The pen hangs to the right of the corners and below them.
        let (x, y) = if verb == Verb::Frame {
            (self.pen.0 / 2.0, self.pen.1 / 2.0)
        } else {
            (0.0, 0.0)
        };
        for (i, p) in self.last.polygon.iter().enumerate() {
            if i == 0 {
                path.move_to(p.0 + x, p.1 + y);
            } else {
                path.line_to(p.0 + x, p.1 + y);
            }
        }
        if verb != Verb::Frame {
            path.close();
        }
        self.points += self.last.polygon.len();
        self.draw(verb, path);
    }

    fn region(&mut self, verb: Verb) {
        // The outline of a region is rare, and its boxes would show lines inside.
        if verb == Verb::Frame {
            return;
        }
        self.points += self.last.region.len() * 4;
        let path = boxes(&self.last.region);
        self.draw(verb, path);
    }

    fn line(&mut self, to: (f32, f32)) {
        let from = std::mem::replace(&mut self.pen_at, to);
        let (x, y) = (self.pen.0 / 2.0, self.pen.1 / 2.0);
        let mut path = PathBuilder::new();
        path.move_to(from.0 + x, from.1 + y);
        path.line_to(to.0 + x, to.1 + y);
        self.draw(Verb::Frame, path);
    }

    fn set_clip(&mut self, region: &[Area]) {
        self.flush();
        // Pictures that show everything say so with the largest box there is.
        let is_all = matches!(region, [a] if a.width() > 32_000.0 && a.height() > 32_000.0);
        self.clip = if is_all {
            None
        } else {
            boxes(region)
                .finish()
                .and_then(|p| p.transform(self.to_page))
                // Nothing on the page is inside of an empty clip.
                .or_else(|| Rect::new(-2.0, -2.0, 1.0, 1.0).to_path())
        };
    }

    fn family(&self) -> &str {
        match self.fonts.get(&self.font) {
            Some(name) => name,
            None => match self.font {
                0 => "Chicago",
                2 => "New York",
                4 => "Monaco",
                20 => "Times",
                22 => "Courier",
                23 => "Symbol",
                _ => "Helvetica",
            },
        }
    }

    fn text(&mut self, bytes: &[u8]) {
        let family = self.family().to_owned();
        let is_symbol = symbols::is_symbol_family(&family);
        let text: String = bytes
            .iter()
            .filter(|b| **b >= 0x20)
            .map(|b| {
                let own = is_symbol.then(|| symbols::unicode(&family, char::from(*b)));
                own.flatten().unwrap_or_else(|| mac_char(*b))
            })
            .collect();
        let scale = self.to_page.get_scale().1;
        let size = if self.size > 0.0 { self.size } else { 12.0 } * scale;
        if text.trim().is_empty() || !(0.1..=MAX_SIDE).contains(&size) {
            return;
        }
        let style = TextStyle {
            family,
            size,
            bold: self.face & 1 != 0,
            italic: self.face & 2 != 0,
            underline: self.face & 4 != 0,
            color: self.front,
            ..TextStyle::default()
        };
        let layout = layout_paragraph(
            FontBook::shared(),
            &[TextRun::new(&text, style)],
            &ParagraphOptions::default(),
        );
        let Some(line) = layout.lines.first() else {
            return;
        };
        let mut place = tiny_skia::Point::from_xy(self.text_at.0, self.text_at.1);
        self.to_page.map_point(&mut place);
        let mut ops = Vec::new();
        layout.draw(place.x, place.y - line.baseline, &mut ops);
        ops.into_iter().for_each(|op| self.push(op));
    }

    fn picture(&mut self, image: ImageData, from: Area, to: Area) {
        let (width, height) = (image.width as f32, image.height as f32);
        let part = Rect::new(
            from.left / width,
            from.top / height,
            from.width() / width,
            from.height() / height,
        );
        let is_all = part == Rect::new(0.0, 0.0, 1.0, 1.0);
        let is_inside = from.left >= 0.0
            && from.top >= 0.0
            && from.right <= width
            && from.bottom <= height
            && from.width() > 0.0
            && from.height() > 0.0;
        let place = self.to_page.pre_concat(Transform::from_row(
            to.width(),
            0.0,
            0.0,
            to.height(),
            to.left,
            to.top,
        ));
        self.push(Op::Group {
            transform: place,
            clip: None,
            opacity: 1.0,
            ops: vec![Op::Image {
                image: Arc::new(image),
                rect: Rect::new(0.0, 0.0, 1.0, 1.0),
                crop: (is_inside && !is_all).then_some(part),
                opacity: 1.0,
            }],
        });
    }

    fn read_region(&mut self, r: &mut Reader<'_>) -> Option<Vec<Area>> {
        let mut data = r.sized()?;
        let whole = data.area()?;
        if data.at == data.data.len() {
            return Some(vec![whole]);
        }
        // Each row lists where the region starts and stops, as changes to the row above.
        const LAST: f32 = 32_767.0;
        let mut out = Vec::new();
        let mut edges: Vec<f32> = Vec::new();
        let mut top = data.i16()?;
        while top != LAST {
            loop {
                let x = data.i16()?;
                if x == LAST {
                    break;
                }
                match edges.binary_search_by(|e| e.total_cmp(&x)) {
                    Ok(at) => {
                        edges.remove(at);
                    }
                    Err(at) => edges.insert(at, x),
                }
            }
            let bottom = data.i16()?;
            self.points = self.points.saturating_add(edges.len() * 2);
            if self.points > MAX_POINTS {
                return None;
            }
            let sides = edges.as_chunks::<2>().0.iter();
            out.extend(sides.map(|[left, right]| Area {
                left: *left,
                top,
                right: *right,
                bottom,
            }));
            top = bottom;
        }
        Some(out)
    }

    fn read_polygon(&mut self, r: &mut Reader<'_>) -> Option<Vec<(f32, f32)>> {
        let mut data = r.sized()?;
        data.area()?;
        Some(std::iter::from_fn(|| data.point()).collect())
    }

    /// The colors and pixels of a picture command, with where they come from and go to.
    fn read_bits(&mut self, r: &mut Reader<'_>, command: u16) -> Option<()> {
        let is_direct = matches!(command, 0x9a | 0x9b);
        if is_direct {
            r.u32()?;
        }
        let map = PixelMap::read(r, is_direct)?;
        let colors = if is_direct || !map.has_colors {
            Vec::new()
        } else {
            color_table(r)?
        };
        let (from, to) = (r.area()?, r.area()?);
        let mode = r.u16()?;
        let mask = if command & 1 != 0 {
            Some(self.read_region(r)?)
        } else {
            None
        };
        let is_packed = matches!(command, 0x98..=0x9b);
        let mut image = self.read_pixels(r, &map, &colors, is_packed)?;
        // White paper does not cover anything in these modes.
        let clear = match mode & 0x3f {
            OR => Some(Color::WHITE),
            SEE_THROUGH => Some(self.back),
            _ => None,
        };
        if let Some(clear) = clear {
            for p in image.rgba.as_chunks_mut::<4>().0 {
                if [p[0], p[1], p[2]] == [clear.r, clear.g, clear.b] {
                    p[3] = 0;
                }
            }
        }
        let (x, y) = (map.bounds.left, map.bounds.top);
        let from = Area {
            left: from.left - x,
            top: from.top - y,
            right: from.right - x,
            bottom: from.bottom - y,
        };
        if to.width() <= 0.0 || to.height() <= 0.0 {
            return Some(());
        }
        let Some(mask) = mask else {
            self.picture(image, from, to);
            return Some(());
        };
        let clip = boxes(&mask)
            .finish()
            .and_then(|p| p.transform(self.to_page));
        let outer = std::mem::take(&mut self.pending);
        self.picture(image, from, to);
        let ops = std::mem::replace(&mut self.pending, outer);
        self.push(Op::Group {
            transform: Transform::identity(),
            clip,
            opacity: 1.0,
            ops,
        });
        Some(())
    }

    fn read_pixels(
        &mut self,
        r: &mut Reader<'_>,
        map: &PixelMap,
        colors: &[Color],
        is_packed: bool,
    ) -> Option<ImageData> {
        let (width, height) = (map.bounds.width(), map.bounds.height());
        if width < 1.0 || height < 1.0 {
            return None;
        }
        let (width, height) = (width as usize, height as usize);
        self.pixels = self.pixels.checked_sub(width * height)?;
        let row = map.row;
        let mut rgba = Vec::new();
        let mut line = Vec::new();
        for _ in 0..height {
            let kind = if is_packed && row >= 8 {
                map.packing()
            } else {
                Packing::None
            };
            line.clear();
            match kind {
                Packing::None => line.extend_from_slice(r.take(row)?),
                Packing::NoPadding => {
                    let pixels = r.take(width * 3)?.as_chunks::<3>().0;
                    line.extend(pixels.iter().flat_map(|[r, g, b]| [0, *r, *g, *b]));
                }
                Packing::Runs(unit) => {
                    let count = if row > 250 {
                        usize::from(r.u16()?)
                    } else {
                        usize::from(r.u8()?)
                    };
                    let parts = usize::from(map.parts);
                    let full = if map.depth == 32 { width * parts } else { row };
                    unpack(r.take(count)?, unit, full, &mut line);
                }
            }
            if matches!(kind, Packing::Runs(1)) && map.depth == 32 {
                // Each row has all of its red, then green, then blue. Some have a part before.
                let first = usize::from(map.parts).checked_sub(3)? * width;
                let part = |i: usize, x: usize| line.get(first + i * width + x).copied();
                for x in 0..width {
                    let of = |i: usize| part(i, x).unwrap_or(0);
                    rgba.extend([of(0), of(1), of(2), 0xff]);
                }
                continue;
            }
            for x in 0..width {
                let color = map.pixel(&line, x, colors, (self.front, self.back));
                rgba.extend([color.r, color.g, color.b, 0xff]);
            }
        }
        Some(ImageData {
            width: width as u32,
            height: height as u32,
            rgba,
        })
    }

    fn read_pattern(&mut self, r: &mut Reader<'_>) -> Option<Pattern> {
        let kind = r.u16()?;
        let dots = r.array()?;
        Some(match kind {
            2 => Pattern::Color(r.color()?),
            1 => {
                let map = PixelMap::read(r, false)?;
                let colors = color_table(r)?;
                let image = self.read_pixels(r, &map, &colors, true)?;
                let pixels = image.rgba.as_chunks::<4>().0;
                let share = |i: usize| {
                    let sum: usize = pixels.iter().map(|p| usize::from(p[i])).sum();
                    (sum / pixels.len().max(1)) as u8
                };
                Pattern::Color(Color::rgb(share(0), share(1), share(2)))
            }
            _ => Pattern::Dots(dots),
        })
    }

    /// A picture that QuickTime compressed.
    fn read_compressed(&mut self, data: &[u8]) -> Option<()> {
        let mut r = Reader { data, at: 2 };
        let mut matrix = [0.0; 9];
        for value in &mut matrix {
            *value = r.fixed()?;
        }
        let matte = r.u32()? as usize;
        // The matte's box, the mode, the source box, and the accuracy.
        r.take(8 + 2 + 8 + 4)?;
        let mask = r.u32()? as usize;
        if matte > 0 {
            let head = r.u32()? as usize;
            r.take(head.checked_sub(4)?.checked_add(matte)?)?;
        }
        r.take(mask)?;
        let head = r.u32()? as usize;
        r.take(head.checked_sub(4)?)?;
        let bytes = data.get(r.at..)?;
        let is_known = [&b"\xff\xd8"[..], b"\x89PNG", b"GIF8", b"II*\0", b"MM\0*"]
            .iter()
            .any(|start| bytes.starts_with(start));
        if !is_known {
            return None;
        }
        let image = ImageData::decode(bytes).ok()?;
        let (width, height) = (image.width as usize, image.height as usize);
        self.pixels = self.pixels.checked_sub(width * height)?;
        let [a, b, _, c, d, _, x, y, _] = matrix;
        let place = Transform::from_row(a, b, c, d, x, y);
        let outer = self.to_page;
        self.to_page = outer.pre_concat(place);
        let all = Area {
            left: 0.0,
            top: 0.0,
            right: width as f32,
            bottom: height as f32,
        };
        self.picture(image, all, all);
        self.to_page = outer;
        Some(())
    }

    /// Runs one command. Nothing at the end of the picture and where it is damaged.
    fn run(&mut self, command: u16, r: &mut Reader<'_>) -> Option<()> {
        match command {
            0x01 => {
                let region = self.read_region(r)?;
                self.set_clip(&region);
            }
            0x02 => self.back_pattern = Pattern::Dots(r.array()?),
            0x03 => self.font = r.u16()?,
            0x04 => self.face = r.u8()?,
            0x05 | 0x08 | 0x15 | 0x16 | 0xa0 => {
                r.take(2)?;
            }
            0x06 | 0x0c => {
                r.take(4)?;
            }
            0x07 => self.pen = r.point()?,
            0x09 => self.pen_pattern = Pattern::Dots(r.array()?),
            0x0a => self.fill_pattern = Pattern::Dots(r.array()?),
            0x0b => self.corner = r.point()?,
            0x0d => self.size = r.i16()?,
            0x0e => self.front = old_color(r.u32()?),
            0x0f => self.back = old_color(r.u32()?),
            0x10 => {
                r.take(8)?;
            }
            0x11 => {
                r.take(1)?;
            }
            0x12 => self.back_pattern = self.read_pattern(r)?,
            0x13 => self.pen_pattern = self.read_pattern(r)?,
            0x14 => self.fill_pattern = self.read_pattern(r)?,
            0x1a => self.front = r.color()?,
            0x1b => self.back = r.color()?,
            0x1d | 0x1f => {
                r.take(6)?;
            }
            0x20 => {
                self.pen_at = r.point()?;
                let to = r.point()?;
                self.line(to);
            }
            0x21 => {
                let to = r.point()?;
                self.line(to);
            }
            0x22 | 0x23 => {
                if command == 0x22 {
                    self.pen_at = r.point()?;
                }
                let (x, y) = (r.i8()?, r.i8()?);
                self.line((self.pen_at.0 + x, self.pen_at.1 + y));
            }
            0x28..=0x2b => {
                if command == 0x28 {
                    self.text_at = r.point()?;
                }
                if matches!(command, 0x29 | 0x2b) {
                    self.text_at.0 += f32::from(r.u8()?);
                }
                if matches!(command, 0x2a | 0x2b) {
                    self.text_at.1 += f32::from(r.u8()?);
                }
                let count = r.u8()?;
                let text = r.take(count.into())?;
                self.text(text);
            }
            0x2c => {
                let size = r.u16()?;
                let mut data = Reader {
                    data: r.take(size.into())?,
                    at: 0,
                };
                let (id, length) = (data.u16()?, data.u8()?);
                let name = data.take(length.into())?;
                let name = name.iter().map(|b| mac_char(*b)).collect();
                self.fonts.insert(id, name);
            }
            0x30..=0x6f => self.simple_shape(command, r)?,
            0x70..=0x7f => {
                if command & 8 == 0 {
                    self.last.polygon = self.read_polygon(r)?;
                }
                if let Some(verb) = Verb::of(command) {
                    self.polygon(verb);
                }
            }
            0x80..=0x8f => {
                if command & 8 == 0 {
                    self.last.region = self.read_region(r)?;
                }
                if let Some(verb) = Verb::of(command) {
                    self.region(verb);
                }
            }
            0x90 | 0x91 | 0x98..=0x9b => self.read_bits(r, command)?,
            0xa1 => {
                r.take(2)?;
                let size = r.u16()?;
                r.take(size.into())?;
            }
            0x24..=0x27 | 0x2d..=0x2f | 0x92..=0x97 | 0x9c..=0x9f | 0xa2..=0xaf => {
                let size = r.u16()?;
                r.take(size.into())?;
            }
            0xff => return None,
            0xd0..=0xfe | 0x8100..=0xffff => {
                let size = r.u32()? as usize;
                let data = r.take(size)?;
                if command == 0x8200 {
                    // Another program can still have drawn something else for it.
                    let _ = self.read_compressed(data);
                }
            }
            0x0100..=0x7fff => {
                r.take(usize::from(command >> 8) * 2)?;
            }
            _ => {}
        }
        Some(())
    }

    /// Boxes, ovals, and arcs. The second half of each group repeats the last one.
    fn simple_shape(&mut self, command: u16, r: &mut Reader<'_>) -> Option<()> {
        let area = if command & 8 == 0 {
            Some(r.area()?)
        } else {
            None
        };
        let slot = match command >> 4 {
            3 => &mut self.last.rectangle,
            4 => &mut self.last.rounded,
            5 => &mut self.last.oval,
            _ => &mut self.last.arc,
        };
        let area = area.unwrap_or(*slot);
        *slot = area;
        let angles = if command >> 4 == 6 {
            (r.i16()?, r.i16()?)
        } else {
            (0.0, 0.0)
        };
        let Some(verb) = Verb::of(command) else {
            return Some(());
        };
        match command >> 4 {
            3 => self.rectangle(verb, area),
            4 => self.rounded(verb, area),
            5 => self.oval(verb, area),
            _ => self.arc(verb, area, angles.0, angles.1),
        }
        Some(())
    }
}

fn boxes(list: &[Area]) -> PathBuilder {
    let mut path = PathBuilder::new();
    for rect in list.iter().filter_map(Area::rect) {
        path.push_rect(rect);
    }
    path
}

#[derive(Clone, Copy)]
enum Packing {
    None,
    /// Three bytes for each pixel instead of four.
    NoPadding,
    /// Runs of equal units with this many bytes.
    Runs(usize),
}

struct PixelMap {
    row: usize,
    bounds: Area,
    has_colors: bool,
    packing: u16,
    depth: u16,
    /// Parts of a color that are stored one after the other.
    parts: u16,
}

impl PixelMap {
    fn read(r: &mut Reader<'_>, is_direct: bool) -> Option<Self> {
        let row = r.u16()?;
        let mut out = Self {
            row: usize::from(row & 0x3fff),
            bounds: r.area()?,
            has_colors: row & 0x8000 != 0,
            packing: 0,
            depth: 1,
            parts: 1,
        };
        if is_direct || out.has_colors {
            r.take(2)?;
            out.packing = r.u16()?;
            // Sizes and resolutions, and how pixels are stored, which the depth also tells.
            r.take(4 + 4 + 4 + 2)?;
            out.depth = r.u16()?;
            out.parts = r.u16()?;
            r.take(2 + 4 + 4 + 4)?;
        }
        let width = out.bounds.width();
        let needs = f64::from(width) * f64::from(out.depth) / 8.0;
        let is_known = matches!(out.depth, 1 | 2 | 4 | 8 | 16 | 32) && matches!(out.parts, 1..=4);
        (is_known && needs <= out.row as f64).then_some(out)
    }

    fn packing(&self) -> Packing {
        match (self.depth, self.packing) {
            (16 | 32, 1) => Packing::None,
            (32, 2) => Packing::NoPadding,
            (16, _) => Packing::Runs(2),
            _ => Packing::Runs(1),
        }
    }

    fn pixel(
        &self,
        line: &[u8],
        x: usize,
        colors: &[Color],
        (front, back): (Color, Color),
    ) -> Color {
        let byte = |at: usize| line.get(at).copied().unwrap_or(0);
        match self.depth {
            16 => {
                let value = u16::from_be_bytes([byte(x * 2), byte(x * 2 + 1)]);
                let part = |shift: u16| {
                    let five = (value >> shift & 0x1f) as u8;
                    five << 3 | five >> 2
                };
                Color::rgb(part(10), part(5), part(0))
            }
            32 => Color::rgb(byte(x * 4 + 1), byte(x * 4 + 2), byte(x * 4 + 3)),
            depth => {
                let depth = usize::from(depth);
                let shift = 8 - depth - x * depth % 8;
                let index = usize::from(byte(x * depth / 8) >> shift) & ((1 << depth) - 1);
                if self.has_colors {
                    colors.get(index).copied().unwrap_or(Color::BLACK)
                } else if index == 1 {
                    front
                } else {
                    back
                }
            }
        }
    }
}

fn color_table(r: &mut Reader<'_>) -> Option<Vec<Color>> {
    r.take(4)?;
    let is_in_order = r.u16()? & 0x8000 != 0;
    let count = usize::from(r.u16()?).checked_add(1).filter(|c| *c <= 256)?;
    let mut out = vec![Color::BLACK; 256];
    for i in 0..count {
        let own = usize::from(r.u16()?);
        let color = r.color()?;
        if let Some(slot) = out.get_mut(if is_in_order { i } else { own }) {
            *slot = color;
        }
    }
    Some(out)
}

/// Unpacks runs until the row is full.
fn unpack(data: &[u8], unit: usize, full: usize, out: &mut Vec<u8>) {
    let mut r = Reader { data, at: 0 };
    let mut read = || {
        while out.len() < full {
            let count = r.u8()?;
            match count {
                0..=0x7f => out.extend_from_slice(r.take((usize::from(count) + 1) * unit)?),
                0x80 => {}
                _ => {
                    let part = r.take(unit)?;
                    for _ in 0..257 - usize::from(count) {
                        out.extend_from_slice(part);
                    }
                }
            }
        }
        Some(())
    };
    // The rest of a damaged row stays black.
    let _ = read();
}

/// The eight colors of the first Macs.
fn old_color(value: u32) -> Color {
    match value {
        30 => Color::WHITE,
        205 => Color::rgb(0xdd, 0x08, 0x06),
        341 => Color::rgb(0, 0x80, 0x11),
        409 => Color::rgb(0, 0, 0xd4),
        273 => Color::rgb(0x02, 0xab, 0xea),
        137 => Color::rgb(0xf2, 0x08, 0x84),
        69 => Color::rgb(0xfc, 0xf3, 0x05),
        _ => Color::BLACK,
    }
}

fn mac_char(byte: u8) -> char {
    const HIGH: &str = concat!(
        "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü",
        "†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø",
        "¿¡¬√ƒ≈∆«»…\u{a0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ",
        "‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ",
    );
    match byte.checked_sub(0x80) {
        Some(at) => HIGH.chars().nth(at.into()).unwrap_or('?'),
        None => char::from(byte),
    }
}

/// Replays a picture into one page of its natural size.
pub(super) fn to_page(bytes: &[u8]) -> Result<Page, String> {
    play(bytes).ok_or("The picture is damaged.")?
}

fn play(bytes: &[u8]) -> Option<Result<Page, String>> {
    let (at, is_wide) = start(bytes)?;
    let mut r = Reader {
        data: bytes.get(at..)?,
        at: 2,
    };
    let frame = r.area()?;
    let mut source = frame;
    r.take(if is_wide { 4 } else { 2 })?;
    if is_wide && r.data.get(r.at..r.at + 2) == Some(&[0x0c, 0]) {
        r.take(2)?;
        // Later files are measured in dots of their own size.
        let is_fine = r.u16()? == 0xfffe;
        r.take(2 + 4 + 4)?;
        let own = r.area()?;
        r.take(4)?;
        if is_fine && own.width() > 0.0 && own.height() > 0.0 {
            source = own;
        }
    }
    let fit = (MAX_SIDE / frame.width().max(frame.height())).min(1.0);
    let (width, height) = (frame.width() * fit, frame.height() * fit);
    let (sx, sy) = (width / source.width(), height / source.height());
    let mut player = Player {
        to_page: Transform::from_row(sx, 0.0, 0.0, sy, -source.left * sx, -source.top * sy),
        ops: Vec::new(),
        pending: Vec::new(),
        clip: None,
        points: 0,
        pixels: MAX_PIXELS,
        front: Color::BLACK,
        back: Color::WHITE,
        pen: (1.0, 1.0),
        pen_pattern: FULL,
        fill_pattern: FULL,
        back_pattern: EMPTY,
        pen_at: (0.0, 0.0),
        corner: (0.0, 0.0),
        fonts: HashMap::new(),
        font: 21,
        face: 0,
        size: 12.0,
        text_at: (0.0, 0.0),
        last: Shapes::default(),
    };
    for _ in 0..MAX_COMMANDS {
        if player.points > MAX_POINTS {
            break;
        }
        let command = if is_wide {
            // Commands start on even places.
            r.at += r.at % 2;
            r.u16()
        } else {
            r.u8().map(u16::from)
        };
        // What came before a damaged place still counts.
        if command.and_then(|c| player.run(c, &mut r)).is_none() {
            break;
        }
    }
    player.flush();
    if player.ops.is_empty() {
        return Some(Err("The picture has no drawing that can be shown.".into()));
    }
    let mut page = Page::new(width, height);
    page.background = Color {
        a: 0,
        ..Color::WHITE
    };
    page.ops = player.ops;
    Some(Ok(page))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shorts(values: &[i32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|v| (*v as i16).to_be_bytes())
            .collect()
    }

    /// A picture 200 wide and 100 high with these commands.
    fn wide(commands: &[Vec<u8>]) -> Vec<u8> {
        let mut out = shorts(&[0, 0, 0, 100, 200, 0x11, 0x2ff, 0xc00, -2, 0]);
        out.extend(shorts(&[72, 0, 72, 0, 0, 0, 100, 200, 0, 0]));
        for command in commands {
            out.extend(command);
            if out.len() % 2 == 1 {
                out.push(0);
            }
        }
        out.extend(shorts(&[0xff]));
        out
    }

    fn bytes(command: i32, values: &[i32], more: &[u8]) -> Vec<u8> {
        let mut out = shorts(&[command]);
        out.extend(shorts(values));
        out.extend(more);
        out
    }

    fn color(command: i32, [r, g, b]: [u8; 3]) -> Vec<u8> {
        bytes(command, &[], &[r, r, g, g, b, b])
    }

    /// Two by two pixels with a color table: red and green over blue and white.
    fn indexed() -> Vec<u8> {
        let mut out = shorts(&[
            0x98,
            0x8008_u16 as i16 as i32,
            0,
            0,
            2,
            2,
            0,
            0,
            0,
            0,
            72,
            0,
            72,
            0,
        ]);
        out.extend(shorts(&[0, 8, 1, 8, 0, 0, 0, 0, 0, 0]));
        out.extend(shorts(&[0, 0, 0, 3]));
        for (i, [r, g, b]) in [[-1, 0, 0], [0, -1, 0], [0, 0, -1], [-1, -1, -1]]
            .into_iter()
            .enumerate()
        {
            out.extend(shorts(&[i as i32, r, g, b]));
        }
        // From all of it into a box of 40 by 40, copied.
        out.extend(shorts(&[0, 0, 2, 2, 10, 120, 50, 160, 0]));
        // Each row: its size, two pixels, and six more that are equal.
        out.extend([5, 1, 0, 1, 0xfb, 0, 5, 1, 2, 3, 0xfb, 0]);
        out
    }

    /// Two by one pixels of 32 bits, whose parts are stored one after the other.
    fn direct() -> Vec<u8> {
        let mut out = shorts(&[0x9a, 0, 0xff, 0x8008_u16 as i16 as i32, 0, 0, 1, 2]);
        out.extend(shorts(&[
            0, 4, 0, 0, 72, 0, 72, 0, 16, 32, 3, 8, 0, 0, 0, 0, 0, 0,
        ]));
        out.extend(shorts(&[0, 0, 1, 2, 60, 120, 80, 160, 0]));
        out.extend([7, 5, 0xff, 0x80, 0, 0x80, 0x80, 0]);
        out
    }

    fn sample() -> Vec<u8> {
        let mut name = shorts(&[0x2c, 8, 99]);
        name.extend(b"\x05Arial");
        wide(&[
            bytes(1, &[10, -32_767, -32_767, 32_767, 32_767], &[]),
            color(0x1a, [0, 0xff, 0]),
            bytes(0x31, &[10, 10, 90, 60], &[]),
            color(0x1a, [0, 0, 0xff]),
            bytes(7, &[4, 4], &[]),
            // The same box again, as a frame
            bytes(0x38, &[], &[]),
            name,
            bytes(3, &[99], &[]),
            bytes(0xd, &[14], &[]),
            bytes(0x28, &[95, 120], b"\x03\x80Hi"),
            indexed(),
            direct(),
        ])
    }

    fn at(image: &ImageData, x: u32, y: u32) -> [u8; 4] {
        let (x, y) = (x * image.width / 200, y * image.height / 100);
        let i = (y * image.width + x) as usize * 4;
        image.rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn shapes_text_and_pixels_are_drawn_in_place() {
        let bytes = sample();
        let page = to_page(&bytes).unwrap();
        assert_eq!((page.width, page.height), (200.0, 100.0));
        assert_eq!(page.text(), "ÄHi");
        let image = ImageData::decode(&bytes).unwrap();
        assert_eq!(at(&image, 35, 50), [0, 0xff, 0, 0xff], "green box");
        assert_eq!(at(&image, 11, 50), [0, 0, 0xff, 0xff], "its frame");
        assert_eq!(at(&image, 66, 50)[3], 0, "nothing");
        assert_eq!(at(&image, 123, 13), [0xff, 0, 0, 0xff]);
        assert_eq!(at(&image, 156, 13), [0, 0xff, 0, 0xff]);
        assert_eq!(at(&image, 123, 46), [0, 0, 0xff, 0xff]);
        assert_eq!(at(&image, 156, 46), [0xff, 0xff, 0xff, 0xff]);
        assert_eq!(at(&image, 122, 70), [0xff, 0, 0x80, 0xff]);
        assert_eq!(at(&image, 158, 70), [0x80, 0x80, 0, 0xff]);
        // Files on disk have room for a program at the start.
        let mut file = vec![0; FILE_HEADER];
        file.extend(&bytes);
        assert_eq!(ImageData::decode(&file).unwrap(), image);
    }

    #[test]
    fn a_region_limits_what_is_drawn() {
        // A box from 20 to 80 with a hole from 40 to 60.
        let region = shorts(&[
            20, 20, 80, 80, 20, 20, 80, 32_767, 40, 40, 60, 32_767, 60, 40, 60, 32_767, 80, 20, 80,
            32_767, 32_767,
        ]);
        let mut clip = shorts(&[1, region.len() as i32 + 2]);
        clip.extend(region);
        let picture = wide(&[clip, bytes(0x31, &[0, 0, 100, 200], &[])]);
        let image = ImageData::decode(&picture).unwrap();
        let shows = |x, y| at(&image, x, y)[3] == 0xff;
        assert!(shows(30, 30) && shows(30, 50) && shows(70, 70));
        assert!(!shows(50, 50) && !shows(10, 50) && !shows(90, 90));
    }

    #[test]
    fn the_first_version_is_read_too() {
        let mut picture = shorts(&[0, 0, 0, 100, 200]);
        // Bytes instead of words, a gray pattern, and one oval.
        picture.extend([
            0x11, 1, 0x0a, 0xaa, 0x55, 0xaa, 0x55, 0xaa, 0x55, 0xaa, 0x55, 0x54,
        ]);
        picture.extend(shorts(&[0, 0, 100, 200]));
        picture.push(0xff);
        let image = ImageData::decode(&picture).unwrap();
        assert_eq!(at(&image, 100, 50), [0x80, 0x80, 0x80, 0xff]);
        assert_eq!(at(&image, 4, 4)[3], 0);
    }

    #[test]
    fn damaged_pictures_never_panic() {
        let good = sample();
        for end in 0..good.len() {
            let _ = to_page(&good[..end]);
        }
        for at in 0..good.len() {
            for value in [0x00, 0x7f, 0x80, 0xff] {
                let mut changed = good.clone();
                changed[at] = value;
                if let Ok(page) = to_page(&changed) {
                    assert!(page.width <= MAX_SIDE + 1.0 && page.height <= MAX_SIDE + 1.0);
                }
            }
        }
        // Every command, with too little and too much behind it.
        for command in 0..=0xff {
            for fill in [0, 1, 0x7f, 0xff] {
                let _ = to_page(&wide(&[bytes(command, &[], &[fill; 64])]));
            }
        }
    }
}
