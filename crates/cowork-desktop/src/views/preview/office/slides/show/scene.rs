//! A slide drawn in pieces, ready to move. Drawing happens away from the UI thread.

use std::hash::{BuildHasher as _, RandomState};

use cowork_office::render::{Page, RasterOptions, Rect, rasterize};
use cowork_office::slides::{
    Deck, Layer, MorphBy, Pair, Part, Passage, Piece, ShapeBox, Sound, Spot, Stage, Timeline,
    Transition, TransitionKind, Variant, View,
};
use rune::Pixels;
use rune::media::MediaSource;

use super::super::media::{Film, Place, Problem};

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
    /// The same in other colors and forms of letters, with their places.
    pub looks: Vec<(Variant, Rect, Pixels)>,
    /// Its words or letters, when they move by themselves. Then it has no picture of its own.
    pub bits: Vec<(Spot, Sprite)>,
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

/// What a transition needs that is drawn with a shader.
pub(in super::super) struct Shaded {
    /// The new slide before its first animation, or only what is on it.
    pub new: Pixels,
    /// The backgrounds of the new and the old slide, when only the content moves.
    pub grounds: [Option<Pixels>; 2],
    /// The slide before with every shape by itself, for the same reason.
    pub from: Option<Box<Scene>>,
}

/// Where a morph starts.
pub(in super::super) struct Morph {
    /// The slide before, with every shape by itself.
    pub from: Box<Scene>,
    /// The shapes that both slides have, and what they look like on the way.
    pub pairs: Vec<Pair<Pixels>>,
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
    pub media: Vec<Film>,
    /// What transitions and animations let hear.
    pub sounds: Vec<(Sound, Result<MediaSource, Problem>)>,
    pub morph: Option<Morph>,
    pub shaded: Option<Shaded>,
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
    let looks = layer.looks.into_iter();
    let bits = layer.bits.into_iter();
    Sprite {
        pixels: if layer.page.ops.is_empty() {
            Pixels::new()
        } else {
            picture(&layer.page, scale)
        },
        looks: looks
            .map(|(look, rect, page)| (look, rect, picture(&page, scale)))
            .collect(),
        bits: bits.map(|(spot, bit)| (spot, sprite(bit, scale))).collect(),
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
    fn area(layer: &Layer) -> f32 {
        let looks = layer.looks.iter().map(|(_, rect, _)| rect.w * rect.h);
        let bits = layer.bits.iter().map(|(_, bit)| area(bit));
        layer.rect.w * layer.rect.h + looks.chain(bits).sum::<f32>()
    }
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
        sounds: Vec::new(),
        morph: None,
        shaded: None,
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
            sounds: Vec::new(),
            morph: None,
            shaded: None,
        })
    }

    /// The files of the sounds that a slide uses, each once.
    fn sounds(&self, deck: &Deck, stage: &Stage) -> Vec<(Sound, Result<MediaSource, Problem>)> {
        let first = stage.transition.iter().filter_map(|t| t.sound.as_ref());
        let others = stage.timeline.effects().filter_map(|e| e.sound.as_ref());
        let mut out: Vec<(Sound, _)> = Vec::new();
        for sound in first.chain(others) {
            if let Some(media) = sound.media()
                && !out.iter().any(|(own, _)| own == sound)
            {
                out.push((sound.clone(), self.place.find(deck, &media)));
            }
        }
        out
    }

    fn try_draw(self, deck: &Deck) -> Result<Scene, String> {
        // A random transition is another one for every show.
        let seed = RandomState::new().hash_one(self.stamp);
        let kind = deck.motion(&self.part)?.transition.and_then(|t| t.kind);
        let kind = kind.map(|kind| kind.settled(seed));
        let morphs = matches!(kind, Some(TransitionKind::Morph(_)));
        let shade = match kind {
            Some(TransitionKind::Shade(own)) => Some(own),
            _ => None,
        };
        let moves_content = shade.is_some_and(|own| own.kind.moves_content());
        let before = self.before.clone().filter(|_| morphs || moves_content);
        let mut stage = deck.stage(&self.part, self.number, morphs && before.is_some())?;
        if let Some(own) = &mut stage.transition {
            own.kind = kind;
        }
        match self.moves {
            Moves::All => {}
            Moves::Transition => stage.timeline = Timeline::default(),
            Moves::Animation(number) => {
                stage.timeline = stage.own.only(number);
                stage.transition = None;
            }
        }
        let media = std::mem::take(&mut stage.media).into_iter();
        let media: Vec<Film> = media.map(|media| self.place.film(deck, media)).collect();
        let sounds = self.sounds(deck, &stage);
        let scale = self.width as f32 / stage.width.max(1.0);
        let shade = shade.filter(|_| stage.transition.is_some());
        let shaded = match shade {
            None => None,
            Some(_) if moves_content => {
                let split = deck.stage(&self.part, self.number, true)?;
                Some(Shaded {
                    new: picture(&split.opening(View::Content), scale),
                    grounds: [Some(picture(&split.opening(View::Background), scale)), None],
                    from: None,
                })
            }
            Some(_) => Some(Shaded {
                new: picture(&stage.opening(View::Whole), scale),
                grounds: [None, None],
                from: None,
            }),
        };
        let Some((part, number, stamp)) = before else {
            return Ok(Scene {
                media,
                sounds,
                shaded,
                ..draw(stage, self)
            });
        };
        let old = deck.stage(&part, number, true)?;
        let want = Self {
            part,
            number,
            stamp,
            before: None,
            ..self.clone()
        };
        if let Some(mut shaded) = shaded {
            shaded.grounds[1] = Some(picture(&old.opening(View::Background), scale));
            shaded.from = Some(Box::new(draw(old, want)));
            return Ok(Scene {
                media,
                sounds,
                shaded: Some(shaded),
                ..draw(stage, self)
            });
        }
        let by = match kind {
            Some(TransitionKind::Morph(by)) => by,
            _ => MorphBy::Object,
        };
        let pairs = old.morph(&stage, by);
        let looks = pairs.iter().flat_map(|own| &own.passages);
        let looks = looks.flat_map(Passage::looks);
        let total: f32 = looks.map(|(r, _)| r.w * r.h).sum();
        let most = stage.width * stage.height * MAX_AREA;
        let scale = scale * (most / total.max(1.0)).sqrt().min(1.0);
        let pairs = pairs.into_iter().map(|own| Pair {
            from: own.from,
            to: own.to,
            passages: own
                .passages
                .into_iter()
                .map(|own| own.map(|page| picture(&page, scale)))
                .collect(),
        });
        let pairs = pairs.collect();
        Ok(Scene {
            morph: Some(Morph {
                from: Box::new(draw(old, want)),
                pairs,
            }),
            media,
            sounds,
            ..draw(stage, self)
        })
    }
}
