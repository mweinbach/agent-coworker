//! Outlines: the built-in shapes of the old format and drawn ones.

use std::fmt::Write as _;

use super::props::{Look, fixed, id, list};
use super::record::{i16_at, i32_at, u16_at};

const MAX_COMMANDS: usize = 50_000;
const MAX_GUIDES: usize = 1_024;
/// Side of the square that most built-in shapes are drawn in.
const UNIT: f64 = 21_600.0;

/// Handle positions as shares of the shape, with its width and height as multiples of the
/// shorter side.
type Convert = fn(&[f64], f64, f64) -> Vec<f64>;

/// The name of a built-in shape, where its handles are at first, and how they are counted now.
fn built_in(kind: u16) -> Option<(&'static str, &'static [i32], Convert)> {
    fn none(_: &[f64], _: f64, _: f64) -> Vec<f64> {
        Vec::new()
    }
    fn same(v: &[f64], _: f64, _: f64) -> Vec<f64> {
        v.to_vec()
    }
    fn of_width(v: &[f64], w: f64, _: f64) -> Vec<f64> {
        vec![v[0] * w]
    }
    fn of_height(v: &[f64], _: f64, h: f64) -> Vec<f64> {
        vec![v[0] * h]
    }
    fn from_middle(v: &[f64], _: f64, _: f64) -> Vec<f64> {
        v.iter().map(|v| v - 0.5).collect()
    }
    fn inner_radius(v: &[f64], _: f64, _: f64) -> Vec<f64> {
        vec![0.5 - v[0]]
    }
    /// Lines from callouts list their points the other way around, across before down.
    fn callout(v: &[f64], _: f64, _: f64) -> Vec<f64> {
        v.rchunks(2).flat_map(|p| [p[1], p[0]]).collect()
    }
    fn right_arrow(v: &[f64], w: f64, _: f64) -> Vec<f64> {
        vec![1.0 - 2.0 * v[1], (1.0 - v[0]) * w]
    }
    fn left_arrow(v: &[f64], w: f64, _: f64) -> Vec<f64> {
        vec![1.0 - 2.0 * v[1], v[0] * w]
    }
    fn quad(v: &[f64], _: f64, _: f64) -> Vec<f64> {
        vec![1.0 - 2.0 * v[1], 0.5 - v[0], v[2]]
    }
    fn corner_arrow(v: &[f64], _: f64, _: f64) -> Vec<f64> {
        let middle = (v[0] + 1.0) / 2.0;
        vec![2.0 * (v[1] - middle), (1.0 - v[0]) / 2.0, v[2]]
    }
    Some(match kind {
        1 | 75 | 201 | 202 => ("rect", &[], none),
        2 => ("roundRect", &[3_600], same),
        3 => ("ellipse", &[], none),
        4 => ("diamond", &[], none),
        5 => ("triangle", &[10_800], same),
        6 => ("rtTriangle", &[], none),
        7 => ("parallelogram", &[5_400], of_width),
        9 => ("hexagon", &[5_400], |v, w, _| vec![v[0] * w, 1.15470]),
        10 => ("octagon", &[6_326], same),
        11 => ("plus", &[5_400], same),
        12 => ("star5", &[], none),
        13 | 14 => ("rightArrow", &[16_200, 5_400], right_arrow),
        15 => ("homePlate", &[16_200], |v, w, _| vec![(1.0 - v[0]) * w]),
        16 => ("cube", &[5_400], same),
        17 | 62 => ("wedgeRoundRectCallout", &[1_350, 25_920], |v, w, h| {
            let mut out = from_middle(v, w, h);
            out.push(0.16667);
            out
        }),
        18 | 59 => ("star16", &[2_700], inner_radius),
        20 => ("line", &[], none),
        21 => ("plaque", &[3_600], same),
        22 => ("can", &[5_400], of_height),
        23 => ("donut", &[5_400], same),
        24..=31 | 136..=175 => ("rect", &[], none),
        32 => ("straightConnector1", &[], none),
        33 => ("bentConnector2", &[], none),
        34 => ("bentConnector3", &[10_800], same),
        35 => ("bentConnector4", &[10_800, 10_800], same),
        36 => ("bentConnector5", &[10_800, 10_800, 10_800], same),
        37 => ("curvedConnector2", &[], none),
        38 => ("curvedConnector3", &[10_800], same),
        39 => ("curvedConnector4", &[10_800, 10_800], same),
        40 => ("curvedConnector5", &[10_800, 10_800, 10_800], same),
        41 | 90 | 178 => ("callout1", &[-8_280, 24_300, -1_800, 4_050], callout),
        42 => (
            "callout2",
            &[-10_080, 24_300, -3_600, 4_050, -1_800, 4_050],
            callout,
        ),
        43 => (
            "callout3",
            &[23_400, 24_400, 25_200, 21_600, 25_200, 4_050, 23_400, 4_050],
            callout,
        ),
        44 | 179 => ("accentCallout1", &[-8_280, 24_300, -1_800, 4_050], callout),
        45 => (
            "accentCallout2",
            &[-10_080, 24_300, -3_600, 4_050, -1_800, 4_050],
            callout,
        ),
        46 => (
            "accentCallout3",
            &[23_400, 24_400, 25_200, 21_600, 25_200, 4_050, 23_400, 4_050],
            callout,
        ),
        47 | 180 => ("borderCallout1", &[-8_280, 24_300, -1_800, 4_050], callout),
        48 => (
            "borderCallout2",
            &[-10_080, 24_300, -3_600, 4_050, -1_800, 4_050],
            callout,
        ),
        49 => (
            "borderCallout3",
            &[23_400, 24_400, 25_200, 21_600, 25_200, 4_050, 23_400, 4_050],
            callout,
        ),
        50 | 181 => (
            "accentBorderCallout1",
            &[-8_280, 24_300, -1_800, 4_050],
            callout,
        ),
        51 => (
            "accentBorderCallout2",
            &[-10_080, 24_300, -3_600, 4_050, -1_800, 4_050],
            callout,
        ),
        52 => (
            "accentBorderCallout3",
            &[23_400, 24_400, 25_200, 21_600, 25_200, 4_050, 23_400, 4_050],
            callout,
        ),
        53 => ("ribbon", &[5_400, 2_700], |v, _, _| {
            vec![v[1], 1.0 - 2.0 * v[0]]
        }),
        54 => ("ribbon2", &[5_400, 18_900], |v, _, _| {
            vec![1.0 - v[1], 1.0 - 2.0 * v[0]]
        }),
        55 => ("chevron", &[16_200], |v, w, _| vec![(1.0 - v[0]) * w]),
        56 => ("pentagon", &[], none),
        57 => ("noSmoking", &[2_700], same),
        58 => ("star8", &[2_538], inner_radius),
        60 => ("star32", &[2_700], inner_radius),
        61 => ("wedgeRectCallout", &[1_350, 25_920], from_middle),
        63 => ("wedgeEllipseCallout", &[1_350, 25_920], from_middle),
        64 => ("wave", &[2_809, 10_800], |v, _, _| vec![v[0], v[1] - 0.5]),
        65 => ("foldedCorner", &[18_900], |v, _, _| vec![1.0 - v[0]]),
        66 => ("leftArrow", &[5_400, 5_400], left_arrow),
        67 => ("downArrow", &[16_200, 5_400], |v, w, h| {
            right_arrow(v, h, w)
        }),
        68 => ("upArrow", &[5_400, 5_400], |v, w, h| left_arrow(v, h, w)),
        69 => ("leftRightArrow", &[4_320, 5_400], left_arrow),
        70 => ("upDownArrow", &[5_400, 4_320], |v, _, h| {
            vec![1.0 - 2.0 * v[0], v[1] * h]
        }),
        71 => ("irregularSeal1", &[], none),
        72 => ("irregularSeal2", &[], none),
        73 => ("lightningBolt", &[], none),
        74 => ("heart", &[], none),
        76 => ("quadArrow", &[6_480, 8_640, 4_320], quad),
        77 => (
            "leftArrowCallout",
            &[7_200, 5_400, 3_600, 8_100],
            |v, w, h| {
                vec![
                    (1.0 - 2.0 * v[3]) * h,
                    (0.5 - v[1]) * h,
                    v[2] * w,
                    1.0 - v[0],
                ]
            },
        ),
        78 => (
            "rightArrowCallout",
            &[14_400, 5_400, 18_000, 8_100],
            |v, w, h| {
                vec![
                    (1.0 - 2.0 * v[3]) * h,
                    (0.5 - v[1]) * h,
                    (1.0 - v[2]) * w,
                    v[0],
                ]
            },
        ),
        79 => (
            "upArrowCallout",
            &[7_200, 5_400, 3_600, 8_100],
            |v, w, h| {
                vec![
                    (1.0 - 2.0 * v[3]) * w,
                    (0.5 - v[1]) * w,
                    v[2] * h,
                    1.0 - v[0],
                ]
            },
        ),
        80 => (
            "downArrowCallout",
            &[14_400, 5_400, 18_000, 8_100],
            |v, w, h| {
                vec![
                    (1.0 - 2.0 * v[3]) * w,
                    (0.5 - v[1]) * w,
                    (1.0 - v[2]) * h,
                    v[0],
                ]
            },
        ),
        81 => (
            "leftRightArrowCallout",
            &[5_400, 5_400, 2_700, 8_100],
            |v, w, h| {
                vec![
                    (1.0 - 2.0 * v[3]) * h,
                    (0.5 - v[1]) * h,
                    v[2] * w,
                    1.0 - 2.0 * v[0],
                ]
            },
        ),
        82 => (
            "upDownArrowCallout",
            &[5_400, 5_400, 2_700, 8_100],
            |v, w, h| {
                vec![
                    (1.0 - 2.0 * v[3]) * w,
                    (0.5 - v[1]) * w,
                    v[2] * h,
                    1.0 - 2.0 * v[0],
                ]
            },
        ),
        83 => (
            "quadArrowCallout",
            &[5_400, 8_100, 2_700, 9_450],
            |v, _, _| vec![1.0 - 2.0 * v[3], 0.5 - v[1], v[2], 1.0 - 2.0 * v[0]],
        ),
        84 => ("bevel", &[2_700], same),
        85 => ("leftBracket", &[1_800], of_height),
        86 => ("rightBracket", &[1_800], of_height),
        87 => ("leftBrace", &[1_800, 10_800], |v, _, h| {
            vec![v[0] * h, v[1]]
        }),
        88 => ("rightBrace", &[1_800, 10_800], |v, _, h| {
            vec![v[0] * h, v[1]]
        }),
        89 => ("leftUpArrow", &[9_257, 18_514, 7_200], corner_arrow),
        91 => ("bentArrow", &[15_126, 2_912], |v, w, h| {
            const HEAD: f64 = 12_158.0 / UNIT;
            vec![
                (HEAD - 2.0 * v[1]) * h,
                HEAD / 2.0 * h,
                (1.0 - v[0]) * w,
                0.4375,
            ]
        }),
        92 => ("star24", &[2_700], inner_radius),
        93 => ("stripedRightArrow", &[16_200, 5_400], right_arrow),
        94 => ("notchedRightArrow", &[16_200, 5_400], right_arrow),
        96 => ("smileyFace", &[17_520], |v, _, _| {
            vec![v[0] - 16_515.0 / UNIT]
        }),
        97 => ("verticalScroll", &[2_700], same),
        98 => ("horizontalScroll", &[2_700], same),
        99 | 100 => ("circularArrow", &[], none),
        101 => ("uturnArrow", &[], none),
        102 => ("curvedRightArrow", &[12_960, 19_440, 14_400], |v, w, h| {
            vec![
                (2.0 * v[1] - v[0] - 1.0) * h,
                (1.0 - v[0]) * h,
                (1.0 - v[2]) * w,
            ]
        }),
        103 => ("curvedLeftArrow", &[12_960, 19_440, 7_200], |v, w, h| {
            vec![(2.0 * v[1] - v[0] - 1.0) * h, (1.0 - v[0]) * h, v[2] * w]
        }),
        104 => ("curvedUpArrow", &[12_960, 19_440, 7_200], |v, w, h| {
            vec![(2.0 * v[1] - v[0] - 1.0) * w, (1.0 - v[0]) * w, v[2] * h]
        }),
        105 => ("curvedDownArrow", &[12_960, 19_440, 14_400], |v, w, h| {
            vec![
                (2.0 * v[1] - v[0] - 1.0) * w,
                (1.0 - v[0]) * w,
                (1.0 - v[2]) * h,
            ]
        }),
        106 => ("cloudCallout", &[1_350, 25_920], from_middle),
        107 => ("ellipseRibbon", &[5_400, 5_400, 18_900], |v, _, _| {
            vec![v[1], 1.0 - 2.0 * v[0], 1.0 - v[2]]
        }),
        108 => ("ellipseRibbon2", &[5_400, 16_200, 2_700], |v, _, _| {
            vec![1.0 - v[1], 1.0 - 2.0 * v[0], v[2]]
        }),
        109 => ("flowChartProcess", &[], none),
        110 => ("flowChartDecision", &[], none),
        111 => ("flowChartInputOutput", &[], none),
        112 => ("flowChartPredefinedProcess", &[], none),
        113 => ("flowChartInternalStorage", &[], none),
        114 => ("flowChartDocument", &[], none),
        115 => ("flowChartMultidocument", &[], none),
        116 => ("flowChartTerminator", &[], none),
        117 => ("flowChartPreparation", &[], none),
        118 => ("flowChartManualInput", &[], none),
        119 => ("flowChartManualOperation", &[], none),
        120 => ("flowChartConnector", &[], none),
        121 => ("flowChartPunchedCard", &[], none),
        122 => ("flowChartPunchedTape", &[], none),
        123 => ("flowChartSummingJunction", &[], none),
        124 => ("flowChartOr", &[], none),
        125 => ("flowChartCollate", &[], none),
        126 => ("flowChartSort", &[], none),
        127 => ("flowChartExtract", &[], none),
        128 => ("flowChartMerge", &[], none),
        129 => ("flowChartOfflineStorage", &[], none),
        130 => ("flowChartOnlineStorage", &[], none),
        131 => ("flowChartMagneticTape", &[], none),
        132 => ("flowChartMagneticDisk", &[], none),
        133 => ("flowChartMagneticDrum", &[], none),
        134 => ("flowChartDisplay", &[], none),
        135 => ("flowChartDelay", &[], none),
        176 => ("flowChartAlternateProcess", &[], none),
        177 => ("flowChartOffpageConnector", &[], none),
        182 => ("leftRightUpArrow", &[6_480, 8_640, 6_171], quad),
        183 => ("sun", &[5_400], same),
        184 => ("moon", &[10_800], of_width),
        185 => ("bracketPair", &[3_600], same),
        186 => ("bracePair", &[1_800], same),
        187 => ("star4", &[8_100], inner_radius),
        188 => ("doubleWave", &[1_404, 10_800], |v, _, _| {
            vec![v[0], v[1] - 0.5]
        }),
        189 => ("actionButtonBlank", &[], none),
        190 => ("actionButtonHome", &[], none),
        191 => ("actionButtonHelp", &[], none),
        192 => ("actionButtonInformation", &[], none),
        193 => ("actionButtonForwardNext", &[], none),
        194 => ("actionButtonBackPrevious", &[], none),
        195 => ("actionButtonEnd", &[], none),
        196 => ("actionButtonBeginning", &[], none),
        197 => ("actionButtonReturn", &[], none),
        198 => ("actionButtonDocument", &[], none),
        199 => ("actionButtonSound", &[], none),
        200 => ("actionButtonMovie", &[], none),
        _ => return None,
    })
}

/// Lines and brackets, which have no inside unless the file says so.
pub fn is_open(kind: u16) -> bool {
    matches!(kind, 19 | 20 | 32..=40 | 75 | 85..=88 | 185 | 186)
}

fn adjust(look: &Look<'_, '_>, index: usize) -> Option<i32> {
    look.int(id::ADJUST + index as u16)
}

/// An angle in degrees as DrawingML counts it.
pub fn turn(degrees: f64) -> i64 {
    (degrees.rem_euclid(360.0) * 60_000.0).round() as i64 % 21_600_000
}

fn preset_xml(name: &str, values: &[i64]) -> String {
    let mut list = String::new();
    let is_numbered = values.len() > 1 || name.contains("Connector");
    for (i, value) in values.iter().enumerate() {
        let handle = match (name, i) {
            ("hexagon", 0) => "adj".to_owned(),
            ("hexagon", _) => "vf".to_owned(),
            _ if is_numbered => format!("adj{}", i + 1),
            _ => "adj".to_owned(),
        };
        let _ = write!(list, r#"<a:gd name="{handle}" fmla="val {value}"/>"#);
    }
    format!(r#"<a:prstGeom prst="{name}"><a:avLst>{list}</a:avLst></a:prstGeom>"#)
}

/// The geometry element of a shape that is `w` by `h` in any unit.
pub fn to_xml(kind: u16, look: &Look<'_, '_>, w: f64, h: f64) -> String {
    let own = look.own();
    if own.data(id::VERTICES).is_some()
        && let Some(drawn) = drawn(look)
    {
        return drawn;
    }
    let side = w.min(h).max(1.0);
    let (w, h) = (w.max(1.0) / side, h.max(1.0) / side);
    let angle =
        |i: usize, default: f64| adjust(look, i).map_or(default, |v| fixed(v.cast_unsigned()));
    match kind {
        // The old trapezoid is wider at the top.
        8 => {
            let inset = f64::from(adjust(look, 0).unwrap_or(5_400)).clamp(0.0, UNIT / 2.0);
            return figure(
                UNIT,
                UNIT,
                &[(0.0, 0.0), (UNIT, 0.0), (UNIT - inset, UNIT), (inset, UNIT)],
            );
        }
        19 => return preset_xml("arc", &[turn(angle(0, -90.0)), turn(angle(1, 0.0))]),
        95 => {
            let from = angle(0, 180.0);
            let thickness = 0.5 - f64::from(adjust(look, 1).unwrap_or(5_400)) / UNIT;
            return preset_xml(
                "blockArc",
                &[turn(from), turn(180.0 - from), share(thickness)],
            );
        }
        _ => {}
    }
    let Some((name, defaults, convert)) = built_in(kind) else {
        return preset_xml("rect", &[]);
    };
    let values: Vec<f64> = defaults
        .iter()
        .enumerate()
        .map(|(i, default)| f64::from(adjust(look, i).unwrap_or(*default)) / UNIT)
        .collect();
    let values: Vec<i64> = convert(&values, w, h).into_iter().map(share).collect();
    preset_xml(name, &values)
}

fn share(value: f64) -> i64 {
    (value * 100_000.0).round().clamp(-1e9, 1e9) as i64
}

fn figure(w: f64, h: f64, points: &[(f64, f64)]) -> String {
    let mut path = Pen::default();
    for (i, point) in points.iter().enumerate() {
        path.command(if i == 0 { "moveTo" } else { "lnTo" }, &[*point]);
    }
    path.out.push_str("<a:close/>");
    custom(&format!(
        r#"<a:path w="{w:.0}" h="{h:.0}">{}</a:path>"#,
        path.out
    ))
}

fn custom(paths: &str) -> String {
    format!(
        r#"<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst>{paths}</a:pathLst></a:custGeom>"#
    )
}

/// Writes path commands relative to the drawing's own corner.
#[derive(Default)]
struct Pen {
    out: String,
    corner: (f64, f64),
    at: (f64, f64),
    is_open: bool,
    count: usize,
}

impl Pen {
    fn command(&mut self, name: &str, points: &[(f64, f64)]) {
        self.count += 1;
        if self.count > MAX_COMMANDS {
            return;
        }
        let _ = write!(self.out, "<a:{name}>");
        for (x, y) in points {
            let place = |v: f64, from: f64| (v - from).round().clamp(-2e9, 2e9) as i64;
            let _ = write!(
                self.out,
                r#"<a:pt x="{}" y="{}"/>"#,
                place(*x, self.corner.0),
                place(*y, self.corner.1)
            );
        }
        let _ = write!(self.out, "</a:{name}>");
        if let Some(last) = points.last() {
            self.at = *last;
        }
        self.is_open = true;
    }

    fn ensure_open(&mut self) {
        if !self.is_open {
            self.command("moveTo", &[self.at]);
        }
    }

    /// A line to the start of an arc, or a new figure there.
    fn lead_to(&mut self, point: (f64, f64), starts: bool) {
        if starts || !self.is_open {
            self.command("moveTo", &[point]);
        } else if point != self.at {
            self.command("lnTo", &[point]);
        }
    }

    /// Part of an ellipse as curves. Angles are in radians, clockwise.
    fn arc(&mut self, center: (f64, f64), radii: (f64, f64), from: f64, sweep: f64, starts: bool) {
        let point = |a: f64| (center.0 + radii.0 * a.cos(), center.1 + radii.1 * a.sin());
        self.lead_to(point(from), starts);
        let steps = (sweep.abs() / std::f64::consts::FRAC_PI_2)
            .ceil()
            .clamp(1.0, 8.0);
        let step = sweep / steps;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a = from;
        for _ in 0..steps as usize {
            let b = a + step;
            let (p, q) = (point(a), point(b));
            self.command(
                "cubicBezTo",
                &[
                    (p.0 - k * radii.0 * a.sin(), p.1 + k * radii.1 * a.cos()),
                    (q.0 + k * radii.0 * b.sin(), q.1 - k * radii.1 * b.cos()),
                    q,
                ],
            );
            a = b;
        }
    }
}

/// Values that points can refer to: handles, formulas, and the edges of the drawing.
struct Guides {
    values: Vec<f64>,
    handles: [f64; 10],
    /// Left, top, right, and bottom.
    edges: [f64; 4],
}

impl Guides {
    fn read(look: &Look<'_, '_>, edges: [f64; 4]) -> Self {
        let mut out = Self {
            values: Vec::new(),
            handles: std::array::from_fn(|i| f64::from(adjust(look, i).unwrap_or(0))),
            edges,
        };
        let Some(data) = look.data(id::GUIDES) else {
            return out;
        };
        let (size, items) = list(data);
        if size != 8 {
            return out;
        }
        for item in items.take(MAX_GUIDES) {
            let head = u16_at(item, 0).unwrap_or(0);
            let value = |i: usize| {
                let raw = u16_at(item, 2 + i * 2).unwrap_or(0);
                if head >> (13 + i) & 1 != 0 {
                    out.named(raw)
                } else {
                    f64::from(raw.cast_signed())
                }
            };
            let (a, b, c) = (value(0), value(1), value(2));
            let ratio = |top: f64, bottom: f64| if bottom == 0.0 { 0.0 } else { top / bottom };
            // Angles here are 16.16 degrees.
            let radians = |v: f64| (v / 65_536.0).to_radians();
            let degrees = |v: f64| v.to_degrees() * 65_536.0;
            let result = match head & 0x1fff {
                0 => a + b - c,
                1 => ratio(a * b, c),
                2 => (a + b) / 2.0,
                3 => a.abs(),
                4 => a.min(b),
                5 => a.max(b),
                6 => {
                    if a > 0.0 {
                        b
                    } else {
                        c
                    }
                }
                7 => (a * a + b * b + c * c).sqrt(),
                8 => degrees(b.atan2(a)),
                9 => a * radians(b).sin(),
                10 => a * radians(b).cos(),
                11 => a * c.atan2(b).cos(),
                12 => a * c.atan2(b).sin(),
                13 => a.max(0.0).sqrt(),
                14 => a + b * 65_536.0 - c * 65_536.0,
                15 => c * (1.0 - ratio(a, b).powi(2)).max(0.0).sqrt(),
                16 => a * radians(b).tan(),
                _ => 0.0,
            };
            out.values
                .push(if result.is_finite() { result } else { 0.0 });
        }
        out
    }

    fn named(&self, name: u16) -> f64 {
        match name {
            0x140..=0x143 => self.edges[usize::from(name - 0x140)],
            0x147..=0x150 => self.handles[usize::from(name - 0x147)],
            0x400.. => *self.values.get(usize::from(name - 0x400)).unwrap_or(&0.0),
            _ => 0.0,
        }
    }

    /// A coordinate, which is a number or, with the top bit set, a formula.
    fn coordinate(&self, value: i32) -> f64 {
        let raw = value.cast_unsigned();
        if raw >> 16 == 0x8000 {
            *self.values.get((raw & 0xffff) as usize).unwrap_or(&0.0)
        } else {
            f64::from(value)
        }
    }
}

fn drawn(look: &Look<'_, '_>) -> Option<String> {
    let own = look.own();
    let edge = |i: u16, default: i32| {
        f64::from(own.get(id::PATH_LEFT + i).map_or(default, u32::cast_signed))
    };
    let mut edges = [edge(0, 0), edge(1, 0), edge(2, 21_600), edge(3, 21_600)];
    if edges[2] < edges[0] || edges[3] < edges[1] {
        return None;
    }
    let guides = Guides::read(look, edges);
    let (size, items) = list(own.data(id::VERTICES)?);
    let points: Vec<(f64, f64)> = items
        .filter_map(|item| {
            Some(match size {
                4 => (f64::from(i16_at(item, 0)?), f64::from(i16_at(item, 2)?)),
                8 => (
                    guides.coordinate(i32_at(item, 0)?),
                    guides.coordinate(i32_at(item, 4)?),
                ),
                _ => return None,
            })
        })
        .collect();
    if points.is_empty() {
        return None;
    }
    // Some programs leave out the size of the drawing.
    let around = |pick: fn(&(f64, f64)) -> f64| {
        points
            .iter()
            .map(pick)
            .fold((f64::MAX, f64::MIN), |(low, high), v| {
                (low.min(v), high.max(v))
            })
    };
    if edges[2] == edges[0] {
        (edges[0], edges[2]) = around(|p| p.0);
    }
    if edges[3] == edges[1] {
        (edges[1], edges[3]) = around(|p| p.1);
    }
    let (w, h) = (edges[2] - edges[0], edges[3] - edges[1]);
    let segments: Vec<u16> = own
        .data(id::SEGMENTS)
        .map(|data| list(data).1.filter_map(|item| u16_at(item, 0)).collect())
        .unwrap_or_default();
    let segments = if segments.is_empty() {
        plain_segments(own.get(id::PATH_KIND).unwrap_or(1), points.len())
    } else {
        segments
    };
    let paths = paths(&segments, &points, (edges[0], edges[1]), (w, h));
    (!paths.is_empty()).then(|| custom(&paths))
}

/// Drawings without segments join all of their points the same way.
fn plain_segments(kind: u32, points: usize) -> Vec<u16> {
    let rest = points.saturating_sub(1).min(0x1fff) as u16;
    let mut out = vec![0x4000];
    out.push(if matches!(kind, 2 | 3) {
        0x2000 | (rest / 3)
    } else {
        rest
    });
    if matches!(kind, 1 | 3) {
        out.push(0x6001);
    }
    out.push(0x8000);
    out
}

fn paths(segments: &[u16], points: &[(f64, f64)], corner: (f64, f64), size: (f64, f64)) -> String {
    let mut out = String::new();
    let mut pen = Pen {
        corner,
        ..Pen::default()
    };
    let (mut fills, mut strokes) = (true, true);
    let mut next = points.iter().copied();
    let mut finish = |pen: &mut Pen, fills: &mut bool, strokes: &mut bool| {
        if !pen.out.is_empty() {
            let fill = if *fills { "" } else { r#" fill="none""# };
            let stroke = if *strokes { "" } else { r#" stroke="0""# };
            let _ = write!(
                out,
                r#"<a:path w="{:.0}" h="{:.0}"{fill}{stroke}>{}</a:path>"#,
                size.0, size.1, pen.out
            );
        }
        pen.out.clear();
        pen.is_open = false;
        (*fills, *strokes) = (true, true);
    };
    for segment in segments {
        if pen.count > MAX_COMMANDS {
            break;
        }
        let count = usize::from(segment & 0x1fff);
        match segment >> 13 {
            0 => {
                for point in next.by_ref().take(count.max(1)) {
                    pen.ensure_open();
                    pen.command("lnTo", &[point]);
                }
            }
            1 => {
                for _ in 0..count.max(1) {
                    let (Some(a), Some(b), Some(c)) = (next.next(), next.next(), next.next())
                    else {
                        break;
                    };
                    pen.ensure_open();
                    pen.command("cubicBezTo", &[a, b, c]);
                }
            }
            2 => {
                if let Some(point) = next.next() {
                    pen.command("moveTo", &[point]);
                }
            }
            3 => {
                if pen.is_open {
                    pen.out.push_str("<a:close/>");
                    pen.is_open = false;
                }
            }
            4 => finish(&mut pen, &mut fills, &mut strokes),
            _ => {
                let count = usize::from(segment & 0xff);
                match segment >> 8 & 0x1f {
                    10 => fills = false,
                    11 => strokes = false,
                    escape => {
                        let mut taken = next.by_ref().take(count);
                        escape_segment(escape, &mut taken, &mut pen);
                        taken.for_each(drop);
                    }
                }
            }
        }
    }
    finish(&mut pen, &mut fills, &mut strokes);
    out
}

/// Arcs, quarter ellipses, and quadratic curves.
fn escape_segment(kind: u16, points: &mut dyn Iterator<Item = (f64, f64)>, pen: &mut Pen) {
    let turn = std::f64::consts::TAU;
    match kind {
        // Around a center, with half the size, then the start and sweep in 16.16 degrees.
        1 | 2 => {
            while let (Some(center), Some(radii), Some(angles)) =
                (points.next(), points.next(), points.next())
            {
                let radians = |v: f64| (v / 65_536.0).to_radians().clamp(-turn, turn);
                pen.arc(
                    center,
                    radii,
                    radians(angles.0),
                    radians(angles.1),
                    kind == 2,
                );
            }
        }
        // Within a box, from one point's direction to another's.
        3..=6 => {
            while let (Some(a), Some(b), Some(from), Some(to)) =
                (points.next(), points.next(), points.next(), points.next())
            {
                let center = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                let radii = ((b.0 - a.0).abs() / 2.0, (b.1 - a.1).abs() / 2.0);
                if radii.0 == 0.0 || radii.1 == 0.0 {
                    continue;
                }
                let angle =
                    |p: (f64, f64)| ((p.1 - center.1) / radii.1).atan2((p.0 - center.0) / radii.0);
                let (start, end) = (angle(from), angle(to));
                let sweep = if kind >= 5 {
                    (end - start).rem_euclid(turn)
                } else {
                    -(start - end).rem_euclid(turn)
                };
                pen.arc(center, radii, start, sweep, matches!(kind, 4 | 6));
            }
        }
        7 | 8 => {
            // The circle's share of a control line.
            const K: f64 = 0.552_285;
            let mut across = kind == 7;
            for to in points {
                pen.ensure_open();
                let from = pen.at;
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                let (a, b) = if across {
                    ((from.0 + dx * K, from.1), (to.0, to.1 - dy * K))
                } else {
                    ((from.0, from.1 + dy * K), (to.0 - dx * K, to.1))
                };
                pen.command("cubicBezTo", &[a, b, to]);
                across = !across;
            }
        }
        9 => {
            while let (Some(a), Some(b)) = (points.next(), points.next()) {
                pen.ensure_open();
                pen.command("quadBezTo", &[a, b]);
            }
        }
        _ => {}
    }
}
