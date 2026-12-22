//! Puts the pieces of a slide on screen as they are at a moment. The pictures are finished, so a
//! frame only places, turns, fades, and clips them.

use std::f32::consts::{FRAC_PI_2, PI};

use cowork_office::render::Rect;
use cowork_office::slides::{Dress, Edge, Paint, Part, Pose, Region, Style, Tint, TransitionKind};
use rune::{Color, El, Pixels, SurfaceFit, TextStyle, Tx, col, el, text};

use super::super::media::Clip;
use super::player::{Act, Change, Player};
use super::press_shape;
use super::reel::Reel;
use super::scene::{Actor, Drawn, Morph, Scene, Sprite};
use super::shade;
use crate::state::AppState;

/// The soft end of a wipe, as a share of the way.
const SOFT: f32 = 0.08;
/// How far a slide drifts while it is revealed.
const DRIFT: f32 = 0.06;
/// Copies of shapes in one frame. A slide that would need more fades instead.
const MAX_COPIES: usize = 4_000;
/// The size of the letters of captions, as a share of the height of the slide.
const CAPTION: f32 = 0.042;

/// A place in points of the window.
type Area = [f32; 4];

fn at([x, y, w, h]: Area) -> El {
    el().absolute(x, y).size(w.max(0.0), h.max(0.0))
}

fn image(area: Area, pixels: &Pixels) -> El {
    at(area).pixels_fit(pixels, SurfaceFit::Stretch)
}

fn smooth(share: f32) -> f32 {
    share * share * (3.0 - 2.0 * share)
}

/// What is said, at the bottom of a slide of this height or of a video on it.
fn caption<'a>(words: impl IntoIterator<Item = &'a str>, height: f32) -> El {
    let style = TextStyle::new((height * CAPTION).max(9.0), 500.0);
    let lines = words.into_iter().flat_map(str::lines);
    let lines = lines.map(|line| {
        let words = text(line.to_owned()).font(style).color(Color::WHITE);
        words.wrap()
    });
    let around = height * CAPTION * 0.4;
    let words = col()
        .center()
        .px(around * 1.5)
        .py(around)
        .radius(around)
        .fill(Color::BLACK.alpha(0.75))
        .role("status")
        .children(lines);
    col()
        .key("slides-show-caption")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_center()
        .justify_end()
        .px(around)
        .pb(around * 2.0)
        .inert()
        .child(words)
}

/// One frame of a slide.
pub(super) struct Frame<'a> {
    pub scene: &'a Scene,
    pub act: &'a Act,
    pub now: f64,
    /// Points of the window for one point of the slide.
    pub zoom: f32,
    /// The video and sound of a show, or `None` where they stay pictures.
    pub reel: Option<&'a Reel>,
    /// Shapes with something of their own to start take clicks.
    pub is_live: bool,
}

fn pressable(out: El, name: String, shape: String) -> El {
    let press = move |s: &mut AppState, tx: &mut Tx| press_shape(s, &shape, tx);
    out.role("button").label(name).on_press(press)
}

/// Leans an element around its middle.
fn leaning(out: El, (across, down): (f32, f32)) -> El {
    if (across, down) == (0.0, 0.0) {
        return out;
    }
    out.transform_matrix([1.0, down, across, 1.0, 0.0, 0.0])
}

/// Turns, mirrors, and stretches an element around its middle. `along` is the turn, in degrees, of
/// the sides that `scale` stretches.
fn transformed(out: El, scale: (f32, f32), along: f32, turn: f32) -> El {
    if turn == 0.0 && scale == (1.0, 1.0) {
        return out;
    }
    let (sin, cos) = along.to_radians().sin_cos();
    let (x, y) = scale;
    let [a, b, d] = [
        x * cos * cos + y * sin * sin,
        (x - y) * sin * cos,
        x * sin * sin + y * cos * cos,
    ];
    let (sin, cos) = turn.to_radians().sin_cos();
    out.transform_matrix([
        cos * a - sin * b,
        sin * a + cos * b,
        cos * b - sin * d,
        sin * b + cos * d,
        0.0,
        0.0,
    ])
}

/// Keeps only some regions of `content`, which fills `w` by `h` points.
fn reveal(w: f32, h: f32, regions: &[Region], content: &dyn Fn() -> El) -> El {
    let whole = || el().absolute(0.0, 0.0).size(w, h);
    let clipped = |r: &Rect, inner: El| {
        at([r.x * w, r.y * h, r.w * w, r.h * h])
            .clip_soft(0.0)
            .child(el().absolute(-r.x * w, -r.y * h).size(w, h).child(inner))
    };
    // Rune cuts circles. An ellipse is one inside of a stretched element.
    let stretched = |r: &Rect| {
        let (rw, rh) = (r.w * w, r.h * h);
        let size = rw.max(rh).max(0.01);
        (size, (rw / size).max(0.001), (rh / size).max(0.001))
    };
    let kept = regions.iter().filter_map(|region| {
        Some(match region {
            Region::Whole(opacity) => whole().layer_opacity(*opacity).child(content()),
            Region::Soft(edge, share) => {
                let angle = match edge {
                    Edge::Left => FRAC_PI_2,
                    Edge::Right => -FRAC_PI_2,
                    Edge::Top => PI,
                    Edge::Bottom => 0.0,
                };
                let end = share * (1.0 + SOFT);
                whole()
                    .mask_linear(angle, [(end - SOFT, 1.0), (end, 0.0)])
                    .child(content())
            }
            Region::Rect(r) => clipped(r, content()),
            Region::Ellipse(r) => {
                let (size, x, y) = stretched(r);
                el().absolute(r.x * w, r.y * h)
                    .size(size, size)
                    .origin(0.0, 0.0)
                    .scale_xy(x, y)
                    .clip_rounded(size / 2.0)
                    .child(
                        el().absolute(-r.x * w / x, -r.y * h / y)
                            .size(w, h)
                            .origin(0.0, 0.0)
                            .scale_xy(1.0 / x, 1.0 / y)
                            .child(content()),
                    )
            }
            Region::AroundEllipse(r) => {
                let (size, x, y) = stretched(r);
                let middle = [(r.x + r.w / 2.0) * w / x, (r.y + r.h / 2.0) * h / y];
                el().absolute(0.0, 0.0)
                    .size(w / x, h / y)
                    .origin(0.0, 0.0)
                    .scale_xy(x, y)
                    .cutout_circle(middle, size / 2.0, size / 2.0)
                    .child(
                        el().absolute(0.0, 0.0)
                            .size(w, h)
                            .origin(0.0, 0.0)
                            .scale_xy(1.0 / x, 1.0 / y)
                            .child(content()),
                    )
            }
            Region::Cut(r, cuts) => {
                let mut out = content();
                for (a, b, limit) in cuts {
                    // A mask that ends hard at a line is a cut.
                    let (nx, ny) = (a / w, b / h);
                    let length = nx.hypot(ny);
                    let (dx, dy) = (nx / length, ny / length);
                    let way = (w * dx).abs() + (h * dy).abs();
                    let end = 0.5 + (limit / length - (w * dx + h * dy) / 2.0) / way;
                    if !end.is_finite() || end <= 0.0 {
                        return None;
                    }
                    if end < 1.0 {
                        let edge = 0.5 / way;
                        out = whole()
                            .mask_linear(dx.atan2(-dy), [(end - edge, 1.0), (end + edge, 0.0)])
                            .child(out);
                    }
                }
                clipped(r, out)
            }
        })
    });
    whole().children(kept)
}

/// Keeps only the regions of a pose. They are measured by `area`, and `content` starts at `from`.
fn masked(
    pose: &Pose,
    area: Rect,
    from: (f32, f32),
    zoom: (f32, f32),
    content: &dyn Fn() -> El,
) -> El {
    let Some(regions) = &pose.regions else {
        return content();
    };
    let (x, y) = ((area.x - from.0) * zoom.0, (area.y - from.1) * zoom.1);
    let (w, h) = (area.w * zoom.0, area.h * zoom.1);
    let inner = || el().absolute(-x, -y).child(content());
    at([x, y, w, h]).child(reveal(w, h, regions, &inner))
}

impl Frame<'_> {
    fn pose(&self, shape: &str, part: Part, frame: Rect) -> Pose {
        let (w, h) = (self.scene.width, self.scene.height);
        let base = Rect::new(frame.x / w, frame.y / h, frame.w / w, frame.h / h);
        let timeline = &self.scene.timeline;
        self.act
            .playing
            .pose(timeline, (shape, part), base, self.now)
    }

    /// The middle of `frame` in a pose, in points of the slide.
    fn middle(&self, pose: &Pose, frame: Rect) -> (f32, f32) {
        (
            frame.x + frame.w / 2.0 + pose.shift.0 * self.scene.width,
            frame.y + frame.h / 2.0 + pose.shift.1 * self.scene.height,
        )
    }

    /// An element for what moves with `frame`, inside of one that starts at `from` and is drawn
    /// at `zoom`. `content` gets the place of the frame's corner and its own zoom.
    fn posed(
        &self,
        pose: &Pose,
        (frame, from): (Rect, (f32, f32)),
        zoom: (f32, f32),
        content: impl FnOnce((f32, f32)) -> El,
    ) -> Option<El> {
        let size = (pose.scale.0.abs(), pose.scale.1.abs());
        if !pose.is_visible || pose.opacity <= 0.0 || size.0 == 0.0 || size.1 == 0.0 {
            return None;
        }
        // The pictures are sharper than the layout, so growing is a matter of layout.
        let own = (zoom.0 * size.0, zoom.1 * size.1);
        let (x, y) = self.middle(pose, frame);
        let (w, h) = (frame.w * own.0, frame.h * own.1);
        let place = [
            (x - from.0) * zoom.0 - w / 2.0,
            (y - from.1) * zoom.1 - h / 2.0,
            w,
            h,
        ];
        let mirror = (pose.scale.0.signum(), pose.scale.1.signum());
        let out = transformed(at(place), mirror, 0.0, pose.turn);
        let mut inner = content(own);
        if pose.lean != (0.0, 0.0) {
            inner = leaning(at([0.0, 0.0, w, h]), pose.lean).child(inner);
        }
        Some(out.layer_opacity(pose.opacity).child(inner))
    }

    /// The picture of a part, inside of an element that starts at `from`.
    fn sprite(&self, sprite: &Sprite, from: (f32, f32), zoom: (f32, f32), dress: &Dress) -> El {
        let area = |r: &Rect| {
            [
                (r.x - from.0) * zoom.0,
                (r.y - from.1) * zoom.1,
                r.w * zoom.0,
                r.h * zoom.1,
            ]
        };
        let find = |styles: &[Style], color: Option<(Paint, Tint)>| {
            let mut own = sprite.looks.iter();
            let own = own.find(|(own, ..)| own.styles == styles && own.color == color);
            own.map(|(_, rect, pixels)| image(area(rect), pixels))
        };
        // New colors cover the picture. Letters in another form take its place.
        let dressed = |styles: &[Style]| {
            let own = find(styles, None);
            let own = own.unwrap_or_else(|| image(area(&sprite.rect), &sprite.pixels));
            let colors = dress.colors.iter().filter_map(|(paint, tint, share)| {
                let color = Some((*paint, *tint));
                let own = find(styles, color).or_else(|| find(&[], color))?;
                Some(own.layer_opacity(*share))
            });
            // New letters would leave the old ones to be seen around their edges.
            let is_text = matches!(sprite.part, Some(Part::Paragraphs(..)));
            let is_new = |(paint, tint, share): &(Paint, Tint, f32)| {
                *share >= 1.0 && find(styles, Some((*paint, *tint))).is_some()
            };
            let covers = is_text && dress.colors.iter().any(is_new);
            let own = (!covers).then_some(own);
            el().absolute(0.0, 0.0).children(own).children(colors)
        };
        // The shape around the letters stays as it is.
        let mut looks = sprite.looks.iter();
        let has_styles = looks.any(|(own, ..)| !own.styles.is_empty());
        match dress.before.as_ref().filter(|_| has_styles) {
            None => dressed(&dress.styles),
            Some((before, share)) => el()
                .absolute(0.0, 0.0)
                .child(dressed(before).layer_opacity(1.0 - share))
                .child(dressed(&dress.styles).layer_opacity(*share)),
        }
    }

    /// The words or letters of a paragraph, inside of an element that starts at `from`.
    fn bits(
        &self,
        shape: &str,
        (paragraph, sprite): (usize, &Sprite),
        dress: &Dress,
        from: (f32, f32),
        zoom: (f32, f32),
    ) -> El {
        let (w, h) = (self.scene.width, self.scene.height);
        let bits = sprite.bits.iter().filter_map(|(spot, bit)| {
            let f = bit.frame;
            let base = Rect::new(f.x / w, f.y / h, f.w / w, f.h / h);
            let timeline = &self.scene.timeline;
            let playing = &self.act.playing;
            let pose = playing.pose_text(timeline, (shape, paragraph), spot, base, self.now);
            let corner = (f.x, f.y);
            let dress = pose.dress.over(dress);
            self.posed(&pose, (f, from), zoom, |zoom| {
                let picture = || self.sprite(bit, corner, zoom, &dress);
                let pieces = pose.regions.as_ref().map_or(1, Vec::len);
                if pieces * sprite.bits.len() > MAX_COPIES {
                    return picture();
                }
                masked(&pose, bit.rect, corner, zoom, &picture)
            })
        });
        el().absolute(0.0, 0.0).children(bits)
    }

    /// The pictures of a shape, inside of an element for its frame.
    fn sprites(&self, actor: &Actor, zoom: (f32, f32), pose: &Pose) -> El {
        let from = (actor.frame.x, actor.frame.y);
        let sprites = actor.sprites.iter().filter_map(|sprite| {
            let Some(part) = sprite.part else {
                return Some(self.sprite(sprite, from, zoom, &pose.dress));
            };
            let own = self.pose(&actor.shape.id, part, sprite.frame);
            let r = sprite.rect;
            let corner = (sprite.frame.x, sprite.frame.y);
            let dress = own.dress.over(&pose.dress);
            self.posed(&own, (sprite.frame, from), zoom, |zoom| {
                let picture = || match part {
                    Part::Paragraphs(n, _) if !sprite.bits.is_empty() => {
                        self.bits(&actor.shape.id, (n, sprite), &dress, corner, zoom)
                    }
                    _ => self.sprite(sprite, corner, zoom, &dress),
                };
                let pieces = own.regions.as_ref().map_or(1, Vec::len);
                if pieces * sprite.bits.len() > MAX_COPIES {
                    return picture();
                }
                masked(&own, r, corner, zoom, &picture)
            })
        });
        el().absolute(0.0, 0.0).children(sprites)
    }

    /// The moving picture of a video, in place of the still one.
    fn video(&self, clip: Option<&Clip>, actor: &Actor, zoom: (f32, f32)) -> Option<El> {
        let clip = clip.filter(|clip| !(clip.media.full_screen && clip.is_on()))?;
        let picture = clip.picture(SurfaceFit::Stretch)?;
        let r = actor.shape.rect;
        let place = at([
            (r.x - actor.frame.x) * zoom.0,
            (r.y - actor.frame.y) * zoom.1,
            r.w * zoom.0,
            r.h * zoom.1,
        ]);
        let place = place.rotate(actor.shape.rotation.to_radians());
        let words = self.reel.filter(|_| clip.has_captions_on_it());
        let words = words.and_then(|reel| reel.caption(clip));
        let (_, height) = self.size();
        Some(
            place
                .child(picture.w_full().h_full())
                .children(words.map(|words| caption([words], height))),
        )
    }

    /// A shape in its pose, or nothing while it cannot be seen.
    fn actor(&self, actor: &Actor) -> Option<El> {
        let reel = self.reel;
        let clip = reel.and_then(|r| r.of(&self.scene.want.slide, &actor.shape.id));
        if clip.is_some_and(|clip| !clip.is_seen()) {
            return None;
        }
        let pose = self.pose(&actor.shape.id, Part::Whole, actor.frame);
        let zoom = (self.zoom, self.zoom);
        let from = (actor.frame.x, actor.frame.y);
        let out = self.posed(&pose, (actor.frame, (0.0, 0.0)), zoom, |zoom| {
            let pictures = || {
                self.sprites(actor, zoom, &pose)
                    .children(self.video(clip, actor, zoom))
            };
            masked(&pose, actor.area(), from, zoom, &pictures)
        })?;
        if !self.is_live {
            return Some(out);
        }
        let id = &actor.shape.id;
        let out = out.key(format!("slides-show-{id}"));
        let mut triggers = self.scene.timeline.triggers.iter();
        if clip.is_none() && !triggers.any(|t| t.cause.is_click_on(id)) {
            return Some(out);
        }
        Some(pressable(out, actor.shape.name.clone(), id.clone()))
    }

    fn piece(&self, piece: &Drawn) -> Option<El> {
        match piece {
            Drawn::Still(sprite) => {
                let r = sprite.rect;
                let area = [r.x, r.y, r.w, r.h].map(|v| v * self.zoom);
                Some(image(area, &sprite.pixels))
            }
            Drawn::Moves(actor) => self.actor(actor),
        }
    }

    fn size(&self) -> (f32, f32) {
        (self.scene.width * self.zoom, self.scene.height * self.zoom)
    }

    /// The whole slide.
    fn slide(&self) -> El {
        self.pieces(0)
    }

    /// The slide without what is behind the pieces from `first` on.
    fn pieces(&self, first: usize) -> El {
        let (w, h) = self.size();
        let pieces = self.scene.pieces.iter().skip(first);
        el().absolute(0.0, 0.0)
            .size(w, h)
            .clip_soft(0.0)
            .children(pieces.filter_map(|piece| self.piece(piece)))
    }
}

/// A share of the size of a slide to the right and down.
fn far((x, y): (i8, i8), share: f32, (w, h): (f32, f32)) -> (f32, f32) {
    (f32::from(x) * share * w, f32::from(y) * share * h)
}

/// How far from its place something is that comes from an edge.
fn away(edge: Edge, share: f32, (w, h): (f32, f32)) -> (f32, f32) {
    match edge {
        Edge::Left => (-share * w, 0.0),
        Edge::Right => (share * w, 0.0),
        Edge::Top => (0.0, -share * h),
        Edge::Bottom => (0.0, share * h),
    }
}

fn moved((x, y): (f32, f32), (w, h): (f32, f32), content: El) -> El {
    at([x, y, w, h]).child(content)
}

/// One slide turning into the next.
fn change(change: &Change, new: &Frame, now: f64) -> El {
    let size = new.size();
    let share = ((now - change.at) as f32 / change.duration).clamp(0.0, 1.0);
    let old = change.from.as_ref().map(|act| Frame {
        scene: &act.scene,
        act,
        now,
        zoom: new.scene.width * new.zoom / act.scene.width.max(1.0),
        reel: None,
        is_live: false,
    });
    let below = || old.as_ref().map(Frame::slide);
    let both = |below: Option<El>, above: El| {
        el().absolute(0.0, 0.0)
            .size(size.0, size.1)
            .clip_soft(0.0)
            .children(below)
            .child(above)
    };
    let step = smooth(share);
    let rest = 1.0 - step;
    match change.kind {
        TransitionKind::Cut { .. } => {
            // Nothing in between, or a moment of darkness.
            let new = if share >= 0.5 { new.slide() } else { el() };
            both(None, new)
        }
        TransitionKind::Fade {
            through_black: false,
        } => both(below(), new.slide().layer_opacity(share)),
        TransitionKind::Fade {
            through_black: true,
        } => {
            let dark = below().filter(|_| share < 0.5);
            let dark = dark.map(|old| old.layer_opacity(1.0 - share * 2.0));
            both(dark, new.slide().layer_opacity(share * 2.0 - 1.0))
        }
        TransitionKind::Mask(filter) => {
            let regions = filter.regions(share, true);
            let count = regions.len() * new.scene.pieces.len();
            if count > MAX_COPIES {
                return both(below(), new.slide().layer_opacity(share));
            }
            let (w, h) = size;
            both(below(), reveal(w, h, &regions, &|| new.slide()))
        }
        TransitionKind::Push(edge) => {
            let out = away(edge.opposite(), step, size);
            let old = below().map(|old| moved(out, size, old));
            both(old, moved(away(edge, rest, size), size, new.slide()))
        }
        TransitionKind::Cover(way) => {
            both(below(), moved(far(way, -rest, size), size, new.slide()))
        }
        TransitionKind::Uncover(way) => {
            let old = below().map(|old| moved(far(way, step, size), size, old));
            both(Some(new.slide()), old.unwrap_or_else(el))
        }
        TransitionKind::Reveal {
            from,
            through_black,
        } => {
            // Through black, one is gone before the other comes.
            let (leaves, comes) = if through_black {
                (1.0 - share * 2.0, share * 2.0 - 1.0)
            } else {
                (1.0, share)
            };
            let old = below().filter(|_| leaves > 0.0).map(|old| {
                let out = away(from.opposite(), step * DRIFT, size);
                moved(out, size, old).layer_opacity(leaves)
            });
            let new = moved(away(from, rest * DRIFT, size), size, new.slide());
            both(old, new.layer_opacity(comes))
        }
        TransitionKind::Shade(own) => {
            // Until its program is ready, the slides fade.
            let fade = both(below(), new.slide().layer_opacity(share));
            let Some(shaded) = &new.scene.shaded else {
                return fade;
            };
            let split = shaded.from.as_deref();
            let leaving = old.as_ref().map(|act| match split {
                Some(scene) => Frame { scene, ..*act }.pieces(1),
                None => act.slide(),
            });
            let ground = el().absolute(0.0, 0.0).size(size.0, size.1).clip_soft(0.0);
            // Before the first slide it is dark.
            let ground = if leaving.is_none() && !own.kind.moves_content() {
                ground.fill(Color::BLACK)
            } else {
                ground.children(leaving)
            };
            both(Some(fade), shade::draw(ground, own, shaded, share))
        }
        TransitionKind::Random => both(below(), new.slide().layer_opacity(share)),
        TransitionKind::Zoom { inward: true } => {
            let new = new.slide().scale_xy(step.max(0.01), step.max(0.01));
            both(below(), new.layer_opacity((share * 3.0).min(1.0)))
        }
        TransitionKind::Zoom { inward: false } => {
            let old = below().filter(|_| rest > 0.01);
            let old = old.map(|old| {
                old.scale_xy(rest, rest)
                    .layer_opacity((3.0 - share * 3.0).min(1.0))
            });
            both(Some(new.slide()), old.unwrap_or_else(el))
        }
        TransitionKind::Morph(_) => match (&new.scene.morph, &old) {
            (Some(Morph { from, pairs }), Some(act)) => {
                let old = Frame {
                    scene: from,
                    ..*act
                };
                both(None, morph(old, new, pairs, share))
            }
            _ => both(below(), new.slide().layer_opacity(share)),
        },
    }
}

fn mix(a: f32, b: f32, share: f32) -> f32 {
    a + (b - a) * share
}

/// Every shape on both slides moves from its old place to the new one, and its look fades over.
fn morph(old: Frame, new: &Frame, pairs: &[(usize, usize)], share: f32) -> El {
    let step = smooth(share);
    let still = |frame: &Frame, opacity: f32| -> Vec<El> {
        let pieces = frame.scene.pieces.iter();
        let still = pieces.filter(|piece| matches!(piece, Drawn::Still(_)));
        let still = still.filter_map(|piece| frame.piece(piece));
        still.map(|el| el.layer_opacity(opacity)).collect()
    };
    let old_actors: Vec<&Actor> = old.scene.actors().collect();
    let gone = old_actors.iter().enumerate();
    let gone = gone.filter(|(o, _)| pairs.iter().all(|(own, _)| own != o));
    let gone = gone.filter_map(|(_, actor)| Some(old.actor(actor)?.layer_opacity(1.0 - share)));
    let (w, h) = new.size();
    let mut out = el()
        .absolute(0.0, 0.0)
        .size(w, h)
        .children(still(&old, 1.0))
        .children(still(new, share))
        .children(gone);
    for (n, actor) in new.scene.actors().enumerate() {
        let from = pairs.iter().find(|(_, own)| *own == n);
        let from = from.and_then(|(o, _)| old_actors.get(*o));
        // A shape that was hidden on the old slide appears where it belongs.
        let from = from.and_then(|from| {
            let pose = old.pose(&from.shape.id, Part::Whole, from.frame);
            pose.is_visible.then_some((from, pose))
        });
        let Some((from, pose)) = from else {
            out = out.children(new.actor(actor).map(|el| el.layer_opacity(share)));
            continue;
        };
        let end = new.pose(&actor.shape.id, Part::Whole, actor.frame);
        if !end.is_visible {
            continue;
        }
        let (ax, ay) = old.middle(&pose, from.frame);
        let (bx, by) = new.middle(&end, actor.frame);
        let middle = (
            mix(ax * old.zoom, bx * new.zoom, step),
            mix(ay * old.zoom, by * new.zoom, step),
        );
        let sides = |frame: &Frame, actor: &Actor, pose: &Pose| {
            let r = actor.shape.rect;
            let zoom = frame.zoom;
            (r.w * pose.scale.0 * zoom, r.h * pose.scale.1 * zoom)
        };
        let (a, b) = (sides(&old, from, &pose), sides(new, actor, &end));
        let size = (mix(a.0, b.0, step), mix(a.1, b.1, step));
        let turn = end.turn + actor.shape.rotation - pose.turn - from.shape.rotation;
        // The short way around.
        let turn = (turn + 180.0).rem_euclid(360.0) - 180.0;
        // Each look stays whole until the other one covers it.
        let looks = [
            (
                &old,
                *from,
                &pose,
                pose.turn + turn * step,
                2.0 - share * 2.0,
            ),
            (
                new,
                actor,
                &end,
                end.turn + turn * (step - 1.0),
                share * 2.0,
            ),
        ];
        for (frame, actor, pose, turn, opacity) in looks {
            let opacity = opacity.clamp(0.0, 1.0) * pose.opacity;
            if opacity <= 0.0 {
                continue;
            }
            let (w, h) = (actor.frame.w * frame.zoom, actor.frame.h * frame.zoom);
            // A line has no height to stretch.
            let stretch = |to: f32, own: f32| {
                if own * frame.zoom > 0.5 {
                    to / (own * frame.zoom)
                } else {
                    1.0
                }
            };
            let r = actor.shape.rect;
            let scale = (stretch(size.0, r.w), stretch(size.1, r.h));
            let place = at([middle.0 - w / 2.0, middle.1 - h / 2.0, w, h]);
            let look = transformed(place, scale, actor.shape.rotation, turn);
            let pictures = frame.sprites(actor, (frame.zoom, frame.zoom), pose);
            out = out.child(look.layer_opacity(opacity).child(pictures));
        }
    }
    out
}

/// What a player shows now, `width` points wide. With a `reel` it is a show that takes clicks.
pub(in super::super) fn stage(
    player: &Player,
    reel: Option<&Reel>,
    now: f64,
    width: f32,
) -> Option<El> {
    let act = player.act.as_ref()?;
    let new = Frame {
        scene: &act.scene,
        act,
        now,
        zoom: width / act.scene.width.max(1.0),
        reel,
        is_live: reel.is_some() && player.change.is_none(),
    };
    let slide = match &player.change {
        Some(own) => change(own, &new, now),
        None => new.slide(),
    };
    let full = reel.and_then(Reel::full).and_then(|clip| {
        let picture = clip.picture(SurfaceFit::Fit)?;
        let (w, h) = new.size();
        let out = at([0.0, 0.0, w, h]).fill(Color::BLACK);
        let out = out.child(picture.w_full().h_full());
        Some(pressable(out, "Video".into(), clip.media.shape.clone()))
    });
    let below: Vec<&str> = reel
        .map(|reel| reel.captions_below().collect())
        .unwrap_or_default();
    let below = (!below.is_empty()).then(|| caption(below, new.size().1));
    Some(slide.children(full).children(below))
}
