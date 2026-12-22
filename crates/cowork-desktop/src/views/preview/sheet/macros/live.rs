//! Macros that are on: a person said yes to them for the open workbook, so that its code runs when
//! something happens. That ends with the workbook, and is never remembered.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use cowork_office::sheets::model::Area;
use cowork_office::sheets::vba::{Action, ChartEvent, Event, Key, What, is_heard};
use rune::{KeyEvent, Tx};
use serde_json::Value;

use super::engine::Engine;
use super::forms::Forms;
use super::run::{Due, Kind, Run, Then, go_on};
use super::{Macros, Shown, close};
use crate::state::AppState;
use crate::views::preview::sheet::drawings::has_picked_chart;
use crate::views::preview::sheet::{Change, Menu, SheetView, older, view, view_mut};

const CHANGED: &str =
    "The macros in this file changed, so they were turned off. You can turn them on again.";

/// A sheet by its name, and what is chosen on it.
pub(super) type Place = (String, Area);

/// The macros of the open workbook while they are in use.
#[derive(Default)]
pub(in crate::views::preview::sheet) struct Live {
    pub engine: Option<Engine>,
    /// Whether a person turned macros on.
    pub is_on: bool,
    /// The code that runs.
    pub(super) code: Option<Arc<Macros>>,
    /// The events that the code listens to.
    heard: HashSet<String>,
    pub run: Option<Run>,
    pub(super) next: VecDeque<Due>,
    /// What macros know to be chosen. Nothing when they do not have to hear about it.
    pub(super) known: Option<Place>,
    /// The chart that is in use, by its name and its place among those with that name.
    chart: Option<(usize, String)>,
    pub(super) keys: Vec<Key>,
    /// When a macro wants to start by itself.
    pub(super) timer: Option<Instant>,
    pub(in crate::views::preview::sheet) forms: Forms,
    /// What code for events printed.
    pub output: Vec<String>,
    /// What a person was told about code for events.
    pub(super) told: HashSet<String>,
    /// Whether the dialog says that something runs.
    pub(super) shows_run: bool,
    /// Whether the code was asked about closing, and has nothing against it.
    pub(super) is_leaving: bool,
}

impl Live {
    pub(super) fn has_edit(&self) -> bool {
        self.next.iter().any(|due| due.kind == Kind::Edit)
    }

    fn hears(&self, event: &str) -> bool {
        self.is_on && is_heard(&self.heard, event)
    }

    fn add(&mut self, event: Event, kind: Kind, then: Option<Then>) {
        self.next.push_back(Due {
            what: What::Event(event),
            kind,
            then,
        });
    }

    pub(super) fn keep_output(&mut self, lines: &[String], most: usize) {
        self.output.extend_from_slice(lines);
        let extra = self.output.len().saturating_sub(most);
        self.output.drain(..extra);
    }
}

pub(super) fn form_due(action: Action) -> Due {
    Due {
        what: What::Form(action),
        kind: Kind::Other("a form"),
        then: None,
    }
}

impl SheetView {
    /// The shown sheet and the chosen cells.
    pub(super) fn place(&self) -> Place {
        (self.sheet().name.clone(), self.area())
    }

    /// Ends all macros of the workbook, with their forms.
    pub(in crate::views::preview::sheet) fn turn_off_macros(&mut self) {
        self.live = Live::default();
        self.revision += 1;
    }

    /// Takes over the macros that are in use, after someone else changed the file. They only stay
    /// when their code is still the one that the person said yes to.
    pub(in crate::views::preview::sheet) fn keep_macros(&mut self, live: &mut Live) {
        if !live.is_on && live.forms.is_empty() {
            return;
        }
        if self.has_code_of(live) {
            self.live = std::mem::take(live);
            self.live.known = None;
        } else {
            self.error = Some(CHANGED.into());
        }
    }

    /// Ends the macros that are in use when their code was changed here. A yes was only for the
    /// code from before.
    pub(super) fn end_old_macros(&mut self) {
        let live = &self.live;
        if (live.engine.is_none() && !live.is_on) || self.has_code_of(live) {
            return;
        }
        let is_seen = live.is_on || !live.forms.is_empty();
        self.turn_off_macros();
        if is_seen {
            self.error = Some(CHANGED.into());
        }
    }

    fn has_code_of(&self, live: &Live) -> bool {
        match (&self.macros, &live.code) {
            (Some(own), Some(old)) => own.is_same(old),
            _ => false,
        }
    }

    /// Tells the macros about an edit that a person made.
    pub(in crate::views::preview::sheet) fn tell_edit(&mut self, ops: &[Value]) {
        let live = &mut self.live;
        let is_heard = ["change", "calculate", "newsheet"]
            .iter()
            .any(|e| live.hears(e));
        live.is_leaving = false;
        if is_heard {
            live.add(Event::Edited(ops.to_vec()), Kind::Edit, None);
        }
    }

    /// What the person chose is not news for the macros, such as after undo.
    pub(in crate::views::preview::sheet) fn forget_place(&mut self) {
        self.live.known = None;
    }

    /// Tells the macros about other chosen cells and another shown sheet.
    fn tell_place(&mut self) {
        if !self.live.is_on
            || self.drag.is_some()
            || self.is_changing()
            || self.live.has_edit()
            || self.sheet().name.is_empty()
        {
            return;
        }
        let place = self.place();
        let old = self.live.known.replace(place.clone());
        let Some(old) = old.filter(|old| *old != place) else {
            return;
        };
        let live = &mut self.live;
        live.is_leaving = false;
        if old.0 != place.0 {
            if live.hears("activate") || live.hears("deactivate") {
                let event = Event::Activated { from: old.0 };
                live.add(event, Kind::Choice("another sheet"), None);
            }
            return;
        }
        // The task says what is chosen when it starts, so one is enough.
        let is_due = |due: &Due| matches!(due.what, What::Event(Event::Selected));
        if live.hears("selectionchange") && !live.next.iter().any(is_due) {
            live.add(Event::Selected, Kind::Choice("chosen cells"), None);
        }
    }

    /// The chosen chart, as macros find it: by its name, and its place among those with it.
    fn chart(&self) -> Option<(usize, String)> {
        let at = self.picked.as_ref()?.index;
        let drawings = &self.sheet().drawings;
        let name = &drawings.get(at).filter(|_| has_picked_chart(self))?.name;
        let nth = drawings[..at].iter().filter(|d| d.name == *name).count();
        Some((nth, name.clone()))
    }

    /// Tells the macros what a person did with the chosen chart.
    pub(in crate::views::preview::sheet) fn tell_chart_use(&mut self, what: ChartEvent) {
        let name = match what {
            ChartEvent::BeforeDoubleClick => "beforedoubleclick",
            _ => "resize",
        };
        if let Some((nth, name)) = self.chart().filter(|_| self.live.hears(name)) {
            self.live.add(
                Event::Chart { name, nth, what },
                Kind::Other("a chart"),
                None,
            );
        }
    }

    /// Tells the macros which chart is in use.
    fn tell_chart(&mut self) {
        if !self.live.is_on || self.is_changing() {
            return;
        }
        let picked = self.chart();
        if picked == self.live.chart {
            return;
        }
        let old = std::mem::replace(&mut self.live.chart, picked.clone());
        for (chart, what, name) in [
            (old, ChartEvent::Deactivate, "deactivate"),
            (picked, ChartEvent::Activate, "activate"),
        ] {
            if let Some((nth, name)) = chart.filter(|_| self.live.hears(name)) {
                let event = Event::Chart { name, nth, what };
                self.live.add(event, Kind::Choice("a chart"), None);
            }
        }
    }

    /// Lets code answer before a click does something. False when no code listens, so that the
    /// click can do it at once.
    fn asks_first(
        &mut self,
        event: &str,
        happened: Event,
        words: &'static str,
        then: Then,
    ) -> bool {
        let is_heard = self.live.hears(event);
        if is_heard {
            self.live.add(happened, Kind::Other(words), Some(then));
        }
        is_heard
    }

    /// Whether code of the workbook decides what a double click on the cell in use does.
    pub(in crate::views::preview::sheet) fn asks_before_typing(&mut self) -> bool {
        let (row, col) = self.cursor;
        let event = Event::BeforeDoubleClick { row, col };
        self.asks_first("beforedoubleclick", event, "a double click", Then::Type)
    }

    /// Whether code of the workbook decides whether a menu opens.
    pub(in crate::views::preview::sheet) fn asks_before_menu(&mut self, menu: &Menu) -> bool {
        let then = Then::Show(menu.clone());
        let event = match menu {
            Menu::Drawing { .. } => {
                let Some((nth, name)) = self.chart() else {
                    return false;
                };
                let what = ChartEvent::BeforeRightClick;
                Event::Chart { name, nth, what }
            }
            _ => Event::BeforeRightClick,
        };
        self.asks_first("beforerightclick", event, "a right click", then)
    }

    /// Tells the macros that the link of a cell was followed.
    pub(in crate::views::preview::sheet) fn tell_link(&mut self, (row, col): (u32, u32)) {
        if self.live.hears("followhyperlink") {
            let event = Event::FollowHyperlink { row, col };
            self.live.add(event, Kind::Other("a followed link"), None);
        }
    }

    /// Runs what listens to a sheet that is about to be deleted. False when nothing does.
    pub(in crate::views::preview::sheet) fn asks_before_delete(
        &mut self,
        sheet: &str,
        ops: Vec<Value>,
    ) -> bool {
        let event = Event::BeforeDelete {
            sheet: sheet.to_owned(),
        };
        let then = Then::Make(Box::new(Change::edit(ops)));
        self.asks_first("beforedelete", event, "a deleted sheet", then)
    }

    /// Runs what listens to saving, which a person asked for.
    pub(in crate::views::preview::sheet) fn tell_save(&mut self) {
        if self.live.hears("beforesave") {
            let kind = Kind::Other("saving the workbook");
            self.live.add(Event::BeforeSave, kind, None);
        }
        // An older file is saved later, when it is known where to.
        if self.old.is_none() {
            self.tell_saved();
        }
    }

    pub(in crate::views::preview::sheet) fn tell_saved(&mut self) {
        if self.live.hears("aftersave") {
            self.live.add(Event::AfterSave, Kind::Saved, None);
        }
    }

    /// Whether code still has to be asked about closing the workbook. It is asked then.
    pub(in crate::views::preview::sheet) fn asks_before_closing(&mut self) -> bool {
        let live = &mut self.live;
        let is_heard = live.hears("beforeclose") || live.hears("deactivate");
        if !(is_heard || live.is_on && live.heard.contains("auto_close")) || live.is_leaving {
            return false;
        }
        if !live
            .next
            .iter()
            .any(|due| matches!(due.then, Some(Then::Leave)))
        {
            let kind = Kind::Other("closing the workbook");
            live.add(Event::BeforeClose, kind, Some(Then::Leave));
        }
        true
    }

    /// Takes back what code said no to.
    pub(super) fn canceled(&mut self, then: Option<&Then>) {
        if matches!(then, Some(Then::Leave)) {
            self.next = None;
            older::take_back(self);
            self.error = Some(
                "A macro in this workbook wants it to stay open. To close it anyway, turn macros off first."
                    .into(),
            );
        }
    }
}

/// Turns the macros of the open workbook on. The person said yes to that.
pub(super) fn turn_on(s: &mut AppState, tx: &mut Tx) {
    if let Some(v) = view_mut(s)
        && let Some(macros) = v.macros.clone()
    {
        v.turn_off_macros();
        v.live.is_on = true;
        v.live.heard.clone_from(&macros.heard);
        v.live.code = Some(macros);
        v.live.known = Some(v.place());
        let kind = Kind::Other("opening the workbook");
        v.live.add(Event::Open, kind, None);
    }
    close(s, tx);
    go_on(s);
}

pub(super) fn turn_off(s: &mut AppState, tx: &mut Tx) {
    if let Some(v) = view_mut(s) {
        v.turn_off_macros();
    }
    close(s, tx);
}

/// Looks for what happened that code listens to. True when something new is shown.
pub(super) fn notice(s: &mut AppState, tx: &mut Tx) -> bool {
    // Looking does not change what is shown, so this is not `view_mut`.
    let Some(v) = s.preview_ui.sheet.as_deref_mut().filter(|v| v.live.is_on) else {
        return false;
    };
    if !matches!(v.shown_macros, Some(Shown::Report(_))) {
        v.tell_place();
        v.tell_chart();
        if let Some(at) = v.live.timer {
            let now = Instant::now();
            if at > now {
                tx.wake_after(at - now);
            } else {
                v.live.timer = None;
                v.live.next.push_back(Due {
                    what: What::Timer,
                    kind: Kind::Other("a planned time"),
                    then: None,
                });
            }
        }
    }
    false
}

/// The key as Application.OnKey names it.
fn key_of(ev: &KeyEvent) -> Option<Key> {
    let name = match &ev.key {
        rune::Key::Text(text) => text.to_lowercase(),
        rune::Key::Command(letter) => letter.to_lowercase().collect(),
        rune::Key::Enter => "ENTER".into(),
        rune::Key::Backspace => "BACKSPACE".into(),
        rune::Key::Delete => "DELETE".into(),
        rune::Key::Left => "LEFT".into(),
        rune::Key::Right => "RIGHT".into(),
        rune::Key::Up => "UP".into(),
        rune::Key::Down => "DOWN".into(),
        rune::Key::Home => "HOME".into(),
        rune::Key::End => "END".into(),
        rune::Key::PageUp => "PGUP".into(),
        rune::Key::PageDown => "PGDN".into(),
        rune::Key::Insert => "INSERT".into(),
        rune::Key::Escape => "ESC".into(),
        rune::Key::Tab => "TAB".into(),
        rune::Key::Function(number) => format!("F{number}"),
        _ => return None,
    };
    let is_sign = name.chars().count() == 1 && !name.chars().all(char::is_alphanumeric);
    Some(Key {
        control: ev.mods.cmd || ev.mods.ctrl,
        // The name of a sign says already how it is typed.
        shift: ev.mods.shift && !is_sign,
        alt: ev.mods.alt,
        name,
    })
}

/// Runs the macro that took over a key. False when none did.
pub(in crate::views::preview::sheet) fn take_key(s: &mut AppState, ev: &KeyEvent) -> bool {
    let is_taken = |v: &SheetView| {
        let key = key_of(ev)?;
        (v.is_ready() && v.live.keys.contains(&key)).then_some(key)
    };
    let Some(key) = view(s).and_then(is_taken) else {
        return false;
    };
    if let Some(v) = view_mut(s) {
        v.live.next.push_back(Due {
            what: What::Key(key),
            kind: Kind::Other("a key"),
            then: None,
        });
    }
    go_on(s);
    true
}
