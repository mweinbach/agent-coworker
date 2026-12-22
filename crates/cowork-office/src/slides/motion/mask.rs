//! How a shape or slide is uncovered bit by bit: which parts can be seen at a moment.

use crate::render::Rect;

/// Pieces across and down for the effects that use a grid.
const GRID: (usize, usize) = (16, 9);
const BARS: usize = 24;
const BLINDS: usize = 6;

/// The filters that PowerPoint knows, such as `wipe(left)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Filter {
    Fade,
    /// Starts at one edge.
    Wipe(Edge),
    /// Two halves. `upright` ones are left and right of each other.
    Barn {
        upright: bool,
        inward: bool,
    },
    Box {
        inward: bool,
    },
    Circle {
        inward: bool,
    },
    Diamond {
        inward: bool,
    },
    Plus {
        inward: bool,
    },
    Wheel(u8),
    /// Against the clock.
    WheelReverse(u8),
    Wedge,
    Blinds {
        upright: bool,
    },
    Checkerboard {
        down: bool,
    },
    RandomBars {
        upright: bool,
    },
    Dissolve,
    /// Starts at a corner: right or left, bottom or top.
    Strips {
        right: bool,
        bottom: bool,
    },
    /// Comes from behind an edge of its own place.
    Slide(Edge),
    /// Grows from an edge, or from the middle to both sides.
    Stretch(Option<Edge>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    fn side(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "up",
            Self::Bottom => "down",
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }
}

/// Keeps the points where `x * a + y * b <= limit`, all in shares of the whole.
pub type Cut = (f32, f32, f32);

/// A part that can be seen, in shares of the whole.
#[derive(Debug, Clone, PartialEq)]
pub enum Region {
    /// All of it, at this opacity.
    Whole(f32),
    /// Everything up to a share of the way from an edge, with a soft end.
    Soft(Edge, f32),
    Rect(Rect),
    Ellipse(Rect),
    /// All but an ellipse.
    AroundEllipse(Rect),
    /// The part of a rectangle that is inside of up to four cuts.
    Cut(Rect, Vec<Cut>),
}

impl Region {
    /// The same part with left and right swapped. Only slices of a pie need it.
    fn mirrored(self) -> Self {
        match self {
            Self::Cut(r, cuts) => Self::Cut(
                Rect::new(1.0 - r.x - r.w, r.y, r.w, r.h),
                cuts.into_iter()
                    .map(|(a, b, limit)| (-a, b, limit - a))
                    .collect(),
            ),
            own => own,
        }
    }

    /// Whether a point can be seen. Soft edges count as seen from their middle.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let inside = |r: &Rect| x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h;
        let round = |r: &Rect| {
            let (w, h) = (r.w / 2.0, r.h / 2.0);
            w > 0.0 && h > 0.0 && ((x - r.x - w) / w).powi(2) + ((y - r.y - h) / h).powi(2) <= 1.0
        };
        match self {
            Self::Whole(opacity) => *opacity > 0.0,
            Self::Soft(edge, share) => match edge {
                Edge::Left => x < *share,
                Edge::Right => 1.0 - x < *share,
                Edge::Top => y < *share,
                Edge::Bottom => 1.0 - y < *share,
            },
            Self::Rect(r) => inside(r),
            Self::Ellipse(r) => round(r),
            Self::AroundEllipse(r) => !round(r),
            Self::Cut(r, cuts) => {
                inside(r) && cuts.iter().all(|(a, b, limit)| x * a + y * b <= *limit)
            }
        }
    }
}

fn middle(w: f32, h: f32) -> Rect {
    Rect::new((1.0 - w) / 2.0, (1.0 - h) / 2.0, w, h)
}

/// A fixed order that looks random, the same on every frame.
fn shuffled(count: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by_key(|i| {
        let mixed = (*i as u32 + 1).wrapping_mul(0x9E37_79B1);
        let mixed = (mixed ^ (mixed >> 15)).wrapping_mul(0x85EB_CA77);
        mixed ^ (mixed >> 13)
    });
    order
}

/// A slice of a pie with its tip in the middle. Shares of a full turn, clockwise from the top.
fn slices(from: f32, sweep: f32, out: &mut Vec<Region>) {
    let mut from = from;
    let mut left = sweep.min(1.0);
    while left > 1e-4 {
        // Two cuts can only bound up to half a turn.
        let size = left.min(0.5);
        let cut = |turn: f32, sign: f32| {
            let (s, c) = (turn * std::f32::consts::TAU).sin_cos();
            let (a, b) = (-c * sign, -s * sign);
            (a, b, (a + b) / 2.0)
        };
        out.push(Region::Cut(
            Rect::new(0.0, 0.0, 1.0, 1.0),
            vec![cut(from, 1.0), cut(from + size, -1.0)],
        ));
        from += size;
        left -= size;
    }
}

/// The four corners around a diamond in the middle.
fn around_diamond(size: f32, out: &mut Vec<Region>) {
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0f32, 1.0f32)] {
        let corner = Rect::new(x.max(0.0) / 2.0, y.max(0.0) / 2.0, 0.5, 0.5);
        out.push(Region::Cut(corner, vec![(-x, -y, -(x + y) / 2.0 - size)]));
    }
}

impl Filter {
    /// Reads a filter such as `barn(inVertical)`. Several can be listed; the first counts.
    pub fn read(source: &str) -> Option<Self> {
        let source = source.split(';').next()?.trim();
        let (name, detail) = match source.split_once('(') {
            Some((name, rest)) => (name.trim(), rest.trim_end().strip_suffix(')')?.trim()),
            None => (source, ""),
        };
        let inward = detail.eq_ignore_ascii_case("in");
        let upright = detail.eq_ignore_ascii_case("vertical");
        let edge = match detail.to_ascii_lowercase().as_str() {
            "left" | "fromleft" => Some(Edge::Left),
            "right" | "fromright" => Some(Edge::Right),
            "up" | "fromtop" => Some(Edge::Top),
            "down" | "frombottom" => Some(Edge::Bottom),
            _ => None,
        };
        Some(match name.to_ascii_lowercase().as_str() {
            "fade" => Self::Fade,
            "wipe" => Self::Wipe(edge.unwrap_or(Edge::Left)),
            "slide" => Self::Slide(edge.unwrap_or(Edge::Left)),
            "stretch" => Self::Stretch(edge),
            "barn" => Self::Barn {
                upright: detail.ends_with("Vertical"),
                inward: detail.starts_with("in"),
            },
            "box" => Self::Box { inward },
            "circle" => Self::Circle { inward },
            "diamond" => Self::Diamond { inward },
            "plus" => Self::Plus { inward },
            "wheel" => Self::Wheel(detail.parse().unwrap_or(1).clamp(1, 8)),
            "wheelreverse" => Self::WheelReverse(detail.parse().unwrap_or(1).clamp(1, 8)),
            "wedge" => Self::Wedge,
            "blinds" => Self::Blinds { upright },
            "checkerboard" => Self::Checkerboard {
                down: detail.eq_ignore_ascii_case("down"),
            },
            "randombar" => Self::RandomBars { upright },
            "dissolve" | "pixelate" => Self::Dissolve,
            // The direction names where it goes, so it starts across from there.
            "strips" => Self::Strips {
                right: detail.ends_with("Left"),
                bottom: detail.starts_with("up"),
            },
            _ => return None,
        })
    }

    pub fn write(self) -> String {
        let way = |inward| if inward { "in" } else { "out" };
        let lie = |upright| if upright { "vertical" } else { "horizontal" };
        match self {
            Self::Fade => "fade".into(),
            Self::Wipe(edge) => format!("wipe({})", edge.side()),
            Self::Slide(edge) => format!(
                "slide({})",
                match edge {
                    Edge::Left => "fromLeft",
                    Edge::Right => "fromRight",
                    Edge::Top => "fromTop",
                    Edge::Bottom => "fromBottom",
                }
            ),
            Self::Stretch(edge) => format!("stretch({})", edge.map_or("across", Edge::side)),
            Self::Barn { upright, inward } => format!(
                "barn({}{})",
                way(inward),
                if upright { "Vertical" } else { "Horizontal" }
            ),
            Self::Box { inward } => format!("box({})", way(inward)),
            Self::Circle { inward } => format!("circle({})", way(inward)),
            Self::Diamond { inward } => format!("diamond({})", way(inward)),
            Self::Plus { inward } => format!("plus({})", way(inward)),
            Self::Wheel(spokes) => format!("wheel({spokes})"),
            Self::WheelReverse(spokes) => format!("wheelReverse({spokes})"),
            Self::Wedge => "wedge".into(),
            Self::Blinds { upright } => format!("blinds({})", lie(upright)),
            Self::Checkerboard { down } => {
                format!("checkerboard({})", if down { "down" } else { "across" })
            }
            Self::RandomBars { upright } => format!("randombar({})", lie(upright)),
            Self::Dissolve => "dissolve".into(),
            Self::Strips { right, bottom } => format!(
                "strips({}{})",
                if bottom { "up" } else { "down" },
                if right { "Left" } else { "Right" }
            ),
        }
    }

    /// What can be seen when `share` of the effect is over. An effect that `opens` shows more
    /// and more, and one that does not takes away what it would have shown.
    pub fn regions(self, share: f32, opens: bool) -> Vec<Region> {
        let share = share.clamp(0.0, 1.0);
        let is_whole = if opens { share >= 1.0 } else { share <= 0.0 };
        if is_whole {
            return vec![Region::Whole(1.0)];
        }
        if share == if opens { 0.0 } else { 1.0 } {
            return Vec::new();
        }
        if opens {
            return self.shown(share);
        }
        let left = 1.0 - share;
        match self {
            Self::Wipe(edge) => Self::Wipe(edge.opposite()).shown(left),
            Self::Barn { upright, inward } => Self::Barn {
                upright,
                inward: !inward,
            }
            .shown(left),
            Self::Box { inward } => Self::Box { inward: !inward }.shown(left),
            Self::Circle { inward } => Self::Circle { inward: !inward }.shown(left),
            Self::Diamond { inward } => Self::Diamond { inward: !inward }.shown(left),
            Self::Plus { inward } => Self::Plus { inward: !inward }.shown(left),
            Self::Strips { right, bottom } => Self::Strips {
                right: !right,
                bottom: !bottom,
            }
            .shown(left),
            Self::Wheel(spokes) => {
                let each = 1.0 / f32::from(spokes);
                let mut out = Vec::new();
                for n in 0..spokes {
                    slices(each * (f32::from(n) + share), each * left, &mut out);
                }
                out
            }
            Self::WheelReverse(spokes) => {
                let own = Self::Wheel(spokes).regions(share, false);
                own.into_iter().map(Region::mirrored).collect()
            }
            Self::Wedge => {
                let mut out = Vec::new();
                slices(share / 2.0, left, &mut out);
                out
            }
            _ => self.shown(left),
        }
    }

    /// How far a shape is from its place, in shares of its size, and how large it is, while
    /// `shown` of it can be seen.
    pub(super) fn place(self, shown: f32) -> ((f32, f32), (f32, f32)) {
        let left = 1.0 - shown.clamp(0.0, 1.0);
        match self {
            Self::Slide(Edge::Left) => ((-left, 0.0), (1.0, 1.0)),
            Self::Slide(Edge::Right) => ((left, 0.0), (1.0, 1.0)),
            Self::Slide(Edge::Top) => ((0.0, -left), (1.0, 1.0)),
            Self::Slide(Edge::Bottom) => ((0.0, left), (1.0, 1.0)),
            Self::Stretch(edge) => match edge {
                None => ((0.0, 0.0), (1.0 - left, 1.0)),
                Some(Edge::Left) => ((-left / 2.0, 0.0), (1.0 - left, 1.0)),
                Some(Edge::Right) => ((left / 2.0, 0.0), (1.0 - left, 1.0)),
                Some(Edge::Top) => ((0.0, -left / 2.0), (1.0, 1.0 - left)),
                Some(Edge::Bottom) => ((0.0, left / 2.0), (1.0, 1.0 - left)),
            },
            _ => ((0.0, 0.0), (1.0, 1.0)),
        }
    }

    fn shown(self, share: f32) -> Vec<Region> {
        let mut out = Vec::new();
        let left = 1.0 - share;
        let mut rect = |x: f32, y: f32, w: f32, h: f32| {
            if w > 0.0 && h > 0.0 {
                out.push(Region::Rect(Rect::new(x, y, w, h)));
            }
        };
        let half = share / 2.0;
        match self {
            Self::Fade => out.push(Region::Whole(share)),
            Self::Wipe(edge) => out.push(Region::Soft(edge, share)),
            Self::Barn {
                upright: true,
                inward: true,
            } => {
                rect(0.0, 0.0, half, 1.0);
                rect(1.0 - half, 0.0, half, 1.0);
            }
            Self::Barn {
                upright: false,
                inward: true,
            } => {
                rect(0.0, 0.0, 1.0, half);
                rect(0.0, 1.0 - half, 1.0, half);
            }
            Self::Barn { upright: true, .. } => rect(left / 2.0, 0.0, share, 1.0),
            Self::Barn { .. } => rect(0.0, left / 2.0, 1.0, share),
            Self::Box { inward: false } => rect(left / 2.0, left / 2.0, share, share),
            Self::Box { .. } => {
                rect(0.0, 0.0, 1.0, half);
                rect(0.0, 1.0 - half, 1.0, half);
                rect(0.0, half, half, left);
                rect(1.0 - half, half, half, left);
            }
            // The ellipse has to reach the corners in the end.
            Self::Circle { inward: false } => {
                let size = share * std::f32::consts::SQRT_2;
                out.push(Region::Ellipse(middle(size, size)));
            }
            Self::Circle { .. } => {
                let size = left * std::f32::consts::SQRT_2;
                out.push(Region::AroundEllipse(middle(size, size)));
            }
            Self::Diamond { inward: false } => {
                let whole = Rect::new(0.0, 0.0, 1.0, 1.0);
                let cuts = [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)];
                let cuts = cuts.map(|(a, b)| (a, b, (a + b) / 2.0 + share));
                out.push(Region::Cut(whole, cuts.to_vec()));
            }
            Self::Diamond { .. } => around_diamond(left, &mut out),
            Self::Plus { inward: false } => {
                rect(left / 2.0, 0.0, share, 1.0);
                rect(0.0, left / 2.0, left / 2.0, share);
                rect(1.0 - left / 2.0, left / 2.0, left / 2.0, share);
            }
            Self::Plus { .. } => {
                for x in [0.0, 1.0 - half] {
                    for y in [0.0, 1.0 - half] {
                        rect(x, y, half, half);
                    }
                }
            }
            Self::Wheel(spokes) => {
                let each = 1.0 / f32::from(spokes);
                for n in 0..spokes {
                    slices(each * f32::from(n), each * share, &mut out);
                }
            }
            Self::WheelReverse(spokes) => {
                let own = Self::Wheel(spokes).shown(share);
                out.extend(own.into_iter().map(Region::mirrored));
            }
            Self::Wedge => slices(1.0 - half, share, &mut out),
            Self::Blinds { upright } => {
                let each = 1.0 / BLINDS as f32;
                for n in 0..BLINDS {
                    let at = n as f32 * each;
                    if upright {
                        rect(at, 0.0, each * share, 1.0);
                    } else {
                        rect(0.0, at, 1.0, each * share);
                    }
                }
            }
            Self::Checkerboard { down } => {
                let (columns, rows) = (8, 6);
                let (w, h) = (1.0 / columns as f32, 1.0 / rows as f32);
                for row in 0..rows {
                    for column in 0..columns {
                        // Every other field starts when the first ones are full.
                        let late = (row + column) % 2 == 1;
                        let own = (share * 2.0 - f32::from(u8::from(late))).clamp(0.0, 1.0);
                        let (x, y) = (column as f32 * w, row as f32 * h);
                        if down {
                            rect(x, y, w, h * own);
                        } else {
                            rect(x, y, w * own, h);
                        }
                    }
                }
            }
            Self::RandomBars { upright } => {
                let each = 1.0 / BARS as f32;
                let count = (share * BARS as f32).ceil() as usize;
                for n in shuffled(BARS).into_iter().take(count) {
                    let at = n as f32 * each;
                    if upright {
                        rect(at, 0.0, each, 1.0);
                    } else {
                        rect(0.0, at, 1.0, each);
                    }
                }
            }
            Self::Dissolve => {
                let (columns, rows) = GRID;
                let (w, h) = (1.0 / columns as f32, 1.0 / rows as f32);
                let count = columns * rows;
                let wanted = (share * count as f32).ceil() as usize;
                for n in shuffled(count).into_iter().take(wanted) {
                    rect((n % columns) as f32 * w, (n / columns) as f32 * h, w, h);
                }
            }
            // The part that is still behind the edge can't be seen.
            Self::Slide(edge) => match edge {
                Edge::Left => rect(left, 0.0, share, 1.0),
                Edge::Right => rect(0.0, 0.0, share, 1.0),
                Edge::Top => rect(0.0, left, 1.0, share),
                Edge::Bottom => rect(0.0, 0.0, 1.0, share),
            },
            Self::Stretch(_) => out.push(Region::Whole(1.0)),
            Self::Strips { right, bottom } => {
                let (a, b) = (
                    if right { -1.0f32 } else { 1.0 },
                    if bottom { -1.0f32 } else { 1.0 },
                );
                let limit = a.min(0.0) + b.min(0.0) + share * 2.0;
                out.push(Region::Cut(
                    Rect::new(0.0, 0.0, 1.0, 1.0),
                    vec![(a, b, limit)],
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [&str; 25] = [
        "slide(fromBottom)",
        "slide(fromLeft)",
        "fade",
        "wipe(left)",
        "wipe(right)",
        "wipe(up)",
        "wipe(down)",
        "barn(inVertical)",
        "barn(outHorizontal)",
        "box(in)",
        "box(out)",
        "circle(in)",
        "circle(out)",
        "diamond(in)",
        "diamond(out)",
        "plus(in)",
        "plus(out)",
        "wheel(1)",
        "wheel(4)",
        "wedge",
        "blinds(horizontal)",
        "checkerboard(across)",
        "randombar(vertical)",
        "dissolve",
        "strips(downLeft)",
    ];

    fn seen(filter: Filter, share: f32, opens: bool) -> Vec<bool> {
        let regions = filter.regions(share, opens);
        (0..400)
            .map(|n| {
                let (x, y) = (
                    (n % 20) as f32 / 20.0 + 0.021,
                    (n / 20) as f32 / 20.0 + 0.017,
                );
                let hits = regions.iter().filter(|r| r.contains(x, y)).count();
                // Parts that lie over each other would show twice in a see-through shape.
                assert!(
                    hits <= 1,
                    "{filter:?} at {share} covers {x} {y} {hits} times"
                );
                hits == 1
            })
            .collect()
    }

    #[test]
    fn every_filter_uncovers_more_and_more_and_takes_it_away_again() {
        for source in ALL {
            let filter = Filter::read(source).unwrap_or_else(|| panic!("{source}"));
            assert_eq!(filter.write(), source);
            assert!(seen(filter, 0.0, true).iter().all(|s| !s), "{source}");
            assert!(seen(filter, 1.0, true).iter().all(|s| *s), "{source}");
            assert!(seen(filter, 1.0, false).iter().all(|s| !s), "{source}");
            let mut before = seen(filter, 0.02, true);
            for step in 1..=20 {
                let now = seen(filter, step as f32 / 20.0, true);
                let is_growing = before.iter().zip(&now).all(|(was, is)| !was || *is);
                assert!(is_growing, "{source} at {step}");
                before = now;
            }
            if source != "fade" {
                let half = seen(filter, 0.5, true).iter().filter(|s| **s).count();
                assert!((60..340).contains(&half), "{source} shows {half} of 400");
            }
        }
        assert_eq!(Filter::read("image"), None);
        assert_eq!(Filter::read("wheel(999999)"), Some(Filter::Wheel(1)));
    }

    #[test]
    fn a_shape_leaves_the_way_it_came() {
        let wipe = Filter::Wipe(Edge::Left).regions(0.25, false);
        assert!(!wipe[0].contains(0.2, 0.5) && wipe[0].contains(0.3, 0.5));
        let wheel = Filter::Wheel(1).regions(0.25, false);
        assert!(!wheel.iter().any(|r| r.contains(0.7, 0.2)));
        assert!(wheel.iter().any(|r| r.contains(0.7, 0.7)));
    }
}
