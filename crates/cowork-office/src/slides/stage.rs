//! A slide taken apart for a show. What moves is drawn by itself, so that a show only has to move
//! finished pictures.

use std::collections::HashMap;
use std::ops::Range;

use super::Deck;
use super::draw::{DrawOptions, DrawnSlide, ShapeBox};
use super::letters::{self, Spot, Spots};
use super::morph::Source;
use super::motion::spread::{spots, texts as all_texts};
use super::motion::{
    Media, Motion, Paint, Part, Playing, Pose, Style, Timeline, Tint, Transition, Unit, Variant,
    variants_of,
};
use super::xml::XmlDoc;
use crate::render::{Color, Op, Page, Rect, Transform, bounds, overlap};

/// Shapes that move by themselves. The others of a slide with more stay still.
const MAX_ACTORS: usize = 150;
/// Paragraphs of one shape that move by themselves.
const MAX_PARTS: usize = 100;
/// Words and letters of one slide that move by themselves.
const MAX_BITS: usize = 600;
/// Forms of letters that one slide changes to.
const MAX_STYLES: usize = 8;
pub(super) const CLEAR: Color = Color {
    r: 255,
    g: 255,
    b: 255,
    a: 0,
};

/// The drawing steps of one shape, and those of each paragraph inside its last step.
#[derive(Debug, Clone)]
pub(super) struct Mark {
    pub shape: String,
    pub ops: Range<usize>,
    pub paragraphs: Vec<Lines>,
}

/// The drawing steps of a paragraph.
#[derive(Debug, Clone)]
pub(super) struct Lines {
    pub paragraph: usize,
    pub ops: Range<usize>,
    /// How many of the first ones draw its bullet.
    pub bullet: usize,
}

/// A picture and its place on the slide, in points.
#[derive(Debug, Clone)]
pub struct Layer {
    /// The part of the shape that it moves with, apart from moving with the whole shape.
    pub part: Option<Part>,
    pub rect: Rect,
    /// What its movement is measured by.
    pub frame: Rect,
    pub page: Page,
    /// The same in the colors and forms that it changes to, with their places.
    pub looks: Vec<(Variant, Rect, Page)>,
    /// Its words or letters, when they move by themselves. Then the page is empty.
    pub bits: Vec<(Spot, Layer)>,
}

/// A shape that is drawn by itself.
#[derive(Debug, Clone)]
pub struct Actor {
    pub shape: ShapeBox,
    /// The upright box around the shape.
    pub frame: Rect,
    pub layers: Vec<Layer>,
}

#[derive(Debug, Clone)]
pub enum Piece {
    /// Shapes that stay where they are, drawn together.
    Still(Layer),
    Moves(Actor),
}

/// Everything a show needs of one slide.
#[derive(Debug, Clone)]
pub struct Stage {
    pub width: f32,
    pub height: f32,
    /// From back to front. The first one covers the slide.
    pub pieces: Vec<Piece>,
    pub shapes: Vec<ShapeBox>,
    pub timeline: Timeline,
    /// The part of that which is the slide's own, and not its layout's.
    pub own: Timeline,
    pub transition: Option<Transition>,
    pub media: Vec<Media>,
    /// What draws each of the actors, when the slide is split for a morph.
    pub(super) sources: Vec<Source>,
}

/// What a picture of a slide shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Whole,
    /// The background with what the layout and master draw on it,
    Background,
    /// or all the rest. Both need a slide where every shape is drawn by itself.
    Content,
}

impl Stage {
    /// The slide as one picture, as it looks before its first animation.
    pub fn opening(&self, view: View) -> Page {
        let mut page = Page::new(self.width, self.height);
        page.background = CLEAR;
        let start = Playing::default();
        let shows = |pose: Pose| pose.is_visible && pose.opacity > 0.0;
        // What can be seen of a layer: all of it, or some of its letters.
        let seen = |shape: &str, layer: &'_ Layer| -> Vec<Layer> {
            let part = layer.part.unwrap_or(Part::Whole);
            let mut parts = [Part::Whole, part].into_iter();
            let is_seen = parts
                .all(|part| shows(start.pose(&self.timeline, (shape, part), layer.frame, 0.0)));
            match (is_seen, part) {
                (false, _) => Vec::new(),
                (true, Part::Paragraphs(n, _)) if !layer.bits.is_empty() => {
                    let bits = layer.bits.iter().filter(|(spot, bit)| {
                        let own = (shape, n);
                        shows(start.pose_text(&self.timeline, own, spot, bit.frame, 0.0))
                    });
                    bits.map(|(_, bit)| bit.clone()).collect()
                }
                (true, _) => vec![layer.clone()],
            }
        };
        for (i, piece) in self.pieces.iter().enumerate() {
            let is_ground = i == 0;
            if view == View::Background && !is_ground || view == View::Content && is_ground {
                continue;
            }
            if let (Piece::Still(layer), true) = (piece, is_ground) {
                page.background = layer.page.background;
            }
            let layers = match piece {
                Piece::Still(layer) => vec![layer.clone()],
                Piece::Moves(actor) => {
                    let own = actor.layers.iter();
                    own.flat_map(|l| seen(&actor.shape.id, l)).collect()
                }
            };
            page.ops.extend(layers.into_iter().map(|layer| Op::Group {
                transform: Transform::from_translate(layer.rect.x, layer.rect.y),
                clip: None,
                opacity: 1.0,
                ops: layer.page.ops,
            }));
        }
        page
    }

    pub fn actors(&self) -> impl Iterator<Item = &Actor> {
        self.pieces.iter().filter_map(|piece| match piece {
            Piece::Moves(actor) => Some(actor),
            Piece::Still(_) => None,
        })
    }

    /// The shapes of this slide and the next that are the same thing, for a morph.
    pub fn pairs(&self, next: &Self) -> Vec<(usize, usize)> {
        let old: Vec<&ShapeBox> = self.actors().map(|a| &a.shape).collect();
        let mut free = vec![true; old.len()];
        let mut out = Vec::new();
        // A name that starts with !! always pairs. Then the same shape, then one with its name.
        let tests: [fn(&ShapeBox, &ShapeBox) -> bool; 3] = [
            |a, b| a.name.starts_with("!!") && a.name == b.name,
            |a, b| a.id == b.id && a.name == b.name && a.kind == b.kind,
            |a, b| !a.name.is_empty() && a.name == b.name && a.kind == b.kind,
        ];
        let new: Vec<&ShapeBox> = next.actors().map(|a| &a.shape).collect();
        let mut done = vec![false; new.len()];
        for is_same in tests {
            for (n, shape) in new.iter().enumerate() {
                let found = (0..old.len()).find(|o| free[*o] && is_same(old[*o], shape));
                if let Some(o) = found.filter(|_| !done[n]) {
                    (free[o], done[n]) = (false, true);
                    out.push((o, n));
                }
            }
        }
        out.sort_unstable();
        out
    }
}

/// A page with only the drawing steps in `rect`.
pub(super) fn cut(ops: &[Op], rect: Rect, background: Color) -> Page {
    let mut page = Page::new(rect.w, rect.h);
    page.background = background;
    page.ops = vec![Op::Group {
        transform: Transform::from_translate(-rect.x, -rect.y),
        clip: None,
        opacity: 1.0,
        ops: ops.to_vec(),
    }];
    page
}

/// Changes one kind of color in drawing steps.
fn repaint(ops: &mut [Op], paint: Paint, to: Tint) {
    for op in ops {
        match op {
            Op::Path { fill, stroke, .. } => {
                if paint != Paint::Line
                    && let Some(fill) = fill
                {
                    *fill = to.fill(fill);
                }
                if paint != Paint::Fill
                    && let Some(stroke) = stroke
                {
                    stroke.color = to.of(stroke.color);
                }
            }
            Op::Glyphs(run) => run.color = to.of(run.color),
            Op::Group { ops, .. } => repaint(ops, paint, to),
            _ => {}
        }
    }
}

/// Leaves only the lines of drawing steps.
fn outline(ops: &mut Vec<Op>) {
    ops.retain_mut(|op| match op {
        Op::Path { fill, stroke, .. } => {
            *fill = None;
            stroke.is_some()
        }
        Op::Group { ops, .. } => {
            outline(ops);
            !ops.is_empty()
        }
        _ => false,
    });
}

/// The innermost drawing steps of a text. One group is for the shape's place, and the one in it for
/// the direction of the text.
pub(super) fn lines_of(text: &Op) -> Option<&[Op]> {
    let Op::Group { ops, .. } = text else {
        return None;
    };
    match ops.as_slice() {
        [Op::Group { ops, .. }] => Some(ops),
        _ => None,
    }
}

/// The text with other steps in its groups.
pub(super) fn with_lines(text: &Op, lines: Vec<Op>) -> Option<Op> {
    if lines.is_empty() {
        return None;
    }
    let outer = |of: &Op, inner: Vec<Op>| match of {
        Op::Group {
            transform,
            clip,
            opacity,
            ..
        } => Some(Op::Group {
            transform: *transform,
            clip: clip.clone(),
            opacity: *opacity,
            ops: inner,
        }),
        _ => None,
    };
    let Op::Group { ops, .. } = text else {
        return None;
    };
    outer(text, vec![outer(ops.first()?, lines)?])
}

/// The drawing steps of a shape's text that belong to some paragraphs, or all but those.
fn paragraphs_of(text: &Op, ranges: &[Range<usize>], keeps: bool) -> Option<Op> {
    let ops = lines_of(text)?.iter().enumerate();
    let own = ops.filter(|(at, _)| ranges.iter().any(|range| range.contains(at)) == keeps);
    with_lines(text, own.map(|(_, op)| op.clone()).collect())
}

/// Adds the pictures of the same layers in another form.
fn add_look(layers: &mut [Layer], others: Vec<Layer>, styles: &[Style]) {
    let plain = || Variant {
        styles: styles.to_vec(),
        color: None,
    };
    let put = |own: &mut Layer, other: Layer| {
        own.looks.push((plain(), other.rect, other.page));
        own.looks.extend(other.looks);
    };
    for other in others {
        if other.part == Some(Part::Body) {
            continue;
        }
        let Some(own) = layers.iter_mut().find(|own| own.part == other.part) else {
            continue;
        };
        if own.bits.is_empty() {
            put(own, other);
            continue;
        }
        for (spot, bit) in other.bits {
            if let Some((_, own)) = own.bits.iter_mut().find(|(own, _)| *own == spot) {
                put(own, bit);
            }
        }
    }
}

struct Cutter<'a> {
    drawn: &'a DrawnSlide,
    /// The forms that letters have in what is cut.
    styles: &'a [Style],
    timeline: &'a Timeline,
    looks: &'a HashMap<String, Vec<Variant>>,
    /// Shapes may be drawn a slide's width and height outside of it.
    reach: Rect,
    /// The text of shapes whose words or letters move by themselves.
    texts: &'a HashMap<String, Spots>,
    /// How many more pieces of text there may be.
    room: std::cell::Cell<usize>,
}

/// Where a paragraph is cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Grain {
    /// Only where a range of letters starts or ends.
    Ranges,
    Words,
    Letters,
}

impl Cutter<'_> {
    fn layer(
        &self,
        shape: &str,
        ops: &[Op],
        part: Option<Part>,
        frame: Option<Rect>,
    ) -> Option<Layer> {
        let styles = self.styles;
        let own = bounds(ops)?;
        let rect = overlap(
            Rect::new(own.x - 1.0, own.y - 1.0, own.w + 2.0, own.h + 2.0),
            self.reach,
        )?;
        let looks = self.looks.get(shape).into_iter().flatten();
        let looks = looks.filter(|look| look.styles == styles);
        let is_text = matches!(part, Some(Part::Paragraphs(..)));
        let colors = looks.filter_map(|look| Some((look, look.color.as_ref()?)));
        let colors =
            colors.filter(|(_, (paint, _))| part.is_none() || is_text == (*paint == Paint::Text));
        let colors = colors.map(|(look, (paint, color))| {
            // Each picture has only what changes, or it would cover the other new colors.
            let mut ops = ops.to_vec();
            let text = ops.pop_if(|_| part.is_none() && self.has_text(shape));
            match paint {
                Paint::Fill => {
                    repaint(&mut ops, *paint, *color);
                    ops.extend(text);
                }
                Paint::Line => {
                    outline(&mut ops);
                    repaint(&mut ops, *paint, *color);
                }
                Paint::Text => {
                    ops = text.map_or(ops, |text| vec![text]);
                    repaint(&mut ops, *paint, *color);
                }
            }
            (look.clone(), rect, cut(&ops, rect, CLEAR))
        });
        Some(Layer {
            part,
            rect,
            frame: frame.unwrap_or(own),
            page: cut(ops, rect, CLEAR),
            looks: colors.collect(),
            bits: Vec::new(),
        })
    }

    /// The words or letters of a paragraph, when effects tell them apart.
    fn bits(&self, shape: &str, text: &Op, lines: &[&Lines]) -> Vec<(Spot, Layer)> {
        let Some((spots, first)) = self.texts.get(shape).zip(lines.first()) else {
            return Vec::new();
        };
        let n = first.paragraph;
        let source = spots.paragraph(n);
        let mut grain = Grain::Ranges;
        let mut ranges = Vec::new();
        for effect in self.timeline.effects().filter(|e| e.shape == shape) {
            match effect.part {
                Part::Body => continue,
                Part::Paragraphs(from, to) if !(from..=to).contains(&n) => continue,
                Part::Letters(from, to) => ranges.push((from, to)),
                _ => {}
            }
            grain = grain.max(match effect.spread.map(|own| own.unit) {
                None => Grain::Ranges,
                Some(Unit::Word) => Grain::Words,
                Some(Unit::Letter) => Grain::Letters,
            });
        }
        // Too many letters move as words, and too many words as one.
        let room = self.room.get();
        let count = |of: fn(&Spot) -> usize| match (source.first(), source.last()) {
            (Some((_, a)), Some((_, b))) => of(b) - of(a) + 1,
            _ => 0,
        };
        if grain == Grain::Letters && count(|s| s.letter) > room {
            grain = Grain::Words;
        }
        if grain == Grain::Words && count(|s| s.word) > room {
            grain = Grain::Ranges;
        }
        let key = |spot: &Spot| {
            let own = match grain {
                Grain::Ranges => 0,
                Grain::Words => spot.word,
                Grain::Letters => spot.letter,
            };
            let inside = ranges
                .iter()
                .map(|(a, b)| (*a..=*b).contains(&spot.chars.0));
            (own, inside.collect::<Vec<_>>())
        };
        let Some(ops) = lines_of(text) else {
            return Vec::new();
        };
        let bits = lines
            .iter()
            .flat_map(|own| letters::cut(ops, own, source, key));
        let part = Some(Part::Paragraphs(n, n));
        let layers = bits.filter_map(|bit| {
            let own = with_lines(text, bit.ops)?;
            Some((bit.spot, self.layer(shape, &[own], part, None)?))
        });
        let layers: Vec<(Spot, Layer)> = layers.collect();
        self.room.set(room.saturating_sub(layers.len()));
        layers
    }

    fn has_text(&self, shape: &str) -> bool {
        let mut marks = self.drawn.marks.iter();
        marks.any(|mark| mark.shape == shape && !mark.paragraphs.is_empty())
    }

    /// `restyled` is the slide once more for each other form of letters.
    fn actor(&self, mark: &Mark, shape: &ShapeBox, restyled: &[(Vec<Style>, DrawnSlide)]) -> Actor {
        let room = self.room.get();
        let mut layers = self.layers(mark, shape);
        for (styles, drawn) in restyled {
            let mut wanted = self.looks.get(&shape.id).into_iter().flatten();
            let mut marks = drawn.marks.iter();
            let mark = marks.find(|mark| mark.shape == shape.id);
            if let Some(mark) = mark.filter(|_| wanted.any(|own| own.styles == *styles)) {
                let other = Cutter {
                    drawn,
                    styles,
                    // The same text is cut the same way.
                    room: std::cell::Cell::new(room),
                    ..*self
                };
                add_look(&mut layers, other.layers(mark, shape), styles);
            }
        }
        Actor {
            shape: shape.clone(),
            frame: shape.bounds(),
            layers,
        }
    }

    fn layers(&self, mark: &Mark, shape: &ShapeBox) -> Vec<Layer> {
        let ops = &self.drawn.page.ops[mark.ops.clone()];
        let frame = shape.bounds();
        let id = shape.id.as_str();
        let mut parts: Vec<Part> = Vec::new();
        for effect in self.timeline.effects().filter(|e| e.shape == id) {
            let (from, to) = match effect.part {
                Part::Paragraphs(from, to) => (from, to),
                Part::Letters(..) => (0, usize::MAX),
                Part::Whole if effect.spread.is_some() => (0, usize::MAX),
                Part::Whole => continue,
                Part::Body => {
                    if !parts.contains(&Part::Body) {
                        parts.insert(0, Part::Body);
                    }
                    continue;
                }
            };
            let own = mark.paragraphs.iter().map(|own| own.paragraph);
            for n in own.filter(|n| (from..=to).contains(n)) {
                let part = Part::Paragraphs(n, n);
                if !parts.contains(&part) && parts.len() < MAX_PARTS {
                    parts.push(part);
                }
            }
        }
        // Letters that change their form or color do so apart from the shape around them.
        let mut looks = self.looks.get(id).into_iter().flatten();
        let is_text = |look: &Variant| matches!(look.color, Some((Paint::Text, _)));
        if looks.any(|look| !look.styles.is_empty() || is_text(look)) {
            for own in &mark.paragraphs {
                let part = Part::Paragraphs(own.paragraph, own.paragraph);
                if !parts.contains(&part) && parts.len() < MAX_PARTS {
                    parts.push(part);
                }
            }
        }
        let mut layers = Vec::new();
        match ops.split_last() {
            Some((text, rest)) if !parts.is_empty() && !mark.paragraphs.is_empty() => {
                let lines = |part: &Part| -> Vec<&Lines> {
                    let own = mark.paragraphs.iter();
                    own.filter(|own| *part == Part::Paragraphs(own.paragraph, own.paragraph))
                        .collect()
                };
                let ranges = |part: &Part| -> Vec<Range<usize>> {
                    lines(part).iter().map(|own| own.ops.clone()).collect()
                };
                let taken: Vec<Range<usize>> = parts.iter().flat_map(ranges).collect();
                let mut own = rest.to_vec();
                own.extend(paragraphs_of(text, &taken, false));
                layers.extend(self.layer(id, &own, Some(Part::Body), Some(frame)));
                for part in parts.iter().filter(|part| **part != Part::Body) {
                    let own = paragraphs_of(text, &ranges(part), true);
                    let own = own.and_then(|own| self.layer(id, &[own], Some(*part), None));
                    layers.extend(own.map(|mut layer| {
                        layer.bits = self.bits(id, text, &lines(part));
                        if !layer.bits.is_empty() {
                            layer.page.ops.clear();
                            layer.looks.clear();
                        }
                        layer
                    }));
                }
            }
            _ => layers.extend(self.layer(id, ops, None, Some(frame))),
        }
        layers
    }
}

impl Deck {
    /// Draws a slide again for every form that letters take on.
    fn restyled(
        &self,
        part: &str,
        number: usize,
        looks: &HashMap<String, Vec<Variant>>,
    ) -> Vec<(Vec<Style>, DrawnSlide)> {
        let mut all: Vec<&Vec<Style>> = Vec::new();
        for look in looks.values().flatten() {
            if !look.styles.is_empty() && !all.contains(&&look.styles) && all.len() < MAX_STYLES {
                all.push(&look.styles);
            }
        }
        let drawn = all.into_iter().filter_map(|styles| {
            let mut deck = self.clone();
            let mut slide = XmlDoc::clone(&*deck.package.xml(part).ok()?);
            slide.root.walk_mut(&mut |e| {
                let id = e.path(&["nvSpPr", "cNvPr"]).and_then(|p| p.attr("id"));
                let own = id.and_then(|id| looks.get(id));
                if own.is_some_and(|own| own.iter().any(|look| look.styles == *styles)) {
                    styles.iter().for_each(|style| style.write(e));
                }
            });
            deck.package.put_xml(part, slide);
            let drawn = deck.draw(part, number, DrawOptions::default());
            Some((styles.clone(), drawn.ok()?))
        });
        drawn.collect()
    }

    /// Takes a slide apart for a show. `is_split` draws every shape by itself, for a morph.
    pub fn stage(&self, part: &str, number: usize, is_split: bool) -> Result<Stage, String> {
        let Motion {
            timeline: own,
            inherited,
            transition,
            media,
        } = self.motion(part)?;
        let timeline = inherited.then(own.clone());
        let drawn = self.draw(part, number, DrawOptions::default())?;
        let (width, height) = self.size();
        let looks = variants_of(&timeline);
        let restyled = self.restyled(part, number, &looks);
        let texts = spots(&self.chain(part)?.slide.root, &timeline);
        let cutter = Cutter {
            drawn: &drawn,
            timeline: &timeline,
            styles: &[],
            looks: &looks,
            reach: Rect::new(-width, -height, width * 3.0, height * 3.0),
            texts: &texts,
            room: std::cell::Cell::new(MAX_BITS),
        };
        let is_outer = |id: &str| drawn.outer.iter().any(|shape| shape.id == id);
        let moves = |id: &str| {
            is_split && !is_outer(id)
                || timeline.effects().any(|e| e.shape == id)
                || timeline.triggers.iter().any(|t| t.cause.is_click_on(id))
                || media.iter().any(|m| m.shape == id)
        };
        let texts = if is_split {
            all_texts(&self.chain(part)?.slide.root, |_| true)
        } else {
            HashMap::new()
        };
        let mut sources = Vec::new();
        let mut pieces = Vec::new();
        let mut actors = 0;
        let mut from = 0;
        let slide_area = Rect::new(0.0, 0.0, width, height);
        let still = |ops: &[Op], is_first: bool| {
            let rect = if is_first {
                Some(slide_area)
            } else {
                bounds(ops).and_then(|b| overlap(b, slide_area))
            };
            rect.map(|rect| {
                let background = if is_first {
                    drawn.page.background
                } else {
                    CLEAR
                };
                let page = cut(ops, rect, background);
                Piece::Still(Layer {
                    part: None,
                    rect,
                    frame: rect,
                    page,
                    looks: Vec::new(),
                    bits: Vec::new(),
                })
            })
        };
        for mark in &drawn.marks {
            let mut shapes = drawn.shapes.iter().chain(&drawn.outer);
            let shape = shapes.find(|s| s.id == mark.shape);
            let Some(shape) = shape.filter(|s| actors < MAX_ACTORS && moves(&s.id)) else {
                continue;
            };
            pieces.extend(still(
                &drawn.page.ops[from..mark.ops.start],
                pieces.is_empty(),
            ));
            pieces.push(Piece::Moves(cutter.actor(mark, shape, &restyled)));
            if is_split {
                let mut body = drawn.page.ops[mark.ops.clone()].to_vec();
                let text = body.pop_if(|_| !mark.paragraphs.is_empty());
                sources.push(Source {
                    body,
                    text,
                    lines: mark.paragraphs.clone(),
                    spots: texts.get(&mark.shape).cloned().unwrap_or_default(),
                });
            }
            from = mark.ops.end;
            actors += 1;
        }
        pieces.extend(still(&drawn.page.ops[from..], pieces.is_empty()));
        Ok(Stage {
            width,
            height,
            pieces,
            shapes: drawn.shapes,
            timeline,
            own,
            transition,
            media,
            sources,
        })
    }
}
