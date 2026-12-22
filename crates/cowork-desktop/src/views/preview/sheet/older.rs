//! Workbooks of older formats: .xls, .xlsb, and .ods. The editor works on a converted file. Changes
//! stay in the open copy until saving puts them into a new file next to the old one, which is never
//! written.

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};

use cowork_office::sheets::older::{fit_file_kind, new_path};
use rune::{El, col, row, text};
use rune_kit::{ControlSize, Kit};
use serde_json::{Value, json};

use super::work::{self, give_up, whole};
use super::{PATCH, SheetView, commit, macros, settle_up, view_mut, waker};
use crate::actions::Action;
use crate::state::{AppState, NotificationRecord, NotificationTone};
use crate::theme::ThemeTokens;
use crate::views::base::{danger_button, ghost_button, primary_button, secondary_button};

/// How many names are tried before saving gives up.
const MAX_NAMES: u32 = 100;
/// Long lists of what is left out scroll.
const MAX_WORDS_HEIGHT: f32 = 120.0;

/// What there is to know about an older file that is open.
pub(super) struct Old {
    /// What the new file does not keep.
    left_out: Vec<String>,
    is_explained: bool,
    /// Whether the open copy has changes that are in no file.
    pub(super) is_dirty: bool,
    /// Whether to save once the changes on their way are made.
    is_wanted: bool,
    /// Whether the person has to say what happens to the macros.
    is_asking: bool,
    /// What the person said to that.
    keeps_macros: Option<bool>,
    saving: Option<Saving>,
    /// What waits until the person says what happens to the changes.
    leave: Option<Action>,
}

struct Saving {
    keeps_macros: bool,
    /// Which name is tried.
    number: u32,
    step: Step,
}

enum Step {
    Packing(Receiver<Result<Value, String>>),
    /// The whole new file is on its way to the server.
    Sent {
        id: u64,
        file: Value,
    },
}

impl Old {
    pub(super) fn new(left_out: Vec<String>) -> Self {
        Self {
            left_out,
            is_explained: false,
            is_dirty: false,
            is_wanted: false,
            is_asking: false,
            keeps_macros: None,
            saving: None,
            leave: None,
        }
    }

    pub(super) fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Takes over what the person knows already, when someone else changed the file.
    pub(super) fn stay_explained(&mut self, before: &Self) {
        self.is_explained = before.is_explained && before.left_out == self.left_out;
    }

    /// Gives up saving, because a change could not be made or the person wants to go on.
    pub(super) fn stop(&mut self) {
        self.is_wanted = false;
        self.is_asking = false;
        self.keeps_macros = None;
    }
}

fn old(s: &mut AppState) -> Option<&mut Old> {
    view_mut(s)?.old.as_deref_mut()
}

fn name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Saves the open copy as a new file. Other files save each change by themselves, so there only
/// the macros hear about it.
pub(super) fn save(s: &mut AppState) {
    if !commit(s) {
        return;
    }
    if old(s).is_some() {
        macros::save_code(s);
    }
    let Some(v) = view_mut(s) else { return };
    if let Some(old) = &mut v.old {
        if old.is_saving() || old.is_asking || old.is_wanted {
            return;
        }
        old.is_wanted = true;
    }
    v.tell_save();
    macros::go_on(s);
    go(s);
}

/// Goes on with saving as far as possible.
fn go(s: &mut AppState) -> bool {
    let (home, wake) = (work::home(s), waker(s));
    let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
        return false;
    };
    if v.is_changing() || v.runs_macro() {
        return false;
    }
    let Some(old) = v.old.as_deref_mut().filter(|old| old.is_wanted) else {
        return false;
    };
    v.revision += 1;
    old.is_wanted = false;
    if v.macros.is_some() && old.keeps_macros.is_none() {
        old.is_asking = true;
        return true;
    }
    v.error = None;
    let keeps_macros = old.keeps_macros.take().unwrap_or_default();
    let (bytes, name) = (v.file.bytes().clone(), new_path(&v.path, 1, keeps_macros));
    let pack = move || pack(&bytes, &name, &home);
    let file = match wake {
        Some(wake) => work::spawn(wake, pack),
        None => {
            let (sender, file) = std::sync::mpsc::channel();
            // The receiver is right here, so this cannot fail.
            let _ = sender.send(pack());
            file
        }
    };
    old.saving = Some(Saving {
        keeps_macros,
        number: 1,
        step: Step::Packing(file),
    });
    poll(s);
    true
}

fn pack(bytes: &[u8], name: &str, home: &Path) -> Result<Value, String> {
    whole(&fit_file_kind(bytes, name)?, home)
}

/// Goes on with saving when something it waited for is done.
pub(super) fn poll(s: &mut AppState) -> bool {
    if go(s) {
        return true;
    }
    let old = s.preview_ui.sheet.as_deref().and_then(|v| v.old.as_deref());
    let Some(Saving {
        step: Step::Packing(file),
        ..
    }) = old.and_then(|old| old.saving.as_ref())
    else {
        return false;
    };
    match file.try_recv() {
        Err(TryRecvError::Empty) => return false,
        Ok(Ok(file)) => send(s, file),
        Ok(Err(message)) => fail(s, &message),
        Err(TryRecvError::Disconnected) => fail(s, "The new file could not be made."),
    }
    true
}

/// Asks the server for the new file, under the name that is next.
fn send(s: &mut AppState, file: Value) {
    let Some(v) = view_mut(s) else { return };
    let Some(saving) = v.old.as_ref().and_then(|old| old.saving.as_ref()) else {
        return;
    };
    let new = new_path(&v.path, saving.number, saving.keeps_macros);
    let (workspace, path) = (v.workspace.clone(), v.path.clone());
    let cwd = s.workspace_path(&workspace);
    let id = cwd.map(|cwd| {
        let params = json!({
            "cwd": cwd,
            "path": path,
            "operations": [&file],
            "saveAs": name(&new),
        });
        s.send_ws_request(&workspace, PATCH, params, false)
    });
    let Some(id) = id else {
        give_up(&work::home(s), &[file]);
        fail(
            s,
            "This file's workspace is not open, so nothing was saved.",
        );
        return;
    };
    if let Some(saving) = old(s).and_then(|old| old.saving.as_mut()) {
        saving.step = Step::Sent { id, file };
    }
}

/// Goes back to editing, with what went wrong.
fn fail(s: &mut AppState, message: &str) {
    let Some(v) = view_mut(s) else { return };
    v.next = None;
    v.error = Some(message.chars().take(400).collect());
    if let Some(old) = v.old.as_deref_mut() {
        old.saving = None;
        old.stop();
    }
    macros::go_on(s);
}

/// Takes the answer of the server, and goes on in the new file. False when the answer was about
/// something else.
pub(super) fn answer(
    s: &mut AppState,
    workspace: &str,
    id: u64,
    result: &Result<&Value, &str>,
) -> bool {
    let Some(v) = view_mut(s).filter(|v| v.workspace == workspace) else {
        return false;
    };
    let saving = v.old.as_mut().and_then(|old| old.saving.as_mut());
    let Some(saving) = saving else { return false };
    let Step::Sent { id: own, file } = &mut saving.step else {
        return false;
    };
    if *own != id {
        return false;
    }
    let file = std::mem::take(file);
    let version = match result {
        Ok(answer) if answer["ok"] == true => answer["version"].clone(),
        Ok(answer) => {
            let error = &answer["error"];
            if error["kind"] == "already_exists" && saving.number < MAX_NAMES {
                saving.number += 1;
                send(s, file);
                return true;
            }
            let message = error["message"].as_str().unwrap_or("Nothing was saved.");
            give_up(&work::home(s), &[file]);
            fail(s, message);
            return true;
        }
        Err(message) => {
            give_up(&work::home(s), &[file]);
            fail(s, message);
            return true;
        }
    };
    let new = new_path(&v.path, saving.number, saving.keeps_macros);
    let leave = v.old.take().and_then(|old| old.leave);
    let before = std::mem::replace(&mut v.path, new.clone());
    v.name = name(&new).to_owned();
    v.is_converted = true;
    v.is_read_only = false;
    v.missed = None;
    if !v.can_hold_macros() {
        v.turn_off_macros();
        v.take_macros(None);
    }
    v.tell_saved();
    v.own_versions.push_back(version.clone());
    v.version = Some(version);
    v.next = leave.or(v.next.take());
    let is_leaving = v.next.is_some();
    s.move_open_file(workspace, &before, &new);
    if !is_leaving {
        s.refresh_editor_preview(workspace, &new);
    }
    s.push_toast(NotificationRecord {
        key: "sheet-new-file".into(),
        title: format!("Saved as {}", name(&new)),
        description: Some(format!("{} stays as it was.", name(&before))),
        tone: NotificationTone::Success,
        ..Default::default()
    });
    macros::go_on(s);
    settle_up(s);
    true
}

/// Holds back an action that would lose changes to an older file, and asks about them. None when
/// this is about another file. True when the action is tried again by itself, once nothing changes
/// the copy or saves it.
pub(super) fn hold(v: &mut SheetView, action: &Action) -> Option<bool> {
    let is_settled = !v.is_changing() && !v.runs_macro();
    let old = v.old.as_deref_mut()?;
    if !is_settled {
        v.next = Some(action.clone());
        return Some(true);
    }
    old.leave = Some(action.clone());
    Some(false)
}

/// Takes back a question. False when none is asked.
pub(super) fn take_back(v: &mut SheetView) -> bool {
    let Some(old) = v.old.as_deref_mut() else {
        return false;
    };
    let is_asked = old.is_asking || (old.leave.is_some() && !old.is_saving());
    if is_asked {
        old.stop();
        old.leave = None;
    }
    is_asked
}

/// The state of an older file, below the cells.
pub(super) fn status(old: &Old) -> &'static str {
    if old.is_dirty && !old.is_saving() {
        "Not saved yet"
    } else {
        ""
    }
}

/// Saving, at the end of the line below the cells.
pub(super) fn save_button(old: &Old, k: &Kit) -> El {
    let label = if old.is_saving() {
        "Saving…"
    } else {
        "Save as new file"
    };
    primary_button(label)
        .control_size(ControlSize::Small)
        .disabled(old.is_saving())
        .on_press(save)
        .build(k)
        .key("sheet-save")
}

/// What the person has to answer or to know, above the cells.
pub(super) fn notice(v: &SheetView, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let old = v.old.as_deref()?;
    if old.is_asking {
        Some(macro_question(v, k, t))
    } else if old.leave.is_some() {
        Some(leave_question(old, k, t))
    } else {
        (!old.is_explained).then(|| banner(v, old, k, t))
    }
}

fn banner(v: &SheetView, old: &Old, k: &Kit, t: &ThemeTokens) -> El {
    let has_macros = v.macros.is_some();
    let intro = format!(
        "This file has an older format. Save puts your changes into a new file next to it, such as {}. The old file stays as it is.{}",
        name(&new_path(&v.path, 1, has_macros)),
        if has_macros {
            " When you save, you can choose to leave out its macros."
        } else {
            ""
        }
    );
    let mut words = col()
        .key("sheet-old-words")
        .min_w(0.0)
        .grow(1.0)
        .max_h(MAX_WORDS_HEIGHT)
        .scroll(macros::no_stick())
        .gap(3.0)
        .child(text(intro).font(t.ui_small).color(t.text_base).wrap());
    for note in &old.left_out {
        words = words.child(
            text(note.as_str())
                .font(t.ui_small)
                .color(t.text_muted)
                .wrap(),
        );
    }
    let close = ghost_button("Got it")
        .control_size(ControlSize::Small)
        .on_press(|s: &mut AppState| {
            if let Some(old) = self::old(s) {
                old.is_explained = true;
            }
        })
        .build(k)
        .key("sheet-old-close");
    row()
        .key("sheet-old")
        .w_full()
        .shrink()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(6.0)
        .fill(t.fill_soft)
        .child(words)
        .child(close)
}

fn question(key: &'static str, words: &str, actions: El, t: &ThemeTokens) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .shrink()
        .padding(10.0)
        .gap(7.0)
        .fill(t.fill_soft)
        .child(text(words).font(t.ui_small).color(t.text_base).wrap())
        .child(actions)
}

/// Asks whether the new file gets the macros of the old one.
fn macro_question(v: &SheetView, k: &Kit, t: &ThemeTokens) -> El {
    let choose = |keeps: bool| {
        move |s: &mut AppState| {
            if let Some(old) = old(s) {
                old.is_asking = false;
                old.keeps_macros = Some(keeps);
                old.is_wanted = true;
                go(s);
            }
        }
    };
    let kind = |keeps| {
        let new = new_path(&v.path, 1, keeps);
        new.rsplit('.').next().unwrap_or_default().to_owned()
    };
    let small = ControlSize::Small;
    let actions = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(6.0)
        .child(
            primary_button(format!("Keep macros (.{})", kind(true)))
                .control_size(small)
                .on_press(choose(true))
                .build(k)
                .key("sheet-macros-keep"),
        )
        .child(
            secondary_button(format!("Leave out macros (.{})", kind(false)))
                .control_size(small)
                .on_press(choose(false))
                .build(k)
                .key("sheet-macros-drop"),
        )
        .child(
            ghost_button("Cancel")
                .control_size(small)
                .on_press(|s: &mut AppState| {
                    if let Some(old) = old(s) {
                        old.stop();
                        old.leave = None;
                    }
                })
                .build(k)
                .key("sheet-macros-cancel"),
        );
    let words = "This file has macros. Should the new file keep them? They run only when you start one or turn them on.";
    question("sheet-macro-question", words, actions, t)
}

/// Asks what happens to the changes before the file closes.
fn leave_question(old: &Old, k: &Kit, t: &ThemeTokens) -> El {
    let small = ControlSize::Small;
    let is_busy = old.is_saving();
    let actions = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(6.0)
        .child(
            secondary_button("Keep editing")
                .control_size(small)
                .disabled(is_busy)
                .on_press(|s: &mut AppState| {
                    if let Some(old) = self::old(s) {
                        old.leave = None;
                    }
                })
                .build(k)
                .key("sheet-stay"),
        )
        .child(
            danger_button("Discard")
                .control_size(small)
                .disabled(is_busy)
                .on_press(|s: &mut AppState| {
                    if let Some(action) = self::old(s).and_then(|old| old.leave.take()) {
                        s.preview_ui.sheet = None;
                        s.dispatch(action);
                        // Whatever stays open is shown again from the file.
                        s.sync_sheet();
                    }
                })
                .build(k)
                .key("sheet-discard"),
        )
        .child(
            primary_button("Save changes")
                .control_size(small)
                .disabled(is_busy)
                .on_press(save)
                .build(k)
                .key("sheet-save-leave"),
        );
    let words = "Save your changes before leaving?";
    question("sheet-leave", words, actions, t)
}

/// Shows a moment of using an older file.
pub(super) fn pose(v: &mut SheetView, pose: &str) {
    let Some(old) = v.old.as_deref_mut() else {
        return;
    };
    old.is_asking = pose == "old-macros";
    if pose == "old-leave" {
        old.is_dirty = true;
        old.leave = Some(Action::Shell(crate::actions::ShellAction::CloseFilePreview));
    }
}
