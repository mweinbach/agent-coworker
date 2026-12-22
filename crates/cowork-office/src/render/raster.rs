//! Draws pages to pixels with `tiny-skia`.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;

use skrifa::font::glyph::outline::{DrawOptions, PathSink};
use skrifa::{DrawMemory, GlyphId};
use tiny_skia::{
    FillRule, FilterQuality, GradientStop as SkStop, LinearGradient, Mask, Paint, Path,
    PathBuilder, PathSegment, Pattern, Pixmap, PixmapPaint, PixmapRef, Point, PremultipliedColorU8,
    RadialGradient, SpreadMode, StrokeDash, Transform,
};

use super::image::ImageData;
use super::text::GlyphRun;
use super::{Color, Fill, GradientStop, Op, Page, Rect, Stroke};

/// Slant used when a family has no italic face.
pub(super) const FAKE_ITALIC_SKEW: f32 = 0.21;
pub(super) const MAX_GROUP_DEPTH: usize = 64;
/// Page-sized layers alive at once. Deeper see-through groups are drawn opaque.
const MAX_LAYERS: usize = 6;

#[derive(Debug, Clone, Copy)]
pub struct RasterOptions {
    /// Pixels per point. 1.0 is 72 dpi.
    pub scale: f32,
    /// The scale is lowered when a page would exceed this many pixels on its longer side.
    pub max_side: u32,
}

impl Default for RasterOptions {
    fn default() -> Self {
        Self {
            scale: 110.0 / 72.0,
            max_side: 2400,
        }
    }
}

/// A drawn page with straight (not premultiplied) alpha.
#[derive(Clone)]
pub struct RasterPage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RasterPage {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }
}

/// Draws `page` at the requested scale.
pub fn rasterize(page: &Page, options: RasterOptions) -> Result<RasterPage, String> {
    let longest = page.width.max(page.height);
    if !longest.is_finite() || page.width <= 0.0 || page.height <= 0.0 {
        return Err("The page has no size.".into());
    }
    let scale = options.scale.min(options.max_side as f32 / longest);
    let width = (page.width * scale).round().max(1.0) as u32;
    let height = (page.height * scale).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(width, height).ok_or("The page is too large to draw.")?;
    pixmap.fill(sk_color(page.background));
    let mut raster = Raster::default();
    let clip = Clip::whole(&pixmap);
    let ts = Transform::from_scale(scale, scale);
    raster.ops(&mut pixmap, &page.ops, ts, &clip, 0);
    let rgba = if page.background.a == 255 {
        pixmap.take()
    } else {
        straight_alpha(&pixmap)
    };
    Ok(RasterPage {
        width,
        height,
        rgba,
    })
}

pub(super) fn straight_alpha(pixmap: &Pixmap) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(pixmap.data().len());
    for p in pixmap.pixels() {
        let c = p.demultiply();
        rgba.extend([c.red(), c.green(), c.blue(), c.alpha()]);
    }
    rgba
}

pub fn encode_png(page: &RasterPage) -> Result<Vec<u8>, String> {
    let pixels = page.rgba.as_chunks::<4>().0;
    let opaque = pixels.iter().all(|p| p[3] == 255);
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, page.width, page.height);
    encoder.set_color(if opaque {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    });
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Balanced);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    if opaque {
        let mut rgb = Vec::with_capacity(pixels.len() * 3);
        for p in pixels {
            rgb.extend_from_slice(&p[..3]);
        }
        writer.write_image_data(&rgb)
    } else {
        writer.write_image_data(&page.rgba)
    }
    .map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

fn sk_color(c: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn solid(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(sk_color(color));
    paint.anti_alias = true;
    paint
}

fn sk_stops(stops: &[GradientStop]) -> Vec<SkStop> {
    stops
        .iter()
        .map(|s| SkStop::new(s.offset, sk_color(s.color)))
        .collect()
}

/// A gradient with no length still shows its last color.
fn last_color(stops: &[GradientStop]) -> Paint<'static> {
    solid(stops.last().map_or(
        Color {
            a: 0,
            ..Color::BLACK
        },
        |s| s.color,
    ))
}

/// Device pixels.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Bounds {
    const NOTHING: Self = Self {
        left: f32::INFINITY,
        top: f32::INFINITY,
        right: f32::NEG_INFINITY,
        bottom: f32::NEG_INFINITY,
    };

    fn of(rect: tiny_skia::Rect, ts: Transform) -> Self {
        let mut out = Self::NOTHING;
        for (x, y) in [
            (rect.left(), rect.top()),
            (rect.right(), rect.top()),
            (rect.left(), rect.bottom()),
            (rect.right(), rect.bottom()),
        ] {
            let mut p = Point::from_xy(x, y);
            ts.map_point(&mut p);
            out = out.union(Self {
                left: p.x,
                top: p.y,
                right: p.x,
                bottom: p.y,
            });
        }
        out
    }

    fn union(self, o: Self) -> Self {
        Self {
            left: self.left.min(o.left),
            top: self.top.min(o.top),
            right: self.right.max(o.right),
            bottom: self.bottom.max(o.bottom),
        }
    }

    fn intersect(self, o: Self) -> Self {
        Self {
            left: self.left.max(o.left),
            top: self.top.max(o.top),
            right: self.right.min(o.right),
            bottom: self.bottom.min(o.bottom),
        }
    }

    fn grow(self, by: f32) -> Self {
        Self {
            left: self.left - by,
            top: self.top - by,
            right: self.right + by,
            bottom: self.bottom + by,
        }
    }

    /// False when either has no area, or is not a number.
    fn overlaps(self, o: Self) -> bool {
        let both = self.intersect(o);
        both.left < both.right && both.top < both.bottom
    }

    fn contains(self, o: Self) -> bool {
        self.left <= o.left && self.top <= o.top && self.right >= o.right && self.bottom >= o.bottom
    }

    fn to_path(self) -> Option<Path> {
        tiny_skia::Rect::from_ltrb(self.left, self.top, self.right, self.bottom)
            .map(PathBuilder::from_rect)
    }
}

fn stroke_reach(stroke: &Stroke, ts: Transform) -> f32 {
    let (sx, sy) = ts.get_scale();
    // Mitered corners stick out by up to four half widths.
    stroke.width.max(0.0) * 2.0 * sx.max(sy) + 1.0
}

/// A box that surely holds the run, without looking at its glyphs.
fn run_bounds(run: &GlyphRun, ts: Transform) -> Bounds {
    tiny_skia::Rect::from_ltrb(
        run.x - run.size,
        run.y - run.size * 2.0,
        run.x + run.width.max(0.0) + run.size,
        run.y + run.size * 1.5,
    )
    .map_or(Bounds::NOTHING, |rect| Bounds::of(rect, ts))
}

/// The area that `ops` may touch.
fn ops_bounds(ops: &[Op], ts: Transform, depth: usize) -> Bounds {
    let mut out = Bounds::NOTHING;
    if depth >= MAX_GROUP_DEPTH {
        return out;
    }
    for op in ops {
        let one = match op {
            Op::Path { path, stroke, .. } => {
                let reach = stroke.as_ref().map_or(1.0, |s| stroke_reach(s, ts));
                Bounds::of(path.bounds(), ts).grow(reach)
            }
            Op::Glyphs(run) => run_bounds(run, ts),
            Op::Image { rect, .. } => rect
                .to_path()
                .map_or(Bounds::NOTHING, |p| Bounds::of(p.bounds(), ts).grow(1.0)),
            Op::Group {
                transform,
                clip,
                ops,
                ..
            } => {
                let ts = ts.pre_concat(*transform);
                let inside = ops_bounds(ops, ts, depth + 1);
                match clip {
                    Some(clip) => inside.intersect(Bounds::of(clip.bounds(), ts).grow(1.0)),
                    None => inside,
                }
            }
            Op::Shadow {
                ops, offset, blur, ..
            } => {
                let ts = ts.pre_translate(offset.0, offset.1);
                ops_bounds(ops, ts, depth + 1).grow(blur_reach(*blur, ts))
            }
            Op::Link { .. } => continue,
        };
        if one.left < one.right && one.top < one.bottom {
            out = out.union(one);
        }
    }
    out
}

/// The area that a shadow covers.
pub(super) fn shadow_area(op: &Op, depth: usize) -> Option<Rect> {
    let b = ops_bounds(std::slice::from_ref(op), Transform::identity(), depth);
    let area = Rect::new(b.left, b.top, b.right - b.left, b.bottom - b.top);
    area.to_path().map(|_| area)
}

/// Standard deviation in pixels for a blur given in points.
fn blur_sigma(blur: f32, ts: Transform) -> f32 {
    let (sx, sy) = ts.get_scale();
    (blur.max(0.0) * (sx + sy) / 4.0).min(200.0)
}

fn blur_reach(blur: f32, ts: Transform) -> f32 {
    blur_sigma(blur, ts) * 3.0 + 1.0
}

/// Where drawing is allowed. Rectangles are tracked by their edges, so a mask is only made for
/// content that crosses one or for other shapes.
#[derive(Clone)]
struct Clip {
    area: Bounds,
    shape: Option<Rc<ClipShape>>,
}

struct ClipShape {
    parent: Option<Rc<ClipShape>>,
    path: Path,
    ts: Transform,
    /// This clip and all its parents are upright rectangles, so `Clip::area` says it all.
    upright: bool,
    mask: OnceCell<Option<Mask>>,
}

impl ClipShape {
    fn mask(&self, width: u32, height: u32) -> Option<&Mask> {
        self.mask
            .get_or_init(|| {
                let parent = match &self.parent {
                    Some(parent) => Some(parent.mask(width, height)?),
                    None => None,
                };
                if let Some(parent) = parent {
                    let mut mask = parent.clone();
                    mask.intersect_path(&self.path, FillRule::Winding, true, self.ts);
                    return Some(mask);
                }
                let mut mask = Mask::new(width, height)?;
                mask.fill_path(&self.path, FillRule::Winding, true, self.ts);
                Some(mask)
            })
            .as_ref()
    }
}

impl Clip {
    fn whole(pixmap: &Pixmap) -> Self {
        Self {
            area: Bounds {
                left: 0.0,
                top: 0.0,
                right: pixmap.width() as f32,
                bottom: pixmap.height() as f32,
            },
            shape: None,
        }
    }

    fn and(&self, path: &Path, ts: Transform) -> Self {
        let area = self.area.intersect(Bounds::of(path.bounds(), ts));
        let upright = !ts.has_skew()
            && is_rectangle(path)
            && self.shape.as_ref().is_none_or(|shape| shape.upright);
        // The area of upright clips already includes every parent.
        let whole = upright.then(|| area.to_path()).flatten();
        let shape = match whole {
            Some(path) => ClipShape {
                parent: None,
                path,
                ts: Transform::identity(),
                upright,
                mask: OnceCell::new(),
            },
            None => ClipShape {
                parent: self.shape.clone(),
                path: path.clone(),
                ts,
                upright: false,
                mask: OnceCell::new(),
            },
        };
        Self {
            area,
            shape: Some(Rc::new(shape)),
        }
    }

    /// The visible part of `item` in whole pixels, when it crosses the edge of a small upright
    /// clip. Drawing that part on its own is much cheaper than a page-sized mask, which matters
    /// for a sheet with text cut off in hundreds of cells.
    fn cell(&self, item: Bounds) -> Option<Bounds> {
        let shape = self.shape.as_ref()?;
        if !shape.upright || self.area.contains(item) || !self.area.overlaps(item) {
            return None;
        }
        let part = self.area.intersect(item);
        let part = Bounds {
            left: part.left.round(),
            top: part.top.round(),
            right: part.right.round(),
            bottom: part.bottom.round(),
        };
        let (width, height) = (part.right - part.left, part.bottom - part.top);
        (width >= 1.0 && height >= 1.0 && width * height < 100_000.0).then_some(part)
    }

    /// `None` when nothing inside `item` can show. Otherwise the mask to draw it with, if it needs
    /// one.
    fn check(&self, item: Bounds, pixmap: &Pixmap) -> Option<Option<&Mask>> {
        if !self.area.overlaps(item) {
            return None;
        }
        match &self.shape {
            Some(shape) if !(shape.upright && self.area.contains(item)) => {
                shape.mask(pixmap.width(), pixmap.height()).map(Some)
            }
            _ => Some(None),
        }
    }
}

fn is_rectangle(path: &Path) -> bool {
    let bounds = path.bounds();
    let corner = |p: Point| {
        (p.x == bounds.left() || p.x == bounds.right())
            && (p.y == bounds.top() || p.y == bounds.bottom())
    };
    let mut points = Vec::with_capacity(5);
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) if points.is_empty() => points.push(p),
            PathSegment::LineTo(p) if points.len() < 5 => points.push(p),
            PathSegment::Close => {}
            _ => return false,
        }
    }
    if points.len() == 5 && points[0] == points[4] {
        points.pop();
    }
    points.len() == 4
        && points.iter().all(|p| corner(*p))
        && (0..4).all(|i| {
            let (a, b) = (points[i], points[(i + 1) % 4]);
            (a.x == b.x) != (a.y == b.y)
        })
}

#[derive(Default)]
struct Outline(PathBuilder);

impl PathSink for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to(cx, cy, x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.cubic_to(ax, ay, bx, by, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

type GlyphKey = (fontdb::ID, u32);

#[derive(Default)]
struct Raster {
    glyphs: HashMap<GlyphKey, Option<Path>>,
    bitmaps: HashMap<GlyphKey, Option<(ImageData, Rect)>>,
    layers: usize,
}

/// A transparent picture of part of the page.
struct Layer {
    pixmap: Pixmap,
    x: i32,
    y: i32,
}

impl Layer {
    fn over(area: Bounds) -> Option<Self> {
        if !(area.left < area.right && area.top < area.bottom) {
            return None;
        }
        let (x, y) = (area.left.floor(), area.top.floor());
        let width = (area.right.ceil() - x) as u32;
        let height = (area.bottom.ceil() - y) as u32;
        Some(Self {
            pixmap: Pixmap::new(width, height)?,
            x: x as i32,
            y: y as i32,
        })
    }
}

impl Raster {
    fn ops(&mut self, pixmap: &mut Pixmap, ops: &[Op], ts: Transform, clip: &Clip, depth: usize) {
        for op in ops {
            match op {
                Op::Path {
                    path,
                    fill,
                    even_odd,
                    stroke,
                } => {
                    let mut area = Bounds::of(path.bounds(), ts).grow(1.0);
                    if let Some(stroke) = stroke {
                        area = area.grow(stroke_reach(stroke, ts));
                    }
                    let Some(mask) = clip.check(area, pixmap) else {
                        continue;
                    };
                    if let Some(fill) = fill {
                        let rule = if *even_odd {
                            FillRule::EvenOdd
                        } else {
                            FillRule::Winding
                        };
                        fill_path(pixmap, path, fill, rule, ts, mask);
                    }
                    if let Some(stroke) = stroke {
                        stroke_path(pixmap, path, stroke, ts, mask);
                    }
                }
                Op::Glyphs(run) => self.run(pixmap, run, ts, clip),
                Op::Image {
                    image,
                    rect,
                    crop,
                    opacity,
                } => draw_image(pixmap, image, *rect, *crop, *opacity, ts, clip),
                Op::Group {
                    transform,
                    clip: path,
                    opacity,
                    ops,
                } => {
                    if depth >= MAX_GROUP_DEPTH {
                        continue;
                    }
                    let ts = ts.pre_concat(*transform);
                    let inner = path.as_ref().map(|path| clip.and(path, ts));
                    let clip = inner.as_ref().unwrap_or(clip);
                    if *opacity >= 0.999 || self.layers >= MAX_LAYERS {
                        self.ops(pixmap, ops, ts, clip, depth + 1);
                    } else if let Some(layer) = self.layer(ops, ts, clip, 0.0, depth) {
                        composite(pixmap, &layer, *opacity, clip);
                    }
                }
                Op::Shadow {
                    ops,
                    color,
                    offset,
                    blur,
                } => {
                    if depth >= MAX_GROUP_DEPTH || self.layers >= MAX_LAYERS {
                        continue;
                    }
                    let ts = ts.pre_translate(offset.0, offset.1);
                    let reach = blur_reach(*blur, ts);
                    if let Some(mut layer) = self.layer(ops, ts, clip, reach, depth) {
                        silhouette(&mut layer.pixmap, *color, blur_sigma(*blur, ts));
                        composite(pixmap, &layer, 1.0, clip);
                    }
                }
                Op::Link { .. } => {}
            }
        }
    }

    /// Draws `ops` apart from the page, with `margin` pixels of room around them.
    fn layer(
        &mut self,
        ops: &[Op],
        ts: Transform,
        clip: &Clip,
        margin: f32,
        depth: usize,
    ) -> Option<Layer> {
        let area = ops_bounds(ops, ts, depth)
            .grow(margin)
            .intersect(clip.area.grow(margin));
        let mut layer = Layer::over(area)?;
        self.layers += 1;
        let inner = Clip::whole(&layer.pixmap);
        let ts = ts.post_translate(-layer.x as f32, -layer.y as f32);
        self.ops(&mut layer.pixmap, ops, ts, &inner, depth + 1);
        self.layers -= 1;
        Some(layer)
    }

    fn outline(&mut self, run: &GlyphRun, id: u32) -> Option<&Path> {
        self.glyphs
            .entry((run.face.id, id))
            .or_insert_with(|| {
                let glyphs = run.face.font.outline_glyphs();
                let glyph = glyphs.get(GlyphId::new(id))?;
                let mut out = Outline::default();
                glyph
                    .draw(&DrawOptions::default(), DrawMemory::Scratch, &mut out)
                    .ok()?;
                out.0.finish()
            })
            .as_ref()
    }

    fn run(&mut self, pixmap: &mut Pixmap, run: &GlyphRun, ts: Transform, clip: &Clip) {
        if !clip.area.overlaps(run_bounds(run, ts)) {
            return;
        }
        let em = run.face.units_per_em();
        let scale = run.size / em;
        let skew = if run.face.fake_italic {
            FAKE_ITALIC_SKEW
        } else {
            0.0
        };
        let has_bitmaps = run.face.has_bitmaps();
        let mut combined = PathBuilder::new();
        for glyph in &run.glyphs {
            let (x, y) = (run.x + glyph.x, run.y + glyph.y);
            if has_bitmaps {
                let bitmap = self
                    .bitmaps
                    .entry((run.face.id, glyph.id))
                    .or_insert_with(|| run.face.bitmap(glyph.id));
                if let Some((image, place)) = bitmap {
                    let rect = Rect::new(
                        x + place.x * run.size,
                        y + place.y * run.size,
                        place.w * run.size,
                        place.h * run.size,
                    );
                    draw_image(pixmap, image, rect, None, 1.0, ts, clip);
                    continue;
                }
            }
            let place =
                Transform::from_row(scale * run.face.x_scale, 0.0, skew * scale, -scale, x, y);
            if let Some(path) = self
                .outline(run, glyph.id)
                .and_then(|p| p.clone().transform(place))
            {
                combined.push_path(&path);
            }
        }
        let Some(path) = combined.finish() else {
            return;
        };
        let bold = run
            .face
            .fake_bold
            .then(|| Stroke::solid(run.color, run.size / 32.0));
        let reach = bold.as_ref().map_or(1.0, |s| stroke_reach(s, ts));
        let area = Bounds::of(path.bounds(), ts).grow(reach);
        let draw = |pixmap: &mut Pixmap, ts: Transform, mask: Option<&Mask>| {
            pixmap.fill_path(&path, &solid(run.color), FillRule::Winding, ts, mask);
            if let Some(stroke) = &bold {
                stroke_path(pixmap, &path, stroke, ts, mask);
            }
        };
        if let Some(cell) = clip.cell(area)
            && let Some(mut part) = Layer::over(cell)
        {
            let ts = ts.post_translate(-part.x as f32, -part.y as f32);
            draw(&mut part.pixmap, ts, None);
            composite(pixmap, &part, 1.0, &Clip::whole(pixmap));
        } else if let Some(mask) = clip.check(area, pixmap) {
            draw(pixmap, ts, mask);
        }
    }
}

fn composite(pixmap: &mut Pixmap, layer: &Layer, opacity: f32, clip: &Clip) {
    let area = Bounds {
        left: layer.x as f32,
        top: layer.y as f32,
        right: layer.x as f32 + layer.pixmap.width() as f32,
        bottom: layer.y as f32 + layer.pixmap.height() as f32,
    };
    let Some(mask) = clip.check(area, pixmap) else {
        return;
    };
    let paint = PixmapPaint {
        opacity: opacity.clamp(0.0, 1.0),
        ..PixmapPaint::default()
    };
    let at = Transform::identity();
    pixmap.draw_pixmap(layer.x, layer.y, layer.pixmap.as_ref(), &paint, at, mask);
}

/// Replaces a picture with its outline in one color, blurred.
fn silhouette(pixmap: &mut Pixmap, color: Color, sigma: f32) {
    let (width, height) = (pixmap.width() as usize, pixmap.height() as usize);
    let mut alpha: Vec<u8> = pixmap.pixels().iter().map(|p| p.alpha()).collect();
    if sigma > 0.3 {
        blur(&mut alpha, width, height, sigma);
    }
    for (pixel, alpha) in pixmap.pixels_mut().iter_mut().zip(alpha) {
        let a = (u16::from(alpha) * u16::from(color.a) / 255) as u8;
        *pixel = tiny_skia::ColorU8::from_rgba(color.r, color.g, color.b, a).premultiply();
    }
}

/// Three box blurs, which are close to a Gaussian and take the same time for any radius.
fn blur(alpha: &mut Vec<u8>, width: usize, height: usize, sigma: f32) {
    let ideal = (sigma * sigma * 4.0 + 1.0).sqrt();
    let radius = (((ideal - 1.0) / 2.0).round() as usize).max(1);
    let mut other = vec![0u8; alpha.len()];
    for _ in 0..3 {
        blur_rows(alpha, &mut other, width, radius);
    }
    let mut turned = transpose(alpha, width, height);
    for _ in 0..3 {
        blur_rows(&mut turned, &mut other, height, radius);
    }
    *alpha = transpose(&turned, height, width);
}

fn blur_rows(data: &mut Vec<u8>, other: &mut Vec<u8>, width: usize, radius: usize) {
    let span = (radius * 2 + 1) as u32;
    for (row, out) in data.chunks_exact(width).zip(other.chunks_exact_mut(width)) {
        let mut sum: u32 = row.iter().take(radius).map(|&v| u32::from(v)).sum();
        for (x, out) in out.iter_mut().enumerate() {
            sum += row.get(x + radius).map_or(0, |&v| u32::from(v));
            *out = ((sum + span / 2) / span) as u8;
            if x >= radius {
                sum -= u32::from(row[x - radius]);
            }
        }
    }
    std::mem::swap(data, other);
}

fn transpose(data: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0; data.len()];
    for (y, row) in data.chunks_exact(width).enumerate() {
        for (x, &value) in row.iter().enumerate() {
            out[x * height + y] = value;
        }
    }
    out
}

fn fill_path(
    pixmap: &mut Pixmap,
    path: &Path,
    fill: &Fill,
    rule: FillRule,
    ts: Transform,
    mask: Option<&Mask>,
) {
    let (shader, stops) = match fill {
        Fill::Solid(color) => {
            pixmap.fill_path(path, &solid(*color), rule, ts, mask);
            return;
        }
        Fill::Linear { from, to, stops } => (
            LinearGradient::new(
                Point::from_xy(from.0, from.1),
                Point::from_xy(to.0, to.1),
                sk_stops(stops),
                SpreadMode::Pad,
                Transform::identity(),
            ),
            stops,
        ),
        Fill::Radial {
            center,
            radius,
            stops,
        } => {
            let center = Point::from_xy(center.0, center.1);
            (
                RadialGradient::new(
                    center,
                    0.0,
                    center,
                    *radius,
                    sk_stops(stops),
                    SpreadMode::Pad,
                    Transform::identity(),
                ),
                stops,
            )
        }
        Fill::Tile {
            image,
            tile,
            smooth,
        } => {
            if !(tile.w > 0.0 && tile.h > 0.0) {
                return;
            }
            let shrink_to = if *smooth {
                tile.w * ts.get_scale().0
            } else {
                f32::INFINITY
            };
            let Some(source) = Source::new(image, shrink_to) else {
                return;
            };
            let pixels = source.as_ref();
            // A pattern stays crisp and even when each of its pixels covers whole pixels here.
            let (sx, sy) = ts.get_scale();
            let snap = |size: f32, scale: f32| match smooth {
                true => size,
                false => (size * scale).round().max(1.0) / scale,
            };
            let place = Transform::from_row(
                snap(tile.w / pixels.width() as f32, sx),
                0.0,
                0.0,
                snap(tile.h / pixels.height() as f32, sy),
                tile.x,
                tile.y,
            );
            let quality = if *smooth {
                FilterQuality::Bilinear
            } else {
                FilterQuality::Nearest
            };
            let paint = Paint {
                shader: Pattern::new(pixels, SpreadMode::Repeat, quality, 1.0, place),
                anti_alias: true,
                ..Paint::default()
            };
            pixmap.fill_path(path, &paint, rule, ts, mask);
            return;
        }
    };
    let paint = match shader {
        Some(shader) => Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        },
        None => last_color(stops),
    };
    pixmap.fill_path(path, &paint, rule, ts, mask);
}

fn stroke_path(pixmap: &mut Pixmap, path: &Path, s: &Stroke, ts: Transform, mask: Option<&Mask>) {
    if s.width < 0.0 || !s.width.is_finite() {
        return;
    }
    // Drawings from a file can ask for more dashes than anyone could see.
    let bounds = path.bounds();
    let dashes = (bounds.width() + bounds.height()) / s.dash.iter().sum::<f32>();
    let dash = (s.dash.len() >= 2 && s.dash.len().is_multiple_of(2) && dashes < 20_000.0)
        .then(|| StrokeDash::new(s.dash.clone(), 0.0))
        .flatten();
    let stroke = tiny_skia::Stroke {
        width: s.width,
        line_cap: s.cap,
        line_join: s.join,
        dash,
        ..tiny_skia::Stroke::default()
    };
    pixmap.stroke_path(path, &solid(s.color), &stroke, ts, mask);
}

/// Picture pixels with premultiplied alpha, near the size they are drawn at.
enum Source<'a> {
    Borrowed(PixmapRef<'a>),
    Owned(Pixmap),
}

impl<'a> Source<'a> {
    fn new(image: &'a ImageData, drawn_width: f32) -> Option<Self> {
        let whole = PixmapRef::from_bytes(&image.rgba, image.width, image.height)?;
        let mut source = if image.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255) {
            Self::Borrowed(whole)
        } else {
            let mut data = image.rgba.clone();
            for p in data.as_chunks_mut::<4>().0 {
                let a = u16::from(p[3]);
                for c in &mut p[..3] {
                    *c = ((u16::from(*c) * a + 127) / 255) as u8;
                }
            }
            let size = tiny_skia::IntSize::from_wh(image.width, image.height)?;
            Self::Owned(Pixmap::from_vec(data, size)?)
        };
        // Shrinking with bilinear sampling alone skips pixels, so halve the picture until it is
        // close.
        while let current = source.as_ref()
            && current.width() as f32 > drawn_width * 2.0
            && current.width() >= 2
            && current.height() >= 2
            && let Some(next) = halve(current)
        {
            source = Self::Owned(next);
        }
        Some(source)
    }

    fn as_ref(&self) -> PixmapRef<'_> {
        match self {
            Self::Borrowed(source) => *source,
            Self::Owned(source) => source.as_ref(),
        }
    }
}

fn draw_image(
    pixmap: &mut Pixmap,
    image: &ImageData,
    rect: Rect,
    crop: Option<Rect>,
    opacity: f32,
    ts: Transform,
    clip: &Clip,
) {
    let crop = crop.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
    if crop.w <= 0.0 || crop.h <= 0.0 {
        return;
    }
    let Some(path) = rect.to_path() else {
        return;
    };
    let area = Bounds::of(path.bounds(), ts).grow(1.0);
    let Some(mask) = clip.check(area, pixmap) else {
        return;
    };
    let Some(source) = Source::new(image, rect.w / crop.w * ts.get_scale().0) else {
        return;
    };
    let source = source.as_ref();
    let sx = rect.w / (crop.w * source.width() as f32);
    let sy = rect.h / (crop.h * source.height() as f32);
    let place = Transform::from_row(
        sx,
        0.0,
        0.0,
        sy,
        rect.x - crop.x * source.width() as f32 * sx,
        rect.y - crop.y * source.height() as f32 * sy,
    );
    let opacity = opacity.clamp(0.0, 1.0);
    let paint = Paint {
        shader: Pattern::new(
            source,
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            opacity,
            place,
        ),
        anti_alias: true,
        ..Paint::default()
    };
    pixmap.fill_path(&path, &paint, FillRule::Winding, ts, mask);
}

fn halve(source: PixmapRef<'_>) -> Option<Pixmap> {
    let (w, h) = (source.width() / 2, source.height() / 2);
    let mut out = Pixmap::new(w, h)?;
    let stride = source.width() as usize;
    let from = source.pixels();
    for (y, row) in out.pixels_mut().chunks_exact_mut(w as usize).enumerate() {
        let top = &from[y * 2 * stride..][..stride];
        let bottom = &from[(y * 2 + 1) * stride..][..stride];
        let pairs = top.as_chunks::<2>().0.iter().zip(bottom.as_chunks::<2>().0);
        for (pixel, (a, b)) in row.iter_mut().zip(pairs) {
            let mean = |channel: fn(PremultipliedColorU8) -> u8| {
                let sum: u16 = [a[0], a[1], b[0], b[1]]
                    .iter()
                    .map(|p| u16::from(channel(*p)))
                    .sum();
                ((sum + 2) / 4) as u8
            };
            let alpha = mean(|p| p.alpha());
            // Rounding can put a channel one step above alpha, which is not a valid pixel.
            *pixel = PremultipliedColorU8::from_rgba(
                mean(|p| p.red()).min(alpha),
                mean(|p| p.green()).min(alpha),
                mean(|p| p.blue()).min(alpha),
                alpha,
            )?;
        }
    }
    Some(out)
}
