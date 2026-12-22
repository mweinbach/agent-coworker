//! Fills, lines, arrowheads, and shadows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::deck::Deck;
use super::package::{Package, Rel};
use super::theme::{Scheme, contrast, mix, percent};
use super::xml::Element;
use super::{emu, geometry::Shade};
use crate::render::fonts::FontBook;
use crate::render::image::{ImageData, Recolor};
use crate::render::pattern;
use crate::render::{
    Color, Fill, GradientStop, LineCap, LineJoin, Op, Path, PathBuilder, Rect, Stroke, Transform,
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

    /// Where an `a:hlinkClick` leads: a web address, or `#` and the part name of a slide.
    pub fn link(&self, click: &Element) -> Option<String> {
        let jump = click
            .attr("action")
            .and_then(|a| a.strip_prefix("ppaction://hlinkshowjump?jump="));
        if let Some(jump) = jump {
            let slides = Deck::of(self.package.clone()).ok()?.slides().ok()?;
            let own = slides.iter().position(|s| s.part == self.part)?;
            let to = match jump {
                "firstslide" => 0,
                "previousslide" => own.checked_sub(1)?,
                "nextslide" => own + 1,
                "lastslide" => slides.len() - 1,
                _ => return None,
            };
            return Some(format!("#{}", slides.get(to)?.part));
        }
        let rel = self.rel(click.prefixed("id")?)?;
        if rel.external {
            Some(rel.target)
        } else {
            rel.is("slide").then(|| format!("#{}", rel.target))
        }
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
        let mut image = image;
        for effect in blip.elements() {
            let share = |name| effect.attr(name).and_then(percent);
            let change = match effect.local() {
                "grayscl" => Recolor::Grayscale,
                "biLevel" => Recolor::BlackAndWhite(share("thresh").unwrap_or(0.5)),
                "duotone" => {
                    let colors: Vec<Color> = effect
                        .elements()
                        .filter_map(|e| self.scheme.color(e, None))
                        .collect();
                    let [dark, light] = colors[..] else { continue };
                    Recolor::Duotone(dark, light)
                }
                "lum" => Recolor::Luminance {
                    brightness: share("bright").unwrap_or(0.0),
                    contrast: share("contrast").unwrap_or(0.0),
                },
                "clrChange" => {
                    let from = effect
                        .child("clrFrom")
                        .and_then(|e| self.scheme.child_color(e, None));
                    if let Some(from) = from {
                        image = Arc::new(image.without_color(from));
                    }
                    continue;
                }
                _ => continue,
            };
            image = Arc::new(image.recolored(&change));
        }
        image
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
                // Unknown names look like an even mix.
                let fill = pattern::fill(&name, front, back)
                    .or_else(|| pattern::fill("pct50", front, back));
                out.extend(fill.map(plain));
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
                let shadow = Op::Shadow {
                    ops: ops.to_vec(),
                    color,
                    offset: (distance * angle.cos(), distance * angle.sin()),
                    blur: get("blurRad").clamp(0.0, 200.0),
                };
                let (sx, sy) = (scale("sx"), scale("sy"));
                if (sx, sy) == (1.0, 1.0) {
                    out.push(shadow);
                    continue;
                }
                // A larger or smaller shadow grows from the side it is aligned to.
                let align = effect.attr("algn").unwrap_or("b");
                let place = |start: f32, size: f32, low: char, high: char| {
                    if align.contains(low) {
                        start
                    } else if align.contains(high) {
                        start + size
                    } else {
                        start + size / 2.0
                    }
                };
                let (x, y) = if align == "ctr" {
                    (area.x + area.w / 2.0, area.y + area.h / 2.0)
                } else {
                    (
                        place(area.x, area.w, 'l', 'r'),
                        place(area.y, area.h, 't', 'b'),
                    )
                };
                out.push(Op::Group {
                    transform: Transform::from_row(sx, 0.0, 0.0, sy, x - x * sx, y - y * sy),
                    clip: None,
                    opacity: 1.0,
                    ops: vec![shadow],
                });
            }
            "glow" => out.push(Op::Shadow {
                ops: ops.to_vec(),
                color: ctx.scheme.child_color(effect, None).unwrap_or(Color::BLACK),
                offset: (0.0, 0.0),
                blur: effect.attr("rad").map_or(0.0, emu).clamp(0.0, 200.0),
            }),
            "innerShdw" => ctx.note("Inner shadows are not drawn."),
            "reflection" => ctx.note("Reflections are not drawn."),
            "softEdge" => ctx.note("Soft edges are drawn sharp."),
            _ => {}
        }
    }
    out
}

/// Black or white, whichever reads better on `background`.
pub fn readable_on(background: Color) -> Color {
    if contrast(background, Color::WHITE) >= contrast(background, Color::BLACK) {
        Color::WHITE
    } else {
        Color::BLACK
    }
}
