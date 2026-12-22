//! Inline Word and PowerPoint editing. The workspace owns the file. It sends a Word document whole,
//! and takes the edited one back. For slides it returns a versioned set of editable blocks, and the
//! UI only sends the changed ones.
mod rich;
mod slides;
#[cfg(test)]
mod tests;
mod view;
pub(crate) mod word;

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::mpsc::Receiver;

use cowork_office::docs::session::{self, Session};
use cowork_protocol::file_change::FileChangeVersion;
use cowork_protocol::office::{OfficeBlock as Block, OfficeSaveParams, OfficeSnapshot};
use data_encoding::BASE64;
use rune::{Key, KeyEvent, TextEdit, Tx};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::actions::{Action, ChatAction, NativeAction, ShellAction};
use crate::native::dialogs::build_save_canvas_dialog;
use crate::state::{AppState, FilePreviewState};
use crate::views::preview::pdf::waker_for;

pub(crate) use view::render;

const OPEN: &str = "cowork/workspace/office/open";
const SAVE: &str = "cowork/workspace/office/save";

enum Leave {
    Preview,
    Reload,
    Navigate(Box<Action>),
}

/// A Word document being packed for saving.
struct Encoding {
    revision: u64,
    save_as: Option<String>,
    file: Option<Receiver<Result<String, String>>>,
}

#[derive(Default)]
pub(crate) struct OfficeEditor {
    workspace: String,
    path: String,
    slides: bool,
    version: Option<FileChangeVersion>,
    word: Option<Box<word::Word>>,
    opening: Option<Receiver<Result<Session, String>>>,
    encoding: Option<Encoding>,
    /// The revision of the Word document that was sent to be saved.
    sent: u64,
    blocks: Vec<Block>,
    // Create text buffers (including undo history) only for visited blocks.
    fields: HashMap<usize, rich::Field>,
    changed: BTreeSet<usize>,
    pages: Vec<Vec<usize>>,
    order: Vec<usize>,
    reordered: bool,
    page: usize,
    selected: usize,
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
        self.reordered
            || !self.changed.is_empty()
            || self.word.as_deref().is_some_and(|w| w.session().dirty())
    }
    fn busy(&self) -> bool {
        self.pending.is_some() || self.encoding.is_some() || self.opening.is_some()
    }
    fn page_blocks(&self) -> &[usize] {
        self.order
            .get(self.page)
            .and_then(|&i| self.pages.get(i))
            .map_or(&[], Vec::as_slice)
    }
    fn text(&self, i: usize) -> &str {
        self.fields.get(&i).map_or_else(
            || self.blocks.get(i).map_or("", |b| &b.text),
            |f| &f.edit.text,
        )
    }
    fn block_dirty(&self, i: usize) -> bool {
        self.changed.contains(&i)
    }
    fn field(&mut self, i: usize) -> &mut TextEdit {
        &mut self
            .fields
            .entry(i)
            .or_insert_with(|| rich::Field::new(&self.blocks[i]))
            .edit
    }
    fn did_edit(&mut self, i: usize) {
        self.selected = i;
        if self
            .fields
            .get(&i)
            .is_some_and(|f| f.dirty(&self.blocks[i]))
        {
            self.changed.insert(i);
        } else {
            self.changed.remove(&i);
        }
        self.saved = false;
    }
    fn apply(&mut self, snapshot: OfficeSnapshot, saved: bool) {
        let content = snapshot.content;
        let old = self.blocks.get(self.selected).map(|b| b.id.as_str());
        let cursor = self
            .fields
            .get(&self.selected)
            .map(|f| (f.edit.anchor, f.edit.focus, f.edit.focused));
        let mut pages = vec![vec![]; content.page_count.max(1)];
        let mut selected = None;
        for (i, b) in content.blocks.iter().enumerate() {
            pages[b.page].push(i);
            if Some(b.id.as_str()) == old && !self.reordered {
                selected = Some(i);
            }
        }
        // Keep local undo stacks when the server confirmed the same paragraph.
        // A reordered deck can reassign the source IDs.
        if saved && !self.reordered && self.blocks.len() == content.blocks.len() {
            self.fields.retain(|&i, field| {
                let block = &content.blocks[i];
                self.blocks[i].id == block.id && field.accept_saved(block)
            });
        } else {
            self.fields.clear();
        }
        self.order = (0..pages.len()).collect();
        self.page = self.page.min(pages.len() - 1);
        self.pages = pages;
        self.version = Some(snapshot.version);
        self.blocks = content.blocks;
        self.changed.clear();
        self.reordered = false;
        self.stale = false;
        self.error = None;
        self.saved = saved;
        self.selected = selected
            .filter(|i| self.blocks[*i].page == self.page)
            .or_else(|| self.page_blocks().first().copied())
            .unwrap_or(0);
        if let Some(&idx) = self.page_blocks().first() {
            let selected = self.selected;
            let field = self.field(selected);
            if let Some((a, f, focus)) = cursor {
                field.set_selection(a, f);
                field.focused = focus;
            } else if selected == idx {
                field.focused = true;
            }
        }
    }
    fn patch(&self, cwd: String, save_as: Option<String>) -> Option<OfficeSaveParams> {
        if self.busy() || (save_as.is_none() && !self.dirty()) {
            return None;
        }
        Some(OfficeSaveParams {
            cwd: Some(cwd),
            path: self.path.clone(),
            expected_file_version: self.version.clone()?,
            changes: self
                .changed
                .iter()
                .map(|&i| self.fields[&i].change(&self.blocks[i]))
                .collect(),
            slide_order: self.reordered.then(|| self.order.clone()),
            file: None,
            save_as,
        })
    }
}

fn is_word(lower: &str) -> bool {
    lower.ends_with(".docx") || lower.ends_with(".docm")
}

pub(crate) fn editable(p: &FilePreviewState) -> bool {
    let lower = p.path.to_ascii_lowercase();
    is_word(&lower)
        || lower.ends_with(".pptx")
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
    let lower = path.to_ascii_lowercase();
    if !is_word(&lower) && !lower.ends_with(".pptx") {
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
    let slides = lower.ends_with(".pptx");
    let Some(ws) = s.workspaces.iter().find(|w| w.id == workspace_id) else {
        return;
    };
    // Ignore a previous native read which might replace the pane after Edit.
    s.active_file_preview_request_id = None;
    let id = s.send_ws_request(
        &workspace_id,
        OPEN,
        json!({"cwd":ws.path,"path":path,"includeFile":!slides}),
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
    let Some(e) = s.preview_ui.office.as_deref() else {
        return;
    };
    if !e.slides {
        save_word(s, save_as);
        return;
    }
    let Some(ws) = s.workspaces.iter().find(|w| w.id == e.workspace) else {
        return;
    };
    let Some(patch) = e.patch(ws.path.clone(), save_as) else {
        return;
    };
    let workspace = e.workspace.clone();
    let id = s.send_ws_typed(&workspace, SAVE, &patch, false);
    if let Some(e) = s.preview_ui.office.as_deref_mut() {
        e.pending = id;
        e.error = id
            .is_none()
            .then(|| "Could not prepare these edits for saving.".into());
    }
}

/// Packs the Word document on a worker. [`poll`] sends it. Typing can go on meanwhile.
fn save_word(s: &mut AppState, save_as: Option<String>) {
    let (now, waker) = (s.scene_mode, waker_for(s));
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let dirty = e.dirty();
    let Some(word) = e.word.as_deref().filter(|_| !e.busy()) else {
        return;
    };
    let revision = word.session().revision();
    if dirty {
        let document = word.session().snapshot();
        e.encoding = Some(Encoding {
            revision,
            save_as,
            file: Some(word::background(now, waker, move || {
                session::save(document).map(|bytes| BASE64.encode(&bytes))
            })),
        });
    } else if save_as.is_some() {
        send_word(s, revision, save_as, None);
    }
}

fn send_word(s: &mut AppState, revision: u64, save_as: Option<String>, file: Option<String>) {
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
            file,
            save_as,
        });
    let id = request.and_then(|r| s.send_ws_typed(&workspace, SAVE, &r, false));
    if let Some(e) = s.preview_ui.office.as_deref_mut() {
        e.pending = id;
        e.sent = revision;
        e.error = id
            .is_none()
            .then(|| "Could not prepare these edits for saving.".into());
    }
}

/// Takes in work that finished in the background.
pub(crate) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let mut changed = word::poll(s, tx);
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
            Ok(file) => send_word(s, job.revision, job.save_as, Some(file)),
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
        if !self.can_leave_sheet() || self.defer_pdf_navigation(action) {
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
                .filter(|data| {
                    data.content.page_count <= 10_000
                        && data
                            .content
                            .blocks
                            .iter()
                            .all(|b| b.page < data.content.page_count.max(1))
                        && data.content.kind == if e.slides { "slides" } else { "word" }
                })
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
            e.apply(snapshot, saved);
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
        // Typing went on while the file was being saved.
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

fn select_block(s: &mut AppState, index: usize, tx: &mut Tx) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    if !e
        .blocks
        .get(index)
        .is_some_and(|b| e.order.get(e.page) == Some(&b.page))
    {
        return;
    }
    e.selected = index;
    e.field(index).focused = true;
    tx.scroll_into_view_in("office-body", format!("office-field-{index}"));
    tx.focus(format!("office-field-{index}"), false);
}

fn select_page(s: &mut AppState, index: usize, tx: &mut Tx) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    if index >= e.order.len() {
        return;
    }
    e.page = index;
    e.selected = e.page_blocks().first().copied().unwrap_or(0);
    tx.scroll_into_view_in("office-slide-list", format!("office-slide-thumb-{index}"));
    tx.scroll_to_y("office-body", 0.);
}

fn move_page(s: &mut AppState, offset: isize, tx: &mut Tx) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let Some(next) = e.page.checked_add_signed(offset) else {
        return;
    };
    if e.busy() || next >= e.order.len() {
        return;
    }
    e.order.swap(e.page, next);
    e.reordered = e.order.iter().enumerate().any(|(i, &x)| i != x);
    e.saved = false;
    e.page = next;
    tx.scroll_into_view_in("office-slide-list", format!("office-slide-thumb-{next}"));
}

pub(crate) fn done(s: &mut AppState) {
    request_leave(s, Leave::Preview);
}
pub(crate) fn escape(s: &mut AppState) {
    if let Some(e) = s.preview_ui.office.as_deref_mut()
        && e.leave.take().is_none()
        && !e.word.as_deref_mut().is_some_and(word::Word::close_one)
    {
        done(s);
    }
}

pub(crate) fn handle_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(e) = s.preview_ui.office.as_deref() else {
        return false;
    };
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
    if e.slides && matches!(ev.key, Key::PageUp | Key::PageDown) {
        let index = if ev.key == Key::PageUp {
            e.page.saturating_sub(1)
        } else {
            e.page + 1
        };
        select_page(s, index, tx);
        return true;
    }
    false
}
