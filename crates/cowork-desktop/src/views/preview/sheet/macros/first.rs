//! The first macro of an .xlsx file. That type cannot hold macros, so they go into a copy.

use rune::Tx;
use rune_kit::Kit;
use serde_json::{Value, json};

use super::dialogs::{Parts, body, dialog_footer, note};
use super::{Shown, close, code, dialogs, show};
use crate::actions::{Action, NativeAction};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base;
use crate::views::preview::sheet::{PATCH, SheetView, commit, view, view_mut};

/// Names that are tried when the first ones are taken.
const MAX_NAMES: u32 = 100;

/// The copy that is about to be made.
pub(in crate::views::preview::sheet) struct First {
    /// Which name is tried.
    number: u32,
    /// Whether the person said yes.
    is_wanted: bool,
    request: Option<u64>,
    error: Option<String>,
}

impl First {
    pub(super) fn is_wanted(&self) -> bool {
        self.is_wanted
    }
}

impl Default for First {
    fn default() -> Self {
        Self {
            number: 1,
            is_wanted: false,
            request: None,
            error: None,
        }
    }
}

/// The name of the copy, or none for a file that has no counterpart with macros.
fn new_name(name: &str, number: u32) -> Option<String> {
    let (stem, extension) = name.rsplit_once('.')?;
    let extension = match &*extension.to_ascii_lowercase() {
        "xlsx" => "xlsm",
        "xltx" => "xltm",
        _ => return None,
    };
    Some(match number {
        1 => format!("{stem}.{extension}"),
        n => format!("{stem} {n}.{extension}"),
    })
}

/// Whether macros need another file than this one.
pub(in crate::views::preview::sheet) fn is_needed(v: &SheetView) -> bool {
    v.can_edit && !v.can_hold_macros() && new_name(&v.name, 1).is_some()
}

pub(in crate::views::preview::sheet) fn ask(s: &mut AppState, tx: &mut Tx) {
    if commit(s) {
        show(s, Shown::First(First::default()), dialogs::CANCEL, tx);
    }
}

fn first(s: &mut AppState) -> Option<&mut First> {
    match &mut view_mut(s)?.shown_macros {
        Some(Shown::First(first)) => Some(first),
        _ => None,
    }
}

fn start(s: &mut AppState) {
    if let Some(first) = first(s) {
        first.is_wanted = true;
        first.error = None;
    }
    send(s);
}

/// Asks the server for the copy once everything before it is saved.
pub(super) fn send(s: &mut AppState) -> bool {
    let Some(v) = view(s) else { return false };
    let Some(Shown::First(first)) = &v.shown_macros else {
        return false;
    };
    if !first.is_wanted || first.request.is_some() || (v.saves() && !v.is_refused) {
        return false;
    }
    let (is_refused, number) = (v.is_refused, first.number);
    let workspace = v.workspace.clone();
    let cwd = s.workspaces.iter().find(|w| w.id == workspace);
    let params = cwd.map(|w| {
        json!({
            "cwd": w.path,
            "path": v.path,
            "operations": [{"type": "edit", "operation": code::first_macro()}],
            "expectedFileVersion": v.version,
            "saveAs": new_name(&v.name, number),
        })
    });
    let request = match params {
        Some(params) if !is_refused => Ok(s.send_ws_request(&workspace, PATCH, params, false)),
        Some(_) => Err(
            "Your last changes to this file are not saved. Close this, and save them or give them up first.",
        ),
        None => Err("This file's workspace is not open."),
    };
    let Some(first) = self::first(s) else {
        return false;
    };
    match request {
        Ok(id) => first.request = Some(id),
        Err(message) => {
            first.is_wanted = false;
            first.error = Some(message.into());
        }
    }
    true
}

/// Takes the answer of the server, and opens the copy. False when it was about something else.
pub(in crate::views::preview::sheet) fn answer(
    s: &mut AppState,
    workspace: &str,
    id: u64,
    result: &Result<&Value, &str>,
) -> bool {
    let Some(v) = view_mut(s).filter(|v| v.workspace == workspace) else {
        return false;
    };
    let (path, name) = (v.path.clone(), v.name.clone());
    let Some(Shown::First(first)) = &mut v.shown_macros else {
        return false;
    };
    if first.request != Some(id) {
        return false;
    }
    first.request = None;
    let error = match result {
        Ok(answer) if answer["ok"] == true => None,
        Ok(answer) => {
            let error = &answer["error"];
            if error["kind"] == "already_exists" && first.number < MAX_NAMES {
                first.number += 1;
                return send(s);
            }
            let message = error["message"].as_str();
            Some(message.unwrap_or("The copy was not saved."))
        }
        Err(message) => Some(*message),
    };
    if let Some(message) = error {
        first.is_wanted = false;
        first.error = Some(message.chars().take(400).collect());
        return true;
    }
    let new = new_name(&name, first.number).unwrap_or_default();
    v.shown_macros = None;
    // The separators stay as they are, so that the path is the same everywhere in the app.
    let folder = path.rfind(['/', '\\']).map_or("", |at| &path[..=at]);
    let path = format!("{folder}{new}");
    s.preview_ui.code_to_open = Some(path.clone());
    s.dispatch(Action::Native(NativeAction::LoadFilePreview {
        workspace_id: workspace.to_owned(),
        path,
    }));
    true
}

pub(super) fn dialog(v: &SheetView, first: &First, k: &Kit, t: &ThemeTokens) -> Parts {
    let new = new_name(&v.name, first.number).unwrap_or_default();
    let mut parts = Vec::new();
    if let Some(error) = &first.error {
        parts.push(note(error.clone(), base::Tone::Danger, k, t).key("macro-trouble"));
    }
    let cancel = base::secondary_button("Cancel")
        .disabled(first.is_wanted)
        .on_press(close)
        .build(k)
        .key(dialogs::CANCEL);
    let save = if first.is_wanted {
        base::primary_button("Saving…").disabled(true)
    } else {
        base::primary_button(format!("Save as {new}")).on_press(start)
    };
    parts.push(dialog_footer([
        cancel,
        save.build(k).key("macro-save-copy"),
    ]));
    let about = format!(
        "This type of file cannot hold macros. Cowork can save a copy next to it as {new} and open that. {} stays as it is.",
        v.name
    );
    (
        format!("Add a macro to {}?", v.name),
        Some(about),
        body(parts),
    )
}
