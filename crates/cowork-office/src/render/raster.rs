//! Draws pages to pixels with `tiny-skia`.

use std::collections::HashMap;

use skrifa::font::glyph::bitmap::Pixels;
use skrifa::font::glyph::outline::{DrawOptions, PathSink};
use skrifa::{DrawMemory, GlyphId};
use tiny_skia::{
    FillRule, FilterQuality, GradientStop as SkStop, LinearGradient, Mask, Paint, Path,
    PathBuilder, Pattern, Pixmap, PixmapPaint, PixmapRef, Point, RadialGradient, Shader,
    SpreadMode, StrokeDash, Transform,
};

use super::image::ImageData;
use super::text::GlyphRun;
use super::{Color, Fill, GradientStop, Op, Page, Rect, Stroke};

/// Slant used when a family has no italic face.
const FAKE_ITALIC_SKEW: f32 = 0.21;
const MAX_GROUP_DEPTH: usize = 64;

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
    let mut raster = Raster {
        glyphs: HashMap::new(),
    };
    raster.ops(
        &mut pixmap,
        &page.ops,
        Transform::from_scale(scale, scale),
        None,
        0,
    );
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    Ok(RasterPage {
        width,
        height,
        rgba,
    })
}

pub fn encode_png(page: &RasterPage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, page.width, page.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer
        .write_image_data(&page.rgba)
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

fn fill_paint(fill: &Fill) -> Paint<'static> {
    let (shader, stops) = match fill {
        Fill::Solid(color) => return solid(*color),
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
    };
    match shader {
        Some(shader) => Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        },
        // A gradient with no length still shows its last color.
        None => solid(stops.last().map_or(
            Color {
                a: 0,
                ..Color::BLACK
            },
            |s| s.color,
        )),
    }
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

struct Raster {
    glyphs: HashMap<(fontdb::ID, u32), Option<Path>>,
}

impl Raster {
    fn ops(
        &mut self,
        pixmap: &mut Pixmap,
        ops: &[Op],
        ts: Transform,
        clip: Option<&Mask>,
        depth: usize,
    ) {
        for op in ops {
            match op {
                Op::Path {
                    path,
                    fill,
                    even_odd,
                    stroke,
                } => {
                    if let Some(fill) = fill {
                        let rule = if *even_odd {
                            FillRule::EvenOdd
                        } else {
                            FillRule::Winding
                        };
                        pixmap.fill_path(path, &fill_paint(fill), rule, ts, clip);
                    }
                    if let Some(stroke) = stroke {
                        stroke_path(pixmap, path, stroke, ts, clip);
                    }
                }
                Op::Glyphs(run) => self.run(pixmap, run, ts, clip),
                Op::Image {
                    image,
                    rect,
                    crop,
                    opacity,
                } => {
                    draw_image(pixmap, image, *rect, *crop, *opacity, ts, clip);
                }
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
                    let mask = path.as_ref().map(|path| {
                        let mut mask = clip.cloned().or_else(|| {
                            let mut m = Mask::new(pixmap.width(), pixmap.height())?;
                            m.data_mut().fill(255);
                            Some(m)
                        })?;
                        mask.intersect_path(path, FillRule::Winding, true, ts);
                        Some(mask)
                    });
                    let clip = match &mask {
                        Some(mask) => mask.as_ref(),
                        None => clip,
                    };
                    if *opacity >= 0.999 {
                        self.ops(pixmap, ops, ts, clip, depth + 1);
                    } else if let Some(mut layer) = Pixmap::new(pixmap.width(), pixmap.height()) {
                        self.ops(&mut layer, ops, ts, clip, depth + 1);
                        let paint = PixmapPaint {
                            opacity: opacity.max(0.0),
                            ..PixmapPaint::default()
                        };
                        pixmap.draw_pixmap(
                            0,
                            0,
                            layer.as_ref(),
                            &paint,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                Op::Link { .. } => {}
            }
        }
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

    fn run(&mut self, pixmap: &mut Pixmap, run: &GlyphRun, ts: Transform, clip: Option<&Mask>) {
        let em = run.face.units_per_em();
        let scale = run.size / em;
        let skew = if run.face.fake_italic {
            FAKE_ITALIC_SKEW
        } else {
            0.0
        };
        let mut combined = PathBuilder::new();
        for glyph in &run.glyphs {
            let (x, y) = (run.x + glyph.x, run.y + glyph.y);
            let place =
                Transform::from_row(scale * run.face.x_scale, 0.0, skew * scale, -scale, x, y);
            if let Some(image) = bitmap_glyph(run, glyph.id) {
                let bottom = y + run.size * 0.125;
                let rect = Rect::new(x, bottom - run.size, run.size, run.size);
                draw_image(pixmap, &image, rect, None, 1.0, ts, clip);
            } else if let Some(path) = self
                .outline(run, glyph.id)
                .and_then(|p| p.clone().transform(place))
            {
                combined.push_path(&path);
            }
        }
        if let Some(path) = combined.finish() {
            let paint = solid(run.color);
            pixmap.fill_path(&path, &paint, FillRule::Winding, ts, clip);
            if run.face.fake_bold {
                let stroke = Stroke::solid(run.color, run.size / 32.0);
                stroke_path(pixmap, &path, &stroke, ts, clip);
            }
        }
    }
}

fn bitmap_glyph(run: &GlyphRun, id: u32) -> Option<ImageData> {
    let strikes = run.face.font.bitmap_strikes();
    if strikes.is_empty() {
        return None;
    }
    let glyph = strikes.select_bitmap(GlyphId::new(id), None)?;
    match glyph.pixels() {
        Pixels::Png(bytes) => ImageData::decode(bytes).ok(),
        _ => None,
    }
}

fn stroke_path(pixmap: &mut Pixmap, path: &Path, s: &Stroke, ts: Transform, clip: Option<&Mask>) {
    if s.width < 0.0 || !s.width.is_finite() {
        return;
    }
    let dash = (s.dash.len() >= 2 && s.dash.len().is_multiple_of(2))
        .then(|| StrokeDash::new(s.dash.clone(), 0.0))
        .flatten();
    let stroke = tiny_skia::Stroke {
        width: s.width,
        line_cap: s.cap,
        line_join: s.join,
        dash,
        ..tiny_skia::Stroke::default()
    };
    pixmap.stroke_path(path, &solid(s.color), &stroke, ts, clip);
}

fn draw_image(
    pixmap: &mut Pixmap,
    image: &ImageData,
    rect: Rect,
    crop: Option<Rect>,
    opacity: f32,
    ts: Transform,
    clip: Option<&Mask>,
) {
    let crop = crop.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
    if crop.w <= 0.0 || crop.h <= 0.0 {
        return;
    }
    let mut data = image.rgba.clone();
    for p in data.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        for c in &mut p[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    let Some(source) = PixmapRef::from_bytes(&data, image.width, image.height) else {
        return;
    };
    let Some(path) = rect.to_path() else {
        return;
    };
    // Shrinking with bilinear sampling alone skips pixels, so halve the picture until it is close.
    let drawn = rect.w / crop.w * ts.get_scale().0;
    let mut reduced: Option<Pixmap> = None;
    while let current = reduced.as_ref().map_or(source, Pixmap::as_ref)
        && current.width() as f32 > drawn * 2.0
        && current.width() >= 2
        && current.height() >= 2
        && let Some(next) = halve(current)
    {
        reduced = Some(next);
    }
    let source = reduced.as_ref().map_or(source, Pixmap::as_ref);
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
    let shader: Shader<'_> = Pattern::new(
        source,
        SpreadMode::Pad,
        FilterQuality::Bilinear,
        opacity.clamp(0.0, 1.0),
        place,
    );
    let paint = Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    };
    pixmap.fill_path(&path, &paint, FillRule::Winding, ts, clip);
}

fn halve(source: PixmapRef<'_>) -> Option<Pixmap> {
    let (w, h) = (source.width() / 2, source.height() / 2);
    let mut out = Pixmap::new(w, h)?;
    let stride = source.width() as usize * 4;
    let from = source.data();
    for (y, row) in out.data_mut().chunks_exact_mut(w as usize * 4).enumerate() {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let i = y * 2 * stride + x * 8;
            for (c, out) in pixel.iter_mut().enumerate() {
                let sum = [i, i + 4, i + stride, i + stride + 4]
                    .iter()
                    .map(|&at| u16::from(from[at + c]))
                    .sum::<u16>();
                *out = ((sum + 2) / 4) as u8;
            }
        }
    }
    Some(out)
}
