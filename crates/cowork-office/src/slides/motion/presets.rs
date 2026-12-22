//! The effects that edits can make, written the way PowerPoint writes them.

use super::{Class, Effect, Part, Unit};
use crate::slides::xml::{Element, escape, snippet};

/// An effect people can choose, with its directions. The first direction is the usual one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectKind {
    pub name: &'static str,
    pub label: &'static str,
    pub class: Class,
    /// It also works backwards, to take a shape away.
    pub leaves: bool,
    /// PowerPoint's number.
    preset: u32,
    pub directions: &'static [Direction],
    /// Seconds that it usually takes.
    pub duration: f32,
    pub needs_color: bool,
}

/// The name of a direction or form, with PowerPoint's number for it.
pub type Direction = (&'static str, u32);

const NONE: &[Direction] = &[("", 0)];
const EDGES: &[Direction] = &[
    ("from_bottom", 4),
    ("from_left", 8),
    ("from_right", 2),
    ("from_top", 1),
    ("from_bottom_left", 12),
    ("from_bottom_right", 6),
    ("from_top_left", 9),
    ("from_top_right", 3),
];
const SIDES: &[Direction] = &[
    ("from_bottom", 4),
    ("from_left", 8),
    ("from_right", 2),
    ("from_top", 1),
];
const HALVES: &[Direction] = &[
    ("vertical_in", 21),
    ("vertical_out", 37),
    ("horizontal_in", 26),
    ("horizontal_out", 42),
];
const LIES: &[Direction] = &[("horizontal", 10), ("vertical", 5)];
const WAYS: &[Direction] = &[("down", 0), ("up", 0), ("left", 0), ("right", 0)];

const fn both(
    name: &'static str,
    label: &'static str,
    preset: u32,
    directions: &'static [Direction],
    duration: f32,
) -> EffectKind {
    EffectKind {
        name,
        label,
        class: Class::Entrance,
        leaves: true,
        preset,
        directions,
        duration,
        needs_color: false,
    }
}

const fn only(
    class: Class,
    name: &'static str,
    label: &'static str,
    preset: u32,
    directions: &'static [Direction],
    duration: f32,
) -> EffectKind {
    EffectKind {
        name,
        label,
        class,
        leaves: false,
        preset,
        directions,
        duration,
        needs_color: false,
    }
}

const fn colored(name: &'static str, label: &'static str, preset: u32) -> EffectKind {
    EffectKind {
        needs_color: true,
        ..only(Class::Emphasis, name, label, preset, NONE, 2.0)
    }
}

/// Every effect. Those that bring a shape in come first.
pub const EFFECTS: &[EffectKind] = &[
    both("appear", "Appear", 1, NONE, 0.001),
    both("fade", "Fade", 10, NONE, 0.5),
    both("fly", "Fly", 2, EDGES, 0.5),
    both("float", "Float", 42, &[("up", 0), ("down", 0)], 1.0),
    both("wipe", "Wipe", 22, SIDES, 0.5),
    both("split", "Split", 16, HALVES, 0.5),
    both(
        "wheel",
        "Wheel",
        21,
        &[("1", 1), ("2", 2), ("3", 3), ("4", 4), ("8", 8)],
        2.0,
    ),
    both("circle", "Circle", 6, &[("in", 16), ("out", 32)], 2.0),
    both("box", "Box", 4, &[("in", 16), ("out", 32)], 2.0),
    both("diamond", "Diamond", 8, &[("in", 16), ("out", 32)], 2.0),
    both("plus", "Plus", 13, &[("in", 16), ("out", 32)], 2.0),
    both("random_bars", "Random bars", 14, LIES, 0.5),
    both("blinds", "Blinds", 3, LIES, 0.5),
    both(
        "checkerboard",
        "Checkerboard",
        5,
        &[("across", 10), ("down", 5)],
        0.5,
    ),
    both("dissolve", "Dissolve", 9, NONE, 0.5),
    both(
        "zoom",
        "Zoom",
        53,
        &[("object_center", 16), ("slide_center", 528)],
        0.5,
    ),
    both("grow_turn", "Grow and turn", 31, NONE, 1.0),
    both("swivel", "Swivel", 45, NONE, 2.0),
    only(Class::Entrance, "bounce", "Bounce", 26, NONE, 2.0),
    only(Class::Emphasis, "pulse", "Pulse", 26, NONE, 0.5),
    only(
        Class::Emphasis,
        "spin",
        "Spin",
        8,
        &[("clockwise", 0), ("counterclockwise", 0)],
        2.0,
    ),
    only(
        Class::Emphasis,
        "grow_shrink",
        "Grow or shrink",
        6,
        NONE,
        2.0,
    ),
    only(Class::Emphasis, "teeter", "Teeter", 32, NONE, 1.0),
    only(
        Class::Emphasis,
        "transparency",
        "Transparency",
        9,
        NONE,
        0.001,
    ),
    colored("fill_color", "Fill color", 1),
    colored("line_color", "Line color", 7),
    colored("font_color", "Font color", 3),
    colored("object_color", "Object color", 19),
    EffectKind {
        duration: 0.5,
        ..colored("color_pulse", "Color pulse", 27)
    },
    only(Class::Emphasis, "darken", "Darken", 24, NONE, 0.5),
    only(Class::Emphasis, "lighten", "Lighten", 30, NONE, 0.5),
    only(Class::Emphasis, "desaturate", "Desaturate", 25, NONE, 0.5),
    only(
        Class::Emphasis,
        "complementary_color",
        "Complementary color",
        21,
        NONE,
        0.5,
    ),
    only(Class::Emphasis, "underline", "Underline", 18, NONE, 0.5),
    only(Class::Emphasis, "bold_flash", "Bold flash", 10, NONE, 1.0),
    only(Class::Emphasis, "bold_reveal", "Bold reveal", 15, NONE, 0.5),
    only(Class::Emphasis, "wave", "Wave", 34, NONE, 0.5),
    only(Class::Path, "line", "Line", 42, WAYS, 2.0),
    only(Class::Path, "arc", "Arc", 37, WAYS, 2.0),
    only(Class::Path, "circle_path", "Circle", 1, NONE, 2.0),
    only(Class::Path, "custom_path", "Custom path", 0, NONE, 2.0),
];

/// Every direction, for tool descriptions.
pub const DIRECTIONS: &str = "fly, wipe: from_bottom, from_left, from_right, from_top (fly also from_top_left and the other corners); float, line, arc: up, down (line and arc also left, right); split: vertical_in, vertical_out, horizontal_in, horizontal_out; circle, box, diamond, plus: in, out; random_bars, blinds: horizontal, vertical; checkerboard: across, down; wheel: 1, 2, 3, 4, 8 spokes; zoom: object_center, slide_center; spin: clockwise, counterclockwise";

impl EffectKind {
    /// Finds an effect by name for a class. Without a class it is the one the name stands for.
    pub fn find(name: &str, class: Option<Class>) -> Option<Self> {
        let own = EFFECTS.iter().filter(|kind| kind.name == name);
        own.copied().find(|kind| match class {
            None => true,
            Some(Class::Exit) => kind.leaves,
            Some(class) => kind.class == class,
        })
    }

    /// Whether it can swing around its end, as in PowerPoint.
    pub fn can_bounce(self) -> bool {
        self.class == Class::Path || matches!(self.name, "fly" | "spin" | "grow_shrink")
    }

    /// How it usually goes through a text, with the share of its time between two starts.
    pub(crate) fn spread(self) -> Option<(Unit, f32)> {
        match self.name {
            "underline" | "bold_reveal" => Some((Unit::Letter, 0.04)),
            "wave" => Some((Unit::Letter, 0.1)),
            _ => None,
        }
    }

    /// The effect a file uses, with its direction.
    pub fn of(effect: &Effect) -> Option<(Self, &'static str)> {
        let preset = effect.preset?;
        let is_leaving = effect.class == Class::Exit;
        // Some ways of one effect have numbers of their own.
        let (preset, own) = match (effect.class, preset) {
            (Class::Path, 42) => (42, Some("down")),
            (Class::Path, 64) => (42, Some("up")),
            (Class::Path, 35) => (42, Some("left")),
            (Class::Path, 63) => (42, Some("right")),
            (Class::Path, 37) => (37, Some("down")),
            (Class::Path, 44) => (37, Some("up")),
            (Class::Path, 51) => (37, Some("left")),
            (Class::Path, 58) => (37, Some("right")),
            // Floating out goes on in the same direction.
            (Class::Entrance, 42) | (Class::Exit, 47) => (42, Some("up")),
            (Class::Entrance, 47) | (Class::Exit, 42) => (42, Some("down")),
            _ => (preset, None),
        };
        let kind = EFFECTS.iter().find(|kind| {
            kind.preset == preset
                && if is_leaving {
                    kind.leaves
                } else {
                    kind.class == effect.class
                }
        })?;
        let direction = own.or_else(|| {
            let turns_back = kind.name == "spin" && effect.turns_back();
            if turns_back {
                return Some("counterclockwise");
            }
            let own = kind.directions.iter().find(|(_, n)| *n == effect.subtype);
            own.or(kind.directions.first()).map(|(name, _)| *name)
        });
        Some((*kind, direction.unwrap_or_default()))
    }
}

/// How an effect should be, apart from when it starts.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Wish {
    pub kind: EffectKind,
    pub class: Class,
    pub direction: &'static str,
    pub seconds: f32,
    /// A color element.
    pub color: Option<Element>,
    /// How far it grows or turns, or how clear it gets.
    pub amount: Option<f32>,
    /// For a path that was drawn by hand.
    pub path: Option<String>,
}

/// Writes basic steps for one part of a shape.
struct Pen<'a> {
    target: &'a str,
    out: String,
}

fn ms(seconds: f32) -> i64 {
    (f64::from(seconds) * 1000.0).round().max(1.0) as i64
}

impl Pen<'_> {
    fn common(&self, node: &str, names: &[&str]) -> String {
        let names: String = names
            .iter()
            .map(|n| format!("<p:attrName>{n}</p:attrName>"))
            .collect();
        let names = if names.is_empty() {
            names
        } else {
            format!("<p:attrNameLst>{names}</p:attrNameLst>")
        };
        format!(
            "<p:cTn {node}</p:cTn><p:tgtEl>{}</p:tgtEl>{names}",
            self.target
        )
    }

    /// The attributes and start of a time node.
    fn node(seconds: f32, delay: f32, more: &str) -> String {
        let wait = (delay > 0.0).then(|| {
            format!(
                r#"<p:stCondLst><p:cond delay="{}"/></p:stCondLst>"#,
                ms(delay)
            )
        });
        format!(
            r#"id="0" dur="{}"{more}>{}"#,
            ms(seconds),
            wait.unwrap_or_default()
        )
    }

    fn set(&mut self, name: &str, value: &str, delay: f32) {
        let node = format!(
            r#"id="0" dur="1" fill="hold"><p:stCondLst><p:cond delay="{}"/></p:stCondLst>"#,
            if delay > 0.0 { ms(delay) } else { 0 }
        );
        let common = self.common(&node, &[name]);
        self.out.push_str(&format!(
            r#"<p:set><p:cBhvr>{common}</p:cBhvr><p:to><p:strVal val="{value}"/></p:to></p:set>"#
        ));
    }

    fn filter(&mut self, filter: &str, opens: bool, seconds: f32, delay: f32) {
        let common = self.common(&Self::node(seconds, delay, ""), &[]);
        let way = if opens { "in" } else { "out" };
        self.out.push_str(&format!(
            r#"<p:animEffect transition="{way}" filter="{filter}"><p:cBhvr>{common}</p:cBhvr></p:animEffect>"#
        ));
    }

    /// Moves a number from one formula to another. `around` turns numbers into places.
    fn value(
        &mut self,
        name: &str,
        (from, to): (&str, &str),
        around: Option<&str>,
        seconds: f32,
        delay: f32,
    ) {
        let common = self.common(&Self::node(seconds, delay, r#" fill="hold""#), &[name]);
        let key = |at: u32, value: &str, around: Option<&str>| {
            let around = around
                .map(|f| format!(r#" fmla="{f}""#))
                .unwrap_or_default();
            let value = match value.parse::<f32>() {
                Ok(_) => format!(r#"<p:fltVal val="{value}"/>"#),
                Err(_) => format!(r#"<p:strVal val="{value}"/>"#),
            };
            format!(r#"<p:tav tm="{at}"{around}><p:val>{value}</p:val></p:tav>"#)
        };
        let keys = key(0, from, around) + &key(100_000, to, None);
        self.out.push_str(&format!(
            r#"<p:anim calcmode="lin" valueType="num"><p:cBhvr additive="base">{common}</p:cBhvr><p:tavLst>{keys}</p:tavLst></p:anim>"#
        ));
    }

    fn scale(&mut self, how: &str, (x, y): (f32, f32), seconds: f32, delay: f32, more: &str) {
        let common = self.common(&Self::node(seconds, delay, more), &[]);
        let (x, y) = (x * 100_000.0, y * 100_000.0);
        self.out.push_str(&format!(
            r#"<p:animScale><p:cBhvr>{common}</p:cBhvr><p:{how} x="{x:.0}" y="{y:.0}"/></p:animScale>"#
        ));
    }

    fn turn(&mut self, degrees: f32, seconds: f32, delay: f32) {
        let common = self.common(&Self::node(seconds, delay, r#" fill="hold""#), &["r"]);
        self.out.push_str(&format!(
            r#"<p:animRot by="{:.0}"><p:cBhvr>{common}</p:cBhvr></p:animRot>"#,
            degrees * 60_000.0
        ));
    }

    fn color(&mut self, name: &str, color: &Element, seconds: f32, more: &str) {
        let common = self.common(&Self::node(seconds, 0.0, more), &[name]);
        self.out.push_str(&format!(
            r#"<p:animClr clrSpc="rgb" dir="cw"><p:cBhvr>{common}</p:cBhvr><p:to>{}</p:to></p:animClr>"#,
            color.to_xml()
        ));
    }

    /// Changes all colors of a shape from what they are: the turn around the color wheel, the
    /// saturation, and the light, in the file's units.
    fn tint(&mut self, (h, s, l): (i32, i32, i32), seconds: f32) {
        for name in ["style.color", "fillcolor", "stroke.color"] {
            let common = self.common(&Self::node(seconds, 0.0, r#" fill="hold""#), &[name]);
            self.out.push_str(&format!(
                r#"<p:animClr clrSpc="hsl" dir="cw"><p:cBhvr>{common}</p:cBhvr><p:by><p:hsl h="{h}" s="{s}" l="{l}"/></p:by></p:animClr>"#
            ));
        }
        self.set("fill.type", "solid", 0.0);
    }

    /// Changes the form of letters and keeps it.
    fn style(&mut self, name: &str, value: &str, seconds: f32) {
        let common = self.common(&Self::node(seconds, 0.0, r#" fill="hold""#), &[name]);
        self.out.push_str(&format!(
            r#"<p:set><p:cBhvr override="childStyle">{common}</p:cBhvr><p:to><p:strVal val="{value}"/></p:to></p:set>"#
        ));
    }
}

/// The path of a movement with a name, a quarter of the slide long.
fn named_path(kind: &str, direction: &str) -> String {
    let (across, down) = match direction {
        "up" => (0.0, -0.25),
        "left" => (-0.25, 0.0),
        "right" => (0.25, 0.0),
        _ => (0.0, 0.25),
    };
    match (kind, direction) {
        ("line", _) => format!("M 0 0 L {across} {down} E"),
        ("arc", "up") => "M 0 0 C 0 -0.069 0.056 -0.125 0.125 -0.125 C 0.194 -0.125 0.25 -0.069 0.25 0 E".into(),
        ("arc", "left") => "M 0 0 C -0.069 0 -0.125 0.056 -0.125 0.125 C -0.125 0.194 -0.069 0.25 0 0.25 E".into(),
        ("arc", "right") => "M 0 0 C 0.069 0 0.125 0.056 0.125 0.125 C 0.125 0.194 0.069 0.25 0 0.25 E".into(),
        ("arc", _) => "M 0 0 C 0 0.069 0.056 0.125 0.125 0.125 C 0.194 0.125 0.25 0.069 0.25 0 E".into(),
        _ => "M 0 0 C 0.069 0 0.125 0.056 0.125 0.125 C 0.125 0.194 0.069 0.25 0 0.25 C -0.069 0.25 -0.125 0.194 -0.125 0.125 C -0.125 0.056 -0.069 0 0 0 Z E".into(),
    }
}

/// The XML of the shape part that an effect works on.
fn target_xml(shape: &str, part: Part) -> String {
    let shape = escape(shape);
    match part {
        Part::Whole => format!(r#"<p:spTgt spid="{shape}"/>"#),
        Part::Body => format!(r#"<p:spTgt spid="{shape}"><p:bg/></p:spTgt>"#),
        Part::Paragraphs(from, to) => format!(
            r#"<p:spTgt spid="{shape}"><p:txEl><p:pRg st="{from}" end="{to}"/></p:txEl></p:spTgt>"#
        ),
        Part::Letters(from, to) => format!(
            r#"<p:spTgt spid="{shape}"><p:txEl><p:charRg st="{from}" end="{to}"/></p:txEl></p:spTgt>"#
        ),
    }
}

impl Wish {
    pub fn new(kind: EffectKind, class: Class) -> Self {
        Self {
            kind,
            class,
            direction: kind.directions[0].0,
            seconds: kind.duration,
            color: None,
            amount: None,
            path: None,
        }
    }

    /// What an effect in a file asks for, when it is one of those known here.
    pub fn of(effect: &Effect, node: &Element) -> Option<Self> {
        let (kind, direction) = EffectKind::of(effect)?;
        let color = node
            .find("animClr")
            .and_then(|e| e.child("to")?.elements().next().cloned());
        let path = node
            .find("animMotion")
            .and_then(|e| e.attr("path"))
            .map(str::to_owned);
        Some(Self {
            direction,
            seconds: effect.pace.duration,
            color,
            amount: effect.amount(),
            path: path.filter(|_| kind.name == "custom_path"),
            ..Self::new(kind, effect.class)
        })
    }

    /// PowerPoint's numbers for the effect and its direction.
    pub fn numbers(&self) -> (u32, u32) {
        let is_leaving = self.class == Class::Exit;
        let preset = match (self.kind.name, self.direction) {
            ("float", "up") => {
                if is_leaving {
                    47
                } else {
                    42
                }
            }
            ("float", _) => {
                if is_leaving {
                    42
                } else {
                    47
                }
            }
            ("line", "up") => 64,
            ("line", "left") => 35,
            ("line", "right") => 63,
            ("arc", "up") => 44,
            ("arc", "left") => 51,
            ("arc", "right") => 58,
            _ => self.kind.preset,
        };
        let subtype = self
            .kind
            .directions
            .iter()
            .find(|(name, _)| *name == self.direction);
        (preset, subtype.map_or(0, |(_, n)| *n))
    }

    /// The basic steps of the effect for one part of a shape.
    pub fn steps(&self, shape: &str, part: Part) -> Result<Vec<Element>, String> {
        let target = target_xml(shape, part);
        let mut pen = Pen {
            target: &target,
            out: String::new(),
        };
        let all = self.seconds.max(0.001);
        match self.class {
            Class::Entrance => {
                pen.set("style.visibility", "visible", 0.0);
                self.come_or_go(&mut pen, all, true);
            }
            Class::Exit => {
                self.come_or_go(&mut pen, all, false);
                pen.set(
                    "style.visibility",
                    "hidden",
                    if self.kind.name == "appear" {
                        0.0
                    } else {
                        all - 0.001
                    },
                );
            }
            _ => self.stay(&mut pen, all)?,
        }
        let list = snippet(&format!("<p:childTnLst>{}</p:childTnLst>", pen.out))?;
        Ok(list.elements().cloned().collect())
    }

    fn come_or_go(&self, pen: &mut Pen<'_>, all: f32, comes: bool) {
        let direction = self.direction;
        // From somewhere to the shape's own value, or away from what it is now.
        let slide = |pen: &mut Pen<'_>, name: &str, far: &str| {
            if comes {
                pen.value(name, (far, &format!("#{name}")), None, all, 0.0);
            } else {
                pen.value(name, (name, &far.replace('#', "")), None, all, 0.0);
            }
        };
        let filter = match self.kind.name {
            "appear" => return,
            "fly" => {
                let x = if direction.ends_with("left") {
                    "0-#ppt_w/2"
                } else if direction.ends_with("right") {
                    "1+#ppt_w/2"
                } else {
                    "#ppt_x"
                };
                let y = if direction.starts_with("from_bottom") {
                    "1+#ppt_h/2"
                } else if direction.starts_with("from_top") {
                    "0-#ppt_h/2"
                } else {
                    "#ppt_y"
                };
                slide(pen, "ppt_x", x);
                slide(pen, "ppt_y", y);
                return;
            }
            "float" => {
                let starts_below = (direction == "up") == comes;
                slide(
                    pen,
                    "ppt_y",
                    if starts_below {
                        "#ppt_y+.1"
                    } else {
                        "#ppt_y-.1"
                    },
                );
                "fade".to_owned()
            }
            "zoom" => {
                slide(pen, "ppt_w", "0");
                slide(pen, "ppt_h", "0");
                if direction == "slide_center" {
                    slide(pen, "ppt_x", "0.5");
                    slide(pen, "ppt_y", "0.5");
                }
                "fade".to_owned()
            }
            "grow_turn" => {
                slide(pen, "ppt_w", "0");
                slide(pen, "ppt_h", "0");
                let turn = if comes { ("90", "0") } else { ("0", "90") };
                pen.value("style.rotation", turn, None, all, 0.0);
                "fade".to_owned()
            }
            "swivel" => {
                let way = if comes { ("0", "1") } else { ("1", "0") };
                pen.value("ppt_w", way, Some("#ppt_w*sin(2.5*pi*$)"), all, 0.0);
                "fade".to_owned()
            }
            "bounce" => {
                bounce(pen, all / 2.0);
                return;
            }
            "wipe" => format!(
                "wipe({})",
                match direction {
                    "from_left" => "left",
                    "from_right" => "right",
                    "from_top" => "up",
                    _ => "down",
                }
            ),
            "split" => format!(
                "barn({})",
                match direction {
                    "vertical_out" => "outVertical",
                    "horizontal_in" => "inHorizontal",
                    "horizontal_out" => "outHorizontal",
                    _ => "inVertical",
                }
            ),
            "random_bars" => format!("randombar({direction})"),
            "wheel" | "circle" | "box" | "diamond" | "plus" | "blinds" | "checkerboard" => {
                format!("{}({direction})", self.kind.name)
            }
            other => other.to_owned(),
        };
        pen.filter(&filter, comes, all, 0.0);
    }

    fn stay(&self, pen: &mut Pen<'_>, all: f32) -> Result<(), String> {
        let hold = r#" fill="hold""#;
        match self.kind.name {
            "pulse" => {
                let bends = r#" tmFilter="0, 0; .2, .5; .8, .5; 1, 0""#;
                let common = pen.common(&Pen::node(all, 0.0, bends), &[]);
                pen.out.push_str(&format!(
                    r#"<p:animEffect transition="out" filter="fade"><p:cBhvr>{common}</p:cBhvr></p:animEffect>"#
                ));
                let back = r#" autoRev="1" fill="hold""#;
                pen.scale("by", (1.05, 1.05), all / 2.0, 0.0, back);
            }
            "spin" => {
                let turn = self.amount.unwrap_or(360.0);
                let sign = if self.direction == "counterclockwise" {
                    -1.0
                } else {
                    1.0
                };
                pen.turn(turn * sign, all, 0.0);
            }
            "grow_shrink" => {
                let size = self.amount.unwrap_or(150.0) / 100.0;
                pen.scale("by", (size, size), all, 0.0, hold);
            }
            "teeter" => {
                let part = all / 10.0;
                for (degrees, long, wait) in [
                    (2.0, 1.0, 0.0),
                    (-4.0, 2.0, 2.0),
                    (4.0, 2.0, 4.0),
                    (-4.0, 2.0, 6.0),
                    (2.0, 2.0, 8.0),
                ] {
                    pen.turn(degrees, part * long, part * wait);
                }
            }
            "transparency" => {
                let opacity = 1.0 - self.amount.unwrap_or(50.0).clamp(0.0, 100.0) / 100.0;
                let opacity = format!("{:.2}", opacity);
                let endless = r#"id="0" dur="indefinite">"#;
                let common = pen.common(endless, &["style.opacity"]);
                pen.out.push_str(&format!(
                    r#"<p:set><p:cBhvr>{common}</p:cBhvr><p:to><p:strVal val="{opacity}"/></p:to></p:set>"#
                ));
                let common = pen.common(endless, &[]);
                pen.out.push_str(&format!(
                    r#"<p:animEffect filter="image" prLst="opacity: {opacity}"><p:cBhvr rctx="IE">{common}</p:cBhvr></p:animEffect>"#
                ));
            }
            "fill_color" | "line_color" | "font_color" => {
                let color = self
                    .color
                    .as_ref()
                    .ok_or("'color' is required for this effect.")?;
                let (name, on) = match self.kind.name {
                    "fill_color" => ("fillcolor", Some("fill.on")),
                    "line_color" => ("stroke.color", Some("stroke.on")),
                    _ => ("style.color", None),
                };
                pen.color(name, color, all, hold);
                if self.kind.name == "fill_color" {
                    pen.set("fill.type", "solid", 0.0);
                }
                if let Some(on) = on {
                    pen.set(on, "true", 0.0);
                }
            }
            "object_color" | "color_pulse" => {
                let color = self
                    .color
                    .as_ref()
                    .ok_or("'color' is required for this effect.")?;
                let (seconds, more) = match self.kind.name {
                    "color_pulse" => (all / 2.0, r#" autoRev="1" fill="remove""#),
                    _ => (all, hold),
                };
                for name in ["style.color", "fillcolor", "stroke.color"] {
                    pen.color(name, color, seconds, more);
                }
            }
            "darken" => pen.tint((0, -12_549, -25_098), all),
            "lighten" => pen.tint((0, 12_549, 25_098), all),
            "desaturate" => pen.tint((0, -70_588, 0), all),
            "complementary_color" => pen.tint((7_200_000, 0, 0), all),
            "underline" => pen.style("style.textDecorationUnderline", "true", all),
            "bold_reveal" => pen.style("style.fontWeight", "bold", all),
            "bold_flash" => {
                let node = Pen::node(all, 0.0, "");
                let common = pen.common(&node, &["style.fontWeight"]);
                let keys = [
                    (0, "normal"),
                    (50_000, "bold"),
                    (60_000, "normal"),
                    (100_000, "normal"),
                ];
                let keys = keys.map(|(at, value)| {
                    format!(r#"<p:tav tm="{at}"><p:val><p:strVal val="{value}"/></p:val></p:tav>"#)
                });
                pen.out.push_str(&format!(
                    r#"<p:anim calcmode="discrete" valueType="str"><p:cBhvr override="childStyle">{common}</p:cBhvr><p:tavLst>{}</p:tavLst></p:anim>"#,
                    keys.concat()
                ));
            }
            "wave" => {
                let swing = r#" accel="50000" decel="50000" autoRev="1" fill="hold""#;
                let common = pen.common(&Pen::node(all / 2.0, 0.0, swing), &["ppt_x", "ppt_y"]);
                pen.out.push_str(&format!(
                    r#"<p:animMotion origin="layout" path="M 0 0 L 0 -0.07213" pathEditMode="relative" ptsTypes=""><p:cBhvr>{common}</p:cBhvr></p:animMotion>"#
                ));
                for (degrees, wait) in [(25.0, 0.0), (-25.0, 0.25), (-25.0, 0.5), (25.0, 0.75)] {
                    pen.turn(degrees, all / 4.0, all * wait);
                }
            }
            kind => {
                let path = match &self.path {
                    Some(path) => path.clone(),
                    None if kind == "custom_path" => {
                        return Err("'path' is required for a custom path.".into());
                    }
                    None => named_path(kind, self.direction),
                };
                let common = pen.common(&Pen::node(all, 0.0, hold), &["ppt_x", "ppt_y"]);
                pen.out.push_str(&format!(
                    r#"<p:animMotion origin="layout" path="{}" pathEditMode="relative" rAng="0" ptsTypes=""><p:cBhvr>{common}</p:cBhvr></p:animMotion>"#,
                    escape(&path)
                ));
            }
        }
        Ok(())
    }
}

/// Falls in from the left, touching down four times. `k` stretches the usual two seconds.
fn bounce(pen: &mut Pen<'_>, k: f32) {
    pen.filter("wipe(down)", true, 0.58 * k, 0.0);
    pen.value("ppt_x", ("#ppt_x-0.25", "#ppt_x"), None, 1.822 * k, 0.0);
    for (from, part, seconds, wait) in [
        ("0.5", 3, 0.664, 0.0),
        ("0", 9, 0.664, 0.664),
        ("0", 27, 0.332, 1.324),
        ("0", 81, 0.164, 1.656),
    ] {
        let around = format!("#ppt_y-sin(pi*$)/{part}");
        pen.value("ppt_y", (from, "1"), Some(&around), seconds * k, wait * k);
    }
    for (height, wait) in [(0.6, 0.65), (0.8, 1.312), (0.9, 1.642), (0.95, 1.808)] {
        pen.scale("to", (1.0, height), 0.026 * k, wait * k, "");
        pen.scale(
            "to",
            (1.0, 1.0),
            0.166 * k,
            (wait + 0.026) * k,
            r#" decel="50000""#,
        );
    }
}
