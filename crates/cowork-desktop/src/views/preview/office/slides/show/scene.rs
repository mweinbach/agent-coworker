//! A slide drawn in pieces, ready to move. Drawing happens away from the UI thread.

use cowork_office::render::{Color, Page, RasterOptions, Rect, rasterize};
use cowork_office::slides::{
    Deck, Layer, Media, Paint, Part, Piece, ShapeBox, Stage, Timeline, Transition, TransitionKind,
};
use rune::Pixels;
use rune::media::MediaSource;

use super::super::media::{Place, Problem};

/// Pictures of one slide together, in areas of the slide. More are drawn less sharp.
const MAX_AREA: f32 = 6.0;
/// Shapes that grow are drawn larger, up to this many times.
const MAX_GROWTH: f32 = 3.0;
const MAX_SIDE: u32 = 4096;

/// Which of its movements a slide shows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in super::super) enum Moves {
    All,
    Transition,
    /// One line in the list of animations, counted from 1.
    Animation(usize),
}

/// Which slide is wanted. Two equal wants look the same.
#[derive(Clone, PartialEq)]
pub(in super::super) struct SceneWant {
    pub slide: String,
    pub part: String,
    /// Changes whenever the slide does.
    pub stamp: u64,
    pub number: usize,
    pub width: u32,
    /// The slide before it, whose shapes a morph starts from: part, number, and stamp.
    pub before: Option<(String, usize, u64)>,
    /// Where files that it links to are.
    pub place: Place,
    pub moves: Moves,
}

/// A finished picture and its place on the slide, in points.
pub(in super::super) struct Sprite {
    pub part: Option<Part>,
    pub rect: Rect,
    pub frame: Rect,
    pub pixels: Pixels,
    pub colors: Vec<(Paint, Color, Pixels)>,
}

pub(in super::super) struct Actor {
    pub shape: ShapeBox,
    pub frame: Rect,
    pub sprites: Vec<Sprite>,
}

impl Actor {
    /// The box around all of its pictures.
    pub fn area(&self) -> Rect {
        let mut rects = self.sprites.iter().map(|s| s.rect);
        let first = rects.next().unwrap_or(self.frame);
        rects.fold(first, |a, b| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            let (right, bottom) = ((a.x + a.w).max(b.x + b.w), (a.y + a.h).max(b.y + b.h));
            Rect::new(x, y, right - x, bottom - y)
        })
    }
}

pub(in super::super) enum Drawn {
    Still(Sprite),
    Moves(Actor),
}

/// Where a morph starts.
pub(in super::super) struct Morph {
    /// The slide before, with every shape by itself.
    pub from: Box<Scene>,
    /// The numbers of shapes that both slides have, there and here.
    pub pairs: Vec<(usize, usize)>,
}

pub(in super::super) struct Scene {
    pub want: SceneWant,
    pub width: f32,
    pub height: f32,
    /// From back to front.
    pub pieces: Vec<Drawn>,
    pub timeline: Timeline,
    pub transition: Option<Transition>,
    /// Video and sound with their files.
    pub media: Vec<(Media, Result<MediaSource, Problem>)>,
    pub morph: Option<Morph>,
}

impl Scene {
    pub fn actors(&self) -> impl Iterator<Item = &Actor> {
        self.pieces.iter().filter_map(|piece| match piece {
            Drawn::Moves(actor) => Some(actor),
            Drawn::Still(_) => None,
        })
    }
}

fn picture(page: &Page, scale: f32) -> Pixels {
    let options = RasterOptions {
        scale,
        max_side: MAX_SIDE,
    };
    rasterize(page, options).map_or_else(
        |_| Pixels::new(),
        |page| Pixels::from_rgba(page.width, page.height, page.rgba),
    )
}

fn sprite(layer: Layer, scale: f32) -> Sprite {
    let colors = layer.colors.iter();
    Sprite {
        pixels: picture(&layer.page, scale),
        colors: colors
            .map(|(paint, color, page)| (*paint, *color, picture(page, scale)))
            .collect(),
        part: layer.part,
        rect: layer.rect,
        frame: layer.frame,
    }
}

/// Draws the pieces of a slide.
fn draw(stage: Stage, want: SceneWant) -> Scene {
    let growth = |shape: &str| {
        let own = stage.timeline.effects().filter(|e| e.shape == shape);
        own.map(|e| e.growth()).fold(1.0, f32::max).min(MAX_GROWTH)
    };
    let area = |layer: &Layer| layer.rect.w * layer.rect.h * (1 + layer.colors.len()) as f32;
    let total: f32 = stage
        .pieces
        .iter()
        .map(|piece| match piece {
            Piece::Still(layer) => area(layer),
            Piece::Moves(actor) => {
                let own: f32 = actor.layers.iter().map(area).sum();
                own * growth(&actor.shape.id).powi(2)
            }
        })
        .sum();
    let most = stage.width * stage.height * MAX_AREA;
    let full = want.width as f32 / stage.width.max(1.0);
    let scale = full * (most / total.max(1.0)).sqrt().min(1.0);
    let pieces = stage.pieces.into_iter().enumerate();
    let pieces = pieces
        .map(|(i, piece)| match piece {
            // The slide itself stays sharp.
            Piece::Still(layer) => Drawn::Still(sprite(layer, if i == 0 { full } else { scale })),
            Piece::Moves(actor) => {
                let scale = scale * growth(&actor.shape.id);
                Drawn::Moves(Actor {
                    shape: actor.shape,
                    frame: actor.frame,
                    sprites: actor
                        .layers
                        .into_iter()
                        .map(|layer| sprite(layer, scale))
                        .collect(),
                })
            }
        })
        .collect();
    Scene {
        want,
        width: stage.width,
        height: stage.height,
        pieces,
        timeline: stage.timeline,
        transition: stage.transition,
        media: Vec::new(),
        morph: None,
    }
}

impl SceneWant {
    /// A slide that cannot be read stays dark.
    pub fn draw(self, deck: &Deck) -> Scene {
        self.clone().try_draw(deck).unwrap_or(Scene {
            want: self,
            width: 1.0,
            height: 1.0,
            pieces: Vec::new(),
            timeline: Timeline::default(),
            transition: None,
            media: Vec::new(),
            morph: None,
        })
    }

    fn try_draw(self, deck: &Deck) -> Result<Scene, String> {
        let transition = deck.motion(&self.part)?.transition;
        let morphs = transition.and_then(|t| t.kind) == Some(TransitionKind::Morph);
        let before = self.before.clone().filter(|_| morphs);
        let mut stage = deck.stage(&self.part, self.number, before.is_some())?;
        match self.moves {
            Moves::All => {}
            Moves::Transition => stage.timeline = Timeline::default(),
            Moves::Animation(number) => {
                stage.timeline = stage.timeline.only(number);
                stage.transition = None;
            }
        }
        let media = std::mem::take(&mut stage.media).into_iter();
        let media: Vec<_> = media
            .map(|media| {
                let source = self.place.find(deck, &media);
                (media, source)
            })
            .collect();
        let Some((part, number, stamp)) = before else {
            return Ok(Scene {
                media,
                ..draw(stage, self)
            });
        };
        let old = deck.stage(&part, number, true)?;
        let pairs = old.pairs(&stage);
        let want = Self {
            part,
            number,
            stamp,
            before: None,
            ..self.clone()
        };
        Ok(Scene {
            morph: Some(Morph {
                from: Box::new(draw(old, want)),
                pairs,
            }),
            media,
            ..draw(stage, self)
        })
    }
}
