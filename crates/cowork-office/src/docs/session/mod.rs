//! A document open for editing in an app: the caret and selection, typing, undo, and the pages.
//!
//! A [`Session`] knows nothing about the screen. The app tells it which keys and clicks happened, and
//! draws the pages, the caret, and the selection it describes.

mod caret;
mod clip;
mod look;
#[cfg(test)]
mod tests;
mod work;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use regex::RegexBuilder;
use serde::Deserialize as _;
use serde_json::json;
use unicode_segmentation::UnicodeSegmentation as _;

pub use self::caret::{Motion, PageRect, Side};
pub use self::clip::Clip;
pub use self::look::{Look, ParagraphStyle, TableSpot};
pub use self::work::Waker;
use self::work::{Bell, FIRST_PAGES, Job, SOON, Work};

use super::content::Para;
use super::document::Docx;
use super::edit::{
    Align, Comment, EditOptions, Editor, ListKind, Op, ParaFormat, TextFormat, Tracked, changes,
    comments,
};
use super::layout::{Cache, Limits, Options, Pages, each_para};
use super::reading::Reading;

/// Memory for undo, by a rough count of what the steps do not share with each other. The newest
/// steps are always kept.
const UNDO_BYTES: usize = 256 * 1024 * 1024;
const FEWEST_STEPS: usize = 10;
const MOST_STEPS: usize = 300;
/// Lines of pasted text that become paragraphs.
const MAX_PASTED_LINES: usize = 20_000;
const MAX_MATCHES: usize = 10_000;

/// A place in the text: a paragraph and a byte offset in its text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Spot {
    pub block: String,
    pub offset: usize,
}

/// Edits of one kind in a row are undone together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Burst {
    Typing,
    Deleting,
}

#[derive(Debug, Clone)]
struct Past {
    editor: Editor,
    anchor: Spot,
    focus: Spot,
    revision: u64,
    /// Memory that only this step needs.
    bytes: usize,
}

/// Text found in the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub block: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    Bold,
    Italic,
    Underline,
    Strike,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableEdit {
    RowAbove,
    RowBelow,
    ColumnLeft,
    ColumnRight,
    DeleteRow,
    DeleteColumn,
    DeleteTable,
}

#[derive(Debug)]
pub struct Session {
    editor: Editor,
    /// The body and the notes as they are now.
    reading: Reading,
    cache: Arc<Cache>,
    pages: Arc<Pages>,
    /// Lays out the pages that a long document does not have yet.
    work: Option<Work>,
    bell: Bell,
    /// The part of the document the caret is in, and its paragraphs in reading order with the
    /// blocks they are in.
    part: String,
    paras: Vec<Arc<Para>>,
    blocks: Vec<usize>,
    index: HashMap<String, usize>,
    anchor: Spot,
    focus: Spot,
    /// At a line break, the caret is at the end of the upper line.
    upstream: bool,
    /// Where the caret wants to be across the line when it moves up and down.
    goal: Option<f32>,
    /// The page last clicked, which tells the copies of a header apart.
    page: usize,
    /// Formatting for the next typed text.
    pending: Option<TextFormat>,
    undo: Vec<Past>,
    redo: Vec<Past>,
    burst: Option<Burst>,
    revision: u64,
    newest: u64,
    saved: u64,
    show_changes: bool,
    /// Tells what was copied here from what was copied in another document.
    name: Arc<()>,
}

/// Writes an edited document. This can take a while, so an app runs it away from its window.
pub fn save(mut editor: Editor) -> Result<Vec<u8>, String> {
    editor.finish()?;
    let bytes = editor.docx.save()?;
    // A file that cannot be read back must not replace a good one.
    Docx::open(&bytes)?;
    Ok(bytes)
}

fn chars(text: &str, offset: usize) -> usize {
    text.get(..offset)
        .map_or_else(|| text.chars().count(), |t| t.chars().count())
}

impl Session {
    pub fn open(bytes: &[u8], author: &str) -> Result<Self, String> {
        let docx = Docx::open(bytes)?;
        let part = docx.main.clone();
        let options = EditOptions {
            author: author.to_owned(),
            ..EditOptions::default()
        };
        let mut session = Self {
            show_changes: docx.formats.settings.track_changes,
            editor: Editor::new(docx, options),
            reading: Reading::default(),
            cache: Arc::default(),
            pages: Arc::default(),
            work: None,
            bell: Bell::default(),
            part,
            paras: Vec::new(),
            blocks: Vec::new(),
            index: HashMap::new(),
            anchor: Spot::default(),
            focus: Spot::default(),
            upstream: false,
            goal: None,
            page: 0,
            pending: None,
            undo: Vec::new(),
            redo: Vec::new(),
            burst: None,
            revision: 0,
            newest: 0,
            saved: 0,
            name: Arc::default(),
        };
        session.reading.update(&session.editor.docx);
        session.read_part();
        session.lay_out(true);
        if let Some(first) = session.paras.first() {
            session.focus.block = first.id.clone();
            session.anchor = session.focus.clone();
        }
        Ok(session)
    }

    /// The pages. A long document has only some of them at first, see [`Session::take_pages`].
    pub fn pages(&self) -> &Arc<Pages> {
        &self.pages
    }

    /// Calls `waker` whenever there are pages to take in.
    pub fn set_waker(&mut self, waker: Option<Waker>) {
        self.bell.set(waker);
    }

    /// Takes in pages that were laid out in the meantime. Says whether there were any.
    pub fn take_pages(&mut self) -> bool {
        let Some(work) = &self.work else {
            return false;
        };
        let (pages, goes_on) = work.news();
        if !goes_on {
            self.work = None;
        }
        pages.map(|p| self.show(p)).is_some()
    }

    /// Waits until all pages are laid out.
    pub fn finish_pages(&mut self) {
        while let Some(pages) = self.work.as_ref().and_then(Work::wait) {
            self.show(pages);
        }
        self.work = None;
    }

    fn show(&mut self, mut pages: Arc<Pages>) {
        if let Some(new) = Arc::get_mut(&mut pages) {
            new.fill_up(&self.pages, self.reading.content.blocks.len());
        }
        pages.take_notes(&self.pages);
        self.pages = pages;
    }

    pub fn docx(&self) -> &Docx {
        &self.editor.docx
    }

    /// Changes with every edit, and goes back when one is undone.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn dirty(&self) -> bool {
        self.revision != self.saved
    }

    /// The document as it is now, for [`save`].
    pub fn snapshot(&self) -> Editor {
        self.editor.clone()
    }

    pub fn mark_saved(&mut self, revision: u64) {
        self.saved = revision;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The time that comments and tracked changes get, such as `2026-01-31T09:30:00Z`.
    pub fn set_date(&mut self, date: String) {
        self.editor.options.date = date;
    }

    pub fn tracking(&self) -> bool {
        self.editor.track
    }

    /// Whether new edits are kept as tracked changes. The document's own setting stays as it is.
    pub fn set_tracking(&mut self, on: bool) -> Result<(), String> {
        self.editor.track = on;
        self.burst = None;
        self.set_show_changes(on || self.show_changes)
    }

    pub fn show_changes(&self) -> bool {
        self.show_changes
    }

    pub fn set_show_changes(&mut self, on: bool) -> Result<(), String> {
        if self.show_changes != on {
            self.show_changes = on;
            self.lay_out(false);
        }
        Ok(())
    }

    /// Lays out the pages. When that takes long, some of them stay as they were until another
    /// thread has the rest. `is_new` also looks for what cannot be drawn.
    fn lay_out(&mut self, is_new: bool) {
        self.work = None;
        let job = Job {
            docx: self.editor.docx.clone(),
            content: self.reading.content.clone(),
            options: Options {
                show_changes: self.show_changes,
                places: true,
                ..Options::default()
            },
            cache: self.cache.clone(),
            check: is_new,
        };
        let limits = Limits {
            until: Some(Instant::now() + SOON),
            least: FIRST_PAGES,
            cancel: None,
        };
        let pages = Pages::lay_out(&job.docx, &job.content, job.options, &job.cache, limits);
        if pages.is_complete() && pages.is_short() {
            pages.check(Limits::default());
            self.pages = Arc::new(pages);
            return;
        }
        self.show(Arc::new(pages));
        let done = self.pages.is_complete().then(|| self.pages.clone());
        if done.is_none() || is_new {
            self.work = Work::start(job, done, self.bell.clone());
        }
    }

    /// Reads the paragraphs of the part the caret is in.
    fn read_part(&mut self) {
        let docx = &self.editor.docx;
        let own;
        let blocks = if self.part == docx.main {
            &*self.reading.content.blocks
        } else {
            own = docx.part_blocks(&self.part);
            &own
        };
        self.paras.clear();
        self.blocks.clear();
        for (index, block) in blocks.iter().enumerate() {
            each_para(std::slice::from_ref(block), &mut |p| {
                self.paras.push(p.clone());
                self.blocks.push(index);
            });
        }
        self.index = self
            .paras
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id.clone(), i))
            .collect();
    }

    fn para(&self, id: &str) -> Option<&Arc<Para>> {
        self.paras.get(*self.index.get(id)?)
    }

    fn text(&self, id: &str) -> &str {
        self.para(id).map_or("", |p| &p.text)
    }

    /// The selection from its first place to its last.
    fn range(&self) -> (Spot, Spot) {
        let key = |s: &Spot| (self.index.get(&s.block).copied().unwrap_or(0), s.offset);
        if key(&self.anchor) <= key(&self.focus) {
            (self.anchor.clone(), self.focus.clone())
        } else {
            (self.focus.clone(), self.anchor.clone())
        }
    }

    /// The text of the paragraph the caret is in.
    pub fn paragraph(&self) -> &str {
        self.text(&self.focus.block)
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.focus
    }

    /// The selected part of each paragraph: id, start, and end.
    fn selected(&self) -> Vec<(String, usize, usize)> {
        let (from, to) = self.range();
        let (Some(a), Some(b)) = (self.index.get(&from.block), self.index.get(&to.block)) else {
            return Vec::new();
        };
        (*a..=*b)
            .map(|i| {
                let para = &self.paras[i];
                let start = if i == *a { from.offset } else { 0 };
                let end = if i == *b { to.offset } else { para.text.len() };
                (para.id.clone(), start, end)
            })
            .collect()
    }

    pub fn selected_text(&self) -> String {
        self.selected()
            .iter()
            .map(|(id, start, end)| {
                self.text(id)
                    .get(*start..*end)
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| *c != crate::render::text::OBJECT_CHAR)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn past(&self) -> Past {
        Past {
            editor: self.editor.clone(),
            anchor: self.anchor.clone(),
            focus: self.focus.clone(),
            revision: self.revision,
            bytes: 0,
        }
    }

    fn restore(&mut self, past: Past) {
        let options = std::mem::take(&mut self.editor.options);
        let track = self.editor.track;
        self.editor = past.editor;
        self.editor.options = options;
        self.editor.track = track;
        self.anchor = past.anchor;
        self.focus = past.focus;
        self.revision = past.revision;
        self.burst = None;
        self.pending = None;
        self.goal = None;
        self.upstream = false;
    }

    /// Whether the paragraph with the caret runs from right to left.
    pub fn is_right_to_left(&self) -> bool {
        self.para(&self.focus.block)
            .is_some_and(|p| p.props.bidi == Some(true))
    }

    /// Follows the caret into the part it is in now, and lays out the pages.
    fn settle(&mut self) {
        if let Ok(at) = self.editor.find_para(&self.focus.block) {
            self.part = at.part;
        }
        self.reading.update(&self.editor.docx);
        self.read_part();
        if !self.index.contains_key(&self.focus.block)
            && let Some(first) = self.paras.first()
        {
            self.focus = Spot {
                block: first.id.clone(),
                offset: 0,
            };
        }
        self.focus.offset = self.snap(&self.focus);
        if self.index.contains_key(&self.anchor.block) {
            self.anchor.offset = self.snap(&self.anchor);
        } else {
            self.anchor = self.focus.clone();
        }
        self.lay_out(false);
    }

    /// The nearest offset at or before a spot that does not divide a character.
    fn snap(&self, spot: &Spot) -> usize {
        let text = self.text(&spot.block);
        if spot.offset >= text.len() {
            return text.len();
        }
        text.grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|i| *i <= spot.offset)
            .last()
            .unwrap_or(0)
    }

    /// Makes one edit that can be undone. When any part of it fails, none of it happens.
    fn change(
        &mut self,
        burst: Option<Burst>,
        work: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut before = self.past();
        let joined = burst.is_some() && self.burst == burst && !self.undo.is_empty();
        let pending = self.pending.clone();
        if let Err(error) = work(self) {
            self.restore(before);
            self.pending = pending;
            self.settle();
            return Err(error);
        }
        self.settle();
        if !joined {
            before.bytes = self.editor.docx.not_shared_with(&before.editor.docx);
            let mut bytes = before.bytes + self.undo.iter().map(|p| p.bytes).sum::<usize>();
            let mut extra = 0;
            while self.undo.len() - extra >= FEWEST_STEPS
                && (bytes > UNDO_BYTES || self.undo.len() - extra >= MOST_STEPS)
            {
                bytes -= self.undo[extra].bytes;
                extra += 1;
            }
            self.undo.drain(..extra);
            self.undo.push(before);
        }
        self.redo.clear();
        self.newest += 1;
        self.revision = self.newest;
        self.burst = burst;
        self.goal = None;
        self.upstream = false;
        Ok(())
    }

    fn run(&mut self, op: &Op) -> Result<Vec<String>, String> {
        self.editor.run(op).map(|o| o.blocks)
    }

    fn step(&mut self, back: bool) -> Result<bool, String> {
        let from = if back { &mut self.undo } else { &mut self.redo };
        let Some(past) = from.pop() else {
            return Ok(false);
        };
        let now = self.past();
        if back {
            self.redo.push(now);
        } else {
            self.undo.push(now);
        }
        self.restore(past);
        self.settle();
        Ok(true)
    }

    /// Shows `new`, which another program wrote over the file of this document. Undo brings back
    /// what was here before.
    pub fn renew(&mut self, new: Self) -> Result<(), String> {
        // Paragraphs can have other names in the new file, so the caret goes by what they say.
        let old = self.index.get(&self.focus.block).copied().unwrap_or(0);
        let text = self.paragraph().to_owned();
        let below = self.paras.len().saturating_sub(old);
        let mut blocks = Vec::new();
        let docx = &new.editor.docx;
        let part = if docx.parts.contains_key(&self.part) {
            self.part.clone()
        } else {
            docx.main.clone()
        };
        let body = if part == docx.main {
            docx.body_blocks()
        } else {
            docx.part_blocks(&part)
        };
        each_para(&body, &mut |p| blocks.push(p.clone()));
        let says = |i: &usize| blocks.get(*i).is_some_and(|p| p.text == text);
        let place = [Some(old), blocks.len().checked_sub(below)]
            .into_iter()
            .flatten()
            .find(says)
            .unwrap_or(old.min(blocks.len().saturating_sub(1)));
        let focus = Spot {
            block: blocks.get(place).map_or(String::new(), |p| p.id.clone()),
            offset: self.focus.offset,
        };
        self.change(None, |s| {
            let options = std::mem::take(&mut s.editor.options);
            let track = s.editor.track;
            s.editor = new.editor;
            s.editor.options = options;
            s.editor.track = track;
            s.show_changes |= new.show_changes;
            s.part = part;
            s.anchor = focus.clone();
            s.focus = focus;
            Ok(())
        })?;
        self.saved = self.revision;
        self.name = new.name;
        Ok(())
    }

    pub fn undo(&mut self) -> Result<bool, String> {
        self.step(true)
    }

    pub fn redo(&mut self) -> Result<bool, String> {
        self.step(false)
    }

    /// Puts text at the caret, after which the caret follows it.
    fn put(&mut self, text: &str) -> Result<(), String> {
        let at = self.editor.find_para(&self.focus.block)?;
        let before = self.editor.para(&at).text;
        self.run(&Op::InsertText {
            block: self.focus.block.clone(),
            offset: chars(&before, self.focus.offset),
            text: text.to_owned(),
            text_format: self.pending.clone(),
        })?;
        let after = self.editor.para(&at).text.len();
        self.focus.offset += after.saturating_sub(before.len());
        self.anchor = self.focus.clone();
        Ok(())
    }

    /// Divides the paragraph at the caret, which goes to the second half.
    fn split(&mut self) -> Result<(), String> {
        let at = self.editor.find_para(&self.focus.block)?;
        let text = self.editor.para(&at).text;
        let blocks = self.run(&Op::SplitBlock {
            block: self.focus.block.clone(),
            offset: chars(&text, self.focus.offset),
        })?;
        self.focus = Spot {
            block: blocks.last().cloned().ok_or("The paragraph was lost.")?,
            offset: 0,
        };
        self.anchor = self.focus.clone();
        Ok(())
    }

    fn delete_text(&mut self, block: &str, start: usize, end: usize) -> Result<(), String> {
        if start >= end {
            return Ok(());
        }
        let text = self.text(block);
        let (start, end) = (chars(text, start), chars(text, end));
        self.run(&Op::DeleteText {
            block: block.to_owned(),
            start,
            end,
        })?;
        Ok(())
    }

    fn remove_selection(&mut self) -> Result<(), String> {
        if !self.has_selection() {
            return Ok(());
        }
        let (from, to) = self.range();
        if from.block == to.block {
            self.delete_text(&from.block, from.offset, to.offset)?;
        } else {
            let first = self.editor.find_para(&from.block)?;
            let last = self.editor.find_para(&to.block)?;
            if self.editor.between(&first, &last).is_some() {
                self.editor
                    .delete_across((&first, from.offset), (&last, to.offset))?;
            } else {
                // Cells keep their place in the table and only lose their text.
                for (block, start, end) in self.selected() {
                    self.delete_text(&block, start, end)?;
                }
            }
        }
        self.focus = from;
        self.anchor = self.focus.clone();
        Ok(())
    }

    /// Puts text in place of the selection.
    fn put_over(&mut self, text: &str) -> Result<(), String> {
        let (from, to) = self.range();
        if !self.tracking() || from.block != to.block || from.offset == to.offset {
            self.remove_selection()?;
            return self.put(text);
        }
        // The new text goes after the text it replaces, which stays visible.
        self.focus = to.clone();
        self.anchor = to.clone();
        self.put(text)?;
        self.delete_text(&from.block, from.offset, to.offset)?;
        self.focus.offset -= to.offset - from.offset;
        self.anchor = self.focus.clone();
        Ok(())
    }

    /// Typed or pasted text. Each line of it becomes a paragraph.
    pub fn insert(&mut self, text: &str) -> Result<(), String> {
        let text: String = text
            .replace("\r\n", "\n")
            .chars()
            .map(|c| if c == '\r' { '\n' } else { c })
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        if text.is_empty() {
            return Ok(());
        }
        let lines: Vec<&str> = text.split('\n').collect();
        if lines.len() > MAX_PASTED_LINES {
            return Err(format!(
                "That is {} lines. Paste at most {MAX_PASTED_LINES} at a time.",
                lines.len()
            ));
        }
        // Undo takes back a word at a time.
        let new_word = text.starts_with(char::is_whitespace)
            && !self
                .text(&self.focus.block)
                .get(..self.focus.offset)
                .is_some_and(|t| t.ends_with(char::is_whitespace));
        if self.has_selection() || new_word || lines.len() > 1 {
            self.burst = None;
        }
        self.change(Some(Burst::Typing), |s| {
            if lines.len() == 1 {
                s.put_over(&text)?;
                s.pending = None;
                return Ok(());
            }
            s.remove_selection()?;
            for (i, line) in lines.iter().enumerate() {
                if i > 0 {
                    s.split()?;
                }
                if !line.is_empty() {
                    s.put(line)?;
                }
            }
            s.pending = None;
            Ok(())
        })
    }

    /// Return. In an empty list item it ends the list.
    pub fn enter(&mut self) -> Result<(), String> {
        let ends_list = !self.has_selection()
            && self
                .para(&self.focus.block)
                .is_some_and(|p| p.text.is_empty() && p.label.is_some());
        self.change(None, |s| {
            if ends_list {
                return s.list_op(&s.focus.block.clone(), ListKind::None, None);
            }
            s.remove_selection()?;
            s.split()
        })
    }

    /// Shift-Return: a new line in the same paragraph.
    pub fn line_break(&mut self) -> Result<(), String> {
        self.change(None, |s| {
            s.remove_selection()?;
            s.put("\n")
        })
    }

    /// Backspace or, going forward, Delete. `word` takes a whole word.
    pub fn delete(&mut self, side: Side, word: bool) -> Result<(), String> {
        if self.has_selection() {
            return self.change(None, Self::remove_selection);
        }
        let here = self.focus.clone();
        let there = self.beside(&here, side, word);
        if there.block == here.block {
            if there == here {
                return Ok(());
            }
            let (a, b) = (here.offset.min(there.offset), here.offset.max(there.offset));
            return self.change(Some(Burst::Deleting), |s| {
                s.delete_text(&here.block, a, b)?;
                s.focus.offset = a;
                s.anchor = s.focus.clone();
                Ok(())
            });
        }
        if side == Side::Back && self.para(&here.block).is_some_and(|p| p.label.is_some()) {
            return self.change(None, |s| s.list_op(&here.block, ListKind::None, None));
        }
        let (first, second) = match side {
            Side::Back => (there, here),
            Side::Forward => (here, there),
        };
        // A table, or the edge of a cell, is between them.
        let (a, b) = (
            self.editor.find_para(&first.block)?,
            self.editor.find_para(&second.block)?,
        );
        if self.editor.between(&a, &b).is_none_or(|b| !b.is_empty()) {
            return Ok(());
        }
        self.change(None, |s| {
            s.run(&Op::JoinBlocks {
                block: first.block.clone(),
            })?;
            s.focus = first;
            s.anchor = s.focus.clone();
            Ok(())
        })
    }

    pub fn cut(&mut self) -> Result<Option<Clip>, String> {
        let clip = self.copy();
        if let Some(loss) = clip.as_ref().and_then(Clip::loss) {
            return Err(format!(
                "This cannot be cut, because it could not be pasted again. {loss}"
            ));
        }
        self.delete_selection()?;
        Ok(clip)
    }

    pub fn delete_selection(&mut self) -> Result<(), String> {
        if !self.has_selection() {
            return Ok(());
        }
        self.change(None, Self::remove_selection)
    }

    /// Formats the selection, or the text typed next when nothing is selected.
    pub fn format_text(&mut self, format: TextFormat) -> Result<(), String> {
        if !self.has_selection() {
            self.pending = Some(look::over(format, self.pending.take()));
            self.burst = None;
            return Ok(());
        }
        let ranges = self.selected();
        self.change(None, |s| {
            for (block, start, end) in ranges {
                if start == end {
                    continue;
                }
                let text = s.text(&block);
                let (start, end) = (chars(text, start), chars(text, end));
                s.run(&Op::FormatText {
                    block,
                    to: None,
                    find: None,
                    start: Some(start),
                    end: Some(end),
                    text_format: format.clone(),
                })?;
            }
            Ok(())
        })
    }

    pub fn toggle(&mut self, what: Toggle) -> Result<(), String> {
        let look = self.look();
        let mut format = TextFormat::default();
        match what {
            Toggle::Bold => format.bold = Some(!look.bold),
            Toggle::Italic => format.italic = Some(!look.italic),
            Toggle::Underline => format.underline = Some(!look.underline),
            Toggle::Strike => format.strike = Some(!look.strike),
        }
        self.format_text(format)
    }

    /// Makes the selected text a link, or adds the address as linked text at the caret.
    pub fn link(&mut self, address: &str) -> Result<(), String> {
        let address = address.trim().to_owned();
        let format = TextFormat {
            link: Some(address.clone()),
            ..TextFormat::default()
        };
        if self.has_selection() {
            return self.format_text(format);
        }
        self.change(None, |s| {
            s.pending = Some(format);
            s.put(&address)?;
            s.pending = None;
            Ok(())
        })
    }

    fn each_selected(
        &mut self,
        work: impl Fn(&mut Self, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        let blocks = self.selected();
        self.change(None, |s| blocks.iter().try_for_each(|b| work(s, &b.0)))
    }

    pub fn format_paragraph(&mut self, format: ParaFormat) -> Result<(), String> {
        self.each_selected(|s, block| {
            s.run(&Op::FormatParagraph {
                block: block.to_owned(),
                to: None,
                paragraph_format: format.clone(),
            })
            .map(drop)
        })
    }

    pub fn set_style(&mut self, name: &str) -> Result<(), String> {
        self.format_paragraph(ParaFormat {
            style: Some(name.to_owned()),
            ..ParaFormat::default()
        })
    }

    pub fn set_align(&mut self, align: Align) -> Result<(), String> {
        self.format_paragraph(ParaFormat {
            align: Some(align),
            ..ParaFormat::default()
        })
    }

    fn list_op(&mut self, block: &str, kind: ListKind, level: Option<usize>) -> Result<(), String> {
        self.run(&Op::SetList {
            block: block.to_owned(),
            to: None,
            kind,
            level,
            start: None,
        })
        .map(drop)
    }

    /// Makes the selected paragraphs a list of this kind, or plain when they are one already.
    pub fn toggle_list(&mut self, kind: ListKind) -> Result<(), String> {
        let kind = if self.look().list == Some(kind) {
            ListKind::None
        } else {
            kind
        };
        self.each_selected(|s, block| s.list_op(block, kind, None))
    }

    /// Moves list items a level in or out, and other paragraphs by half an inch.
    pub fn indent(&mut self, inward: bool) -> Result<(), String> {
        self.each_selected(|s, block| {
            let Some(para) = s.para(block).cloned() else {
                return Ok(());
            };
            if let Some(label) = &para.label {
                let old = para.props.num_level.unwrap_or(0);
                let level = if inward {
                    old + 1
                } else {
                    old.saturating_sub(1)
                };
                let numbering = &s.docx().formats.numbering;
                let list = para.props.num_id.unwrap_or(0);
                if level == old || numbering.level(list, level).is_none() {
                    return Ok(());
                }
                let kind = if label.bullet {
                    ListKind::Bullet
                } else {
                    ListKind::Number
                };
                return s.list_op(block, kind, Some(level));
            }
            let left = para.props.left.unwrap_or(0.0) + if inward { 36.0 } else { -36.0 };
            s.run(&Op::FormatParagraph {
                block: block.to_owned(),
                to: None,
                paragraph_format: ParaFormat {
                    indent_left: Some(left.max(0.0)),
                    ..ParaFormat::default()
                },
            })
            .map(drop)
        })
    }

    /// Tab: the next cell in a table, a level in a list, and otherwise a tab.
    pub fn tab(&mut self, back: bool) -> Result<(), String> {
        if let Some(spot) = self.table() {
            return self.next_cell(&spot, back);
        }
        let listed = self
            .para(&self.focus.block)
            .is_some_and(|p| p.label.is_some());
        if listed || back {
            return self.indent(!back);
        }
        self.insert("\t")
    }

    fn next_cell(&mut self, spot: &TableSpot, back: bool) -> Result<(), String> {
        let at = spot.cells.iter().position(|c| *c == spot.cell).unwrap_or(0);
        let next = if back {
            at.checked_sub(1)
        } else {
            Some(at + 1)
        };
        let Some(next) = next else {
            return Ok(());
        };
        if next == spot.cells.len() {
            self.edit_table(TableEdit::RowBelow)?;
            let table = self.editor.find(&self.focus.block)?;
            let xml = self.editor.docx.xml(&table.part);
            let table = xml.ancestors(table.node).find(|n| xml.is(*n, "tbl"));
            let first = table.and_then(|node| {
                let at = super::edit::At {
                    part: self.part.clone(),
                    node,
                };
                self.cell(&at, spot.rows, 0)
            });
            if let Some(first) = first {
                self.anchor = first.clone();
                self.focus = first;
            }
            return Ok(());
        }
        let block = spot.cells[next].clone();
        let end = self.text(&block).len();
        self.anchor = Spot {
            block: block.clone(),
            offset: 0,
        };
        self.focus = Spot { block, offset: end };
        self.moved();
        Ok(())
    }

    /// Says whether a paragraph from the caret on stays below the new block.
    fn insert_block(&mut self, block: serde_json::Value) -> Result<bool, String> {
        let mut is_before = false;
        self.change(None, |s| {
            s.remove_selection()?;
            let here = s.focus.block.clone();
            let at = s.editor.find_para(&here)?;
            let text = s.editor.para(&at).text;
            let half = s.focus.offset > 0 && s.focus.offset < text.len();
            if half {
                s.split()?;
            }
            // The text after the caret stays below. So does an empty paragraph, for text to come.
            is_before = half || s.focus.offset == 0;
            let side = if is_before { "before" } else { "after" };
            let op = json!({"op": "insert", side: s.focus.block, "blocks": [block]});
            let op = Op::deserialize(&op).map_err(|e| e.to_string())?;
            let new = s.run(&op)?;
            let first = new.first().ok_or("Nothing was added.")?;
            let place = s.editor.find(first)?;
            s.focus = Spot {
                block: s.first_paragraph(&place)?,
                offset: 0,
            };
            s.anchor = s.focus.clone();
            Ok(())
        })?;
        Ok(is_before)
    }

    fn first_paragraph(&self, at: &super::edit::At) -> Result<String, String> {
        let xml = self.editor.docx.xml(&at.part);
        std::iter::once(at.node)
            .chain(xml.descendants(at.node))
            .find(|n| xml.is(*n, "p"))
            .map(|n| self.editor.id_of(&at.part, n))
            .ok_or_else(|| "The new block has no text.".into())
    }

    pub fn insert_table(&mut self, rows: usize, columns: usize) -> Result<(), String> {
        let cells = vec![vec![""; columns.clamp(1, 63)]; rows.clamp(1, 500)];
        self.insert_block(json!({"type": "table", "rows": cells}))?;
        Ok(())
    }

    pub fn insert_picture(&mut self, name: &str, bytes: Arc<[u8]>) -> Result<(), String> {
        self.editor.options.pictures.insert(name.to_owned(), bytes);
        let done = self.insert_block(json!({"type": "image", "path": name}));
        self.editor.options.pictures.remove(name);
        done.map(|_| ())
    }

    pub fn insert_page_break(&mut self) -> Result<(), String> {
        let is_before = self.insert_block(json!({"type": "page_break"}))?;
        self.go(Motion::Character(Side::Forward), false);
        if is_before {
            // From the end of the break's own paragraph to the text that moved to the next page
            self.go(Motion::Character(Side::Forward), false);
        }
        Ok(())
    }

    pub fn edit_table(&mut self, edit: TableEdit) -> Result<(), String> {
        let Some(spot) = self.table() else {
            return Err("Put the caret in a table first.".into());
        };
        let table = spot.id.clone();
        let count = None;
        let (op, target) = match edit {
            TableEdit::RowAbove | TableEdit::RowBelow => {
                let after_row = spot.row + usize::from(edit == TableEdit::RowBelow);
                let op = Op::InsertRows {
                    table,
                    after_row,
                    rows: Vec::new(),
                    count,
                };
                (op, Some((after_row, spot.column)))
            }
            TableEdit::ColumnLeft | TableEdit::ColumnRight => {
                let right = edit == TableEdit::ColumnRight;
                let after_column = spot.column + if right { spot.span } else { 0 };
                let op = Op::InsertColumns {
                    table,
                    after_column,
                    columns: Vec::new(),
                    count,
                };
                (op, Some((spot.row, after_column)))
            }
            TableEdit::DeleteRow if spot.rows > 1 => {
                let row = spot.row + 1;
                (
                    Op::DeleteRows { table, row, count },
                    Some((spot.row, spot.column)),
                )
            }
            TableEdit::DeleteColumn if spot.columns > 1 => {
                let column = spot.column + 1;
                let op = Op::DeleteColumns {
                    table,
                    column,
                    count,
                };
                (op, Some((spot.row, spot.column)))
            }
            _ => (
                Op::Delete {
                    block: table,
                    to: None,
                },
                None,
            ),
        };
        self.change(None, |s| {
            let beside = target.is_none().then(|| s.outside(&spot));
            // A table takes its id from its first cell, so find it by its place afterwards.
            let place = s.editor.find(&spot.id)?;
            s.run(&op)?;
            s.focus = match (target, beside) {
                (Some((row, column)), _) => s
                    .cell(&place, row, column)
                    .ok_or("The table has no cell there.")?,
                (None, beside) => beside.flatten().unwrap_or_default(),
            };
            s.anchor = s.focus.clone();
            Ok(())
        })
    }

    pub fn matches(&self, query: &str) -> Vec<Match> {
        let mut found = self.all_matches(query);
        found.truncate(MAX_MATCHES);
        found
    }

    /// Every match in the part the caret is in.
    fn all_matches(&self, query: &str) -> Vec<Match> {
        if query.is_empty() {
            return Vec::new();
        }
        let Ok(find) = RegexBuilder::new(&regex::escape(query))
            .case_insensitive(true)
            .build()
        else {
            return Vec::new();
        };
        self.paras
            .iter()
            .flat_map(|p| {
                find.find_iter(&p.text).map(|m| Match {
                    block: p.id.clone(),
                    start: m.start(),
                    end: m.end(),
                })
            })
            .collect()
    }

    /// The first of these matches, which are in reading order, that is not before the selection.
    pub fn next_match(&self, found: &[Match]) -> Option<usize> {
        let place = |block: &str, offset| (self.index.get(block).copied(), offset);
        let from = self.range().0;
        let from = place(&from.block, from.offset);
        let next = found.partition_point(|m| place(&m.block, m.start) < from);
        (next < found.len()).then_some(next)
    }

    pub fn select(&mut self, found: &Match) {
        self.anchor = Spot {
            block: found.block.clone(),
            offset: found.start,
        };
        self.focus = Spot {
            block: found.block.clone(),
            offset: found.end,
        };
        self.moved();
    }

    pub fn replace(&mut self, found: &Match, with: &str) -> Result<(), String> {
        self.select(found);
        self.change(None, |s| {
            if with.is_empty() {
                return s.remove_selection();
            }
            s.put_over(with)
        })
    }

    /// Replaces every match and says how many there were.
    pub fn replace_all(&mut self, query: &str, with: &str) -> Result<usize, String> {
        let found = self.all_matches(query);
        if found.is_empty() {
            return Ok(0);
        }
        self.change(None, |s| {
            // From the end, so that the places of the others still hold.
            for same in found.chunk_by(|a, b| a.block == b.block) {
                let at = s.editor.find_para(&same[0].block)?;
                for m in same.iter().rev() {
                    s.editor.replace_range(&at, m.start, m.end, with)?;
                }
            }
            Ok(())
        })?;
        Ok(found.len())
    }

    pub fn comments(&self) -> Vec<Comment> {
        comments(&self.editor.docx)
    }

    /// Comments on the selection, or on the word or paragraph at the caret.
    pub fn comment(&mut self, text: &str) -> Result<(), String> {
        let (block, start, end) = self
            .selected()
            .into_iter()
            .find(|(_, start, end)| start < end)
            .unwrap_or_else(|| {
                let (from, to) = self.word_at(&self.focus);
                (self.focus.block.clone(), from, to)
            });
        let own = self.text(&block);
        let range = (start < end).then(|| (chars(own, start), chars(own, end)));
        self.review(&Op::AddComment {
            block,
            find: None,
            start: range.map(|r| r.0),
            end: range.map(|r| r.1),
            text: text.trim().to_owned(),
        })
    }

    pub fn reply(&mut self, comment: &str, text: &str) -> Result<(), String> {
        self.review(&Op::ReplyComment {
            comment: comment.to_owned(),
            text: text.trim().to_owned(),
        })
    }

    pub fn resolve(&mut self, comment: &str, resolved: bool) -> Result<(), String> {
        self.review(&Op::ResolveComment {
            comment: comment.to_owned(),
            resolved,
        })
    }

    pub fn delete_comment(&mut self, comment: &str) -> Result<(), String> {
        self.review(&Op::DeleteComment {
            comment: comment.to_owned(),
        })
    }

    pub fn changes(&self) -> Vec<Tracked> {
        changes(&self.editor.docx)
    }

    /// Where the text of a tracked change is or was. `None` when the caret cannot go there now.
    pub fn change_spot(&self, change: &Tracked) -> Option<Match> {
        let block = change.block.clone()?;
        let para = &self.paras[*self.index.get(&block)?];
        let mut own = para
            .pieces
            .iter()
            .filter(|p| p.change.as_ref().is_some_and(|c| c.id == change.id));
        let (start, end) = own.next().map_or((0, 0), |first| {
            (first.start, own.next_back().unwrap_or(first).end)
        });
        Some(Match { block, start, end })
    }

    /// Accepts or rejects the tracked changes with these ids, or all of them without any.
    pub fn settle_changes(&mut self, accept: bool, changes: Vec<String>) -> Result<(), String> {
        let author = None;
        self.review(&if accept {
            Op::AcceptChanges { changes, author }
        } else {
            Op::RejectChanges { changes, author }
        })
    }

    fn review(&mut self, op: &Op) -> Result<(), String> {
        self.change(None, |s| s.run(op).map(drop))
    }
}
