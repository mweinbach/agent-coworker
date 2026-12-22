//! Draws what is between two drawings that are made of the same steps.

use crate::render::text::{Glyph, GlyphRun};
use crate::render::{Color, Fill, GradientStop, Op, Path, PathBuilder, Rect, Stroke, Transform};
use crate::slides::stage::CLEAR;

fn mix(a: f32, b: f32, share: f32) -> f32 {
    a + (b - a) * share
}

/// The place between those of two pictures.
pub fn between(a: Rect, b: Rect, share: f32) -> Rect {
    Rect::new(
        mix(a.x, b.x, share),
        mix(a.y, b.y, share),
        mix(a.w, b.w, share),
        mix(a.h, b.h, share),
    )
}

/// Draws what is between two drawings, when they are made of the same steps.
pub(super) struct Mixer {
    pub share: f32,
    /// The largest difference between the two, in points or shades.
    pub change: f32,
    pub is_clear: bool,
}

impl Mixer {
    pub fn new(share: f32) -> Self {
        Self {
            share,
            change: 0.0,
            is_clear: false,
        }
    }

    fn number(&mut self, a: f32, b: f32) -> f32 {
        self.change = self.change.max((a - b).abs());
        mix(a, b, self.share)
    }

    fn point(&mut self, a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
        (self.number(a.0, b.0), self.number(a.1, b.1))
    }

    fn rect(&mut self, a: Rect, b: Rect) -> Rect {
        let (x, y) = self.point((a.x, a.y), (b.x, b.y));
        let (w, h) = self.point((a.w, a.h), (b.w, b.h));
        Rect::new(x, y, w, h)
    }

    /// Shares count like shades.
    fn part(&mut self, a: f32, b: f32) -> f32 {
        self.number(a * 255.0, b * 255.0) / 255.0
    }

    fn color(&mut self, a: Color, b: Color) -> Color {
        // What can't be seen has no color of its own.
        let a = if a.a == 0 { b.with_alpha(0.0) } else { a };
        let b = if b.a == 0 { a.with_alpha(0.0) } else { b };
        self.is_clear |= a.a < 255 || b.a < 255;
        let mut shade = |a: u8, b: u8| self.number(a.into(), b.into()).round() as u8;
        Color {
            r: shade(a.r, b.r),
            g: shade(a.g, b.g),
            b: shade(a.b, b.b),
            a: shade(a.a, b.a),
        }
    }

    fn path(&mut self, a: &Path, b: &Path) -> Option<Path> {
        use tiny_skia::PathSegment::{Close, CubicTo, LineTo, MoveTo, QuadTo};
        if a.len() != b.len() {
            return None;
        }
        let mut out = PathBuilder::new();
        let mut to = |a: tiny_skia::Point, b: tiny_skia::Point| self.point((a.x, a.y), (b.x, b.y));
        for (a, b) in a.segments().zip(b.segments()) {
            match (a, b) {
                (MoveTo(a), MoveTo(b)) => {
                    let p = to(a, b);
                    out.move_to(p.0, p.1);
                }
                (LineTo(a), LineTo(b)) => {
                    let p = to(a, b);
                    out.line_to(p.0, p.1);
                }
                (QuadTo(a, b), QuadTo(c, d)) => {
                    let (p, q) = (to(a, c), to(b, d));
                    out.quad_to(p.0, p.1, q.0, q.1);
                }
                (CubicTo(a, b, c), CubicTo(d, e, f)) => {
                    let (p, q, r) = (to(a, d), to(b, e), to(c, f));
                    out.cubic_to(p.0, p.1, q.0, q.1, r.0, r.1);
                }
                (Close, Close) => out.close(),
                _ => return None,
            }
        }
        out.finish()
    }

    fn stops(&mut self, a: &[GradientStop], b: &[GradientStop]) -> Option<Vec<GradientStop>> {
        (a.len() == b.len()).then(|| {
            let stops = a.iter().zip(b);
            let stops = stops.map(|(a, b)| GradientStop {
                offset: self.part(a.offset, b.offset),
                color: self.color(a.color, b.color),
            });
            stops.collect()
        })
    }

    fn fill(&mut self, a: &Fill, b: &Fill) -> Option<Fill> {
        Some(match (a, b) {
            (Fill::Solid(a), Fill::Solid(b)) => Fill::Solid(self.color(*a, *b)),
            (Fill::Solid(color), other) => self.fill(&in_one_color(other, *color)?, other)?,
            (other, Fill::Solid(color)) => self.fill(other, &in_one_color(other, *color)?)?,
            (
                Fill::Tile {
                    image,
                    tile,
                    smooth,
                },
                Fill::Tile {
                    image: image_b,
                    tile: tile_b,
                    ..
                },
            ) if image == image_b => Fill::Tile {
                image: image.clone(),
                tile: self.rect(*tile, *tile_b),
                smooth: *smooth,
            },
            (
                Fill::Linear { from, to, stops },
                Fill::Linear {
                    from: from_b,
                    to: to_b,
                    stops: stops_b,
                },
            ) => Fill::Linear {
                from: self.point(*from, *from_b),
                to: self.point(*to, *to_b),
                stops: self.stops(stops, stops_b)?,
            },
            (
                Fill::Radial {
                    center,
                    radius,
                    stops,
                },
                Fill::Radial {
                    center: center_b,
                    radius: radius_b,
                    stops: stops_b,
                },
            ) => Fill::Radial {
                center: self.point(*center, *center_b),
                radius: self.number(*radius, *radius_b),
                stops: self.stops(stops, stops_b)?,
            },
            _ => return None,
        })
    }

    fn stroke(&mut self, a: &Stroke, b: &Stroke) -> Option<Stroke> {
        if a.dash.len() != b.dash.len() {
            return None;
        }
        let dash = a.dash.iter().zip(&b.dash);
        Some(Stroke {
            color: self.color(a.color, b.color),
            width: self.number(a.width, b.width),
            dash: dash.map(|(a, b)| self.number(*a, *b)).collect(),
            ..if self.share < 0.5 { a } else { b }.clone()
        })
    }

    fn run(&mut self, a: &GlyphRun, b: &GlyphRun) -> Option<GlyphRun> {
        let ids = |run: &GlyphRun| run.glyphs.iter().map(|g| g.id).collect::<Vec<_>>();
        if !std::sync::Arc::ptr_eq(&a.face, &b.face) || a.text != b.text || ids(a) != ids(b) {
            return None;
        }
        let glyphs = a.glyphs.iter().zip(&b.glyphs);
        let glyphs = glyphs.map(|(a, b)| {
            let (x, y) = self.point((a.x, a.y), (b.x, b.y));
            Glyph {
                x,
                y,
                advance: self.number(a.advance, b.advance),
                ..*a
            }
        });
        let glyphs = glyphs.collect();
        let (x, y) = self.point((a.x, a.y), (b.x, b.y));
        Some(GlyphRun {
            face: a.face.clone(),
            size: self.number(a.size, b.size),
            color: self.color(a.color, b.color),
            x,
            y,
            width: self.number(a.width, b.width),
            glyphs,
            text: a.text.clone(),
        })
    }

    fn transform(&mut self, a: Transform, b: Transform) -> Transform {
        // A hundredth of a turn or of the size moves the far end of a shape by about a point.
        let mut factor = |a: f32, b: f32| self.number(a * 100.0, b * 100.0) / 100.0;
        let (sx, ky) = (factor(a.sx, b.sx), factor(a.ky, b.ky));
        let (kx, sy) = (factor(a.kx, b.kx), factor(a.sy, b.sy));
        let (tx, ty) = self.point((a.tx, a.ty), (b.tx, b.ty));
        Transform::from_row(sx, ky, kx, sy, tx, ty)
    }

    pub fn ops(&mut self, a: &[Op], b: &[Op]) -> Option<Vec<Op>> {
        fn seen(ops: &[Op]) -> Vec<&Op> {
            let own = ops.iter().filter(|op| !matches!(op, Op::Link { .. }));
            own.collect()
        }
        let (a, b) = (seen(a), seen(b));
        if a.len() != b.len() {
            return None;
        }
        a.iter().zip(b).map(|(a, b)| self.op(a, b)).collect()
    }

    fn op(&mut self, a: &Op, b: &Op) -> Option<Op> {
        Some(match (a, b) {
            (
                Op::Path {
                    path,
                    fill,
                    even_odd,
                    stroke,
                },
                Op::Path {
                    path: path_b,
                    fill: fill_b,
                    even_odd: even_odd_b,
                    stroke: stroke_b,
                },
            ) if even_odd == even_odd_b => Op::Path {
                path: self.path(path, path_b)?,
                fill: match (fill, fill_b) {
                    (None, None) => None,
                    (Some(a), Some(b)) => Some(self.fill(a, b)?),
                    (Some(a), None) => Some(self.fill(a, &in_one_color(a, CLEAR)?)?),
                    (None, Some(b)) => Some(self.fill(&in_one_color(b, CLEAR)?, b)?),
                },
                even_odd: *even_odd,
                stroke: match (stroke, stroke_b) {
                    (None, None) => None,
                    (Some(a), Some(b)) => Some(self.stroke(a, b)?),
                    (Some(a), None) => Some(self.stroke(a, &unseen(a))?),
                    (None, Some(b)) => Some(self.stroke(&unseen(b), b)?),
                },
            },
            (Op::Glyphs(a), Op::Glyphs(b)) => Op::Glyphs(self.run(a, b)?),
            (
                Op::Image {
                    image,
                    rect,
                    crop,
                    opacity,
                },
                Op::Image {
                    image: image_b,
                    rect: rect_b,
                    crop: crop_b,
                    opacity: opacity_b,
                },
            ) if image == image_b => {
                let whole = Rect::new(0.0, 0.0, 1.0, 1.0);
                self.is_clear |= *opacity < 1.0 || *opacity_b < 1.0;
                let crop = (crop.is_some() || crop_b.is_some()).then(|| {
                    let (a, b) = (crop.unwrap_or(whole), crop_b.unwrap_or(whole));
                    Rect::new(
                        self.part(a.x, b.x),
                        self.part(a.y, b.y),
                        self.part(a.w, b.w),
                        self.part(a.h, b.h),
                    )
                });
                Op::Image {
                    image: image.clone(),
                    rect: self.rect(*rect, *rect_b),
                    crop,
                    opacity: self.part(*opacity, *opacity_b),
                }
            }
            (
                Op::Group {
                    transform,
                    clip,
                    opacity,
                    ops,
                },
                Op::Group {
                    transform: transform_b,
                    clip: clip_b,
                    opacity: opacity_b,
                    ops: ops_b,
                },
            ) => {
                self.is_clear |= *opacity < 1.0 || *opacity_b < 1.0;
                Op::Group {
                    transform: self.transform(*transform, *transform_b),
                    clip: match (clip, clip_b) {
                        (None, None) => None,
                        (Some(a), Some(b)) => Some(self.path(a, b)?),
                        _ => return None,
                    },
                    opacity: self.part(*opacity, *opacity_b),
                    ops: self.ops(ops, ops_b)?,
                }
            }
            (
                Op::Shadow {
                    ops,
                    color,
                    offset,
                    blur,
                },
                Op::Shadow {
                    ops: ops_b,
                    color: color_b,
                    offset: offset_b,
                    blur: blur_b,
                },
            ) => {
                self.is_clear = true;
                Op::Shadow {
                    ops: self.ops(ops, ops_b)?,
                    color: self.color(*color, *color_b),
                    offset: self.point(*offset, *offset_b),
                    blur: self.number(*blur, *blur_b),
                }
            }
            _ => return None,
        })
    }
}

/// The same kind of fill with one color everywhere, which a repeated picture can't have.
fn in_one_color(fill: &Fill, color: Color) -> Option<Fill> {
    let mut out = fill.clone();
    match &mut out {
        Fill::Solid(own) => *own = color,
        Fill::Linear { stops, .. } | Fill::Radial { stops, .. } => {
            stops.iter_mut().for_each(|stop| stop.color = color);
        }
        Fill::Tile { .. } => return None,
    }
    Some(out)
}

fn unseen(stroke: &Stroke) -> Stroke {
    Stroke {
        color: CLEAR,
        ..stroke.clone()
    }
}
