//! Effects that move the words or letters of a text one after another.

use std::collections::{HashMap, HashSet};

use super::{Effect, Part, Timeline};
use crate::slides::deck::paragraph_text;
use crate::slides::letters::{Spot, Spots};
use crate::slides::xml::Element;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Word,
    Letter,
}

impl Unit {
    pub const ALL: [Self; 2] = [Self::Word, Self::Letter];

    pub fn name(self) -> &'static str {
        match self {
            Self::Word => "word",
            Self::Letter => "letter",
        }
    }

    /// PowerPoint's name for it.
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Word => "wd",
            Self::Letter => "lt",
        }
    }

    fn number(self, spot: &Spot) -> usize {
        match self {
            Self::Word => spot.word,
            Self::Letter => spot.letter,
        }
    }
}

/// How an effect goes through the text it moves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spread {
    pub unit: Unit,
    /// Seconds from one start to the next.
    pub gap: f32,
    pub is_backwards: bool,
    /// The number of the first word or letter, and how many there are.
    first: usize,
    count: usize,
}

impl Spread {
    /// Reads `p:iterate` of an effect that takes `seconds` for each piece.
    pub(super) fn read(node: &Element, seconds: f32) -> Option<Self> {
        let own = node.child("iterate")?;
        let mut units = Unit::ALL.into_iter();
        let unit = units.find(|u| Some(u.code()) == own.attr("type"))?;
        let value = |name: &str| own.child(name)?.attr("val");
        let gap = match value("tmPct") {
            Some(share) => crate::slides::theme::percent(share)? * seconds,
            None => value("tmAbs")?.trim().parse::<f32>().ok()? / 1000.0,
        };
        Some(Self {
            unit,
            gap: gap.is_finite().then(|| gap.clamp(0.0, 600.0))?,
            is_backwards: own.flag("backwards").unwrap_or(false),
            first: 0,
            count: 1,
        })
    }

    /// Seconds from the first start to the last.
    pub fn extra(&self) -> f32 {
        self.gap * self.count.saturating_sub(1) as f32
    }

    /// Seconds until this piece starts.
    pub(super) fn wait(&self, spot: &Spot) -> f32 {
        let last = self.count.saturating_sub(1);
        let at = self.unit.number(spot).saturating_sub(self.first).min(last);
        self.gap * if self.is_backwards { last - at } else { at } as f32
    }
}

/// Whether an effect needs the letters of its text apart from each other.
pub(crate) fn cuts(effect: &Effect) -> bool {
    effect.spread.is_some() || matches!(effect.part, Part::Letters(..))
}

/// The text of every shape whose text has to be cut.
pub(crate) fn spots(slide: &Element, timeline: &Timeline) -> HashMap<String, Spots> {
    let effects = timeline.effects().filter(|effect| cuts(effect));
    let wanted: HashSet<&str> = effects.map(|effect| effect.shape.as_str()).collect();
    if wanted.is_empty() {
        return HashMap::new();
    }
    texts(slide, |id| wanted.contains(id))
}

/// The text of some shapes, by their ids.
pub(crate) fn texts(slide: &Element, is_wanted: impl Fn(&str) -> bool) -> HashMap<String, Spots> {
    let mut out = HashMap::new();
    slide.walk(&mut |e| {
        let id = e.path(&["nvSpPr", "cNvPr"]).and_then(|p| p.attr("id"));
        if let Some(id) = id.filter(|id| is_wanted(id))
            && let Some(body) = e.child("txBody")
        {
            let own = Spots::of(body.named("p").map(paragraph_text));
            out.insert(id.to_owned(), own);
        }
    });
    out
}

/// Counts the pieces of every effect that goes through a text.
pub(super) fn count(timeline: &mut Timeline, slide: &Element) {
    let texts = spots(slide, timeline);
    let others = timeline.triggers.iter_mut().flat_map(|t| &mut t.steps);
    let steps = timeline.steps.iter_mut().chain(others);
    for effect in steps.flat_map(|step| &mut step.effects) {
        let Some(spread) = &mut effect.spread else {
            continue;
        };
        let paragraphs = match effect.part {
            Part::Paragraphs(from, to) => Some((from, to)),
            _ => None,
        };
        let ends = texts
            .get(&effect.shape)
            .and_then(|own| own.ends(paragraphs));
        match ends.filter(|_| effect.part != Part::Body) {
            Some((first, last)) => {
                spread.first = spread.unit.number(&first);
                spread.count = spread.unit.number(&last) - spread.first + 1;
            }
            // Without a text it moves as one.
            None => effect.spread = None,
        }
    }
}
