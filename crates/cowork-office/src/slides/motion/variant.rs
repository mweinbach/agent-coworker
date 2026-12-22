//! What effects change about how a shape is drawn: its colors, and the form of its letters.

use std::collections::HashMap;

use super::{Act, Change, Paint, Part, Timeline};
use crate::render::{Color, Fill};
use crate::slides::theme::{Scheme, from_hsl, to_hsl};
use crate::slides::xml::{Element, snippet};

/// Pictures of one shape in other looks.
const MAX_VARIANTS: usize = 24;
/// Parts that change their looks by themselves on one slide.
const MAX_PARTS: usize = 200;

/// How a color changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tint {
    To(Color),
    /// Degrees around the color wheel, and what is added to the saturation and the light.
    By(f32, f32, f32),
    /// Added to red, green, and blue.
    Add(f32, f32, f32),
}

impl Tint {
    /// Reads the end of `p:animClr` and `p:set`.
    pub(super) fn read(e: &Element, scheme: &Scheme) -> Option<Self> {
        if let Some(to) = e.child("to") {
            return scheme.child_color(to, None).map(Self::To);
        }
        let by = e.child("by")?.elements().next()?;
        let share = |name: &str| Some((by.num(name)? / 100_000.0).clamp(-1.0, 1.0));
        match by.local() {
            "hsl" => {
                let turn = (by.num("h")? / 60_000.0).clamp(-3600.0, 3600.0);
                Some(Self::By(turn, share("s")?, share("l")?))
            }
            "rgb" => Some(Self::Add(share("r")?, share("g")?, share("b")?)),
            _ => None,
        }
    }

    pub fn of(self, color: Color) -> Color {
        match self {
            Self::To(to) => to,
            Self::By(turn, saturation, light) => {
                let (h, s, l) = to_hsl(color);
                from_hsl(h + turn, s + saturation, l + light, color.a)
            }
            Self::Add(r, g, b) => {
                let add = |own: u8, by: f32| (f32::from(own) + by * 255.0).round() as u8;
                Color {
                    r: add(color.r, r),
                    g: add(color.g, g),
                    b: add(color.b, b),
                    a: color.a,
                }
            }
        }
    }

    /// This change on top of an earlier one.
    fn after(self, before: Option<Self>) -> Self {
        match (self, before) {
            (Self::To(_), _) | (_, None) => self,
            (_, Some(Self::To(color))) => Self::To(self.of(color)),
            (Self::By(a, b, c), Some(Self::By(d, e, f))) => Self::By(a + d, b + e, c + f),
            (Self::Add(a, b, c), Some(Self::Add(d, e, f))) => Self::Add(a + d, b + e, c + f),
            // Two kinds of changes don't add up. The later one counts.
            _ => self,
        }
    }

    /// The same for a whole area. One new color covers a gradient or a picture.
    pub fn fill(self, fill: &Fill) -> Fill {
        let mut out = fill.clone();
        match (&mut out, self) {
            (_, Self::To(to)) => return Fill::Solid(to),
            (Fill::Solid(color), _) => *color = self.of(*color),
            (Fill::Linear { stops, .. } | Fill::Radial { stops, .. }, _) => {
                for stop in stops {
                    stop.color = self.of(stop.color);
                }
            }
            (Fill::Tile { .. }, _) => {}
        }
        out
    }
}

/// Another form of the letters of a text.
#[derive(Debug, Clone, PartialEq)]
pub enum Style {
    Bold(bool),
    Italic(bool),
    Underline(bool),
    /// Against the size it has.
    Size(f32),
    Font(String),
}

impl Style {
    /// Reads what `p:set` and `p:anim` say about an attribute.
    pub(super) fn read(name: &str, value: &str) -> Option<Self> {
        let value = value.trim();
        Some(match name {
            "style.fontWeight" => Self::Bold(value.starts_with("bold") || value == "700"),
            "style.fontStyle" => Self::Italic(value != "normal"),
            "style.textDecorationUnderline" => Self::Underline(value != "false"),
            "style.fontSize" => {
                let size = value.parse::<f32>().ok().filter(|n| n.is_finite())?;
                Self::Size(size.clamp(0.05, 4.0))
            }
            "style.fontFamily" if !value.is_empty() && value.len() < 200 => {
                Self::Font(value.to_owned())
            }
            _ => return None,
        })
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Bold(_) => 0,
            Self::Italic(_) => 1,
            Self::Underline(_) => 2,
            Self::Size(_) => 3,
            Self::Font(_) => 4,
        }
    }

    /// Gives all text of a shape this form.
    pub(crate) fn write(&self, shape: &mut Element) {
        let Some(body) = shape.child_mut("txBody") else {
            return;
        };
        if let Self::Size(size) = self {
            let props = body.ensure("a:bodyPr", &[]);
            let old = props.child("normAutofit").and_then(|e| e.attr("fontScale"));
            let old = old.and_then(crate::slides::theme::percent).unwrap_or(1.0);
            props.remove_any(&["noAutofit", "normAutofit", "spAutoFit"]);
            let scale = format!("{:.0}", old * size * 100_000.0);
            let fit = Element::new("a:normAutofit").with(&[("fontScale", &scale)]);
            props.insert_after(&["prstTxWarp"], fit);
            return;
        }
        body.walk_mut(&mut |e| {
            if !matches!(e.local(), "r" | "fld") {
                return;
            }
            let props = e.ensure("a:rPr", &[]);
            let switch = |on: &bool| if *on { "1" } else { "0" };
            match self {
                Self::Bold(on) => props.set("b", switch(on)),
                Self::Italic(on) => props.set("i", switch(on)),
                Self::Underline(on) => props.set("u", if *on { "sng" } else { "none" }),
                Self::Font(name) => {
                    props.remove("latin");
                    let name = crate::slides::xml::escape(name);
                    if let Ok(font) = snippet(&format!(r#"<a:latin typeface="{name}"/>"#)) {
                        let before = [
                            "ln",
                            "noFill",
                            "solidFill",
                            "gradFill",
                            "blipFill",
                            "pattFill",
                            "effectLst",
                            "highlight",
                            "uLnTx",
                            "uLn",
                            "uFillTx",
                            "uFill",
                        ];
                        props.insert_after(&before, font);
                    }
                }
                Self::Size(_) => {}
            }
        });
    }
}

/// One way in which a shape is drawn differently.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Variant {
    /// The forms of its letters, at most one of each kind, in a fixed order.
    pub styles: Vec<Style>,
    pub color: Option<(Paint, Tint)>,
}

/// What a shape looks like at a moment, apart from its place.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dress {
    pub styles: Vec<Style>,
    /// The forms from before while the letters go over to new ones, and how much of the new shows.
    pub before: Option<(Vec<Style>, f32)>,
    /// Other colors, with how much of them shows. Later ones cover earlier ones.
    pub colors: Vec<(Paint, Tint, f32)>,
}

/// The forms with another one, in place of one of its kind.
fn with(styles: &[Style], style: &Style) -> Vec<Style> {
    let mut out: Vec<Style> = styles.to_vec();
    out.retain(|own| own.rank() != style.rank());
    out.push(style.clone());
    out.sort_by_key(Style::rank);
    out
}

impl Dress {
    pub(super) fn restyle(&mut self, style: &Style, share: f32) {
        let styles = with(&self.styles, style);
        self.before = (share < 1.0).then(|| (self.styles.clone(), share.max(0.0)));
        self.styles = styles;
    }

    pub(super) fn recolor(&mut self, paint: Paint, tint: Tint, share: f32) {
        if share <= 0.0 {
            return;
        }
        let own = |color: &&(Paint, Tint, f32)| color.0 == paint;
        let old = self.colors.iter().filter(own).find(|c| c.2 >= 1.0);
        let tint = tint.after(old.map(|c| c.1));
        // A color that is all there stays below the next one.
        self.colors
            .retain(|c| c.0 != paint || c.2 >= 1.0 && share < 1.0);
        self.colors.push((paint, tint, share.min(1.0)));
        // The outline is drawn over the inside, and the text over both.
        self.colors.sort_by_key(|(paint, ..)| match paint {
            Paint::Fill => 0,
            Paint::Line => 1,
            Paint::Text => 2,
        });
    }

    /// The looks of a part inside of a shape that has some of its own.
    #[must_use]
    pub fn over(&self, outer: &Self) -> Self {
        let on = |below: &[Style], styles: &[Style]| {
            let styles = styles.iter();
            styles.fold(below.to_vec(), |all, style| with(&all, style))
        };
        let mut out = Self {
            styles: on(&outer.styles, &self.styles),
            before: match (&self.before, &outer.before) {
                (Some((before, share)), _) => Some((on(&outer.styles, before), *share)),
                (None, Some((before, share))) => Some((on(before, &self.styles), *share)),
                (None, None) => None,
            },
            colors: outer.colors.clone(),
        };
        for (paint, tint, share) in &self.colors {
            out.recolor(*paint, *tint, *share);
        }
        out
    }

    /// The pictures that this needs.
    fn variants(&self) -> impl Iterator<Item = Variant> {
        let colors = self.colors.iter().map(|(paint, tint, _)| (*paint, *tint));
        let plain = (!self.styles.is_empty()).then_some(None);
        plain
            .into_iter()
            .chain(colors.map(Some))
            .map(|color| Variant {
                styles: self.styles.clone(),
                color,
            })
    }
}

fn wear(act: &Act, dress: &mut Dress) -> bool {
    match &act.change {
        Change::Color { paint, to, .. } => dress.recolor(*paint, *to, 1.0),
        Change::Style { to, .. } => dress.restyle(to, 1.0),
        _ => return false,
    }
    true
}

/// The looks that a part takes on, one after another.
fn of_part(timeline: &Timeline, shape: &str, part: Part, out: &mut Vec<Variant>) {
    let mut now = Dress::default();
    let own = timeline.effects().filter(|e| e.shape == shape);
    for effect in own.filter(|e| e.part == part || e.part == Part::Whole) {
        let mut acts: Vec<&Act> = effect.acts.iter().collect();
        acts.sort_by(|a, b| a.begin.total_cmp(&b.begin));
        let mut during = now.clone();
        for act in acts.into_iter().chain(&effect.after) {
            if !wear(act, &mut during) {
                continue;
            }
            for variant in during.variants() {
                if !out.contains(&variant) && out.len() < MAX_VARIANTS {
                    out.push(variant);
                }
            }
            // What goes back at its end is not there for the next one.
            if !effect.rewinds && act.at(f32::INFINITY) >= 1.0 {
                wear(act, &mut now);
            }
        }
    }
}

/// The looks that each shape takes on, so that they can be drawn before the show.
pub(crate) fn variants_of(timeline: &Timeline) -> HashMap<String, Vec<Variant>> {
    let mut out = HashMap::<String, Vec<Variant>>::new();
    let mut done: Vec<(&str, Part)> = Vec::new();
    for effect in timeline.effects() {
        let own = (effect.shape.as_str(), effect.part);
        let mut acts = effect.acts.iter().chain(&effect.after);
        let is_new = !done.contains(&own) && done.len() < MAX_PARTS;
        if is_new && acts.any(|act| wear(act, &mut Dress::default())) {
            done.push(own);
            let list = out.entry(effect.shape.clone()).or_default();
            of_part(timeline, own.0, own.1, list);
        }
    }
    out
}
