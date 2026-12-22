//! Finds layout mistakes on a slide: text that does not fit, shapes over each other, and text that
//! is hard to read.

use serde_json::{Value, json};

use super::draw::{DrawnSlide, ShapeBox};
use super::theme::{contrast, mix};
use crate::render::{Color, Rect};

/// Findings reported for one slide.
const MAX_ISSUES: usize = 40;
/// Text below this size cannot be read in a room.
const SMALL_TEXT: f32 = 10.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    /// text_overflow, off_slide, overlap, low_contrast, small_text, or empty_placeholder.
    pub kind: &'static str,
    pub shapes: Vec<String>,
    pub message: String,
}

impl Issue {
    pub fn to_json(&self) -> Value {
        json!({ "kind": self.kind, "shapes": self.shapes, "message": self.message })
    }
}

fn common(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (right, bottom) = ((a.x + a.w).min(b.x + b.w), (a.y + a.h).min(b.y + b.h));
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
}

fn holds(outer: Rect, inner: Rect) -> bool {
    const SLACK: f32 = 2.0;
    inner.x >= outer.x - SLACK
        && inner.y >= outer.y - SLACK
        && inner.x + inner.w <= outer.x + outer.w + SLACK
        && inner.y + inner.h <= outer.y + outer.h + SLACK
}

fn has_text(shape: &ShapeBox) -> bool {
    shape.text.as_ref().is_some_and(|t| !t.is_empty)
}

/// The part of a shape that must stay clear of others: its words, or all of it.
fn content(shape: &ShapeBox) -> Option<Rect> {
    match shape.kind {
        "picture" | "table" | "chart" | "diagram" | "object" => Some(shape.bounds()),
        "text" | "shape" if has_text(shape) => {
            let visible = shape.fill.is_some() || shape.has_line;
            let turned = shape.rotation % 180.0 != 0.0;
            if visible || turned {
                return Some(shape.bounds());
            }
            shape.text.as_ref().map(|t| t.area)
        }
        _ => None,
    }
}

fn label(shape: &ShapeBox) -> String {
    if shape.name.is_empty() {
        format!("{} {}", shape.kind, shape.id)
    } else {
        format!("'{}' ({})", shape.name, shape.id)
    }
}

/// What is behind a shape's text: its own fill, or the topmost filled shape below it. `None` when a
/// picture or a chart is there, whose colors vary.
fn behind(drawn: &DrawnSlide, index: usize) -> Option<Color> {
    let own = &drawn.shapes[index];
    let area = own.text.as_ref()?.area;
    let mut over: Option<Color> = own.fill;
    if over.is_none_or(|c| c.a < 255) {
        for shape in drawn.shapes[..index].iter().rev() {
            if common(shape.bounds(), area).w <= 0.0 || common(shape.bounds(), area).h <= 0.0 {
                continue;
            }
            if matches!(
                shape.kind,
                "picture" | "chart" | "diagram" | "object" | "table"
            ) {
                return None;
            }
            if let Some(fill) = shape.fill
                && holds(shape.bounds(), area)
            {
                over = Some(match over {
                    Some(top) => blend(fill, top),
                    None => fill,
                });
                if over.is_some_and(|c| c.a == 255) {
                    break;
                }
            }
        }
    }
    Some(match over {
        Some(top) => blend(drawn.background, top),
        None => drawn.background,
    })
}

fn blend(under: Color, over: Color) -> Color {
    let mut out = mix(under, over, f32::from(over.a) / 255.0);
    out.a = under.a.max(over.a);
    out
}

pub fn check(drawn: &DrawnSlide) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut add = |kind, shapes: Vec<&ShapeBox>, message: String| {
        if out.len() < MAX_ISSUES {
            out.push(Issue {
                kind,
                shapes: shapes.iter().map(|s| s.id.clone()).collect(),
                message,
            });
        }
    };
    let page = Rect::new(0.0, 0.0, drawn.page.width, drawn.page.height);
    for (index, shape) in drawn.shapes.iter().enumerate() {
        let name = label(shape);
        if let Some(text) = &shape.text {
            if text.is_empty {
                if shape.placeholder.is_some() && shape.kind != "picture" {
                    add(
                        "empty_placeholder",
                        vec![shape],
                        format!("{name} is an empty placeholder. Fill it or delete it."),
                    );
                }
            } else if shape.kind != "table" {
                let over = text.height - text.room;
                if over > 1.5 {
                    add(
                        "text_overflow",
                        vec![shape],
                        format!(
                            "The text of {name} is {over:.0} pt taller than its box ({:.0} of {:.0} pt). Shorten it, use a smaller size, or make the box taller.",
                            text.height, text.room
                        ),
                    );
                } else if text.width > text.width_room + 1.5 && text.width_room > 0.0 {
                    add(
                        "text_overflow",
                        vec![shape],
                        format!(
                            "A word or line of {name} is {:.0} pt wider than its box.",
                            text.width - text.width_room
                        ),
                    );
                }
            }
            if !text.is_empty && text.smallest > 0.0 && text.smallest < SMALL_TEXT - 0.05 {
                add(
                    "small_text",
                    vec![shape],
                    format!(
                        "{name} has {:.1} pt text, which is hard to read.",
                        text.smallest
                    ),
                );
            }
            if !text.is_empty
                && shape.kind != "table"
                && let (Some(color), Some(back)) = (text.color, behind(drawn, index))
            {
                let ratio = contrast(blend(back, color), back);
                let needed = if text.smallest >= 18.0 { 3.0 } else { 4.5 };
                if ratio < needed * 0.95 {
                    add(
                        "low_contrast",
                        vec![shape],
                        format!(
                            "The text of {name} is hard to read on its background (contrast {ratio:.1}, needs {needed})."
                        ),
                    );
                }
            }
        }
        let bounds = shape.bounds();
        let visible = has_text(shape) || !matches!(shape.kind, "text" | "group");
        if visible && shape.parent.is_none() && !holds(page, bounds) {
            let inside = common(page, bounds);
            // Decoration may run off the edge on purpose. Content may not.
            if content(shape).is_some_and(|c| !holds(page, c)) || inside.w * inside.h <= 0.0 {
                add(
                    "off_slide",
                    vec![shape],
                    format!("{name} is partly or fully outside the slide."),
                );
            }
        }
    }
    let solid: Vec<(&ShapeBox, Rect)> = drawn
        .shapes
        .iter()
        .filter_map(|s| Some((s, content(s)?)))
        .collect();
    for (i, (below, a)) in solid.iter().enumerate() {
        for (above, b) in &solid[i + 1..] {
            // Shapes grouped together were arranged on purpose.
            if above.parent.is_some() && above.parent == below.parent {
                continue;
            }
            let shared = common(*a, *b);
            let least = (a.w * a.h).min(b.w * b.h).max(1.0);
            if shared.w < 3.0 || shared.h < 3.0 || shared.w * shared.h < least * 0.02 {
                continue;
            }
            // Words on a picture or a card without words are a design, not a mistake.
            let below_plain = matches!(below.kind, "picture" | "shape") && !has_text(below);
            if below_plain && holds(*a, *b) {
                continue;
            }
            add(
                "overlap",
                vec![below, above],
                format!(
                    "{} covers part of {} ({:.0} by {:.0} pt).",
                    label(above),
                    label(below),
                    shared.w,
                    shared.h
                ),
            );
        }
    }
    out
}
