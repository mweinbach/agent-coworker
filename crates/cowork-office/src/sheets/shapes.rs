//! Reads shapes, text boxes, and lines, and what every drawing can have.

use super::model::{DrawingKind, DrawingSetup, HAlign, Placement, Shape};
use super::package::Relationship;
use super::styles::Palette;
use super::xml::Element;

const EMU_PER_POINT: f64 = 12_700.0;
/// Units of a degree.
const TURN: f64 = 60_000.0;
const MAX_HANDLES: usize = 64;
const MAX_TEXT: usize = 32_767;

fn color_of(e: &Element, palette: &Palette) -> Option<[u8; 3]> {
    e.child("solidFill").and_then(|f| palette.drawing_color(f))
}

/// A shape, or a line that connects others.
pub fn read_shape(e: &Element, palette: &Palette) -> DrawingKind {
    let properties = e.child("spPr");
    let style = |name: &str| {
        e.child("style")?
            .child(name)
            .and_then(|s| palette.drawing_color(s))
    };
    let none = |e: &Element| e.child("noFill").is_some();
    let line = properties.and_then(|p| p.child("ln"));
    let geometry = properties.and_then(|p| p.child("prstGeom"));
    let outline = geometry.and_then(|g| g.attr("prst")).unwrap_or_default();
    let is_line = e.local() == "cxnSp" || outline == "line";
    let mut shape = Shape {
        is_text_box: e
            .path(&["nvSpPr", "cNvSpPr"])
            .is_some_and(|p| p.flag("txBox", false)),
        is_line,
        fill: match properties {
            _ if is_line => None,
            Some(p) if none(p) => None,
            Some(p) => color_of(p, palette).or_else(|| style("fillRef")),
            None => None,
        },
        line: match line {
            Some(l) if none(l) => None,
            Some(l) => color_of(l, palette).or_else(|| style("lnRef")),
            None => style("lnRef"),
        },
        weight: line
            .and_then(|l| l.number("w"))
            .map_or(1.0, |w| (w / EMU_PER_POINT).clamp(0.0, 200.0) as f32),
        dash: line
            .and_then(|l| l.child_val("prstDash"))
            .filter(|d| d != "solid"),
        arrows: ["headEnd", "tailEnd"].map(|name| {
            let end = line.and_then(|l| l.child(name)?.attr("type"));
            end.is_some_and(|kind| kind != "none")
        }),
        ..Shape::default()
    };
    if let Some(alpha) = properties
        .and_then(|p| p.child("solidFill"))
        .and_then(|f| f.elements().next())
        .and_then(|c| c.child("alpha")?.number("val"))
    {
        shape.transparency = (1.0 - alpha / 100_000.0).clamp(0.0, 1.0) as f32;
    }
    let handles = geometry.and_then(|g| g.child("avLst")).into_iter();
    for guide in handles.flat_map(|l| l.all("gd")).take(MAX_HANDLES) {
        let value = guide.attr("fmla");
        let value = value.and_then(|f| f.strip_prefix("val ")?.trim().parse::<f64>().ok());
        if let (Some(name), Some(value)) = (guide.attr("name"), value) {
            shape.handles.push((name, value));
        }
    }
    shape.outline = outline;
    if let Some(body) = e.child("txBody") {
        read_text(body, palette, &mut shape);
    }
    shape.color = shape.color.or_else(|| style("fontRef"));
    DrawingKind::Shape(Box::new(shape))
}

fn read_text(body: &Element, palette: &Palette, shape: &mut Shape) {
    let anchor = body.child("bodyPr").and_then(|b| b.attr("anchor"));
    shape.is_centered = anchor.as_deref() == Some("ctr");
    shape.is_at_bottom = anchor.as_deref() == Some("b");
    let mut is_first = true;
    for (index, paragraph) in body.all("p").enumerate() {
        if index > 0 {
            shape.text.push('\n');
        }
        if index == 0 {
            let align = paragraph.child("pPr").and_then(|p| p.attr("algn"));
            shape.align = match align.as_deref() {
                Some("ctr") => HAlign::Center,
                Some("r") => HAlign::Right,
                Some("just") => HAlign::Justify,
                _ => HAlign::Left,
            };
        }
        for run in paragraph.elements() {
            match run.local() {
                "br" => shape.text.push('\n'),
                "r" | "fld" => {
                    let text = run.child("t").map(Element::text);
                    shape.text.push_str(&text.unwrap_or_default());
                    // The first letters stand for the looks of all.
                    if let Some(look) = run.child("rPr").filter(|_| is_first) {
                        shape.bold = look.flag("b", false);
                        shape.italic = look.flag("i", false);
                        shape.underline = look.attr("u").is_some_and(|u| u != "none");
                        shape.size = look
                            .number("sz")
                            .map(|s| (s / 100.0).clamp(1.0, 400.0) as f32);
                        shape.color = color_of(look, palette);
                        shape.font = (look.child("latin"))
                            .and_then(|f| f.attr("typeface"))
                            .filter(|f| !f.starts_with('+'));
                    }
                    is_first = false;
                }
                _ => {}
            }
        }
        if shape.text.len() > MAX_TEXT {
            break;
        }
    }
}

/// What a drawing has besides its content.
pub fn read_setup(anchor: &Element, content: &Element, links: &[Relationship]) -> DrawingSetup {
    let properties = content.elements().find_map(|e| e.child("cNvPr"));
    let frame = content
        .child("spPr")
        .or_else(|| content.child("grpSpPr"))
        .and_then(|p| p.child("xfrm"));
    let mut keeps_ratio = false;
    for own in content.elements().flat_map(Element::elements) {
        let locks = own.elements().find(|e| e.local().ends_with("Locks"));
        keeps_ratio |= locks.is_some_and(|l| l.flag("noChangeAspect", false));
    }
    let placement = match (anchor.local(), anchor.attr("editAs").as_deref()) {
        ("absoluteAnchor", _) | (_, Some("absolute")) => Placement::Free,
        ("oneCellAnchor", _) | (_, Some("oneCell")) => Placement::Move,
        _ => Placement::MoveAndSize,
    };
    DrawingSetup {
        rotation: frame
            .and_then(|f| f.number("rot"))
            .map_or(0.0, |r| (r / TURN).rem_euclid(360.0) as f32),
        flips: ["flipH", "flipV"].map(|name| frame.is_some_and(|f| f.flag(name, false))),
        alt_text: properties.and_then(|p| p.attr("descr")).unwrap_or_default(),
        placement,
        keeps_ratio,
        macro_name: content.attr("macro").filter(|m| !m.trim().is_empty()),
        link: properties.and_then(|p| read_link(p, links)),
    }
}

fn read_link(properties: &Element, links: &[Relationship]) -> Option<(String, String)> {
    let click = properties.child("hlinkClick")?;
    let id = click.rel_id("id")?;
    let link = links.iter().find(|l| l.id == id)?;
    let target = match link.external {
        true => link.target.clone(),
        // A place in the workbook is written like a part of the file.
        false => format!("#{}", link.target.split_once('#')?.1),
    };
    Some((target, click.attr("tooltip").unwrap_or_default()))
}
