//! The slide show: the current slide over the whole window, with its animations.

mod player;
mod scene;
mod view;

use std::sync::Arc;

use rune::{Color, El, Key, KeyEvent, Tx, Waker, el};

use self::player::{Enter, Player};
pub(super) use self::scene::{Scene, SceneWant};
use super::{DeckEditor, keys, with};
use crate::state::AppState;

const FRAME: f64 = 1.0 / 60.0;

/// A slide show that runs.
pub(super) struct Show {
    player: Player,
    /// Slides that are drawn: this one and its neighbors.
    ready: Vec<Arc<Scene>>,
    asked: Vec<SceneWant>,
    /// How the slide that is waited for comes.
    enter: Enter,
    now: f64,
}

impl Show {
    pub fn new() -> Self {
        Self {
            player: Player::default(),
            ready: Vec::new(),
            asked: Vec::new(),
            enter: Enter::Forward,
            now: 0.0,
        }
    }

    pub fn take(&mut self, scene: Scene) {
        self.asked.retain(|want| *want != scene.want);
        self.ready.push(Arc::new(scene));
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

    /// The next slide the show stops at, leaving out hidden ones.
    pub(super) fn next_shown(&self, forward: bool) -> Option<usize> {
        self.shown_from(self.index(), forward)
    }

    fn shown_from(&self, here: usize, forward: bool) -> Option<usize> {
        if forward {
            (here + 1..self.count()).find(|i| !self.is_hidden(*i))
        } else {
            (0..here).rev().find(|i| !self.is_hidden(*i))
        }
    }

    fn scene_want(&self, index: usize) -> Option<SceneWant> {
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
            self.worker.draw_scenes(missing, &deck, waker);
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
            _ => show.player.enter(scene, show.enter, show.now),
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

/// Changes the running show, then keeps it going.
fn act(s: &mut AppState, tx: &mut Tx, work: impl FnOnce(&mut DeckEditor, f64)) {
    let now = tx.clock();
    with(s, |e| {
        if let Some(show) = &mut e.show {
            show.now = now;
            work(e, now);
        }
    });
    follow(s, tx);
}

/// Asks for the next frame, or for the moment the show goes on by itself.
fn follow(s: &mut AppState, tx: &mut Tx) {
    let now = tx.clock();
    let show = with(s, |e| {
        let player = &e.show.as_ref()?.player;
        Some((player.is_moving(now), player.due(now)))
    });
    match show.flatten() {
        None => {
            tx.set_full_screen(false);
            with(s, |e| keys::reveal(e, tx));
            keys::focus(false, tx);
        }
        Some((is_moving, due)) => {
            // The show moves things itself.
            tx.instant();
            if is_moving {
                tx.wake_at(now + FRAME);
            } else if let Some(due) = due {
                tx.wake_at(due);
            }
        }
    }
}

/// Moves a running show on to this moment. Returns whether anything changed.
pub(super) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let is_showing = with(s, |e| e.is_showing());
    if is_showing != Some(true) {
        return false;
    }
    let is_still = s.effective_reduce_motion();
    let mut changed = false;
    act(s, tx, |e, now| {
        let Some(show) = &mut e.show else { return };
        show.player.is_still = is_still;
        changed = show.player.tick(now);
        if show.player.due(now).is_some_and(|due| due <= now) {
            changed = true;
            e.advance(true, now);
        }
    });
    changed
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

/// A click on a shape that starts something of its own.
fn press_shape(s: &mut AppState, shape: &str, tx: &mut Tx) {
    act(s, tx, |e, now| {
        if let Some(player) = e.player() {
            player.press(shape, now);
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
        Key::Home => go_to(s, tx, |_| 0),
        Key::End => go_to(s, tx, |e| e.count().saturating_sub(1)),
        Key::Escape => act(s, tx, |e, _| e.show = None),
        _ => return false,
    }
    true
}

pub(in super::super) fn show(e: &DeckEditor) -> Option<El> {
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
        .children(view::stage(&show.player, show.now, e.show_width, true));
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
            .child(slide),
    )
}
