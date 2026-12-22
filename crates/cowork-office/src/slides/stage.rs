//! A slide taken apart for a show. What moves is drawn by itself, so that a show only has to move
//! finished pictures.

use std::ops::Range;

use super::Deck;
use super::draw::{DrawOptions, DrawnSlide, ShapeBox};
use super::motion::{Media, Motion, Paint, Part, Playing, Timeline, Transition, colors_of};
use crate::render::{Color, Fill, Op, Page, Rect, Transform, bounds, overlap};

/// Shapes that move by themselves. The others of a slide with more stay still.
const MAX_ACTORS: usize = 150;
/// Paragraphs of one shape that move by themselves.
const MAX_PARTS: usize = 100;
const CLEAR: Color = Color {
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
    pub paragraphs: Vec<(usize, Range<usize>)>,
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
    /// The same in the colors that it changes to.
    pub colors: Vec<(Paint, Color, Page)>,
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
    pub transition: Option<Transition>,
    pub media: Vec<Media>,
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
        let is_seen = |shape: &str, layer: &Layer| {
            let part = layer.part.unwrap_or(Part::Whole);
            let mut parts = [Part::Whole, part].into_iter();
            parts.all(|part| {
                let pose = start.pose(&self.timeline, (shape, part), layer.frame, 0.0);
                pose.is_visible && pose.opacity > 0.0
            })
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
                Piece::Still(layer) => vec![layer],
                Piece::Moves(actor) => {
                    let own = actor.layers.iter();
                    own.filter(|l| is_seen(&actor.shape.id, l)).collect()
                }
            };
            page.ops.extend(layers.into_iter().map(|layer| Op::Group {
                transform: Transform::from_translate(layer.rect.x, layer.rect.y),
                clip: None,
                opacity: 1.0,
                ops: layer.page.ops.clone(),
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
fn cut(ops: &[Op], rect: Rect, background: Color) -> Page {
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
fn repaint(ops: &mut [Op], paint: Paint, to: Color) {
    for op in ops {
        match op {
            Op::Path { fill, stroke, .. } => {
                if paint != Paint::Line && fill.is_some() {
                    *fill = Some(Fill::Solid(to));
                }
                if paint != Paint::Fill
                    && let Some(stroke) = stroke
                {
                    stroke.color = to;
                }
            }
            Op::Glyphs(run) => run.color = to,
            Op::Group { ops, .. } => repaint(ops, paint, to),
            _ => {}
        }
    }
}

/// The drawing steps of a shape's text that belong to some paragraphs, or all but those.
fn paragraphs_of(text: &Op, ranges: &[Range<usize>], keeps: bool) -> Option<Op> {
    let mut out = text.clone();
    // One group is for the shape's place, and the one in it for the direction of the text.
    let Op::Group { ops: placed, .. } = &mut out else {
        return None;
    };
    let [Op::Group { ops, .. }] = placed.as_mut_slice() else {
        return None;
    };
    let mut at = 0;
    ops.retain(|_| {
        let is_in = ranges.iter().any(|range| range.contains(&at));
        at += 1;
        is_in == keeps
    });
    (!ops.is_empty()).then_some(out)
}

struct Cutter<'a> {
    drawn: &'a DrawnSlide,
    timeline: &'a Timeline,
    colors: std::collections::HashMap<String, Vec<(Paint, Color)>>,
    /// Shapes may be drawn a slide's width and height outside of it.
    reach: Rect,
}

impl Cutter<'_> {
    fn layer(
        &self,
        shape: &str,
        ops: &[Op],
        part: Option<Part>,
        frame: Option<Rect>,
    ) -> Option<Layer> {
        let own = bounds(ops)?;
        let rect = overlap(
            Rect::new(own.x - 1.0, own.y - 1.0, own.w + 2.0, own.h + 2.0),
            self.reach,
        )?;
        let colors = self.colors.get(shape).into_iter().flatten();
        let is_text = matches!(part, Some(Part::Paragraphs(..)));
        let colors = colors.filter(|(paint, _)| match part {
            Some(_) => is_text == (*paint == Paint::Text),
            None => true,
        });
        let colors = colors.map(|(paint, color)| {
            let mut ops = ops.to_vec();
            match (part, ops.split_last_mut()) {
                (None, Some((text, rest))) if self.has_text(shape) => {
                    if *paint == Paint::Text {
                        repaint(std::slice::from_mut(text), *paint, *color);
                    } else {
                        repaint(rest, *paint, *color);
                    }
                }
                _ => repaint(&mut ops, *paint, *color),
            }
            (*paint, *color, cut(&ops, rect, CLEAR))
        });
        Some(Layer {
            part,
            rect,
            frame: frame.unwrap_or(own),
            page: cut(ops, rect, CLEAR),
            colors: colors.collect(),
        })
    }

    fn has_text(&self, shape: &str) -> bool {
        let mut marks = self.drawn.marks.iter();
        marks.any(|mark| mark.shape == shape && !mark.paragraphs.is_empty())
    }

    fn actor(&self, mark: &Mark, shape: &ShapeBox) -> Option<Actor> {
        let ops = &self.drawn.page.ops[mark.ops.clone()];
        let frame = shape.bounds();
        let id = shape.id.as_str();
        let mut parts: Vec<Part> = Vec::new();
        for effect in self.timeline.effects().filter(|e| e.shape == id) {
            match effect.part {
                Part::Paragraphs(from, to) => {
                    let own = mark.paragraphs.iter().map(|(n, _)| *n);
                    for n in own.filter(|n| (from..=to).contains(n)) {
                        let part = Part::Paragraphs(n, n);
                        if !parts.contains(&part) && parts.len() < MAX_PARTS {
                            parts.push(part);
                        }
                    }
                }
                Part::Body if !parts.contains(&Part::Body) => parts.insert(0, Part::Body),
                _ => {}
            }
        }
        let mut layers = Vec::new();
        match ops.split_last() {
            Some((text, rest)) if !parts.is_empty() && !mark.paragraphs.is_empty() => {
                let ranges = |part: &Part| -> Vec<Range<usize>> {
                    let own = mark
                        .paragraphs
                        .iter()
                        .filter(|(n, _)| *part == Part::Paragraphs(*n, *n));
                    own.map(|(_, range)| range.clone()).collect()
                };
                let taken: Vec<Range<usize>> = parts.iter().flat_map(ranges).collect();
                let mut own = rest.to_vec();
                own.extend(paragraphs_of(text, &taken, false));
                layers.extend(self.layer(id, &own, Some(Part::Body), Some(frame)));
                for part in parts.iter().filter(|part| **part != Part::Body) {
                    let own = paragraphs_of(text, &ranges(part), true);
                    layers.extend(own.and_then(|own| self.layer(id, &[own], Some(*part), None)));
                }
            }
            _ => layers.extend(self.layer(id, ops, None, Some(frame))),
        }
        Some(Actor {
            shape: shape.clone(),
            frame,
            layers,
        })
    }
}

impl Deck {
    /// Takes a slide apart for a show. `is_split` draws every shape by itself, for a morph.
    pub fn stage(&self, part: &str, number: usize, is_split: bool) -> Result<Stage, String> {
        let Motion {
            timeline,
            transition,
            media,
        } = self.motion(part)?;
        let drawn = self.draw(part, number, DrawOptions::default())?;
        let (width, height) = self.size();
        let cutter = Cutter {
            drawn: &drawn,
            timeline: &timeline,
            colors: colors_of(&timeline),
            reach: Rect::new(-width, -height, width * 3.0, height * 3.0),
        };
        let moves = |id: &str| {
            is_split
                || timeline.effects().any(|e| e.shape == id)
                || timeline.triggers.iter().any(|t| t.cause.is_click_on(id))
                || media.iter().any(|m| m.shape == id)
        };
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
                    colors: Vec::new(),
                })
            })
        };
        for mark in &drawn.marks {
            let shape = drawn.shapes.iter().find(|s| s.id == mark.shape);
            let Some(shape) = shape.filter(|s| actors < MAX_ACTORS && moves(&s.id)) else {
                continue;
            };
            if let Some(actor) = cutter.actor(mark, shape) {
                pieces.extend(still(
                    &drawn.page.ops[from..mark.ops.start],
                    pieces.is_empty(),
                ));
                pieces.push(Piece::Moves(actor));
                from = mark.ops.end;
                actors += 1;
            }
        }
        pieces.extend(still(&drawn.page.ops[from..], pieces.is_empty()));
        Ok(Stage {
            width,
            height,
            pieces,
            shapes: drawn.shapes,
            timeline,
            transition,
            media,
        })
    }
}
