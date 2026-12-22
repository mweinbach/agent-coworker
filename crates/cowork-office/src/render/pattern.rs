//! The two-color fill patterns of Word, Excel, and PowerPoint.

use std::sync::Arc;

use super::image::ImageData;
use super::{Color, Fill, Rect};

/// Pixels along one side of a pattern.
const SIDE: u32 = 8;
/// A pattern pixel is one pixel of a 96 dpi screen.
const TILE_POINTS: f32 = SIDE as f32 * 0.75;

/// The fill for a pattern name from any of the three formats, such as `pct25`, `dkUpDiag`,
/// `lightGray`, or `diagStripe`. `None` for an unknown name.
pub fn fill(name: &str, foreground: Color, background: Color) -> Option<Fill> {
    let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let c = if is_foreground(name, x, y)? {
                foreground
            } else {
                background
            };
            rgba.extend([c.r, c.g, c.b, c.a]);
        }
    }
    Some(Fill::Tile {
        image: Arc::new(ImageData {
            width: SIDE,
            height: SIDE,
            rgba,
        }),
        tile: Rect::new(0.0, 0.0, TILE_POINTS, TILE_POINTS),
        smooth: false,
    })
}

/// The pattern that looks most like an 8 by 8 bitmap, row by row with the foreground as true.
/// `None` when no pattern comes close.
pub fn closest(bits: &[bool; 64]) -> Option<&'static str> {
    let differences = |name: &str| {
        // The same pattern may start at another corner.
        (0..SIDE * SIDE)
            .map(|shift| {
                let (dx, dy) = (shift % SIDE, shift / SIDE);
                (0..SIDE * SIDE)
                    .filter(|i| {
                        let (x, y) = ((i % SIDE + dx) % SIDE, (i / SIDE + dy) % SIDE);
                        is_foreground(name, x, y) != Some(bits[*i as usize])
                    })
                    .count()
            })
            .min()
            .unwrap_or(usize::MAX)
    };
    PRESETS
        .iter()
        .map(|name| (differences(name), *name))
        .min_by_key(|(count, _)| *count)
        .filter(|(count, _)| *count <= CLOSE)
        .map(|(_, name)| name)
}

/// Pixels that may differ between a bitmap and the pattern it is taken for.
const CLOSE: usize = 6;

/// The names of DrawingML patterns.
const PRESETS: [&str; 48] = [
    "pct5",
    "pct10",
    "pct20",
    "pct25",
    "pct30",
    "pct40",
    "pct50",
    "pct60",
    "pct70",
    "pct75",
    "pct80",
    "pct90",
    "ltHorz",
    "ltVert",
    "ltDnDiag",
    "ltUpDiag",
    "dkHorz",
    "dkVert",
    "dkDnDiag",
    "dkUpDiag",
    "narHorz",
    "narVert",
    "wdDnDiag",
    "wdUpDiag",
    "dashHorz",
    "dashVert",
    "dashDnDiag",
    "dashUpDiag",
    "smGrid",
    "lgGrid",
    "dotGrid",
    "smCheck",
    "lgCheck",
    "openDmnd",
    "dotDmnd",
    "solidDmnd",
    "smConfetti",
    "lgConfetti",
    "horzBrick",
    "diagBrick",
    "plaid",
    "sphere",
    "weave",
    "divot",
    "shingle",
    "wave",
    "trellis",
    "zigZag",
];

/// Spreads `percent` of the pixels evenly.
fn dither(percent: u32, x: u32, y: u32) -> bool {
    // The rank of each pixel in an 8x8 ordered dither.
    let mixed = x ^ y;
    let mut rank = 0;
    for bit in 0..3 {
        rank = (rank << 2) | (((mixed >> bit) & 1) << 1) | ((y >> bit) & 1);
    }
    rank * 100 < percent * SIDE * SIDE
}

fn is_foreground(name: &str, x: u32, y: u32) -> Option<bool> {
    let down = (x + SIDE - y) % SIDE;
    let up = (x + y) % SIDE;
    // Distances from the middle of the tile, for diamonds and dots.
    let from_middle = x.abs_diff(4) + y.abs_diff(4);
    if let Some(percent) = name.strip_prefix("pct") {
        return Some(dither(percent.parse().ok()?, x, y));
    }
    let every = |value: u32, step: u32| value.is_multiple_of(step);
    Some(match name {
        "gray0625" => dither(6, x, y),
        "gray125" => dither(13, x, y),
        "lightGray" => dither(25, x, y),
        "mediumGray" => dither(50, x, y),
        "darkGray" => dither(75, x, y),
        "horz" | "horzStripe" => y == 0,
        "vert" | "vertStripe" => x == 0,
        "ltHorz" | "lightHorizontal" | "thinHorzStripe" => every(y, 4),
        "ltVert" | "lightVertical" | "thinVertStripe" => every(x, 4),
        "dkHorz" | "darkHorizontal" => y % 4 < 2,
        "dkVert" | "darkVertical" => x % 4 < 2,
        "narHorz" => every(y, 2),
        "narVert" => every(x, 2),
        "dashHorz" => (y == 0 && x < 4) || (y == 4 && x >= 4),
        "dashVert" => (x == 0 && y < 4) || (x == 4 && y >= 4),
        "cross" | "lgGrid" | "horzCross" => x == 0 || y == 0,
        "smGrid" | "lightGrid" | "thinHorzCross" => every(x, 4) || every(y, 4),
        "darkGrid" => x % 4 < 2 || y % 4 < 2,
        "dotGrid" => (y == 0 && every(x, 2)) || (x == 0 && every(y, 2)),
        "dnDiag" | "reverseDiagStripe" => down == 0,
        "upDiag" | "diagStripe" => up == 7,
        "ltDnDiag" | "lightDown" | "thinReverseDiagStripe" => every(down, 4),
        "ltUpDiag" | "lightUp" | "thinDiagStripe" => up % 4 == 3,
        "dkDnDiag" | "darkDown" => down % 4 < 2,
        "dkUpDiag" | "darkUp" => up % 4 > 1,
        "wdDnDiag" => down < 3,
        "wdUpDiag" => up > 4,
        "dashDnDiag" => every(down, 4) && y < 4,
        "dashUpDiag" => up % 4 == 3 && y < 4,
        "diagCross" | "openDmnd" => down == 0 || up == 7,
        "lightTrellis" | "thinDiagCross" => every(down, 4) || up % 4 == 3,
        "darkTrellis" | "trellis" => down % 4 < 2 || up % 4 > 1,
        "dotDmnd" => (down == 0 || up == 0) && every(x, 2),
        "solidDmnd" => from_middle < 4,
        "smCheck" => every(x / 2 + y / 2, 2),
        "lgCheck" => every(x / 4 + y / 4, 2),
        "smConfetti" => every(x * 5 + y * 3, 8),
        "lgConfetti" => every((x / 2) * 5 + (y / 2) * 3, 4) && !every(x / 2 + y, 3),
        "horzBrick" => every(y, 4) || x == if y < 4 { 0 } else { 4 },
        "diagBrick" => up == 7 || (down == 0 && x < 4),
        "plaid" => (y < 4 && every(x + y, 2)) || (y >= 4 && x < 4),
        "sphere" => from_middle == 3 || (x < 4 && y < 4 && every(x + y, 3)),
        "weave" => down == 0 || (up == 7 && x % 4 < 2),
        "divot" => {
            (x == 1 && y == 1) || (x == 2 && y == 2) || (x == 6 && y == 5) || (x == 5 && y == 6)
        }
        "shingle" => up == 7 || (y == 7 && x < 3) || (down == 4 && x < 4),
        "wave" => y % 4 == [2, 1, 1, 2, 2, 3, 3, 2][x as usize],
        "zigZag" => y % 4 == [0, 1, 2, 3, 3, 2, 1, 0][x as usize],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coverage(name: &str) -> f32 {
        let Some(Fill::Tile { image, .. }) = fill(name, Color::BLACK, Color::WHITE) else {
            panic!("{name} is unknown");
        };
        let dark = image.rgba.as_chunks::<4>().0.iter().filter(|p| p[0] == 0);
        dark.count() as f32 / 64.0
    }

    #[test]
    fn a_bitmap_finds_its_pattern_again() {
        for name in ["dkUpDiag", "lgGrid", "smCheck", "pct25", "wdDnDiag"] {
            let bits = std::array::from_fn(|i| {
                is_foreground(name, (i as u32 + 3) % 8, i as u32 / 8).unwrap()
            });
            assert_eq!(closest(&bits), Some(name));
        }
        let letter = std::array::from_fn(|i| i % 8 < 5 && i / 8 < 5 && (i % 8 == 0 || i / 8 != 2));
        assert_eq!(closest(&letter), None);
    }

    #[test]
    fn percentages_cover_about_that_much() {
        for percent in [5, 10, 20, 25, 50, 75, 90] {
            let covered = coverage(&format!("pct{percent}"));
            assert!(
                (covered - percent as f32 / 100.0).abs() < 0.02,
                "pct{percent}: {covered}"
            );
        }
        assert_eq!(coverage("mediumGray"), 0.5);
        assert_eq!(coverage("horz"), 0.125);
        assert_eq!(coverage("smCheck"), 0.5);
        assert!(fill("nope", Color::BLACK, Color::WHITE).is_none());
        assert!(fill("pctx", Color::BLACK, Color::WHITE).is_none());
    }
}
