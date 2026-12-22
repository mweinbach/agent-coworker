//! Fills, lines, arrowheads, and shadows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::package::{Package, Rel};
use super::theme::{Scheme, contrast, mix, percent};
use super::xml::Element;
use super::{emu, geometry::Shade};
use crate::render::fonts::FontBook;
use crate::render::image::ImageData;
use crate::render::{
    Color, Fill, GradientStop, LineCap, LineJoin, Op, Page, Path, PathBuilder, RasterOptions, Rect,
    Stroke, Transform, rasterize,
};

/// Pictures are shrunk to this many pixels on the longer side before drawing.
const MAX_PICTURE_SIDE: u32 = 2400;
const MAX_CACHED_PICTURE_BYTES: usize = 192 * 1024 * 1024;
const MAX_TILES: usize = 4_000;

/// Decoded pictures and drawing remarks shared by every slide of one deck.
#[derive(Default)]
pub struct Shared {
    pictures: RefCell<HashMap<String, Option<Arc<ImageData>>>>,
    picture_bytes: RefCell<usize>,
    rels: RefCell<HashMap<String, Arc<Vec<Rel>>>>,
    notes: RefCell<Vec<String>>,
}

impl Shared {
    pub fn note(&self, text: impl Into<String>) {
        let text = text.into();
        let mut notes = self.notes.borrow_mut();
        if notes.len() < 40 && !notes.contains(&text) {
            notes.push(text);
        }
    }

    pub fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut self.notes.borrow_mut())
    }
}

/// What drawing code needs to resolve colors, fonts, and pictures of one part.
#[derive(Clone)]
pub struct Ctx<'a> {
    pub package: &'a Package,
    pub book: &'a FontBook,
    pub shared: &'a Shared,
    /// The part whose relationships apply.
    pub part: String,
    pub scheme: Arc<Scheme>,
}

impl Ctx<'_> {
    pub fn note(&self, text: impl Into<String>) {
        self.shared.note(text);
    }

    pub fn rel(&self, id: &str) -> Option<Rel> {
        let rels = self
            .shared
            .rels
            .borrow_mut()
            .entry(self.part.clone())
            .or_insert_with(|| Arc::new(self.package.rels(&self.part)))
            .clone();
        rels.iter().find(|r| r.id == id).cloned()
    }

    /// The picture an `a:blip` shows, with its simple color effects applied.
    pub fn picture(&self, blip: &Element) -> Option<Arc<ImageData>> {
        let Some(id) = blip.prefixed("embed") else {
            if blip.prefixed("link").is_some() {
                self.note("A linked picture that is not stored in the file is not drawn.");
            }
            return None;
        };
        let rel = self.rel(id)?;
        if rel.external {
            self.note("A linked picture that is not stored in the file is not drawn.");
            return None;
        }
        let cached = self.shared.pictures.borrow().get(&rel.target).cloned();
        let image = match cached {
            Some(image) => image,
            None => {
                let decoded = self
                    .package
                    .bytes(&rel.target)
                    .and_then(|bytes| ImageData::decode(&bytes));
                let image = match decoded {
                    Ok(image) => Some(Arc::new(shrink(image))),
                    Err(_) => {
                        let kind = rel.target.rsplit('.').next().unwrap_or("unknown");
                        self.note(format!(
                            "A picture in the {} format is shown as an empty frame.",
                            kind.to_uppercase()
                        ));
                        None
                    }
                };
                let size = image.as_ref().map_or(0, |i| i.rgba.len());
                let mut used = self.shared.picture_bytes.borrow_mut();
                let mut pictures = self.shared.pictures.borrow_mut();
                if *used + size > MAX_CACHED_PICTURE_BYTES {
                    pictures.clear();
                    *used = 0;
                }
                *used += size;
                pictures.insert(rel.target.clone(), image.clone());
                image
            }
        }?;
        Some(self.recolor(image, blip))
    }

    fn recolor(&self, image: Arc<ImageData>, blip: &Element) -> Arc<ImageData> {
        let mut out: Option<ImageData> = None;
        let gray = |p: &[u8]| {
            (0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])) / 255.0
        };
        for effect in blip.elements() {
            match effect.local() {
                "grayscl" => {
                    let image = out.get_or_insert_with(|| (*image).clone());
                    for p in image.rgba.as_chunks_mut::<4>().0 {
                        let y = (gray(p) * 255.0).round() as u8;
                        p[..3].fill(y);
                    }
                }
                "biLevel" => {
                    let limit = effect.attr("thresh").and_then(percent).unwrap_or(0.5);
                    let image = out.get_or_insert_with(|| (*image).clone());
                    for p in image.rgba.as_chunks_mut::<4>().0 {
                        let y = if gray(p) >= limit { 255 } else { 0 };
                        p[..3].fill(y);
                    }
                }
                "duotone" => {
                    let colors: Vec<Color> = effect
                        .elements()
                        .filter_map(|e| self.scheme.color(e, None))
                        .collect();
                    if let [dark, light] = colors[..] {
                        let image = out.get_or_insert_with(|| (*image).clone());
                        for p in image.rgba.as_chunks_mut::<4>().0 {
                            let c = mix(dark, light, gray(p));
                            p[..3].copy_from_slice(&[c.r, c.g, c.b]);
                        }
                    }
                }
                "lum" => {
                    let bright = effect.attr("bright").and_then(percent).unwrap_or(0.0);
                    let contrast = effect.attr("contrast").and_then(percent).unwrap_or(0.0);
                    let image = out.get_or_insert_with(|| (*image).clone());
                    for p in image.rgba.as_chunks_mut::<4>().0 {
                        for c in &mut p[..3] {
                            let v = f32::from(*c) / 255.0;
                            let v = (v - 0.5) * (1.0 + contrast) + 0.5 + bright;
                            *c = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                        }
                    }
                }
                "clrChange" => {
                    let color = |name| {
                        effect
                            .child(name)
                            .and_then(|e| self.scheme.child_color(e, None))
                    };
                    if let (Some(from), Some(to)) = (color("clrFrom"), color("clrTo")) {
                        let image = out.get_or_insert_with(|| (*image).clone());
                        for p in image.rgba.as_chunks_mut::<4>().0 {
                            if p[..3] == [from.r, from.g, from.b] {
                                *p = [to.r, to.g, to.b, to.a];
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out.map_or(image, Arc::new)
    }
}

fn shrink(mut image: ImageData) -> ImageData {
    while image.width.max(image.height) > MAX_PICTURE_SIDE && image.width.min(image.height) > 1 {
        let (w, h) = (image.width / 2, image.height / 2);
        let stride = image.width as usize * 4;
        let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h as usize {
            for x in 0..w as usize {
                let at = y * 2 * stride + x * 8;
                let pixels = [at, at + 4, at + stride, at + stride + 4];
                let alpha: u32 = pixels.iter().map(|p| u32::from(image.rgba[p + 3])).sum();
                for c in 0..3 {
                    let sum: u32 = pixels
                        .iter()
                        .map(|p| u32::from(image.rgba[p + c]) * u32::from(image.rgba[p + 3]))
                        .sum();
                    rgba.push(sum.checked_div(alpha).unwrap_or(0) as u8);
                }
                rgba.push((alpha / 4) as u8);
            }
        }
        image = ImageData {
            width: w,
            height: h,
            rgba,
        };
    }
    image
}

#[derive(Debug, Clone, PartialEq)]
pub enum Focus {
    Linear { angle: f32, scaled: bool },
    Circle(Rect),
    Rect(Rect),
}

#[derive(Debug, Clone)]
pub struct Tile {
    offset: (f32, f32),
    scale: (f32, f32),
    align: String,
}

#[derive(Debug, Clone)]
pub enum Paint {
    None,
    Solid(Color),
    Gradient {
        stops: Vec<GradientStop>,
        focus: Focus,
    },
    Pattern {
        name: String,
        front: Color,
        back: Color,
    },
    Picture {
        image: Arc<ImageData>,
        /// The part of the picture to use, as fractions.
        source: Rect,
        /// Where it goes, as fractions of the shape.
        target: Rect,
        tile: Option<Tile>,
        opacity: f32,
    },
}

/// Edges given as `l`, `t`, `r`, `b` insets, turned into a rectangle of fractions.
pub fn inset_rect(element: Option<&Element>) -> Rect {
    let edge = |name| {
        element
            .and_then(|e| e.attr(name))
            .and_then(percent)
            .unwrap_or(0.0)
    };
    let (l, t, r, b) = (edge("l"), edge("t"), edge("r"), edge("b"));
    Rect::new(l, t, 1.0 - l - r, 1.0 - t - b)
}

impl Paint {
    /// Reads the fill among an element's children. `None` when it does not say.
    pub fn child(ctx: &Ctx<'_>, parent: &Element, placeholder: Option<Color>) -> Option<Self> {
        parent
            .elements()
            .find_map(|e| Self::read(ctx, e, placeholder))
    }

    pub fn read(ctx: &Ctx<'_>, e: &Element, placeholder: Option<Color>) -> Option<Self> {
        match e.local() {
            "noFill" => Some(Self::None),
            "solidFill" => Some(
                ctx.scheme
                    .child_color(e, placeholder)
                    .map_or(Self::None, Self::Solid),
            ),
            "gradFill" => {
                let mut stops: Vec<GradientStop> = e
                    .child("gsLst")?
                    .named("gs")
                    .take(512)
                    .filter_map(|gs| {
                        Some(GradientStop {
                            offset: percent(gs.attr("pos")?)?.clamp(0.0, 1.0),
                            color: ctx.scheme.child_color(gs, placeholder)?,
                        })
                    })
                    .collect();
                stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
                if stops.len() < 2 {
                    return Some(stops.first().map_or(Self::None, |s| Self::Solid(s.color)));
                }
                let focus = match (e.child("path"), e.child("lin")) {
                    (Some(path), _) => {
                        let to = inset_rect(path.child("fillToRect"));
                        if path.attr("path") == Some("circle") {
                            Focus::Circle(to)
                        } else {
                            Focus::Rect(to)
                        }
                    }
                    (None, lin) => Focus::Linear {
                        angle: lin.and_then(|l| l.num("ang")).unwrap_or(0.0) / 60_000.0,
                        scaled: lin.and_then(|l| l.flag("scaled")).unwrap_or(false),
                    },
                };
                Some(Self::Gradient { stops, focus })
            }
            "pattFill" => {
                let color = |name, default| {
                    e.child(name)
                        .and_then(|c| ctx.scheme.child_color(c, placeholder))
                        .unwrap_or(default)
                };
                Some(Self::Pattern {
                    name: e.attr("prst").unwrap_or("pct50").to_owned(),
                    front: color("fgClr", Color::BLACK),
                    back: color("bgClr", Color::WHITE),
                })
            }
            "blipFill" => {
                let blip = e.child("blip")?;
                let Some(image) = ctx.picture(blip) else {
                    return Some(Self::None);
                };
                let tile = e.child("tile").map(|t| Tile {
                    offset: (
                        emu(t.attr("tx").unwrap_or("0")),
                        emu(t.attr("ty").unwrap_or("0")),
                    ),
                    scale: (
                        t.attr("sx").and_then(percent).unwrap_or(1.0),
                        t.attr("sy").and_then(percent).unwrap_or(1.0),
                    ),
                    align: t.attr("algn").unwrap_or("tl").to_owned(),
                });
                Some(Self::Picture {
                    image,
                    source: inset_rect(e.child("srcRect")),
                    target: inset_rect(e.path(&["stretch", "fillRect"])),
                    tile,
                    opacity: blip
                        .child("alphaModFix")
                        .and_then(|a| a.attr("amt"))
                        .and_then(percent)
                        .unwrap_or(1.0),
                })
            }
            _ => None,
        }
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// One color that stands for the paint, for lines, text, and contrast checks.
    pub fn color(&self) -> Option<Color> {
        match self {
            Self::None => None,
            Self::Solid(color) => Some(*color),
            Self::Gradient { stops, .. } => {
                let first = stops.first()?.color;
                Some(mix(first, stops.last()?.color, 0.5))
            }
            Self::Pattern { front, back, .. } => Some(mix(*back, *front, 0.5)),
            Self::Picture { image, .. } => {
                let pixels = image.rgba.as_chunks::<4>().0;
                let step = (pixels.len() / 400).max(1);
                let mut sum = [0u32; 3];
                let mut count = 0;
                for p in pixels.iter().step_by(step) {
                    for (s, c) in sum.iter_mut().zip(p) {
                        *s += u32::from(*c);
                    }
                    count += 1;
                }
                let [r, g, b] = sum.map(|s| (s / count.max(1)) as u8);
                Some(Color::rgb(r, g, b))
            }
        }
    }

    fn shaded(&self, shade: Shade) -> Self {
        let change = |c: Color| {
            let toward = |target: Color, amount| Color {
                a: c.a,
                ..mix(c, target, amount)
            };
            match shade {
                Shade::Lighten => toward(Color::WHITE, 0.4),
                Shade::LightenLess => toward(Color::WHITE, 0.2),
                Shade::Darken => toward(Color::BLACK, 0.4),
                Shade::DarkenLess => toward(Color::BLACK, 0.2),
                Shade::Normal | Shade::None => c,
            }
        };
        match self.clone() {
            Self::Solid(color) => Self::Solid(change(color)),
            Self::Gradient { mut stops, focus } => {
                for stop in &mut stops {
                    stop.color = change(stop.color);
                }
                Self::Gradient { stops, focus }
            }
            other => other,
        }
    }

    /// Fills `path`. `area` is the shape's own box, which gradients and pictures stretch to.
    pub fn fill(&self, path: &Path, area: Rect, shade: Shade, out: &mut Vec<Op>) {
        if shade == Shade::None {
            return;
        }
        let plain = |fill: Fill| Op::Path {
            path: path.clone(),
            fill: Some(fill),
            even_odd: false,
            stroke: None,
        };
        let clipped = |ops: Vec<Op>, opacity: f32| Op::Group {
            transform: Transform::identity(),
            clip: Some(path.clone()),
            opacity,
            ops,
        };
        match self.shaded(shade) {
            Self::None => {}
            Self::Solid(color) => out.push(plain(Fill::Solid(color))),
            Self::Gradient { stops, focus } => match focus {
                Focus::Linear { angle, scaled } => {
                    let (from, to) = gradient_line(area, angle, scaled);
                    out.push(plain(Fill::Linear { from, to, stops }));
                }
                Focus::Circle(to) => {
                    out.push(clipped(vec![round_gradient(area, to, stops)], 1.0));
                }
                Focus::Rect(to) => out.push(clipped(square_gradient(area, to, &stops), 1.0)),
            },
            Self::Pattern { name, front, back } => {
                if let Some(image) = pattern(&name, front, back, area) {
                    let op = Op::Image {
                        rect: area,
                        image: Arc::new(image),
                        crop: None,
                        opacity: 1.0,
                    };
                    out.push(clipped(vec![op], 1.0));
                }
            }
            Self::Picture {
                image,
                source,
                target,
                tile,
                opacity,
            } => {
                let ops = match tile {
                    Some(tile) => tiles(&image, source, &tile, area),
                    None => {
                        let rect = Rect::new(
                            area.x + target.x * area.w,
                            area.y + target.y * area.h,
                            target.w * area.w,
                            target.h * area.h,
                        );
                        picture(image, source, rect, 1.0).into_iter().collect()
                    }
                };
                out.push(clipped(ops, opacity));
            }
        }
    }
}

/// Draws `source` (fractions, which may reach outside the picture) into `rect`.
pub fn picture(image: Arc<ImageData>, source: Rect, rect: Rect, opacity: f32) -> Option<Op> {
    if source.w <= 0.0 || source.h <= 0.0 || rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let (l, t) = (source.x.max(0.0), source.y.max(0.0));
    let (r, b) = (
        (source.x + source.w).min(1.0),
        (source.y + source.h).min(1.0),
    );
    if r <= l || b <= t {
        return None;
    }
    let (sx, sy) = (rect.w / source.w, rect.h / source.h);
    Some(Op::Image {
        image,
        rect: Rect::new(
            rect.x + (l - source.x) * sx,
            rect.y + (t - source.y) * sy,
            (r - l) * sx,
            (b - t) * sy,
        ),
        crop: Some(Rect::new(l, t, r - l, b - t)),
        opacity,
    })
}

fn tiles(image: &Arc<ImageData>, source: Rect, tile: &Tile, area: Rect) -> Vec<Op> {
    // Pictures without a resolution are placed at 96 pixels per inch.
    let w = image.width as f32 * source.w * 0.75 * tile.scale.0;
    let h = image.height as f32 * source.h * 0.75 * tile.scale.1;
    if w < 0.5 || h < 0.5 || (area.w / w + 2.0) * (area.h / h + 2.0) > MAX_TILES as f32 {
        return picture(image.clone(), source, area, 1.0)
            .into_iter()
            .collect();
    }
    let align = tile.align.as_str();
    let x0 = match align {
        "t" | "ctr" | "b" => (area.w - w) / 2.0,
        "tr" | "r" | "br" => area.w - w,
        _ => 0.0,
    } + tile.offset.0;
    let y0 = match align {
        "l" | "ctr" | "r" => (area.h - h) / 2.0,
        "bl" | "b" | "br" => area.h - h,
        _ => 0.0,
    } + tile.offset.1;
    let mut ops = Vec::new();
    let mut y = y0.rem_euclid(h) - h;
    while y < area.h {
        let mut x = x0.rem_euclid(w) - w;
        while x < area.w {
            let rect = Rect::new(area.x + x, area.y + y, w, h);
            ops.extend(picture(image.clone(), source, rect, 1.0));
            x += w;
        }
        y += h;
    }
    ops
}

fn gradient_line(area: Rect, angle: f32, scaled: bool) -> ((f32, f32), (f32, f32)) {
    let a = angle.to_radians();
    let (mut dx, mut dy) = (a.cos(), a.sin());
    if scaled {
        // A scaled gradient keeps its bands parallel to the shape's other diagonal.
        (dx, dy) = (dx * area.h, dy * area.w);
        let length = (dx * dx + dy * dy).sqrt().max(1e-6);
        (dx, dy) = (dx / length, dy / length);
    }
    let half = (area.w * dx.abs() + area.h * dy.abs()) / 2.0;
    let (cx, cy) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    (
        (cx - dx * half, cy - dy * half),
        (cx + dx * half, cy + dy * half),
    )
}

/// A radial gradient stretched to the shape's proportions.
fn round_gradient(area: Rect, to: Rect, stops: Vec<GradientStop>) -> Op {
    let center = (to.x + to.w / 2.0, to.y + to.h / 2.0);
    let radius = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
        .iter()
        .map(|c| ((c.0 - center.0).powi(2) + (c.1 - center.1).powi(2)).sqrt())
        .fold(0.0f32, f32::max);
    // Work in a unit square of 100 points so curves keep their precision.
    let unit = 100.0;
    Op::Group {
        transform: Transform::from_row(area.w / unit, 0.0, 0.0, area.h / unit, area.x, area.y),
        clip: None,
        opacity: 1.0,
        ops: Rect::new(0.0, 0.0, unit, unit)
            .to_path()
            .map(|path| Op::Path {
                path,
                fill: Some(Fill::Radial {
                    center: (center.0 * unit, center.1 * unit),
                    radius: radius * unit,
                    stops,
                }),
                even_odd: false,
                stroke: None,
            })
            .into_iter()
            .collect(),
    }
}

/// A gradient from an inner rectangle to the edges, drawn as four linear ones.
fn square_gradient(area: Rect, to: Rect, stops: &[GradientStop]) -> Vec<Op> {
    let inner = (
        area.x + to.x * area.w,
        area.y + to.y * area.h,
        area.x + (to.x + to.w) * area.w,
        area.y + (to.y + to.h) * area.h,
    );
    let outer = (area.x, area.y, area.x + area.w, area.y + area.h);
    let mut out = Vec::new();
    if let Some(first) = stops.first() {
        out.extend(Op::fill_rect(area, first.color));
    }
    let sides = [
        (
            [
                (outer.0, outer.1),
                (outer.2, outer.1),
                (inner.2, inner.1),
                (inner.0, inner.1),
            ],
            ((0.0, inner.1), (0.0, outer.1)),
        ),
        (
            [
                (outer.0, outer.3),
                (outer.2, outer.3),
                (inner.2, inner.3),
                (inner.0, inner.3),
            ],
            ((0.0, inner.3), (0.0, outer.3)),
        ),
        (
            [
                (outer.0, outer.1),
                (outer.0, outer.3),
                (inner.0, inner.3),
                (inner.0, inner.1),
            ],
            ((inner.0, 0.0), (outer.0, 0.0)),
        ),
        (
            [
                (outer.2, outer.1),
                (outer.2, outer.3),
                (inner.2, inner.3),
                (inner.2, inner.1),
            ],
            ((inner.2, 0.0), (outer.2, 0.0)),
        ),
    ];
    for (corners, (from, to)) in sides {
        let mut path = PathBuilder::new();
        path.move_to(corners[0].0, corners[0].1);
        for corner in &corners[1..] {
            path.line_to(corner.0, corner.1);
        }
        path.close();
        out.extend(path.finish().map(|path| Op::Path {
            path,
            fill: Some(Fill::Linear {
                from,
                to,
                stops: stops.to_vec(),
            }),
            even_odd: false,
            stroke: None,
        }));
    }
    out
}

/// Office pattern fills as repeating 8 by 8 pixel tiles.
fn pattern(name: &str, front: Color, back: Color, area: Rect) -> Option<ImageData> {
    const BAYER: [[u8; 8]; 8] = [
        [0, 32, 8, 40, 2, 34, 10, 42],
        [48, 16, 56, 24, 50, 18, 58, 26],
        [12, 44, 4, 36, 14, 46, 6, 38],
        [60, 28, 52, 20, 62, 30, 54, 22],
        [3, 35, 11, 43, 1, 33, 9, 41],
        [51, 19, 59, 27, 49, 17, 57, 25],
        [15, 47, 7, 39, 13, 45, 5, 37],
        [63, 31, 55, 23, 61, 29, 53, 21],
    ];
    let share = name.strip_prefix("pct").and_then(|n| n.parse::<u32>().ok());
    let on = |x: usize, y: usize| -> bool {
        if let Some(share) = share {
            return u32::from(BAYER[y][x]) * 100 < share * 64;
        }
        let down = (x + 8 - y) % 8;
        let up = (x + y) % 8;
        match name {
            "horz" => y == 0,
            "vert" => x == 0,
            "ltHorz" => y.is_multiple_of(4),
            "ltVert" => x.is_multiple_of(4),
            "dkHorz" => y % 4 < 2,
            "dkVert" => x % 4 < 2,
            "narHorz" => y.is_multiple_of(2),
            "narVert" => x.is_multiple_of(2),
            "dashHorz" => (y == 0 && x < 4) || (y == 4 && x >= 4),
            "dashVert" => (x == 0 && y < 4) || (x == 4 && y >= 4),
            "cross" => x == 0 || y == 0,
            "smGrid" => x.is_multiple_of(4) || y.is_multiple_of(4),
            "lgGrid" => x == 0 || y == 0,
            "dotGrid" => (x == 0 && y.is_multiple_of(2)) || (y == 0 && x.is_multiple_of(2)),
            "dnDiag" => down == 0,
            "upDiag" => up == 7,
            "ltDnDiag" => down.is_multiple_of(4),
            "ltUpDiag" => up % 4 == 3,
            "dkDnDiag" => down % 4 < 2,
            "dkUpDiag" => up % 4 < 2,
            "wdDnDiag" => down < 3,
            "wdUpDiag" => up < 3,
            "dashDnDiag" => down.is_multiple_of(4) && y < 4,
            "dashUpDiag" => up % 4 == 3 && y < 4,
            "diagCross" | "openDmnd" | "dotDmnd" => {
                (down == 0 || up == 7) && (name != "dotDmnd" || x.is_multiple_of(2))
            }
            "smCheck" => (x / 2 + y / 2).is_multiple_of(2),
            "lgCheck" => (x / 4 + y / 4).is_multiple_of(2),
            "trellis" => y.is_multiple_of(2) || (x + y / 2 * 2) % 4 < 2,
            "solidDmnd" => x.abs_diff(4) + y.abs_diff(4) < 4,
            "horzBrick" => y.is_multiple_of(4) || (y < 4 && x == 0) || (y >= 4 && x == 4),
            "diagBrick" => up == 7 || (down == 0 && y < 4),
            "weave" => down.is_multiple_of(4) || (up % 4 == 3 && x.is_multiple_of(2)),
            "plaid" => (y < 4 && (x + y).is_multiple_of(2)) || (y >= 4 && x < 4),
            "sphere" => {
                let d = x.abs_diff(3) + y.abs_diff(3);
                (2..5).contains(&d)
            }
            "shingle" => up == 7 || (y == 4 && x < 4),
            "wave" => (y % 4 == 1 && x % 4 < 2) || (y % 4 == 2 && x % 4 >= 2),
            "zigZag" => y % 4 == if x < 4 { x } else { 7 - x },
            "divot" => (x == 1 && y == 1) || (x == 5 && y == 5),
            "smConfetti" | "lgConfetti" => BAYER[(y * 3 + x) % 8][(x * 5 + y) % 8] < 12,
            _ => BAYER[y][x] < 32,
        }
    };
    // One pattern pixel is 0.75 points. Drawing two pixels for each keeps edges crisp.
    let size = |length: f32| (length / 0.75).ceil().clamp(1.0, 1400.0) as u32;
    let (cols, rows) = (size(area.w), size(area.h));
    let (width, height) = (cols * 2, rows * 2);
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let c = if on(x / 2 % 8, y / 2 % 8) {
                front
            } else {
                back
            };
            rgba.extend([c.r, c.g, c.b, c.a]);
        }
    }
    (!rgba.is_empty()).then_some(ImageData {
        width,
        height,
        rgba,
    })
}

#[derive(Debug, Clone, PartialEq)]
struct Head {
    kind: String,
    width: f32,
    length: f32,
}

#[derive(Debug, Clone)]
pub struct Line {
    pub paint: Paint,
    pub width: f32,
    dash: Vec<f32>,
    cap: LineCap,
    join: LineJoin,
    head: Option<Head>,
    tail: Option<Head>,
}

impl Default for Line {
    fn default() -> Self {
        Self {
            paint: Paint::None,
            width: 0.75,
            dash: Vec::new(),
            cap: LineCap::Butt,
            join: LineJoin::Round,
            head: None,
            tail: None,
        }
    }
}

impl Line {
    pub fn solid(color: Color, width: f32) -> Self {
        Self {
            paint: Paint::Solid(color),
            width,
            ..Self::default()
        }
    }

    /// Adds what an `a:ln` element says on top of what is known.
    pub fn apply(&mut self, ctx: &Ctx<'_>, ln: &Element, placeholder: Option<Color>) {
        if let Some(w) = ln.attr("w") {
            self.width = emu(w).clamp(0.0, 1584.0);
        }
        if let Some(paint) = Paint::child(ctx, ln, placeholder) {
            self.paint = paint;
        }
        match ln.attr("cap") {
            Some("rnd") => self.cap = LineCap::Round,
            Some("sq") => self.cap = LineCap::Square,
            Some(_) => self.cap = LineCap::Butt,
            None => {}
        }
        for e in ln.elements() {
            match e.local() {
                "round" => self.join = LineJoin::Round,
                "bevel" => self.join = LineJoin::Bevel,
                "miter" => self.join = LineJoin::Miter,
                "prstDash" => {
                    self.dash = match e.attr("val").unwrap_or("solid") {
                        "dot" => vec![1.0, 3.0],
                        "sysDot" => vec![1.0, 1.0],
                        "dash" => vec![4.0, 3.0],
                        "sysDash" => vec![3.0, 1.0],
                        "lgDash" => vec![8.0, 3.0],
                        "dashDot" => vec![4.0, 3.0, 1.0, 3.0],
                        "sysDashDot" => vec![3.0, 1.0, 1.0, 1.0],
                        "lgDashDot" => vec![8.0, 3.0, 1.0, 3.0],
                        "lgDashDotDot" => vec![8.0, 3.0, 1.0, 3.0, 1.0, 3.0],
                        "sysDashDotDot" => vec![3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
                        _ => Vec::new(),
                    };
                }
                "custDash" => {
                    self.dash = e
                        .named("ds")
                        .take(16)
                        .flat_map(|d| {
                            ["d", "sp"].map(|k| d.attr(k).and_then(percent).unwrap_or(1.0))
                        })
                        .collect();
                }
                "headEnd" => self.head = head(e),
                "tailEnd" => self.tail = head(e),
                _ => {}
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        self.paint.color().is_some_and(|c| c.a > 0)
    }

    fn stroke(&self, color: Color) -> Stroke {
        // PowerPoint draws a zero-width line as thin as the screen allows.
        let width = self.width.max(0.25);
        let rounded = self.cap == LineCap::Round && !self.dash.is_empty();
        Stroke {
            color,
            width,
            dash: self
                .dash
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    // Round caps grow each dash by its width.
                    let d = match (rounded, i % 2) {
                        (true, 0) => (d - 1.0).max(0.01),
                        (true, _) => d + 1.0,
                        _ => *d,
                    };
                    (d * width).max(0.01)
                })
                .collect(),
            cap: self.cap,
            join: self.join,
        }
    }

    pub fn draw(&self, path: &Path, out: &mut Vec<Op>) {
        let Some(color) = self.paint.color().filter(|c| c.a > 0) else {
            return;
        };
        let stroke = self.stroke(color);
        let mut path = path.clone();
        let mut heads = Vec::new();
        if (self.head.is_some() || self.tail.is_some())
            && let Some((trimmed, ops)) = self.arrowheads(&path, color)
        {
            path = trimmed;
            heads = ops;
        }
        out.push(Op::Path {
            path,
            fill: None,
            even_odd: false,
            stroke: Some(stroke),
        });
        out.extend(heads);
    }

    /// The line cut back so it does not show past the arrowheads, and the arrowheads.
    fn arrowheads(&self, path: &Path, color: Color) -> Option<(Path, Vec<Op>)> {
        use tiny_skia::PathSegment as S;
        let mut segments: Vec<S> = path.segments().collect();
        if segments.iter().any(|s| matches!(s, S::Close)) || segments.len() < 2 {
            return None;
        }
        let end = |s: &S| match s {
            S::MoveTo(p) | S::LineTo(p) | S::QuadTo(_, p) | S::CubicTo(_, _, p) => *p,
            S::Close => tiny_skia::Point::zero(),
        };
        let unit = |from: tiny_skia::Point, to: tiny_skia::Point| {
            let (dx, dy) = (to.x - from.x, to.y - from.y);
            let length = (dx * dx + dy * dy).sqrt();
            (length > 1e-4).then(|| (dx / length, dy / length, length))
        };
        let mut ops = Vec::new();
        let last = segments.len() - 1;
        for (at_start, head) in [(true, &self.head), (false, &self.tail)] {
            let Some(head) = head else { continue };
            let (tip, from) = if at_start {
                let tip = end(&segments[0]);
                let from = match segments[1] {
                    S::QuadTo(c, _) | S::CubicTo(c, _, _) if c != tip => c,
                    ref s => end(s),
                };
                (tip, from)
            } else {
                let tip = end(&segments[last]);
                let from = match segments[last] {
                    S::QuadTo(c, _) | S::CubicTo(_, c, _) if c != tip => c,
                    _ => end(&segments[last - 1]),
                };
                (tip, from)
            };
            let Some((dx, dy, room)) = unit(from, tip) else {
                continue;
            };
            let base = self.width.max(2.0);
            let (length, half) = (head.length * base, head.width * base / 2.0);
            let at = |back: f32, side: f32| {
                (tip.x - dx * back - dy * side, tip.y - dy * back + dx * side)
            };
            let mut shape = PathBuilder::new();
            let mut polygon = |points: &[(f32, f32)], close: bool| {
                for (i, p) in points.iter().enumerate() {
                    if i == 0 {
                        shape.move_to(p.0, p.1);
                    } else {
                        shape.line_to(p.0, p.1);
                    }
                }
                if close {
                    shape.close();
                }
            };
            let mut open = false;
            let trim = match head.kind.as_str() {
                "stealth" => {
                    polygon(
                        &[
                            at(0.0, 0.0),
                            at(length, half),
                            at(length * 0.6, 0.0),
                            at(length, -half),
                        ],
                        true,
                    );
                    length * 0.6
                }
                "diamond" => {
                    let l = length / 2.0;
                    polygon(
                        &[at(-l, 0.0), at(0.0, half), at(l, 0.0), at(0.0, -half)],
                        true,
                    );
                    0.0
                }
                "oval" => {
                    let points: Vec<_> = (0..24)
                        .map(|i| {
                            let a = std::f32::consts::TAU * i as f32 / 24.0;
                            at(a.cos() * length / 2.0, a.sin() * half)
                        })
                        .collect();
                    polygon(&points, true);
                    0.0
                }
                "arrow" => {
                    polygon(&[at(length, half), at(0.0, 0.0), at(length, -half)], false);
                    open = true;
                    self.width * 0.5
                }
                _ => {
                    polygon(&[at(0.0, 0.0), at(length, half), at(length, -half)], true);
                    length * 0.8
                }
            };
            ops.extend(shape.finish().map(|path| Op::Path {
                path,
                fill: (!open).then_some(Fill::Solid(color)),
                even_odd: false,
                stroke: open.then(|| Stroke {
                    cap: LineCap::Round,
                    join: LineJoin::Miter,
                    ..Stroke::solid(color, self.width.max(0.25))
                }),
            }));
            let trim = trim.min(room * 0.95);
            let cut = tiny_skia::Point::from_xy(tip.x - dx * trim, tip.y - dy * trim);
            if at_start {
                segments[0] = S::MoveTo(cut);
            } else {
                match &mut segments[last] {
                    S::LineTo(p) | S::QuadTo(_, p) | S::CubicTo(_, _, p) => *p = cut,
                    _ => {}
                }
            }
        }
        let mut out = PathBuilder::new();
        for segment in segments {
            match segment {
                S::MoveTo(p) => out.move_to(p.x, p.y),
                S::LineTo(p) => out.line_to(p.x, p.y),
                S::QuadTo(c, p) => out.quad_to(c.x, c.y, p.x, p.y),
                S::CubicTo(a, b, p) => out.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
                S::Close => out.close(),
            }
        }
        Some((out.finish()?, ops))
    }
}

fn head(e: &Element) -> Option<Head> {
    let kind = e.attr("type").unwrap_or("none");
    if kind == "none" {
        return None;
    }
    let size = |name| match e.attr(name) {
        Some("sm") => 2.0,
        Some("lg") => 5.0,
        _ => 3.0,
    };
    Some(Head {
        kind: kind.to_owned(),
        width: size("w"),
        length: size("len"),
    })
}

/// Shadows and glows of finished drawing steps. `area` is where they draw, before the effect.
pub fn effects_below(ctx: &Ctx<'_>, effects: &Element, ops: &[Op], area: Rect) -> Vec<Op> {
    let mut out = Vec::new();
    for effect in effects.elements() {
        match effect.local() {
            "outerShdw" => {
                let color = ctx
                    .scheme
                    .child_color(effect, None)
                    .unwrap_or(Color::BLACK.with_alpha(0.4));
                let get = |name| effect.attr(name).map_or(0.0, emu);
                let angle = (effect.num("dir").unwrap_or(0.0) / 60_000.0).to_radians();
                let distance = get("dist");
                let scale = |name| effect.attr(name).and_then(percent).unwrap_or(1.0);
                out.extend(silhouette(
                    ops,
                    area,
                    color,
                    get("blurRad"),
                    0.0,
                    (distance * angle.cos(), distance * angle.sin()),
                    (scale("sx"), scale("sy")),
                    effect.attr("algn").unwrap_or("b"),
                ));
            }
            "glow" => {
                let color = ctx.scheme.child_color(effect, None).unwrap_or(Color::BLACK);
                let radius = effect.attr("rad").map_or(0.0, emu);
                out.extend(silhouette(
                    ops,
                    area,
                    color,
                    radius,
                    radius * 0.6,
                    (0.0, 0.0),
                    (1.0, 1.0),
                    "ctr",
                ));
            }
            "innerShdw" => ctx.note("Inner shadows are not drawn."),
            "reflection" => ctx.note("Reflections are not drawn."),
            "softEdge" => ctx.note("Soft edges are drawn sharp."),
            _ => {}
        }
    }
    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "one value for each setting of the effect"
)]
fn silhouette(
    ops: &[Op],
    area: Rect,
    color: Color,
    blur: f32,
    grow: f32,
    offset: (f32, f32),
    scale: (f32, f32),
    align: &str,
) -> Option<Op> {
    let blur = blur.clamp(0.0, 200.0);
    let margin = blur * 1.5 + grow + 2.0;
    let frame = Rect::new(
        area.x - margin,
        area.y - margin,
        area.w + margin * 2.0,
        area.h + margin * 2.0,
    );
    if color.a == 0 || !(frame.w * frame.h).is_finite() {
        return None;
    }
    let pixels_per_point = (900.0 / frame.w.max(frame.h)).min(1.6);
    let mut page = Page::new(frame.w, frame.h);
    page.background = Color {
        a: 0,
        ..Color::WHITE
    };
    page.ops.push(Op::Group {
        transform: Transform::from_translate(-frame.x, -frame.y),
        clip: None,
        opacity: 1.0,
        ops: ops.to_vec(),
    });
    let raster = rasterize(
        &page,
        RasterOptions {
            scale: pixels_per_point,
            max_side: 1000,
        },
    )
    .ok()?;
    let (w, h) = (raster.width as usize, raster.height as usize);
    let mut alpha: Vec<f32> = raster
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| f32::from(p[3]))
        .collect();
    if grow > 0.0 {
        let reach = (grow * pixels_per_point).round() as usize;
        spread(&mut alpha, w, h, reach, f32::max, |v, _| v);
    }
    let reach = (blur * pixels_per_point / 3.0).round() as usize;
    if reach > 0 {
        for _ in 0..3 {
            spread(&mut alpha, w, h, reach, |a, b| a + b, |v, n| v / n as f32);
        }
    }
    let strength = f32::from(color.a) / 255.0;
    let rgba = alpha
        .iter()
        .flat_map(|a| {
            [
                color.r,
                color.g,
                color.b,
                (a * strength).clamp(0.0, 255.0).round() as u8,
            ]
        })
        .collect();
    let anchor_x = match align {
        "tl" | "l" | "bl" => area.x,
        "tr" | "r" | "br" => area.x + area.w,
        _ => area.x + area.w / 2.0,
    };
    let anchor_y = match align {
        "tl" | "t" | "tr" => area.y,
        "l" | "ctr" | "r" => area.y + area.h / 2.0,
        _ => area.y + area.h,
    };
    Some(Op::Image {
        image: Arc::new(ImageData {
            width: raster.width,
            height: raster.height,
            rgba,
        }),
        rect: Rect::new(
            anchor_x + (frame.x - anchor_x) * scale.0 + offset.0,
            anchor_y + (frame.y - anchor_y) * scale.1 + offset.1,
            frame.w * scale.0.abs(),
            frame.h * scale.1.abs(),
        ),
        crop: None,
        opacity: 1.0,
    })
}

/// Combines each value with its neighbors within `reach`, first along rows and then columns.
fn spread(
    values: &mut [f32],
    w: usize,
    h: usize,
    reach: usize,
    join: impl Fn(f32, f32) -> f32,
    finish: impl Fn(f32, usize) -> f32,
) {
    let mut line = Vec::with_capacity(w.max(h));
    let mut pass = |start: usize, step: usize, count: usize| {
        line.clear();
        line.extend((0..count).map(|i| values[start + i * step]));
        for i in 0..count {
            let from = i.saturating_sub(reach);
            let to = (i + reach).min(count - 1);
            let total = line[from..=to].iter().copied().fold(0.0, &join);
            values[start + i * step] = finish(total, reach * 2 + 1);
        }
    };
    for y in 0..h {
        pass(y * w, 1, w);
    }
    for x in 0..w {
        pass(x, w, h);
    }
}

/// Black or white, whichever reads better on `background`.
pub fn readable_on(background: Color) -> Color {
    if contrast(background, Color::WHITE) >= contrast(background, Color::BLACK) {
        Color::WHITE
    } else {
        Color::BLACK
    }
}
