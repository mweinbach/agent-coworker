//! Native Rune port of the thinking-orbs geometry. Keep the calculations in f64:
//! the sine hash used for the orbit planes and solving moves is precision-sensitive.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use rune::{Color, El, LineCap, Shape, canvas};

use crate::theme::ThemeTokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrbSize {
    Inline,
    Medium,
    Large,
}

impl OrbSize {
    pub fn points(self) -> f32 {
        [20.0, 32.0, 64.0][self as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThinkingOrb {
    Working,
    Searching,
    Solving,
    Listening,
    Connecting,
    Weaving,
    Composing,
    Breathing,
    Shaping,
}

impl ThinkingOrb {
    pub const ALL: [Self; 9] = [
        Self::Working,
        Self::Searching,
        Self::Solving,
        Self::Listening,
        Self::Connecting,
        Self::Weaving,
        Self::Composing,
        Self::Breathing,
        Self::Shaping,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Searching => "Searching",
            Self::Solving => "Solving",
            Self::Listening => "Listening",
            Self::Connecting => "Connecting",
            Self::Weaving => "Weaving",
            Self::Composing => "Composing",
            Self::Breathing => "Breathing",
            Self::Shaping => "Shaping",
        }
    }

    /// Pass the shared monotonic elapsed seconds on each animation tick, or `None`
    /// for Reduce Motion. One canvas per orb, not one layout node per particle.
    pub fn build(self, size: OrbSize, theme: &ThemeTokens, elapsed: Option<f64>) -> El {
        let frame = self.frame(size, elapsed);
        let ink = |white: f64, alpha: f64| {
            let g = rune::color::srgb_decode(f32::from(gray(white, theme.dark)) / 255.0);
            Color {
                r: g,
                g,
                b: g,
                a: alpha as f32,
            }
        };
        let mut shape = Shape::new();
        for line in frame.lines {
            shape = shape.line(
                line.start.map(|x| x as f32),
                line.end.map(|x| x as f32),
                line.width as f32,
                LineCap::Butt,
                ink(0.42, line.alpha),
            );
        }
        for dot in frame.dots {
            let [x, y, _] = dot.point.map(|v| v as f32);
            let r = dot.radius as f32;
            shape = shape.rounded_rect(
                [x - r, y - r, 2.0 * r, 2.0 * r],
                r,
                ink(dot.white, dot.alpha),
            );
        }
        canvas(shape)
            .size(size.points(), size.points())
            .pixel_snap(false)
            .role("progressbar")
            .label(self.label())
    }

    /// Stream the 20 pt variant into an existing Rune image. Unlike rebuilding a
    /// canvas, replacing its pixels does not invalidate the virtual transcript.
    pub(crate) fn paint_inline(self, target: &rune::Pixels, dark: bool, elapsed: Option<f64>) {
        use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

        let frame = self.frame(OrbSize::Inline, elapsed);
        let side = OrbSize::Inline.points() as u32 * 2;
        let mut image = Pixmap::new(side, side).unwrap();
        let scale = Transform::from_scale(2.0, 2.0);
        let ink = |white: f64, alpha: f64| {
            let g = gray(white, dark);
            let mut paint = Paint::default();
            paint.set_color_rgba8(g, g, g, (alpha * 255.0).round() as u8);
            paint
        };
        for line in frame.lines {
            let mut path = PathBuilder::new();
            path.move_to(line.start[0] as f32, line.start[1] as f32);
            path.line_to(line.end[0] as f32, line.end[1] as f32);
            let stroke = Stroke {
                width: line.width as f32,
                ..Default::default()
            };
            image.stroke_path(
                &path.finish().unwrap(),
                &ink(0.42, line.alpha),
                &stroke,
                scale,
                None,
            );
        }
        for dot in frame.dots {
            let [x, y, _] = dot.point.map(|v| v as f32);
            let circle = PathBuilder::from_circle(x, y, dot.radius as f32).unwrap();
            image.fill_path(
                &circle,
                &ink(dot.white, dot.alpha),
                FillRule::Winding,
                scale,
                None,
            );
        }
        // tiny-skia writes premultiplied RGBA; Rune Pixels expects straight alpha.
        let mut rgba = image.take();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            let a = u32::from(pixel[3]);
            if a != 0 && a != 255 {
                let g = ((u32::from(pixel[0]) * 255 + a / 2) / a) as u8;
                pixel[..3].fill(g);
            }
        }
        target.set(side, side, rgba);
    }

    // The three presets are independently tuned, not scaled copies. Each tuple
    // gives clock speed, particle density, and radius multiplier, in size order.
    fn preset(self, size: OrbSize) -> (f64, f64, f64) {
        let profiles = match self {
            Self::Working => [
                (3.9, 0.238, 2.4),
                (2.9072, 0.4251, 1.6849),
                (1.885, 1.0, 1.0),
            ],
            Self::Searching => [
                (2.665, 0.105, 1.75),
                (2.3803, 0.1839, 1.4769),
                (2.015, 0.42, 1.15),
            ],
            Self::Solving => [
                (1.95, 0.088, 1.9),
                (1.8964, 0.1537, 1.4951),
                (1.82, 0.35, 1.05),
            ],
            Self::Listening => [
                (3.998, 0.105, 1.6),
                (4.1512, 0.169, 1.3232),
                (4.388, 0.341, 1.0),
            ],
            Self::Connecting => [
                (6.63, 0.25, 1.52),
                (5.0104, 0.4942, 1.2571),
                (3.315, 1.35, 0.95),
            ],
            Self::Weaving => [
                (2.75, 0.1125, 1.36),
                (2.2234, 0.2056, 1.2011),
                (1.625, 0.5, 1.0),
            ],
            Self::Composing => [
                (3.12, 0.051, 1.073),
                (2.7776, 0.0969, 0.9766),
                (2.34, 0.25, 0.85),
            ],
            Self::Breathing => [
                (3.78, 0.028, 1.622),
                (3.5517, 0.0678, 1.31),
                (3.24, 0.25, 0.956),
            ],
            Self::Shaping => [
                (2.08, 0.53, 1.011),
                (2.2057, 0.5937, 0.6916),
                (2.405, 0.702, 0.395),
            ],
        };
        profiles[size as usize]
    }

    fn frame(self, size: OrbSize, elapsed: Option<f64>) -> Frame {
        let (speed, density, dot_scale) = self.preset(size);
        let side = f64::from(size.points());
        let p = Params {
            size,
            side,
            density,
            dot_scale,
            time: elapsed.map_or(0.6, |s| s * speed),
            scale: (side / 300.0).powf(0.6),
        };
        let mut frame = Frame::default();
        match self {
            Self::Working => frame.orbits(p),
            Self::Searching | Self::Solving | Self::Listening => frame.lattice(p, self),
            Self::Connecting => frame.web(p),
            Self::Weaving => frame.braid(p),
            Self::Composing | Self::Breathing => frame.ribbon(p, self == Self::Breathing),
            Self::Shaping => frame.morph(p),
        }
        frame.dots.sort_by(|a, b| a.point[2].total_cmp(&b.point[2]));
        frame
    }
}

#[derive(Clone, Copy)]
struct Params {
    size: OrbSize,
    side: f64,
    time: f64,
    density: f64,
    dot_scale: f64,
    scale: f64,
}

impl Params {
    fn count(self, n: f64) -> usize {
        (n * self.density).round().max(1.0) as usize
    }

    // Spread a density change across both axes of a grid.
    fn axis(self, n: f64) -> usize {
        (n * self.density.sqrt()).round().max(2.0) as usize
    }

    fn project(self, yaw: f64, tilt: f64, scale: f64) -> impl Fn(Point) -> Point {
        let c = self.side / 2.0;
        let (sy, cy) = yaw.sin_cos();
        let (st, ct) = tilt.sin_cos();
        move |[x, y, z]| {
            let (x, z) = (x * cy + z * sy, -x * sy + z * cy);
            [
                c + x * scale,
                c - (y * ct - z * st) * scale,
                y * st + z * ct,
            ]
        }
    }
}

fn gray(white: f64, dark: bool) -> u8 {
    let value = if dark { 1.0 - white } else { white };
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

type Point = [f64; 3];

struct Dot {
    point: Point,
    radius: f64,
    white: f64,
    alpha: f64,
}

struct Line {
    start: [f64; 2],
    end: [f64; 2],
    alpha: f64,
    width: f64,
}

#[derive(Default)]
struct Frame {
    dots: Vec<Dot>,
    lines: Vec<Line>,
}

fn hash(a: f64, b: f64) -> f64 {
    let h = (a * 12.9898 + b * 78.233).sin() * 43_758.545_3;
    h - h.floor()
}

fn smooth(x: f64) -> f64 {
    x * x * (3.0 - 2.0 * x)
}

fn noise(x: f64, y: f64) -> f64 {
    let (u, v) = (smooth(x.fract()), smooth(y.fract()));
    let (x, y) = (x.floor(), y.floor());
    let row = |y| hash(x, y) * (1.0 - u) + hash(x + 1.0, y) * u;
    row(y) * (1.0 - v) + row(y + 1.0) * v
}

fn fib_dir(i: usize, n: usize) -> Point {
    let y = 1.0 - 2.0 * (i as f64 + 0.5) / n as f64;
    let r = (1.0 - y * y).sqrt();
    let (s, c) = (i as f64 * (PI * (3.0 - 5.0_f64.sqrt()))).sin_cos();
    [r * c, y, r * s]
}

fn length([x, y, z]: Point) -> f64 {
    (x * x + y * y + z * z).sqrt()
}
fn unit(p: Point) -> Point {
    let len = length(p).max(1e-6);
    p.map(|v| v / len)
}

impl Frame {
    fn dot(&mut self, point: Point, radius: f64, white: f64, alpha: f64) {
        if alpha >= 0.02 {
            self.dots.push(Dot {
                point,
                radius: radius.max(0.3),
                white,
                alpha,
            });
        }
    }

    fn orbits(&mut self, p: Params) {
        let project = p.project(p.time * 0.12, 0.3, 1.0);
        let scale = p.scale * p.dot_scale;
        let ghosts = p.count(40.0);
        for i in 0..p.count(12.0) {
            let seed = |b| hash(i as f64, b);
            let (h1, h2, h3) = (seed(1.7), seed(5.2), seed(8.9));
            let r = p.side * 0.41 * (0.45 + 0.52 * h1);
            let (s, c) = (TAU * h1).sin_cos();
            let (sp, cp) = (2.0 * h2 - 1.0).acos().sin_cos();
            // Perpendicular axes spanning this orbit's plane.
            let [nx, ny, nz] = [sp * c, cp, sp * s];
            let [ux, uy, _] = unit([-ny, nx, 0.0]);
            let v = [-nz * uy, nz * ux, nx * uy - ny * ux];
            let orbit = |angle: f64| {
                let (s, c) = angle.sin_cos();
                let pt = project([
                    (ux * c + v[0] * s) * r,
                    (uy * c + v[1] * s) * r,
                    v[2] * s * r,
                ]);
                (pt, (pt[2] / r + 1.0) / 2.0)
            };
            for k in 0..ghosts {
                let (pt, d) = orbit(k as f64 / ghosts as f64 * TAU);
                self.dot(pt, 0.9 * scale, 0.72, 0.2 + 0.3 * d);
            }
            let speed = (0.25 + 0.55 * h3) * if h3 > 0.5 { 1.0 } else { -1.0 };
            for k in 0..3 {
                let (pt, d) = orbit(p.time * speed + k as f64 / 3.0 * TAU + h2 * 6.0);
                self.dot(pt, (1.2 + 1.6 * d) * scale, 0.3 - 0.22 * d, 1.0);
            }
        }
    }

    fn web(&mut self, p: Params) {
        let t = p.time;
        let project = p.project(t * 0.12, 0.32, p.side * 0.4);
        let n = p.count(30.0);
        let scale = p.dot_scale * p.scale;
        let mut nodes = Vec::with_capacity(n);
        for i in 0..n {
            let [x, y, z] = fib_dir(i, n);
            let i = i as f64;
            let node = unit([
                x + 0.6 * (noise(i * 0.31 + 9.0, t * 0.24) - 0.5),
                y + 0.6 * (noise(i * 0.53 + 27.0, t * 0.21) - 0.5),
                z + 0.6 * (noise(i * 0.77 + 55.0, t * 0.27) - 0.5),
            ]);
            let pt = project(node);
            let d = (pt[2] + 1.0) / 2.0;
            let pulse = 1.0 + 0.25 * (t * 1.4 + i * 2.7).sin();
            self.dot(pt, (1.4 + 1.8 * d) * pulse * scale, 0.55 - 0.45 * d, 1.0);
            nodes.push((node, pt));
        }
        for (i, &(a, [x, y, z])) in nodes.iter().enumerate() {
            for &(b, [x2, y2, z2]) in &nodes[i + 1..] {
                let dist = length(std::array::from_fn(|k| a[k] - b[k]));
                let depth = (z + z2 + 2.0) / 4.0;
                let alpha = (1.0 - dist / 0.72) * (0.3 + 0.55 * depth);
                if alpha >= 0.02 {
                    self.lines.push(Line {
                        start: [x, y],
                        end: [x2, y2],
                        alpha,
                        width: (0.8 * p.scale).max(0.6),
                    });
                }
            }
        }
        // Bright signals travel between a new pair of nodes on each beat.
        for s in 0..p.count(5.0) {
            let s = s as f64;
            let beat = t * 0.55 + s * 7.31;
            let pick = |seed| (hash(beat.floor(), seed) * n as f64) as usize;
            let (a, b) = (pick(s * 3.1 + 1.7), pick(s * 5.7 + 4.2));
            if a == b {
                continue;
            }
            let (a, b) = (nodes[a].0, nodes[b].0);
            let pt = project(unit(std::array::from_fn(|i| {
                a[i] + (b[i] - a[i]) * beat.fract()
            })));
            let d = (pt[2] + 1.0) / 2.0;
            self.dot(pt, (2.1 + 1.8 * d) * scale, 0.05, 0.5 + 0.5 * d);
        }
    }

    fn lattice(&mut self, p: Params, mode: ThinkingOrb) {
        use ThinkingOrb::{Listening, Searching, Solving};
        let t = p.time;
        let radius = p.side * 0.437;
        let (rings, density, yaw, tilt, scale) = match mode {
            Searching => (
                17.0,
                44.0,
                t * 0.5,
                0.4 + 0.06 * (t * 0.35).sin(),
                p.side * 0.41,
            ),
            Solving => (
                15.0,
                40.0,
                t * 0.55,
                0.35 + 0.1 * (t * 0.9).sin(),
                p.side * 0.41,
            ),
            Listening => (15.0, 40.0, t * 0.18, 0.38, 1.0),
            _ => unreachable!(),
        };
        let project = p.project(yaw, tilt, scale);
        let scan = t * 1.2 * [4.335, 4.2301, 4.08][p.size as usize];
        let moves = (mode == Solving).then(|| twists(t));
        let rings = p.axis(rings);
        let density = p.axis(density) as f64;
        for i in 0..=rings {
            let i = i as f64;
            let (y, radial) = (-FRAC_PI_2 + i / rings as f64 * PI).sin_cos();
            let count = (radial.abs() * density).round().max(1.0) as usize;
            let wave = 0.62 * (t * 2.1 - i * 0.52).sin() + 0.38 * (t * 1.27 + i * 0.83).sin();
            for j in 0..count {
                let lon = j as f64 / count as f64 * TAU;
                let (s, c) = lon.sin_cos();
                let mut point = [radial * c, y, radial * s];
                if let Some(moves) = &moves {
                    let mut active = false;
                    for twist in moves {
                        if twist.apply(&mut point) {
                            active = twist.active;
                        }
                    }
                    let pt = project(point);
                    let d = (pt[2] + 1.0) / 2.0;
                    let r = 0.6 + 1.7 * d + if active { 0.3 } else { 0.0 };
                    self.dot(
                        pt,
                        r * p.dot_scale * p.scale,
                        0.62 - 0.54 * d - if active { 0.14 } else { 0.0 },
                        1.0,
                    );
                } else if mode == Searching {
                    let pt = project(point);
                    let d = (pt[2] + 1.0) / 2.0;
                    let diff = (lon - scan + PI).rem_euclid(TAU) - PI;
                    let boost = (-diff * diff / 0.18).exp() * pt[2].max(0.0);
                    self.dot(
                        pt,
                        ((0.6 + 1.7 * d) * p.dot_scale + boost) * p.scale,
                        0.62 - 0.54 * d,
                        0.45 + 0.55 * boost,
                    );
                } else {
                    let r = radius * (0.88 + 0.105 * wave);
                    let pt = project(point.map(|v| v * r));
                    let d = (pt[2] / radius + 1.0) / 2.0;
                    let crest = wave.max(0.0);
                    self.dot(
                        pt,
                        (0.6 + 1.7 * d) * (1.0 + 0.4 * crest) * p.dot_scale * p.scale,
                        0.66 - 0.56 * d - 0.1 * crest,
                        1.0,
                    );
                }
            }
        }
    }

    fn ghost_sphere(&mut self, p: Params, r: f64, project: impl Fn(Point) -> Point) {
        let n = p.count(150.0);
        for i in 0..n {
            let pt = project(fib_dir(i, n).map(|v| v * r));
            let d = (pt[2] / r + 1.0) / 2.0;
            self.dot(pt, 0.8 * p.scale, 0.78, 0.1 + 0.22 * d);
        }
    }

    fn braid(&mut self, p: Params) {
        let r = p.side * 0.38;
        let project = p.project(p.time * 0.4, 0.3, 1.0);
        self.ghost_sphere(p, r, &project);
        let n = p.count(52.0);
        for strand in 0..3 {
            let phase = strand as f64 / 3.0 * TAU;
            for i in 0..n {
                let u = ((i as f64 / n as f64 + p.time * 0.045).fract() * 2.0 - 1.0) * 0.96;
                let a = u * PI * 3.0 + phase;
                let weave = 1.0 + 0.075 * (a * 2.0 + p.time * 0.8).sin();
                let rr = (1.0 - u * u).sqrt() * r * weave;
                let pt = project([a.cos() * rr, u * r * weave, a.sin() * rr]);
                let d = (pt[2] / r + 1.0) / 2.0;
                let fade = ((1.0 - u.abs()) / 0.1).min(1.0);
                self.dot(
                    pt,
                    (1.2 + 1.8 * d) * p.dot_scale * p.scale,
                    0.55 - 0.45 * d,
                    fade * (0.45 + 0.55 * d),
                );
            }
        }
    }

    fn ribbon(&mut self, p: Params, face_on: bool) {
        let r = p.side * 0.39;
        let project = p.project(0.0, 0.3, 1.0);
        let size = p.size as usize;
        let (band, wobble, tilt) = if face_on {
            (
                [3.968, 3.8265, 3.627][size],
                [0.565, 0.4751, 0.368][size],
                -0.3_f64,
            )
        } else {
            self.ghost_sphere(p, r, &project);
            ([4.94, 4.49, 3.9][size], 1.0, 0.55)
        };
        let (st, ct) = tilt.sin_cos();
        let lanes = (p.axis(5.0) as f64 * band).round() as usize;
        let segments = p.axis(88.0);
        let mid = (lanes - 1) as f64 / 2.0;
        for lane in 0..lanes {
            let offset = lane as f64 - mid;
            let edge = offset.abs() / mid;
            for k in 0..segments {
                let a = k as f64 / segments as f64 * TAU;
                let wave = (0.16 * (a * 3.0 - p.time * 1.7 + lane as f64 * 0.22).sin()
                    + 0.07 * (a * 5.0 + p.time * 1.1).sin())
                    * wobble;
                // The sash moves along the plane normal. The face-on ring instead
                // changes radius, so its outline can bulge as well as contract.
                let (rr, off) = if face_on {
                    (
                        r / (1.0 + 0.85 * 0.23 * wobble) * (1.0 + wave),
                        offset * 0.075,
                    )
                } else {
                    (r, offset * 0.075 + wave)
                };
                let (s, c) = a.sin_cos();
                let point = unit([c, ct * s - st * off, st * s + ct * off]);
                let pt = project(point.map(|v| v * rr));
                let d = (pt[2] / r + 1.0) / 2.0;
                self.dot(
                    pt,
                    (1.1 + 1.7 * d) * (1.0 - 0.25 * edge) * p.dot_scale * p.scale,
                    0.52 - 0.44 * d + 0.18 * edge,
                    0.4 + 0.6 * d,
                );
            }
        }
    }

    fn morph(&mut self, p: Params) {
        const TRIANGLE: [[f64; 2]; 3] = [[0.0, -0.26], [0.24, 0.16], [-0.24, 0.16]];
        const SQUARE: [[f64; 2]; 5] = [
            [0.0, -0.2],
            [0.2, -0.2],
            [0.2, 0.2],
            [-0.2, 0.2],
            [-0.2, -0.2],
        ];
        const SPREAD: f64 = 1.45;
        const SAMPLES: usize = 160;
        let segment = (p.time % 6.9) / 2.3;
        let shape = segment.floor() as usize;
        let local = segment.fract() * 2.3;
        let mix = smooth(((local - 1.4) / 0.9).clamp(0.0, 1.0));
        let mut triangle = Outline::new(&TRIANGLE);
        let mut square = Outline::new(&SQUARE);
        let points: [_; SAMPLES] = std::array::from_fn(|i| {
            let f = i as f64 / SAMPLES as f64;
            let (s, c) = (f * TAU - FRAC_PI_2).sin_cos();
            let paths = [[c * 0.24, s * 0.24], triangle.at(f), square.at(f)];
            lerp(paths[shape], paths[(shape + 1) % 3], mix)
        });
        // Resample by arc length *after* blending to keep the gaps uniform.
        let mut outline = Outline::new(&points);
        let scale = SPREAD * p.side * (1.0 + 0.02 * (local * 3.1).sin());
        let radius = (0.021 * p.dot_scale * 1.35 * SPREAD * p.side).max(0.35);
        let n = p.count(34.0);
        for i in 0..n {
            let [x, y] = outline
                .at(i as f64 / n as f64)
                .map(|v| p.side / 2.0 + v * scale);
            self.dot([x, y, 0.0], radius, 0.1, 1.0);
        }
    }
}

struct Twist {
    axis: usize,
    low: f64,
    rotation: (f64, f64),
    active: bool,
}

impl Twist {
    fn apply(&self, point: &mut Point) -> bool {
        if !(self.low..self.low + 0.5).contains(&point[self.axis]) {
            return false;
        }
        let (i, j) = ((self.axis + 1) % 3, (self.axis + 2) % 3);
        let (a, b) = (point[i], point[j]);
        let (s, c) = self.rotation;
        point[i] = a * c - b * s;
        point[j] = a * s + b * c;
        true
    }
}

// Fourteen quarter turns, replayed backwards, then a 1.2 s rest. Resolve
// active rotations once per frame, before visiting the points of the sphere.
fn twists(t: f64) -> Vec<Twist> {
    const MOVES: usize = 14;
    const SLOT: f64 = 0.42;
    let time = t % (2.0 * MOVES as f64 * SLOT + 1.2);
    let slot = (time / SLOT).floor() as usize;
    if slot >= MOVES * 2 {
        return Vec::new();
    }
    let undo = slot >= MOVES;
    let active = if undo { 2 * MOVES - 1 - slot } else { slot };
    let progress = ((time - slot as f64 * SLOT) / (SLOT * 0.7)).min(1.0);
    let remaining = (1.0 - progress).powi(3);
    let mut moves = Vec::with_capacity(active + 1);
    for i in 0..=active {
        let amount = if i < active {
            1.0
        } else if undo {
            remaining
        } else {
            1.0 - remaining
        };
        if amount <= 0.0 {
            continue;
        }
        let seed = |b| hash(i as f64, b);
        let angle = if seed(7.7) < 0.5 {
            FRAC_PI_2
        } else {
            -FRAC_PI_2
        };
        moves.push(Twist {
            axis: (seed(2.3) * 3.0) as usize,
            low: -1.0 + 0.5 * (seed(5.9) * 4.0).floor(),
            rotation: (angle * amount).sin_cos(),
            active: i == active,
        });
    }
    moves
}

fn lerp(a: [f64; 2], b: [f64; 2], f: f64) -> [f64; 2] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f)
}

/// Walk a closed path once, sampling at increasing fractions of its perimeter.
struct Outline<'a, const N: usize> {
    points: &'a [[f64; 2]; N],
    lengths: [f64; N],
    perimeter: f64,
    index: usize,
    walked: f64,
}
impl<'a, const N: usize> Outline<'a, N> {
    fn new(points: &'a [[f64; 2]; N]) -> Self {
        let lengths = std::array::from_fn(|i| {
            let [x, y] = points[i];
            let [u, v] = points[(i + 1) % N];
            (x - u).hypot(y - v)
        });
        Self {
            points,
            lengths,
            perimeter: lengths.iter().sum(),
            index: 0,
            walked: 0.0,
        }
    }
    fn at(&mut self, f: f64) -> [f64; 2] {
        let target = self.perimeter * f;
        while self.index + 1 < N && self.walked + self.lengths[self.index] < target {
            self.walked += self.lengths[self.index];
            self.index += 1;
        }
        lerp(
            self.points[self.index],
            self.points[(self.index + 1) % N],
            (target - self.walked) / self.lengths[self.index],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_frames_match_reference_presets() {
        // Counts and nearest inline dot (x, y, radius) at t=0.6 from upstream
        // orbs-golden.json, plus the 32pt preset resolved by its TS engine.
        let samples = [
            ([39, 100, 516], [9.23071, 10.20614, 1.32136]),
            ([54, 86, 204], [8.42533, 9.02005, 0.78566]),
            ([30, 62, 138], [8.42239, 13.14405, 0.8299]),
            ([42, 62, 134], [10.76728, 10.47705, 0.68461]),
            ([9, 17, 48], [5.57303, 8.16656, 0.81657]),
            ([35, 64, 153], [9.83298, 10.47397, 0.3]),
            ([208, 258, 566], [10.0, 6.75983, 0.4316]),
            ([120, 184, 484], [3.8839, 5.5564, 0.519]),
            ([18, 20, 24], [7.57409, 3.33488, 0.83119]),
        ];
        for (mode, (counts, expected)) in ThinkingOrb::ALL.into_iter().zip(samples) {
            for (size, count) in [OrbSize::Inline, OrbSize::Medium, OrbSize::Large]
                .into_iter()
                .zip(counts)
            {
                let f = mode.frame(size, None);
                assert_eq!(f.dots.len(), count, "{mode:?} {size:?}");
                if mode == ThinkingOrb::Connecting {
                    assert_eq!(f.lines.len(), [0, 6, 81][size as usize]);
                }
                if size == OrbSize::Inline {
                    let dot = f.dots.last().unwrap();
                    for (value, target) in [dot.point[0], dot.point[1], dot.radius]
                        .into_iter()
                        .zip(expected)
                    {
                        assert!(
                            (value - target).abs() < 1e-4,
                            "{mode:?}: {value} vs {target}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_preset_moves_and_stays_depth_sorted() {
        for mode in ThinkingOrb::ALL {
            for size in [OrbSize::Inline, OrbSize::Medium, OrbSize::Large] {
                let start = mode.frame(size, Some(0.0));
                let later = mode.frame(size, Some(1.0));
                // A stationary ghost may be first in the depth sort.
                assert!(
                    start
                        .dots
                        .iter()
                        .zip(&later.dots)
                        .any(|(a, b)| a.point != b.point),
                    "{mode:?} {size:?}"
                );
                assert!(later.dots.is_sorted_by(|a, b| a.point[2] <= b.point[2]));
                assert!(
                    later
                        .dots
                        .iter()
                        .all(|d| d.point.iter().all(|n| n.is_finite())
                            && d.radius >= 0.3
                            && d.alpha >= 0.02)
                );
            }
        }
    }
}
