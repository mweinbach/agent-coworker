//! Changes the code of the macros. What is typed stays here until it is saved, and saving is one
//! change to the open file like any other.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::mpsc::Receiver;

use cowork_office::sheets::edit::CHANGE_MACROS;
use cowork_office::sheets::vba::{self, ModuleKind};
use rune::{TextEdit, Tx};
use serde_json::{Value, json};

use super::{Macros, Shown, close, confirm, dialogs, show};
use crate::state::AppState;
use crate::views::preview::sheet::{Change, SheetView, change, view, view_mut, work};

/// Longer code is checked in the background.
const MAX_QUICK_CHECK: usize = 64 * 1024;
/// More matches than this are not looked for.
const MAX_MATCHES: usize = 1000;
pub(super) const FIND: &str = "macro-find";
pub(super) const NAME: &str = "macro-name";
/// The match that is chosen.
pub(super) const MATCH: &str = "macro-match";
/// What a new module starts with.
const EMPTY_MACRO: &str = "Sub Macro1()\n    \nEnd Sub\n";

/// What happens once the code is saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Then {
    Close,
    List,
    Run(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Naming {
    Module,
    Class,
    Rename,
}

/// What the person has to answer first.
pub(super) enum Ask {
    /// Whether to save before going on.
    Leave(Then),
    Delete,
    Name(Naming, Box<TextEdit>),
}

#[derive(Default)]
pub(super) struct FindCode {
    pub query: TextEdit,
    pub found: Vec<Range<usize>>,
}

/// A mistake in the code, with the line counted from zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Problem {
    pub line: usize,
    pub text: String,
}

/// The module to show after a change, and whether it is the current one with another name.
struct Next {
    name: String,
    is_renamed: bool,
}

/// The code that is being read or changed.
#[derive(Default)]
pub(in crate::views::preview::sheet) struct Coder {
    /// The module that is shown.
    pub module: String,
    /// The text of each module that was shown, with its caret and its undo steps.
    texts: HashMap<String, TextEdit>,
    /// What was sent to be saved.
    sent: HashMap<String, String>,
    next: Option<Next>,
    pub(super) then: Option<Then>,
    pub(super) asks: Option<Ask>,
    pub(super) find: Option<FindCode>,
    pub(super) problem: Option<Problem>,
    check: Option<Receiver<Option<Problem>>>,
    /// Whether the text changed after the check started.
    is_check_old: bool,
    /// Whether the person agreed that the signature goes.
    pub(super) may_unsign: bool,
    /// Whether the editor still has to get the keyboard.
    pub(super) needs_focus: bool,
}

impl Coder {
    /// The code of one module, with the caret at a line that is counted from one.
    pub fn at(macros: &Macros, module: &str, line: Option<usize>) -> Self {
        let mut coder = Self::default();
        coder.open(macros, module);
        coder.go_to_line(line.unwrap_or(1).saturating_sub(1));
        coder
    }

    pub fn text(&self) -> Option<&TextEdit> {
        self.texts.get(&self.module)
    }

    fn text_mut(&mut self) -> Option<&mut TextEdit> {
        self.texts.get_mut(&self.module)
    }

    fn open(&mut self, macros: &Macros, name: &str) {
        let Some(module) = macros.module(name) else {
            return;
        };
        self.module.clone_from(&module.name);
        self.texts.entry(module.name.clone()).or_insert_with(|| {
            let mut text = TextEdit::new(&module.source);
            text.set_caret(0);
            text
        });
        self.look_for_matches();
    }

    /// Puts the caret in front of the first word of a line.
    pub(super) fn go_to_line(&mut self, line: usize) {
        if let Some(text) = self.text_mut() {
            let range = text.line_range(line);
            let words = text.text.get(range.clone()).unwrap_or_default();
            let indent = words.len() - words.trim_start_matches([' ', '\t']).len();
            text.set_caret(range.start + indent);
        }
    }

    pub(super) fn is_changed(&self, macros: &Macros, name: &str) -> bool {
        let now = self.texts.get(name).map(|t| &t.text);
        now.is_some_and(|now| macros.module(name).is_none_or(|m| m.source != *now))
    }

    pub fn has_changes(&self, macros: &Macros) -> bool {
        self.texts.keys().any(|name| self.is_changed(macros, name))
    }

    /// Takes over what the file has now. Text that is not saved stays.
    pub fn settle(&mut self, old: &Macros, new: &Macros) {
        let next = self.next.take().filter(|n| new.module(&n.name).is_some());
        let sent = std::mem::take(&mut self.sent);
        for (name, mut text) in std::mem::take(&mut self.texts) {
            let was = old.module(&name).map(|m| &m.source);
            let is_saved = was == Some(&text.text) || sent.get(&name) == Some(&text.text);
            let name = match &next {
                Some(next) if next.is_renamed && name == self.module => next.name.clone(),
                _ => name,
            };
            let Some(module) = new.module(&name) else {
                continue;
            };
            if is_saved && text.text != module.source {
                let caret = text.focus;
                text.replace_text(module.source.clone());
                text.set_caret(caret.min(module.source.len()));
            }
            self.texts.insert(name, text);
        }
        let shown = next.map_or_else(|| self.module.clone(), |next| next.name);
        let first = new.first().map(|m| m.name.clone());
        let shown = new.module(&shown).map(|m| m.name.clone()).or(first);
        self.module.clear();
        if let Some(shown) = shown {
            self.open(new, &shown);
        }
        if old.modules.is_empty() {
            // The first macro is ready to be written.
            self.go_to_line(1);
        }
    }

    fn look_for_matches(&mut self) {
        let Some(find) = &mut self.find else { return };
        let Some(text) = self.texts.get(&self.module) else {
            find.found.clear();
            return;
        };
        // Lower case of these letters has the same length, so the places stay right.
        let query = find.query.text.to_ascii_lowercase();
        find.found = if query.is_empty() {
            Vec::new()
        } else {
            let code = text.text.to_ascii_lowercase();
            let found = code.match_indices(&query);
            found
                .take(MAX_MATCHES)
                .map(|(at, m)| at..at + m.len())
                .collect()
        };
    }

    /// The number of the match that is chosen.
    pub(super) fn chosen_match(&self) -> Option<usize> {
        let (start, end) = self.text()?.range();
        let found = &self.find.as_ref()?.found;
        found.iter().position(|m| *m == (start..end))
    }

    /// The Sub that the caret is in, when it can be started.
    pub(super) fn macro_at_caret(&self) -> Option<&str> {
        let text = self.text()?;
        macro_at(&text.text, text.focus)
    }
}

impl Coder {
    /// What a scene shows of the editor.
    pub(super) fn pose(&mut self, pose: &str) {
        if let Some(text) = self.text_mut() {
            text.focused = true;
            if matches!(pose, "macro-problem" | "macro-leave") {
                let code = text.text.replacen("Next at", "Next at, then", 1);
                text.replace_text(code);
                text.set_caret(0);
            }
        }
        match pose {
            "macro-find" => {
                self.find = Some(FindCode {
                    query: TextEdit::new("cells("),
                    ..FindCode::default()
                });
                self.look_for_matches();
                choose_match(self, <[_]>::first);
            }
            "macro-leave" => self.asks = Some(Ask::Leave(Then::Close)),
            "macro-name" => {
                self.asks = Some(Ask::Name(
                    Naming::Module,
                    Box::new(TextEdit::new("Module2")),
                ));
            }
            _ => {}
        }
    }
}

/// The macro around a place in the code. One with parameters cannot be started.
fn macro_at(code: &str, at: usize) -> Option<&str> {
    let end = code.get(at..)?.find('\n').map_or(code.len(), |n| at + n);
    for (index, line) in code[..end].rsplit('\n').enumerate() {
        let mut words = line.split_whitespace();
        let mut word = words.next().unwrap_or_default();
        while ["public", "static", "friend"].contains(&&*word.to_ascii_lowercase()) {
            word = words.next().unwrap_or_default();
        }
        match &*word.to_ascii_lowercase() {
            "sub" => {
                let (_, rest) = line.split_once(word)?;
                let (name, rest) = rest.split_once('(').unwrap_or((rest, ")"));
                let has_none = rest
                    .split_once(')')
                    .is_some_and(|(p, _)| p.trim().is_empty());
                return Some(name.trim()).filter(|n| has_none && !n.is_empty());
            }
            "private" | "function" | "property" => {
                let is_variable = !["sub", "function", "property"].iter().any(|kind| {
                    line.to_ascii_lowercase()
                        .split_whitespace()
                        .any(|w| w == *kind)
                });
                if !is_variable {
                    return None;
                }
            }
            "end" if index > 0 => {
                let kind = words.next().unwrap_or_default().to_ascii_lowercase();
                if ["sub", "function", "property"].contains(&&*kind) {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn find_problem(kind: ModuleKind, code: &str, constants: &str) -> Option<Problem> {
    let (line, text) = vba::check_code(kind, code, constants)?;
    Some(Problem {
        line: (line as usize).saturating_sub(1),
        text,
    })
}

/// The code that is shown, also while a question about running it is in front of it.
pub(super) fn coder_of(shown: &mut Option<Shown>) -> Option<&mut Coder> {
    match shown {
        Some(
            Shown::Code(coder)
            | Shown::Confirm {
                back: Some(coder), ..
            },
        ) => Some(coder),
        _ => None,
    }
}

/// The open code, without a note that what is shown changed.
pub(super) fn coder_mut(s: &mut AppState) -> Option<&mut Coder> {
    coder_of(&mut s.preview_ui.sheet.as_deref_mut()?.shown_macros)
}

impl SheetView {
    pub(super) fn coder(&self) -> Option<&Coder> {
        match &self.shown_macros {
            Some(
                Shown::Code(coder)
                | Shown::Confirm {
                    back: Some(coder), ..
                },
            ) => Some(coder),
            _ => None,
        }
    }

    /// Whether code was typed that is not in the open copy yet.
    pub(in crate::views::preview::sheet) fn has_new_code(&self) -> bool {
        let macros = self.macros();
        self.coder().is_some_and(|c| c.has_changes(&macros))
    }

    /// Whether the code that is shown can be typed into.
    pub(super) fn can_change_code(&self) -> bool {
        self.can_edit
            && self.can_hold_macros()
            && self
                .coder()
                .is_some_and(|c| c.may_unsign || !self.macros().is_signed)
    }

    /// Shows the macros that the file has after a change.
    pub(in crate::views::preview::sheet) fn take_macros(
        &mut self,
        new: Option<std::sync::Arc<Macros>>,
    ) {
        let old = self.macros();
        self.macros = new;
        let new = self.macros();
        if std::sync::Arc::ptr_eq(&old, &new) {
            return;
        }
        if let Some(coder) = coder_of(&mut self.shown_macros) {
            coder.settle(&old, &new);
        }
        self.end_old_macros();
        self.check_code();
    }

    /// Looks for a mistake in the code that is shown.
    pub(super) fn check_code(&mut self) {
        let macros = self.macros();
        let wake = self.wake.clone();
        let Some(coder) = coder_of(&mut self.shown_macros) else {
            return;
        };
        let (Some(text), Some(module)) = (coder.text(), macros.module(&coder.module)) else {
            coder.problem = None;
            return;
        };
        let kind = module.kind;
        let Some(wake) = wake.filter(|_| text.text.len() > MAX_QUICK_CHECK) else {
            coder.problem = find_problem(kind, &text.text, &macros.constants);
            coder.check = None;
            return;
        };
        if coder.check.is_some() {
            coder.is_check_old = true;
            return;
        }
        let code = text.text.clone();
        coder.check = Some(work::spawn(wake, move || {
            find_problem(kind, &code, &macros.constants)
        }));
        coder.is_check_old = false;
    }

    /// Takes the result of a check in the background.
    fn take_check(&mut self) -> bool {
        let Some(coder) = coder_of(&mut self.shown_macros) else {
            return false;
        };
        let Some(problem) = coder.check.as_ref().and_then(|c| c.try_recv().ok()) else {
            return false;
        };
        coder.check = None;
        coder.problem = problem;
        if coder.is_check_old {
            self.check_code();
        }
        true
    }
}

/// Shows the code of a module, or asks for its password first.
pub(super) fn show_code(s: &mut AppState, module: &str, line: Option<usize>, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let macros = v.macros();
    if macros.lock.refusal(v.macro_password.as_deref()).is_some() {
        super::unlock::ask(s, module, line, tx);
        return;
    }
    let coder = Coder::at(&macros, module, line);
    show(s, Shown::Code(Box::new(coder)), dialogs::CODE, tx);
    if let Some(v) = view_mut(s) {
        v.check_code();
    }
}

/// Goes to another module. What was typed in this one stays.
pub(super) fn open_module(s: &mut AppState, name: &str, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let macros = v.macros();
    if let Some(coder) = coder_of(&mut v.shown_macros) {
        coder.asks = None;
        coder.open(&macros, name);
    }
    v.check_code();
    tx.focus_when_shown(dialogs::CODE, false);
}

pub(super) fn show_line(s: &mut AppState, line: usize, tx: &mut Tx) {
    if let Some(coder) = coder_mut(s) {
        coder.go_to_line(line);
    }
    tx.focus(dialogs::CODE, false);
}

pub(super) fn typed(s: &mut AppState) {
    let Some(v) = view_mut(s) else { return };
    if let Some(coder) = coder_of(&mut v.shown_macros) {
        coder.look_for_matches();
    }
    v.check_code();
}

pub(super) fn allow_unsigned(s: &mut AppState, tx: &mut Tx) {
    if let Some(coder) = coder_mut(s) {
        coder.may_unsign = true;
    }
    tx.focus(dialogs::CODE, false);
}

/// Saves everything that was typed, together with one more change. False when that is not possible.
fn save_with(s: &mut AppState, more: Option<Value>, next: Option<Next>) -> bool {
    let Some(v) = view_mut(s) else { return false };
    let is_allowed = v.can_change_code() && !v.is_changing();
    let macros = v.macros();
    let password = v.macro_password.clone();
    let Some(coder) = coder_of(&mut v.shown_macros).filter(|_| is_allowed) else {
        return false;
    };
    let removed = (more.as_ref())
        .filter(|m| m["action"] == "remove")
        .and_then(|m| m["module"].as_str());
    let mut names: Vec<&String> = (coder.texts.keys())
        .filter(|name| removed != Some(name) && coder.is_changed(&macros, name))
        .collect();
    names.sort();
    let sent: HashMap<String, String> = names
        .iter()
        .map(|name| ((*name).clone(), coder.texts[*name].text.clone()))
        .collect();
    let sets = names
        .iter()
        .map(|name| json!({"action": "set", "module": name, "code": sent[*name]}));
    let changes: Vec<Value> = sets.chain(more).collect();
    if changes.is_empty() {
        return true;
    }
    coder.sent = sent;
    coder.next = next;
    let mut op = json!({"op": CHANGE_MACROS, "changes": changes});
    if let Some(password) = password {
        op["password"] = json!(password);
    }
    change(s, Change::edit(vec![op]))
}

pub(in crate::views::preview::sheet) fn save(s: &mut AppState) {
    save_with(s, None, None);
}

/// Saves, and goes on once that is done.
pub(super) fn save_and(s: &mut AppState, then: Then, tx: &mut Tx) {
    if let Some(coder) = coder_mut(s) {
        coder.asks = None;
        coder.then = Some(then);
    }
    save_with(s, None, None);
    go_on(s, tx);
}

/// Does what waited for the code to be saved. When it could not be saved, the code stays.
fn go_on(s: &mut AppState, tx: &mut Tx) -> bool {
    let Some(v) = view_mut(s).filter(|v| !v.is_changing()) else {
        return false;
    };
    let is_saved = !v.has_new_code();
    let Some(then) = coder_mut(s).and_then(|c| c.then.take()) else {
        return false;
    };
    if is_saved {
        leave_to(s, then, tx);
    }
    true
}

fn leave_to(s: &mut AppState, then: Then, tx: &mut Tx) {
    match then {
        Then::Close => close(s, tx),
        Then::List => show(s, Shown::List, dialogs::CLOSE, tx),
        Then::Run(name) => confirm(s, &name, tx),
    }
}

/// Leaves the code, after a question when some of it is not saved.
pub(super) fn leave(s: &mut AppState, then: Then, tx: &mut Tx) {
    let is_changed = view(s).is_some_and(SheetView::has_new_code);
    let Some(coder) = coder_mut(s) else { return };
    if coder.asks.take().is_some() {
        // Escape takes back the question first.
        tx.focus_when_shown(dialogs::CODE, false);
    } else if is_changed {
        coder.asks = Some(Ask::Leave(then));
        tx.focus_when_shown("macro-save-first", false);
    } else {
        leave_to(s, then, tx);
    }
}

/// Leaves without saving.
pub(super) fn give_up(s: &mut AppState, then: Then, tx: &mut Tx) {
    if let Some(coder) = coder_mut(s) {
        *coder = Coder::default();
    }
    leave_to(s, then, tx);
}

pub(super) fn stop_asking(s: &mut AppState, tx: &mut Tx) {
    if let Some(coder) = coder_mut(s) {
        coder.asks = None;
    }
    tx.focus_when_shown(dialogs::CODE, false);
}

/// Runs the macro that the caret is in, after saving and after the usual question.
pub(super) fn run(s: &mut AppState, tx: &mut Tx) {
    let name = view(s).and_then(|v| {
        let coder = v
            .coder()
            .filter(|c| c.problem.is_none() && c.asks.is_none())?;
        let name = coder
            .macro_at_caret()
            .filter(|_| v.cannot_run().is_none())?;
        Some(format!("{}.{name}", coder.module))
    });
    if let Some(name) = name {
        save_and(s, Then::Run(name), tx);
    }
}

/// Asks for the name of a new module, or for a new name.
pub(super) fn ask_name(s: &mut AppState, what: Naming, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let macros = v.macros();
    let Some(coder) = coder_of(&mut v.shown_macros) else {
        return;
    };
    let name = match what {
        Naming::Module => macros.free_name("Module"),
        Naming::Class => macros.free_name("Class"),
        Naming::Rename => coder.module.clone(),
    };
    let mut edit = TextEdit::new(&name);
    edit.set_selection(0, name.len());
    coder.asks = Some(Ask::Name(what, Box::new(edit)));
    tx.focus_when_shown(NAME, false);
}

pub(super) fn give_name(s: &mut AppState, tx: &mut Tx) {
    let Some(coder) = coder_mut(s) else { return };
    let Some(Ask::Name(what, edit)) = &coder.asks else {
        return;
    };
    let (what, name) = (*what, edit.text.trim().to_owned());
    if what == Naming::Rename && name == coder.module {
        stop_asking(s, tx);
        return;
    }
    let more = match what {
        Naming::Module => json!({"action": "add", "name": name}),
        Naming::Class => json!({"action": "add", "name": name, "kind": "class"}),
        Naming::Rename => json!({"action": "rename", "module": coder.module, "name": name}),
    };
    let next = Next {
        name,
        is_renamed: what == Naming::Rename,
    };
    // A name that cannot be used stays in its field, with the reason below it.
    if save_with(s, Some(more), Some(next)) {
        stop_asking(s, tx);
    }
}

pub(super) fn ask_delete(s: &mut AppState, tx: &mut Tx) {
    if let Some(coder) = coder_mut(s) {
        coder.asks = Some(Ask::Delete);
        tx.focus_when_shown("macro-keep-module", false);
    }
}

pub(super) fn delete(s: &mut AppState, tx: &mut Tx) {
    let Some(coder) = coder_mut(s) else { return };
    let more = json!({"action": "remove", "module": coder.module});
    save_with(s, Some(more), None);
    stop_asking(s, tx);
}

/// Starts a project in a workbook that can hold macros but has none.
pub(super) fn add_first(s: &mut AppState, tx: &mut Tx) {
    let coder = Coder {
        next: Some(Next {
            name: "Module1".into(),
            is_renamed: false,
        }),
        needs_focus: true,
        ..Coder::default()
    };
    show(s, Shown::Code(Box::new(coder)), dialogs::CODE, tx);
    change(s, Change::edit(vec![first_macro()]));
}

/// The change that adds a macro without any statements.
pub(super) fn first_macro() -> Value {
    let add = json!({"action": "add", "name": "Module1", "code": EMPTY_MACRO});
    json!({"op": CHANGE_MACROS, "changes": [add]})
}

pub(super) fn open_find(s: &mut AppState, tx: &mut Tx) {
    let Some(coder) = coder_mut(s) else { return };
    let chosen = coder.text().and_then(|text| {
        let (start, end) = text.range();
        text.text.get(start..end).map(str::to_owned)
    });
    let find = coder.find.get_or_insert_default();
    // One chosen word is what somebody wants to find.
    if let Some(chosen) = chosen.filter(|c| !c.is_empty() && !c.contains('\n')) {
        find.query = TextEdit::new(&chosen);
    }
    let len = find.query.text.len();
    find.query.set_selection(0, len);
    coder.look_for_matches();
    tx.focus_when_shown(FIND, false);
}

pub(super) fn close_find(s: &mut AppState, tx: &mut Tx) {
    if let Some(coder) = coder_mut(s) {
        coder.find = None;
    }
    tx.focus(dialogs::CODE, false);
}

pub(super) fn typed_query(s: &mut AppState, tx: &mut Tx) {
    let Some(coder) = coder_mut(s) else { return };
    coder.look_for_matches();
    let start = coder.text().map(|t| t.range().0).unwrap_or_default();
    choose_match(coder, |found| {
        found.iter().find(|m| m.start >= start).or(found.first())
    });
    tx.scroll_center(MATCH);
}

/// Goes to the next match, or to the one before.
pub(super) fn step(s: &mut AppState, is_forward: bool, tx: &mut Tx) {
    let Some(coder) = coder_mut(s) else { return };
    let (start, end) = coder.text().map(TextEdit::range).unwrap_or_default();
    choose_match(coder, |found| {
        if is_forward {
            let after = |m: &&Range<usize>| m.start >= end.max(start + 1);
            found.iter().find(after).or(found.first())
        } else {
            let before = |m: &&Range<usize>| m.start < start;
            found.iter().rev().find(before).or(found.last())
        }
    });
    tx.scroll_center(MATCH);
}

fn choose_match(coder: &mut Coder, pick: impl Fn(&[Range<usize>]) -> Option<&Range<usize>>) {
    let found = coder.find.as_ref().and_then(|f| pick(&f.found).cloned());
    if let (Some(found), Some(text)) = (found, coder.text_mut()) {
        text.set_selection(found.start, found.end);
    }
}

/// Goes on with what waited, and takes what was found in the background.
pub(super) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
        return false;
    };
    let is_new = v.take_check();
    if let Some(coder) = coder_mut(s).filter(|c| c.needs_focus && c.text().is_some()) {
        coder.needs_focus = false;
        tx.focus_when_shown(dialogs::CODE, false);
    }
    let waits = coder_mut(s).is_some_and(|c| c.then.is_some());
    is_new | (waits && go_on(s, tx))
}

pub(super) fn text_field(s: &mut AppState) -> Option<&mut TextEdit> {
    coder_mut(s)?.text_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_macro_around_the_caret_is_the_one_that_runs() {
        let code = "Dim x\nPublic Sub First()\n  x = 1\nEnd Sub\n\nPrivate total As Long\nSub Second ( )\n  End\n  Private y\nEnd Sub\nSub Takes(a)\nEnd Sub\nFunction Third()\nEnd Function\nPrivate Sub Own()\nEnd Sub\nPublic Static Sub Last";
        let at = |part: &str| macro_at(code, code.find(part).unwrap());
        assert_eq!(at("Dim x"), None);
        assert_eq!(at("Public Sub"), Some("First"));
        assert_eq!(at("x = 1"), Some("First"));
        assert_eq!(at("End Sub"), Some("First"));
        assert_eq!(at("Private total"), None);
        assert_eq!(at("Second"), Some("Second"));
        assert_eq!(at("Private y"), Some("Second"));
        assert_eq!(at("(a)"), None);
        assert_eq!(at("End Function"), None);
        assert_eq!(at("Own"), None);
        assert_eq!(macro_at(code, code.len()), Some("Last"));
        assert_eq!(macro_at("", 0), None);
    }
}
