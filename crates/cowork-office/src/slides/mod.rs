//! Presentations: reading, editing, and drawing slides.

mod chart;
mod check;
mod create;
mod deck;
mod draw;
mod edit;
mod geometry;
mod motion;
mod number;
mod package;
mod paint;
mod ppt;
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
pub use motion::{
    Class, Command, DIRECTIONS, EFFECTS, Edge, Effect, EffectKind, Filter, Media, MediaFile,
    MediaSpot, MediaStart, Motion, Paint, Part, Playing, Pose, Probe, Region, Row, Start, Step,
    TRANSITIONS, Timeline, Transition, TransitionKind, probe,
};
pub use read::ReadOptions;
pub use stage::{Actor, Layer, Piece, Stage};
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

/// Any presentation that can be read and drawn, old or new.
#[derive(Clone)]
pub struct Slides(Kind);

#[derive(Clone)]
enum Kind {
    Deck {
        deck: Box<Deck>,
        slides: Vec<SlideRef>,
    },
    Legacy(ppt::LegacyDeck),
}

impl Slides {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        if ppt::is_compound_file(bytes) {
            return Ok(Self(Kind::Legacy(ppt::LegacyDeck::open(bytes)?)));
        }
        Self::of(Deck::open(bytes)?)
    }

    pub fn of(deck: Deck) -> Result<Self, String> {
        Ok(Self(Kind::Deck {
            slides: deck.slides()?,
            deck: Box::new(deck),
        }))
    }

    /// The deck behind the slides, unless the file has the old format.
    pub fn deck(&self) -> Option<&Deck> {
        match &self.0 {
            Kind::Deck { deck, .. } => Some(deck),
            Kind::Legacy(_) => None,
        }
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Kind::Deck { slides, .. } => slides.len(),
            Kind::Legacy(deck) => deck.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The slide's id, which stays the same when slides move.
    pub fn id(&self, index: usize) -> String {
        match &self.0 {
            Kind::Deck { slides, .. } => slides[index].id.clone(),
            Kind::Legacy(deck) => deck.id(index),
        }
    }

    pub fn title(&self, index: usize) -> Option<String> {
        match &self.0 {
            Kind::Deck { deck, slides } => {
                let doc = deck.package.xml(&slides[index].part).ok()?;
                deck::slide_title(&doc)
            }
            Kind::Legacy(deck) => deck.title(index),
        }
    }

    /// The slide's text, one entry per shape.
    pub fn text(&self, index: usize) -> Vec<String> {
        match &self.0 {
            Kind::Deck { deck, slides } => deck
                .package
                .xml(&slides[index].part)
                .map(|doc| deck::slide_text(&doc))
                .unwrap_or_default(),
            Kind::Legacy(deck) => deck.text(index).into_iter().map(str::to_owned).collect(),
        }
    }

    pub fn speaker_notes(&self, index: usize) -> String {
        match &self.0 {
            Kind::Deck { deck, slides } => deck.speaker_notes(&slides[index].part),
            Kind::Legacy(_) => String::new(),
        }
    }

    /// The video and sound of a slide.
    pub fn media(&self, index: usize) -> Vec<MediaSpot> {
        match &self.0 {
            Kind::Deck { deck, slides } => deck.media_spots(&slides[index].part),
            Kind::Legacy(_) => Vec::new(),
        }
    }

    pub fn layout(&self, pages: PageSelection) -> Result<LaidOut, String> {
        let chosen: Vec<usize> = (0..self.len()).filter(|i| pages.contains(*i)).collect();
        self.layout_slides(&chosen)
    }

    /// Draws the listed slides, in the listed order.
    pub fn layout_slides(&self, chosen: &[usize]) -> Result<LaidOut, String> {
        let mut out = LaidOut {
            total: self.len(),
            ..LaidOut::default()
        };
        let shared = paint::Shared::default();
        for index in chosen.iter().copied().filter(|i| *i < self.len()) {
            let (page, hidden) = match &self.0 {
                Kind::Deck { deck, slides } => {
                    let chain = deck.chain(&slides[index].part)?;
                    let number = deck.first_number() + index;
                    let mut drawn =
                        draw::draw_slide(deck, &chain, &shared, number, DrawOptions::default());
                    drawn.page.name = Some(slides[index].part.clone());
                    (drawn.page, chain.slide.root.flag("show") == Some(false))
                }
                Kind::Legacy(deck) => {
                    shared.note(
                        "This older format is drawn with its text and pictures only. Save it as .pptx to see it in full.",
                    );
                    (deck.page(index), false)
                }
            };
            out.pages.push(LaidOutPage {
                index,
                label: format!(
                    "Slide {}{}",
                    index + 1,
                    if hidden { " (hidden)" } else { "" }
                ),
                page,
            });
        }
        out.notes = shared.take_notes();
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
