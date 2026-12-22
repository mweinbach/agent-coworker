//! The way from one slide to the next in a morph: what each shape looks like in between.
//!
//! Drawings that are made of the same steps are drawn again in between, so their colors, corners,
//! lines, and letters change as they should. Others fade over. Text that is not the same can move
//! by its words or letters.

mod blend;

use self::blend::Mixer;
pub use self::blend::between;
use crate::render::{Op, Page, Rect, Transform, bounds, overlap};
use crate::slides::letters::{self, Spot, Spots};
use crate::slides::motion::MorphBy;
use crate::slides::stage::{CLEAR, Lines, Stage, cut, lines_of, with_lines};

/// Drawing steps and points of all shapes together. The others fade over.
const MAX_WORK: usize = 40_000;
/// Words or letters that move by themselves, in all shapes of one slide.
const MAX_WORDS: usize = 400;
/// How many steps lead over, for shapes up to a share of the slide. Large pictures get fewer.
const STEPS: [(f32, usize); 3] = [(0.15, 12), (0.5, 8), (f32::INFINITY, 4)];

/// What draws a shape.
#[derive(Debug, Clone)]
pub(super) struct Source {
    pub body: Vec<Op>,
    pub text: Option<Op>,
    pub lines: Vec<Lines>,
    pub spots: Spots,
}

/// A picture and its place.
type Look<P = Page> = (Rect, P);

/// A part of a shape on its way. Places are as seen from the middle of the shape, before it is
/// turned.
#[derive(Debug, Clone)]
pub enum Passage<P = Page> {
    /// Pictures from the first to the last moment, evenly spread. One can stand for all of them.
    Steps {
        looks: Vec<Look<P>>,
        /// Something can be seen through, so two pictures at once would be too dark.
        is_clear: bool,
    },
    /// Two pictures that have little in common. With only one, it leaves or comes.
    Fades {
        from: Option<Look<P>>,
        to: Option<Look<P>>,
    },
}

impl<P> Passage<P> {
    pub fn looks(&self) -> impl Iterator<Item = &Look<P>> {
        let (steps, from, to) = match self {
            Self::Steps { looks, .. } => (looks.as_slice(), None, None),
            Self::Fades { from, to } => (&[][..], from.as_ref(), to.as_ref()),
        };
        steps.iter().chain(from).chain(to)
    }

    pub fn map<Q>(self, mut draw: impl FnMut(P) -> Q) -> Passage<Q> {
        let mut draw = |(rect, page): Look<P>| (rect, draw(page));
        match self {
            Self::Steps { looks, is_clear } => Passage::Steps {
                looks: looks.into_iter().map(draw).collect(),
                is_clear,
            },
            Self::Fades { from, to } => Passage::Fades {
                from: from.map(&mut draw),
                to: to.map(draw),
            },
        }
    }
}

/// A shape that both slides have.
#[derive(Debug, Clone)]
pub struct Pair<P = Page> {
    /// Its number among the shapes of the old slide, and of the new one.
    pub from: usize,
    pub to: usize,
    pub passages: Vec<Passage<P>>,
}

/// How much work it is to draw these steps.
fn work(ops: &[Op]) -> usize {
    let own = ops.iter().map(|op| match op {
        Op::Path { path, .. } => path.len(),
        Op::Glyphs(run) => run.glyphs.len(),
        Op::Group { ops, .. } | Op::Shadow { ops, .. } => work(ops),
        _ => 1,
    });
    own.sum::<usize>() + ops.len()
}

/// Drawing steps as seen from somewhere else.
fn seen_from(ops: &[Op], place: Transform) -> Vec<Op> {
    let point = |p: (f32, f32)| {
        let mut p = tiny_skia::Point::from_xy(p.0, p.1);
        place.map_point(&mut p);
        (p.x, p.y)
    };
    let own = ops.iter().map(|op| match op {
        Op::Group {
            transform,
            clip,
            opacity,
            ops,
        } => Op::Group {
            transform: transform.post_concat(place),
            clip: clip.clone(),
            opacity: *opacity,
            ops: ops.clone(),
        },
        Op::Shadow {
            ops,
            color,
            offset,
            blur,
        } => {
            let (zero, to) = (point((0.0, 0.0)), point(*offset));
            Op::Shadow {
                ops: seen_from(ops, place),
                color: *color,
                offset: (to.0 - zero.0, to.1 - zero.1),
                blur: *blur,
            }
        }
        op => Op::Group {
            transform: place,
            clip: None,
            opacity: 1.0,
            ops: vec![op.clone()],
        },
    });
    own.collect()
}

fn look(ops: &[Op], reach: f32) -> Option<Look> {
    let own = bounds(ops)?;
    let own = Rect::new(own.x - 1.0, own.y - 1.0, own.w + 2.0, own.h + 2.0);
    let all = Rect::new(-reach, -reach, reach * 2.0, reach * 2.0);
    let rect = overlap(own, all)?;
    Some((rect, cut(ops, rect, CLEAR)))
}

/// A word, or a letter, and its picture.
struct Word {
    text: String,
    look: Look,
}

/// For each word of a new text the number of the same word in the old one: those in the same order
/// first, then any others.
fn partners(old: &[Word], new: &[Word]) -> Vec<Option<usize>> {
    let is_same = |i: usize, j: usize| old[i].text == new[j].text;
    let width = new.len() + 1;
    // How many words the texts have in common from here on.
    let mut common = vec![0u32; (old.len() + 1) * width];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            common[i * width + j] = if is_same(i, j) {
                common[(i + 1) * width + j + 1] + 1
            } else {
                common[(i + 1) * width + j].max(common[i * width + j + 1])
            };
        }
    }
    let mut out = vec![None; new.len()];
    let mut is_free = vec![true; old.len()];
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if is_same(i, j) {
            (out[j], is_free[i]) = (Some(i), false);
            (i, j) = (i + 1, j + 1);
        } else if common[(i + 1) * width + j] >= common[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    for (j, own) in out.iter_mut().enumerate().filter(|(_, own)| own.is_none()) {
        *own = (0..old.len()).find(|i| is_free[*i] && is_same(*i, j));
        if let Some(i) = own {
            is_free[*i] = false;
        }
    }
    out
}

/// One of the two slides, for the shapes on it.
struct Side<'a> {
    stage: &'a Stage,
    /// How many more words may move by themselves.
    room: usize,
    reach: f32,
}

impl<'a> Side<'a> {
    fn new(stage: &'a Stage) -> Self {
        Self {
            stage,
            room: MAX_WORDS,
            reach: stage.width + stage.height,
        }
    }

    /// The body and the text of a shape, as seen from its middle.
    fn shape(&self, number: usize) -> Option<(Vec<Op>, Vec<Op>, &'a Source, Transform)> {
        let source = self.stage.sources.get(number)?;
        let shape = &self.stage.actors().nth(number)?.shape;
        let r = shape.rect;
        let place = Transform::from_translate(-r.x - r.w / 2.0, -r.y - r.h / 2.0)
            .post_concat(Transform::from_rotate(-shape.rotation));
        let text = source.text.as_slice();
        Some((
            seen_from(&source.body, place),
            seen_from(text, place),
            source,
            place,
        ))
    }

    /// The words or letters of a text with their pictures. Nothing when there are too many.
    fn words(&mut self, source: &Source, place: Transform, by: MorphBy) -> Option<Vec<Word>> {
        let key = |spot: &Spot| match by {
            MorphBy::Character => spot.letter,
            _ => spot.word,
        };
        let mut out = Vec::new();
        let ends = source.spots.ends(None);
        let Some((text, (_, last))) = source.text.as_ref().zip(ends) else {
            return Some(out);
        };
        self.room = self.room.checked_sub(key(&last) + 1)?;
        let ops = lines_of(text)?;
        let mut add = |word: String, own: Vec<Op>| {
            let own = with_lines(text, own).map(|own| seen_from(&[own], place));
            if let Some(look) = own.and_then(|own| look(&own, self.reach)) {
                out.push(Word { text: word, look });
            }
        };
        for own in &source.lines {
            let start = (own.ops.start + own.bullet).min(own.ops.end);
            let bullet = ops.get(own.ops.start..start).unwrap_or_default();
            if !bullet.is_empty() {
                add("\n".into(), bullet.to_vec());
            }
            let words = Lines {
                ops: start..own.ops.end,
                bullet: 0,
                ..own.clone()
            };
            for bit in letters::cut(ops, &words, source.spots.paragraph(own.paragraph), key) {
                add(bit.text(), bit.ops);
            }
        }
        Some(out)
    }
}

/// Everything between two drawings, or nothing when they are too different.
fn steps(a: &[Op], b: &[Op], area: f32, reach: f32) -> Option<Passage> {
    let mut middle = Mixer::new(0.5);
    middle.ops(a, b)?;
    if middle.change < 0.05 {
        return Some(Passage::Steps {
            looks: vec![look(b, reach)?],
            is_clear: middle.is_clear,
        });
    }
    let boxes = bounds(a).zip(bounds(b));
    let size = boxes.map_or(0.0, |(a, b)| (a.w * a.h).max(b.w * b.h) / area.max(1.0));
    let count = STEPS.iter().find(|(most, _)| size <= *most)?.1;
    let looks = (0..=count).map(|n| {
        let own = Mixer::new(n as f32 / count as f32).ops(a, b)?;
        look(&own, reach)
    });
    Some(Passage::Steps {
        looks: looks.collect::<Option<_>>()?,
        is_clear: middle.is_clear,
    })
}

impl Stage {
    /// How the shapes that this slide and the next have in common get from here to there. Both
    /// have to be split into their shapes.
    pub fn morph(&self, next: &Self, by: MorphBy) -> Vec<Pair> {
        let (mut old, mut new) = (Side::new(self), Side::new(next));
        let mut left = MAX_WORK;
        let area = self.width * self.height;
        let reach = old.reach;
        let pairs = self.pairs(next).into_iter();
        let pairs = pairs.map(|(from, to)| {
            let mut passages = Vec::new();
            let shapes = old.shape(from).zip(new.shape(to));
            if let Some(((body, text, source, place), (body_b, text_b, source_b, place_b))) = shapes
            {
                let effort = [&body, &text, &body_b, &text_b].map(|ops| work(ops));
                let rest = left.checked_sub(effort.iter().sum());
                left = rest.unwrap_or(left);
                let steps = |a: &[Op], b: &[Op]| {
                    rest?;
                    steps(a, b, area, reach)
                };
                let whole = |body: &[Op], text: &[Op]| [body, text].concat();
                if let Some(all) = steps(&whole(&body, &text), &whole(&body_b, &text_b)) {
                    passages.push(all);
                } else {
                    if !(body.is_empty() && body_b.is_empty()) {
                        let fades = || Passage::Fades {
                            from: look(&body, reach),
                            to: look(&body_b, reach),
                        };
                        passages.push(steps(&body, &body_b).unwrap_or_else(fades));
                    }
                    let words = (by != MorphBy::Object && rest.is_some()).then(|| {
                        let a = old.words(source, place, by)?;
                        Some((a, new.words(source_b, place_b, by)?))
                    });
                    match words.flatten() {
                        Some((a, b)) => passages.extend(travel(a, b)),
                        None => passages.extend([
                            Passage::Fades {
                                from: look(&text, reach),
                                to: None,
                            },
                            Passage::Fades {
                                from: None,
                                to: look(&text_b, reach),
                            },
                        ]),
                    }
                }
            }
            passages.retain(|own| own.looks().next().is_some());
            Pair { from, to, passages }
        });
        pairs.collect()
    }
}

/// Words on their way: those that both texts have move, and the others leave or come.
fn travel(old: Vec<Word>, new: Vec<Word>) -> Vec<Passage> {
    let partners = partners(&old, &new);
    let mut old: Vec<Option<Look>> = old.into_iter().map(|own| Some(own.look)).collect();
    let mut from = |partner: Option<usize>| partner.and_then(|i| old[i].take());
    let new = new.into_iter().zip(partners);
    let new = new.map(|(own, partner)| Passage::Fades {
        from: from(partner),
        to: Some(own.look),
    });
    let new: Vec<Passage> = new.collect();
    let gone = old.into_iter().flatten().map(|look| Passage::Fades {
        from: Some(look),
        to: None,
    });
    gone.chain(new).collect()
}
