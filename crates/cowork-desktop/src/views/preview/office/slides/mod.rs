//! The slide editor. It holds the whole presentation, so every change, undo step, and picture
//! comes from `cowork_office` in this process. The workspace only opens and saves the file.
mod canvas;
mod clipboard;
mod effects;
mod keys;
mod media;
mod rich;
mod show;
#[cfg(test)]
mod tests;
mod view;
mod worker;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use cowork_office::slides::{
    Deck, Files, Look, Motion, ParagraphLook, ShapeBox, SlideRef, Source, Words, WordsOf,
};
use rune::{Cursor, Mark, MarkRange, TextEdit, Tx, Waker, edit::Block};
use serde_json::{Value, json};

use self::canvas::Gesture;
use self::effects::{Panel, Rehearsal};
use self::media::{Finding, Place, Preview};
use self::show::Show;
use self::view::Menu;
use self::worker::{Goal, Load, Loaded, Picture, Want, Worker};
use super::{MAX_FILE_BYTES, OfficeEditor};
use crate::state::AppState;
use crate::views::preview::pdf::waker_for;

pub(crate) use clipboard::Copied;
pub(super) use keys::{escape, handle_key};
pub(super) use show::show;
pub(in crate::views::preview) use view::PLAY;
pub(super) use view::{menus, render};

const MAX_UNDO: usize = 100;
const THUMB_PIXELS: u32 = 264;
/// Slides around those in view in the list that have a picture ready, and that keep theirs.
const THUMBS_AHEAD: usize = 12;
const THUMBS_KEPT: usize = 60;

/// The presentation at one moment. Undo keeps these, and they share everything unchanged.
#[derive(Clone)]
struct State {
    deck: Arc<Deck>,
    slides: Arc<Vec<SlideRef>>,
    /// Which version of each slide this is, for reusing pictures.
    stamps: HashMap<String, u64>,
    mark: u64,
}

struct Step {
    state: State,
    slide: String,
    selected: Vec<String>,
    tag: &'static str,
}

/// What a change can alter: the slide on screen, or how any slide looks.
#[derive(Clone, Copy, PartialEq)]
enum Reach {
    Slide,
    Deck,
}

/// Text being edited in place.
struct Typing {
    of: WordsOf,
    words: Words,
    edit: TextEdit,
    before: String,
    /// Where each character of `before` came from.
    sources: Vec<Source>,
    /// The text box goes away again when nothing is typed.
    is_new: bool,
}

/// What moves on a slide, and which version of the slide that is.
struct SlideMotion {
    slide: String,
    stamp: Option<u64>,
    motion: Motion,
}

pub(super) struct DeckEditor {
    now: State,
    undo: Vec<Step>,
    redo: Vec<Step>,
    saved: u64,
    sent: Option<u64>,
    last_stamp: u64,
    slide: String,
    /// Several slides chosen in the list. They count while the open slide is one of them.
    picked: Vec<String>,
    selected: Vec<String>,
    typing: Option<Typing>,
    notes: TextEdit,
    notes_before: String,
    gesture: Option<Gesture>,
    cursor: Cursor,
    main: Option<Picture>,
    thumbs: HashMap<String, Picture>,
    /// The slides in view in the list.
    rows: Range<usize>,
    asked: Option<Want>,
    asked_thumbs: HashMap<String, (u64, usize)>,
    worker: Worker,
    view_width: f32,
    show_width: f32,
    scale: f32,
    menu: Option<Menu>,
    error: Option<String>,
    show: Option<Box<Show>>,
    /// Every transition side by side, for a scene.
    gallery: Option<Box<show::Gallery>>,
    /// Where files that the presentation links to are.
    place: Place,
    motion: Option<SlideMotion>,
    finding: Option<Finding>,
    preview: Option<Preview>,
    panel: Panel,
    rehearsal: Option<Rehearsal>,
}

fn identity(text: &str) -> Vec<Source> {
    text.char_indices()
        .map(|(at, _)| Source { at, is_old: true })
        .collect()
}

/// Follows an edit from `before` to `after`, which left the caret at the byte `caret`. New
/// characters look like the one before them, or at the start of a line like the one after them.
fn follow(before: &str, sources: &[Source], after: &str, caret: usize) -> Vec<Source> {
    let old: Vec<char> = before.chars().collect();
    let new: Vec<char> = after.chars().collect();
    let shorter = old.len().min(new.len());
    let same_end = |most: usize| {
        (0..most)
            .take_while(|&i| old[old.len() - 1 - i] == new[new.len() - 1 - i])
            .count()
    };
    // Of several equal letters in a row, the caret tells which one is new or gone.
    let right = after.get(caret..).map_or(0, |rest| rest.chars().count());
    let most = shorter - same_end(right.min(shorter));
    let head = (0..most).take_while(|&i| old[i] == new[i]).count();
    let tail = same_end(shorter - head);
    let at = match (head.checked_sub(1), sources.get(head)) {
        (Some(last), _) if new[last] != '\n' => sources[last].at,
        (_, Some(next)) => next.at,
        // The text ends with an empty line.
        (Some(last), None) => sources[last].at + usize::from(sources[last].is_old),
        (None, None) => 0,
    };
    let added = Source { at, is_old: false };
    let mut out = sources[..head].to_vec();
    out.resize(new.len() - tail, added);
    out.extend_from_slice(&sources[old.len() - tail..]);
    out
}

fn text_field(words: &Words) -> TextEdit {
    let first = words.look_at(0..0);
    let mut marks = Vec::new();
    for (range, look) in &words.runs {
        for (on, mark) in [
            (look.bold, Mark::Bold),
            (look.italic, Mark::Italic),
            (look.underline, Mark::Underline),
            (look.strike, Mark::Strike),
        ] {
            if on {
                marks.push(MarkRange::new(range.clone(), mark));
            }
        }
        if look.color != first.color {
            let c = look.color;
            let hex = format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
            marks.push(MarkRange::new(range.clone(), Mark::Color(hex)));
        }
    }
    // Lines after a break inside a paragraph have no bullet of their own.
    let mut from = 0;
    let blocks = words
        .text
        .split('\n')
        .map(|line| {
            let paragraph = words.paragraphs.iter().find(|p| p.range.start == from);
            from += line.len() + 1;
            match paragraph.filter(|p| p.has_bullet) {
                Some(p) if p.is_numbered => Block::Numbered(p.level.min(5) as u8 - 1),
                Some(p) => Block::Bullet(p.level.min(5) as u8 - 1),
                None => Block::Paragraph,
            }
        })
        .collect();
    TextEdit::from_parts(&words.text, marks, blocks)
        .allow_marks([Mark::Bold, Mark::Italic, Mark::Underline, Mark::Strike])
        .allow_color(true)
        .allow_blocks([Block::Bullet(0), Block::Numbered(0)])
}

/// The word around a caret.
fn word_at(text: &str, caret: usize) -> Option<Range<usize>> {
    let is_word = |c: &char| c.is_alphanumeric() || *c == '\'';
    let from: usize = text[..caret]
        .chars()
        .rev()
        .take_while(is_word)
        .map(char::len_utf8)
        .sum();
    let to: usize = text[caret..]
        .chars()
        .take_while(is_word)
        .map(char::len_utf8)
        .sum();
    (from + to > 0).then(|| caret - from..caret + to)
}

/// Error messages are written for tools, which send several operations at once.
fn plain(message: String) -> String {
    match message.split_once("): ") {
        Some((head, rest)) if head.starts_with("Operation ") => rest.to_owned(),
        _ => message,
    }
}

impl DeckEditor {
    /// Starts on the slide at `page`.
    pub fn new(deck: Deck, slides: Vec<SlideRef>, page: usize) -> Self {
        let mut out = Self {
            now: State {
                stamps: slides.iter().map(|s| (s.id.clone(), 1)).collect(),
                deck: Arc::new(deck),
                slides: Arc::new(slides),
                mark: 1,
            },
            undo: Vec::new(),
            redo: Vec::new(),
            saved: 1,
            sent: None,
            last_stamp: 1,
            slide: String::new(),
            picked: Vec::new(),
            selected: Vec::new(),
            typing: None,
            notes: TextEdit::default(),
            notes_before: String::new(),
            gesture: None,
            cursor: Cursor::Default,
            main: None,
            thumbs: HashMap::new(),
            rows: 0..1,
            asked: None,
            asked_thumbs: HashMap::new(),
            worker: Worker::default(),
            view_width: 640.0,
            show_width: 1280.0,
            scale: 2.0,
            menu: None,
            error: None,
            show: None,
            gallery: None,
            place: Place::default(),
            motion: None,
            finding: None,
            preview: None,
            panel: Panel::default(),
            rehearsal: None,
        };
        let page = page.min(out.count().saturating_sub(1));
        out.slide = out.id_at(page).unwrap_or_default();
        out.read_notes();
        out
    }

    /// Says where the presentation is, for the files it links to.
    pub fn locate(&mut self, workspace: &str, path: &str) {
        self.place = Place::new(workspace, path);
    }

    fn count(&self) -> usize {
        self.now.slides.len()
    }

    fn id_at(&self, index: usize) -> Option<String> {
        self.now.slides.get(index).map(|s| s.id.clone())
    }

    pub fn index(&self) -> usize {
        self.position(&self.slide).unwrap_or(0)
    }

    fn position(&self, id: &str) -> Option<usize> {
        self.now.slides.iter().position(|s| s.id == id)
    }

    fn part(&self) -> Option<&str> {
        self.now
            .slides
            .iter()
            .find(|s| s.id == self.slide)
            .map(|s| s.part.as_str())
    }

    fn is_hidden(&self, index: usize) -> bool {
        self.now
            .slides
            .get(index)
            .is_some_and(|s| self.now.deck.is_hidden(&s.part))
    }

    /// The shapes on screen, in drawing order.
    fn shapes(&self) -> &[ShapeBox] {
        self.main
            .as_ref()
            .filter(|p| p.want.slide == self.slide)
            .map_or(&[], |p| &p.shapes)
    }

    fn shape(&self, id: &str) -> Option<&ShapeBox> {
        self.shapes().iter().find(|s| s.id == id)
    }

    pub fn is_dirty(&self) -> bool {
        self.now.mark != self.saved
            || self.notes.text != self.notes_before
            || self
                .typing
                .as_ref()
                .is_some_and(|t| t.edit.text != t.words.text)
    }

    // Changes

    fn keep_step(&mut self, tag: &'static str) {
        self.redo.clear();
        // Repeated nudges undo together.
        let repeats = !tag.is_empty()
            && self.undo.last().is_some_and(|last| {
                last.tag == tag && last.slide == self.slide && last.selected == self.selected
            });
        if repeats {
            return;
        }
        self.undo.push(Step {
            state: self.now.clone(),
            slide: self.slide.clone(),
            selected: self.selected.clone(),
            tag,
        });
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
    }

    fn change<R>(
        &mut self,
        reach: Reach,
        tag: &'static str,
        work: impl FnOnce(&mut Deck) -> Result<R, String>,
    ) -> Option<R> {
        let mut deck = (*self.now.deck).clone();
        let done = work(&mut deck).and_then(|out| Ok((out, deck.slides()?)));
        let (out, slides) = match done {
            Ok(done) => done,
            Err(message) => {
                self.error = Some(plain(message));
                return None;
            }
        };
        self.error = None;
        self.keep_step(tag);
        self.last_stamp += 1;
        let place = self.index();
        let stamps = slides
            .iter()
            .map(|s| {
                let same = reach == Reach::Slide && s.id != self.slide;
                let old = self.now.stamps.get(&s.id).filter(|_| same);
                (s.id.clone(), old.copied().unwrap_or(self.last_stamp))
            })
            .collect();
        self.now = State {
            deck: Arc::new(deck),
            slides: Arc::new(slides),
            stamps,
            mark: self.last_stamp,
        };
        if self.position(&self.slide).is_none() {
            let place = place.min(self.count().saturating_sub(1));
            self.show_slide(self.id_at(place).unwrap_or_default());
        }
        Some(out)
    }

    fn edit(&mut self, reach: Reach, operations: Vec<Value>) -> Option<Vec<Value>> {
        self.edit_with(reach, "", operations, &Files::new())
    }

    fn edit_with(
        &mut self,
        reach: Reach,
        tag: &'static str,
        operations: Vec<Value>,
        files: &Files,
    ) -> Option<Vec<Value>> {
        if operations.is_empty() {
            return None;
        }
        self.change(reach, tag, |deck| deck.edit(&operations, files))
    }

    fn step(&mut self, back: bool) {
        if !self.finish_editing() {
            return;
        }
        let from = if back { &mut self.undo } else { &mut self.redo };
        let Some(step) = from.pop() else { return };
        let other = Step {
            state: std::mem::replace(&mut self.now, step.state),
            slide: step.slide.clone(),
            selected: step.selected.clone(),
            tag: "",
        };
        if back {
            self.redo.push(other);
        } else {
            self.undo.push(other);
        }
        self.error = None;
        self.slide = step.slide;
        if self.position(&self.slide).is_none() {
            self.slide = self.id_at(0).unwrap_or_default();
        }
        self.selected = step.selected;
        self.read_notes();
    }

    // Slides

    fn show_slide(&mut self, id: String) {
        if id != self.slide {
            self.selected.clear();
            self.gesture = None;
            self.slide = id;
        }
        self.read_notes();
    }

    fn go_to(&mut self, index: usize) {
        let Some(id) = self.id_at(index).filter(|id| *id != self.slide) else {
            return;
        };
        if self.finish_editing() {
            self.show_slide(id);
        }
    }

    fn add_slide(&mut self, layout: Option<String>) {
        if !self.finish_editing() {
            return;
        }
        let mut op = json!({ "op": "add_slide" });
        if self.count() > 0 {
            op["position"] = (self.index() + 2).into();
        }
        if let Some(layout) = layout {
            op["layout"] = layout.into();
        }
        self.open_new_slide(op);
    }

    /// The slides that a command from the list applies to, in their order.
    fn chosen_slides(&self) -> Vec<String> {
        if !self.picked.contains(&self.slide) {
            return vec![self.slide.clone()];
        }
        let slides = self.now.slides.iter().map(|s| &s.id);
        slides
            .filter(|id| self.picked.contains(id))
            .cloned()
            .collect()
    }

    fn is_picked(&self, id: &str) -> bool {
        self.picked.contains(&self.slide) && self.picked.iter().any(|own| own == id)
    }

    /// Opens one slide from the list, and nothing on it.
    fn choose_slide(&mut self, index: usize) {
        self.go_to(index);
        if self.finish_editing() {
            self.picked.clear();
            self.selected.clear();
        }
    }

    /// Adds a slide to the chosen ones or takes it out again. `through` adds all up to it.
    fn pick_slide(&mut self, index: usize, through: bool) {
        let Some(id) = self.id_at(index).filter(|_| self.finish_editing()) else {
            return;
        };
        self.selected.clear();
        if through {
            let here = self.index();
            let range = here.min(index)..=here.max(index);
            self.picked = range.filter_map(|i| self.id_at(i)).collect();
            return;
        }
        self.picked = self.chosen_slides();
        if !self.picked.contains(&id) {
            self.picked.push(id);
        } else if self.picked.len() > 1 {
            self.picked.retain(|own| *own != id);
            if id == self.slide {
                self.show_slide(self.picked[0].clone());
            }
        }
    }

    /// Goes to the slide before or after and keeps the ones on the way chosen.
    fn extend_slides(&mut self, back: bool) {
        let to = if back {
            self.index().checked_sub(1)
        } else {
            Some(self.index() + 1)
        };
        let Some(id) = to.and_then(|to| self.id_at(to)) else {
            return;
        };
        let from = self.slide.clone();
        let mut picked = self.chosen_slides();
        self.go_to(to.unwrap_or_default());
        if self.slide != id {
            return;
        }
        if picked.contains(&id) {
            picked.retain(|own| *own != from);
        } else {
            picked.push(id);
        }
        self.picked = picked;
    }

    fn duplicate_slide(&mut self) {
        if !self.finish_editing() {
            return;
        }
        let chosen = self.chosen_slides();
        let [one] = chosen.as_slice() else {
            let last = chosen.last().and_then(|id| self.position(id));
            let position = last.map_or(self.count(), |i| i + 1) + 1;
            let op = json!({ "op": "copy_slides", "slides": chosen, "position": position });
            return self.open_new_slide(op);
        };
        self.open_new_slide(json!({ "op": "duplicate_slide", "slide": one }));
    }

    fn open_new_slide(&mut self, op: Value) {
        let Some(done) = self.edit(Reach::Slide, vec![op]) else {
            return;
        };
        let one = done[0]["slide"].as_str().map(str::to_owned);
        let many = done[0]["slides"].as_array().into_iter().flatten();
        let many = many.filter_map(|new| new["slide"].as_str().map(str::to_owned));
        self.open_new_slides(one.into_iter().chain(many).collect());
    }

    /// Shows the last of some new slides, so that the next ones come after it.
    fn open_new_slides(&mut self, ids: Vec<String>) {
        if let Some(last) = ids.last() {
            self.show_slide(last.clone());
            self.picked = ids;
        }
    }

    fn delete_slide(&mut self) -> bool {
        // Undo brings the slides back with the last words typed on them.
        if !self.finish_editing() {
            return false;
        }
        let op = json!({ "op": "delete_slide", "slides": self.chosen_slides() });
        self.edit(Reach::Slide, vec![op]).is_some()
    }

    fn hide_slide(&mut self, hidden: bool) {
        if !self.finish_editing() {
            return;
        }
        let chosen = self.chosen_slides().into_iter();
        let operations = chosen
            .map(|id| json!({ "op": "hide_slide", "slide": id, "hidden": hidden }))
            .collect();
        self.edit(Reach::Slide, operations);
    }

    fn move_slide(&mut self, offset: isize) {
        if !self.finish_editing() {
            return;
        }
        let to = self.index().checked_add_signed(offset);
        if let Some(to) = to.filter(|to| *to < self.count()) {
            self.edit(
                Reach::Slide,
                vec![json!({ "op": "move_slide", "slide": self.slide, "position": to + 1 })],
            );
        }
    }

    // Notes

    fn read_notes(&mut self) {
        let text = self
            .part()
            .map(|part| self.now.deck.speaker_notes(part))
            .unwrap_or_default();
        if text != self.notes.text {
            self.notes = TextEdit::new(&text);
        }
        self.notes_before = text;
    }

    /// Writes the notes into the deck. Returns false when they are still only in the field.
    fn keep_notes(&mut self) -> bool {
        if self.notes.text == self.notes_before || self.part().is_none() {
            return true;
        }
        let text = self.notes.text.clone();
        let op = json!({ "op": "set_notes", "slide": self.slide, "text": text });
        let is_kept = self.edit(Reach::Slide, vec![op]).is_some();
        if is_kept {
            self.notes_before = text;
        }
        is_kept
    }

    // Text

    fn begin_typing(&mut self, shape: &str, cell: Option<(usize, usize)>, is_new: bool) -> bool {
        if !self.finish_editing() {
            return false;
        }
        let of = WordsOf {
            shape: shape.to_owned(),
            cell,
            hide: true,
        };
        self.selected = vec![of.shape.clone()];
        let Some(mut want) = self.want() else {
            return false;
        };
        want.words = Some(of.clone());
        let picture = want.draw(&self.now.deck);
        let Some(words) = picture.words.clone() else {
            return false;
        };
        // Some text cannot be changed, such as text with equations. Say so before typing starts.
        let sources = identity(&words.text);
        let mut trial = (*self.now.deck).clone();
        if let Err(message) = trial.retype(&self.slide, &of, &words.text, &sources) {
            self.error = Some(message);
            return false;
        }
        self.asked = Some(picture.want.clone());
        self.main = Some(picture);
        let mut edit = text_field(&words);
        edit.set_caret(words.text.len());
        edit.focused = true;
        self.typing = Some(Typing {
            of,
            before: words.text.clone(),
            words,
            edit,
            sources,
            is_new,
        });
        true
    }

    fn typed(&mut self) {
        let Some(t) = &mut self.typing else { return };
        if t.edit.text == t.words.text {
            t.sources = identity(&t.words.text);
        } else if t.edit.text != t.before {
            t.sources = follow(&t.before, &t.sources, &t.edit.text, t.edit.focus);
        }
        t.before.clone_from(&t.edit.text);
    }

    /// Writes typed text into the deck and returns to moving shapes. When the text cannot be
    /// written, it stays open with its error, and this returns false.
    fn finish_typing(&mut self) -> bool {
        self.typed();
        let Some(t) = self.typing.take() else {
            return true;
        };
        if t.is_new && t.edit.text.trim().is_empty() {
            self.step(true);
            self.redo.clear();
            self.selected.clear();
        } else if t.edit.text != t.words.text {
            let slide = self.slide.clone();
            let done = self.change(Reach::Slide, "", |deck| {
                deck.retype(&slide, &t.of, &t.edit.text, &t.sources)
            });
            if done.is_none() {
                self.typing = Some(t);
                return false;
            }
        }
        // Drawn at once, so that the words never blink out.
        if let Some(want) = self.want() {
            self.asked = Some(want.clone());
            self.main = Some(want.draw(&self.now.deck));
        }
        true
    }

    /// Writes what was typed into the deck. What follows must not go on when this returns false,
    /// as it would lose the text.
    fn finish_editing(&mut self) -> bool {
        self.finish_typing() && self.keep_notes()
    }

    /// Finishes typing and picks it up again at the same place, so nothing is left out.
    fn commit_typing(&mut self) -> bool {
        let Some(t) = &mut self.typing else {
            return true;
        };
        let (of, caret) = (t.of.clone(), (t.edit.anchor, t.edit.focus));
        if t.edit.text != t.words.text {
            // Typing goes on in a new text box, even when it holds only a line break so far.
            t.is_new = false;
            if !self.finish_typing() {
                return false;
            }
            self.resume_typing(&of, caret);
        }
        true
    }

    fn resume_typing(&mut self, of: &WordsOf, (anchor, focus): (usize, usize)) {
        if self.begin_typing(&of.shape, of.cell, false)
            && let Some(t) = &mut self.typing
        {
            let end = t.edit.text.len();
            t.edit.set_selection(anchor.min(end), focus.min(end));
        }
    }

    /// The text shapes among the selected ones, looking inside groups.
    fn text_shapes(&self) -> Vec<String> {
        self.shapes()
            .iter()
            .filter(|s| matches!(s.kind, "shape" | "text" | "table"))
            .filter(|s| self.is_selected(s))
            .map(|s| s.id.clone())
            .collect()
    }

    fn is_selected(&self, shape: &ShapeBox) -> bool {
        let mut at = Some(shape);
        while let Some(own) = at {
            if self.selected.contains(&own.id) {
                return true;
            }
            at = own.parent.as_deref().and_then(|id| self.shape(id));
        }
        false
    }

    /// How the text that formatting would change looks now.
    fn look(&self) -> Option<(&Look, Option<&ParagraphLook>)> {
        let (words, range) = match &self.typing {
            Some(t) => {
                let (a, b) = (t.edit.anchor, t.edit.focus);
                // While typing, the text can be longer than the one that was read.
                let end = t.words.text.len();
                (&t.words, a.min(b).min(end)..a.max(b).min(end))
            }
            None => {
                let main = self.main.as_ref()?;
                let of = main.want.words.as_ref()?;
                if self.selected != [of.shape.as_str()] {
                    return None;
                }
                (main.words.as_ref()?, 0..0)
            }
        };
        let paragraph = words
            .paragraphs
            .iter()
            .find(|p| range.start <= p.range.end)
            .or(words.paragraphs.last());
        Some((words.look_at(range), paragraph))
    }

    /// Applies fields of `format_text` to the selected characters or shapes. With only a caret
    /// that is the word there, or else the paragraph.
    fn format(&mut self, format: Value) {
        if !self.commit_typing() {
            return;
        }
        let Some(t) = &self.typing else {
            let operations = self
                .text_shapes()
                .into_iter()
                .map(|shape| {
                    let mut op = format.clone();
                    op["op"] = "format_text".into();
                    op["slide"] = self.slide.clone().into();
                    op["shape"] = shape.into();
                    op
                })
                .collect();
            self.edit(Reach::Slide, operations);
            return;
        };
        let (of, caret) = (t.of.clone(), (t.edit.anchor, t.edit.focus));
        let (from, to) = (caret.0.min(caret.1), caret.0.max(caret.1));
        let range = if from == to {
            let paragraph = || {
                let own = t.words.paragraphs.iter().find(|p| from <= p.range.end);
                own.map_or(from..from, |p| p.range.clone())
            };
            word_at(&t.edit.text, from).unwrap_or_else(paragraph)
        } else {
            from..to
        };
        let slide = self.slide.clone();
        let done = self.change(Reach::Slide, "", |deck| {
            deck.format_words(&slide, &of, range, &format)
        });
        if done.is_some() {
            self.typing = None;
            self.resume_typing(&of, caret);
        }
    }

    // Saving

    /// The presentation with every change so far, to be saved.
    pub fn snapshot(&mut self) -> Arc<Deck> {
        self.commit_typing();
        self.keep_notes();
        self.sent = Some(self.now.mark);
        self.now.deck.clone()
    }

    pub fn accept_saved(&mut self) {
        if let Some(mark) = self.sent.take() {
            self.saved = mark;
        }
    }

    /// Shows the presentation another program wrote over this file. Undo brings back what was here.
    pub fn renew(&mut self, deck: Deck, slides: Vec<SlideRef>) {
        let place = self.index();
        self.typing = None;
        self.gesture = None;
        self.error = None;
        self.sent = None;
        self.keep_step("");
        self.last_stamp += 1;
        self.now = State {
            stamps: slides
                .iter()
                .map(|s| (s.id.clone(), self.last_stamp))
                .collect(),
            deck: Arc::new(deck),
            slides: Arc::new(slides),
            mark: self.last_stamp,
        };
        self.saved = self.last_stamp;
        if self.position(&self.slide).is_none() {
            let place = place.min(self.count().saturating_sub(1));
            self.show_slide(self.id_at(place).unwrap_or_default());
        }
        self.read_notes();
    }

    /// Whether the user is in the middle of something that a new version would interrupt.
    pub fn is_in_use(&self) -> bool {
        self.typing.is_some() || self.gesture.is_some()
    }

    // Pictures

    /// Reads a file that the user chose.
    fn load(&mut self, path: PathBuf, goal: Goal) {
        // Text and settings need a little room too.
        let most = MAX_FILE_BYTES - MAX_FILE_BYTES / 16;
        let file = Load {
            path,
            place: self.place.clone(),
            room: most.saturating_sub(self.now.deck.weight()) as u64,
            goal,
        };
        self.worker.load(file, None);
    }

    fn number(&self, index: usize) -> usize {
        self.now.deck.first_number() + index
    }

    fn want_of(&self, index: usize, width: u32) -> Option<Want> {
        let slide = self.now.slides.get(index)?;
        Some(Want {
            slide: slide.id.clone(),
            part: slide.part.clone(),
            stamp: self.now.stamps.get(&slide.id).copied().unwrap_or(0),
            number: self.number(index),
            width,
            prompts: false,
            words: None,
            moves: Vec::new(),
        })
    }

    fn pixels(&self) -> u32 {
        let width = if self.is_showing() {
            self.show_width
        } else {
            self.view_width
        };
        // Steps keep a window resize from redrawing at every point.
        ((width * self.scale / 64.0).ceil() * 64.0).clamp(320.0, 2560.0) as u32
    }

    /// The picture of the current slide that belongs on screen now.
    fn want(&self) -> Option<Want> {
        if self.is_showing() {
            return None;
        }
        let mut want = self.want_of(self.position(&self.slide)?, self.pixels())?;
        want.prompts = true;
        want.words = match (&self.typing, self.selected.as_slice()) {
            (Some(t), _) => Some(t.of.clone()),
            (None, [shape]) => Some(WordsOf {
                shape: shape.clone(),
                cell: None,
                hide: false,
            }),
            _ => None,
        };
        if let Some(gesture) = &self.gesture {
            want.moves = gesture.moves(&self.slide);
            if !want.moves.is_empty() {
                want.width = (want.width / 2).max(320);
            }
        }
        Some(want)
    }

    /// Reads what moves on the slide, and ends a video or sound that is no longer on it.
    fn refresh_motion(&mut self) {
        let stamp = self.now.stamps.get(&self.slide).copied();
        let is_known = |own: &SlideMotion| own.slide == self.slide && own.stamp == stamp;
        if !self.motion.as_ref().is_some_and(is_known) {
            let motion = self.part().and_then(|p| self.now.deck.motion(p).ok());
            self.motion = motion.map(|motion| SlideMotion {
                slide: self.slide.clone(),
                stamp,
                motion,
            });
        }
        // New bookmarks do not end what plays.
        if let (Some(open), Some(own)) = (&mut self.preview, &self.motion) {
            let mut media = own.motion.media.iter();
            if own.slide == open.of.slide
                && let Some(new) = media.find(|m| m.shape == open.of.media.shape)
            {
                open.mark(new);
            }
        }
        let is_here = |of: &Finding| {
            let own = self.motion.as_ref().filter(|m| m.slide == of.slide);
            self.show.is_none() && own.is_some_and(|m| m.motion.media.contains(&of.media))
        };
        if !self.preview.as_ref().is_some_and(|p| is_here(&p.of)) {
            self.preview = None;
        }
    }

    /// Asks for the pictures that are missing. `now` draws them before returning.
    fn refresh(&mut self, waker: Option<Waker>, now: bool) {
        let deck = self.now.deck.clone();
        self.refresh_motion();
        if let Some(of) = self.finding.take() {
            if now {
                let source = self.place.find(&deck, &of.media);
                self.preview = Some(Preview::new(of, source, waker.clone()));
            } else {
                self.worker
                    .find(of, self.place.clone(), &deck, waker.clone());
            }
        }
        if let Some(want) = self.want()
            && self.asked.as_ref() != Some(&want)
        {
            self.asked = Some(want.clone());
            if now {
                self.main = Some(want.draw(&deck));
            } else {
                self.worker.draw(want, &deck, waker.clone());
            }
        }
        self.refresh_show(waker.clone(), now);
        self.refresh_rehearsal(waker.clone(), now);
        let here = self.index();
        let near = |extra: usize| {
            let rows = self.rows.start.saturating_sub(extra)..self.rows.end + extra;
            move |index: usize| rows.contains(&index) || index.abs_diff(here) <= 2
        };
        let (is_wanted, is_kept) = (near(THUMBS_AHEAD), near(THUMBS_KEPT));
        let slides = Arc::clone(&self.now.slides);
        let kept = slides.iter().enumerate().filter(|(i, _)| is_kept(*i));
        let kept: HashSet<&str> = kept.map(|(_, s)| s.id.as_str()).collect();
        self.thumbs.retain(|id, _| kept.contains(id.as_str()));
        self.asked_thumbs.retain(|id, _| kept.contains(id.as_str()));
        let mut wants = Vec::new();
        let mut is_new = false;
        for index in (0..slides.len()).filter(|i| is_wanted(*i)) {
            let Some(want) = self.want_of(index, THUMB_PIXELS) else {
                continue;
            };
            let key = (want.stamp, want.number);
            let has = self
                .thumbs
                .get(&want.slide)
                .is_some_and(|p| (p.want.stamp, p.want.number) == key);
            if !has {
                is_new |= self.asked_thumbs.insert(want.slide.clone(), key) != Some(key);
                wants.push(want);
            }
        }
        if !is_new {
            return;
        }
        if now {
            for want in wants {
                self.thumbs.insert(want.slide.clone(), want.draw(&deck));
            }
        } else {
            wants.sort_by_key(|w| self.position(&w.slide).map(|i| i.abs_diff(here)));
            self.worker.draw_thumbs(wants, &deck, waker);
        }
    }

    /// Takes finished pictures. Returns whether anything on screen changed.
    fn collect(&mut self, waker: Option<Waker>) -> bool {
        let done = self.worker.take();
        let mut changed = !done.thumbs.is_empty() || !done.files.is_empty();
        self.thumbs.extend(done.thumbs);
        for scene in done.scenes {
            changed = true;
            if let Some(show) = &mut self.show {
                show.take(scene);
            } else if let Some(rehearsal) = &mut self.rehearsal {
                rehearsal.take(scene);
            }
        }
        for file in done.files {
            match file {
                Loaded::Picture(path, bytes) => self.place_picture(&path, bytes),
                Loaded::Media(path, added) => self.place_media(&path, added),
                Loaded::Sound(path, op, bytes) => self.place_sound(&path, op, bytes),
                Loaded::Captions(path, op, bytes) => self.place_captions(&path, op, bytes),
                Loaded::Cover(op, picture) => self.place_cover(op, picture),
            }
        }
        if let Some((of, source)) = done.media.filter(|(of, _)| of.slide == self.slide) {
            self.preview = Some(Preview::new(of, source, waker));
            changed = true;
        }
        // An older picture would move shapes back for a moment.
        if let Some(picture) = done.main.filter(|p| {
            p.want.slide == self.slide && self.now.stamps.get(&p.want.slide) == Some(&p.want.stamp)
        }) {
            let is_hiding = |p: &Want| p.words.as_ref().is_some_and(|w| w.hide);
            if self.asked.as_ref().is_some_and(is_hiding) == is_hiding(&picture.want) {
                self.main = Some(picture);
                changed = true;
            }
        }
        changed
    }
}

fn editor(s: &mut AppState) -> Option<&mut OfficeEditor> {
    s.preview_ui.office.as_deref_mut()
}

/// Runs `work` on the open deck, then asks for the pictures it changed.
fn with<R>(s: &mut AppState, work: impl FnOnce(&mut DeckEditor) -> R) -> Option<R> {
    let waker = waker_for(s);
    let now = s.scene_mode;
    let e = editor(s)?;
    let deck = e.deck.as_deref_mut()?;
    let out = work(deck);
    deck.refresh(waker, now);
    if deck.is_dirty() {
        e.outcome = "";
    }
    e.page = deck.index();
    Some(out)
}

pub(super) fn start(s: &mut AppState) {
    with(s, |_| ());
}

/// Plays a video or sound on the open slide.
pub(super) fn play(s: &mut AppState, shape: &str) {
    with(s, |e| e.play_media(shape));
}

/// Puts the editor in a state worth looking at, for scenes.
pub(super) fn pose(s: &mut AppState, pose: &str) {
    with(s, |e| {
        let text = e
            .shapes()
            .iter()
            .filter(|s| s.kind == "text" || s.placeholder.is_some())
            .map(|s| s.id.clone())
            .nth(1);
        match pose {
            "select" => e.selected.extend(text),
            "type" => {
                if let Some(id) = text {
                    e.begin_typing(&id, None, false);
                }
            }
            "insert" => e.menu = Some(Menu::Insert),
            "arrange" => {
                let shapes = [("rect", 480.0), ("ellipse", 640.0), ("chevron", 700.0)];
                let operations = shapes.map(|(geometry, x)| {
                    json!({
                        "op": "add_shape", "slide": e.slide, "geometry": geometry,
                        "x": x, "y": x / 2.0, "width": 110.0, "height": 80.0
                    })
                });
                e.select_new(operations.to_vec());
                let first = e.selected.clone();
                e.duplicate_selected();
                e.selected.extend(first);
                e.menu = Some(Menu::Arrange);
            }
            "shape-menu" => {
                e.selected.extend(text);
                e.menu = Some(Menu::Shape(620.0, 330.0));
            }
            "slides" => {
                e.pick_slide(3, true);
                e.duplicate_slide();
                e.menu = Some(Menu::Slide(150.0, 420.0));
            }
            "layout" => e.menu = Some(Menu::Layout),
            "fill" => {
                e.add_shape("roundRect");
                e.menu = Some(Menu::Fill);
            }
            "motion" => {
                let media = e.motion.as_ref().and_then(|m| m.motion.media.first());
                let media = media.map(|media| media.shape.clone());
                e.selected.extend(media.or(text));
                e.panel.is_open = true;
            }
            "show" => e.show = Some(Box::new(Show::new())),
            "transitions" => {
                let names = std::env::var("COWORK_SCENE_TRANSITIONS").unwrap_or_default();
                e.gallery = Some(Box::new(show::Gallery::new(e, &names)));
            }
            _ => {}
        }
    });
}

pub(super) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    let waker = waker_for(s);
    with(s, |e| e.collect(waker)).unwrap_or(false)
        | media::tick(s, tx)
        | effects::tick(s, tx)
        | show::poll(s, tx)
}
