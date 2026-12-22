//! The slide show: the current slide over the whole window, with its animations.

mod gallery;
mod morph;
mod player;
mod reel;
mod scene;
mod shade;
mod speaker;
mod view;

use std::sync::Arc;

use cowork_office::slides::Cause;
use rune::{Color, El, Key, KeyEvent, Tx, Waker, el, row, text};

pub(super) use self::gallery::Gallery;
pub(super) use self::player::{Enter, Player};
use self::reel::Reel;
pub(super) use self::reel::{Cue, Work};
pub(super) use self::scene::{Moves, Scene, SceneWant};
pub(super) use self::shade::warm;
pub(super) use self::speaker::Speaker;
pub(super) use self::view::stage;
use super::{DeckEditor, keys, with};
use crate::state::AppState;
use crate::theme::ThemeTokens;

pub(super) const FRAME: f64 = 1.0 / 60.0;

/// A slide show that runs.
pub(super) struct Show {
    player: Player,
    reel: Reel,
    /// Slides that are drawn: this one and its neighbors.
    ready: Vec<Arc<Scene>>,
    asked: Vec<SceneWant>,
    /// How the slide that is waited for comes.
    enter: Enter,
    now: f64,
    /// Slides came whose transitions have yet to get ready.
    is_cold: bool,
}

impl Show {
    pub fn new() -> Self {
        Self {
            player: Player::default(),
            reel: Reel::default(),
            ready: Vec::new(),
            asked: Vec::new(),
            enter: Enter::Forward,
            now: 0.0,
            is_cold: false,
        }
    }

    pub fn take(&mut self, scene: Scene) {
        self.asked.retain(|want| *want != scene.want);
        self.ready.push(Arc::new(scene));
        self.is_cold = true;
    }
}

impl DeckEditor {
    pub(super) fn is_showing(&self) -> bool {
        self.show.is_some()
    }

    /// The key of the first shape on screen that moves by itself.
    #[cfg(test)]
    pub(super) fn moving(&self) -> Option<String> {
        let act = self.show.as_ref()?.player.act.as_ref()?;
        let first = act.scene.actors().next()?;
        Some(format!("slides-show-{}", first.shape.id))
    }

    #[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
    pub(super) fn playing(&self, slide: &str, shape: &str) -> bool {
        let clip = self.show.as_ref().and_then(|s| s.reel.of(slide, shape));
        clip.is_some_and(super::media::Clip::is_playing)
    }

    /// Whether the sound of a transition or animation is heard.
    #[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
    pub(super) fn sounds(&self) -> bool {
        let show = self.show.as_ref();
        show.is_some_and(|show| show.reel.speaker.is_playing())
    }

    /// The next slide the show stops at, leaving out hidden ones.
    pub(super) fn next_shown(&self, forward: bool) -> Option<usize> {
        self.shown_from(self.index(), forward)
    }

    pub(super) fn shown_from(&self, here: usize, forward: bool) -> Option<usize> {
        if forward {
            (here + 1..self.count()).find(|i| !self.is_hidden(*i))
        } else {
            (0..here).rev().find(|i| !self.is_hidden(*i))
        }
    }

    pub(super) fn scene_want(&self, index: usize) -> Option<SceneWant> {
        let own = self.want_of(index, self.pixels())?;
        let before = self.shown_from(index, false);
        let before = before.and_then(|i| self.want_of(i, 0));
        Some(SceneWant {
            slide: own.slide,
            part: own.part,
            stamp: own.stamp,
            number: own.number,
            width: own.width,
            before: before.map(|b| (b.part, b.number, b.stamp)),
            place: self.place.clone(),
            moves: Moves::All,
        })
    }

    /// Asks for the slides that a show needs now and next, and shows the one that is ready.
    pub(super) fn refresh_show(&mut self, waker: Option<Waker>, now: bool) {
        let here = self.index();
        let near = [Some(here), self.next_shown(true), self.next_shown(false)];
        let wants: Vec<SceneWant> = near
            .into_iter()
            .flatten()
            .filter_map(|i| self.scene_want(i))
            .collect();
        let deck = self.now.deck.clone();
        let Some(show) = &mut self.show else { return };
        show.ready.retain(|scene| wants.contains(&scene.want));
        let is_ready =
            |show: &Show, want: &SceneWant| show.ready.iter().any(|scene| scene.want == *want);
        let missing: Vec<SceneWant> = wants
            .iter()
            .filter(|want| !is_ready(show, want))
            .cloned()
            .collect();
        if now {
            for want in missing {
                show.take(want.draw(&deck));
            }
        } else if missing.iter().any(|want| !show.asked.contains(want)) {
            show.asked = missing.clone();
            self.worker.draw_scenes(missing, &deck, waker.clone());
        }
        let Some(want) = wants.first() else { return };
        let Some(scene) = show.ready.iter().find(|scene| scene.want == *want).cloned() else {
            return;
        };
        match &mut show.player.act {
            // The window changed its size, or the slide was edited.
            Some(act) if act.scene.want.slide == want.slide => {
                if act.scene.want != *want {
                    act.scene = scene;
                }
            }
            _ => {
                show.reel.enter(&scene, waker.as_ref());
                show.player.enter(scene, show.enter, show.now);
            }
        }
    }

    /// The player when its slide is the current one, not one that is still being left.
    fn player(&mut self) -> Option<&mut Player> {
        let player = &mut self.show.as_mut()?.player;
        let is_here = player.act.as_ref()?.scene.want.slide == self.slide;
        is_here.then_some(player)
    }

    /// Goes one step on or back. One step past the last slide ends the show.
    fn advance(&mut self, forward: bool, now: f64) {
        if let Some(show) = &mut self.show {
            show.reel.notice = None;
            show.reel.hurry();
        }
        let has_moved = self.player().is_some_and(|player| {
            if forward {
                player.forward(now)
            } else {
                player.back()
            }
        });
        if has_moved {
            return;
        }
        let Some(index) = self.next_shown(forward) else {
            if forward {
                self.show = None;
            }
            return;
        };
        if let Some(show) = &mut self.show {
            show.enter = if forward { Enter::Forward } else { Enter::Back };
        }
        self.go_to(index);
    }
}

pub(super) fn begin(s: &mut AppState, tx: &mut Tx) {
    let now = tx.clock();
    let is_still = s.effective_reduce_motion();
    let begun = with(s, |e| {
        if !e.finish_editing() || e.count() == 0 {
            return false;
        }
        e.selected.clear();
        e.menu = None;
        let mut show = Show::new();
        show.now = now;
        show.player.is_still = is_still;
        e.show = Some(Box::new(show));
        true
    });
    if begun == Some(true) {
        tx.set_full_screen(true);
        tx.focus_when_shown("slides-show", false);
        follow(s, tx);
    }
}

/// Changes the running show, then keeps it going. Returns whether video or sound changed.
fn act(s: &mut AppState, tx: &mut Tx, work: impl FnOnce(&mut DeckEditor, f64)) -> bool {
    let now = tx.clock();
    with(s, |e| {
        if let Some(show) = &mut e.show {
            show.now = now;
            work(e, now);
        }
    });
    follow(s, tx)
}

/// Plays the video and sound that is due, and asks for the next moment that something happens.
fn follow(s: &mut AppState, tx: &mut Tx) -> bool {
    let now = tx.clock();
    let show = with(s, |e| {
        let own = e.show.as_deref_mut()?;
        if std::mem::take(&mut own.is_cold) {
            for scene in &own.ready {
                warm(scene.transition.as_ref(), tx);
            }
        }
        let Show { player, reel, .. } = own;
        reel.add(player.cues.drain(..));
        let changed = reel.tick(now);
        for cause in reel.passed() {
            player.fire(&cause, now);
        }
        reel.add(player.cues.drain(..));
        let next = if player.is_moving(now) {
            Some(now + FRAME)
        } else {
            [player.due(), reel.next(now)]
                .into_iter()
                .flatten()
                .reduce(f64::min)
        };
        Some((changed, next))
    });
    let Some((changed, next)) = show.flatten() else {
        tx.set_full_screen(false);
        with(s, |e| keys::reveal(e, tx));
        keys::focus(false, tx);
        return true;
    };
    // The show moves things itself.
    tx.instant();
    if let Some(next) = next {
        tx.wake_at(next);
    }
    changed
}

/// Moves a running show on to this moment. Returns whether anything changed.
pub(super) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let is_showing = with(s, |e| e.is_showing());
    if is_showing != Some(true) {
        return false;
    }
    let is_still = s.effective_reduce_motion();
    let mut changed = false;
    let has_media_changed = act(s, tx, |e, now| {
        let Some(show) = &mut e.show else { return };
        show.player.is_still = is_still;
        changed = show.player.tick(now);
        if show.player.due().is_some_and(|due| due <= now) {
            changed = true;
            e.advance(true, now);
        }
    });
    changed | has_media_changed
}

fn step(s: &mut AppState, forward: bool, tx: &mut Tx) {
    act(s, tx, |e, now| e.advance(forward, now));
}

fn click(s: &mut AppState, tx: &mut Tx) {
    act(s, tx, |e, now| {
        if e.player().is_none_or(|player| player.takes_clicks()) {
            e.advance(true, now);
        }
    });
}

/// A click on a shape that starts something of its own, or that is a video or sound.
fn press_shape(s: &mut AppState, shape: &str, tx: &mut Tx) {
    act(s, tx, |e, now| {
        let Some(player) = e.player() else { return };
        let has_played = player.fire(&Cause::click(shape), now);
        if let Some(show) = &mut e.show {
            show.reel.notice = None;
            if !has_played {
                show.reel.toggle(shape);
            }
        }
    });
}

fn go_to(s: &mut AppState, tx: &mut Tx, index: impl FnOnce(&DeckEditor) -> usize) {
    act(s, tx, |e, _| {
        if let Some(show) = &mut e.show {
            show.enter = Enter::Forward;
        }
        e.go_to(index(e));
    });
}

fn key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Right | Key::Down | Key::PageDown | Key::Enter => step(s, true, tx),
        Key::Left | Key::Up | Key::PageUp | Key::Backspace => step(s, false, tx),
        Key::Text(space) if space == " " => step(s, true, tx),
        Key::Text(letter) if letter.eq_ignore_ascii_case("c") => {
            act(s, tx, |e, now| {
                if let Some(show) = &mut e.show {
                    show.reel.switch_captions(now);
                }
            });
        }
        Key::Home => go_to(s, tx, |_| 0),
        Key::End => go_to(s, tx, |e| e.count().saturating_sub(1)),
        Key::Escape => {
            act(s, tx, |e, _| e.show = None);
        }
        _ => return false,
    }
    true
}

fn notice(message: &str, t: &ThemeTokens) -> El {
    let note = text(message.to_owned())
        .font(t.body)
        .color(Color::WHITE)
        .role("status");
    row()
        .key("slides-show-notice")
        .absolute(0.0, 24.0)
        .w_full()
        .justify_center()
        .inert()
        .child(
            row()
                .px(14.0)
                .py(8.0)
                .radius(9.0)
                .fill(Color::BLACK.alpha(0.75))
                .child(note),
        )
}

pub(in super::super) fn show(e: &DeckEditor, t: &ThemeTokens) -> Option<El> {
    if let Some(gallery) = &e.gallery {
        return Some(gallery.view(e, t));
    }
    let show = e.show.as_deref()?;
    let size = e.now.deck.size();
    let slide = el()
        .key("slides-show-page")
        .aspect_fit(size.0 / size.1)
        .on_layout_tx(|s: &mut AppState, [_, _, width, _], tx| {
            let scale = tx.scale().clamp(1.0, 3.0);
            let changed = with(s, |e| {
                let is_new = (e.show_width - width).abs() > 0.5 || e.scale != scale;
                (e.show_width, e.scale) = (width, scale);
                is_new
            });
            if changed != Some(true) {
                tx.live_only();
            }
        })
        .children(stage(
            &show.player,
            Some(&show.reel),
            show.now,
            e.show_width,
        ));
    Some(
        el().key("slides-show")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .fill(Color::BLACK)
            .modal_trap()
            .autofocus()
            .focusable(true)
            .role("group")
            .label(format!("Slide {} of {}", e.index() + 1, e.count()))
            .on_press(click)
            .on_key(key)
            .child(slide)
            .children(show.reel.notice.as_deref().map(|words| notice(words, t))),
    )
}
