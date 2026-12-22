//! Presentations: reading, editing, and drawing slides.

mod chart;
mod check;
mod create;
mod deck;
mod draw;
mod edit;
pub(crate) mod geometry;
mod letters;
mod macros;
mod morph;
mod motion;
mod number;
mod package;
mod paint;
pub(crate) mod ppt;
mod read;
mod stage;
mod table;
#[cfg(test)]
mod tests;
mod text;
mod theme;
mod themes;
mod words;
mod xml;

use crate::render::{Color, LaidOut, LaidOutPage, PageSelection};

pub use check::Issue;
pub use create::{THEMES, create};
pub use deck::{Deck, SlideRef};
pub use draw::{DrawOptions, DrawnSlide, ShapeBox, TextFit};
pub use edit::{Clip, Files, OPERATIONS, Source, file_paths};
pub use letters::Spot;
pub use morph::{Pair, Passage, between};
pub use motion::{
    Bookmark, Caption, CaptionTrack, Cause, Class, Command, DIRECTIONS, Dress, EFFECTS, Edge,
    Effect, EffectKind, Filter, Media, MediaFile, MediaSpot, MediaStart, MorphBy, Motion, Paint,
    Part, Playing, Pose, Probe, Region, Row, Shade, ShadeKind, Sound, Spread, Start, Step, Style,
    Timeline, Tint, Transition, TransitionGroup, TransitionInfo, TransitionKind, Unit, Variant,
    captions, probe, transitions,
};
pub use read::ReadOptions;
pub use stage::{Actor, Layer, Piece, Stage, View};
pub use text::Anchor;
pub use words::{Look, ParagraphLook, Words, WordsOf};

/// A length from the file in points. Plain numbers are English Metric Units.
fn emu(raw: &str) -> f32 {
    let raw = raw.trim();
    let value = match raw.find(|c: char| c.is_ascii_alphabetic()) {
        // Numbers such as 1e5 are not used, so letters are always a unit.
        Some(at) => {
            let number: f64 = raw[..at].trim().parse().unwrap_or(0.0);
            number
                * match &raw[at..] {
                    "in" => 72.0,
                    "cm" => 72.0 / 2.54,
                    "mm" => 72.0 / 25.4,
                    "pc" | "pi" => 12.0,
                    _ => 1.0,
                }
        }
        None => raw.parse::<f64>().unwrap_or(0.0) / 12_700.0,
    };
    if value.is_finite() {
        value.clamp(-1e6, 1e6) as f32
    } else {
        0.0
    }
}

/// The file's contents as text a model can read, without layout.
pub fn to_text(bytes: &[u8], _file_name: &str) -> Result<String, String> {
    let slides = Slides::open(bytes)?;
    let mut out = String::new();
    for index in 0..slides.len() {
        out.push_str(&format!("# Slide {}\n", index + 1));
        for block in slides.text(index) {
            out.push_str(&block);
            out.push('\n');
        }
        let notes = slides.speaker_notes(index);
        if !notes.is_empty() {
            out.push_str(&format!("Notes: {notes}\n"));
        }
        out.push('\n');
    }
    Ok(out)
}

/// Lays out the selected slides for drawing.
pub fn layout(bytes: &[u8], _file_name: &str, pages: PageSelection) -> Result<LaidOut, String> {
    Slides::open(bytes)?.layout(pages)
}

/// Whether a file has the format of PowerPoint 97-2003 rather than a newer one.
pub fn is_old(bytes: &[u8]) -> bool {
    ppt::is_compound_file(bytes)
}

/// The extension that a file with an old one, such as `ppt`, gets when it is saved in the new
/// format.
pub fn new_extension(old: &str) -> Option<&'static str> {
    match old.to_ascii_lowercase().as_str() {
        "ppt" => Some("pptx"),
        "pps" => Some("ppsx"),
        "pot" => Some("potx"),
        _ => None,
    }
}

/// Opens a presentation of any format. One in the old format becomes a new deck, and the notes
/// say what did not come along.
pub fn open_any(bytes: &[u8]) -> Result<(Deck, Vec<String>), String> {
    if is_old(bytes) {
        let converted = ppt::convert(bytes)?;
        return Ok((converted.deck, converted.notes));
    }
    Ok((Deck::open(bytes)?, Vec::new()))
}

/// A presentation that can be read and drawn.
#[derive(Clone)]
pub struct Slides {
    deck: Deck,
    slides: Vec<SlideRef>,
    /// What is missing because the file had the old format.
    notes: Vec<String>,
}

impl Slides {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let (deck, notes) = open_any(bytes)?;
        Ok(Self {
            notes,
            ..Self::of(deck)?
        })
    }

    pub fn of(deck: Deck) -> Result<Self, String> {
        Ok(Self {
            slides: deck.slides()?,
            deck,
            notes: Vec::new(),
        })
    }

    /// What did not come along from a file in the old format.
    pub fn left_out(&self) -> &[String] {
        &self.notes
    }

    pub fn deck(&self) -> &Deck {
        &self.deck
    }

    pub fn len(&self) -> usize {
        self.slides.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slides.is_empty()
    }

    /// The slide's id, which stays the same when slides move.
    pub fn id(&self, index: usize) -> String {
        self.slides[index].id.clone()
    }

    pub fn title(&self, index: usize) -> Option<String> {
        let doc = self.deck.package.xml(&self.slides[index].part).ok()?;
        deck::slide_title(&doc)
    }

    /// The slide's text, one entry per shape.
    pub fn text(&self, index: usize) -> Vec<String> {
        self.deck
            .package
            .xml(&self.slides[index].part)
            .map(|doc| deck::slide_text(&doc))
            .unwrap_or_default()
    }

    pub fn speaker_notes(&self, index: usize) -> String {
        self.deck.speaker_notes(&self.slides[index].part)
    }

    /// The video and sound of a slide.
    pub fn media(&self, index: usize) -> Vec<MediaSpot> {
        self.deck.media_spots(&self.slides[index].part)
    }

    pub fn layout(&self, pages: PageSelection) -> Result<LaidOut, String> {
        let chosen: Vec<usize> = (0..self.len()).filter(|i| pages.contains(*i)).collect();
        self.layout_slides(&chosen)
    }

    /// Draws the listed slides, in the listed order.
    pub fn layout_slides(&self, chosen: &[usize]) -> Result<LaidOut, String> {
        let mut out = LaidOut {
            total: self.len(),
            notes: self.notes.clone(),
            ..LaidOut::default()
        };
        let shared = paint::Shared::default();
        for index in chosen.iter().copied().filter(|i| *i < self.len()) {
            let part = &self.slides[index].part;
            let chain = self.deck.chain(part)?;
            let number = self.deck.first_number() + index;
            let options = DrawOptions::default();
            let mut page = draw::draw_slide(&self.deck, &chain, &shared, number, options).page;
            page.name = Some(part.clone());
            let is_hidden = chain.slide.root.flag("show") == Some(false);
            out.pages.push(LaidOutPage {
                index,
                label: format!(
                    "Slide {}{}",
                    index + 1,
                    if is_hidden { " (hidden)" } else { "" }
                ),
                page,
            });
        }
        out.notes.extend(shared.take_notes());
        Ok(out)
    }
}

impl Deck {
    /// Draws one slide and reports where its shapes are.
    pub fn draw(
        &self,
        part: &str,
        number: usize,
        options: DrawOptions,
    ) -> Result<DrawnSlide, String> {
        let chain = self.chain(part)?;
        let shared = paint::Shared::default();
        Ok(draw::draw_slide(self, &chain, &shared, number, options))
    }

    /// What a color as the tools write it, such as `accent1 lighter 40%`, looks like on a slide.
    pub fn color(&self, part: &str, name: &str) -> Option<Color> {
        let color = edit::color_element(name).ok()?;
        self.chain(part).ok()?.scheme.color(&color, None)
    }

    /// The part of the layout that a slide uses.
    pub fn layout_of(&self, part: &str) -> Option<String> {
        self.chain(part).ok()?.layout.map(|(name, _)| name)
    }

    /// Whether a slide is left out of the slide show.
    pub fn is_hidden(&self, part: &str) -> bool {
        self.package
            .xml(part)
            .is_ok_and(|doc| read::is_hidden(&doc))
    }
}
