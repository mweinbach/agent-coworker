//! The slide show: the current slide over the whole window.

use rune::{Color, El, Key, KeyEvent, SurfaceFit, Tx, el};

use super::{DeckEditor, keys, with};
use crate::state::AppState;

impl DeckEditor {
    /// The next slide the show stops at, leaving out hidden ones.
    pub(super) fn next_shown(&self, forward: bool) -> Option<usize> {
        let here = self.index();
        if forward {
            (here + 1..self.count()).find(|i| !self.is_hidden(*i))
        } else {
            (0..here).rev().find(|i| !self.is_hidden(*i))
        }
    }

    fn advance(&mut self, forward: bool) -> bool {
        match self.next_shown(forward) {
            Some(index) => self.go_to(index),
            // One step past the last slide ends the show.
            None => self.is_showing = !forward,
        }
        self.is_showing
    }
}

pub(super) fn begin(s: &mut AppState, tx: &mut Tx) {
    let begun = with(s, |e| {
        if !e.finish_editing() {
            return false;
        }
        e.selected.clear();
        e.menu = None;
        e.is_showing = e.count() > 0;
        e.is_showing
    });
    if begun == Some(true) {
        tx.set_full_screen(true);
        tx.focus_when_shown("slides-show", false);
    }
}

fn step(s: &mut AppState, forward: bool, tx: &mut Tx) {
    if with(s, |e| e.advance(forward)) == Some(false) {
        end(s, tx);
    }
}

fn end(s: &mut AppState, tx: &mut Tx) {
    with(s, |e| e.is_showing = false);
    tx.set_full_screen(false);
    keys::focus(false, tx);
}

fn key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Right | Key::Down | Key::PageDown | Key::Enter => step(s, true, tx),
        Key::Left | Key::Up | Key::PageUp | Key::Backspace => step(s, false, tx),
        Key::Text(space) if space == " " => step(s, true, tx),
        Key::Home => keys::go_to(s, 0, tx),
        Key::End => {
            with(s, |e| e.go_to(e.count().saturating_sub(1)));
        }
        Key::Escape => end(s, tx),
        _ => return false,
    }
    true
}

pub(in super::super) fn show(e: &DeckEditor) -> Option<El> {
    if !e.is_showing {
        return None;
    }
    let size = e.now.deck.size();
    let picture = e
        .main
        .as_ref()
        .filter(|p| p.want.slide == e.slide)
        .or_else(|| e.thumbs.get(&e.slide));
    let mut slide = el()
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
        });
    if let Some(picture) = picture {
        slide = slide.pixels_fit(&picture.pixels, SurfaceFit::Stretch);
    }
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
            .on_press(|s: &mut AppState, tx: &mut Tx| step(s, true, tx))
            .on_key(key)
            .child(slide),
    )
}
