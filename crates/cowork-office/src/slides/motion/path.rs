//! The lines that shapes move along, written like SVG paths in shares of the slide.

const MAX_LEGS: usize = 4_000;
/// How finely a curve is measured, so that shapes keep an even speed on it.
const STEPS: usize = 24;

type Point = (f32, f32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Leg {
    /// Goes on from another place without a line.
    Jump(Point),
    Line(Point),
    Curve(Point, Point, Point),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MotionPath {
    pub legs: Vec<Leg>,
    /// Points along the way with the distance to each.
    marks: Vec<(f32, Point)>,
}

fn mix(a: Point, b: Point, t: f32) -> Point {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn far(a: Point, b: Point) -> f32 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

impl MotionPath {
    pub fn new(legs: Vec<Leg>) -> Self {
        let mut marks = Vec::new();
        let mut here = (0.0, 0.0);
        let mut along = 0.0;
        for leg in &legs {
            match *leg {
                Leg::Jump(to) => {
                    here = to;
                    marks.push((along, here));
                }
                Leg::Line(to) => {
                    along += far(here, to);
                    here = to;
                    marks.push((along, here));
                }
                Leg::Curve(a, b, to) => {
                    let from = here;
                    for step in 1..=STEPS {
                        let t = step as f32 / STEPS as f32;
                        let (p, q, r) = (mix(from, a, t), mix(a, b, t), mix(b, to, t));
                        let next = mix(mix(p, q, t), mix(q, r, t), t);
                        along += far(here, next);
                        here = next;
                        marks.push((along, here));
                    }
                }
            }
        }
        Self { legs, marks }
    }

    /// Reads `M 0 0 L 0.25 0 E`. Lowercase letters count from the point before.
    pub fn read(source: &str) -> Option<Self> {
        if source.len() > 200_000 {
            return None;
        }
        let mut spaced = String::with_capacity(source.len() * 2);
        let mut before = ' ';
        for c in source.chars() {
            // An E inside a number such as 4.2E-6 is not the end of the path.
            let is_exponent = matches!(c, 'e' | 'E') && (before.is_ascii_digit() || before == '.');
            if c.is_ascii_alphabetic() && !is_exponent {
                spaced.extend([' ', c, ' ']);
            } else {
                spaced.push(c);
            }
            before = c;
        }
        // Some programs leave no room before the end.
        let spaced = spaced.trim_end_matches(['E', 'e', ' ']);
        let mut words = spaced
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|w| !w.is_empty())
            .peekable();
        let mut legs = Vec::new();
        let mut here = (0.0, 0.0);
        let mut first = here;
        let mut letter = ' ';
        while let Some(word) = words.peek() {
            let c = word.chars().next()?;
            if c.is_ascii_alphabetic() {
                letter = c;
                words.next();
            } else if matches!(letter, ' ' | 'Z' | 'z' | 'E' | 'e') {
                return None;
            }
            let base = if letter.is_ascii_lowercase() {
                here
            } else {
                (0.0, 0.0)
            };
            let mut point = || -> Option<Point> {
                let mut number = || {
                    let n = words.next()?.parse::<f32>().ok()?;
                    (n.is_finite() && n.abs() <= 100.0).then_some(n)
                };
                Some((base.0 + number()?, base.1 + number()?))
            };
            match letter.to_ascii_uppercase() {
                'M' => {
                    here = point()?;
                    first = here;
                    legs.push(Leg::Jump(here));
                    // More pairs after a move are lines.
                    letter = if letter == 'm' { 'l' } else { 'L' };
                }
                'L' => {
                    here = point()?;
                    legs.push(Leg::Line(here));
                }
                'C' => {
                    let (a, b) = (point()?, point()?);
                    here = point()?;
                    legs.push(Leg::Curve(a, b, here));
                }
                'Z' => {
                    here = first;
                    legs.push(Leg::Line(here));
                }
                'E' => break,
                _ => return None,
            }
            if legs.len() > MAX_LEGS {
                return None;
            }
        }
        (!legs.is_empty()).then(|| Self::new(legs))
    }

    /// The path as PowerPoint writes it.
    pub fn write(&self) -> String {
        let mut out = String::new();
        let mut put = |letter: &str, points: &[Point]| {
            out.push_str(letter);
            for (x, y) in points {
                out.push_str(&format!(" {} {}", tidy(*x), tidy(*y)));
            }
            out.push(' ');
        };
        for leg in &self.legs {
            match *leg {
                Leg::Jump(to) => put("M", &[to]),
                Leg::Line(to) => put("L", &[to]),
                Leg::Curve(a, b, to) => put("C", &[a, b, to]),
            }
        }
        out.push('E');
        out
    }

    /// The place after a share of the whole way.
    pub fn at(&self, share: f32) -> Point {
        let Some(&(length, last)) = self.marks.last() else {
            return (0.0, 0.0);
        };
        let wanted = length * share;
        if length <= 0.0 {
            return last;
        }
        if share >= 1.0 {
            // A swing goes past the end, straight on.
            let before = self.at(0.98);
            return mix(before, last, 1.0 + (share - 1.0) / 0.02);
        }
        let next = self.marks.partition_point(|(along, _)| *along < wanted);
        let (to, b) = self.marks[next.min(self.marks.len() - 1)];
        let (from, a) = next.checked_sub(1).map_or((0.0, b), |i| self.marks[i]);
        if to > from {
            mix(a, b, ((wanted - from) / (to - from)).max(0.0))
        } else {
            b
        }
    }
}

/// A path as PowerPoint writes it, or `None` when it cannot be read.
pub fn clean(source: &str) -> Option<String> {
    MotionPath::read(source).map(|path| path.write())
}

fn tidy(n: f32) -> f64 {
    (f64::from(n) * 1e5).round() / 1e5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_followed_at_an_even_speed() {
        let path = MotionPath::read("M 0 0 L 0.3 0 L 0.3 0.1 E").unwrap();
        assert_eq!(path.at(0.0), (0.0, 0.0));
        let (x, y) = path.at(0.75);
        assert!((x - 0.3).abs() < 1e-5 && y.abs() < 1e-5);
        assert_eq!(path.at(1.0), (0.3, 0.1));
        assert_eq!(MotionPath::read(&path.write()), Some(path));

        let curve = MotionPath::read("M0,0C0,0.1,0.1,0.2,0.2,0.2Z").unwrap();
        assert_eq!(curve.at(1.0), (0.0, 0.0));
        let relative = MotionPath::read("m 0 0 l 0.1 0 0.1 0.1").unwrap();
        assert_eq!(relative.at(1.0), (0.2, 0.1));
        assert_eq!(
            MotionPath::read("M 0 0 L -4.16667E-6 0.25 E")
                .unwrap()
                .at(1.0)
                .1,
            0.25
        );
    }

    #[test]
    fn broken_paths_are_refused() {
        for source in [
            "",
            "0 0",
            "M 0",
            "M 0 0 Q 1 1 2 2",
            "M x y",
            "M 0 0 L 1e30 0",
            "\u{e9}",
        ] {
            assert_eq!(MotionPath::read(source), None, "{source}");
        }
    }
}
