//! Plays the open slide in the editor, to see what its transition and animations do.

use std::sync::Arc;

use rune::{El, Tx, Waker, el};

use crate::state::AppState;
use crate::views::preview::office::slides::show::{
    self, Cue, Enter, FRAME, Moves, Player, SceneWant, Speaker, Work,
};
use crate::views::preview::office::slides::{DeckEditor, show::Scene, with};

/// How long the end stays on screen before the slide is as it was.
const REST: f64 = 0.5;
/// How long a sound may go on after that.
const MAX_ECHO: f64 = 5.0;

pub(in super::super) struct Rehearsal {
    /// The slide before, where a transition starts, and the slide itself.
    wants: Vec<SceneWant>,
    ready: Vec<Arc<Scene>>,
    is_asked: bool,
    /// The transition can be drawn at once.
    is_warm: bool,
    player: Player,
    speaker: Speaker,
    waker: Option<Waker>,
    now: f64,
    ends: Option<f64>,
}

impl Rehearsal {
    pub fn take(&mut self, scene: Scene) {
        if self.wants.contains(&scene.want) {
            self.ready.push(Arc::new(scene));
        }
    }

    fn scene(&self, want: &SceneWant) -> Option<Arc<Scene>> {
        self.ready.iter().find(|s| s.want == *want).cloned()
    }

    /// Goes on to `now`. Returns false when it is over.
    fn advance(&mut self, now: f64) -> bool {
        self.now = now;
        if self.player.act.is_none() {
            let scenes: Vec<_> = self.wants.iter().filter_map(|w| self.scene(w)).collect();
            let last = scenes.len().saturating_sub(1);
            for (i, scene) in scenes.into_iter().enumerate() {
                let how = if i < last {
                    Enter::Back
                } else {
                    Enter::Forward
                };
                self.speaker.enter(&scene);
                self.player.enter(scene, how, now);
            }
        }
        self.player.tick(now);
        // Video and sound on the slide have a play button of their own.
        let is_due = |cue: &mut Cue| cue.at <= now || matches!(cue.work, Work::Media(..));
        for cue in self.player.cues.extract_if(.., is_due) {
            if let Work::Sound(sound) = cue.work {
                self.speaker.play(&sound, self.waker.as_ref());
            }
        }
        self.speaker.tick();
        if !self.player.has_rested(now) || self.player.forward(now) {
            return true;
        }
        let end = *self.ends.get_or_insert(now + REST);
        now < end || self.speaker.is_playing() && now < end + MAX_ECHO
    }
}

impl DeckEditor {
    /// Starts to play the open slide, or a part of what it does.
    pub(super) fn rehearse(&mut self, moves: Moves) {
        self.rehearsal = None;
        self.preview = None;
        let here = self.index();
        let Some(own) = self.scene_want(here) else {
            return;
        };
        let has_transition = !matches!(moves, Moves::Animation(_)) && self.transition().is_some();
        let before = self.shown_from(here, false).filter(|_| has_transition);
        let before = before.and_then(|i| self.scene_want(i));
        let mut wants: Vec<SceneWant> = before.into_iter().collect();
        wants.push(SceneWant { moves, ..own });
        self.rehearsal = Some(Rehearsal {
            wants,
            ready: Vec::new(),
            is_asked: false,
            is_warm: false,
            player: Player::default(),
            speaker: Speaker::default(),
            waker: None,
            now: 0.0,
            ends: None,
        });
    }

    /// Asks for the pictures of a rehearsal, and ends one whose slide was changed or left.
    pub(in super::super) fn refresh_rehearsal(&mut self, waker: Option<Waker>, now: bool) {
        let is_showing = self.is_showing();
        let stamp = self.now.stamps.get(&self.slide).copied();
        let Some(own) = &mut self.rehearsal else {
            return;
        };
        let is_here = |want: &SceneWant| want.slide == self.slide && Some(want.stamp) == stamp;
        if is_showing || !own.wants.last().is_some_and(is_here) {
            self.rehearsal = None;
            return;
        }
        if own.is_asked {
            return;
        }
        own.is_asked = true;
        own.waker.clone_from(&waker);
        let wants = own.wants.clone();
        if now {
            for want in wants {
                own.take(want.draw(&self.now.deck));
            }
        } else {
            self.worker.draw_scenes(wants, &self.now.deck, waker);
        }
    }
}

/// Moves a rehearsal on to this moment. Returns whether the picture changed.
pub(in super::super) fn tick(s: &mut AppState, tx: &mut Tx) -> bool {
    let now = tx.clock();
    let is_still = s.effective_reduce_motion();
    let goes_on = with(s, |e| {
        // The finished pictures wake the app.
        if !std::mem::replace(&mut e.rehearsal.as_mut()?.is_warm, true) {
            show::warm(e.transition(), tx);
        }
        let own = e.rehearsal.as_mut()?;
        if own.ready.len() < own.wants.len() {
            return None;
        }
        own.player.is_still = is_still;
        let goes_on = own.advance(now);
        if !goes_on {
            e.rehearsal = None;
        }
        Some(goes_on)
    });
    let Some(goes_on) = goes_on.flatten() else {
        return false;
    };
    tx.instant();
    if goes_on {
        tx.wake_at(now + FRAME);
    }
    true
}

/// Ends a rehearsal. Returns whether one was running.
pub(in super::super) fn stop(s: &mut AppState) -> bool {
    with(s, |e| e.rehearsal.take().is_some()) == Some(true)
}

/// The rehearsal, over the slide in the editor.
pub(in super::super) fn stage(e: &DeckEditor) -> Option<El> {
    let own = e.rehearsal.as_ref()?;
    let slide = show::stage(&own.player, None, own.now, e.view_width)?;
    Some(
        el().key("slides-rehearsal")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .clip_soft(0.0)
            .on_press(|s: &mut AppState| {
                stop(s);
            })
            .child(slide),
    )
}
