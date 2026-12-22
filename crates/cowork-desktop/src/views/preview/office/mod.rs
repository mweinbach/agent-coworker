//! Inline Word and PowerPoint editing. The workspace owns the archive and
//! returns a versioned set of editable blocks. The UI only sends changed blocks.
mod rich;
mod slides;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use cowork_protocol::file_change::FileChangeVersion;
use cowork_protocol::office::{OfficeBlock as Block, OfficeSaveParams, OfficeSnapshot};
use rune::{Key, KeyEvent, TextEdit, Tx};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::actions::{Action, ChatAction, NativeAction, ShellAction};
use crate::native::dialogs::build_save_canvas_dialog;
use crate::state::{AppState, FilePreviewState};

pub(crate) use view::render;

const OPEN: &str = "cowork/workspace/office/open";
const SAVE: &str = "cowork/workspace/office/save";

enum Leave {
    Preview,
    Reload,
    Navigate(Box<Action>),
}

#[derive(Default)]
pub(crate) struct OfficeEditor {
    workspace: String,
    path: String,
    slides: bool,
    version: Option<FileChangeVersion>,
    blocks: Vec<Block>,
    // Create text buffers (including undo history) only for visited blocks.
    fields: HashMap<usize, rich::Field>,
    changed: BTreeSet<usize>,
    pages: Vec<Vec<usize>>,
    rows: Vec<view::Row>,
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
        self.reordered || !self.changed.is_empty()
    }
    fn busy(&self) -> bool {
        self.pending.is_some()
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
            .or_insert_with(|| rich::Field::new(&self.blocks[i], self.slides))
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
        let mut cursor = self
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
        // A reordered deck or a paragraph split can reassign the source IDs.
        if saved && !self.reordered && self.blocks.len() == content.blocks.len() {
            self.fields.retain(|&i, field| {
                let block = &content.blocks[i];
                self.blocks[i].id == block.id && field.accept_saved(block, self.slides)
            });
        } else {
            if saved
                && !self.slides
                && let Some((_, end, focus)) = cursor
                && let Some(index) = selected
            {
                // Word turns newlines into distinct paragraphs on disk. Restore
                // the caret in the correct new paragraph when editing resumes.
                let offset = self
                    .changed
                    .range(..self.selected)
                    .map(|&i| {
                        self.text(i)
                            .matches('\n')
                            .count()
                            .saturating_sub(self.blocks[i].text.matches('\n').count())
                    })
                    .sum::<usize>();
                let text = self.text(self.selected);
                if let Some(prefix) = text.get(..end) {
                    let line = prefix.matches('\n').count();
                    let target = index + offset + line;
                    if content
                        .blocks
                        .get(target)
                        .is_some_and(|b| Some(b.text.as_str()) == text.split('\n').nth(line))
                    {
                        selected = Some(target);
                        let pos = prefix.rsplit('\n').next().unwrap_or_default().len();
                        cursor = Some((pos, pos, focus));
                    }
                }
            }
            self.fields.clear();
        }
        self.order = (0..pages.len()).collect();
        self.page = self.page.min(pages.len() - 1);
        self.pages = pages;
        self.version = Some(snapshot.version);
        self.blocks = content.blocks;
        self.rows = view::rows(&self.blocks);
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
            save_as,
        })
    }
}

pub(crate) fn editable(p: &FilePreviewState) -> bool {
    let lower = p.path.to_ascii_lowercase();
    lower.ends_with(".docx")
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
    if !lower.ends_with(".docx") && !lower.ends_with(".pptx") {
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
        json!({"cwd":ws.path,"path":path}),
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
        e.apply(snapshot, saved);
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
