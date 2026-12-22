//! What moves on a slide: animations, the transition to it, and its video and sound.
//!
//! [`read`] turns `p:timing` into a [`Timeline`]. PowerPoint stores every effect as basic steps,
//! such as "change ppt_x from here to there", and those are what [`pose`] plays. So effects that
//! have no name here still move as they should. [`write`] makes and changes effects.

pub(super) mod captions;
mod describe;
pub(super) mod form;
mod formula;
pub(super) mod inherit;
mod mask;
pub(super) mod media;
mod path;
mod pose;
pub(super) mod presets;
pub(super) mod probe;
mod read;
mod shade;
pub(super) mod sound;
pub(super) mod spread;
#[cfg(test)]
mod tests;
pub(super) mod transition;
mod variant;
pub(super) mod write;

pub use self::captions::{Caption, CaptionTrack, captions};
pub use self::describe::{MediaSpot, Motion};
pub use self::mask::{Edge, Filter, Region};
pub use self::media::{Bookmark, Media, MediaFile, MediaStart};
use self::path::MotionPath;
pub(super) use self::path::clean as clean_path;
pub use self::pose::{Playing, Pose};
pub use self::presets::{DIRECTIONS, EFFECTS, EffectKind};
pub use self::probe::{Probe, probe};
pub use self::shade::{Shade, ShadeKind};
pub use self::sound::Sound;
pub use self::spread::{Spread, Unit};
pub use self::transition::{
    MorphBy, Transition, TransitionGroup, TransitionInfo, TransitionKind, transitions,
};
pub(super) use self::variant::variants_of;
pub use self::variant::{Dress, Style, Tint, Variant};

use self::formula::Formula;
use crate::render::Color;

/// Effects on one slide. The rest stay in the file and are not played.
const MAX_EFFECTS: usize = 2_000;
/// The longest time a file can ask for, in seconds.
const MAX_SECONDS: f32 = 24.0 * 3600.0;

/// What starts an effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Click,
    With,
    After,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Entrance,
    Emphasis,
    Exit,
    Path,
    Media,
}

/// Which part of a shape moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Whole,
    /// The shape without its text.
    Body,
    /// Paragraphs from the first to the last, counted from 0.
    Paragraphs(usize, usize),
    /// Characters of the whole text from the first to the last. A new paragraph counts as one.
    Letters(usize, usize),
}

/// How often and how evenly something runs. Times are in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    /// One run, forwards only.
    pub duration: f32,
    pub repeat: f32,
    pub reverses: bool,
    /// Shares of a run spent speeding up and slowing down.
    pub speed_up: f32,
    pub slow_down: f32,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            duration: 0.0,
            repeat: 1.0,
            reverses: false,
            speed_up: 0.0,
            slow_down: 0.0,
        }
    }
}

impl Pace {
    fn cycle(&self) -> f32 {
        self.duration * if self.reverses { 2.0 } else { 1.0 }
    }

    /// How long all runs take together. A run that repeats forever counts once.
    pub fn length(&self) -> f32 {
        let times = if self.repeat.is_finite() {
            self.repeat
        } else {
            1.0
        };
        self.cycle() * times
    }

    /// How far along a run is at `time`, from 0 to 1.
    fn at(&self, time: f32) -> f32 {
        let cycle = self.cycle();
        if cycle <= 0.0 {
            return if self.reverses { 0.0 } else { 1.0 };
        }
        let runs = (time.max(0.0) / cycle).min(self.repeat);
        if !runs.is_finite() {
            return if self.reverses { 0.0 } else { 1.0 };
        }
        // The end of the last run, not the start of one more.
        let share = if runs > 0.0 && runs == self.repeat && runs.fract() == 0.0 {
            1.0
        } else {
            runs.fract()
        };
        let share = match (self.reverses, share <= 0.5) {
            (false, _) => share,
            (true, true) => share * 2.0,
            (true, false) => 2.0 - share * 2.0,
        };
        self.eased(share)
    }

    fn eased(&self, share: f32) -> f32 {
        let (up, down) = (self.speed_up, self.slow_down);
        if up + down <= 0.0 {
            return share;
        }
        let top = 1.0 / (1.0 - up / 2.0 - down / 2.0);
        if share < up {
            top * share * share / (2.0 * up)
        } else if share <= 1.0 - down {
            top * (share - up / 2.0)
        } else {
            let left = 1.0 - share;
            1.0 - top * left * left / (2.0 * down)
        }
    }
}

/// A number of the shape that a step changes. Places and sizes are shares of the slide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Property {
    X,
    Y,
    Width,
    Height,
    /// Degrees, clockwise.
    Turn,
    Opacity,
    /// How far it leans: the way across for the way down, and the other way around.
    Lean,
    LeanDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Paint {
    Fill,
    Line,
    Text,
}

#[derive(Debug, Clone, PartialEq)]
struct Key {
    /// From 0 to 1.
    at: f32,
    value: Formula,
    /// Turns the value on the way to the next key into the real one. `$` stands for it.
    around: Option<Formula>,
}

#[derive(Debug, Clone, PartialEq)]
enum Change {
    Show(bool),
    Mask {
        filter: Filter,
        opens: bool,
    },
    Opacity(f32),
    Value {
        property: Property,
        keys: Vec<Key>,
        jumps: bool,
    },
    /// Goes on from the size and turn there is when `from` is missing.
    Scale {
        from: Option<(f32, f32)>,
        to: (f32, f32),
        is_factor: bool,
    },
    Turn {
        from: Option<f32>,
        by: f32,
    },
    Move(MotionPath),
    Color {
        paint: Paint,
        to: Tint,
        /// It is there at once, instead of coming slowly.
        jumps: bool,
    },
    Style {
        to: Style,
        jumps: bool,
    },
    /// Only takes time, as a video does.
    Wait,
}

#[derive(Debug, Clone, PartialEq)]
struct Act {
    /// Seconds after the effect starts.
    begin: f32,
    pace: Pace,
    /// How far along the change is at shares of its time, when that is not even.
    bends: Vec<(f32, f32)>,
    /// The share of its time in which it swings around where it ends.
    bounce: f32,
    change: Change,
}

/// Reaches 1 early, and swings around it for the last `part` of the time.
fn bounced(share: f32, part: f32) -> f32 {
    /// Half swings.
    const SWINGS: f32 = 3.0;
    let arrives = 1.0 - part;
    if part <= 0.0 || share < arrives {
        return share / arrives;
    }
    let rest = (share - arrives) / part;
    let swings = SWINGS * std::f32::consts::PI;
    // It goes on as fast as it came.
    let height = (part / (arrives * swings)).min(0.3);
    1.0 + height * (swings * rest).sin() * (1.0 - rest).powi(2)
}

impl Act {
    fn at(&self, time: f32) -> f32 {
        let share = bounced(self.pace.at(time - self.begin), self.bounce);
        let next = self.bends.iter().position(|(at, _)| *at > share);
        match (next, self.bends.last()) {
            (_, None) => share,
            (Some(0), _) => self.bends[0].1,
            (None, Some((_, last))) => *last,
            (Some(i), _) => {
                let ((from, a), (to, b)) = (self.bends[i - 1], self.bends[i]);
                a + (b - a) * (share - from) / (to - from)
            }
        }
    }
}

/// What an effect does to the video or sound of its shape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Play {
        from: f32,
    },
    /// Pauses, or goes on when it is paused.
    Toggle,
    Pause,
    Resume,
    Stop,
}

/// One effect as people know it, such as "Fly in".
#[derive(Debug, Clone, PartialEq)]
pub struct Effect {
    pub shape: String,
    pub part: Part,
    pub class: Class,
    /// PowerPoint's number for the effect, and for its direction or form.
    pub preset: Option<u32>,
    pub subtype: u32,
    pub start: Start,
    /// Seconds after its step starts, with the wait for earlier effects.
    pub begin: f32,
    /// Seconds it waits by its own choice.
    pub delay: f32,
    pub pace: Pace,
    /// Words or letters come one after another.
    pub spread: Option<Spread>,
    /// The share of its time in which it swings around where it ends.
    pub bounce: f32,
    /// Goes back to how the shape was before.
    pub rewinds: bool,
    /// A run without end stops at the next click.
    pub until_click: bool,
    pub command: Option<Command>,
    /// What is heard when it starts.
    pub sound: Option<Sound>,
    acts: Vec<Act>,
    /// What happens after it: at its end, or at the next click.
    after: Vec<Act>,
    after_waits: bool,
}

impl Effect {
    /// Seconds after the start of its step when it is done. Endless effects count one run.
    pub fn end(&self) -> f32 {
        self.begin + self.length()
    }

    /// How long it takes, for all of its words or letters.
    pub fn length(&self) -> f32 {
        self.pace.length() + self.spread.map_or(0.0, |own| own.extra())
    }

    /// How far it grows, in percent, how far it turns, or how clear it gets.
    pub fn amount(&self) -> Option<f32> {
        self.acts.iter().find_map(|act| match act.change {
            Change::Scale { to, .. } => Some(to.0 * 100.0),
            Change::Turn { by, .. } => Some(by.abs()),
            Change::Opacity(to) => Some((1.0 - to) * 100.0),
            _ => None,
        })
    }

    /// The largest it gets against its own size, at least 1.
    pub fn growth(&self) -> f32 {
        let sizes = self.acts.iter().map(|act| match act.change {
            Change::Scale { to, .. } => to.0.abs().max(to.1.abs()),
            _ => 1.0,
        });
        sizes.fold(1.0, f32::max)
    }

    /// The color it changes to.
    pub fn color(&self) -> Option<Color> {
        self.acts.iter().find_map(|act| match act.change {
            Change::Color {
                to: Tint::To(to), ..
            } => Some(to),
            _ => None,
        })
    }

    /// Whether it only turns against the clock.
    fn turns_back(&self) -> bool {
        let mut turns = self.acts.iter().filter_map(|act| match act.change {
            Change::Turn { by, .. } => Some(by),
            _ => None,
        });
        turns.next().is_some_and(|by| by < 0.0)
    }

    pub fn is_endless(&self) -> bool {
        !self.pace.repeat.is_finite()
    }
}

/// Effects that one click sets off.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Step {
    pub effects: Vec<Effect>,
}

impl Step {
    pub fn length(&self) -> f32 {
        self.effects.iter().map(Effect::end).fold(0.0, f32::max)
    }
}

/// Everything that a slide does over time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timeline {
    pub steps: Vec<Step>,
    /// The first step starts with the slide rather than with a click.
    pub starts_itself: bool,
    /// Steps that something else than the next click starts.
    pub triggers: Vec<Trigger>,
}

/// A click on a shape, or a moment of the video or sound in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cause {
    pub shape: String,
    pub bookmark: Option<String>,
}

impl Cause {
    pub fn click(shape: impl Into<String>) -> Self {
        Self {
            shape: shape.into(),
            bookmark: None,
        }
    }

    pub fn is_click_on(&self, shape: &str) -> bool {
        self.bookmark.is_none() && self.shape == shape
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Trigger {
    pub cause: Cause,
    pub steps: Vec<Step>,
}

/// One line in a list of animations: an effect, or the same effect on neighbouring paragraphs.
#[derive(Debug, Clone, PartialEq)]
pub struct Row<'a> {
    pub effects: Vec<&'a Effect>,
    pub trigger: Option<&'a Cause>,
}

impl Timeline {
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty() && self.triggers.is_empty()
    }

    fn all_steps(&self) -> impl Iterator<Item = (Option<&Cause>, &Step)> {
        let own = self.steps.iter().map(|step| (None, step));
        let others = self.triggers.iter();
        own.chain(others.flat_map(|t| t.steps.iter().map(|s| (Some(&t.cause), s))))
    }

    pub fn effects(&self) -> impl Iterator<Item = &Effect> {
        self.all_steps().flat_map(|(_, step)| &step.effects)
    }

    fn sounds_mut(&mut self) -> impl Iterator<Item = &mut Sound> {
        let others = self.triggers.iter_mut().flat_map(|t| &mut t.steps);
        let steps = self.steps.iter_mut().chain(others);
        let effects = steps.flat_map(|step| &mut step.effects);
        effects.filter_map(|effect| effect.sound.as_mut())
    }

    /// Only one line of the list, which starts at once. It is for looking at that line alone.
    pub fn only(&self, number: usize) -> Self {
        let rows = self.rows();
        let row = number.checked_sub(1).and_then(|i| rows.get(i));
        let effects = row.map(|row| row.effects.as_slice()).unwrap_or_default();
        // Paragraphs that wait for clicks of their own come one after the other.
        let mut begin = 0.0;
        let mut last = 0.0;
        let mut own = Vec::new();
        for effect in effects {
            if effect.start != Start::With {
                begin = last;
            }
            let mut effect = (*effect).clone();
            effect.begin = begin;
            last = effect.end().max(last);
            own.push(effect);
        }
        Self {
            steps: vec![Step { effects: own }],
            starts_itself: true,
            triggers: Vec::new(),
        }
    }

    /// The list that people and agents see. Its numbers, from 1, name an animation in edits.
    pub fn rows(&self) -> Vec<Row<'_>> {
        let mut out: Vec<Row<'_>> = Vec::new();
        for (trigger, step) in self.all_steps() {
            for effect in &step.effects {
                let joins = out.last().is_some_and(|row| {
                    row.trigger == trigger && row.effects.last().is_some_and(|e| follows(e, effect))
                });
                match out.last_mut().filter(|_| joins) {
                    Some(row) => row.effects.push(effect),
                    None => out.push(Row {
                        effects: vec![effect],
                        trigger,
                    }),
                }
            }
        }
        out
    }
}

/// Whether `next` is the same effect on the paragraphs after those of `last`.
fn follows(last: &Effect, next: &Effect) -> bool {
    let after = match (last.part, next.part) {
        (Part::Body, Part::Paragraphs(..)) => true,
        (Part::Paragraphs(_, to), Part::Paragraphs(from, _)) => from > to,
        _ => false,
    };
    after
        && last.shape == next.shape
        && (last.class, last.preset, last.subtype) == (next.class, next.preset, next.subtype)
}
