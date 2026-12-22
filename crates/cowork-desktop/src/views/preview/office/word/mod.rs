//! A Word document on screen: real pages, and, when it is being edited, a caret in them. The same
//! view shows a file preview, where it only selects, copies, and searches.

mod bar;
pub(crate) mod example;
mod input;
mod pages;
mod panels;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, Weak};

use cowork_office::docs::edit::Tracked;
use cowork_office::docs::session::{Match, Session};
use rune::{El, TextEdit, Tx, Waker, col};
use rune_kit::{Kit, Spinner};

pub(in crate::views) use bar::push_overlays;
pub(crate) use input::on_ime;
pub(super) use panels::editor;

use super::finished;
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::hairline;
use crate::views::preview::pdf::waker_for;

/// Which open document a handler belongs to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Slot {
    Editor,
    Preview(u64),
}

impl Slot {
    fn key(self, part: &str) -> String {
        match self {
            Self::Editor => format!("office-{part}"),
            Self::Preview(id) => format!("word-{id}-{part}"),
        }
    }

    fn get(self, s: &AppState) -> Option<&Word> {
        match self {
            Self::Editor => s.preview_ui.office.as_deref()?.word.as_deref(),
            Self::Preview(id) => s.preview_ui.word.iter().find(|w| w.preview == id),
        }
    }

    fn get_mut(self, s: &mut AppState) -> Option<&mut Word> {
        match self {
            Self::Editor => s.preview_ui.office.as_deref_mut()?.word.as_deref_mut(),
            Self::Preview(id) => s.preview_ui.word.iter_mut().find(|w| w.preview == id),
        }
    }
}

/// A Word file read for a preview. The view takes the document out when it first appears.
#[derive(Clone)]
pub struct WordPreview(Arc<ReadFile>);

struct ReadFile {
    id: u64,
    session: Mutex<Option<Session>>,
    /// What was left out of a file of another format.
    note: Option<String>,
}

impl WordPreview {
    /// Slow for a long document. Call it from a background thread.
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        Self::with_note(bytes, None)
    }

    /// Opens a .doc, .rtf, or .odt file. `None` for any other format.
    pub fn open_converted(bytes: &[u8]) -> Option<Result<Self, String>> {
        let converted = cowork_office::docs::to_docx(bytes)?;
        Some(converted.and_then(|c| {
            Self::with_note(&c.bytes, (!c.notes.is_empty()).then(|| c.notes.join(" ")))
        }))
    }

    fn with_note(bytes: &[u8], note: Option<String>) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let session = Session::open(bytes, "")?;
        Ok(Self(Arc::new(ReadFile {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            session: Mutex::new(Some(session)),
            note,
        })))
    }
}

impl PartialEq for WordPreview {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

impl fmt::Debug for WordPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WordPreview({})", self.0.id)
    }
}

/// A picture file to add: its name and content.
type Picture = (String, Arc<[u8]>);

#[derive(Default)]
struct Find {
    query: TextEdit,
    with: TextEdit,
    found: Vec<Match>,
    at: usize,
    /// What `found` belongs to.
    of: (String, u64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Menu {
    Style,
    Font,
    Size,
    Color,
    Highlight,
    Align,
    Insert,
    NewTable,
    Table,
    Review,
    Zoom,
    Context([f32; 2]),
}

/// A comment being written: a new one, or an answer to another.
struct Draft {
    answers: Option<String>,
    text: TextEdit,
}

pub(crate) struct Word {
    session: Session,
    preview: u64,
    file: Weak<ReadFile>,
    editable: bool,
    view: pages::View,
    focused: bool,
    composing: Option<String>,
    menu: Option<Menu>,
    find: Option<Find>,
    link: Option<TextEdit>,
    draft: Option<Draft>,
    /// The tracked changes of an edited document, and the revision they were read at.
    changes: Vec<Tracked>,
    changes_of: u64,
    /// Whether the user opened or closed the comments and changes. Without a choice they show if
    /// there are comments, or if the file came with changes.
    comments: Option<bool>,
    came_with_changes: bool,
    /// The width around the pages, once it is known.
    wide: Option<f32>,
    active_comment: Option<String>,
    /// The caret is on a page that is not laid out yet.
    reveal_later: bool,
    table_size: [usize; 2],
    problem: Option<String>,
    picture: Option<Receiver<Result<Picture, String>>>,
}

impl Word {
    fn new(session: Session, editable: bool) -> Self {
        let changes = if editable {
            session.changes()
        } else {
            Vec::new()
        };
        Self {
            came_with_changes: !changes.is_empty(),
            changes,
            changes_of: session.revision(),
            session,
            preview: 0,
            file: Weak::new(),
            editable,
            view: pages::View::default(),
            focused: editable,
            composing: None,
            menu: None,
            find: None,
            link: None,
            draft: None,
            comments: None,
            wide: None,
            active_comment: None,
            reveal_later: false,
            table_size: [0, 0],
            problem: None,
            picture: None,
        }
    }

    pub(super) fn editor(session: Session) -> Box<Self> {
        Box::new(Self::new(session, true))
    }

    /// Shows what another program wrote over the file.
    pub(super) fn renew(&mut self, session: Session) -> Result<(), String> {
        self.came_with_changes |= !session.changes().is_empty();
        self.session.renew(session)
    }

    pub(super) fn session(&self) -> &Session {
        &self.session
    }

    pub(super) fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    #[cfg(test)]
    pub(in crate::views::preview) fn text(&self) -> String {
        let pages = self.session.pages();
        let pages = (0..pages.len()).filter_map(|i| pages.page(i));
        pages.map(|p| p.page.text() + "\n").collect()
    }

    fn comments_shown(&self) -> bool {
        self.comments
            .unwrap_or_else(|| self.came_with_changes || !self.session.comments().is_empty())
    }

    /// Closes the topmost thing that is open. False when nothing is.
    pub(super) fn close_one(&mut self) -> bool {
        self.menu.take().is_some()
            || self.link.take().is_some()
            || self.draft.take().is_some()
            || self.find.take().is_some()
    }

    /// Searches again when the words or the document changed.
    fn search(&mut self) {
        let Some(find) = &mut self.find else {
            return;
        };
        let of = (find.query.text.clone(), self.session.revision());
        if find.of != of {
            find.found = self.session.matches(&of.0);
            find.at = find.at.min(find.found.len().saturating_sub(1));
            find.of = of;
        }
    }

    fn note_changes(&mut self) {
        let revision = self.session.revision();
        if self.editable && self.changes_of != revision {
            self.changes = self.session.changes();
            self.changes_of = revision;
        }
    }

    fn note_comment(&mut self) {
        let caret = self.session.caret();
        self.active_comment = caret.and_then(|at| {
            let y = at.rect.y + at.rect.h / 2.;
            self.session
                .comments_on(at.page)
                .into_iter()
                .find(|(_, area)| {
                    (area.x..=area.x + area.w).contains(&at.rect.x)
                        && (area.y..=area.y + area.h).contains(&y)
                })
                .map(|(id, _)| id)
        });
    }

    /// Asks for what is in view to be drawn, and to be told when a long document has more pages.
    /// `now` waits for all of it.
    fn draw(&mut self, now: bool, waker: Option<Waker>) {
        self.session.set_waker(waker.clone());
        if now {
            self.session.finish_pages();
        } else {
            self.session.take_pages();
        }
        self.view.ask(&self.session, now, waker);
    }

    /// Whether the caret was on a page that was not laid out, and now can be shown.
    fn is_revealed(&self) -> bool {
        self.reveal_later && self.session.caret().is_some()
    }

    /// Takes in pages and drawings that are done. False when there are none.
    fn land(&mut self, waker: Option<&Waker>) -> bool {
        let has_pages = self.session.take_pages();
        if has_pages {
            self.view.ask(&self.session, false, waker.cloned());
        }
        self.view.land() || has_pages
    }
}

/// After any change: search again, draw what changed, and keep the caret in sight.
fn settle(s: &mut AppState, slot: Slot, reveal: bool, tx: &mut Tx) {
    let (now, waker) = (s.scene_mode, waker_for(s));
    let Some(word) = slot.get_mut(s) else {
        return;
    };
    word.search();
    word.note_comment();
    word.note_changes();
    word.draw(now, waker);
    let caret = word.session.caret().filter(|_| reveal);
    word.reveal_later = reveal && caret.is_none();
    if let Some(caret) = caret {
        word.view
            .reveal(word.session.pages(), &caret, slot.key("pages"), tx);
    }
    tx.instant();
}

/// Draws the open document again after it was replaced.
pub(super) fn refresh(s: &mut AppState, tx: &mut Tx) {
    if let Some(word) = Slot::Editor.get_mut(s) {
        word.composing = None;
        settle(s, Slot::Editor, false, tx);
    }
}

/// Applies a change to the document being edited. A refused one leaves it as it was and says why.
fn edit(s: &mut AppState, tx: &mut Tx, change: impl FnOnce(&mut Session) -> Result<(), String>) {
    let Some(editor) = s.preview_ui.office.as_deref_mut() else {
        return;
    };
    let Some(word) = editor.word.as_deref_mut() else {
        return;
    };
    word.composing = None;
    let before = word.session.revision();
    word.session
        .set_date(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string());
    word.problem = change(&mut word.session).err();
    if word.session.revision() != before {
        editor.outcome = "";
    }
    settle(s, Slot::Editor, true, tx);
}

/// [`edit`] for a button or a menu row, which gives the keyboard back to the pages.
fn choose(s: &mut AppState, tx: &mut Tx, change: impl FnOnce(&mut Session) -> Result<(), String>) {
    if let Some(word) = Slot::Editor.get_mut(s) {
        word.menu = None;
    }
    edit(s, tx, change);
    tx.focus(Slot::Editor.key("pages"), false);
}

/// Takes in finished drawings, files, and pictures.
pub(crate) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let mut changed = false;
    let waker = waker_for(s);
    s.preview_ui.word.retain(|w| w.file.strong_count() > 0);
    let mut reveal = Vec::new();
    for word in &mut s.preview_ui.word {
        changed |= word.land(waker.as_ref());
        reveal.extend(word.is_revealed().then_some(Slot::Preview(word.preview)));
    }
    if let Some(word) = Slot::Editor.get_mut(s) {
        changed |= word.land(waker.as_ref());
        reveal.extend(word.is_revealed().then_some(Slot::Editor));
    }
    for slot in reveal {
        settle(s, slot, true, tx);
    }
    let Some(word) = Slot::Editor.get_mut(s) else {
        return changed;
    };
    if let Some(picture) = finished(&mut word.picture) {
        match picture.unwrap_or_else(|()| Err("Could not read this picture.".into())) {
            Ok((name, bytes)) => edit(s, tx, |doc| doc.insert_picture(&name, bytes)),
            Err(problem) => word.problem = Some(problem),
        }
        changed = true;
    }
    changed
}

/// The read-only pages of a file preview.
pub(crate) fn preview(s: &AppState, file: &WordPreview, k: &Kit, t: &ThemeTokens) -> El {
    let slot = Slot::Preview(file.0.id);
    let pane = col().w_full().h_full().min_w(0.).min_h(0.);
    let Some(word) = slot.get(s) else {
        let file = Arc::clone(&file.0);
        return pane
            .key(slot.key("opening"))
            .center()
            .on_layout_tx(move |s: &mut AppState, [_, _, w, _], tx| {
                let session = file
                    .session
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(session) = session {
                    let mut word = Word::new(session, false);
                    word.preview = file.id;
                    // Rune soon stops reporting layouts that follow from each other, so the
                    // comments have to be in the right place from the start.
                    word.wide = Some(w);
                    word.file = Arc::downgrade(&file);
                    word.problem.clone_from(&file.note);
                    s.preview_ui.word.push(word);
                }
                tx.instant();
            })
            .child(Spinner::new().size(18.).color(t.accent).build(k));
    };
    let mut pane = pane
        .key("file-preview-word")
        .child(bar::preview_bar(word, slot, k, t))
        .child(hairline(t));
    if let Some(find) = &word.find {
        pane = pane.child(panels::find_bar(find, slot, false, k, t));
    }
    if let Some(note) = &word.problem {
        pane = pane.child(panels::problem_row(note, slot, k, t));
    }
    pane.child(panels::beside(s, word, slot, k, t))
}
