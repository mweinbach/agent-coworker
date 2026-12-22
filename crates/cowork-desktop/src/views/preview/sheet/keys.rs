//! What keys do while the grid is used.

use cowork_office::sheets::model::{MAX_COLS, MAX_ROWS};
use rune::{ClipboardContent, Key, KeyEvent, Tx};
use serde_json::json;

use super::select::{Cell, Way, cycle, jump, step};
use super::{
    INPUT, Mode, SheetView, clear_contents, clips, commit, commit_with, copy, drawings,
    fill_selection, find, format, macros, paste, redo, settle_up, undo, view, view_mut,
};
use crate::state::AppState;

fn way(key: &Key) -> Option<Way> {
    Some(match key {
        Key::Up => Way::Up,
        Key::Down => Way::Down,
        Key::Left => Way::Left,
        Key::Right => Way::Right,
        _ => return None,
    })
}

impl SheetView {
    /// Moves the chosen cell, or the end of the chosen cells.
    fn go(&mut self, to: Cell, extend: bool) {
        self.choose(if extend { self.anchor } else { to }, to);
        self.reveal(to);
    }

    /// Moves on after a value, inside the chosen cells when there are several.
    fn advance(&mut self, is_down: bool, is_back: bool) {
        let area = self.area();
        if area.cells() > 1 && self.sheet().merge_at(self.cursor.0, self.cursor.1) != Some(area) {
            let metrics = self.canvas.metrics();
            self.cursor = cycle(self.sheet(), metrics, area, self.cursor, is_down, is_back);
            self.show_value();
            self.reveal(self.cursor);
            return;
        }
        let way = match (is_down, is_back) {
            (true, false) => Way::Down,
            (true, true) => Way::Up,
            (false, false) => Way::Right,
            (false, true) => Way::Left,
        };
        let start = self.row_start;
        let from = match start {
            Some(col) if way == Way::Down => (self.cursor.0, col),
            _ => self.cursor,
        };
        self.go(step(self.sheet(), self.canvas.metrics(), from, way), false);
        if !is_down {
            self.row_start = start.or(Some(from.1));
        }
    }

    fn arrow(&mut self, way: Way, extend: bool, far: bool) {
        let from = if extend { self.head } else { self.cursor };
        let metrics = self.canvas.metrics();
        let to = if far {
            jump(self.sheet(), metrics, from, way)
        } else {
            step(self.sheet(), metrics, from, way)
        };
        self.go(to, extend);
    }
}

/// Handles a key before the field does. True when the key is used up.
pub(super) fn handle(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(v) = view_mut(s) else { return false };
    if v.input.is_composing() {
        return false;
    }
    if macros::take_key(s, ev) {
        tx.settle();
        return true;
    }
    if ev.mods.alt {
        return false;
    }
    if let Some(is_used) = drawings::handle(s, ev, tx) {
        settle_up(s);
        tx.settle();
        return is_used;
    }
    let Some(v) = view_mut(s) else { return false };
    // Clicking into the field to place the caret starts a correction.
    if v.is_ready() && v.input.range() != (0, v.input.text.len()) {
        v.mode = Mode::Edit;
    }
    let is_used = if ev.mods.cmd || ev.mods.ctrl {
        handle_command(s, ev, tx)
    } else {
        handle_plain(s, ev)
    };
    if is_used {
        settle_up(s);
        tx.settle();
    }
    is_used
}

fn handle_command(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let shift = ev.mods.shift;
    if ev.is_command('s') {
        if commit(s)
            && let Some(v) = view_mut(s)
        {
            v.tell_save();
        }
        return true;
    }
    if ev.key == Key::Enter {
        return fill_with_typed(s);
    }
    // The field has its own undo, copy, and paste while a value is typed.
    let Some(v) = view_mut(s).filter(|v| v.is_ready()) else {
        return false;
    };
    if let Some(way) = way(&ev.key) {
        v.arrow(way, shift, true);
        return true;
    }
    let used = v.sheet().used_area().unwrap_or_default();
    match ev.key {
        Key::Home => v.go((0, 0), shift),
        Key::End => v.go((used.bottom, used.right), shift),
        _ if ev.is_command('a') => v.choose_all(),
        _ if ev.is_command('c') && !shift => copy(s, false, tx),
        _ if ev.is_command('x') && !shift => copy(s, true, tx),
        _ if ev.is_command('v') && shift && v.can_edit => paste_values(tx),
        _ if ev.is_command('f') => find::open(s, tx),
        _ if ev.is_command('z') || ev.is_command('y') => {
            if ev.is_command('z') && !shift {
                undo(s);
            } else {
                redo(s);
            }
            // The part of a slicer or chart that had the keys can be gone now.
            tx.focus(INPUT, false);
        }
        _ if ev.is_command('d') && v.can_edit => fill_selection(s, true),
        _ if ev.is_command('r') && v.can_edit => fill_selection(s, false),
        _ if v.is_text_file() || !v.can_edit => return false,
        _ if ev.is_command('b') => {
            let on = v.style().font.bold;
            format(s, json!({"bold": !on}));
        }
        _ if ev.is_command('i') => {
            let on = v.style().font.italic;
            format(s, json!({"italic": !on}));
        }
        _ if ev.is_command('u') => {
            let on = v.style().font.underline;
            format(s, json!({"underline": !on}));
        }
        _ => return false,
    }
    true
}

fn handle_plain(s: &mut AppState, ev: &KeyEvent) -> bool {
    let shift = ev.mods.shift;
    let Some(v) = view_mut(s) else { return false };
    let mode = v.mode;
    match ev.key {
        Key::Escape => {
            if mode != Mode::Ready {
                v.error = v.error.take().filter(|_| v.is_refused);
                v.show_value();
                return true;
            }
            // Escape goes on to close the preview when there is nothing to give up here.
            return v.copied.take().is_some();
        }
        Key::Enter | Key::Tab => {
            if commit(s)
                && let Some(v) = view_mut(s)
            {
                v.advance(ev.key == Key::Enter, shift);
            }
        }
        Key::Function(2) => v.start_editing(),
        Key::Backspace | Key::Delete if mode == Mode::Ready && v.can_edit => clear_contents(s),
        Key::PageUp | Key::PageDown if mode != Mode::Edit => {
            if commit(s)
                && let Some(v) = view_mut(s)
            {
                let (row, col) = if shift { v.head } else { v.cursor };
                let row = if ev.key == Key::PageUp {
                    row.saturating_sub(v.page())
                } else {
                    (row + v.page()).min(MAX_ROWS - 1)
                };
                v.go((row, col.min(MAX_COLS - 1)), shift);
            }
        }
        Key::Home if mode == Mode::Ready => {
            let row = if shift { v.head.0 } else { v.cursor.0 };
            v.go((row, 0), shift);
        }
        _ => {
            let Some(way) = way(&ev.key).filter(|_| mode != Mode::Edit) else {
                return false;
            };
            if mode == Mode::Enter && v.can_point() {
                // While a formula waits for a cell, arrow keys choose which.
                let (from, to) = v
                    .pointed
                    .as_ref()
                    .map_or((v.cursor, v.cursor), |p| (p.1, p.2));
                let next = step(v.sheet(), v.canvas.metrics(), to, way);
                v.point(if shift { from } else { next }, next);
                v.reveal(next);
                return true;
            }
            if commit(s)
                && let Some(v) = view_mut(s)
            {
                v.arrow(way, shift, false);
            }
        }
    }
    true
}

/// Puts what was typed into every chosen cell.
fn fill_with_typed(s: &mut AppState) -> bool {
    let Some(v) = view(s) else { return false };
    if v.is_ready() {
        return false;
    }
    let area = v.area();
    if area.cells() == 1 {
        commit(s);
        return true;
    }
    let ops = v.set_all(area, &v.input.text);
    commit_with(s, ops);
    true
}

/// Pastes what cells show, without their look and formulas.
pub(super) fn paste_values(tx: &mut Tx) {
    tx.read_clipboard(|s: &mut AppState, content, tx| {
        paste(s, content, true);
        tx.settle();
    });
}

/// Handles text pasted into the field. False leaves it to the field.
pub(super) fn handle_paste(s: &mut AppState, content: &ClipboardContent, tx: &mut Tx) -> bool {
    let is_picked = view(s).is_some_and(|v| v.picked.is_some());
    let is_ready = view(s).is_some_and(|v| v.is_ready() && v.can_edit);
    if !is_ready {
        return is_picked;
    }
    if is_picked || content.text().is_empty() {
        clips::paste(tx);
        return true;
    }
    paste(s, content, false);
    tx.settle();
    true
}

/// Follows what the field did with a key or other input.
pub(super) fn typed(s: &mut AppState) {
    let Some(v) = view_mut(s) else { return };
    if v.picked.is_some() {
        v.show_value();
    } else {
        // The field also reports a paste that went into the cells and not into the field.
        let is_same =
            v.input.range() == (0, v.input.text.len()) && v.input.text == v.content(v.cursor);
        if v.is_ready() && !is_same {
            v.mode = Mode::Enter;
        }
        let end = v.input.range().1;
        if v.pointed.as_ref().is_some_and(|p| p.0.end != end) {
            v.pointed = None;
        }
    }
}
