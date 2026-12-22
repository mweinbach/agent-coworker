//! Plays one slide after the other: the transition between them, then the animations.

use std::sync::Arc;

use cowork_office::slides::{
    Cause, Command, Playing, Sound, Step, Timeline, Transition, TransitionKind,
};

use super::reel::{Cue, Work};
use super::scene::Scene;

/// Without motion, one slide only fades into the next, and quickly.
const STILL_SECONDS: f32 = 0.2;

/// A slide and how far it has been played.
pub(in super::super) struct Act {
    pub scene: Arc<Scene>,
    pub playing: Playing,
}

/// The transition that runs now.
pub(in super::super) struct Change {
    /// The slide before. The first slide comes out of the dark.
    pub from: Option<Act>,
    pub kind: TransitionKind,
    pub at: f64,
    pub duration: f32,
}

#[derive(Default)]
pub(in super::super) struct Player {
    pub act: Option<Act>,
    pub change: Option<Change>,
    /// When the slide was there completely.
    arrived: f64,
    pub is_still: bool,
    /// What video and sound have to do since these were last taken.
    pub cues: Vec<Cue>,
    /// Something started or ran since the last frame, so its end has yet to be drawn.
    has_run: bool,
}

/// How a slide comes on screen.
#[derive(Clone, Copy, PartialEq)]
pub(in super::super) enum Enter {
    /// With its transition, before its first animation.
    Forward,
    /// As it was when it was left.
    Back,
}

impl Player {
    pub fn enter(&mut self, scene: Arc<Scene>, how: Enter, now: f64) {
        let mut playing = match how {
            Enter::Forward => Playing::default(),
            Enter::Back => Playing::finished(&scene.timeline),
        };
        playing.is_still = self.is_still;
        let transition = scene.transition.clone().filter(|_| how == Enter::Forward);
        let from = self.act.replace(Act { scene, playing });
        self.arrived = now;
        self.has_run = true;
        let sound = transition.as_ref().and_then(|t| t.sound.clone());
        self.cues.extend(sound.map(|sound| Cue {
            at: now,
            work: Work::Sound(sound),
        }));
        self.change = transition.and_then(|t| self.change(t, from, now));
        if self.change.is_none() && how == Enter::Forward {
            self.begin();
        }
    }

    fn change(&self, transition: Transition, from: Option<Act>, now: f64) -> Option<Change> {
        let kind = transition.kind.filter(|_| transition.duration > 0.0)?;
        let fade = TransitionKind::Fade {
            through_black: false,
        };
        let (kind, duration) = if self.is_still {
            (fade, transition.duration.min(STILL_SECONDS))
        } else {
            (kind, transition.duration)
        };
        (duration > 0.0).then_some(Change {
            from,
            kind,
            at: now,
            duration,
        })
    }

    /// Starts what runs without a click.
    fn begin(&mut self) {
        let starts = |act: &Act| act.scene.timeline.starts_itself;
        if self.act.as_ref().is_some_and(starts) {
            let at = self.arrived;
            self.start(at, |playing, timeline| playing.next(timeline, at));
        }
    }

    /// Starts the step that `pick` starts. Returns whether there was one.
    fn start(
        &mut self,
        at: f64,
        pick: impl for<'a> FnOnce(&mut Playing, &'a Timeline) -> Option<&'a Step>,
    ) -> bool {
        let Some(act) = &mut self.act else {
            return false;
        };
        let step = pick(&mut act.playing, &act.scene.timeline);
        let effects = step.into_iter().flat_map(|step| &step.effects);
        self.cues.extend(effects.flat_map(|effect| {
            let command = effect.command;
            let media = command.map(|own| Work::Media(effect.shape.clone(), own));
            let sound = effect.sound.clone().map(Work::Sound);
            let at = at + f64::from(effect.begin);
            let works = media.into_iter().chain(sound);
            works.map(move |work| Cue { at, work })
        }));
        step.is_some()
    }

    /// Ends the transition. Returns whether there was one.
    fn arrive(&mut self, now: f64) -> bool {
        let is_new = self.change.take().is_some();
        if is_new {
            self.arrived = now;
            self.begin();
        }
        is_new
    }

    /// Goes one step on. Returns false when the slide has nothing left to do.
    pub fn forward(&mut self, now: f64) -> bool {
        self.has_run = true;
        if self.arrive(now) {
            return true;
        }
        self.start(now, |playing, timeline| playing.next(timeline, now))
    }

    /// Goes one step back. Returns false at the start of the slide.
    pub fn back(&mut self) -> bool {
        self.change = None;
        let Some(act) = &mut self.act else {
            return false;
        };
        let timeline = &act.scene.timeline;
        if !act.playing.back(timeline) {
            return false;
        }
        // What the step had started ends with it.
        let step = timeline.steps.get(act.playing.done());
        let effects = step.into_iter().flat_map(|step| &step.effects);
        self.cues.extend(effects.filter_map(|effect| {
            let work = match (&effect.command, &effect.sound) {
                (Some(Command::Play { .. }), _) => Work::Media(effect.shape.clone(), Command::Stop),
                (_, Some(Sound::Play { .. })) => Work::Sound(Sound::Stop),
                _ => return None,
            };
            Some(Cue { at: 0.0, work })
        }));
        true
    }

    /// Plays what belongs to a click on a shape, or to a bookmark. Returns whether there was
    /// anything.
    pub fn fire(&mut self, cause: &Cause, now: f64) -> bool {
        self.has_run = true;
        self.change.is_none()
            && self.start(now, |playing, timeline| {
                playing.trigger(timeline, cause, now)
            })
    }

    /// Moves on to `now`. Returns whether the picture changed.
    pub fn tick(&mut self, now: f64) -> bool {
        if let Some(change) = &self.change {
            let end = change.at + f64::from(change.duration);
            if now >= end {
                self.arrive(end);
            }
        }
        let is_moving = self.is_moving(now);
        std::mem::replace(&mut self.has_run, is_moving) || is_moving
    }

    pub fn is_moving(&self, now: f64) -> bool {
        let moves = |act: &Act| act.playing.is_moving(&act.scene.timeline, now);
        self.change.is_some() || self.act.as_ref().is_some_and(moves)
    }

    /// Whether everything started so far is over. Endless effects count one run.
    pub fn has_rested(&self, now: f64) -> bool {
        let is_over = |act: &Act| now >= act.playing.settles(&act.scene.timeline);
        self.change.is_none() && self.act.as_ref().is_some_and(is_over)
    }

    /// When the show goes on by itself, if nothing else happens before.
    pub fn due(&self) -> Option<f64> {
        let act = self.act.as_ref().filter(|_| self.change.is_none())?;
        let after = act.scene.transition.as_ref()?.after?;
        let rested = act.playing.ends(&act.scene.timeline);
        Some(rested.max(self.arrived + f64::from(after)))
    }

    /// Whether a click goes on. Keys always do.
    pub fn takes_clicks(&self) -> bool {
        let transition = self.act.as_ref().and_then(|a| a.scene.transition.as_ref());
        transition.is_none_or(|t| t.on_click)
    }
}
