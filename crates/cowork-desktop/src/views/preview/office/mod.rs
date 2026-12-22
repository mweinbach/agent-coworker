//! Word and PowerPoint editing in the preview pane. The workspace owns the file. It sends the whole
//! file, the editor changes it in this process, and the workspace takes the edited file back.
mod older;
mod slides;
#[cfg(test)]
mod tests;
mod view;
pub(crate) mod word;

use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use cowork_office::docs::session::{self, Session};
use cowork_office::docs::{fit_file_kind, to_docx};
use cowork_office::slides::{Deck, SlideRef};
use cowork_protocol::file_change::FileChangeVersion;
use cowork_protocol::office::{OfficeSaveParams, OfficeSnapshot};
use data_encoding::BASE64;
use rune::{El, Key, KeyEvent, Tx, Waker};
use rune_kit::Kit;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::actions::{Action, ChatAction, NativeAction, ShellAction};
use crate::native::dialogs::build_save_canvas_dialog;
use crate::router::ViewId;
use crate::state::{
    AppState, FilePreviewState, NotificationRecord, NotificationTone, PreviewImage,
    is_presentation_preview_path,
};
use crate::theme::ThemeTokens;
use crate::views::preview::pdf::waker_for;
use crate::views::shell::side_tabs::{self, SideTab};

pub(crate) use slides::Copied as CopiedSlides;
pub(super) use slides::PLAY;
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

/// A file that was opened in the background.
enum Opened {
    Word(Box<Session>, Option<older::Old>),
    Slides(Box<Deck>, Vec<SlideRef>, Option<older::Old>),
}

/// An edited file being packed for saving.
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
    /// Set while the open file has an old format, so that saving makes a new one.
    old: Option<older::Old>,
    /// The document was opened from an old format. It can still hold macros that the file it was
    /// saved to does not keep, so each save leaves them out again.
    is_converted: bool,
    version: Option<FileChangeVersion>,
    word: Option<Box<word::Word>>,
    opening: Option<Receiver<Result<Opened, String>>>,
    encoding: Option<Encoding>,
    /// The revision of the Word document that was sent to be saved.
    sent: u64,
    /// The slide to show, also in the preview afterwards.
    page: usize,
    pending: Option<u64>,
    error: Option<String>,
    leave: Option<Leave>,
    /// The video or sound to play once the presentation is open.
    play: Option<String>,
    stale: bool,
    needs_refresh: bool,
    /// The file changed on disk since it was last compared with the open document.
    noticed: bool,
    /// The request that reads the file again to compare it.
    looking: Option<u64>,
    /// The newer version of the file, while it is being opened.
    newer: Option<(FileChangeVersion, Receiver<Result<Opened, String>>)>,
    /// Which name next to an older file is being saved to, or 0 for a name someone chose.
    beside: u32,
    /// What happened last, such as "Saved", until the next edit.
    outcome: &'static str,
}

impl OfficeEditor {
    pub(crate) fn preview_changed(&mut self) {
        // The watcher reports metadata while Office versions identify content.
        // An own-write event can race the save reply, so [`look`] compares the content.
        self.noticed = true;
        if !self.busy() {
            self.needs_refresh = true;
        }
    }
    /// Keeps the edits next to a file that is different now, and says so.
    fn warn(&mut self) {
        self.newer = None;
        self.stale = true;
        self.error =
            Some("Another program changed this file. Your unsaved changes are still here.".into());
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
    /// Whether leaving now would lose edits, or interrupt a save.
    fn has_edits(&self) -> bool {
        self.dirty()
            || (self.version.is_some() && (self.pending.is_some() || self.encoding.is_some()))
    }
}

/// Runs slow work on a thread of its own, or at once in a scene, which has no later frame.
fn background<T: Send + 'static>(
    now: bool,
    waker: Option<Waker>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let (send, receive) = mpsc::channel();
    if now {
        let _ = send.send(work());
        return receive;
    }
    // Without a thread the sender is dropped, which the receiver reports as lost work.
    let _ = std::thread::Builder::new()
        .name("cowork-office".into())
        .spawn(move || {
            let _ = send.send(work());
            if let Some(waker) = waker {
                waker();
            }
        });
    receive
}

/// The result of finished work, taken out of its slot. `Err` when the work was lost.
fn finished<T>(job: &mut Option<Receiver<T>>) -> Option<Result<T, ()>> {
    let result = match job.as_ref()?.try_recv() {
        Ok(value) => Ok(value),
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => Err(()),
    };
    *job = None;
    Some(result)
}

fn is_word(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".docx") || lower.ends_with(".docm")
}

/// Whether the slide editor can open the file. Some names are only known to be a presentation's
/// once the file was looked at.
fn is_deck(p: &FilePreviewState) -> bool {
    is_presentation_preview_path(&p.path) || p.presentation.is_some()
}

pub(crate) fn editable(p: &FilePreviewState) -> bool {
    // One that only shows as text, or not at all, can't be edited.
    let has_pages = matches!(p.image, Some(PreviewImage::Word(_)));
    is_word(&p.path)
        || (older::is_word(&p.path) && (has_pages || p.truncated))
        || is_deck(p)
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
    let slides = is_deck(p);
    if !is_word(&path) && !older::is_word(&path) && !slides {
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

/// Opens the previewed presentation and plays a video or sound on the slide in view.
pub(crate) fn play(s: &mut AppState, shape: &str) {
    start(s);
    if let Some(e) = s.preview_ui.office.as_deref_mut() {
        e.play = Some(shape.to_owned());
    }
}

fn save(s: &mut AppState, save_as: Option<String>) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let is_old = e.old.is_some();
    if e.busy() || e.version.is_none() || (save_as.is_none() && !is_old && !e.dirty()) {
        return;
    }
    if save_as.is_none()
        && let Some(old) = &mut e.old
    {
        if !old.ask() {
            save_beside(s);
        }
        return;
    }
    e.old.as_mut().map(older::Old::stop_asking);
    e.beside = 0;
    pack(s, save_as);
}

/// Saves an old file as a new one next to it.
fn save_beside(s: &mut AppState) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let Some(old) = e.old.as_ref().filter(|_| !e.busy()) else {
        return;
    };
    let path = old.new_path(&e.path, 1);
    e.beside = 1;
    pack(s, Some(path));
}

/// Packs the edited file on a worker, and typing can go on. [`poll`] sends the result.
fn pack(s: &mut AppState, save_as: Option<String>) {
    let (now, waker) = (s.scene_mode, waker_for(s));
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let name = save_as.clone().unwrap_or_else(|| e.path.clone());
    let is_converted = e.is_converted;
    type Pack = Box<dyn FnOnce() -> Result<Vec<u8>, String> + Send>;
    let pack: Pack = if let Some(deck) = e.deck.as_deref_mut() {
        let deck = deck.snapshot();
        Box::new(move || {
            if is_converted {
                let mut deck = Deck::clone(&deck);
                deck.fit_file_kind(&name)?;
                return deck.save();
            }
            deck.save()
        })
    } else if let Some(word) = e.word.as_deref() {
        e.sent = word.session().revision();
        let document = word.session().snapshot();
        Box::new(move || {
            let bytes = session::save(document)?;
            if is_converted {
                return fit_file_kind(bytes, &name);
            }
            Ok(bytes)
        })
    } else {
        return;
    };
    e.encoding = Some(Encoding {
        save_as,
        file: Some(background(now, waker, move || {
            let bytes = pack()?;
            if bytes.len() > MAX_FILE_BYTES {
                return Err("This file is larger than 28 MB, which is too large to save here. Remove or shrink some pictures.".into());
            }
            Ok(BASE64.encode(&bytes))
        })),
    });
}

/// Asks the workspace to save the edited file.
fn send(s: &mut AppState, save_as: Option<String>, file: String) {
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
            file: Some(file),
        });
    let id = request.and_then(|r| s.send_ws_typed(&workspace, SAVE, &r, false));
    if let Some(e) = s.preview_ui.office.as_deref_mut() {
        e.pending = id;
        e.error = id
            .is_none()
            .then(|| "Could not prepare these edits for saving.".into());
    }
}

/// Reads the open file again after another program may have changed it.
pub(crate) fn look(s: &mut AppState) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let is_waiting = e.busy() || e.looking.is_some() || e.newer.is_some();
    if !e.noticed || is_waiting || e.version.is_none() {
        return;
    }
    e.noticed = false;
    let (workspace, path) = (e.workspace.clone(), e.path.clone());
    let Some(ws) = s.workspaces.iter().find(|w| w.id == workspace) else {
        return;
    };
    let request = json!({"cwd": ws.path, "path": path, "includeFile": true});
    let id = s.send_ws_request(&workspace, OPEN, request, false);
    if let Some(e) = s.preview_ui.office.as_deref_mut() {
        e.looking = Some(id);
    }
}

/// Puts the newer version of the file in place of the open one, which had no unsaved edits.
fn renew(s: &mut AppState, tx: &mut Tx) -> bool {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return false;
    };
    if e.newer.is_some() && e.dirty() {
        e.warn();
        return true;
    }
    if e.busy() || e.deck.as_deref().is_some_and(slides::DeckEditor::is_in_use) {
        return false;
    }
    let Some((version, file)) = e.newer.take() else {
        return false;
    };
    let mut job = Some(file);
    let Some(opened) = finished(&mut job) else {
        e.newer = job.map(|file| (version, file));
        return false;
    };
    let opened = opened.unwrap_or_else(|()| Err("Could not open this document.".into()));
    let shown = match (opened, e.word.as_deref_mut(), e.deck.as_deref_mut()) {
        (Ok(Opened::Word(session, old)), Some(word), _) => {
            e.old = old;
            word.renew(*session)
        }
        (Ok(Opened::Slides(deck, slides, old)), _, Some(open)) => {
            open.renew(*deck, slides);
            e.old = old;
            Ok(())
        }
        (Ok(_), ..) => return false,
        (Err(problem), ..) => Err(problem),
    };
    if let Err(problem) = shown {
        e.stale = true;
        e.error = Some(format!("Another program changed this file. {problem}"));
        return true;
    }
    e.is_converted = e.old.is_some();
    e.version = Some(version);
    e.stale = false;
    e.error = None;
    e.outcome = "Updated from disk";
    slides::start(s);
    word::refresh(s, tx);
    look(s);
    true
}

/// Opens an Office file. Slow for a long one.
fn open_file(file: &str, path: &str, is_deck: bool) -> Result<Opened, String> {
    let bytes = BASE64
        .decode(file.as_bytes())
        .map_err(|_| "Could not read this document from the workspace.")?;
    if is_deck {
        let (deck, old) = older::open_slides(&bytes, path)?;
        let slides = deck.slides()?;
        return Ok(Opened::Slides(Box::new(deck), slides, old));
    }
    // Comments and changes carry the name of whoever is signed in to this computer.
    let author = ["USER", "USERNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .unwrap_or_else(|| "Cowork".into());
    let converted = to_docx(&bytes).transpose()?;
    let is_old = converted.is_some() || older::is_word(path);
    let (bytes, left_out) = converted.map_or((bytes, Vec::new()), |c| (c.bytes, c.notes));
    let session = Session::open(&bytes, &author)?;
    let old = is_old.then(|| older::Old::new(left_out, session.docx().has_macros()));
    Ok(Opened::Word(Box::new(session), old))
}

/// Shows a file that was opened in the background. Returns whether one was ready.
fn finish_opening(s: &mut AppState) -> bool {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return false;
    };
    let Some(opened) = finished(&mut e.opening) else {
        return false;
    };
    match opened.unwrap_or_else(|()| Err("Could not open this document.".into())) {
        Ok(Opened::Word(session, old)) => {
            e.is_converted = old.is_some();
            e.old = old;
            e.word = Some(word::Word::editor(*session));
        }
        Ok(Opened::Slides(deck, slides, old)) => {
            e.is_converted = old.is_some();
            e.old = old;
            e.deck = Some(Box::new(slides::DeckEditor::new(*deck, slides, e.page)));
            let play = e.play.take();
            locate(s);
            slides::start(s);
            if let Some(shape) = play {
                slides::play(s, &shape);
            }
        }
        Err(problem) => {
            e.version = None;
            e.error = Some(problem);
        }
    }
    true
}

/// Takes in work that finished in the background.
pub(crate) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let mut changed = slides::poll(s, tx) | word::poll(s, tx) | renew(s, tx);
    let has_opened = finish_opening(s);
    changed |= has_opened;
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return changed;
    };
    if has_opened && e.word.is_some() {
        tx.focus_when_shown("office-pages", false);
    }
    let packed = e.encoding.as_mut().and_then(|j| finished(&mut j.file));
    if let Some(packed) = packed
        && let Some(job) = e.encoding.take()
    {
        match packed.unwrap_or_else(|()| Err("Could not prepare this file for saving.".into())) {
            Ok(file) => send(s, job.save_as, file),
            Err(problem) => {
                e.leave = None;
                e.error = Some(problem);
                look(s);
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
    let suggested = match &e.old {
        Some(old) => old.new_path(&source, 1),
        None => source.clone(),
    };
    let mut opts = build_save_canvas_dialog(Path::new(&suggested));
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
    if e.has_edits() {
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
            .is_some_and(OfficeEditor::has_edits)
    }

    /// Holds back an action that would close or replace the open file while an editor has changes
    /// that are not saved. Everything that takes a file out of the preview pane has to go through
    /// here, or the changes are lost.
    pub(crate) fn defer_editor_navigation(&mut self, action: &Action) -> bool {
        // An edited PDF stays with its side tab, and only closing that loses its changes.
        let (drops_file, drops_pdf) = match action {
            Action::Shell(ShellAction::CloseFilePreview | ShellAction::OpenFilePreview(_))
            | Action::Native(NativeAction::LoadFilePreview { .. })
            | Action::Chat(ChatAction::OpenCanvasDocument { .. }) => (true, true),
            Action::Shell(ShellAction::SelectSideTab(tab)) => {
                (side_tabs::replaces_open_file(self, tab), false)
            }
            Action::Shell(ShellAction::CloseSideTab(tab)) => (
                side_tabs::is_open_file(self, tab),
                matches!(tab, SideTab::File { .. }),
            ),
            Action::Native(NativeAction::RemoveWorkspace(id)) => {
                let open = self.active_file_preview.as_ref();
                let is_inside = open.is_some_and(|p| p.workspace_id == *id);
                (is_inside, is_inside)
            }
            _ => return false,
        };
        if drops_file && !self.can_leave_sheet() {
            if !self.after_sheet_is_saved(action) {
                self.show_unsaved_file();
            }
            return true;
        }
        if drops_pdf && self.defer_pdf_navigation(action) {
            if drops_file {
                self.show_unsaved_file();
            }
            return true;
        }
        if drops_file {
            if self.office_has_edits() {
                request_leave(self, Leave::Navigate(Box::new(action.clone())));
                self.show_unsaved_file();
                return true;
            }
            self.preview_ui.office = None;
        }
        false
    }

    /// Brings the file that has unsaved changes into view, or says where it is.
    fn show_unsaved_file(&mut self) {
        let is_shown = side_tabs::show_open_file(self);
        if is_shown && self.nav.current().view != ViewId::Settings {
            return;
        }
        let Some(open) = self.active_file_preview.as_ref() else {
            return;
        };
        let name = open.path.rsplit(['/', '\\']).next().unwrap_or(&open.path);
        let workspace = self.workspaces.iter().find(|w| w.id == open.workspace_id);
        let place = workspace.map_or(String::new(), |w| format!(" It is open in {}.", w.name));
        self.push_toast(NotificationRecord {
            key: "unsaved-file".into(),
            title: format!("{name} has changes that are not saved"),
            description: Some(format!("Save or discard them first.{place}")),
            tone: NotificationTone::Warning,
            ..Default::default()
        });
    }

    /// Keeps the open editor when its file gets another name.
    pub(crate) fn rename_open_file(&mut self, new_path: &str) {
        if let Some(e) = self.preview_ui.office.as_deref_mut() {
            e.path = new_path.to_owned();
        }
        self.rename_sheet_file(new_path);
        self.preview_ui.active_path = new_path.to_owned();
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
        if self.finish_looking(workspace, id, &result) {
            return true;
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
        // The name next to an older file is taken, so its edits go under the next one.
        let taken = method == SAVE
            && result.is_ok_and(|v| v["ok"] == false && v["error"]["kind"] == "conflict");
        if taken
            && let Some(number) = older::next_name(e)
            && let Some(old) = &e.old
        {
            let name = old.new_path(&e.path, number);
            e.beside = number;
            pack(self, Some(name));
            return true;
        }
        let parsed = result.and_then(|v| {
            if v["ok"] != true {
                if let Some(kind) = v["error"]["kind"].as_str() {
                    // A new file for an old one only conflicts with the name it wants.
                    e.stale |= e.old.is_none()
                        && matches!(kind, "conflict" | "file_changed" | "version_conflict");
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
                look(self);
                return true;
            }
        };
        let saved = method == SAVE;
        let path = snapshot.path.clone();
        let (mut moved, mut replaced) = (None, None);
        if saved && path != e.path {
            let before = std::mem::replace(&mut e.path, path.clone());
            moved = Some(before.clone());
            replaced = e.old.take().map(|_| before);
            if let Some(p) = self.active_file_preview.as_mut() {
                p.path = path.clone();
                p.title = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_owned();
                self.preview_ui.active_path = path.clone();
            }
        }
        e.version = Some(snapshot.version);
        // What was read before belongs to an older version, or to the file this is a copy of.
        e.looking = None;
        e.newer = None;
        e.stale = false;
        e.error = None;
        if !saved {
            let file = snapshot.file.unwrap_or_default();
            let is_deck = e.slides;
            e.opening = Some(background(now, waker, move || {
                open_file(&file, &path, is_deck)
            }));
            return true;
        }
        e.outcome = "Saved";
        if let Some(word) = e.word.as_deref_mut() {
            word.session_mut().mark_saved(e.sent);
        }
        if let Some(deck) = e.deck.as_deref_mut() {
            deck.accept_saved();
            locate(self);
            slides::start(self);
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
        if let Some(before) = moved {
            self.follow_in_tabs(&before, &path);
        }
        if let Some(before) = replaced {
            older::tell_saved(self, &before, &path);
        }
        look(self);
        true
    }

    /// Shows the tab of a file that was saved under a new name. The tab of the old one would show
    /// the editor beside the main area, where it is already.
    fn follow_in_tabs(&mut self, before: &str, path: &str) {
        let active = self.shell_ui.active_side_tab.as_ref();
        if active.is_some_and(|tab| matches!(tab, SideTab::File { path, .. } if path == before))
            && let Some(open) = self.active_file_preview.as_ref().filter(|p| p.path == path)
        {
            let title = open.title.clone();
            side_tabs::open_file_tab(self, path.to_owned(), title);
        }
    }

    /// Takes the answer to [`look`]. False when the answer is to another request.
    fn finish_looking(&mut self, workspace: &str, id: u64, result: &Result<&Value, &str>) -> bool {
        let (now, waker) = (self.scene_mode, waker_for(self));
        let Some(e) = self
            .preview_ui
            .office
            .as_deref_mut()
            .filter(|e| e.looking == Some(id) && e.workspace == workspace)
        else {
            return false;
        };
        e.looking = None;
        // A save under way changes the version to compare with.
        if e.busy() {
            e.noticed = true;
            return true;
        }
        // A file that is gone or half written is reported by the next save, or changes again.
        let snapshot = result
            .ok()
            .filter(|v| v["ok"] == true)
            .and_then(|v| OfficeSnapshot::deserialize(v).ok())
            .filter(|new| new.content.kind == if e.slides { "slides" } else { "word" });
        let is_newer = snapshot.as_ref().is_some_and(|new| {
            e.version
                .as_ref()
                .is_none_or(|v| v.fingerprint != new.version.fingerprint)
        });
        if let Some(new) = snapshot.filter(|_| is_newer) {
            if e.dirty() {
                e.warn();
            } else {
                let file = new.file.unwrap_or_default();
                let is_deck = e.slides;
                let path = e.path.clone();
                let work = move || open_file(&file, &path, is_deck);
                e.newer = Some((new.version, background(now, waker, work)));
            }
        }
        look(self);
        true
    }
}

pub(crate) fn done(s: &mut AppState) {
    request_leave(s, Leave::Preview);
}
pub(crate) fn escape(s: &mut AppState) {
    let is_asking =
        s.preview_ui.office.as_deref().is_some_and(|e| {
            e.leave.is_some() || e.old.as_ref().is_some_and(older::Old::is_asking)
        });
    if !is_asking && slides::escape(s) {
        return;
    }
    if let Some(e) = s.preview_ui.office.as_deref_mut()
        && !e.old.as_mut().is_some_and(older::Old::stop_asking) | e.leave.take().is_some()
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

/// Tells an open presentation where it is, since it can link to files beside it.
fn locate(s: &mut AppState) {
    let Some(e) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let workspace = s.workspaces.iter().find(|w| w.id == e.workspace);
    if let (Some(deck), Some(workspace)) = (e.deck.as_deref_mut(), workspace) {
        deck.locate(&workspace.path, &e.path);
    }
}

/// Opens the previewed presentation in the editor without a workspace connection, for scenes.
pub(crate) fn open_sample(s: &mut AppState, bytes: &[u8]) {
    start(s);
    answer_open(s, bytes);
    if let Ok(pose) = std::env::var("COWORK_SCENE_SLIDES") {
        // Saving an old file with macros asks about them.
        if pose == "save" {
            save(s, None);
        }
        slides::pose(s, &pose);
    }
}

/// Answers a request to open a presentation as the workspace does.
fn answer_open(s: &mut AppState, bytes: &[u8]) {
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
    finish_opening(s);
}

/// Menus and the slide show, which cover more than the preview pane.
pub(crate) fn push_overlays(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let office = s.preview_ui.office.as_deref();
    if let Some(deck) = office.and_then(|e| e.deck.as_deref()) {
        slides::menus(s, deck, k, t, layer);
        layer.extend(slides::show(deck, t));
    }
}
