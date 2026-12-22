//! What a shape's words look like where they are, for editing them in place.

use std::ops::Range;

use super::paint::Ctx;
use super::text::{
    Anchor, BodyProps, Bullet, Levels, ParaProps, RunProps, Spacing, paragraph_props,
};
use super::xml::Element;
use crate::render::text::Align;
use crate::render::{Color, Rect};

/// Names the words of a shape, or of one table cell by row and column from 0.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WordsOf {
    pub shape: String,
    pub cell: Option<(usize, usize)>,
    /// Leaves the words out of the drawing, for when an editor shows them itself.
    pub hide: bool,
}

/// How characters look, with everything they inherit.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: Color,
    pub font: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParagraphLook {
    /// Bytes of the text, without the line break that ends the paragraph.
    pub range: Range<usize>,
    pub align: Align,
    /// From 1, as the tools count.
    pub level: usize,
    pub has_bullet: bool,
    pub is_numbered: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Words {
    /// Paragraphs, and lines inside them, are separated by `\n`.
    pub text: String,
    pub runs: Vec<(Range<usize>, Look)>,
    pub paragraphs: Vec<ParagraphLook>,
    /// The look of text typed into an empty shape.
    pub base: Look,
    /// The room for the words on the slide, before the shape's rotation.
    pub area: Rect,
    pub anchor: Anchor,
    /// How far the text is shrunk to fit.
    pub scale: f32,
    /// The height of a line of the first paragraph, as a share of the text size.
    pub line: f32,
}

/// A paragraph child that stands for text, and that text.
pub fn piece_text(e: &Element) -> Option<String> {
    match e.local() {
        "br" => Some("\n".into()),
        "r" | "fld" => Some(
            e.child("t")
                .map(Element::text)
                .unwrap_or_default()
                .replace('\n', " "),
        ),
        _ => None,
    }
}

fn look_of(ctx: &Ctx<'_>, run: &RunProps) -> Look {
    let style = run.style(ctx, 1.0);
    Look {
        size: run.size,
        bold: style.bold,
        italic: style.italic,
        underline: style.underline,
        strike: style.strike,
        color: style.color,
        font: style.family,
    }
}

impl Words {
    /// Reads a text body that gets `area` of the slide, insets included.
    pub fn read(
        ctx: &Ctx<'_>,
        body: Option<&Element>,
        levels: &Levels,
        props: &BodyProps,
        area: Rect,
    ) -> Self {
        let mut text = String::new();
        let mut runs: Vec<(Range<usize>, Look)> = Vec::new();
        let mut paragraphs = Vec::new();
        let mut base = None;
        let mut line = None;
        let mut add = |text: &str, from: usize, props: &ParaProps, level: usize| {
            paragraphs.push(ParagraphLook {
                range: from..text.len(),
                align: props.align,
                level,
                has_bullet: props.bullet != Bullet::None,
                is_numbered: matches!(props.bullet, Bullet::Auto { .. }),
            });
        };
        for (i, p) in body.into_iter().flat_map(|b| b.named("p")).enumerate() {
            if i > 0 {
                text.push('\n');
            }
            let from = text.len();
            let props = paragraph_props(ctx, levels, p);
            line.get_or_insert(match props.line {
                Spacing::Percent(share) => share * 1.2,
                Spacing::Points(points) => points / props.run.size.max(1.0),
            });
            for e in p.elements() {
                let Some(piece) = piece_text(e) else { continue };
                let start = text.len();
                text.push_str(&piece);
                let mut run = props.run.clone();
                if let Some(own) = e.child("rPr") {
                    run.apply(ctx, own);
                }
                let look = look_of(ctx, &run);
                match runs.last_mut() {
                    Some((range, last)) if *last == look && range.end == start => {
                        range.end = text.len();
                    }
                    _ => runs.push((start..text.len(), look)),
                }
            }
            base.get_or_insert_with(|| {
                let mut run = props.run.clone();
                if let Some(end) = p.child("endParaRPr") {
                    run.apply(ctx, end);
                }
                look_of(ctx, &run)
            });
            let level = p
                .child("pPr")
                .and_then(|e| e.num("lvl"))
                .map_or(0, |l| l.clamp(0.0, 8.0) as usize);
            add(&text, from, &props, level + 1);
        }
        if paragraphs.is_empty() {
            // Text added to a plain shape starts out centered.
            paragraphs.push(ParagraphLook {
                range: 0..0,
                align: Align::Center,
                level: 1,
                has_bullet: false,
                is_numbered: false,
            });
        }
        Self {
            text,
            runs,
            paragraphs,
            base: base.unwrap_or_else(|| look_of(ctx, &levels.0[0].run)),
            area: Rect::new(
                area.x + props.left,
                area.y + props.top,
                (area.w - props.left - props.right).max(1.0),
                (area.h - props.top - props.bottom).max(1.0),
            ),
            anchor: if body.is_some() {
                props.anchor
            } else {
                Anchor::Middle
            },
            scale: props.font_scale,
            line: line.unwrap_or(1.2).clamp(0.8, 4.0),
        }
    }

    /// The look of the first character in `range`, or before a caret.
    pub fn look_at(&self, range: Range<usize>) -> &Look {
        let caret = range.is_empty();
        self.runs
            .iter()
            .find(|(own, _)| {
                if caret {
                    own.start < range.start.max(1) && range.start <= own.end
                } else {
                    own.contains(&range.start)
                }
            })
            .or(self.runs.first())
            .map_or(&self.base, |(_, look)| look)
    }
}
