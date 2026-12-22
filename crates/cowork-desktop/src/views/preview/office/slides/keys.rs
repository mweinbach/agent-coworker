//! Keys for the slide editor.

use cowork_office::slides::Files;
use rune::{Key, KeyEvent, Tx};
use serde_json::{Value, json};

use super::{DeckEditor, Reach, clipboard, with};
use crate::state::AppState;

/// Moves keyboard focus to the text being typed, or back to the slide.
pub(super) fn focus(is_typing: bool, tx: &mut Tx) {
    if is_typing {
        tx.focus_when_shown("slides-typing", false);
    } else {
        tx.focus("slides-canvas", false);
    }
}

fn reveal(e: &DeckEditor, tx: &mut Tx) {
    tx.scroll_into_view_in("slides-list", format!("slides-thumb-{}", e.index()));
}

pub(super) fn go_to(s: &mut AppState, index: usize, tx: &mut Tx) {
    with(s, |e| {
        e.go_to(index);
        reveal(e, tx);
    });
}

pub(super) fn choose_slide(s: &mut AppState, index: usize, tx: &mut Tx) {
    with(s, |e| {
        e.choose_slide(index);
        reveal(e, tx);
    });
    focus(false, tx);
}

/// Brings what was just pasted into view, ready for the next key.
pub(super) fn show_pasted(s: &mut AppState, tx: &mut Tx) {
    let is_typing = with(s, |e| {
        reveal(e, tx);
        e.typing.is_some()
    });
    focus(is_typing == Some(true), tx);
}

/// Keys that work wherever the focus is.
pub(in super::super) fn handle_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let back = match ev.key {
        Key::PageUp => true,
        Key::PageDown => false,
        _ => return with(s, |e| shared_key(e, ev)).unwrap_or(false),
    };
    with(s, |e| {
        let index = e.index();
        e.go_to(if back {
            index.saturating_sub(1)
        } else {
            index + 1
        });
        reveal(e, tx);
    });
    true
}

/// Leaves what Escape should end first. Returns whether there was anything.
pub(in super::super) fn escape(s: &mut AppState) -> bool {
    with(s, |e| {
        if e.typing.is_some() {
            e.finish_editing();
        } else if !e.selected.is_empty() {
            e.selected.clear();
        } else {
            return false;
        }
        true
    })
    .unwrap_or(false)
}

fn shared_key(e: &mut DeckEditor, ev: &KeyEvent) -> bool {
    if ev.is_command('z') {
        e.step(!ev.mods.shift);
    } else if ev.is_command('y') {
        e.step(false);
    } else if ev.is_command('b') {
        e.toggle("bold");
    } else if ev.is_command('i') {
        e.toggle("italic");
    } else if ev.is_command('u') {
        e.toggle("underline");
    } else {
        return false;
    }
    true
}

impl DeckEditor {
    pub(super) fn toggle(&mut self, field: &str) {
        if !self.commit_typing() {
            return;
        }
        let is_on = self.look().is_some_and(|(look, _)| match field {
            "bold" => look.bold,
            "italic" => look.italic,
            _ => look.underline,
        });
        self.format(json!({ field: !is_on }));
    }

    pub(super) fn delete_selected(&mut self) -> bool {
        if self.selected.is_empty() {
            return false;
        }
        let op = json!({ "op": "delete_shape", "slide": self.slide, "shapes": self.selected });
        let is_done = self.edit(Reach::Slide, vec![op]).is_some();
        if is_done {
            self.selected.clear();
        }
        is_done
    }

    /// Runs operations that add shapes and selects what they added.
    pub(super) fn select_new(&mut self, operations: Vec<Value>) -> bool {
        self.select_new_with(operations, &Files::new())
    }

    /// The same for operations that name pictures.
    pub(super) fn select_new_with(&mut self, operations: Vec<Value>, files: &Files) -> bool {
        let Some(done) = self.edit_with(Reach::Slide, "", operations, files) else {
            return false;
        };
        let id = |v: &Value| v["shape"].as_str().or(v.as_str()).map(str::to_owned);
        self.selected = done
            .iter()
            .flat_map(|d| {
                let many = d["shapes"].as_array().into_iter().flatten();
                many.filter_map(id).chain(id(d))
            })
            .collect();
        // Several operations can be about one shape.
        self.selected.dedup();
        true
    }

    /// Runs an operation on all selected shapes, which stay selected.
    pub(super) fn arrange(&mut self, mut op: Value) {
        if self.selected.is_empty() {
            return;
        }
        op["slide"] = self.slide.clone().into();
        op["shapes"] = self.selected.clone().into();
        if let Some(done) = self.edit(Reach::Slide, vec![op]) {
            // Shapes that shared their number get new ones.
            for id in &mut self.selected {
                if let Some(new) = done[0]["new_ids"][id.as_str()].as_str() {
                    *id = new.to_owned();
                }
            }
        }
    }

    pub(super) fn order(&mut self, to: &str) {
        self.arrange(json!({ "op": "order_shape", "to": to }));
    }

    pub(super) fn has_group(&self) -> bool {
        let mut chosen = self.selected.iter().filter_map(|id| self.shape(id));
        chosen.any(|shape| shape.kind == "group")
    }

    pub(super) fn group(&mut self) {
        if self.selected.len() > 1 {
            let op = json!({ "op": "group_shapes", "slide": self.slide, "shapes": self.selected });
            self.select_new(vec![op]);
        }
    }

    /// Takes the selected groups apart and selects what was in them, with the other shapes.
    pub(super) fn ungroup(&mut self) {
        let is_group = |id: &String| self.shape(id).is_some_and(|s| s.kind == "group");
        let (groups, others): (Vec<_>, Vec<_>) = self.selected.iter().cloned().partition(is_group);
        if groups.is_empty() {
            return;
        }
        let op = json!({ "op": "ungroup_shapes", "slide": self.slide, "shapes": groups });
        if self.select_new(vec![op]) {
            self.selected.extend(others);
        }
    }

    fn nudge(&mut self, x: f32, y: f32) {
        let operations = self
            .selected
            .iter()
            .filter_map(|id| self.shape(id))
            .map(|shape| {
                json!({
                    "op": "set_position", "slide": self.slide, "shape": shape.id,
                    "x": shape.rect.x + x, "y": shape.rect.y + y
                })
            })
            .collect();
        let moved = self.edit_with(Reach::Slide, "nudge", operations, &Default::default());
        if moved.is_some()
            && let Some(main) = &mut self.main
        {
            // The next nudge starts from here, even when the picture is not drawn yet.
            for shape in &mut main.shapes {
                if self.selected.contains(&shape.id) {
                    shape.rect.x += x;
                    shape.rect.y += y;
                }
            }
        }
    }

    /// Selects the next shape on the slide. Returns false after the last one.
    fn select_next(&mut self, back: bool) -> bool {
        let list: Vec<String> = self
            .shapes()
            .iter()
            .filter(|s| s.parent.is_none())
            .map(|s| s.id.clone())
            .collect();
        let at = self
            .selected
            .last()
            .and_then(|id| list.iter().position(|own| own == id));
        let next = match (at, back) {
            (None, false) => Some(0),
            (None, true) => list.len().checked_sub(1),
            (Some(at), false) => Some(at + 1),
            (Some(at), true) => at.checked_sub(1),
        };
        let next = next.and_then(|i| list.get(i)).cloned();
        let is_found = next.is_some();
        self.selected = next.into_iter().collect();
        is_found
    }

    /// Starts typing in the one selected shape.
    fn type_in_selected(&mut self) -> bool {
        let [id] = self.selected.as_slice() else {
            return false;
        };
        let Some(shape) = self.shape(id) else {
            return false;
        };
        let cell = shape.grid.is_some().then_some((0, 0));
        self.begin_typing(&id.clone(), cell, false)
    }
}

/// Keys while the slide has the focus.
pub(super) fn canvas_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let plain = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt;
    if !ev.mods.alt && (ev.is_command('c') || ev.is_command('x')) {
        clipboard::copy(s, ev.is_command('x'), tx);
        with(s, |e| reveal(e, tx));
        return true;
    }
    if !ev.mods.alt && ev.is_command('v') {
        clipboard::paste(tx, ev.mods.shift);
        return true;
    }
    let done = with(s, |e| {
        let has_shapes = !e.selected.is_empty();
        let far = if ev.mods.shift { 10.0 } else { 1.0 };
        match &ev.key {
            Key::Up if ev.mods.alt => e.move_slide(-1),
            Key::Down if ev.mods.alt => e.move_slide(1),
            _ if ev.is_command('d') && has_shapes => e.duplicate_selected(),
            _ if ev.is_command('d') => e.duplicate_slide(),
            _ if ev.is_command('a') => {
                let shapes = e.shapes().iter().filter(|s| s.parent.is_none());
                e.selected = shapes.map(|s| s.id.clone()).collect();
            }
            _ if ev.is_command('g') && ev.mods.shift => e.ungroup(),
            _ if ev.is_command('g') => e.group(),
            _ if ev.is_command(']') && has_shapes => {
                e.order(if ev.mods.shift { "front" } else { "forward" });
            }
            _ if ev.is_command('[') && has_shapes => {
                e.order(if ev.mods.shift { "back" } else { "backward" });
            }
            _ if !plain => return shared_key(e, ev),
            Key::Delete | Key::Backspace if has_shapes => {
                e.delete_selected();
            }
            Key::Left if has_shapes => e.nudge(-far, 0.0),
            Key::Right if has_shapes => e.nudge(far, 0.0),
            Key::Up if has_shapes => e.nudge(0.0, -far),
            Key::Down if has_shapes => e.nudge(0.0, far),
            Key::Up | Key::Down if ev.mods.shift => e.extend_slides(ev.key == Key::Up),
            Key::Left | Key::Up => e.go_to(e.index().saturating_sub(1)),
            Key::Right | Key::Down => e.go_to(e.index() + 1),
            Key::Home => e.go_to(0),
            Key::End => e.go_to(e.count().saturating_sub(1)),
            Key::Tab => return e.select_next(ev.mods.shift),
            Key::Enter => {
                if !e.type_in_selected() {
                    return false;
                }
            }
            // Typing on a selected shape replaces its text. A table has no one text to replace.
            Key::Text(text) if has_shapes => {
                let is_table = |id: &String| e.shape(id).is_some_and(|s| s.grid.is_some());
                if e.selected.iter().any(is_table) || !e.type_in_selected() {
                    return false;
                }
                if let Some(t) = &mut e.typing {
                    t.edit.set_selection(0, t.edit.text.len());
                    t.edit.insert(text);
                }
                e.typed();
            }
            _ => return false,
        }
        if e.typing.is_some() {
            focus(true, tx);
        }
        reveal(e, tx);
        true
    });
    done == Some(true)
}

/// Keys in the text being typed, before the field sees them.
pub(super) fn typing_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('s') {
        return super::super::handle_key(s, ev, tx);
    }
    if ev.key == Key::Escape {
        let done = escape(s);
        // Text that cannot be written stays open, with the caret in it.
        if with(s, |e| e.typing.is_none()) == Some(true) {
            focus(false, tx);
        }
        return done;
    }
    let done = with(s, |e| {
        let Some(t) = &e.typing else { return false };
        if t.edit.is_composing() {
            return false;
        }
        if ev.is_command('z') {
            let (undo, redo) = t.edit.history_len();
            // The field undoes its own typing first.
            if if ev.mods.shift { redo > 0 } else { undo > 0 } {
                return false;
            }
            let of = t.of.clone();
            e.step(!ev.mods.shift);
            e.resume_typing(&of, (usize::MAX, usize::MAX));
            return true;
        }
        // Backspace before the first letter, or a new line in an empty item, ends the list.
        let caret = t.edit.focus.min(t.edit.text.len());
        let from = t.edit.text[..caret].rfind('\n').map_or(0, |i| i + 1);
        let is_empty = !t.edit.text[from..].starts_with(|c| c != '\n');
        let is_item = t
            .edit
            .blocks()
            .get(t.edit.text[..from].matches('\n').count())
            .is_some_and(|b| b.is_list());
        let ends_list = match ev.key {
            Key::Backspace => from == caret,
            Key::Enter => is_empty,
            _ => false,
        };
        if is_item && ends_list && t.edit.anchor == caret {
            e.format(json!({ "bullet": false }));
            return true;
        }
        if ev.key == Key::Tab && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
            e.tab(ev.mods.shift);
            return true;
        }
        shared_key(e, ev)
    });
    if done == Some(true) {
        focus(true, tx);
    }
    done == Some(true)
}

impl DeckEditor {
    /// Goes to the next table cell, or changes the outline level of the paragraph.
    fn tab(&mut self, back: bool) {
        if !self.commit_typing() {
            return;
        }
        let Some(t) = &self.typing else { return };
        let (of, caret) = (t.of.clone(), (t.edit.anchor, t.edit.focus));
        let Some((row, column)) = of.cell else {
            let level = self
                .look()
                .and_then(|(_, p)| p.map(|p| p.level))
                .unwrap_or(1);
            let level = if back { level - 1 } else { level + 1 };
            if (1..=5).contains(&level) {
                self.format(json!({ "level": level }));
            }
            return;
        };
        let Some(shape) = self.shape(&of.shape) else {
            return;
        };
        let Some((columns, rows)) = shape.grid.as_ref().map(|(c, r)| (c.len(), r.len())) else {
            return;
        };
        let at = row * columns + column;
        let cell = |i: usize| (i / columns, i % columns);
        // What a merged cell covers is not a place to type.
        let is_seen = |i: &usize| shape.cell_over(cell(*i).0, cell(*i).1) == cell(*i);
        let next = if back {
            (0..at).rev().find(is_seen)
        } else {
            (at + 1..rows * columns).find(is_seen)
        };
        if let Some(next) = next
            && !self.begin_typing(&of.shape, Some(cell(next)), false)
        {
            let error = self.error.take();
            self.resume_typing(&of, caret);
            self.error = error;
        }
    }
}
