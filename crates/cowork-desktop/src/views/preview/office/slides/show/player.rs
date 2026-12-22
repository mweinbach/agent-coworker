//! Plays one slide after the other: the transition between them, then the animations.

use std::sync::Arc;

use cowork_office::slides::{Playing, Transition, TransitionKind};

use super::scene::Scene;

/// Without motion, one slide only fades into the next, and quickly.
const STILL_SECONDS: f32 = 0.2;

/// A slide and how far it has been played.
pub(super) struct Act {
    pub scene: Arc<Scene>,
    pub playing: Playing,
}

/// The transition that runs now.
pub(super) struct Change {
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
    /// Something started or ran since the last frame, so its end has yet to be drawn.
    has_run: bool,
}

/// How a slide comes on screen.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Enter {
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
        self.change = transition.and_then(|t| self.change(t, from, now));
        if self.change.is_none() && how == Enter::Forward {
            self.begin();
        }
    }

    fn change(&self, transition: Transition, from: Option<Act>, now: f64) -> Option<Change> {
        let kind = transition
            .kind
            .filter(|kind| *kind != TransitionKind::Cut)?;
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
        if let Some(act) = &mut self.act
            && act.scene.timeline.starts_itself
        {
            act.playing.next(&act.scene.timeline, self.arrived);
        }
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
        let next = |act: &mut Act| act.playing.next(&act.scene.timeline, now).is_some();
        self.act.as_mut().is_some_and(next)
    }

    /// Goes one step back. Returns false at the start of the slide.
    pub fn back(&mut self) -> bool {
        self.change = None;
        let back = |act: &mut Act| act.playing.back(&act.scene.timeline);
        self.act.as_mut().is_some_and(back)
    }

    /// Plays what belongs to a click on a shape. Returns whether there was anything.
    pub fn press(&mut self, shape: &str, now: f64) -> bool {
        let play = |act: &mut Act| {
            let step = act.playing.trigger(&act.scene.timeline, shape, now);
            step.is_some()
        };
        self.has_run = true;
        self.change.is_none() && self.act.as_mut().is_some_and(play)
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

    /// When the show goes on by itself, if nothing else happens before.
    pub fn due(&self, now: f64) -> Option<f64> {
        let act = self.act.as_ref().filter(|_| self.change.is_none())?;
        let after = act.scene.transition.as_ref()?.after?;
        let is_busy = act.playing.is_busy(&act.scene.timeline, now);
        (!is_busy).then_some(self.arrived + f64::from(after))
    }

    /// Whether a click goes on. Keys always do.
    pub fn takes_clicks(&self) -> bool {
        let transition = self.act.as_ref().and_then(|a| a.scene.transition.as_ref());
        transition.is_none_or(|t| t.on_click)
    }
}
