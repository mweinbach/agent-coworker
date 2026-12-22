//! Draws shapes, text boxes, and lines.

use super::grid::rgb;
use crate::render::fonts::FontBook;
use crate::render::text::{Align, ParagraphOptions, TextRun, TextStyle, layout_paragraph};
use crate::render::{Color, Fill, Op, Path, PathBuilder, Rect, Stroke, Transform};
use crate::sheets::model::{DrawingSetup, HAlign, Shape};
use crate::slides::geometry::{Outline, Shade, preset};

/// Space around the text of a shape: across and down.
const PAD: (f32, f32) = (7.2, 3.6);
/// The size of text that the file gives no size for.
const TEXT_SIZE: f32 = 11.0;

fn rectangle(rect: Rect) -> Option<Path> {
    let mut path = PathBuilder::new();
    path.push_rect(tiny_skia::Rect::from_xywh(0.0, 0.0, rect.w, rect.h)?);
    path.finish()
}

/// On and off lengths of a dashed line, in points.
fn dashes(name: &str, width: f32) -> Vec<f32> {
    let lengths: &[f32] = match name {
        "dot" | "sysDot" => &[1.0, 1.0],
        "sysDash" => &[3.0, 1.0],
        "dash" => &[4.0, 3.0],
        "lgDash" => &[8.0, 3.0],
        "dashDot" | "sysDashDot" => &[4.0, 3.0, 1.0, 3.0],
        "lgDashDot" => &[8.0, 3.0, 1.0, 3.0],
        "lgDashDotDot" | "sysDashDotDot" => &[8.0, 3.0, 1.0, 3.0, 1.0, 3.0],
        _ => &[],
    };
    lengths.iter().map(|l| l * width.max(0.25)).collect()
}

/// The fill of a part of the outline that is lighter or darker than the rest.
fn shaded(color: Color, shade: Shade) -> Option<Color> {
    let mix = |to: f32, share: f32| {
        let part = |v: u8| (f32::from(v) + (to - f32::from(v)) * share).round() as u8;
        Color {
            r: part(color.r),
            g: part(color.g),
            b: part(color.b),
            ..color
        }
    };
    match shade {
        Shade::Normal => Some(color),
        Shade::None => None,
        Shade::Lighten => Some(mix(255.0, 0.4)),
        Shade::LightenLess => Some(mix(255.0, 0.2)),
        Shade::Darken => Some(mix(0.0, 0.4)),
        Shade::DarkenLess => Some(mix(0.0, 0.2)),
    }
}

/// The tip of an arrow at a point, for a line that comes from another one.
fn arrow(at: (f32, f32), from: (f32, f32), width: f32) -> Option<Path> {
    let (dx, dy) = (at.0 - from.0, at.1 - from.1);
    let length = dx.hypot(dy);
    if length <= 0.0 {
        return None;
    }
    let (dx, dy) = (dx / length, dy / length);
    let size = 3.0 * width.max(1.5);
    let back = (at.0 - dx * size, at.1 - dy * size);
    let half = size / 2.0;
    let mut path = PathBuilder::new();
    path.move_to(at.0, at.1);
    path.line_to(back.0 - dy * half, back.1 + dx * half);
    path.line_to(back.0 + dy * half, back.1 - dx * half);
    path.close();
    path.finish()
}

/// The steps that draw a shape with its frame at `rect`.
pub fn draw(shape: &Shape, setup: &DrawingSetup, rect: Rect, font: &str) -> Vec<Op> {
    let mut ops = Vec::new();
    let known = preset(&shape.outline, &shape.handles, rect.w, rect.h);
    let text_area = known.as_ref().and_then(|g| g.text);
    let outlines = known.map(|g| g.outlines).unwrap_or_else(|| {
        let plain = |path| Outline {
            path,
            shade: Shade::Normal,
            stroke: true,
        };
        rectangle(rect).map(plain).into_iter().collect()
    });
    let mut fill = shape.fill.map(rgb);
    if let Some(color) = &mut fill {
        color.a = ((1.0 - shape.transparency) * 255.0).round() as u8;
    }
    let stroke = shape.line.map(|color| Stroke {
        dash: dashes(shape.dash.as_deref().unwrap_or_default(), shape.weight),
        ..Stroke::solid(rgb(color), shape.weight.max(0.25))
    });
    for outline in outlines {
        ops.push(Op::Path {
            path: outline.path,
            fill: fill.and_then(|c| shaded(c, outline.shade)).map(Fill::Solid),
            even_odd: false,
            stroke: stroke.clone().filter(|_| outline.stroke),
        });
    }
    if let (true, Some(color)) = (shape.is_line, shape.line) {
        let (start, end) = ((0.0, 0.0), (rect.w, rect.h));
        for (is_on, at, from) in [(shape.arrows[0], start, end), (shape.arrows[1], end, start)] {
            let tip = arrow(at, from, shape.weight).filter(|_| is_on);
            ops.extend(tip.map(|path| Op::Path {
                path,
                fill: Some(Fill::Solid(rgb(color))),
                even_odd: false,
                stroke: None,
            }));
        }
    }
    // Text is not mirrored together with its shape.
    let (middle_x, middle_y) = (rect.w / 2.0, rect.h / 2.0);
    if setup.flips != [false; 2] {
        let sign = |is_flipped: bool| if is_flipped { -1.0 } else { 1.0 };
        let [across, down] = setup.flips.map(sign);
        let transform = Transform::from_translate(middle_x, middle_y)
            .pre_scale(across, down)
            .pre_translate(-middle_x, -middle_y);
        ops = vec![group(transform, None, ops)];
    }
    let whole = Rect::new(0.0, 0.0, rect.w, rect.h);
    ops.extend(text(shape, text_area.unwrap_or(whole), font));
    let turned = Transform::from_translate(rect.x, rect.y);
    let turned = match setup.rotation {
        0.0 => turned,
        degrees => turned.pre_concat(Transform::from_rotate_at(degrees, middle_x, middle_y)),
    };
    vec![group(turned, None, ops)]
}

fn group(transform: Transform, clip: Option<Path>, ops: Vec<Op>) -> Op {
    Op::Group {
        transform,
        clip,
        opacity: 1.0,
        ops,
    }
}

fn text(shape: &Shape, area: Rect, font: &str) -> Option<Op> {
    if shape.text.trim().is_empty() {
        return None;
    }
    let style = TextStyle {
        family: shape.font.as_deref().unwrap_or(font).to_owned(),
        size: shape.size.unwrap_or(TEXT_SIZE),
        bold: shape.bold,
        italic: shape.italic,
        underline: shape.underline,
        color: shape.color.map_or(Color::BLACK, rgb),
        ..TextStyle::default()
    };
    let options = ParagraphOptions {
        width: (area.w - 2.0 * PAD.0).max(1.0),
        align: match shape.align {
            HAlign::Center => Align::Center,
            HAlign::Right => Align::Right,
            HAlign::Justify => Align::Justify,
            _ => Align::Left,
        },
        ..ParagraphOptions::default()
    };
    let runs = [TextRun::new(shape.text.as_str(), style)];
    let layout = layout_paragraph(FontBook::shared(), &runs, &options);
    let free = area.h - 2.0 * PAD.1 - layout.height;
    let down = match (shape.is_centered, shape.is_at_bottom) {
        (true, _) => free / 2.0,
        (_, true) => free,
        _ => 0.0,
    };
    let mut ops = Vec::new();
    layout.draw(area.x + PAD.0, area.y + PAD.1 + down.max(0.0), &mut ops);
    let mut clip = PathBuilder::new();
    clip.push_rect(tiny_skia::Rect::from_xywh(area.x, area.y, area.w, area.h)?);
    Some(group(Transform::identity(), clip.finish(), ops))
}
