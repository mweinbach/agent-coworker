//! The bar that finds text in the sheet and replaces it.

use std::sync::{Arc, mpsc};

use cowork_office::progress::Progress;
use cowork_office::sheets::find::{Found, MAX_FOUND, find};
use cowork_office::sheets::model::Workbook;
use rune::{El, Key, TextEdit, Tx, col, el, row, text};
use rune_kit::{ControlSize, Kit, TextInput, glyphs};
use serde_json::json;

use super::select::{Cell, is_seen};
use super::{Change, INPUT, SheetView, change, commit, view_mut, work};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, FilledField, FilledInput, ToolbarButton, icons as base_icons};
use crate::views::chat::icons as chat_icons;

const QUERY: &str = "sheet-find";
/// Sheets with more cells are searched in the background.
const MAX_QUICK_CELLS: usize = 20_000;

/// Where to go once the matches are known.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Go {
    Nowhere,
    /// To the chosen cell or the first match after it.
    Here,
    /// To the first match after the chosen cell.
    Next,
}

/// What the matches belong to.
struct Subject {
    book: Arc<Workbook>,
    sheet: usize,
    query: String,
}

pub(super) struct Find {
    query: TextEdit,
    with: TextEdit,
    found: Found,
    subject: Option<Subject>,
    search: Option<(mpsc::Receiver<Found>, Arc<Progress>)>,
    go: Go,
}

impl Drop for Find {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Find {
    pub(super) fn new(query: &str) -> Self {
        Self {
            query: TextEdit::new(query),
            with: TextEdit::default(),
            found: Found::default(),
            subject: None,
            search: None,
            go: Go::Nowhere,
        }
    }

    fn stop(&mut self) {
        if let Some((_, progress)) = self.search.take() {
            progress.stop();
        }
    }

    #[cfg(test)]
    pub fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    /// Which match is chosen, and how many there are.
    pub(super) fn count(&self, at: Cell) -> String {
        if self.query.text.is_empty() {
            return String::new();
        }
        if self.search.is_some() {
            return "Searching…".into();
        }
        let count = self.found.cells.len();
        let all = match self.found.is_cut {
            true => format!("more than {MAX_FOUND}"),
            false => count.to_string(),
        };
        match self.found.cells.binary_search(&at) {
            Ok(index) => format!("{} of {all}", index + 1),
            Err(_) if count == 0 => "No matches".into(),
            Err(_) if count == 1 && !self.found.is_cut => "1 match".into(),
            Err(_) => format!("{all} matches"),
        }
    }
}

impl SheetView {
    /// Gives up going to the next match, because the replacement failed.
    pub(super) fn stay_at_match(&mut self) {
        if let Some(find) = &mut self.find {
            find.go = Go::Nowhere;
        }
    }

    /// Searches again when the text, the sheet, or what is in it is new. Returns whether what is
    /// shown changed.
    pub(super) fn look_for_matches(&mut self) -> bool {
        let sheet = self.index();
        let wake = self.wake.clone();
        let Some(find_bar) = &mut self.find else {
            return false;
        };
        let is_known = find_bar.subject.as_ref().is_some_and(|s| {
            Arc::ptr_eq(&s.book, &self.book) && s.sheet == sheet && s.query == find_bar.query.text
        });
        if !is_known {
            find_bar.stop();
            let (book, query) = (self.book.clone(), find_bar.query.text.clone());
            find_bar.subject = Some(Subject {
                book: book.clone(),
                sheet,
                query: query.clone(),
            });
            let is_quick = self.book.sheets[sheet].rows.cell_count() <= MAX_QUICK_CELLS;
            if let Some(wake) = wake.filter(|_| !is_quick && !query.is_empty()) {
                let progress = Arc::new(Progress::default());
                let own = progress.clone();
                let result = work::spawn(wake, move || find(&book, sheet, &query, &own));
                find_bar.search = Some((result, progress));
                self.revision += 1;
                return true;
            }
            let found = find(&book, sheet, &query, &Progress::default());
            self.take_matches(found);
            return true;
        }
        let Some(found) = (find_bar.search.as_ref()).and_then(|s| s.0.try_recv().ok()) else {
            return false;
        };
        find_bar.search = None;
        self.take_matches(found);
        true
    }

    fn take_matches(&mut self, mut found: Found) {
        // Cells in hidden rows and columns cannot be shown.
        let (sheet, metrics) = (self.sheet(), self.canvas.metrics());
        found.cells.retain(|at| is_seen(sheet, metrics, *at));
        self.revision += 1;
        let Some(find) = &mut self.find else { return };
        find.found = found;
        match std::mem::replace(&mut find.go, Go::Nowhere) {
            Go::Nowhere => {}
            Go::Here => self.go_to_match(true, true),
            Go::Next => self.go_to_match(true, false),
        }
    }

    fn go_to_match(&mut self, is_forward: bool, can_stay: bool) {
        let Some(find) = &self.find else { return };
        let (cells, at) = (&find.found.cells, self.cursor);
        let next = if is_forward {
            let after = cells.partition_point(|c| *c < at || (!can_stay && *c == at));
            cells.get(after).or(cells.first())
        } else {
            let before = cells.partition_point(|c| *c < at);
            cells[..before].last().or(cells.last())
        };
        if let Some(to) = next
            .copied()
            .filter(|to| *to != at || self.area().cells() > 1)
        {
            self.choose(to, to);
            self.reveal(to);
        }
    }
}

/// Opens the bar, or goes back to it.
pub(super) fn open(s: &mut AppState, tx: &mut Tx) {
    if !commit(s) {
        return;
    }
    let Some(v) = view_mut(s) else { return };
    if v.raw.is_some() {
        v.show_raw(false);
    }
    if v.find.is_none() {
        v.find = Some(Find::new(""));
    }
    if let Some(find) = &mut v.find {
        find.query.set_selection(0, find.query.text.len());
    }
    v.menu = None;
    v.revision += 1;
    tx.focus_when_shown(QUERY, false);
}

fn close(s: &mut AppState, tx: &mut Tx) {
    if let Some(v) = view_mut(s) {
        v.find = None;
        v.revision += 1;
    }
    tx.focus(INPUT, false);
}

fn step(s: &mut AppState, is_forward: bool) {
    if let Some(v) = view_mut(s) {
        v.go_to_match(is_forward, false);
    }
}

fn typed(s: &mut AppState) {
    if let Some(v) = view_mut(s) {
        if let Some(find) = &mut v.find {
            find.go = Go::Here;
        }
        v.look_for_matches();
    }
}

/// Replaces the text in the chosen match, or in the whole sheet.
fn replace(s: &mut AppState, is_all: bool) {
    let Some(v) = view_mut(s) else { return };
    let at = v.cursor;
    let Some(find) = &mut v.find else { return };
    if !is_all && find.found.cells.binary_search(&at).is_err() {
        v.go_to_match(true, true);
        return;
    }
    let mut op = json!({"op": "replace", "find": find.query.text, "replace": find.with.text});
    if !is_all {
        find.go = Go::Next;
    }
    if is_all {
        op["sheet"] = json!(v.sheet().name);
    } else {
        op["range"] = json!(v.named(cowork_office::sheets::model::Area::cell(at.0, at.1)));
    }
    change(s, Change::edit(vec![op]));
}

fn field(s: &mut AppState, is_query: bool) -> &mut TextEdit {
    let find = s.preview_ui.sheet.as_mut().and_then(|v| v.find.as_mut());
    match find {
        Some(find) if is_query => &mut find.query,
        Some(find) => &mut find.with,
        None => &mut s.preview_ui.retired_field,
    }
}

pub(super) fn button(k: &Kit, t: &ThemeTokens) -> El {
    ToolbarButton::new(&base_icons::SEARCH, "Find")
        .shortcut("cmd+f")
        .on_click_tx(open)
        .build(k, t)
        .key("sheet-find-open")
}

pub(super) fn bar(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let find = v.find.as_ref()?;
    let is_none = find.found.cells.is_empty();
    let input = TextInput::new(&find.query)
        .label("Find")
        .placeholder("Find in this sheet")
        .leading_icon(&base_icons::SEARCH)
        .on_edit(|s: &mut AppState| field(s, true))
        .on_change(|s: &mut AppState, _: &mut Tx| typed(s))
        .on_submit(|s: &mut AppState, _: &mut Tx| step(s, true));
    let arrow = |icon, label, is_forward| {
        ToolbarButton::new(icon, label)
            .disabled(is_none)
            .on_click(move |s: &mut AppState| step(s, is_forward))
            .build(k, t)
    };
    let first = row()
        .w_full()
        .center_y()
        .gap(layout::SPACE_XS)
        .child(
            FilledInput::new(input, &find.query)
                .width(200.0)
                .build(k, t)
                .key(QUERY),
        )
        .child(arrow(&chat_icons::ARROW_UP, "Previous match", false).key("sheet-find-previous"))
        .child(arrow(&chat_icons::ARROW_DOWN, "Next match", true).key("sheet-find-next"))
        .child(
            text(find.count(v.cursor))
                .key("sheet-find-count")
                .role("status")
                .font(t.ui_small)
                .color(t.text_muted)
                .shrink()
                .truncate(),
        )
        .child(el().grow(1.0))
        .child(
            ToolbarButton::new(&glyphs::CLOSE, "Close search")
                .muted(true)
                .on_click_tx(close)
                .build(k, t)
                .key("sheet-find-close"),
        );
    let small = |label: &str| {
        base::secondary_button(label)
            .control_size(ControlSize::Small)
            .disabled(is_none)
    };
    let second = v.can_edit.then(|| {
        row()
            .w_full()
            .center_y()
            .gap(layout::SPACE_XS)
            .child(
                FilledField::new(&find.with)
                    .label("Replace with")
                    .placeholder("Replace with")
                    .width(200.0)
                    .on_edit(|s| field(s, false))
                    .on_submit(|s: &mut AppState, _: &mut Tx| replace(s, false))
                    .build(k, t)
                    .key("sheet-replace-with"),
            )
            .child(
                small("Replace")
                    .on_press(|s: &mut AppState| replace(s, false))
                    .build(k)
                    .key("sheet-replace"),
            )
            .child(
                small("Replace all")
                    .on_press(|s: &mut AppState| replace(s, true))
                    .build(k)
                    .key("sheet-replace-all"),
            )
    });
    let bar = col()
        .key("sheet-find-bar")
        .w_full()
        .shrink()
        .gap(layout::SPACE_XS)
        .px(layout::SPACE_SM)
        .py(layout::SPACE_XS)
        .on_escape(close)
        // The field would take Shift+Enter as Enter.
        .on_key_preview(|s: &mut AppState, ev, _| {
            if ev.key == Key::Enter && ev.mods.shift {
                step(s, false);
            } else if ev.is_command('g') {
                step(s, !ev.mods.shift);
            } else {
                return false;
            }
            true
        })
        .child(first)
        .children(second);
    Some(bar)
}
