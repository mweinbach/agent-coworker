//! Where a shape is at a moment, and what can be seen of it.

use super::mask::Region;
use super::variant::Dress;
use super::{Act, Cause, Change, Class, Effect, Key, Part, Property, Step, Timeline};
use crate::render::Rect;
use crate::slides::letters::Spot;

/// How a shape differs from how it was drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Pose {
    pub is_visible: bool,
    pub opacity: f32,
    /// How far it moved, in shares of the slide's width and height.
    pub shift: (f32, f32),
    /// Its size against the drawn one. Negative sizes are mirrored.
    pub scale: (f32, f32),
    /// Degrees, clockwise.
    pub turn: f32,
    /// The parts that can be seen, when it is not all of it.
    pub regions: Option<Vec<Region>>,
    /// How far it leans to the left for the way up, and down for the way to the right.
    pub lean: (f32, f32),
    /// Its colors and the form of its letters.
    pub dress: Dress,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            is_visible: true,
            opacity: 1.0,
            shift: (0.0, 0.0),
            scale: (1.0, 1.0),
            turn: 0.0,
            regions: None,
            lean: (0.0, 0.0),
            dress: Dress::default(),
        }
    }
}

/// A step that was started.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Started {
    /// The number of the trigger, or `None` for the main sequence.
    trigger: Option<usize>,
    step: usize,
    /// Seconds on the clock of the show.
    at: f64,
    /// It was hurried to its end by the next click.
    is_over: bool,
}

/// How far a slide has been played.
#[derive(Debug, Clone, Default)]
pub struct Playing {
    started: Vec<Started>,
    /// Without motion everything jumps to its end.
    pub is_still: bool,
}

impl Playing {
    fn step<'a>(timeline: &'a Timeline, started: &Started) -> Option<&'a Step> {
        match started.trigger {
            Some(trigger) => timeline.triggers.get(trigger)?.steps.get(started.step),
            None => timeline.steps.get(started.step),
        }
    }

    /// Steps of the main sequence that were started.
    pub fn done(&self) -> usize {
        self.started.iter().filter(|s| s.trigger.is_none()).count()
    }

    /// When everything started that ends by itself is over.
    pub fn ends(&self, timeline: &Timeline) -> f64 {
        self.last(timeline, |_| true)
    }

    /// When everything that was started is where it stays. Video and sound may go on.
    pub fn settles(&self, timeline: &Timeline) -> f64 {
        self.last(timeline, |e| e.command.is_none())
    }

    /// The latest end of the effects that `counts` keeps.
    fn last(&self, timeline: &Timeline, counts: impl Fn(&Effect) -> bool) -> f64 {
        let running = self.started.iter().filter(|started| !started.is_over);
        let ends = running.flat_map(|started| {
            let step = Self::step(timeline, started);
            let effects = step.into_iter().flat_map(|step| &step.effects);
            // Without motion only video and sound take time.
            let effects = effects.filter(|e| !self.is_still || e.command.is_some());
            let own = effects.filter(|e| counts(e)).map(Effect::end);
            own.map(|end| started.at + f64::from(end))
        });
        ends.fold(0.0, f64::max)
    }

    /// Whether the picture changes from one frame to the next.
    pub fn is_moving(&self, timeline: &Timeline, now: f64) -> bool {
        now < self.settles(timeline)
            || !self.is_still
                && self.started.iter().any(|started| {
                    let step = Self::step(timeline, started);
                    let mut effects = step.into_iter().flat_map(|step| &step.effects);
                    effects.any(|e| e.is_endless() && !(started.is_over && e.until_click))
                })
    }

    /// Ends what is still running, as a click does.
    fn hurry(&mut self) {
        for started in &mut self.started {
            started.is_over = true;
        }
    }

    /// Starts the next step of the main sequence. Returns it, or `None` when there is none left.
    pub fn next<'a>(&mut self, timeline: &'a Timeline, now: f64) -> Option<&'a Step> {
        let step = self.done();
        let found = timeline.steps.get(step)?;
        self.hurry();
        self.started.push(Started {
            trigger: None,
            step,
            at: now,
            is_over: false,
        });
        Some(found)
    }

    /// Starts the next step that belongs to a trigger. After the last it starts again.
    pub fn trigger<'a>(
        &mut self,
        timeline: &'a Timeline,
        cause: &Cause,
        now: f64,
    ) -> Option<&'a Step> {
        let trigger = timeline.triggers.iter().position(|t| t.cause == *cause)?;
        let own = |s: &&Started| s.trigger == Some(trigger);
        let count = self.started.iter().filter(own).count();
        let steps = &timeline.triggers[trigger].steps;
        let step = count % steps.len();
        if step == 0 {
            self.started.retain(|s| s.trigger != Some(trigger));
        }
        self.started.push(Started {
            trigger: Some(trigger),
            step,
            at: now,
            is_over: false,
        });
        steps.get(step)
    }

    /// Takes back the last step of the main sequence. Returns false when there is none.
    pub fn back(&mut self, timeline: &Timeline) -> bool {
        let first = usize::from(timeline.starts_itself);
        if self.done() <= first {
            return false;
        }
        if let Some(last) = self.started.iter().rposition(|s| s.trigger.is_none()) {
            self.started.truncate(last);
        }
        self.hurry();
        true
    }

    /// Everything the slide does, already done.
    pub fn finished(timeline: &Timeline) -> Self {
        let started = (0..timeline.steps.len())
            .map(|step| Started {
                trigger: None,
                step,
                at: 0.0,
                is_over: true,
            })
            .collect();
        Self {
            started,
            ..Self::default()
        }
    }

    /// Whether the first effect that shows or hides something brings it in.
    fn starts_hidden(timeline: &Timeline, waits: &impl Fn(&Effect) -> Option<f32>) -> bool {
        let own = timeline.effects().filter(|e| waits(e).is_some());
        let mut acts = own.flat_map(|e| &e.acts);
        acts.find_map(|act| match act.change {
            Change::Show(on) => Some(on),
            _ => None,
        }) == Some(true)
    }

    /// The pose of a part of a shape. `base` is where that part was drawn, in shares of the slide.
    pub fn pose(
        &self,
        timeline: &Timeline,
        (shape, part): (&str, Part),
        base: Rect,
        now: f64,
    ) -> Pose {
        let waits = |effect: &Effect| {
            // What goes through the text takes the shape around it along with the first piece.
            let is_own = match effect.spread {
                None => covers(effect.part, part),
                Some(_) => effect.part == Part::Whole && part == Part::Body,
            };
            (is_own && effect.shape == shape).then_some(0.0)
        };
        self.follow(timeline, &waits, base, now)
    }

    /// The pose of a piece of text by effects that tell its letters or words apart. Its paragraph
    /// has a pose besides.
    pub fn pose_text(
        &self,
        timeline: &Timeline,
        (shape, paragraph): (&str, usize),
        spot: &Spot,
        base: Rect,
        now: f64,
    ) -> Pose {
        let waits = |effect: &Effect| {
            if effect.shape != shape {
                return None;
            }
            let wait = effect.spread.map(|own| own.wait(spot));
            match effect.part {
                Part::Letters(from, to) => {
                    let is_own = from <= spot.chars.0 && spot.chars.1 <= to;
                    is_own.then_some(wait.unwrap_or(0.0))
                }
                Part::Paragraphs(from, to) => wait.filter(|_| (from..=to).contains(&paragraph)),
                Part::Whole => wait,
                Part::Body => None,
            }
        };
        self.follow(timeline, &waits, base, now)
    }

    /// Plays every effect for which `waits` gives seconds, that many after its start.
    fn follow(
        &self,
        timeline: &Timeline,
        waits: &impl Fn(&Effect) -> Option<f32>,
        base: Rect,
        now: f64,
    ) -> Pose {
        let mut pose = Pose {
            is_visible: !Self::starts_hidden(timeline, waits),
            ..Pose::default()
        };
        let mut masks = Vec::new();
        for (i, started) in self.started.iter().enumerate() {
            let Some(step) = Self::step(timeline, started) else {
                continue;
            };
            let time = (now - started.at).max(0.0) as f32;
            // The next click, for what waits for it.
            let is_past = self.started[i + 1..]
                .iter()
                .any(|s| s.trigger == started.trigger);
            let own = step.effects.iter();
            let own = own.filter_map(|e| Some((e, e.begin + waits(e)?)));
            let mut order: Vec<(&Effect, f32)> = own.collect();
            order.sort_by(|a, b| a.1.total_cmp(&b.1));
            for (effect, begin) in order {
                let goes_on = effect.is_endless()
                    && !self.is_still
                    && !(started.is_over && effect.until_click);
                let is_over = !goes_on
                    && (started.is_over || self.is_still || time >= begin + effect.pace.length());
                if !is_over && time < begin {
                    continue;
                }
                match (is_over, effect.class) {
                    (true, _) if effect.rewinds => continue,
                    // What left is gone. When it comes back, it does so at its own place.
                    (true, Class::Exit) => pose.is_visible = false,
                    _ => {
                        let time = if is_over { f32::INFINITY } else { time - begin };
                        let at = effect.pace.at(time) * effect.pace.duration;
                        play(&effect.acts, at, is_over, base, &mut pose, &mut masks);
                    }
                }
                let is_after = if effect.after_waits { is_past } else { is_over };
                if is_after {
                    play(
                        &effect.after,
                        f32::INFINITY,
                        true,
                        base,
                        &mut pose,
                        &mut masks,
                    );
                }
            }
        }
        pose.opacity = pose.opacity.clamp(0.0, 1.0);
        for (filter, share, opens) in masks {
            let (shift, scale) = filter.place(if opens { share } else { 1.0 - share });
            pose.shift.0 += shift.0 * base.w * pose.scale.0;
            pose.shift.1 += shift.1 * base.h * pose.scale.1;
            pose.scale.0 *= scale.0;
            pose.scale.1 *= scale.1;
            match filter.regions(share, opens).as_slice() {
                [Region::Whole(opacity)] => pose.opacity *= opacity,
                regions => pose.regions = Some(regions.to_vec()),
            }
        }
        pose
    }
}

/// Whether an effect on `own` moves `part` by itself. Effects on the whole shape are asked for
/// apart, because they move all parts together.
fn covers(own: Part, part: Part) -> bool {
    match (own, part) {
        (Part::Paragraphs(from, to), Part::Paragraphs(first, last)) => from <= first && last <= to,
        _ => own == part,
    }
}

fn mix(a: f32, b: f32, share: f32) -> f32 {
    a + (b - a) * share
}

type Mask = (super::Filter, f32, bool);

/// Applies basic steps in the order they start. `time` counts from the start of the effect.
fn play(
    acts: &[Act],
    time: f32,
    is_over: bool,
    base: Rect,
    pose: &mut Pose,
    masks: &mut Vec<Mask>,
) {
    let mut order: Vec<&Act> = acts.iter().collect();
    order.sort_by(|a, b| a.begin.total_cmp(&b.begin));
    for act in order {
        if time < act.begin && !is_over {
            continue;
        }
        let share = act.at(time);
        match &act.change {
            Change::Show(on) => {
                pose.is_visible = *on;
                if *on {
                    // It comes back whole, whatever took it away before.
                    masks.clear();
                }
            }
            Change::Mask { filter, opens } => {
                masks.retain(|(own, ..)| own != filter);
                if !(share >= 1.0 && *opens) {
                    masks.push((*filter, share, *opens));
                }
            }
            Change::Opacity(to) => pose.opacity = *to,
            Change::Value {
                property,
                keys,
                jumps,
            } => {
                if let Some(value) = value_at(keys, share, *jumps, base, pose) {
                    set(pose, *property, value, base);
                }
            }
            Change::Scale {
                from,
                to,
                is_factor,
            } => {
                let from = from.unwrap_or(pose.scale);
                let to = if *is_factor {
                    (from.0 * to.0, from.1 * to.1)
                } else {
                    *to
                };
                pose.scale = (mix(from.0, to.0, share), mix(from.1, to.1, share));
            }
            Change::Turn { from, by } => pose.turn = from.unwrap_or(pose.turn) + by * share,
            Change::Move(path) => pose.shift = path.at(share),
            Change::Color { paint, to, jumps } => {
                pose.dress
                    .recolor(*paint, *to, if *jumps { 1.0 } else { share });
            }
            Change::Style { to, jumps } => {
                pose.dress.restyle(to, if *jumps { 1.0 } else { share });
            }
            Change::Wait => {}
        }
    }
}

/// A place or size now, in shares of the slide.
fn get(pose: &Pose, property: Property, base: Rect) -> f32 {
    match property {
        Property::X => base.x + base.w / 2.0 + pose.shift.0,
        Property::Y => base.y + base.h / 2.0 + pose.shift.1,
        Property::Width => base.w * pose.scale.0,
        Property::Height => base.h * pose.scale.1,
        Property::Turn => pose.turn,
        Property::Opacity => pose.opacity,
        Property::Lean => pose.lean.0,
        Property::LeanDown => pose.lean.1,
    }
}

fn set(pose: &mut Pose, property: Property, value: f32, base: Rect) {
    let value = value.clamp(-1_000.0, 1_000.0);
    let size = |of: f32| if of > 1e-6 { value / of } else { 1.0 };
    match property {
        Property::X => pose.shift.0 = value - base.x - base.w / 2.0,
        Property::Y => pose.shift.1 = value - base.y - base.h / 2.0,
        Property::Width => pose.scale.0 = size(base.w),
        Property::Height => pose.scale.1 = size(base.h),
        Property::Turn => pose.turn = value,
        Property::Opacity => pose.opacity = value,
        Property::Lean => pose.lean.0 = value.clamp(-10.0, 10.0),
        Property::LeanDown => pose.lean.1 = value.clamp(-10.0, 10.0),
    }
}

/// What a name in a formula stands for. A # asks for the value from before any animation.
fn property_of(name: &str, base: Rect, pose: &Pose) -> Option<f32> {
    let (from, name) = match name.strip_prefix('#') {
        Some(name) => (&Pose::default(), name),
        None => (pose, name),
    };
    Some(get(from, super::read::property(name)?, base))
}

fn value_at(keys: &[Key], share: f32, jumps: bool, base: Rect, pose: &Pose) -> Option<f32> {
    let eval = |key: &Key, time: f32| {
        key.value.value(&|name| match name {
            "$" => Some(time),
            _ => property_of(name, base, pose),
        })
    };
    let next = keys.iter().position(|key| key.at > share);
    let (last, next) = match next {
        // A swing goes past the end, the way the last stretch went.
        None if share > 1.0 && keys.len() > 1 => (&keys[keys.len() - 2], keys.last()),
        Some(0) => (keys.first()?, None),
        Some(i) => (&keys[i - 1], keys.get(i)),
        None => (keys.last()?, None),
    };
    let mut value = eval(last, share)?;
    if let Some(next) = next.filter(|_| !jumps) {
        let room = next.at - last.at;
        let time = if room > 0.0 {
            (share - last.at) / room
        } else {
            1.0
        };
        value = mix(value, eval(next, share)?, time);
    }
    // At the end the formula of the stretch before still counts.
    let around = match last.around.as_ref() {
        None if share >= 1.0 => keys.iter().rev().nth(1).and_then(|key| key.around.as_ref()),
        own => own,
    };
    match around {
        Some(formula) => formula.value(&|name| match name {
            "$" => Some(value),
            _ => property_of(name, base, pose),
        }),
        None => Some(value),
    }
}
