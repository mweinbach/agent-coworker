//! Word and PowerPoint editing in the preview pane. The workspace owns the file. It sends the whole
//! file, the editor changes it in this process, and the workspace takes the edited file back.
mod slides;
#[cfg(test)]
mod tests;
mod view;
pub(crate) mod word;

use std::path::Path;
use std::sync::mpsc::Receiver;

use cowork_office::docs::session::{self, Session};
use cowork_protocol::file_change::FileChangeVersion;
use cowork_protocol::office::{OfficeSaveParams, OfficeSnapshot};
use data_encoding::BASE64;
use rune::{El, Key, KeyEvent, Tx};
use rune_kit::Kit;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::actions::{Action, ChatAction, NativeAction, ShellAction};
use crate::native::dialogs::build_save_canvas_dialog;
use crate::state::{AppState, FilePreviewState, is_presentation_preview_path};
use crate::theme::ThemeTokens;
use crate::views::preview::pdf::waker_for;

pub(crate) use view::render;

const OPEN: &str = "cowork/workspace/office/open";
const SAVE: &str = "cowork/workspace/office/save";

enum Leave {
    Preview,
    Reload,
    Navigate(Box<Action>),
}

/// The file travels as base64 in one WebSocket frame.
const MAX_FILE_BYTES: usize = 28 * 1024 * 1024;

/// A Word document being packed for saving.
struct Encoding {
    save_as: Option<String>,
    file: Option<Receiver<Result<String, String>>>,
}

#[derive(Default)]
pub(crate) struct OfficeEditor {
    workspace: String,
    path: String,
    slides: bool,
    deck: Option<Box<slides::DeckEditor>>,
    version: Option<FileChangeVersion>,
    word: Option<Box<word::Word>>,
    opening: Option<Receiver<Result<Session, String>>>,
    encoding: Option<Encoding>,
    /// The revision of the Word document that was sent to be saved.
    sent: u64,
    /// The slide to show, also in the preview afterwards.
    page: usize,
    pending: Option<u64>,
    error: Option<String>,
    leave: Option<Leave>,
    stale: bool,
    needs_refresh: bool,
    saved: bool,
}

impl OfficeEditor {
    pub(crate) fn preview_changed(&mut self) {
        // The watcher reports metadata while Office versions identify content.
        // An own-write event can race the save reply, so compare on save.
        if !self.busy() {
            self.needs_refresh = true;
        }
    }
    fn dirty(&self) -> bool {
        self.word.as_deref().is_some_and(|w| w.session().dirty())
            || self
                .deck
                .as_deref()
                .is_some_and(slides::DeckEditor::is_dirty)
    }
    fn busy(&self) -> bool {
        self.pending.is_some() || self.encoding.is_some() || self.opening.is_some()
    }
    /// Takes in a presentation that was opened, or remembers that it was saved.
    fn apply_deck(&mut self, snapshot: OfficeSnapshot, saved: bool) -> Result<(), String> {
        if let Some(file) = &snapshot.file {
            let bytes = BASE64
                .decode(file.as_bytes())
                .map_err(|_| "The presentation did not arrive whole.")?;
            self.deck = Some(Box::new(slides::DeckEditor::open(&bytes, self.page)?));
        } else if let Some(deck) = self.deck.as_deref_mut().filter(|_| saved) {
            deck.accept_saved();
        } else {
            return Err("This workspace cannot open presentations for editing.".into());
        }
        self.version = Some(snapshot.version);
        self.stale = false;
        self.error = None;
        self.saved = saved;
        Ok(())
    }
}

fn is_word(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".docx") || lower.ends_with(".docm")
}

/// Whether the slide editor can open the file. The old .ppt format can only be read.
fn is_deck(path: &str) -> bool {
    is_presentation_preview_path(path) && !path.to_ascii_lowercase().ends_with(".ppt")
}

pub(crate) fn editable(p: &FilePreviewState) -> bool {
    is_word(&p.path)
        || is_deck(&p.path)
        || (!p.is_binary
            && p.content.is_some()
            && !p.truncated
            && crate::views::chat::is_canvas_document_path(&p.path))
}

pub(crate) fn start(s: &mut AppState) {
    let Some(p) = s.active_file_preview.as_ref().filter(|p| editable(p)) else {
        return;
    };
    let workspace_id = p.workspace_id.clone();
    let path = p.path.clone();
    let slides = is_deck(&path);
    if !is_word(&path) && !slides {
        s.dispatch(Action::Chat(ChatAction::OpenCanvasDocument {
            workspace_id,
            path,
        }));
        crate::views::chat::canvas::start_editing(s);
        return;
    }
    if !s.can_leave_sheet() {
        return;
    }
    let page = s.preview_ui.active_slide;
    let Some(ws) = s.workspaces.iter().find(|w| w.id == workspace_id) else {
        return;
    };
    // Ignore a previous native read which might replace the pane after Edit.
    s.active_file_preview_request_id = None;
    let id = s.send_ws_request(
        &workspace_id,
        OPEN,
        json!({"cwd":ws.path,"path":path,"includeFile":true}),
        false,
    );
    s.preview_ui.office = Some(Box::new(OfficeEditor {
        workspace: workspace_id,
        path,
        slides,
        page: if slides { page } else { 0 },
        pending: Some(id),
        ..Default::default()
    }));
}

fn save(s: &mut AppState, save_as: Option<String>) {
    let (now, waker) = (s.scene_mode, waker_for(s));
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let dirty = e.dirty();
    if e.busy() || e.version.is_none() || (save_as.is_none() && !dirty) {
        return;
    }
    if let Some(deck) = e.deck.as_deref_mut() {
        match deck.encode() {
            Ok(file) => send(s, save_as, Some(file)),
            Err(message) => e.error = Some(message),
        }
    } else if let Some(word) = e.word.as_deref() {
        e.sent = word.session().revision();
        if !dirty {
            send(s, save_as, None);
            return;
        }
        // Packing runs on a worker, and typing can go on. [`poll`] sends the result.
        let document = word.session().snapshot();
        e.encoding = Some(Encoding {
            save_as,
            file: Some(word::background(now, waker, move || {
                let bytes = session::save(document)?;
                if bytes.len() > MAX_FILE_BYTES {
                    return Err("This document is larger than 28 MB, which is too large to save here. Remove or shrink some pictures.".into());
                }
                Ok(BASE64.encode(&bytes))
            })),
        });
    }
}

/// Asks the workspace to save the edited file, or to copy the one it has.
fn send(s: &mut AppState, save_as: Option<String>, file: Option<String>) {
    let Some(e) = s.preview_ui.office.as_deref() else {
        return;
    };
    let workspace = e.workspace.clone();
    let request = s
        .workspaces
        .iter()
        .find(|w| w.id == workspace)
        .zip(e.version.clone())
        .map(|(ws, version)| OfficeSaveParams {
            cwd: Some(ws.path.clone()),
            path: e.path.clone(),
            expected_file_version: version,
            changes: Vec::new(),
            slide_order: None,
            save_as,
            file,
        });
    let id = request.and_then(|r| s.send_ws_typed(&workspace, SAVE, &r, false));
    if let Some(e) = s.preview_ui.office.as_deref_mut() {
        e.pending = id;
        e.error = id
            .is_none()
            .then(|| "Could not prepare these edits for saving.".into());
    }
}

/// Takes in work that finished in the background.
pub(crate) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let mut changed = slides::poll(s) | word::poll(s, tx);
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return changed;
    };
    if let Some(opened) = word::finished(&mut e.opening) {
        match opened.unwrap_or_else(|()| Err("Could not open this document.".into())) {
            Ok(session) => {
                e.word = Some(word::Word::editor(session));
                tx.focus_when_shown("office-pages", false);
            }
            Err(problem) => {
                e.version = None;
                e.error = Some(problem);
            }
        }
        changed = true;
    }
    let packed = e
        .encoding
        .as_mut()
        .and_then(|j| word::finished(&mut j.file));
    if let Some(packed) = packed
        && let Some(job) = e.encoding.take()
    {
        match packed.unwrap_or_else(|()| Err("Could not prepare this document for saving.".into()))
        {
            Ok(file) => send(s, job.save_as, Some(file)),
            Err(problem) => {
                e.leave = None;
                e.error = Some(problem);
            }
        }
        changed = true;
    }
    changed
}

fn save_as(s: &mut AppState, tx: &mut Tx) {
    let Some(e) = s.preview_ui.office.as_deref() else {
        return;
    };
    if e.busy() || e.version.is_none() {
        return;
    }
    let source = e.path.clone();
    let workspace = e.workspace.clone();
    let mut opts = build_save_canvas_dialog(Path::new(&source));
    opts.title = "Save a copy in this workspace".into();
    tx.save_file(opts, move |s: &mut AppState, result, _| {
        let Some(e) = s
            .preview_ui
            .office
            .as_deref_mut()
            .filter(|e| e.path == source && e.workspace == workspace)
        else {
            return;
        };
        match result {
            Ok(Some(path)) => save(s, Some(path.to_string_lossy().into_owned())),
            Err(err) => e.error = Some(format!("Could not open Save As. {err}")),
            _ => {}
        }
    });
}

fn finish(s: &mut AppState, exit: Leave) {
    let Some(e) = s.preview_ui.office.take() else {
        return;
    };
    s.preview_ui.active_slide = e.page;
    match exit {
        Leave::Navigate(action) => s.dispatch(*action),
        Leave::Reload => start(s),
        Leave::Preview => {
            if e.stale || e.needs_refresh {
                s.dispatch(Action::Native(NativeAction::LoadFilePreview {
                    workspace_id: e.workspace,
                    path: e.path,
                }));
            }
        }
    }
}

fn request_leave(s: &mut AppState, exit: Leave) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    if e.dirty() || (e.busy() && e.version.is_some()) {
        e.leave = Some(exit);
    } else {
        finish(s, exit);
    }
}

impl AppState {
    pub(crate) fn office_has_edits(&self) -> bool {
        self.preview_ui
            .office
            .as_deref()
            .is_some_and(|e| e.dirty() || (e.busy() && e.version.is_some()))
    }

    pub(crate) fn defer_editor_navigation(&mut self, action: &Action) -> bool {
        if !matches!(
            action,
            Action::Shell(ShellAction::CloseFilePreview | ShellAction::OpenFilePreview(_))
                | Action::Native(NativeAction::LoadFilePreview { .. })
                | Action::Chat(ChatAction::OpenCanvasDocument { .. })
        ) {
            return false;
        }
        if !self.can_leave_sheet() {
            self.after_sheet_is_saved(action);
            return true;
        }
        if self.defer_pdf_navigation(action) {
            return true;
        }
        if self.office_has_edits() {
            request_leave(self, Leave::Navigate(Box::new(action.clone())));
            return true;
        }
        self.preview_ui.office = None;
        false
    }

    pub(crate) fn handle_office_response(
        &mut self,
        workspace: &str,
        id: u64,
        method: &str,
        result: Result<&Value, &str>,
    ) -> bool {
        if !matches!(method, OPEN | SAVE) {
            return false;
        }
        let (now, waker) = (self.scene_mode, waker_for(self));
        let Some(e) = self
            .preview_ui
            .office
            .as_deref_mut()
            .filter(|e| e.pending == Some(id) && e.workspace == workspace)
        else {
            return true;
        };
        e.pending = None;
        let parsed = result.and_then(|v| {
            if v["ok"] != true {
                if let Some(kind) = v["error"]["kind"].as_str() {
                    e.stale |= matches!(kind, "conflict" | "file_changed" | "version_conflict");
                }
                return Err(v["error"]["message"]
                    .as_str()
                    .unwrap_or("The workspace could not edit this document."));
            }
            OfficeSnapshot::deserialize(v)
                .ok()
                .filter(|data| data.content.kind == if e.slides { "slides" } else { "word" })
                .ok_or("Could not read the editable document from this workspace.")
        });
        let snapshot = match parsed {
            Ok(snapshot) => snapshot,
            Err(msg) => {
                e.leave = None;
                e.error = Some(msg.chars().take(400).collect());
                return true;
            }
        };
        let saved = method == SAVE;
        let path = snapshot.path.clone();
        if saved && path != e.path {
            e.path = path.clone();
            if let Some(p) = self.active_file_preview.as_mut() {
                p.path = path.clone();
                p.title = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_owned();
                self.preview_ui.active_path = path.clone();
            }
        }
        if e.slides {
            if let Err(message) = e.apply_deck(snapshot, saved) {
                e.error = Some(message);
                return true;
            }
            slides::start(self);
        } else {
            e.version = Some(snapshot.version);
            e.stale = false;
            e.error = None;
            if saved {
                if let Some(word) = e.word.as_deref_mut() {
                    word.session_mut().mark_saved(e.sent);
                }
                e.saved = true;
            } else {
                let file = snapshot.file.unwrap_or_default();
                e.opening = Some(word::background(now, waker, move || {
                    let bytes = BASE64
                        .decode(file.as_bytes())
                        .map_err(|_| "Could not read this document from the workspace.")?;
                    // Comments and changes carry the name of whoever is signed in to this computer.
                    let author = ["USER", "USERNAME"]
                        .iter()
                        .find_map(|name| std::env::var(name).ok())
                        .unwrap_or_else(|| "Cowork".into());
                    Session::open(&bytes, &author)
                }));
                return true;
            }
        }
        let Some(e) = self.preview_ui.office.as_deref_mut() else {
            return true;
        };
        // Editing went on while the file was being saved.
        if e.dirty() {
            e.leave = None;
        }
        let next = e.leave.take();
        if saved && !matches!(next, Some(Leave::Navigate(_))) {
            self.refresh_editor_preview(workspace, &path);
        }
        if let Some(exit) = next {
            finish(self, exit);
        }
        true
    }
}

pub(crate) fn done(s: &mut AppState) {
    request_leave(s, Leave::Preview);
}
pub(crate) fn escape(s: &mut AppState) {
    let is_asking = s
        .preview_ui
        .office
        .as_deref()
        .is_some_and(|e| e.leave.is_some());
    if !is_asking && slides::escape(s) {
        return;
    }
    if let Some(e) = s.preview_ui.office.as_deref_mut()
        && e.leave.take().is_none()
        && !e.word.as_deref_mut().is_some_and(word::Word::close_one)
    {
        done(s);
    }
}

pub(crate) fn handle_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.preview_ui.office.is_none() {
        return false;
    }
    if ev.is_command('s') && !ev.mods.alt {
        if ev.mods.shift {
            save_as(s, tx);
        } else {
            save(s, None);
        }
        return true;
    }
    if ev.key == Key::Escape {
        escape(s);
        // What was closed can have had the keyboard.
        if s.preview_ui
            .office
            .as_deref()
            .is_some_and(|e| e.word.is_some())
        {
            tx.focus("office-pages", false);
        }
        return true;
    }
    slides::handle_key(s, ev, tx)
}

/// Opens the previewed presentation in the editor without a workspace connection, for scenes.
pub(crate) fn open_sample(s: &mut AppState, bytes: &[u8]) {
    start(s);
    let office = s.preview_ui.office.as_deref();
    let Some((id, path, workspace)) =
        office.and_then(|e| Some((e.pending?, e.path.clone(), e.workspace.clone())))
    else {
        return;
    };
    let snapshot = json!({
        "ok": true, "kind": "slides", "pageCount": 1, "path": path, "blocks": [],
        "version": {"fingerprint": "sample", "size": 1, "modifiedAtMs": 1, "changeTimeMs": 1},
        "file": BASE64.encode(bytes)
    });
    s.handle_office_response(&workspace, id, OPEN, Ok(&snapshot));
    if let Ok(pose) = std::env::var("COWORK_SCENE_SLIDES") {
        slides::pose(s, &pose);
    }
}

/// Menus and the slide show, which cover more than the preview pane.
pub(crate) fn push_overlays(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let office = s.preview_ui.office.as_deref();
    if let Some(deck) = office.and_then(|e| e.deck.as_deref()) {
        slides::menus(s, deck, k, t, layer);
        layer.extend(slides::show(deck));
    }
}
