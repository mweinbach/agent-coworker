//! The part of a page that drawing steps can touch.

use tiny_skia::{Path, Point, Transform};

use super::{Op, Rect};

/// Grows around points as they are added.
#[derive(Default)]
struct Seen(Option<[f32; 4]>);

impl Seen {
    fn add(&mut self, rect: Rect, place: Transform) {
        let (r, b) = (rect.x + rect.w, rect.y + rect.h);
        for (x, y) in [(rect.x, rect.y), (r, rect.y), (rect.x, b), (r, b)] {
            let mut point = Point::from_xy(x, y);
            place.map_point(&mut point);
            if point.x.is_finite() && point.y.is_finite() {
                let (x, y) = (point.x, point.y);
                let [l, t, r, b] = self.0.unwrap_or([x, y, x, y]);
                self.0 = Some([l.min(x), t.min(y), r.max(x), b.max(y)]);
            }
        }
    }

    fn rect(&self) -> Option<Rect> {
        self.0.map(|[l, t, r, b]| Rect::new(l, t, r - l, b - t))
    }
}

fn of_path(path: &Path) -> Rect {
    let b = path.bounds();
    Rect::new(b.left(), b.top(), b.width(), b.height())
}

fn grown(rect: Rect, by: f32) -> Rect {
    Rect::new(
        rect.x - by,
        rect.y - by,
        rect.w + by * 2.0,
        rect.h + by * 2.0,
    )
}

pub fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (right, low) = ((a.x + a.w).min(b.x + b.w), (a.y + a.h).min(b.y + b.h));
    (right > x && low > y).then(|| Rect::new(x, y, right - x, low - y))
}

/// The upright box around everything that `ops` draw, rather too large than too small.
pub fn bounds(ops: &[Op]) -> Option<Rect> {
    fn visit(ops: &[Op], place: Transform, depth: usize, seen: &mut Seen) {
        // As deep as drawing goes.
        if depth > super::raster::MAX_GROUP_DEPTH {
            return;
        }
        for op in ops {
            match op {
                Op::Path { path, stroke, .. } => {
                    // Sharp corners reach further than half the line.
                    let line = stroke.as_ref().map_or(0.0, |s| s.width * 2.0);
                    seen.add(grown(of_path(path), line), place);
                }
                Op::Glyphs(run) => {
                    let (size, w) = (run.size, run.width);
                    let area = Rect::new(run.x, run.y - size, w, size * 1.4);
                    seen.add(grown(area, size * 0.5), place);
                }
                Op::Image { rect, .. } => seen.add(*rect, place),
                Op::Group {
                    transform,
                    clip,
                    ops,
                    ..
                } => {
                    let mut inner = Seen::default();
                    visit(ops, Transform::identity(), depth + 1, &mut inner);
                    let area = inner.rect().and_then(|area| match clip {
                        Some(clip) => overlap(area, of_path(clip)),
                        None => Some(area),
                    });
                    if let Some(area) = area {
                        seen.add(area, place.pre_concat(*transform));
                    }
                }
                Op::Shadow {
                    ops, offset, blur, ..
                } => {
                    let mut inner = Seen::default();
                    visit(ops, Transform::identity(), depth + 1, &mut inner);
                    if let Some(mut area) = inner.rect() {
                        area.x += offset.0;
                        area.y += offset.1;
                        seen.add(grown(area, blur * 2.0), place);
                    }
                }
                Op::Link { .. } => {}
            }
        }
    }
    let mut seen = Seen::default();
    visit(ops, Transform::identity(), 0, &mut seen);
    seen.rect()
}
