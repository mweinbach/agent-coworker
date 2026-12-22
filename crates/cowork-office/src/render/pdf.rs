//! Writes pages as a PDF with real text, embedded font subsets, vector shapes, and links.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use fontdb::ID;
use krilla::Document;
use krilla::action::LinkAction;
use krilla::annotation::{LinkAnnotation, Target};
use krilla::color::rgb;
use krilla::destination::XyzDestination;
use krilla::error::KrillaError;
use krilla::geom::{self, Size};
use krilla::image::Image;
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{self, FillRule, SpreadMethod};
use krilla::surface::Surface;
use krilla::text::{Font, GlyphId, KrillaGlyph};
use tiny_skia::{LineCap, LineJoin, Path, PathSegment, Point, Transform};

use super::image::ImageData;
use super::raster::{FAKE_ITALIC_SKEW, MAX_GROUP_DEPTH, shadow_area};
use super::text::GlyphRun;
use super::{Color, Fill, GradientStop, Op, Page, RasterOptions, Rect, Stroke, rasterize};

/// Pictures with more pixels per inch than this are reduced.
const PICTURE_DPI: f32 = 220.0;
/// Shadows are blurry, so they need few pixels.
const SHADOW_DPI: f32 = 110.0;
const JPEG_QUALITY: u8 = 90;
const MAX_URL: usize = 2_048;

#[derive(Debug, Clone, Default)]
pub struct PdfMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
}

pub fn write_pdf(pages: &[&Page], metadata: &PdfMetadata) -> Result<Vec<u8>, String> {
    if pages.is_empty() {
        return Err("There are no pages to write.".into());
    }
    let mut writer = Writer::default();
    loop {
        match writer.document(pages, metadata) {
            Ok(bytes) => return Ok(bytes),
            // Some fonts cannot be embedded. Their letters are drawn as shapes instead.
            Err(KrillaError::Font(font, reason)) => {
                let id = writer
                    .fonts
                    .iter()
                    .find(|(_, f)| f.as_ref() == Some(&font))
                    .map(|(id, _)| *id);
                if !id.is_some_and(|id| writer.outlined.insert(id)) {
                    return Err(format!("A font could not be added to the PDF: {reason}"));
                }
            }
            Err(e) => return Err(format!("The PDF could not be written: {e}")),
        }
    }
}

#[derive(Default)]
struct Writer {
    fonts: HashMap<ID, Option<Font>>,
    /// Fonts to draw as shapes.
    outlined: HashSet<ID>,
    /// By address and reduction. The pages keep the pictures alive.
    pictures: HashMap<(usize, u32), Image>,
    links: Vec<(geom::Rect, String)>,
    /// Named pages by number, counted from zero.
    names: HashMap<String, usize>,
}

impl Writer {
    fn document(&mut self, pages: &[&Page], info: &PdfMetadata) -> Result<Vec<u8>, KrillaError> {
        let mut document = Document::new();
        let mut metadata = Metadata::new();
        if let Some(title) = &info.title {
            metadata = metadata.title(title.clone());
        }
        if let Some(author) = &info.author {
            metadata = metadata.authors(vec![author.clone()]);
        }
        document.set_metadata(metadata);
        for (i, page) in pages.iter().enumerate() {
            if let Some(name) = &page.name {
                self.names.entry(name.clone()).or_insert(i);
            }
        }
        for page in pages {
            let size = |v: f32| {
                if v.is_finite() {
                    v.clamp(1.0, 14_400.0)
                } else {
                    1.0
                }
            };
            let (width, height) = (size(page.width), size(page.height));
            let Some(settings) = PageSettings::from_wh(width, height) else {
                continue;
            };
            let mut out = document.start_page_with(settings);
            let mut surface = out.surface();
            if page.background.a > 0 && page.background != Color::WHITE {
                let whole = Rect::new(0.0, 0.0, width, height);
                if let Some(op) = Op::fill_rect(whole, page.background) {
                    self.ops(&mut surface, &[op], Transform::identity(), 0);
                }
            }
            self.ops(&mut surface, &page.ops, Transform::identity(), 0);
            surface.finish();
            for (rect, url) in self.links.drain(..) {
                let target = match url.strip_prefix('#') {
                    Some(name) => {
                        let top = geom::Point::from_xy(0.0, 0.0);
                        let page = XyzDestination::new(self.names[name], top);
                        Target::Destination(page.into())
                    }
                    None => Target::Action(LinkAction::new(url).into()),
                };
                out.add_annotation(LinkAnnotation::new(rect, target).into());
            }
            out.finish();
        }
        document.finish()
    }

    /// `ts` maps the current space to the page.
    fn ops(&mut self, surface: &mut Surface<'_>, ops: &[Op], ts: Transform, depth: usize) {
        for op in ops {
            match op {
                Op::Path {
                    path,
                    fill,
                    even_odd,
                    stroke,
                } => {
                    let Some(shape) = convert_path(path) else {
                        continue;
                    };
                    let rule = if *even_odd {
                        FillRule::EvenOdd
                    } else {
                        FillRule::NonZero
                    };
                    let fill = fill
                        .as_ref()
                        .and_then(|fill| self.fill(surface, &shape, fill, rule, ts));
                    let stroke = stroke.as_ref().and_then(convert_stroke);
                    if fill.is_some() || stroke.is_some() {
                        surface.set_fill(fill);
                        surface.set_stroke(stroke);
                        surface.draw_path(&shape);
                    }
                }
                Op::Glyphs(run) => self.run(surface, run),
                Op::Image {
                    image,
                    rect,
                    crop,
                    opacity,
                } => self.image(surface, image, *rect, *crop, *opacity, ts),
                Op::Group {
                    transform,
                    clip,
                    opacity,
                    ops,
                } => {
                    let inner = ts.pre_concat(*transform);
                    if depth >= MAX_GROUP_DEPTH || inner.invert().is_none() {
                        continue;
                    }
                    surface.push_transform(&convert_transform(*transform));
                    let clip = clip.as_ref().map(convert_path);
                    // A clip with no area hides everything.
                    if !matches!(clip, Some(None)) {
                        if let Some(Some(clip)) = &clip {
                            surface.push_clip_path(clip, &FillRule::NonZero);
                        }
                        let faded = *opacity < 0.999;
                        if faded {
                            surface.push_opacity(fraction(*opacity));
                        }
                        self.ops(surface, ops, inner, depth + 1);
                        if faded {
                            surface.pop();
                        }
                        if clip.is_some() {
                            surface.pop();
                        }
                    }
                    surface.pop();
                }
                Op::Shadow { .. } => draw_shadow(surface, op, ts, depth),
                Op::Link { rect, url } => self.link(*rect, url, ts),
            }
        }
    }

    fn link(&mut self, rect: Rect, url: &str, ts: Transform) {
        let known = match url.strip_prefix('#') {
            // A page that was left out cannot be a target.
            Some(name) => self.names.contains_key(name),
            None => ["http://", "https://", "mailto:"].iter().any(|scheme| {
                url.get(..scheme.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(scheme))
            }),
        };
        if !known || url.len() > MAX_URL || url.contains(char::is_control) {
            return;
        }
        let area = rect
            .to_path()
            .and_then(|p| p.transform(ts))
            .map(|p| p.bounds())
            .and_then(|b| geom::Rect::from_ltrb(b.left(), b.top(), b.right(), b.bottom()));
        if let Some(area) = area {
            self.links.push((area, url.to_owned()));
        }
    }

    fn fill(
        &mut self,
        surface: &mut Surface<'_>,
        shape: &geom::Path,
        fill: &Fill,
        rule: FillRule,
        ts: Transform,
    ) -> Option<paint::Fill> {
        let whole = |paint: paint::Paint| paint::Fill {
            paint,
            opacity: NormalizedF32::ONE,
            rule,
        };
        let gradient = |stops: &[GradientStop]| stops.iter().map(convert_stop).collect::<Vec<_>>();
        match fill {
            Fill::Solid(color) => convert_color(*color, rule),
            Fill::Linear { from, to, stops } => {
                if from == to || stops.len() < 2 {
                    return convert_color(stops.last()?.color, rule);
                }
                Some(whole(
                    paint::LinearGradient {
                        x1: from.0,
                        y1: from.1,
                        x2: to.0,
                        y2: to.1,
                        transform: geom::Transform::identity(),
                        spread_method: SpreadMethod::Pad,
                        stops: gradient(stops),
                        anti_alias: false,
                    }
                    .into(),
                ))
            }
            Fill::Radial {
                center,
                radius,
                stops,
            } => {
                if *radius <= 0.0 || stops.len() < 2 {
                    return convert_color(stops.last()?.color, rule);
                }
                Some(whole(
                    paint::RadialGradient {
                        fx: center.0,
                        fy: center.1,
                        fr: 0.0,
                        cx: center.0,
                        cy: center.1,
                        cr: *radius,
                        transform: geom::Transform::identity(),
                        spread_method: SpreadMethod::Pad,
                        stops: gradient(stops),
                        anti_alias: false,
                    }
                    .into(),
                ))
            }
            Fill::Tile { image, tile, .. } => {
                let size = Size::from_wh(tile.w, tile.h)?;
                let two = two_colors(image, *tile);
                let picture = match two {
                    Some(_) => None,
                    None => Some(self.picture(image, (tile.w, tile.h), ts)?),
                };
                if let Some((back, ..)) = &two {
                    // Painting the background in one piece avoids hairlines between the tiles.
                    if let Some(back) = convert_color(*back, rule) {
                        surface.set_fill(Some(back));
                        surface.set_stroke(None);
                        surface.draw_path(shape);
                    }
                }
                let mut builder = surface.stream_builder();
                let mut cell = builder.surface();
                if let Some((_, front, marks)) = two {
                    cell.set_fill(Some(convert_color(front, FillRule::NonZero)?));
                    cell.draw_path(&marks);
                } else if let Some(picture) = picture {
                    cell.draw_image(picture, size);
                }
                cell.finish();
                let stream = builder.finish();
                Some(whole(
                    paint::Pattern {
                        stream,
                        transform: geom::Transform::from_translate(tile.x, tile.y),
                        width: tile.w,
                        height: tile.h,
                    }
                    .into(),
                ))
            }
        }
    }

    fn font(&mut self, run: &GlyphRun) -> Option<Font> {
        self.fonts
            .entry(run.face.id)
            .or_insert_with(|| {
                let (data, index) = run.face.data.clone();
                Font::new(data.into(), index)
            })
            .clone()
    }

    fn run(&mut self, surface: &mut Surface<'_>, run: &GlyphRun) {
        let (Some(first), Some(font)) = (run.glyphs.first(), self.font(run)) else {
            return;
        };
        let place = [run.x, run.y, run.size, run.width];
        if run.size <= 0.0 || run.color.a == 0 || !place.iter().all(|v| v.is_finite()) {
            return;
        }
        let x_scale = run.face.x_scale;
        let ranges = text_ranges(run);
        let glyphs: Vec<KrillaGlyph> = run
            .glyphs
            .iter()
            .zip(ranges)
            .enumerate()
            .map(|(i, (glyph, range))| {
                // Glyphs are placed one by one, so an advance only needs to reach the next one.
                let next = run
                    .glyphs
                    .get(i + 1)
                    .map_or(glyph.x + glyph.advance, |n| n.x);
                KrillaGlyph::new(
                    GlyphId::new(glyph.id),
                    (next - glyph.x) / x_scale / run.size,
                    0.0,
                    (first.y - glyph.y) / run.size,
                    0.0,
                    range,
                    None,
                )
            })
            .collect();
        let skew = if run.face.fake_italic {
            FAKE_ITALIC_SKEW
        } else {
            0.0
        };
        let adjusted = x_scale != 1.0 || skew != 0.0;
        let (x, y) = (run.x + first.x, run.y + first.y);
        let start = if adjusted {
            surface.push_transform(&geom::Transform::from_row(x_scale, 0.0, -skew, 1.0, x, y));
            geom::Point::from_xy(0.0, 0.0)
        } else {
            geom::Point::from_xy(x, y)
        };
        surface.set_fill(convert_color(run.color, FillRule::NonZero));
        let bold = Stroke::solid(run.color, run.size / 32.0);
        surface.set_stroke(run.face.fake_bold.then(|| convert_stroke(&bold)).flatten());
        // Leader dots have no text of their own, so they stay out of copied text.
        let shapes = run.text.is_empty() || self.outlined.contains(&run.face.id);
        surface.draw_glyphs(start, &glyphs, font, &run.text, run.size, shapes);
        if adjusted {
            surface.pop();
        }
    }

    fn image(
        &mut self,
        surface: &mut Surface<'_>,
        image: &Arc<ImageData>,
        rect: Rect,
        crop: Option<Rect>,
        opacity: f32,
        ts: Transform,
    ) {
        let crop = crop.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
        let (w, h) = (rect.w / crop.w, rect.h / crop.h);
        let window = rect.to_path().as_ref().and_then(convert_path);
        let (Some(window), Some(size)) = (window, Size::from_wh(w, h)) else {
            return;
        };
        let Some(picture) = self.picture(image, (w, h), ts) else {
            return;
        };
        let cropped = crop != Rect::new(0.0, 0.0, 1.0, 1.0);
        if cropped {
            surface.push_clip_path(&window, &FillRule::NonZero);
        }
        surface.push_transform(&geom::Transform::from_translate(
            rect.x - crop.x * w,
            rect.y - crop.y * h,
        ));
        let faded = opacity < 0.999;
        if faded {
            surface.push_opacity(fraction(opacity));
        }
        surface.draw_image(picture, size);
        if faded {
            surface.pop();
        }
        surface.pop();
        if cropped {
            surface.pop();
        }
    }

    /// The picture with no more pixels than it needs when drawn at `size`.
    fn picture(
        &mut self,
        image: &Arc<ImageData>,
        size: (f32, f32),
        ts: Transform,
    ) -> Option<Image> {
        if image.width == 0 || image.height == 0 {
            return None;
        }
        let (sx, sy) = ts.get_scale();
        let spare = |pixels: u32, points: f32| pixels as f32 / (points * PICTURE_DPI / 72.0);
        let factor = spare(image.width, size.0 * sx).min(spare(image.height, size.1 * sy));
        // The largest pictures stop at 64 pixels made into one.
        let factor = factor.clamp(1.0, 64.0) as u32;
        let key = (Arc::as_ptr(image) as usize, factor);
        if let Some(done) = self.pictures.get(&key) {
            return Some(done.clone());
        }
        let small = (factor > 1).then(|| image.reduced(factor));
        let done = encode(small.as_ref().unwrap_or(image));
        self.pictures.insert(key, done.clone());
        Some(done)
    }
}

/// Photos become JPEG, which is far smaller. Drawings and screenshots stay exact.
fn encode(image: &ImageData) -> Image {
    let pixels = image.rgba.as_chunks::<4>().0;
    let step = (pixels.len() / 20_000).max(1);
    let colors: HashSet<[u8; 4]> = pixels.iter().step_by(step).copied().collect();
    let photo = colors.len() > 2_000 && pixels.iter().all(|p| p[3] == 255);
    if photo {
        let rgb: Vec<u8> = pixels.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let mut out = Vec::new();
        let written = ::image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode(
                &rgb,
                image.width,
                image.height,
                ::image::ExtendedColorType::Rgb8,
            );
        if written.is_ok()
            && let Ok(image) = Image::from_jpeg(out.into(), true)
        {
            return image;
        }
    }
    Image::from_rgba8(image.rgba.clone(), image.width, image.height)
}

/// The colors of a two-color pattern and the shape of its second color, at the tile's size.
fn two_colors(image: &ImageData, tile: Rect) -> Option<(Color, Color, geom::Path)> {
    if image.width > 32 || image.height > 32 {
        return None;
    }
    let color = |p: &[u8; 4]| Color {
        r: p[0],
        g: p[1],
        b: p[2],
        a: p[3],
    };
    let pixels = image.rgba.as_chunks::<4>().0;
    let back = color(pixels.first()?);
    let front = pixels.iter().map(color).find(|c| *c != back)?;
    if pixels.iter().map(color).any(|c| c != back && c != front) {
        return None;
    }
    let (w, h) = (tile.w / image.width as f32, tile.h / image.height as f32);
    let mut path = geom::PathBuilder::new();
    for (y, row) in pixels.chunks_exact(image.width as usize).enumerate() {
        let mut x = 0;
        while x < row.len() {
            let from = x;
            while x < row.len() && color(&row[x]) == front {
                x += 1;
            }
            if x > from {
                let (left, top) = (from as f32 * w, y as f32 * h);
                let area = geom::Rect::from_xywh(left, top, (x - from) as f32 * w, h)?;
                path.push_rect(area);
            }
            x += 1;
        }
    }
    Some((back, front, path.finish()?))
}

/// PDF has no blur, so a shadow becomes a picture.
fn draw_shadow(surface: &mut Surface<'_>, op: &Op, ts: Transform, depth: usize) {
    let Some(area) = shadow_area(op, depth) else {
        return;
    };
    let mut page = Page::new(area.w, area.h);
    page.background = Color {
        a: 0,
        ..Color::WHITE
    };
    page.ops = vec![Op::Group {
        transform: Transform::from_translate(-area.x, -area.y),
        clip: None,
        opacity: 1.0,
        ops: vec![op.clone()],
    }];
    let (sx, sy) = ts.get_scale();
    let options = RasterOptions {
        scale: SHADOW_DPI / 72.0 * sx.max(sy),
        max_side: 1_600,
    };
    let (Ok(drawn), Some(size)) = (rasterize(&page, options), Size::from_wh(area.w, area.h)) else {
        return;
    };
    surface.push_transform(&geom::Transform::from_translate(area.x, area.y));
    let picture = Image::from_rgba8(drawn.rgba, drawn.width, drawn.height);
    surface.draw_image(picture, size);
    surface.pop();
}

/// The text each glyph stands for. Glyphs of one character or ligature share a range.
fn text_ranges(run: &GlyphRun) -> Vec<Range<usize>> {
    let mut starts: Vec<usize> = run.glyphs.iter().map(|g| g.text as usize).collect();
    starts.sort_unstable();
    starts.dedup();
    run.glyphs
        .iter()
        .map(|g| {
            let start = g.text as usize;
            let next = starts.partition_point(|s| *s <= start);
            let end = starts.get(next).copied().unwrap_or(run.text.len());
            // An empty range keeps a glyph that does not match the text harmless.
            if run.text.get(start..end).is_some() {
                start..end
            } else {
                0..0
            }
        })
        .collect()
}

fn fraction(value: f32) -> NormalizedF32 {
    NormalizedF32::new(value.clamp(0.0, 1.0)).unwrap_or(NormalizedF32::ONE)
}

fn convert_color(color: Color, rule: FillRule) -> Option<paint::Fill> {
    (color.a > 0).then(|| paint::Fill {
        paint: rgb::Color::new(color.r, color.g, color.b).into(),
        opacity: fraction(f32::from(color.a) / 255.0),
        rule,
    })
}

fn convert_stop(stop: &GradientStop) -> paint::Stop {
    let c = stop.color;
    paint::Stop {
        offset: fraction(stop.offset),
        color: rgb::Color::new(c.r, c.g, c.b).into(),
        opacity: fraction(f32::from(c.a) / 255.0),
    }
}

fn convert_stroke(stroke: &Stroke) -> Option<paint::Stroke> {
    if stroke.color.a == 0 || !stroke.width.is_finite() || stroke.width < 0.0 {
        return None;
    }
    let c = stroke.color;
    let dashed = stroke.dash.len() >= 2
        && stroke.dash.iter().all(|d| d.is_finite() && *d >= 0.0)
        && stroke.dash.iter().sum::<f32>() > 0.01;
    Some(paint::Stroke {
        paint: rgb::Color::new(c.r, c.g, c.b).into(),
        width: stroke.width,
        miter_limit: 4.0,
        line_cap: match stroke.cap {
            LineCap::Butt => paint::LineCap::Butt,
            LineCap::Round => paint::LineCap::Round,
            LineCap::Square => paint::LineCap::Square,
        },
        line_join: match stroke.join {
            LineJoin::Round => paint::LineJoin::Round,
            LineJoin::Bevel => paint::LineJoin::Bevel,
            LineJoin::Miter | LineJoin::MiterClip => paint::LineJoin::Miter,
        },
        opacity: fraction(f32::from(c.a) / 255.0),
        dash: dashed.then(|| paint::StrokeDash {
            array: stroke.dash.clone(),
            offset: 0.0,
        }),
    })
}

fn convert_transform(ts: Transform) -> geom::Transform {
    geom::Transform::from_row(ts.sx, ts.ky, ts.kx, ts.sy, ts.tx, ts.ty)
}

fn convert_path(path: &Path) -> Option<geom::Path> {
    let mut out = geom::PathBuilder::new();
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => out.move_to(p.x, p.y),
            PathSegment::LineTo(p) => out.line_to(p.x, p.y),
            PathSegment::QuadTo(Point { x, y }, p) => out.quad_to(x, y, p.x, p.y),
            PathSegment::CubicTo(a, b, p) => out.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
            PathSegment::Close => out.close(),
        }
    }
    out.finish()
}
