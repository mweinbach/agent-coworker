//! Draws a slide: background, inherited shapes, and the slide's own shapes.

use std::collections::HashMap;
use std::sync::Arc;

use super::deck::{Chain, Deck, Placeholder, non_visual, shape_tree};
use super::geometry::{Geometry, custom, preset, read_adjusts};
use super::motion::inherit::outer_id;
use super::paint::{Ctx, Line, Paint, Shared, effects_below};
use super::stage::{Lines, Mark};
use super::text::{BodyProps, Fields, Levels, TextLayout, layout_body};
use super::words::{Words, WordsOf};
use super::xml::{Element, XmlDoc};
use super::{chart, emu, table};
use crate::render::fonts::FontBook;
use crate::render::{Color, Op, Page, PathBuilder, Rect, Stroke, Transform};

const MAX_SHAPES: usize = 20_000;
const MAX_GROUP_DEPTH: usize = 24;

/// How a shape's text fits its box, in points.
#[derive(Debug, Clone, PartialEq)]
pub struct TextFit {
    pub height: f32,
    pub room: f32,
    pub width: f32,
    pub width_room: f32,
    pub lines: usize,
    pub smallest: f32,
    pub color: Option<Color>,
    pub is_empty: bool,
    /// Where the words are on the slide, before the shape's rotation.
    pub area: Rect,
}

/// A slide shape as drawn.
#[derive(Debug, Clone)]
pub struct ShapeBox {
    /// Stable within the slide: the shape's own id, with `#2` and up for repeats.
    pub id: String,
    pub name: String,
    /// `shape`, `text`, `picture`, `line`, `table`, `chart`, `diagram`, `object`, or `group`.
    pub kind: &'static str,
    pub placeholder: Option<Placeholder>,
    /// Before rotation, in slide points.
    pub rect: Rect,
    /// Degrees clockwise.
    pub rotation: f32,
    /// Mirrored left to right and top to bottom, before the rotation.
    pub flip: (bool, bool),
    /// The enclosing group's id.
    pub parent: Option<String>,
    pub fill: Option<Color>,
    pub has_line: bool,
    pub text: Option<TextFit>,
    /// Column widths and row heights of a table.
    pub grid: Option<(Vec<f32>, Vec<f32>)>,
    /// Row, column, rows, and columns of each merged cell of a table.
    pub merged: Vec<[usize; 4]>,
}

impl ShapeBox {
    /// The table cell seen at a row and column: the merged cell that covers it, or itself.
    pub fn cell_over(&self, row: usize, column: usize) -> (usize, usize) {
        let covers = |[r, c, rows, columns]: &&[usize; 4]| {
            (*r..r + rows).contains(&row) && (*c..c + columns).contains(&column)
        };
        let over = self.merged.iter().find(covers);
        over.map_or((row, column), |[r, c, ..]| (*r, *c))
    }

    /// The shape's size and place, with its turn and flips.
    pub fn frame(&self) -> Placed {
        Placed {
            rect: self.rect,
            rotation: self.rotation,
            flip: self.flip,
        }
    }

    /// Where a line starts and ends on the slide.
    pub fn ends(&self) -> [(f32, f32); 2] {
        let place = self.frame().transform();
        [(0.0, 0.0), (self.rect.w, self.rect.h)].map(|(x, y)| {
            let mut point = tiny_skia::Point::from_xy(x, y);
            place.map_point(&mut point);
            (point.x, point.y)
        })
    }

    /// Where a point of the slide ends up when it moves along with this shape to its new place.
    pub fn carry(&self, (x, y): (f32, f32), to: &Self) -> (f32, f32) {
        let mut point = tiny_skia::Point::from_xy(x, y);
        if let Some(back) = self.frame().transform().invert() {
            back.map_point(&mut point);
            let grown = |now: f32, was: f32| if was > 0.0 { now / was } else { 1.0 };
            point.x *= grown(to.rect.w, self.rect.w);
            point.y *= grown(to.rect.h, self.rect.h);
            to.frame().transform().map_point(&mut point);
        }
        (point.x, point.y)
    }

    /// The upright rectangle around the rotated shape.
    pub fn bounds(&self) -> Rect {
        around(self.rect, self.rotation)
    }

    /// Whether a slide point is on the shape, taking its rotation into account.
    pub fn contains(&self, x: f32, y: f32, slack: f32) -> bool {
        let (cx, cy) = (
            self.rect.x + self.rect.w / 2.0,
            self.rect.y + self.rect.h / 2.0,
        );
        let (s, c) = (-self.rotation).to_radians().sin_cos();
        let (dx, dy) = (x - cx, y - cy);
        let (dx, dy) = (dx * c - dy * s, dx * s + dy * c);
        dx.abs() <= self.rect.w / 2.0 + slack && dy.abs() <= self.rect.h / 2.0 + slack
    }
}

pub struct DrawnSlide {
    pub page: Page,
    pub shapes: Vec<ShapeBox>,
    pub background: Color,
    pub words: Option<Words>,
    /// Which steps of the page draw each shape that is not in a group.
    pub(super) marks: Vec<Mark>,
    /// The shapes of the layout and the master.
    pub(super) outer: Vec<ShapeBox>,
}

#[derive(Debug, Clone, Default)]
pub struct DrawOptions {
    /// Shows empty placeholders with their prompts, as an editor does.
    pub prompts: bool,
    /// Describes these words in [`DrawnSlide::words`].
    pub words: Option<WordsOf>,
}

/// Where a group's children are drawn.
#[derive(Clone)]
struct Space {
    matrix: Transform,
    scale: (f32, f32),
    rotation: f32,
    flip: (bool, bool),
    fill: Option<Paint>,
    parent: Option<String>,
    depth: usize,
}

impl Space {
    fn root() -> Self {
        Self {
            matrix: Transform::identity(),
            scale: (1.0, 1.0),
            rotation: 0.0,
            flip: (false, false),
            fill: None,
            parent: None,
            depth: 0,
        }
    }

    fn place(&self, xfrm: &Xfrm) -> Placed {
        let mut at = tiny_skia::Point::from_xy(
            xfrm.rect.x + xfrm.rect.w / 2.0,
            xfrm.rect.y + xfrm.rect.h / 2.0,
        );
        self.matrix.map_point(&mut at);
        // A shape on its side stretches along the group's other axis.
        let sideways = (xfrm.rotation.rem_euclid(180.0) - 90.0).abs() < 45.0;
        let (sx, sy) = if sideways {
            (self.scale.1, self.scale.0)
        } else {
            self.scale
        };
        let (w, h) = (xfrm.rect.w * sx, xfrm.rect.h * sy);
        let mirrored = self.flip.0 != self.flip.1;
        let own = if mirrored {
            -xfrm.rotation
        } else {
            xfrm.rotation
        };
        Placed {
            rect: Rect::new(at.x - w / 2.0, at.y - h / 2.0, w, h),
            rotation: (self.rotation + own).rem_euclid(360.0),
            flip: (self.flip.0 != xfrm.flip.0, self.flip.1 != xfrm.flip.1),
        }
    }
}

/// A shape's final place on the slide.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub rect: Rect,
    pub rotation: f32,
    pub flip: (bool, bool),
}

impl Placed {
    /// From the shape's own coordinates to the slide's.
    fn transform(&self) -> Transform {
        let (w, h) = (self.rect.w, self.rect.h);
        let sign = |flipped| if flipped { -1.0 } else { 1.0 };
        Transform::from_translate(-w / 2.0, -h / 2.0)
            .post_scale(sign(self.flip.0), sign(self.flip.1))
            .post_concat(Transform::from_rotate(self.rotation))
            .post_translate(self.rect.x + w / 2.0, self.rect.y + h / 2.0)
    }

    /// The same for text, which is never mirrored.
    fn text_transform(&self, extra: f32, upright: bool) -> Transform {
        let (w, h) = (self.rect.w, self.rect.h);
        let mut turn = if upright { 0.0 } else { self.rotation };
        if self.flip.1 {
            turn += 180.0;
        }
        Transform::from_translate(-w / 2.0, -h / 2.0)
            .post_concat(Transform::from_rotate(turn + extra))
            .post_translate(self.rect.x + w / 2.0, self.rect.y + h / 2.0)
    }
}

/// The upright rectangle around one turned by an angle in degrees.
pub(super) fn around(rect: Rect, rotation: f32) -> Rect {
    let (s, c) = rotation.to_radians().sin_cos();
    let (w, h) = (
        rect.w * c.abs() + rect.h * s.abs(),
        rect.w * s.abs() + rect.h * c.abs(),
    );
    Rect::new(
        rect.x + (rect.w - w) / 2.0,
        rect.y + (rect.h - h) / 2.0,
        w,
        h,
    )
}

/// A shape's own position, in the coordinates of the group it is in.
pub(super) struct Xfrm {
    pub rect: Rect,
    pub rotation: f32,
    pub flip: (bool, bool),
    child: Rect,
}

impl Xfrm {
    /// How much a group stretches what is in it.
    fn scale(&self) -> (f32, f32) {
        let ratio = |a: f32, b: f32| if b > 0.0 { a / b } else { 1.0 };
        (
            ratio(self.rect.w, self.child.w),
            ratio(self.rect.h, self.child.h),
        )
    }

    /// From the coordinates inside a group to those around it.
    fn matrix(&self) -> Transform {
        let (sx, sy) = self.scale();
        let sign = |flipped| if flipped { -1.0 } else { 1.0 };
        let (cx, cy) = (
            self.rect.x + self.rect.w / 2.0,
            self.rect.y + self.rect.h / 2.0,
        );
        Transform::from_translate(-self.child.x, -self.child.y)
            .post_scale(sx, sy)
            .post_translate(self.rect.x - cx, self.rect.y - cy)
            .post_scale(sign(self.flip.0), sign(self.flip.1))
            .post_concat(Transform::from_rotate(self.rotation))
            .post_translate(cx, cy)
    }

    /// Where a shape in this group is once the group is gone.
    pub fn release(&self, inner: &Self) -> Placed {
        let space = Space {
            matrix: self.matrix(),
            scale: self.scale(),
            rotation: self.rotation,
            flip: self.flip,
            ..Space::root()
        };
        space.place(inner)
    }
}

pub(super) fn read_xfrm(e: &Element) -> Option<Xfrm> {
    let pair = |name: &str, a: &str, b: &str| {
        let e = e.child(name)?;
        Some((emu(e.attr(a)?), emu(e.attr(b)?)))
    };
    let (x, y) = pair("off", "x", "y")?;
    let (w, h) = pair("ext", "cx", "cy")?;
    let (w, h) = (w.max(0.0), h.max(0.0));
    let (cx, cy) = pair("chOff", "x", "y").unwrap_or((x, y));
    let (cw, ch) = pair("chExt", "cx", "cy").unwrap_or((w, h));
    Some(Xfrm {
        rect: Rect::new(x, y, w, h),
        rotation: e.num("rot").unwrap_or(0.0) / 60_000.0,
        flip: (
            e.flag("flipH").unwrap_or(false),
            e.flag("flipV").unwrap_or(false),
        ),
        child: Rect::new(cx, cy, cw, ch),
    })
}

struct Painter<'a> {
    chain: &'a Chain,
    options: DrawOptions,
    number: usize,
    shapes: Vec<ShapeBox>,
    ids: HashMap<String, usize>,
    /// Only the slide's own shapes are reported.
    record: bool,
    background: Paint,
    size: (f32, f32),
    count: usize,
    words: Option<Words>,
    marks: Vec<Mark>,
    /// The layout (1) or master (2) that is drawn now, and its shapes.
    layer: usize,
    outer: Vec<ShapeBox>,
    /// The paragraphs of the text that was drawn last.
    paragraphs: Vec<Lines>,
}

/// Draws one slide. `number` is the slide number shown in footers.
pub fn draw_slide(
    deck: &Deck,
    chain: &Chain,
    shared: &Shared,
    number: usize,
    options: DrawOptions,
) -> DrawnSlide {
    let (width, height) = deck.size();
    let mut page = Page::new(width, height);
    let ctx = Ctx {
        package: &deck.package,
        book: FontBook::shared(),
        shared,
        part: chain.part.clone(),
        scheme: chain.scheme.clone(),
    };
    let area = Rect::new(0.0, 0.0, width, height);
    let mut layers = vec![(chain.part.clone(), chain.slide.clone())];
    layers.extend(chain.layout.clone());
    layers.extend(chain.master.clone());

    let mut background = Paint::Solid(Color::WHITE);
    for (part, doc) in &layers {
        let ctx = Ctx {
            part: part.clone(),
            ..ctx.clone()
        };
        if let Some(bg) = doc.root.path(&["cSld", "bg"])
            && let Some(paint) = background_paint(&ctx, bg)
        {
            background = paint;
            break;
        }
    }
    if let Some(path) = area.to_path() {
        background.fill(&path, area, Default::default(), &mut page.ops);
    }
    let color = background.color().unwrap_or(Color::WHITE);

    let mut painter = Painter {
        chain,
        options,
        number,
        shapes: Vec::new(),
        ids: HashMap::new(),
        record: false,
        background,
        size: (width, height),
        count: 0,
        words: None,
        marks: Vec::new(),
        layer: 0,
        outer: Vec::new(),
        paragraphs: Vec::new(),
    };
    for (i, (part, doc)) in layers[..visible_layers(chain)].iter().enumerate().rev() {
        let ctx = Ctx {
            part: part.clone(),
            ..ctx.clone()
        };
        painter.record = i == 0;
        painter.layer = i;
        if let Some(tree) = shape_tree(doc) {
            painter.tree(&ctx, tree, &Space::root(), &mut page.ops);
        }
    }
    DrawnSlide {
        page,
        shapes: painter.shapes,
        background: color,
        words: painter.words,
        marks: painter.marks,
        outer: painter.outer,
    }
}

/// How many of the slide, its layout, and its master are drawn. Each can hide what is behind it.
pub(super) fn visible_layers(chain: &Chain) -> usize {
    let parents = [&chain.layout, &chain.master];
    let parents = parents.into_iter().flatten().map(|(_, doc)| doc);
    let all: Vec<_> = [&chain.slide].into_iter().chain(parents).collect();
    let hides = |doc: &&Arc<XmlDoc>| doc.root.flag("showMasterSp") == Some(false);
    all.iter().position(hides).map_or(all.len(), |at| at + 1)
}

fn background_paint(ctx: &Ctx<'_>, bg: &Element) -> Option<Paint> {
    if let Some(own) = bg.child("bgPr") {
        return Paint::child(ctx, own, None).filter(|p| !p.is_none());
    }
    let reference = bg.child("bgRef")?;
    let color = ctx.scheme.child_color(reference, None);
    let index = reference.attr("idx")?.parse().ok()?;
    let theme = ctx.scheme.theme.clone();
    let style = theme.fill(index)?;
    Paint::read(ctx, style, color).filter(|p| !p.is_none())
}

/// Whether a branch of `mc:AlternateContent` holds shapes this code can draw.
pub fn can_draw(branch: &Element) -> bool {
    branch.elements().any(|c| match c.local() {
        "sp" | "pic" | "grpSp" | "cxnSp" => true,
        "graphicFrame" => c
            .path(&["graphic", "graphicData"])
            .and_then(|d| d.attr("uri"))
            .is_some_and(|uri| !uri.contains("chartex")),
        _ => false,
    })
}

/// Picks the part of `mc:AlternateContent` that can be drawn.
fn alternative(e: &Element) -> impl Iterator<Item = &Element> {
    e.child("Choice")
        .filter(|e| can_draw(e))
        .or_else(|| e.child("Fallback"))
        .into_iter()
        .flat_map(|c| c.elements())
}

impl Painter<'_> {
    fn tree(&mut self, ctx: &Ctx<'_>, tree: &Element, space: &Space, out: &mut Vec<Op>) {
        for e in tree.elements() {
            if e.is("AlternateContent") {
                for inner in alternative(e) {
                    self.shape(ctx, inner, space, out);
                }
            } else {
                self.shape(ctx, e, space, out);
            }
        }
    }

    fn shape(&mut self, ctx: &Ctx<'_>, e: &Element, space: &Space, out: &mut Vec<Op>) {
        if !matches!(e.local(), "sp" | "pic" | "cxnSp" | "grpSp" | "graphicFrame") {
            if e.is("contentPart") {
                ctx.note("Ink drawings are not drawn.");
            }
            return;
        }
        self.count += 1;
        if self.count > MAX_SHAPES {
            ctx.note("This slide has too many shapes to draw them all.");
            return;
        }
        let properties = non_visual(e).and_then(|n| n.child("cNvPr"));
        let id = if self.record {
            let own = properties.and_then(|p| p.attr("id")).unwrap_or("0");
            shape_id(own, &mut self.ids)
        } else if self.layer > 0 && space.depth == 0 {
            let own = properties.and_then(|p| p.attr("id")).unwrap_or("0");
            outer_id(self.layer, own)
        } else {
            String::new()
        };
        if properties.and_then(|p| p.flag("hidden")) == Some(true) {
            return;
        }
        let placeholder = Placeholder::of(e);
        if !self.record && placeholder.is_some() {
            return;
        }
        let name = properties
            .and_then(|p| p.attr("name"))
            .unwrap_or_default()
            .to_owned();
        let shape = ShapeBox {
            id,
            name,
            kind: "shape",
            placeholder,
            rect: Rect::default(),
            rotation: 0.0,
            flip: (false, false),
            parent: space.parent.clone(),
            fill: None,
            has_line: false,
            text: None,
            grid: None,
            merged: Vec::new(),
        };
        let mark =
            (space.depth == 0 && !shape.id.is_empty()).then(|| (shape.id.clone(), out.len()));
        self.paragraphs.clear();
        match e.local() {
            "grpSp" => self.group(ctx, e, space, shape, out),
            "graphicFrame" => self.frame(ctx, e, space, shape, out),
            _ => self.plain(ctx, e, space, shape, out),
        }
        if let Some((shape, from)) = mark {
            let paragraphs = if e.is("sp") {
                std::mem::take(&mut self.paragraphs)
            } else {
                Vec::new()
            };
            self.marks.push(Mark {
                shape,
                ops: from..out.len(),
                paragraphs,
            });
        }
    }

    fn keep(&mut self, shape: ShapeBox) {
        if self.record {
            self.shapes.push(shape);
        } else if !shape.id.is_empty() {
            self.outer.push(shape);
        }
    }

    /// The words to describe, when they are this shape's.
    fn wanted(&self, id: &str) -> Option<WordsOf> {
        let words = self.options.words.as_ref()?;
        (self.record && words.shape == id).then(|| words.clone())
    }

    fn group(
        &mut self,
        ctx: &Ctx<'_>,
        e: &Element,
        space: &Space,
        mut shape: ShapeBox,
        out: &mut Vec<Op>,
    ) {
        if space.depth >= MAX_GROUP_DEPTH {
            ctx.note("Groups nested very deeply are not drawn.");
            return;
        }
        let properties = e.child("grpSpPr");
        let Some(xfrm) = properties.and_then(|p| p.child("xfrm")).and_then(read_xfrm) else {
            let inner = Space {
                parent: self.record.then(|| shape.id.clone()),
                depth: space.depth + 1,
                ..space.clone()
            };
            self.tree(ctx, e, &inner, out);
            return;
        };
        let placed = space.place(&xfrm);
        shape.kind = "group";
        shape.rect = placed.rect;
        shape.rotation = placed.rotation;
        shape.flip = placed.flip;
        let id = shape.id.clone();
        self.keep(shape);
        let (sx, sy) = xfrm.scale();
        let fill = properties
            .and_then(|p| Paint::child(ctx, p, None))
            .or_else(|| space.fill.clone());
        let inner = Space {
            matrix: xfrm.matrix().post_concat(space.matrix),
            scale: (space.scale.0 * sx, space.scale.1 * sy),
            rotation: placed.rotation,
            flip: placed.flip,
            fill,
            parent: Some(id),
            depth: space.depth + 1,
        };
        let mut ops = Vec::new();
        ops.extend(link_over(ctx, e, &placed));
        self.tree(ctx, e, &inner, &mut ops);
        if let Some(effects) = properties
            .and_then(|p| p.child("effectLst"))
            .filter(|e| !e.children.is_empty())
        {
            out.extend(effects_below(ctx, effects, &ops, placed.rect));
        }
        out.extend(ops);
    }

    fn plain(
        &mut self,
        ctx: &Ctx<'_>,
        e: &Element,
        space: &Space,
        mut shape: ShapeBox,
        out: &mut Vec<Op>,
    ) {
        let parents = shape
            .placeholder
            .as_ref()
            .map(|p| self.chain.parents(p))
            .unwrap_or_default();
        let layers: Vec<&Element> = std::iter::once(e).chain(parents.iter().copied()).collect();
        let spec = |name: &str| {
            layers
                .iter()
                .find_map(|l| l.child("spPr").and_then(|p| p.child(name)))
        };
        let Some(xfrm) = layers.iter().find_map(|l| {
            l.child("spPr")
                .and_then(|p| p.child("xfrm"))
                .and_then(read_xfrm)
        }) else {
            return;
        };
        let placed = space.place(&xfrm);
        let (w, h) = (placed.rect.w, placed.rect.h);
        shape.rect = placed.rect;
        shape.rotation = placed.rotation;
        shape.flip = placed.flip;

        let geometry = match (spec("custGeom"), spec("prstGeom")) {
            (Some(own), _) => custom(own, w, h),
            (None, Some(own)) => {
                let name = own.attr("prst").unwrap_or("rect");
                preset(name, &read_adjusts(own), w, h).unwrap_or_else(|| {
                    ctx.note(format!(
                        "The shape type \"{name}\" is drawn as a rectangle."
                    ));
                    rectangle(w, h)
                })
            }
            _ if e.is("cxnSp") => preset("line", &Vec::new(), w, h).unwrap_or_default(),
            _ => rectangle(w, h),
        };

        let style = layers.iter().find_map(|l| l.child("style"));
        let reference = |name: &str| {
            let e = style?.child(name)?;
            let index: usize = e.attr("idx")?.parse().ok()?;
            Some((index, ctx.scheme.child_color(e, None)))
        };
        let theme = ctx.scheme.theme.clone();
        let is_picture = e.is("pic");
        let mut fill = None;
        for (i, layer) in layers.iter().enumerate() {
            let Some(properties) = layer.child("spPr") else {
                continue;
            };
            if i == 0 && properties.child("grpFill").is_some() {
                fill = space.fill.clone();
                break;
            }
            fill = Paint::child(ctx, properties, None);
            if fill.is_some() {
                break;
            }
        }
        if e.flag("useBgFill") == Some(true) {
            fill = Some(self.background.clone());
        }
        let fill = fill
            .or_else(|| {
                let (index, color) = reference("fillRef")?;
                Paint::read(ctx, theme.fill(index)?, color)
            })
            .unwrap_or(Paint::None);

        let mut line = Line::default();
        if let Some((index, color)) = reference("lnRef")
            && let Some(ln) = theme.line(index)
        {
            line.apply(ctx, ln, color);
        }
        for layer in layers.iter().rev() {
            if let Some(ln) = layer.child("spPr").and_then(|p| p.child("ln")) {
                line.apply(ctx, ln, None);
            }
        }

        let area = Rect::new(0.0, 0.0, w, h);
        let mut local = Vec::new();
        for outline in &geometry.outlines {
            if e.flag("useBgFill") == Some(true) && placed.rotation == 0.0 {
                let slide = Rect::new(-placed.rect.x, -placed.rect.y, self.size.0, self.size.1);
                fill.fill(&outline.path, slide, outline.shade, &mut local);
            } else {
                fill.fill(&outline.path, area, outline.shade, &mut local);
            }
        }
        if is_picture {
            self.picture(ctx, e, &geometry, area, &mut local);
        }
        for outline in geometry.outlines.iter().filter(|o| o.stroke) {
            line.draw(&outline.path, &mut local);
        }

        let mut ops = Vec::new();
        if !local.is_empty() {
            ops.push(Op::Group {
                transform: placed.transform(),
                clip: None,
                opacity: 1.0,
                ops: local,
            });
        }
        let effects = spec("effectLst").or_else(|| {
            let (index, _) = reference("effectRef")?;
            theme.effects(index)
        });
        let has_effects = effects.is_some_and(|e| !e.children.is_empty());
        if e.path(&["spPr", "sp3d"])
            .is_some_and(|s| s.child("bevelT").is_some() || s.attr("extrusionH").is_some())
        {
            ctx.note("3-D shape effects are drawn flat.");
        }
        if e.path(&["txBody", "bodyPr", "prstTxWarp"])
            .and_then(|w| w.attr("prst"))
            .is_some_and(|p| p != "textNoShape")
        {
            ctx.note("Curved WordArt text is drawn straight.");
        }

        let wanted = self.wanted(&shape.id);
        if wanted.is_some() && e.is("sp") {
            let (levels, props) = text_settings(ctx, self.chain, &layers, style, None);
            let mut area = geometry.text.unwrap_or(Rect::new(0.0, 0.0, w, h));
            area.x += placed.rect.x;
            area.y += placed.rect.y;
            let body = e.child("txBody");
            self.words = Some(Words::read(ctx, body, &levels, &props, area));
        }
        let hides = wanted.is_some_and(|w| w.hide);
        let mut text_ops = Vec::new();
        if let Some(body) = e.child("txBody") {
            let text = self.text(ctx, body, &layers, style, &geometry, &placed, None);
            shape.text = Some(fit_of(&text.0, placed.rect));
            if !hides && !text.1.is_empty() {
                text_ops = text.1;
                self.paragraphs = text.0.paragraphs;
            }
        }
        if self.options.prompts
            && shape.placeholder.is_some()
            && shape.text.as_ref().is_none_or(|t| t.is_empty)
            && !is_picture
            && !hides
        {
            self.prompt(ctx, &layers, style, &geometry, &placed, out);
        }
        if let (Some(effects), true) = (effects, has_effects) {
            // Text casts the shadow when nothing else is there to.
            let source = if ops.is_empty() { &text_ops } else { &ops };
            if !source.is_empty() {
                out.extend(effects_below(ctx, effects, source, shape.bounds()));
            }
        }
        shape.kind = match e.local() {
            "pic" => "picture",
            "cxnSp" => "line",
            _ if fill.is_none() && !line.is_visible() && e.child("txBody").is_some() => "text",
            _ => "shape",
        };
        shape.fill = fill.color().filter(|c| c.a > 0);
        shape.has_line = line.is_visible();
        out.extend(ops);
        // Links on words come later, so they win over the shape's own.
        out.extend(link_over(ctx, e, &placed));
        out.extend(text_ops);
        self.keep(shape);
    }

    fn picture(
        &self,
        ctx: &Ctx<'_>,
        e: &Element,
        geometry: &Geometry,
        area: Rect,
        out: &mut Vec<Op>,
    ) {
        let Some(blip_fill) = e.child("blipFill") else {
            return;
        };
        match Paint::read(ctx, blip_fill, None) {
            Some(paint) if !paint.is_none() => {
                for outline in &geometry.outlines {
                    paint.fill(&outline.path, area, outline.shade, out);
                }
            }
            _ => out.extend(missing_picture(area)),
        }
    }

    /// Text settings and layout. Returns the layout and its drawing steps on the slide.
    #[expect(clippy::too_many_arguments, reason = "all are parts of one shape")]
    fn text(
        &self,
        ctx: &Ctx<'_>,
        body: &Element,
        layers: &[&Element],
        style: Option<&Element>,
        geometry: &Geometry,
        placed: &Placed,
        color: Option<Color>,
    ) -> (TextLayout, Vec<Op>) {
        let shape = layers[0];
        let (levels, props) = text_settings(ctx, self.chain, layers, style, color);
        let (w, h) = (placed.rect.w, placed.rect.h);
        let mut area = geometry.text.unwrap_or(Rect::new(0.0, 0.0, w, h));
        if placed.flip.0 != placed.flip.1 {
            area.x = w - area.x - area.w;
        }
        let mut placed = *placed;
        // SmartArt drawings give text its own frame.
        if let Some(own) = shape.child("txXfrm").and_then(read_xfrm) {
            let base = shape
                .path(&["spPr", "xfrm"])
                .and_then(read_xfrm)
                .map_or(own.rect, |x| x.rect);
            placed.rect = Rect::new(
                placed.rect.x + own.rect.x - base.x,
                placed.rect.y + own.rect.y - base.y,
                own.rect.w,
                own.rect.h,
            );
            placed.rotation = own.rotation;
            placed.flip = (false, false);
            area = Rect::new(0.0, 0.0, own.rect.w, own.rect.h);
        }
        if props.upright {
            // Upright text keeps to the shape's box as the reader sees it.
            let sideways = (placed.rotation.rem_euclid(180.0) - 90.0).abs() < 45.0;
            if sideways {
                let r = placed.rect;
                placed.rect = Rect::new(r.x + (r.w - r.h) / 2.0, r.y + (r.h - r.w) / 2.0, r.h, r.w);
                area = Rect::new(0.0, 0.0, r.h, r.w);
            }
        }
        let fields = Fields {
            slide_number: Some(self.number),
        };
        let layout = layout_body(ctx, body, &levels, &props, area, &fields);
        let ops = if layout.ops.is_empty() {
            Vec::new()
        } else {
            vec![Op::Group {
                transform: placed.text_transform(props.rotation, props.upright),
                clip: None,
                opacity: 1.0,
                ops: layout.ops.clone(),
            }]
        };
        (layout, ops)
    }

    /// A dashed frame with the layout's prompt, for placeholders nobody has filled in yet.
    fn prompt(
        &self,
        ctx: &Ctx<'_>,
        layers: &[&Element],
        style: Option<&Element>,
        geometry: &Geometry,
        placed: &Placed,
        out: &mut Vec<Op>,
    ) {
        let gray = Color::rgb(0x8a, 0x8f, 0x98);
        if let Some(path) = Rect::new(0.0, 0.0, placed.rect.w, placed.rect.h).to_path() {
            out.push(Op::Group {
                transform: placed.transform(),
                clip: None,
                opacity: 1.0,
                ops: vec![Op::Path {
                    path,
                    fill: None,
                    even_odd: false,
                    stroke: Some(Stroke {
                        dash: vec![3.0, 3.0],
                        ..Stroke::solid(gray, 0.75)
                    }),
                }],
            });
        }
        let prompt = layers
            .iter()
            .skip(1)
            .find_map(|l| l.child("txBody"))
            .filter(|b| !b.text().trim().is_empty());
        if let Some(body) = prompt {
            let (_, ops) = self.text(ctx, body, layers, style, geometry, placed, Some(gray));
            out.extend(ops);
        }
    }

    fn frame(
        &mut self,
        ctx: &Ctx<'_>,
        e: &Element,
        space: &Space,
        mut shape: ShapeBox,
        out: &mut Vec<Op>,
    ) {
        let xfrm = e.child("xfrm").and_then(read_xfrm).or_else(|| {
            let parents = self.chain.parents(shape.placeholder.as_ref()?);
            parents
                .iter()
                .find_map(|p| p.path(&["spPr", "xfrm"]).and_then(read_xfrm))
        });
        let (Some(xfrm), Some(data)) = (xfrm, e.path(&["graphic", "graphicData"])) else {
            return;
        };
        let placed = space.place(&xfrm);
        let (w, h) = (placed.rect.w, placed.rect.h);
        shape.rect = placed.rect;
        shape.rotation = placed.rotation;
        shape.flip = placed.flip;
        let mut local = Vec::new();
        if let Some(tbl) = data.child("tbl") {
            shape.kind = "table";
            let levels = base_levels(ctx, self.chain, None);
            let fields = Fields {
                slide_number: Some(self.number),
            };
            let wanted = self.wanted(&shape.id);
            let drawn = table::draw(ctx, tbl, &levels, w, &fields, wanted.as_ref(), &mut local);
            if let Some(mut words) = drawn.words {
                words.area.x += placed.rect.x;
                words.area.y += placed.rect.y;
                self.words = Some(words);
            }
            // Rows grow with their text, so the table can be taller than the file says.
            shape.rect.h = drawn.rows.iter().sum::<f32>().max(1.0);
            shape.text = drawn.fit.map(|fit| TextFit {
                area: shape.rect,
                ..fit
            });
            shape.grid = Some((drawn.columns, drawn.rows));
            shape.merged = drawn.merged;
        } else if let Some(reference) = data.child("chart") {
            shape.kind = "chart";
            let part = reference
                .prefixed("id")
                .and_then(|id| ctx.rel(id))
                .map(|r| r.target);
            match part {
                Some(part) if ctx.package.has(&part) => {
                    chart::draw(ctx, &part, w, h, &mut local);
                }
                _ => {
                    ctx.note("A chart in a newer format is not drawn.");
                    local.extend(missing_picture(Rect::new(0.0, 0.0, w, h)));
                }
            }
        } else if let Some(ids) = data.child("relIds") {
            shape.kind = "diagram";
            if !self.diagram(ctx, ids, &placed, out) {
                ctx.note("A SmartArt diagram without a stored drawing is not drawn.");
                local.extend(missing_picture(Rect::new(0.0, 0.0, w, h)));
            }
        } else {
            shape.kind = "object";
            let picture = data.find("pic").and_then(|p| {
                let mut fill = p.child("blipFill")?.clone();
                fill.name = "a:blipFill".into();
                Paint::read(ctx, &fill, None)
            });
            let area = Rect::new(0.0, 0.0, w, h);
            match (picture, area.to_path()) {
                (Some(paint), Some(path)) if !paint.is_none() => {
                    paint.fill(&path, area, Default::default(), &mut local);
                }
                _ => {
                    ctx.note("An embedded object without a preview picture is not drawn.");
                    local.extend(missing_picture(area));
                }
            }
        }
        if !local.is_empty() {
            out.push(Op::Group {
                transform: placed.transform(),
                clip: None,
                opacity: 1.0,
                ops: local,
            });
        }
        out.extend(link_over(ctx, e, &placed));
        self.keep(shape);
    }

    /// Draws the picture of a SmartArt diagram that PowerPoint stores next to its data.
    fn diagram(
        &mut self,
        ctx: &Ctx<'_>,
        ids: &Element,
        placed: &Placed,
        out: &mut Vec<Op>,
    ) -> bool {
        let drawing = ids
            .prefixed("dm")
            .and_then(|id| ctx.rel(id))
            .and_then(|data| ctx.package.xml(&data.target).ok())
            .and_then(|doc| {
                let id = doc.root.find("dataModelExt")?.attr("relId")?.to_owned();
                ctx.rel(&id)
            })
            .and_then(|r| Some((r.target.clone(), ctx.package.xml(&r.target).ok()?)));
        let Some((part, doc)) = drawing else {
            return false;
        };
        let Some(tree) = doc.root.child("spTree") else {
            return false;
        };
        let ctx = Ctx {
            part,
            ..ctx.clone()
        };
        let space = Space {
            matrix: Transform::from_translate(placed.rect.x, placed.rect.y),
            ..Space::root()
        };
        // Its shapes are a part of this one.
        let record = std::mem::replace(&mut self.record, false);
        let layer = std::mem::replace(&mut self.layer, 0);
        self.tree(&ctx, tree, &space, out);
        (self.record, self.layer) = (record, layer);
        true
    }
}

/// A shape's id within its slide. The first use of a number keeps it as is.
pub fn shape_id(own: &str, seen: &mut HashMap<String, usize>) -> String {
    let count = seen.entry(own.to_owned()).or_insert(0);
    *count += 1;
    if *count == 1 {
        own.to_owned()
    } else {
        format!("{own}#{count}")
    }
}

/// Text settings every shape starts from.
pub fn base_levels(ctx: &Ctx<'_>, chain: &Chain, placeholder: Option<&Placeholder>) -> Levels {
    let mut levels = Levels::default();
    if let Some(defaults) = chain.main.root.child("defaultTextStyle") {
        levels.apply(ctx, defaults);
    }
    if let Some((_, style)) = placeholder.and_then(|p| chain.text_style(p)) {
        levels.apply(ctx, style);
    }
    levels
}

/// Everything a shape's text inherits. `layers` is the shape and its placeholder parents.
pub fn text_settings(
    ctx: &Ctx<'_>,
    chain: &Chain,
    layers: &[&Element],
    style: Option<&Element>,
    color: Option<Color>,
) -> (Levels, BodyProps) {
    let placeholder = Placeholder::of(layers[0]);
    let mut levels = base_levels(ctx, chain, placeholder.as_ref());
    let mut props = BodyProps::default();
    if let Some(font) = style.and_then(|s| s.child("fontRef")) {
        let own = ctx.scheme.child_color(font, None);
        let major = font.attr("idx") == Some("major");
        levels.each_run(|run| {
            if let Some(color) = own {
                run.color = Some(color);
            }
            if major {
                run.latin = "+mj-lt".into();
                run.east_asian = "+mj-ea".into();
                run.complex = "+mj-cs".into();
            }
        });
    }
    for layer in layers.iter().rev() {
        let Some(body) = layer.child("txBody") else {
            continue;
        };
        if let Some(own) = body.child("bodyPr") {
            props.apply(own);
        }
        if let Some(list) = body.child("lstStyle") {
            levels.apply(ctx, list);
        }
    }
    if let Some(color) = color {
        levels.each_run(|run| run.color = Some(color));
    }
    (levels, props)
}

/// How the text fits. `origin` is the shape's place on the slide.
fn fit_of(text: &TextLayout, origin: Rect) -> TextFit {
    struct Seen {
        smallest: f32,
        color: Option<Color>,
        /// Left, top, right, and bottom.
        edges: Option<[f32; 4]>,
    }
    fn visit(ops: &[Op], place: Transform, seen: &mut Seen) {
        for op in ops {
            match op {
                Op::Glyphs(run) if !run.text.trim().is_empty() => {
                    seen.smallest = seen.smallest.min(run.size);
                    seen.color.get_or_insert(run.color);
                    let corners = [
                        (run.x, run.y - run.size * 0.8),
                        (run.x + run.width, run.y + run.size * 0.2),
                    ];
                    for (x, y) in corners {
                        let mut point = tiny_skia::Point::from_xy(x, y);
                        place.map_point(&mut point);
                        let (x, y) = (point.x, point.y);
                        let [l, t, r, b] = seen.edges.unwrap_or([x, y, x, y]);
                        seen.edges = Some([l.min(x), t.min(y), r.max(x), b.max(y)]);
                    }
                }
                Op::Group { ops, transform, .. } => {
                    visit(ops, place.pre_concat(*transform), seen);
                }
                _ => {}
            }
        }
    }
    let mut seen = Seen {
        smallest: f32::INFINITY,
        color: None,
        edges: None,
    };
    visit(
        &text.ops,
        Transform::from_translate(origin.x, origin.y),
        &mut seen,
    );
    TextFit {
        height: text.height,
        room: text.room,
        width: text.width,
        width_room: text.width_room,
        lines: text.lines,
        smallest: if seen.smallest.is_finite() {
            seen.smallest
        } else {
            0.0
        },
        color: seen.color,
        is_empty: text.is_empty,
        area: seen
            .edges
            .map_or(Rect::new(origin.x, origin.y, 0.0, 0.0), |[l, t, r, b]| {
                Rect::new(l, t, r - l, b - t)
            }),
    }
}

/// The clickable area of a shape, picture, or group that has a link itself.
fn link_over(ctx: &Ctx<'_>, shape: &Element, placed: &Placed) -> Option<Op> {
    let click = non_visual(shape)?.path(&["cNvPr", "hlinkClick"])?;
    let url = ctx.link(click)?;
    Some(Op::Group {
        transform: placed.transform(),
        clip: None,
        opacity: 1.0,
        ops: vec![Op::Link {
            rect: Rect::new(0.0, 0.0, placed.rect.w, placed.rect.h),
            url,
        }],
    })
}

fn rectangle(w: f32, h: f32) -> Geometry {
    preset("rect", &Vec::new(), w, h).unwrap_or_default()
}

/// A light frame with a cross, where something cannot be drawn.
fn missing_picture(area: Rect) -> Vec<Op> {
    let gray = Color::rgb(0xb4, 0xb8, 0xbf);
    let mut out = Vec::new();
    out.extend(Op::fill_rect(area, Color::rgb(0xf1, 0xf2, 0xf4)));
    let mut path = PathBuilder::new();
    let (r, b) = (area.x + area.w, area.y + area.h);
    for (from, to) in [
        ((area.x, area.y), (r, b)),
        ((area.x, b), (r, area.y)),
        ((area.x, area.y), (r, area.y)),
        ((r, area.y), (r, b)),
        ((r, b), (area.x, b)),
        ((area.x, b), (area.x, area.y)),
    ] {
        path.move_to(from.0, from.1);
        path.line_to(to.0, to.1);
    }
    out.extend(path.finish().map(|path| Op::Path {
        path,
        fill: None,
        even_odd: false,
        stroke: Some(Stroke::solid(gray, 0.75)),
    }));
    out
}
