//! Slicers and timelines: where their buttons are, and how they look.
//!
//! An editor puts its own buttons at the same places in the same colors, so that a page and the
//! screen show the same.

use super::{path_of, rgb};
use crate::render::fonts::FontBook;
use crate::render::text::{ParagraphOptions, TextRun, TextStyle, layout_paragraph, measure};
use crate::render::{Fill, Op, PathBuilder, Rect, Stroke, Transform};
use crate::sheets::model::{Rgb, Theme};
use crate::sheets::slicers::{Buttons, Face, Slicer, Timeline};
use crate::sheets::styles::tint;

/// Space between the edge of the box and what is in it, in points.
pub const PAD: f32 = 6.0;
/// Space between two buttons.
pub const GAP: f32 = 2.5;
pub const HEADER: f32 = 24.0;
/// The line of a timeline with the chosen days and the size of its steps.
pub const SUMMARY: f32 = 18.0;
/// The lines with the names above the tiles of a timeline.
pub const LABEL: f32 = 13.0;
pub const TILE: (f32, f32) = (38.0, 16.0);
pub const TEXT_SIZE: f32 = 10.5;
pub const SMALL_TEXT: f32 = 8.0;
/// Accent colors in a theme.
const ACCENT: usize = 4;

/// The colors of one style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlicerColors {
    pub ground: Rgb,
    pub frame: Rgb,
    pub text: Rgb,
    /// The line below the caption, and the sign that something is chosen.
    pub accent: Rgb,
    /// Fill and text of a button that is chosen, and of one that is not.
    pub chosen: (Rgb, Rgb),
    pub other: (Rgb, Rgb),
    pub edge: Rgb,
    /// The text of a button without data.
    pub faint: Rgb,
}

pub fn slicer_colors(style: Option<&str>, theme: &Theme) -> SlicerColors {
    let style = style.unwrap_or_default().trim_start_matches("Time");
    let number = |rest: &str| rest.parse::<usize>().ok().filter(|n| (1..=6).contains(n));
    let light = style.strip_prefix("SlicerStyleLight").and_then(number);
    let dark = style.strip_prefix("SlicerStyleDark").and_then(number);
    let is_gray = style.starts_with("SlicerStyleOther");
    let accent = if is_gray {
        tint(theme.colors[1], 0.5)
    } else {
        theme.colors[ACCENT - 1 + light.or(dark).unwrap_or(1)]
    };
    let (ground, text) = (theme.colors[0], theme.colors[1]);
    let (chosen, other) = if dark.is_some() {
        ((accent, ground), (tint(accent, 0.8), text))
    } else {
        ((tint(accent, 0.6), text), (ground, text))
    };
    SlicerColors {
        ground,
        frame: tint(accent, 0.4),
        text,
        accent,
        chosen,
        other,
        edge: tint(text, 0.8),
        faint: tint(text, 0.5),
    }
}

/// The places in a box, in points from its corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Places {
    /// The line with the caption, when it has one.
    pub header: Option<Rect>,
    /// The sign that clears the filter.
    pub clear: Option<Rect>,
    /// What is left for the buttons or tiles.
    pub body: Rect,
}

pub fn slicer_places(slicer: &Slicer, width: f32, height: f32) -> Places {
    let header = slicer
        .shows_caption
        .then(|| Rect::new(0.0, 0.0, width, HEADER.min(height)));
    let clear =
        header.map(|h| Rect::new((width - PAD - 14.0).max(0.0), h.h / 2.0 - 7.0, 14.0, 14.0));
    let mut top = header.map_or(PAD, |h| h.h + PAD);
    if slicer.is_timeline() {
        top += SUMMARY;
    }
    let body = Rect::new(
        PAD,
        top,
        (width - 2.0 * PAD).max(1.0),
        (height - top - PAD).max(1.0),
    );
    Places {
        header,
        clear,
        body,
    }
}

/// The width of a button when `columns` of them stand next to each other.
pub fn button_width(columns: u32, width: f32) -> f32 {
    let columns = columns.max(1) as f32;
    ((width - GAP * (columns - 1.0)) / columns).max(1.0)
}

struct Painter<'a> {
    colors: SlicerColors,
    font: &'a str,
    out: Vec<Op>,
}

impl Painter<'_> {
    fn style(&self, size: f32, bold: bool, color: Rgb) -> TextStyle {
        TextStyle {
            family: self.font.to_owned(),
            size,
            bold,
            color: rgb(color),
            ..TextStyle::default()
        }
    }

    /// One line of text in the middle of the height of `rect`, cut at its edges.
    fn text(&mut self, text: &str, rect: Rect, style: TextStyle) {
        if text.trim().is_empty() || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        // Nothing past the edge is seen, however long the text is.
        let text: String = text.chars().take(400).filter(|c| *c != '\n').collect();
        let runs = [TextRun::new(text, style)];
        let layout = layout_paragraph(FontBook::shared(), &runs, &ParagraphOptions::default());
        let mut ops = Vec::new();
        layout.draw(rect.x, rect.y + (rect.h - layout.height) / 2.0, &mut ops);
        self.out.push(clipped(rect, ops));
    }

    fn area(&mut self, rect: Rect, fill: Rgb, edge: Option<Rgb>) {
        self.out.extend(rect.to_path().map(|path| Op::Path {
            path,
            fill: Some(Fill::Solid(rgb(fill))),
            even_odd: false,
            stroke: edge.map(|c| Stroke::solid(rgb(c), 0.75)),
        }));
    }

    fn header(&mut self, slicer: &Slicer, places: &Places) {
        let (Some(header), Some(clear)) = (places.header, places.clear) else {
            return;
        };
        let room = Rect::new(
            header.x + PAD,
            header.y,
            (clear.x - header.x - PAD - 4.0).max(0.0),
            header.h,
        );
        let style = self.style(TEXT_SIZE, true, self.colors.text);
        self.text(&slicer.caption, room, style);
        let line = |from, to, color: Rgb| Op::line(from, to, Stroke::solid(rgb(color), 1.0));
        let y = header.y + header.h;
        let ends = ((header.x + PAD, y), (header.x + header.w - PAD, y));
        self.out.extend(line(ends.0, ends.1, self.colors.accent));
        // A funnel, with a cross once there is something to clear.
        let is_on = slicer.is_filtering();
        let color = if is_on {
            self.colors.accent
        } else {
            self.colors.edge
        };
        let mut path = PathBuilder::new();
        let at = |x: f32, y: f32| (clear.x + x, clear.y + y);
        for (i, (x, y)) in [
            (1.0, 2.0),
            (11.0, 2.0),
            (7.2, 6.8),
            (7.2, 11.5),
            (4.8, 10.0),
            (4.8, 6.8),
        ]
        .map(|(x, y)| at(x, y))
        .into_iter()
        .enumerate()
        {
            if i == 0 {
                path.move_to(x, y)
            } else {
                path.line_to(x, y)
            }
        }
        path.close();
        self.out.extend(path.finish().map(|path| Op::Path {
            path,
            fill: Some(Fill::Solid(rgb(color))),
            even_odd: false,
            stroke: None,
        }));
        if is_on {
            self.out
                .extend(line(at(9.0, 8.5), at(13.0, 12.5), self.colors.text));
            self.out
                .extend(line(at(13.0, 8.5), at(9.0, 12.5), self.colors.text));
        }
    }

    fn buttons(&mut self, own: &Buttons, body: Rect) {
        let width = button_width(own.columns, body.w);
        for (at, item) in own.items.iter().enumerate() {
            let (row, col) = (
                at / own.columns.max(1) as usize,
                at % own.columns.max(1) as usize,
            );
            let rect = Rect::new(
                body.x + col as f32 * (width + GAP),
                body.y + row as f32 * (own.row_height + GAP),
                width,
                own.row_height,
            );
            if rect.y >= body.y + body.h {
                break;
            }
            let (fill, text) = if item.chosen {
                self.colors.chosen
            } else {
                self.colors.other
            };
            // Without data a chosen button is paler as well.
            let (fill, text) = match item.empty {
                true if item.chosen => (tint(fill, 0.6), self.colors.faint),
                true => (fill, self.colors.faint),
                false => (fill, text),
            };
            self.area(rect, fill, Some(self.colors.edge));
            let room = Rect::new(rect.x + 5.0, rect.y, rect.w - 7.0, rect.h);
            let style = self.style(TEXT_SIZE, false, text);
            self.text(&item.text, room, style);
        }
    }

    fn timeline(&mut self, own: &Timeline, body: Rect) {
        let summary = Rect::new(body.x, body.y - SUMMARY, body.w, SUMMARY);
        let level = own.level.name().to_uppercase();
        let small = self.style(SMALL_TEXT, false, self.colors.text);
        let width = measure(FontBook::shared(), &level, &small) + 2.0;
        let style = self.style(TEXT_SIZE, false, self.colors.text);
        let left = Rect::new(
            summary.x,
            summary.y,
            (summary.w - width - 6.0).max(0.0),
            summary.h,
        );
        self.text(&own.words(), left, style);
        let right = Rect::new(summary.x + summary.w - width, summary.y, width, summary.h);
        self.text(&level, right, small.clone());
        let periods = own.periods();
        let start = first_tile(own, &periods, body.w);
        for (at, period) in periods.iter().enumerate().skip(start) {
            let x = body.x + (at - start) as f32 * TILE.0;
            if x >= body.x + body.w {
                break;
            }
            // The first tile in view says which year it is in.
            let above = period.above.clone().or_else(|| {
                let mut before = periods[..at].iter().rev();
                (at == start).then(|| before.find_map(|p| p.above.clone()))?
            });
            if let Some(above) = above {
                let room = Rect::new(x, body.y, body.x + body.w - x, LABEL);
                self.text(&above, room, small.clone());
            }
            let room = Rect::new(x, body.y + LABEL, TILE.0 - 1.0, LABEL);
            self.text(&period.text, room, small.clone());
            let tile = Rect::new(x, body.y + 2.0 * LABEL, TILE.0 - 1.0, TILE.1);
            let is_on = own.is_chosen(period);
            let fill = if is_on {
                self.colors.accent
            } else {
                self.colors.edge
            };
            self.area(tile, fill, None);
        }
    }
}

/// The tile at the left edge. The tiles do not start later than needed to fill the box.
pub fn first_tile(own: &Timeline, periods: &[crate::sheets::slicers::Period], width: f32) -> usize {
    let fitting = (width / TILE.0).floor().max(1.0) as usize;
    let wanted = periods
        .iter()
        .position(|p| p.last >= own.scroll)
        .unwrap_or(0);
    wanted.min(periods.len().saturating_sub(fitting))
}

fn clipped(rect: Rect, ops: Vec<Op>) -> Op {
    Op::Group {
        transform: Transform::identity(),
        clip: path_of(rect),
        opacity: 1.0,
        ops,
    }
}

/// Draws a slicer or timeline with its frame at `rect`.
pub fn draw(slicer: &Slicer, theme: &Theme, rect: Rect, out: &mut Vec<Op>) {
    let mut painter = Painter {
        colors: slicer_colors(slicer.style.as_deref(), theme),
        font: &theme.minor_font,
        out: Vec::new(),
    };
    let whole = Rect::new(0.0, 0.0, rect.w, rect.h);
    painter.area(whole, painter.colors.ground, Some(painter.colors.frame));
    let places = slicer_places(slicer, rect.w, rect.h);
    painter.header(slicer, &places);
    let mut inside = std::mem::take(&mut painter.out);
    match &slicer.face {
        Face::Buttons(own) => painter.buttons(own, places.body),
        Face::Timeline(own) => painter.timeline(own, places.body),
    }
    let ops = std::mem::take(&mut painter.out);
    // The edge of a button may lie on that of the room for them.
    let room = Rect::new(
        places.body.x - 1.0,
        places.body.y - 1.0 - if slicer.is_timeline() { SUMMARY } else { 0.0 },
        places.body.w + 2.0,
        places.body.h + 2.0 + if slicer.is_timeline() { SUMMARY } else { 0.0 },
    );
    inside.push(clipped(room, ops));
    out.push(Op::Group {
        transform: Transform::from_translate(rect.x, rect.y),
        clip: path_of(Rect::new(-0.5, -0.5, rect.w + 1.0, rect.h + 1.0)),
        opacity: 1.0,
        ops: inside,
    });
}
