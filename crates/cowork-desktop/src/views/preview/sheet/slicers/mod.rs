//! Slicers and timelines in the spreadsheet editor: choosing in them, and their settings.

mod face;
mod menus;

use std::collections::HashMap;

use cowork_office::sheets::model::{Drawing, DrawingKind};
use cowork_office::sheets::pivot::filter::date_text;
use cowork_office::sheets::slicers::{Face, Slicer};
use serde_json::{Value, json};

use super::{Change, Menu, SheetView, change, commit, view, view_mut};
use crate::state::AppState;

pub(super) use menus::{Choice, add_rows, drawing_rows, menu_rows, settings, table_row};

/// What the editor knows of the slicers that is not in the file.
#[derive(Default)]
pub(super) struct Slicers {
    /// How far each one is scrolled, in points, by its name.
    scrolls: HashMap<String, f64>,
    /// The one where every click adds to the choice or takes away from it.
    several: Option<String>,
    /// The item that was chosen last, where a click with Shift starts.
    last: Option<(String, usize)>,
    /// The tiles of a timeline that the pointer is dragged over: which timeline, from, and to.
    held: Option<(usize, usize, usize)>,
}

/// What a click on a button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// Chooses only this one.
    Only,
    /// Adds it to the others, or takes it away.
    Toggle,
    /// Chooses everything from the last one to this one.
    Through,
}

pub(super) fn slicer_of(drawing: &Drawing) -> Option<&Slicer> {
    match &drawing.kind {
        DrawingKind::Slicer(slicer) => Some(slicer),
        _ => None,
    }
}

impl SheetView {
    pub(super) fn slicer(&self, index: usize) -> Option<&Slicer> {
        slicer_of(self.sheet().drawings.get(index)?)
    }

    pub(super) fn picked_slicer(&self) -> Option<&Slicer> {
        self.slicer(self.picked.as_ref()?.index)
    }

    /// Whether something can be chosen in it.
    fn can_slice(&self, slicer: &Slicer) -> bool {
        self.can_edit && slicer.obstacle.is_none()
    }

    fn takes_several(&self, slicer: &Slicer) -> bool {
        self.slicers.several.as_ref() == Some(&slicer.name)
    }
}

/// The items to choose after a click on one of them. None when nothing changes, and an empty list
/// when everything is shown again.
fn after_click(chosen: &[bool], last: Option<usize>, at: usize, how: How) -> Option<Vec<usize>> {
    let count = chosen.iter().filter(|c| **c).count();
    let mut now = match how {
        How::Only if count == 1 && chosen[at] => return None,
        How::Only => vec![false; chosen.len()],
        How::Toggle => chosen.to_vec(),
        How::Through => vec![false; chosen.len()],
    };
    match how {
        How::Only => now[at] = true,
        How::Toggle => now[at] = !now[at],
        How::Through => {
            let from = last.filter(|l| *l < chosen.len()).unwrap_or(at);
            now[from.min(at)..=from.max(at)].fill(true);
        }
    }
    let items = now.iter().enumerate().filter(|(_, on)| **on);
    let items: Vec<usize> = items.map(|(at, _)| at).collect();
    Some(if items.len() == chosen.len() {
        Vec::new()
    } else {
        items
    })
}

fn choose(s: &mut AppState, index: usize, at: usize, how: How) {
    let Some(v) = view_mut(s) else { return };
    let Some(slicer) = v.slicer(index).filter(|own| v.can_slice(own)).cloned() else {
        return;
    };
    let Face::Buttons(own) = &slicer.face else {
        return;
    };
    if at >= own.items.len() {
        return;
    }
    let how = if how == How::Only && v.takes_several(&slicer) {
        How::Toggle
    } else {
        how
    };
    let last = v.slicers.last.as_ref().filter(|l| l.0 == slicer.name);
    let last = last.map(|l| l.1);
    if how != How::Through {
        v.slicers.last = Some((slicer.name.clone(), at));
    }
    let chosen: Vec<bool> = own.items.iter().map(|i| i.chosen).collect();
    let Some(items) = after_click(&chosen, last, at, how) else {
        return;
    };
    let names: Vec<&str> = items.iter().map(|at| &*own.items[*at].text).collect();
    let wish = if names.is_empty() {
        json!({"clear": true})
    } else {
        json!({"select": names})
    };
    slice(s, &slicer.name, wish);
}

/// Chooses the days from one tile of a timeline to another.
fn choose_days(s: &mut AppState, index: usize, from: usize, to: usize) {
    let Some(v) = view(s) else { return };
    let Some(slicer) = v.slicer(index).filter(|own| v.can_slice(own)) else {
        return;
    };
    let Face::Timeline(own) = &slicer.face else {
        return;
    };
    let periods = own.periods();
    let ends = (periods.get(from.min(to)), periods.get(from.max(to)));
    let (Some(first), Some(last)) = ends else {
        return;
    };
    if own.chosen == Some((first.first, last.last)) {
        return;
    }
    let day = |day: f64| date_text(day, own.date1904).text();
    let (name, wish) = (
        slicer.name.clone(),
        json!({"from": day(first.first), "to": day(last.last)}),
    );
    slice(s, &name, wish);
}

fn clear(s: &mut AppState, index: usize) {
    let slicer = view(s).and_then(|v| v.slicer(index));
    if let Some(name) = slicer.map(|own| own.name.clone()) {
        slice(s, &name, json!({"clear": true}));
    }
}

fn slice(s: &mut AppState, name: &str, wish: Value) {
    act(s, "slice", name, wish);
}

/// Changes the settings of a slicer.
fn set(s: &mut AppState, name: &str, wish: Value) {
    act(s, "change_slicer", name, wish);
}

fn act(s: &mut AppState, op: &str, name: &str, wish: Value) {
    if !commit(s) {
        return;
    }
    let mut op = json!({"op": op, "slicer": name});
    if let (Some(op), Value::Object(wish)) = (op.as_object_mut(), wish) {
        op.extend(wish);
    }
    change(s, Change::edit(vec![op]));
}

/// Adds a slicer or timeline, which is chosen then so that it can be moved at once.
pub(super) fn add(s: &mut AppState, wish: Value) {
    if !commit(s) {
        return;
    }
    let mut op = json!({"op": "add_slicer"});
    if let (Some(op), Value::Object(wish)) = (op.as_object_mut(), wish) {
        op.extend(wish);
    }
    let insert = Change {
        picks_new: true,
        ..Change::edit(vec![op])
    };
    change(s, insert);
}

fn toggle_several(s: &mut AppState, index: usize) {
    let Some(v) = view_mut(s) else { return };
    let Some(slicer) = v.slicer(index) else {
        return;
    };
    let (name, is_on) = (slicer.name.clone(), v.takes_several(slicer));
    v.slicers.several = (!is_on).then_some(name);
}

fn open(s: &mut AppState, index: usize, choice: Choice) {
    if commit(s)
        && let Some(v) = view_mut(s)
    {
        v.menu = Some(Menu::Slicer(index, choice));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_choose_one_or_several() {
        let all = [true; 4];
        let one = [false, true, false, false];
        assert_eq!(after_click(&all, None, 2, How::Only), Some(vec![2]));
        assert_eq!(after_click(&one, None, 1, How::Only), None);
        assert_eq!(after_click(&one, None, 3, How::Toggle), Some(vec![1, 3]));
        assert_eq!(after_click(&all, None, 0, How::Toggle), Some(vec![1, 2, 3]));
        // Without any, everything is shown again.
        assert_eq!(after_click(&one, None, 1, How::Toggle), Some(vec![]));
        assert_eq!(
            after_click(&one, Some(1), 3, How::Through),
            Some(vec![1, 2, 3])
        );
        assert_eq!(after_click(&one, Some(3), 0, How::Through), Some(vec![]));
        assert_eq!(after_click(&one, Some(9), 0, How::Through), Some(vec![0]));
    }
}
