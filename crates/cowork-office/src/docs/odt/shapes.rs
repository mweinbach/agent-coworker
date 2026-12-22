//! Pictures, text boxes, and shapes.

use super::super::package::image_size;
use super::super::wml::Paint;
use super::super::wml::{Anchor, Content, Drawing, Place, Position, Shape, preset};
use super::reader::{Here, Reader};
use super::styles::Attributes;
use super::values::{Node, attr, border, child, color, elements, emu, text_of};

const EMU_PER_PIXEL: i64 = 9525;
const INCH: i64 = 914_400;
const MAX_DEPTH: usize = 60;

/// What has a shape its size and place: left, top, width, and height.
type Area = [i64; 4];

/// A shape of the format under the name that Word has for it.
pub fn preset_of(name: &str) -> &'static str {
    match name {
        "round-rectangle" => "roundRect",
        "ellipse" | "ooxml-ellipse" => "ellipse",
        "isosceles-triangle" => "triangle",
        "right-triangle" => "rtTriangle",
        "parallelogram" => "parallelogram",
        "trapezoid" => "trapezoid",
        "diamond" => "diamond",
        "hexagon" => "hexagon",
        "octagon" => "octagon",
        "pentagon" => "pentagon",
        "cross" => "plus",
        "right-arrow" => "rightArrow",
        "left-arrow" => "leftArrow",
        "up-arrow" => "upArrow",
        "down-arrow" => "downArrow",
        "left-right-arrow" => "leftRightArrow",
        "up-down-arrow" => "upDownArrow",
        "star5" => "star5",
        "heart" => "heart",
        "smiley" => "smileyFace",
        "can" => "can",
        "cube" => "cube",
        "rectangular-callout" => "wedgeRectCallout",
        "round-rectangular-callout" => "wedgeRoundRectCallout",
        "ooxml-roundRect" => "roundRect",
        "ooxml-triangle" => "triangle",
        "ooxml-diamond" => "diamond",
        "ooxml-rightArrow" => "rightArrow",
        "ooxml-leftArrow" => "leftArrow",
        _ => {
            let number = name.strip_prefix("mso-spt").and_then(|n| n.parse().ok());
            number.map_or("rect", preset)
        }
    }
}

/// How far a shape is turned, in radians counterclockwise, and moved.
pub fn transform(raw: &str) -> (f64, (i64, i64)) {
    let inside = |name: &str| {
        let (_, rest) = raw.split_once(name)?;
        rest.trim_start().strip_prefix('(')?.split(')').next()
    };
    let turn = inside("rotate").and_then(|r| r.trim().parse::<f64>().ok());
    let mut to = inside("translate")
        .unwrap_or_default()
        .split([' ', ','])
        .filter_map(emu);
    let to = (to.next().unwrap_or(0), to.next().unwrap_or(0));
    (turn.filter(|t| t.is_finite()).unwrap_or(0.0) % 100.0, to)
}

impl<'a> Reader<'a, '_> {
    /// Adds a drawing to the paragraph, or several for a group.
    pub(super) fn drawing(&mut self, node: Node<'a>, here: &Here, nesting: usize) {
        self.shape(node, node, here, nesting);
    }

    /// `holder` is the group around the shape, or the shape itself. It says where they go.
    fn shape(&mut self, node: Node<'a>, holder: Node<'a>, here: &Here, nesting: usize) {
        if nesting > MAX_DEPTH || self.is_full {
            self.is_full = true;
            return;
        }
        let kind = node.tag_name().name();
        if kind == "g" {
            for part in elements(node) {
                if !matches!(part.tag_name().name(), "title" | "desc" | "glue-point") {
                    self.shape(part, holder, here, nesting + 1);
                }
            }
            return;
        }
        let look = self
            .styles
            .attributes(self.scope, "graphic", attr(node, "style-name"));
        let Some((content, size)) = self.content(node, &look, nesting) else {
            self.skipped += 1;
            return;
        };
        let length = |name: &str| attr(node, name).and_then(emu);
        let mut area = [length("x"), length("y"), None, None].map(|v| v.unwrap_or(0));
        [area[2], area[3]] = size;
        let mut flip = (false, false);
        if matches!(kind, "line" | "connector") {
            let ends = ["x1", "y1", "x2", "y2"].map(|n| length(n).unwrap_or(0));
            flip = (ends[2] < ends[0], ends[3] < ends[1]);
            area = [
                ends[0].min(ends[2]),
                ends[1].min(ends[3]),
                (ends[2] - ends[0]).abs(),
                (ends[3] - ends[1]).abs(),
            ];
        }
        let mut turn = 0.0;
        if let Some(raw) = attr(node, "transform") {
            // The turn is around the top left corner here, and around the middle in Word.
            let (angle, to) = transform(raw);
            let (x, y) = (area[2] as f64 / 2.0, area[3] as f64 / 2.0);
            let (sin, cos) = angle.sin_cos();
            area[0] = to.0 + (x * cos + y * sin - x).round() as i64;
            area[1] = to.1 + (y * cos - x * sin - y).round() as i64;
            turn = -angle;
        }
        let alt = child(node, "desc")
            .or_else(|| child(node, "title"))
            .map(text_of);
        let mut out = Drawing::new(area[2].max(1), area[3].max(1), content);
        out.rotation = (turn.to_degrees() * 60_000.0).round() as i32;
        out.flip = flip;
        out.alt = alt.unwrap_or_default();
        out.anchor = self.anchor(holder, node, &area);
        let look = self.look(here);
        self.story.drawing(&out, &look);
        self.check_size();
    }

    fn content(
        &mut self,
        node: Node<'a>,
        look: &Attributes<'a>,
        nesting: usize,
    ) -> Option<(Content, [i64; 2])> {
        let length = |node: Node<'a>, name: &str| attr(node, name).and_then(emu).filter(|v| *v > 0);
        let own = [length(node, "width"), length(node, "height")];
        if node.tag_name().name() != "frame" {
            let text = elements(node).any(|n| matches!(n.tag_name().name(), "p" | "list"));
            let text = text.then(|| self.box_text(node, nesting));
            let kind = match node.tag_name().name() {
                "ellipse" | "circle" => "ellipse",
                "line" | "connector" => "line",
                "rect" if attr(node, "corner-radius").is_some() => "roundRect",
                "rect" => "rect",
                _ => {
                    let shape = child(node, "enhanced-geometry");
                    preset_of(shape.and_then(|s| attr(s, "type")).unwrap_or_default())
                }
            };
            let shape = Shape {
                preset: kind,
                text,
                ..shape_look(look, kind == "line")
            };
            return Some((Content::Shape(shape), own.map(|v| v.unwrap_or(INCH))));
        }
        if let Some(inside) = child(node, "text-box") {
            let text = Some(self.box_text(inside, nesting));
            let size = [
                own[0]
                    .or_else(|| length(node, "min-width"))
                    .unwrap_or(2 * INCH),
                own[1]
                    .or_else(|| length(inside, "min-height"))
                    .unwrap_or(INCH / 2),
            ];
            return Some((
                Content::Shape(Shape {
                    text,
                    ..frame_look(look)
                }),
                size,
            ));
        }
        self.picture_in(node, look, own)
    }

    fn box_text(&mut self, node: Node<'a>, nesting: usize) -> String {
        let text = self.inner(|r| r.blocks(node, nesting + 1));
        self.story.take_in(text)
    }

    /// The first picture of a frame that can be shown. The best one comes first.
    fn picture_in(
        &mut self,
        node: Node<'a>,
        look: &Attributes<'a>,
        own: [Option<i64>; 2],
    ) -> Option<(Content, [i64; 2])> {
        let has = |name: &str| child(node, name).is_some();
        let is_object = has("object") || has("object-ole");
        for image in elements(node).filter(|n| n.tag_name().name() == "image") {
            let name = attr(image, "href")
                .unwrap_or_default()
                .trim_start_matches("./");
            // Only pictures inside the file, never one from somewhere else.
            let bytes = match child(image, "binary-data") {
                Some(_) => None,
                None => (self.picture)(name),
            };
            let Some(bytes) = bytes else {
                continue;
            };
            let pixels =
                image_size(&bytes).map(|(w, h)| [w, h].map(|v| i64::from(v) * EMU_PER_PIXEL));
            let Some(media) = self.media.add(bytes) else {
                continue;
            };
            self.has_objects |= is_object;
            let size = [0, 1].map(|at| own[at].or(pixels.map(|p| p[at])).unwrap_or(INCH));
            let crop = pixels.map(|p| crop(look.get("clip").copied(), p));
            let crop = crop.unwrap_or_default();
            return Some((Content::Picture { media, crop }, size));
        }
        None
    }

    /// Where a drawing goes, or `None` for one in the line of text.
    fn anchor(&self, holder: Node<'a>, node: Node<'a>, area: &Area) -> Option<Anchor> {
        let look = self
            .styles
            .attributes(self.scope, "graphic", attr(holder, "style-name"));
        let get = |name: &str| look.get(name).copied();
        let kind = attr(holder, "anchor-type").or_else(|| get("anchor-type"));
        if kind == Some("as-char") {
            return None;
        }
        let on_page = kind == Some("page");
        let distance = |side: &str| {
            let own = get(side).or_else(|| get("margin"));
            own.and_then(emu).unwrap_or(0)
        };
        let horizontal = match get("horizontal-rel") {
            _ if on_page => "page",
            Some("page") => "page",
            Some("page-content") => "margin",
            Some("page-start-margin") => "leftMargin",
            Some("page-end-margin") => "rightMargin",
            Some("char") => "character",
            _ => "column",
        };
        let vertical = match get("vertical-rel") {
            _ if on_page => "page",
            Some("page") => "page",
            Some("page-content") => "margin",
            Some("line" | "text" | "baseline") => "line",
            _ => "paragraph",
        };
        let across = match get("horizontal-pos") {
            Some("left") => Position::Align("left"),
            Some("center") => Position::Align("center"),
            Some("right") => Position::Align("right"),
            Some("inside") => Position::Align("inside"),
            Some("outside") => Position::Align("outside"),
            _ => Position::Offset(area[0]),
        };
        let down = match get("vertical-pos") {
            // Word counts from the top of a paragraph and has no other place in it.
            Some("top") if vertical == "paragraph" => Position::Offset(0),
            Some("top") => Position::Align("top"),
            Some("middle") if vertical != "paragraph" => Position::Align("center"),
            Some("bottom") if vertical != "paragraph" => Position::Align("bottom"),
            _ => Position::Offset(area[1]),
        };
        // The parts of a group keep their own place in it.
        let is_part = holder != node;
        let wrap = get("wrap").unwrap_or("none");
        let is_contour = get("wrap-contour") == Some("true");
        Some(Anchor {
            horizontal: Place {
                from: horizontal,
                position: if is_part {
                    Position::Offset(area[0])
                } else {
                    across
                },
            },
            vertical: Place {
                from: vertical,
                position: if is_part {
                    Position::Offset(area[1])
                } else {
                    down
                },
            },
            wrap: match wrap {
                "none" => "TopAndBottom",
                "run-through" => "None",
                _ if is_contour => "Tight",
                _ => "Square",
            },
            side: match wrap {
                "left" => "left",
                "right" => "right",
                "biggest" | "dynamic" => "largest",
                _ => "bothSides",
            },
            behind: wrap == "run-through" && get("run-through") == Some("background"),
            distance: ["margin-top", "margin-left", "margin-bottom", "margin-right"].map(distance),
            order: attr(node, "z-index")
                .and_then(|z| z.parse().ok())
                .unwrap_or(0),
            locked: false,
        })
    }
}

/// How much of a picture is cut off at the left, top, right, and bottom.
pub fn crop(clip: Option<&str>, size: [i64; 2]) -> [i32; 4] {
    let inside = clip.and_then(|c| c.trim().strip_prefix("rect(")?.strip_suffix(')'));
    let Some(inside) = inside else {
        return [0; 4];
    };
    let mut sides = inside
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| emu(s).unwrap_or(0));
    let [top, right, bottom, left] = std::array::from_fn(|_| sides.next().unwrap_or(0));
    let share =
        |cut: i64, whole: i64| (cut * 100_000 / whole.max(1)).clamp(-100_000, 99_000) as i32;
    let out = [
        share(left, size[0]),
        share(top, size[1]),
        share(right, size[0]),
        share(bottom, size[1]),
    ];
    let is_cut = out[0] + out[2] < 99_000 && out[1] + out[3] < 99_000;
    if is_cut { out } else { [0; 4] }
}

fn insets(look: &Attributes<'_>, usual: i64) -> [i64; 4] {
    [
        "padding-top",
        "padding-left",
        "padding-bottom",
        "padding-right",
    ]
    .map(|side| {
        let own = look.get(side).or_else(|| look.get("padding"));
        own.and_then(|v| emu(v)).unwrap_or(usual)
    })
}

fn text_place(look: &Attributes<'_>) -> &'static str {
    let place = look
        .get("textarea-vertical-align")
        .or_else(|| look.get("vertical-align"));
    match place.copied() {
        Some("middle") => "ctr",
        Some("bottom") => "b",
        _ => "t",
    }
}

fn fill(look: &Attributes<'_>) -> Option<[u8; 3]> {
    let get = |name: &str| look.get(name).and_then(|c| color(c));
    match look.get("fill").copied() {
        Some("none") => None,
        Some("solid") => get("fill-color"),
        // The colors run into each other, and the first one stands for them.
        Some("gradient") => get("fill-color").or_else(|| get("start-color")),
        _ => get("background-color"),
    }
}

/// The look of a text box, which has a border like a paragraph.
fn frame_look(look: &Attributes<'_>) -> Shape {
    let line = look.get("border").or_else(|| look.get("border-top"));
    let line = line.map(|b| border(b)).filter(|b| b.style != "nil");
    Shape {
        fill: fill(look),
        line: line.map(|b| {
            let color = match b.color {
                Paint::Rgb(color) => color,
                Paint::Auto => [0; 3],
            };
            (color, i64::from(b.size) * 12_700 / 8)
        }),
        insets: insets(look, 0),
        align: text_place(look),
        ..Shape::default()
    }
}

fn shape_look(look: &Attributes<'_>, is_line: bool) -> Shape {
    let get = |name: &str| look.get(name).copied();
    let stroke = get("stroke").unwrap_or("solid");
    let width = get("stroke-width").and_then(emu).unwrap_or(0).max(6350);
    let line = get("stroke-color").and_then(color).unwrap_or([0; 3]);
    let own = fill(look).or_else(|| get("fill-color").and_then(color));
    Shape {
        fill: own.filter(|_| !is_line && get("fill") != Some("none")),
        line: (stroke != "none").then_some((line, width)),
        dash: (stroke == "dash").then_some("dash"),
        insets: insets(look, 0),
        align: text_place(look),
        ..Shape::default()
    }
}
