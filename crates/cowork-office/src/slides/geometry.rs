//! Shape outlines: the preset shapes of DrawingML and custom geometry.
//!
//! `presets.txt` holds one preset per line as `name|adjust defaults|guides|text box|paths`. Guides and
//! paths follow the formula language of ECMA-376 part 1, section 20.1.9, with `a+b`, `a-b`, and
//! `a*b/c` as shorthands. A path may start with `F:` (fill mode), `S:0` (no outline), and `W:` or
//! `H:` (its own coordinate size).

use std::collections::HashMap;
use std::sync::LazyLock;

use super::xml::Element;
use crate::render::{Path, PathBuilder, Rect, Transform};

const PRESETS: &str = include_str!("presets.txt");
const DEGREE: f64 = 60_000.0;
const MAX_GUIDES: usize = 2_000;
const MAX_COMMANDS: usize = 200_000;

/// Changes the shape's fill for one part of its outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shade {
    #[default]
    Normal,
    None,
    Lighten,
    LightenLess,
    Darken,
    DarkenLess,
}

#[derive(Debug, Clone)]
pub struct Outline {
    pub path: Path,
    pub shade: Shade,
    pub stroke: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Geometry {
    pub outlines: Vec<Outline>,
    /// Where text goes, or `None` for the whole shape.
    pub text: Option<Rect>,
}

struct Preset {
    adjusts: &'static str,
    guides: &'static str,
    text: &'static str,
    paths: &'static str,
}

static TABLE: LazyLock<HashMap<&'static str, Preset>> = LazyLock::new(|| {
    PRESETS
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('|');
            Some((
                fields.next()?,
                Preset {
                    adjusts: fields.next()?,
                    guides: fields.next()?,
                    text: fields.next()?,
                    paths: fields.next()?,
                },
            ))
        })
        .collect()
});

/// Presets drawn from code because their formulas repeat.
const COMPUTED: &[&str] = &[
    "star4",
    "star5",
    "star6",
    "star7",
    "star8",
    "star10",
    "star12",
    "star16",
    "star24",
    "star32",
    "pentagon",
    "heptagon",
    "decagon",
    "gear6",
    "gear9",
    "circularArrow",
    "leftCircularArrow",
    "leftRightCircularArrow",
    "curvedLeftArrow",
    "curvedUpArrow",
    "curvedDownArrow",
    "ribbon2",
    "ellipseRibbon",
    "ellipseRibbon2",
    "horizontalScroll",
    "callout1",
    "callout2",
    "callout3",
    "accentCallout1",
    "accentCallout2",
    "accentCallout3",
    "borderCallout1",
    "borderCallout2",
    "borderCallout3",
    "accentBorderCallout1",
    "accentBorderCallout2",
    "accentBorderCallout3",
];

pub fn is_preset(name: &str) -> bool {
    TABLE.contains_key(name) || COMPUTED.contains(&name)
}

/// Every preset name, for tools and tests.
pub fn preset_names() -> Vec<&'static str> {
    let mut names: Vec<_> = TABLE
        .keys()
        .copied()
        .chain(COMPUTED.iter().copied())
        .collect();
    names.sort_unstable();
    names
}

/// Adjust values from a shape's `avLst`.
pub type Adjusts = Vec<(String, f64)>;

pub fn read_adjusts(geometry: &Element) -> Adjusts {
    geometry
        .child("avLst")
        .map(|list| {
            list.named("gd")
                .take(64)
                .filter_map(|gd| {
                    let value = gd.attr("fmla")?.strip_prefix("val")?.trim();
                    Some((gd.attr("name")?.to_owned(), value.parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default()
}

struct Scope {
    values: HashMap<String, f64>,
}

impl Scope {
    fn new(w: f64, h: f64) -> Self {
        let mut values = HashMap::new();
        let ss = w.min(h);
        for (name, value) in [
            ("l", 0.0),
            ("t", 0.0),
            ("r", w),
            ("b", h),
            ("w", w),
            ("h", h),
            ("ss", ss),
            ("ls", w.max(h)),
            ("hc", w / 2.0),
            ("vc", h / 2.0),
            ("cd2", 180.0 * DEGREE),
            ("cd4", 90.0 * DEGREE),
            ("cd8", 45.0 * DEGREE),
            ("3cd4", 270.0 * DEGREE),
            ("3cd8", 135.0 * DEGREE),
            ("5cd8", 225.0 * DEGREE),
            ("7cd8", 315.0 * DEGREE),
        ] {
            values.insert(name.to_owned(), value);
        }
        for n in [2u8, 3, 4, 5, 6, 8, 10, 12, 16, 32] {
            values.insert(format!("wd{n}"), w / f64::from(n));
            values.insert(format!("hd{n}"), h / f64::from(n));
            values.insert(format!("ssd{n}"), ss / f64::from(n));
        }
        Self { values }
    }

    fn get(&self, name: &str) -> f64 {
        self.values
            .get(name)
            .copied()
            .or_else(|| name.parse().ok())
            .filter(|v: &f64| v.is_finite())
            .unwrap_or(0.0)
    }

    fn set(&mut self, name: &str, value: f64) {
        let value = if value.is_finite() { value } else { 0.0 };
        self.values.insert(name.to_owned(), value);
    }

    fn adjusts(&mut self, given: &Adjusts) {
        for (name, value) in given {
            self.set(name, *value);
            // Shapes with one handle call it either way.
            match name.as_str() {
                "adj" => self.set("adj1", *value),
                "adj1" if !given.iter().any(|(n, _)| n == "adj2") => self.set("adj", *value),
                _ => {}
            }
        }
    }

    fn formula(&self, formula: &str) -> f64 {
        let mut parts = formula.split_ascii_whitespace();
        let op = parts.next().unwrap_or_default();
        let mut next = || self.get(parts.next().unwrap_or("0"));
        let radians = |a: f64| (a / DEGREE).to_radians();
        let angle = |y: f64, x: f64| y.atan2(x).to_degrees() * DEGREE;
        let ratio = |a: f64, b: f64| if b == 0.0 { 0.0 } else { a / b };
        let (a, b, c) = (next(), next(), next());
        match op {
            "*/" => ratio(a * b, c),
            "+-" => a + b - c,
            "+/" => ratio(a + b, c),
            "?:" => {
                if a > 0.0 {
                    b
                } else {
                    c
                }
            }
            "abs" => a.abs(),
            "at2" => angle(b, a),
            "cat2" => a * c.atan2(b).cos(),
            "sat2" => a * c.atan2(b).sin(),
            "cos" => a * radians(b).cos(),
            "sin" => a * radians(b).sin(),
            "tan" => a * radians(b).tan(),
            "max" => a.max(b),
            "min" => a.min(b),
            "mod" => (a * a + b * b + c * c).sqrt(),
            "pin" => {
                if b < a {
                    a
                } else if b > c {
                    c
                } else {
                    b
                }
            }
            "sqrt" => a.max(0.0).sqrt(),
            "val" => a,
            _ => 0.0,
        }
    }

    /// One guide of `presets.txt`.
    fn short_formula(&self, formula: &str) -> f64 {
        if formula.contains(' ') {
            return self.formula(formula);
        }
        if let Some((a, rest)) = formula.split_once('*') {
            let (b, c) = rest.split_once('/').unwrap_or((rest, "1"));
            return self.formula(&format!("*/ {a} {b} {c}"));
        }
        let at = formula
            .char_indices()
            .skip(1)
            .find(|(_, c)| matches!(c, '+' | '-'));
        match at {
            Some((i, '+')) => self.get(&formula[..i]) + self.get(&formula[i + 1..]),
            Some((i, _)) => self.get(&formula[..i]) - self.get(&formula[i + 1..]),
            None => self.get(formula),
        }
    }
}

/// Builds one path, scaling its own coordinate size to the shape.
struct Pen {
    out: PathBuilder,
    sx: f64,
    sy: f64,
    at: (f64, f64),
    start: (f64, f64),
    /// Closing a figure leaves the pen without a point to continue from.
    open: bool,
}

impl Pen {
    fn new(sx: f64, sy: f64) -> Self {
        Self {
            out: PathBuilder::new(),
            sx,
            sy,
            at: (0.0, 0.0),
            start: (0.0, 0.0),
            open: false,
        }
    }

    fn map(&self, x: f64, y: f64) -> (f32, f32) {
        let clean = |v: f64| {
            if v.is_finite() {
                v.clamp(-1e6, 1e6) as f32
            } else {
                0.0
            }
        };
        (clean(x * self.sx), clean(y * self.sy))
    }

    fn move_to(&mut self, x: f64, y: f64) {
        let p = self.map(x, y);
        self.out.move_to(p.0, p.1);
        self.at = (x, y);
        self.start = self.at;
        self.open = true;
    }

    fn ensure_open(&mut self) {
        if !self.open {
            self.move_to(self.at.0, self.at.1);
        }
    }

    fn line_to(&mut self, x: f64, y: f64) {
        self.ensure_open();
        let p = self.map(x, y);
        self.out.line_to(p.0, p.1);
        self.at = (x, y);
    }

    fn quad_to(&mut self, c: (f64, f64), x: f64, y: f64) {
        self.ensure_open();
        let (c, p) = (self.map(c.0, c.1), self.map(x, y));
        self.out.quad_to(c.0, c.1, p.0, p.1);
        self.at = (x, y);
    }

    fn cubic_to(&mut self, a: (f64, f64), b: (f64, f64), x: f64, y: f64) {
        self.ensure_open();
        let (a, b, p) = (self.map(a.0, a.1), self.map(b.0, b.1), self.map(x, y));
        self.out.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
        self.at = (x, y);
    }

    /// An arc of an ellipse that starts at the pen. Angles are measured as seen from the center.
    fn arc_to(&mut self, rx: f64, ry: f64, start: f64, sweep: f64) {
        self.ensure_open();
        let (rx, ry) = (rx.abs(), ry.abs());
        let sweep = (sweep / DEGREE).clamp(-360.0, 360.0).to_radians();
        let start = (start / DEGREE).to_radians();
        // From the visual angle to the ellipse's own parameter, staying in the same turn.
        let param = |angle: f64| {
            if rx == 0.0 || ry == 0.0 {
                return angle;
            }
            let base = (rx * angle.sin()).atan2(ry * angle.cos());
            let turns = ((angle - base) / std::f64::consts::TAU).round();
            base + turns * std::f64::consts::TAU
        };
        let from = param(start);
        let span = if sweep.abs() >= std::f64::consts::TAU - 1e-6 {
            sweep
        } else {
            param(start + sweep) - from
        };
        let center = (self.at.0 - rx * from.cos(), self.at.1 - ry * from.sin());
        let steps = (span.abs() / std::f64::consts::FRAC_PI_4).ceil().max(1.0);
        let step = span / steps;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a = from;
        for _ in 0..steps as usize {
            let b = a + step;
            let point = |t: f64| (center.0 + rx * t.cos(), center.1 + ry * t.sin());
            let (p, q) = (point(a), point(b));
            self.cubic_to(
                (p.0 - k * rx * a.sin(), p.1 + k * ry * a.cos()),
                (q.0 + k * rx * b.sin(), q.1 - k * ry * b.cos()),
                q.0,
                q.1,
            );
            a = b;
        }
    }

    fn close(&mut self) {
        if self.open {
            self.out.close();
        }
        self.at = self.start;
        self.open = false;
    }

    fn polygon(&mut self, points: &[(f64, f64)]) {
        for (i, p) in points.iter().enumerate() {
            if i == 0 {
                self.move_to(p.0, p.1);
            } else {
                self.line_to(p.0, p.1);
            }
        }
        self.close();
    }

    fn finish(self, shade: Shade, stroke: bool) -> Option<Outline> {
        Some(Outline {
            path: self.out.finish()?,
            shade,
            stroke,
        })
    }
}

fn shade(name: &str) -> Shade {
    match name {
        "none" => Shade::None,
        "lighten" => Shade::Lighten,
        "lightenLess" => Shade::LightenLess,
        "darken" => Shade::Darken,
        "darkenLess" => Shade::DarkenLess,
        _ => Shade::Normal,
    }
}

fn read_path(scope: &Scope, source: &str, w: f64, h: f64) -> Option<Outline> {
    let mut mode = Shade::Normal;
    let mut stroke = true;
    let (mut sx, mut sy) = (1.0, 1.0);
    let mut tokens = source.split_ascii_whitespace().peekable();
    while let Some((key, value)) = tokens.peek().and_then(|t| t.split_once(':')) {
        match key {
            "F" => mode = shade(value),
            "S" => stroke = false,
            "W" => sx = w / scope.get(value).max(1.0),
            _ => sy = h / scope.get(value).max(1.0),
        }
        tokens.next();
    }
    let mut pen = Pen::new(sx, sy);
    while let Some(command) = tokens.next() {
        let mut next = || scope.get(tokens.next().unwrap_or("0"));
        match command {
            "M" => pen.move_to(next(), next()),
            "L" => pen.line_to(next(), next()),
            "Q" => pen.quad_to((next(), next()), next(), next()),
            "C" => pen.cubic_to((next(), next()), (next(), next()), next(), next()),
            "A" => pen.arc_to(next(), next(), next(), next()),
            _ => pen.close(),
        }
    }
    pen.finish(mode, stroke)
}

fn table_preset(name: &str, given: &Adjusts, w: f64, h: f64) -> Option<Geometry> {
    let preset = TABLE.get(name)?;
    let mut scope = Scope::new(w, h);
    let mut unnamed = 0;
    let count = preset
        .adjusts
        .split(';')
        .filter(|a| !a.is_empty() && !a.contains('='))
        .count();
    for item in preset.adjusts.split(';').filter(|a| !a.is_empty()) {
        if let Some((name, value)) = item.split_once('=') {
            scope.set(name, scope.get(value));
            continue;
        }
        unnamed += 1;
        let value = scope.get(item);
        scope.set(&format!("adj{unnamed}"), value);
        if count == 1 {
            scope.set("adj", value);
        }
    }
    scope.adjusts(given);
    for guide in preset.guides.split(';').filter(|g| !g.is_empty()) {
        if let Some((name, formula)) = guide.split_once('=') {
            let value = scope.short_formula(formula);
            scope.set(name, value);
        }
    }
    let mut sides = preset.text.split_ascii_whitespace().map(|n| scope.get(n));
    let text = match (sides.next(), sides.next(), sides.next(), sides.next()) {
        (Some(l), Some(t), Some(r), Some(b)) if r >= l && b >= t => Some(Rect::new(
            l as f32,
            t as f32,
            (r - l) as f32,
            (b - t) as f32,
        )),
        _ => None,
    };
    Some(Geometry {
        outlines: preset
            .paths
            .split(" / ")
            .filter_map(|p| read_path(&scope, p, w, h))
            .collect(),
        text,
    })
}

/// The outline of a preset shape, in points with its top left corner at the origin.
pub fn preset(name: &str, given: &Adjusts, w: f32, h: f32) -> Option<Geometry> {
    let (w, h) = (f64::from(w.max(0.0)), f64::from(h.max(0.0)));
    table_preset(name, given, w, h).or_else(|| computed(name, given, w, h))
}

fn turned(geometry: Geometry, transform: Transform) -> Geometry {
    Geometry {
        outlines: geometry
            .outlines
            .into_iter()
            .filter_map(|o| {
                Some(Outline {
                    path: o.path.transform(transform)?,
                    ..o
                })
            })
            .collect(),
        text: geometry.text.and_then(|r| {
            let r = tiny_skia::Rect::from_xywh(r.x, r.y, r.w, r.h)?.transform(transform)?;
            Some(Rect::new(r.left(), r.top(), r.width(), r.height()))
        }),
    }
}

fn computed(name: &str, given: &Adjusts, w: f64, h: f64) -> Option<Geometry> {
    let swap = Transform::from_row(0.0, 1.0, 1.0, 0.0, 0.0, 0.0);
    let flip_x = Transform::from_row(-1.0, 0.0, 0.0, 1.0, w as f32, 0.0);
    let flip_y = Transform::from_row(1.0, 0.0, 0.0, -1.0, 0.0, h as f32);
    let adjust = |index: usize, default: f64| {
        let name = format!("adj{index}");
        given
            .iter()
            .find(|(n, _)| *n == name || (index == 1 && n == "adj"))
            .map_or(default, |(_, v)| *v)
    };
    let one = |outline: Option<Outline>| {
        Some(Geometry {
            outlines: vec![outline?],
            text: None,
        })
    };
    let star = |points: usize, inner: f64, hf: f64, vf: f64| {
        let a = adjust(1, inner).clamp(0.0, 50_000.0) / 50_000.0;
        let (rx, ry, cy) = (w / 2.0 * hf, h / 2.0 * vf, h / 2.0 * vf);
        let turn = std::f64::consts::PI / points as f64;
        let corners: Vec<_> = (0..points * 2)
            .map(|i| {
                let angle = turn * i as f64 - std::f64::consts::FRAC_PI_2;
                let r = if i % 2 == 0 { 1.0 } else { a };
                (w / 2.0 + rx * r * angle.cos(), cy + ry * r * angle.sin())
            })
            .collect();
        let mut pen = Pen::new(1.0, 1.0);
        pen.polygon(&corners);
        let mut geometry = one(pen.finish(Shade::Normal, true))?;
        let side = a * std::f64::consts::FRAC_1_SQRT_2;
        geometry.text = Some(Rect::new(
            (w / 2.0 - rx * side) as f32,
            (cy - ry * side) as f32,
            (rx * side * 2.0) as f32,
            (ry * side * 2.0) as f32,
        ));
        Some(geometry)
    };
    let polygon = |sides: usize, hf: f64, vf: f64, first: f64| {
        let corners: Vec<_> = (0..sides)
            .map(|i| {
                let angle = std::f64::consts::TAU / sides as f64 * i as f64 + first;
                (
                    w / 2.0 + w / 2.0 * hf * angle.cos(),
                    h / 2.0 * vf + h / 2.0 * vf * angle.sin(),
                )
            })
            .collect();
        let mut pen = Pen::new(1.0, 1.0);
        pen.polygon(&corners);
        let mut geometry = one(pen.finish(Shade::Normal, true))?;
        geometry.text = Some(Rect::new(
            (w * 0.17) as f32,
            (h * 0.2) as f32,
            (w * 0.66) as f32,
            (h * 0.7) as f32,
        ));
        Some(geometry)
    };
    let top = -std::f64::consts::FRAC_PI_2;
    match name {
        "star4" => star(4, 12_500.0, 1.0, 1.0),
        "star5" => star(5, 19_098.0, 1.05146, 1.10557),
        "star6" => star(6, 28_868.0, 1.15470, 1.0),
        "star7" => star(7, 34_601.0, 1.02572, 1.05210),
        "star8" => star(8, 37_500.0, 1.0, 1.0),
        "star10" => star(10, 42_533.0, 1.05146, 1.0),
        "star12" => star(12, 37_500.0, 1.0, 1.0),
        "star16" => star(16, 37_500.0, 1.0, 1.0),
        "star24" => star(24, 37_500.0, 1.0, 1.0),
        "star32" => star(32, 37_500.0, 1.0, 1.0),
        "pentagon" => polygon(5, 1.05146, 1.10557, top),
        "heptagon" => polygon(7, 1.02572, 1.05210, top),
        "decagon" => {
            let mut geometry = polygon(10, 1.0, 1.05146, 0.0)?;
            // The tall sides of a decagon sit evenly above and below its middle.
            let shift = (h / 2.0 - h / 2.0 * 1.05146) as f32;
            geometry = turned(geometry, Transform::from_translate(0.0, shift));
            Some(geometry)
        }
        "gear6" => one(gear(6, adjust(1, 15_000.0), adjust(2, 3_526.0), w, h)),
        "gear9" => one(gear(9, adjust(1, 10_000.0), adjust(2, 1_763.0), w, h)),
        "circularArrow" => one(ring_arrow(
            [
                adjust(1, 12_500.0),
                adjust(2, 1_142_319.0),
                adjust(3, 20_457_681.0),
                adjust(4, 10_800_000.0),
                adjust(5, 12_500.0),
            ],
            true,
            false,
            w,
            h,
        )),
        "leftCircularArrow" => one(ring_arrow(
            [
                adjust(1, 12_500.0),
                adjust(2, -1_142_319.0),
                adjust(3, 1_142_319.0),
                adjust(4, 10_800_000.0),
                adjust(5, 12_500.0),
            ],
            false,
            false,
            w,
            h,
        )),
        "leftRightCircularArrow" => one(ring_arrow(
            [
                adjust(1, 12_500.0),
                adjust(2, 1_142_319.0),
                adjust(3, 20_457_681.0),
                adjust(4, 11_942_319.0),
                adjust(5, 12_500.0),
            ],
            true,
            true,
            w,
            h,
        )),
        "curvedLeftArrow" => Some(turned(
            table_preset("curvedRightArrow", given, w, h)?,
            flip_x,
        )),
        "curvedDownArrow" => Some(turned(table_preset("curvedRightArrow", given, h, w)?, swap)),
        "curvedUpArrow" => Some(turned(
            table_preset("curvedRightArrow", given, h, w)?,
            swap.post_concat(flip_y),
        )),
        "horizontalScroll" => Some(turned(table_preset("verticalScroll", given, h, w)?, swap)),
        "ribbon2" => Some(turned(table_preset("ribbon", given, w, h)?, flip_y)),
        "ellipseRibbon" | "ellipseRibbon2" => {
            let bow = adjust(3, 12_500.0).clamp(0.0, 40_000.0) / 100_000.0;
            let straight = vec![
                ("adj1".to_owned(), adjust(1, 25_000.0)),
                ("adj2".to_owned(), adjust(2, 50_000.0)),
            ];
            let flat = table_preset("ribbon", &straight, w, h * (1.0 - bow))?;
            let bent = bend(flat, w, h * bow);
            Some(if name == "ellipseRibbon" {
                bent
            } else {
                turned(bent, flip_y)
            })
        }
        _ => callout(name, &adjust, w, h),
    }
}

fn gear(teeth: usize, depth: f64, taper: f64, w: f64, h: f64) -> Option<Outline> {
    let ss = w.min(h);
    let th = ss * depth.clamp(0.0, 20_000.0) / 100_000.0;
    let narrow = ss * taper.clamp(0.0, 5_358.0) / 100_000.0;
    let (rx, ry) = (w / 2.0 - th, h / 2.0 - th);
    let mut pen = Pen::new(1.0, 1.0);
    let mut points = Vec::new();
    for i in 0..teeth {
        let middle =
            std::f64::consts::TAU / teeth as f64 * (i as f64 + 0.5) - std::f64::consts::FRAC_PI_2;
        let root = std::f64::consts::TAU / teeth as f64 / 4.0;
        let base = |a: f64| (w / 2.0 + rx * a.cos(), h / 2.0 + ry * a.sin());
        let (p, q) = (base(middle - root), base(middle + root));
        let (dx, dy) = (middle.cos() * th, middle.sin() * th);
        let length = ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt().max(1e-6);
        let (tx, ty) = ((q.0 - p.0) / length * narrow, (q.1 - p.1) / length * narrow);
        points.push((base(middle - root * 2.0), true));
        points.push((p, true));
        points.push(((p.0 + dx + tx, p.1 + dy + ty), false));
        points.push(((q.0 + dx - tx, q.1 + dy - ty), false));
        points.push((q, false));
    }
    let corners: Vec<_> = points.into_iter().map(|(p, _)| p).collect();
    pen.polygon(&corners);
    pen.finish(Shade::Normal, true)
}

fn ring_arrow(
    [thickness, head, end, start, half]: [f64; 5],
    clockwise: bool,
    both: bool,
    w: f64,
    h: f64,
) -> Option<Outline> {
    let ss = w.min(h);
    let half = half.clamp(0.0, 25_000.0);
    let th = ss * thickness.clamp(0.0, half * 2.0) / 100_000.0;
    let thh = ss * half / 100_000.0;
    let (cx, cy) = (w / 2.0, h / 2.0);
    let middle = (w / 2.0 - thh, h / 2.0 - thh);
    let turn = 360.0 * DEGREE;
    let head = head.abs().clamp(0.0, 90.0 * DEGREE);
    let mut sweep = if clockwise { end - start } else { start - end };
    sweep = sweep.rem_euclid(turn);
    let sign = if clockwise { 1.0 } else { -1.0 };
    let at = |angle: f64, offset: f64| {
        let a = (angle / DEGREE).to_radians();
        (
            cx + (middle.0 + offset) * a.cos(),
            cy + (middle.1 + offset) * a.sin(),
        )
    };
    let mut pen = Pen::new(1.0, 1.0);
    let steps = (sweep / (3.0 * DEGREE)).ceil().clamp(1.0, 120.0) as usize;
    let along = |i: usize| start + sign * sweep * i as f64 / steps as f64;
    let mut points = Vec::new();
    if both {
        points.push(at(start - sign * head, 0.0));
        points.push(at(start, thh));
    }
    points.extend((0..=steps).map(|i| at(along(i), th / 2.0)));
    points.push(at(end, thh));
    points.push(at(end + sign * head, 0.0));
    points.push(at(end, -thh));
    points.extend((0..=steps).rev().map(|i| at(along(i), -th / 2.0)));
    if both {
        points.push(at(start, -thh));
    }
    pen.polygon(&points);
    pen.finish(Shade::Normal, true)
}

/// Bends a flat ribbon down in the middle.
fn bend(geometry: Geometry, w: f64, depth: f64) -> Geometry {
    let drop = |x: f64| {
        let t = (x / w.max(1e-6)).clamp(0.0, 1.0);
        depth * 4.0 * t * (1.0 - t)
    };
    let outlines = geometry
        .outlines
        .into_iter()
        .filter_map(|outline| {
            let mut pen = Pen::new(1.0, 1.0);
            let mut at = (0.0, 0.0);
            let to = |p: tiny_skia::Point| (f64::from(p.x), f64::from(p.y));
            let place = |p: (f64, f64)| (p.0, p.1 + drop(p.0));
            for segment in outline.path.segments() {
                use tiny_skia::PathSegment as S;
                match segment {
                    S::MoveTo(p) => {
                        at = to(p);
                        let q = place(at);
                        pen.move_to(q.0, q.1);
                    }
                    S::LineTo(p) => {
                        let p = to(p);
                        for i in 1..=16 {
                            let t = f64::from(i) / 16.0;
                            let q = place((at.0 + (p.0 - at.0) * t, at.1 + (p.1 - at.1) * t));
                            pen.line_to(q.0, q.1);
                        }
                        at = p;
                    }
                    S::QuadTo(c, p) => {
                        let (c, q) = (place(to(c)), place(to(p)));
                        pen.quad_to(c, q.0, q.1);
                        at = to(p);
                    }
                    S::CubicTo(a, b, p) => {
                        let (a, b, q) = (place(to(a)), place(to(b)), place(to(p)));
                        pen.cubic_to(a, b, q.0, q.1);
                        at = to(p);
                    }
                    S::Close => pen.close(),
                }
            }
            pen.finish(outline.shade, outline.stroke)
        })
        .collect();
    Geometry {
        outlines,
        text: geometry
            .text
            .map(|r| Rect::new(r.x, r.y + depth as f32 * 0.8, r.w, r.h)),
    }
}

fn callout(name: &str, adjust: &impl Fn(usize, f64) -> f64, w: f64, h: f64) -> Option<Geometry> {
    let (kind, count) = name.split_at_checked(name.len().checked_sub(1)?)?;
    let (border, accent) = match kind {
        "callout" => (false, false),
        "accentCallout" => (false, true),
        "borderCallout" => (true, false),
        "accentBorderCallout" => (true, true),
        _ => return None,
    };
    let defaults: &[f64] = match count {
        "1" => &[18_750.0, -8_333.0, 112_500.0, -38_333.0],
        "2" => &[
            18_750.0, -8_333.0, 18_750.0, -16_667.0, 112_500.0, -46_667.0,
        ],
        "3" => &[
            18_750.0, -8_333.0, 18_750.0, -16_667.0, 100_000.0, -16_667.0, 112_963.0, -8_333.0,
        ],
        _ => return None,
    };
    let mut frame = Pen::new(1.0, 1.0);
    frame.polygon(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]);
    let mut line = Pen::new(1.0, 1.0);
    for (i, pair) in defaults.as_chunks::<2>().0.iter().enumerate() {
        let y = h * adjust(i * 2 + 1, pair[0]) / 100_000.0;
        let x = w * adjust(i * 2 + 2, pair[1]) / 100_000.0;
        if i == 0 {
            if accent {
                line.move_to(x, 0.0);
                line.line_to(x, h);
            }
            line.move_to(x, y);
        } else {
            line.line_to(x, y);
        }
    }
    Some(Geometry {
        outlines: [
            frame.finish(Shade::Normal, border),
            line.finish(Shade::None, true),
        ]
        .into_iter()
        .flatten()
        .collect(),
        text: None,
    })
}

/// A shape's own geometry from `a:custGeom`.
pub fn custom(geometry: &Element, w: f32, h: f32) -> Geometry {
    let (w, h) = (f64::from(w.max(0.0)), f64::from(h.max(0.0)));
    let mut scope = Scope::new(w, h);
    for list in ["avLst", "gdLst"] {
        for gd in geometry
            .child(list)
            .into_iter()
            .flat_map(|l| l.named("gd"))
            .take(MAX_GUIDES)
        {
            if let (Some(name), Some(formula)) = (gd.attr("name"), gd.attr("fmla")) {
                let value = scope.formula(formula);
                scope.set(name, value);
            }
        }
    }
    let mut budget = MAX_COMMANDS;
    let mut outlines = Vec::new();
    for path in geometry
        .child("pathLst")
        .into_iter()
        .flat_map(|l| l.named("path"))
    {
        let size = |name: &str, own: f64| match path.num(name) {
            Some(n) if n > 0.0 => own / f64::from(n),
            _ => 1.0,
        };
        let mut pen = Pen::new(size("w", w), size("h", h));
        for command in path.elements() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let points: Vec<(f64, f64)> = command
                .named("pt")
                .take(3)
                .map(|p| {
                    let get = |k| p.attr(k).map_or(0.0, |v| scope.get(v));
                    (get("x"), get("y"))
                })
                .collect();
            match (command.local(), points.as_slice()) {
                ("moveTo", [p, ..]) => pen.move_to(p.0, p.1),
                ("lnTo", [p, ..]) => pen.line_to(p.0, p.1),
                ("quadBezTo", [c, p, ..]) => pen.quad_to(*c, p.0, p.1),
                ("cubicBezTo", [a, b, p]) => pen.cubic_to(*a, *b, p.0, p.1),
                ("arcTo", _) => {
                    let get = |k| command.attr(k).map_or(0.0, |v| scope.get(v));
                    pen.arc_to(get("wR"), get("hR"), get("stAng"), get("swAng"));
                }
                ("close", _) => pen.close(),
                _ => {}
            }
        }
        outlines.extend(pen.finish(
            shade(path.attr("fill").unwrap_or_default()),
            path.flag("stroke").unwrap_or(true),
        ));
    }
    let text = geometry.child("rect").and_then(|r| {
        let get = |k| r.attr(k).map(|v| scope.get(v));
        let (l, t, r, b) = (get("l")?, get("t")?, get("r")?, get("b")?);
        (r > l && b > t).then(|| Rect::new(l as f32, t as f32, (r - l) as f32, (b - t) as f32))
    });
    Geometry { outlines, text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_draws_inside_a_sensible_area() {
        assert!(preset_names().len() >= 180, "{}", preset_names().len());
        for name in preset_names() {
            for (w, h) in [(200.0, 100.0), (60.0, 180.0)] {
                let geometry = preset(name, &Vec::new(), w, h).unwrap();
                assert!(!geometry.outlines.is_empty(), "{name} draws nothing");
                for outline in &geometry.outlines {
                    let b = outline.path.bounds();
                    let slack = w.max(h) * 0.55;
                    assert!(
                        b.left() >= -slack
                            && b.top() >= -slack
                            && b.right() <= w + slack
                            && b.bottom() <= h + slack,
                        "{name} at {w}x{h} reaches {b:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_name_in_the_table_is_defined_before_use() {
        for (name, preset) in TABLE.iter() {
            let mut known = Scope::new(100.0, 100.0);
            for i in 1..=8 {
                known.set(&format!("adj{i}"), 0.0);
            }
            known.set("adj", 0.0);
            for item in preset.adjusts.split(';') {
                if let Some((n, _)) = item.split_once('=') {
                    known.set(n, 0.0);
                }
            }
            let check = |known: &Scope, token: &str| {
                assert!(
                    token.parse::<f64>().is_ok() || known.values.contains_key(token),
                    "{name} uses {token}"
                );
            };
            for guide in preset.guides.split(';').filter(|g| !g.is_empty()) {
                let (n, formula) = guide.split_once('=').unwrap();
                if formula.contains(' ') {
                    for token in formula.split(' ').skip(1) {
                        check(&known, token);
                    }
                } else if formula.contains('*') {
                    for token in formula.split(['*', '/']) {
                        check(&known, token);
                    }
                } else {
                    match formula[1..].find(['+', '-']) {
                        Some(at) => {
                            check(&known, &formula[..=at]);
                            check(&known, &formula[at + 2..]);
                        }
                        None => check(&known, formula),
                    }
                }
                known.set(n, 0.0);
            }
            for token in preset.text.split_ascii_whitespace().chain(
                preset
                    .paths
                    .split_ascii_whitespace()
                    .filter(|t| !t.contains(':') && !"MLQCAZ/".contains(t)),
            ) {
                check(&known, token);
            }
        }
    }

    #[test]
    fn adjust_values_move_the_outline() {
        let wide = preset(
            "rightArrow",
            &vec![("adj2".into(), 100_000.0)],
            200.0,
            100.0,
        )
        .unwrap();
        let text = wide.text.unwrap();
        assert_eq!((text.x, text.y, text.h), (0.0, 25.0, 50.0));
        assert_eq!(text.w, 150.0);
    }

    #[test]
    fn bad_custom_geometry_is_harmless() {
        let source = r#"<a:custGeom><a:gdLst><a:gd name="x" fmla="*/ 1 1 0"/></a:gdLst><a:pathLst><a:path w="0" h="-1"><a:lnTo><a:pt x="nope" y="x"/></a:lnTo><a:arcTo wR="1e308" hR="1e308" stAng="1" swAng="1e30"/><a:close/><a:close/></a:path></a:pathLst></a:custGeom>"#;
        custom(&super::super::xml::snippet(source).unwrap(), 10.0, 10.0);
    }
}
