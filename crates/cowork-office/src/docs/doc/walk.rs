//! Goes through the text of the file and writes it as the stories of the new document.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use crate::zip_guard::MAX_OOXML_TEXT_CHARS;

use super::super::codepage;
use super::super::wml::{
    Anchor, Change, Comment, Drawing, Finished, List, ListUse, Look, Media, Note, Place, Position,
    Section, Stamp, Story,
};
use super::bytes::{Plc, i32_at, part, u16_at, u32_at};
use super::details::{self, CommentHead};
use super::file::{File, Story as Kind, Table};
use super::lists::Lists;
use super::looks::{ChangedBy, CharLook, ParaLook, apply_para};
use super::old;
use super::pictures::{BoxTexts, Drawings, EMU_PER_TWIP};
use super::rows;
use super::sections::Setup;
use super::sprm;
use super::styles::Styles;
use super::text::{Changes, Said, Text};

pub const TOO_LONG: &str = "The document is too long to show with its formatting.";
/// Looks that are kept to be used again.
const MAX_LOOKS: usize = 20_000;
/// XML of all parts together.
const MAX_XML: usize = 8 * MAX_OOXML_TEXT_CHARS;
const MAX_OLD_LISTS: usize = 2000;
const MAX_CHANGES: usize = 256 * 1024 * 1024;

/// Something at a place in the text that is not a character. At the same place, ends come first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Mark {
    EndBookmark(usize),
    EndComment(usize),
    BeginBookmark(usize),
    BeginComment(usize),
    Comment(usize),
    /// Whether it is a footnote, its number, and whether its mark is text of its own.
    Note(bool, usize, bool),
}

/// A shape's place on the page.
struct Spot {
    shape: u32,
    /// Left, top, right, bottom.
    area: [i32; 4],
    flags: u16,
}

/// A field that is open.
enum Field {
    Kept,
    /// Only its result is shown.
    Plain,
    /// The code of such a field, and what to show for it.
    PlainCode(Option<String>),
}

struct CharsHere {
    look: CharLook,
    out: Look,
    page: u16,
}

pub struct Walker<'a> {
    file: &'a File,
    text: &'a Text,
    styles: &'a Styles,
    pub lists: Lists,
    drawings: &'a Drawings<'a>,
    pub media: Media,
    authors: Vec<String>,
    stamps: HashMap<ChangedBy, Arc<Stamp>>,
    looks: HashMap<(Said, u16), Rc<CharsHere>>,
    marks: BTreeMap<usize, Vec<Mark>>,
    spots: HashMap<usize, Spot>,
    bookmarks: Vec<String>,
    /// Text boxes of the body, and those of headers.
    boxes: [BoxTexts; 2],
    inline: HashMap<usize, Option<Drawing>>,
    /// The numbering of the last paragraph that had its own, and its list.
    old_list: Option<(Vec<u8>, u8, u32)>,
    next_id: u32,
    written: usize,
    /// Bytes of formatting that were gone through. Many places can share the same ones.
    changes_read: usize,
    pub has_objects: bool,
}

/// Where each piece of a story is, such as each footnote.
fn ranges(list: Plc<'_>, start: usize, length: usize) -> Vec<Range<usize>> {
    let end = start + length;
    let mut from = start;
    let mut out = Vec::new();
    for index in 0..list.len() {
        // Stories follow each other, so a list that goes back is damaged.
        let range = list.range(index);
        let to = start.saturating_add(range.end).clamp(from, end);
        out.push(start.saturating_add(range.start).clamp(from, to)..to);
        from = to;
    }
    out
}

impl<'a> Walker<'a> {
    pub fn new(
        file: &'a File,
        text: &'a Text,
        styles: &'a Styles,
        lists: Lists,
        drawings: &'a Drawings<'a>,
    ) -> Self {
        let mut out = Self {
            file,
            text,
            styles,
            lists,
            drawings,
            media: Media::default(),
            authors: details::change_authors(file),
            stamps: HashMap::new(),
            looks: HashMap::new(),
            marks: BTreeMap::new(),
            spots: HashMap::new(),
            bookmarks: Vec::new(),
            boxes: Default::default(),
            inline: HashMap::new(),
            old_list: None,
            next_id: 1000,
            written: 0,
            changes_read: 0,
            has_objects: false,
        };
        out.find_spots(Table::Shapes, Kind::Body);
        out.find_spots(Table::HeaderShapes, Kind::Headers);
        for (name, from, to) in details::bookmarks(file) {
            let id = out.bookmarks.len();
            out.bookmarks.push(name);
            out.mark(from, Mark::BeginBookmark(id));
            out.mark(to, Mark::EndBookmark(id));
        }
        out
    }

    fn mark(&mut self, at: usize, mark: Mark) {
        self.marks.entry(at).or_default().push(mark);
    }

    fn find_spots(&mut self, table: Table, story: Kind) {
        if self.file.is_old() {
            return;
        }
        let list = Plc::new(self.file.table(table), 26);
        let start = self.file.story(story).0;
        for index in 0..list.len() {
            let data = list.data(index);
            let number = |at| i32_at(data, at).unwrap_or(0);
            let (Some(at), Some(shape)) = (list.position(index), u32_at(data, 0)) else {
                continue;
            };
            self.spots.insert(
                start.saturating_add(at),
                Spot {
                    shape,
                    area: [number(4), number(8), number(12), number(16)],
                    flags: u16_at(data, 20).unwrap_or(0),
                },
            );
        }
    }

    /// Text boxes come first, since the shapes that hold them are written with their text.
    pub fn text_boxes(&mut self) -> Result<(), String> {
        for (index, (table, kind)) in [
            (Table::TextBoxes, Kind::TextBoxes),
            (Table::HeaderTextBoxes, Kind::HeaderTextBoxes),
        ]
        .into_iter()
        .enumerate()
        {
            let (start, length) = self.file.story(kind);
            let list = Plc::new(self.file.table(table), 22);
            let mut texts = BoxTexts::default();
            for (number, range) in ranges(list, start, length).into_iter().enumerate() {
                let data = list.data(number);
                // The last one, and ones that are kept for later, are in no shape.
                let used = u16_at(data, 8) == Some(0) && number + 1 < list.len().max(2);
                let text = if used {
                    self.story(kind, range)?
                } else {
                    Finished::default()
                };
                if let Some(shape) = u32_at(data, 14).filter(|s| used && *s != 0) {
                    texts.by_shape.entry(shape).or_insert(number);
                }
                texts.list.push(text);
            }
            self.boxes[index] = texts;
        }
        Ok(())
    }

    pub fn notes(&mut self, footnotes: bool) -> Result<Vec<Note>, String> {
        let (marks, texts, kind) = if footnotes {
            (Table::FootnoteMarks, Table::FootnoteText, Kind::Footnotes)
        } else {
            (Table::EndnoteMarks, Table::EndnoteText, Kind::Endnotes)
        };
        let marks = Plc::new(self.file.table(marks), 2);
        let (start, length) = self.file.story(kind);
        let ranges = ranges(Plc::new(self.file.table(texts), 0), start, length);
        let mut out = Vec::new();
        for (index, range) in ranges.into_iter().enumerate().take(marks.len()) {
            let Some(at) = marks.position(index) else {
                break;
            };
            let custom = u16_at(marks.data(index), 0) == Some(0);
            self.mark(at, Mark::Note(footnotes, index + 1, custom));
            let text = self.story(kind, range)?;
            out.push(Note { text });
        }
        Ok(out)
    }

    pub fn comments(&mut self) -> Result<Vec<Comment>, String> {
        let heads = details::comments(self.file);
        let (start, length) = self.file.story(Kind::Comments);
        let list = Plc::new(self.file.table(Table::CommentText), 0);
        let ranges = ranges(list, start, length);
        let mut out = Vec::new();
        for (id, (head, range)) in heads.into_iter().zip(ranges).enumerate() {
            let CommentHead {
                mark,
                range: about,
                author,
                initials,
                date,
            } = head;
            if let Some((from, to)) = about {
                self.mark(from, Mark::BeginComment(id));
                self.mark(to, Mark::EndComment(id));
            }
            self.mark(mark, Mark::Comment(id));
            out.push(Comment {
                by: Stamp { author, date },
                initials,
                text: self.story(Kind::Comments, range)?,
            });
        }
        Ok(out)
    }

    /// Headers and footers. Each section learns which of them it has.
    pub fn bands(
        &mut self,
        sections: &mut [Setup],
        separators: u8,
    ) -> Result<Vec<(bool, Finished)>, String> {
        const ORDER: [(bool, &str); 6] = [
            (true, "even"),
            (true, "default"),
            (false, "even"),
            (false, "default"),
            (true, "first"),
            (false, "first"),
        ];
        let (start, length) = self.file.story(Kind::Headers);
        let list = Plc::new(self.file.table(Table::Headers), 0);
        let old = self.file.is_old();
        // The lines above notes come first.
        let first = if old {
            (separators & 0x3f).count_ones() as usize
        } else {
            6
        };
        let mut ranges = ranges(list, start, length).into_iter().skip(first);
        let mut out = Vec::new();
        for section in sections {
            for (index, (header, pages)) in ORDER.into_iter().enumerate() {
                if old && section.bands & (1 << index) == 0 {
                    continue;
                }
                let Some(range) = ranges.next() else {
                    return Ok(out);
                };
                // An empty one is the same as in the section before.
                if range.is_empty() {
                    continue;
                }
                // The last paragraph mark only keeps the stories apart.
                let range = range.start..(range.end - 1).max(range.start + 1);
                section.page.bands.push((header, pages, out.len()));
                out.push((header, self.story(Kind::Headers, range)?));
            }
        }
        Ok(out)
    }

    /// The body comes last, when all that it refers to is known.
    pub fn body(&mut self, sections: &[Setup]) -> Result<Finished, String> {
        let (start, length) = self.file.story(Kind::Body);
        let mut story = Story::new(self.next_id);
        self.paragraphs(&mut story, Kind::Body, start..start + length, sections)?;
        // Text of boxes that no shape on the pages holds is better at the end than lost.
        let (start, length) = self.file.story(Kind::TextBoxes);
        let list = Plc::new(self.file.table(Table::TextBoxes), 22);
        let taken: HashSet<usize> = self.boxes[0].taken.borrow().iter().copied().collect();
        for (index, range) in ranges(list, start, length).into_iter().enumerate() {
            let left = !taken.contains(&index);
            let has_text = self.units(range.clone()).iter().any(|u| *u > 32);
            let used = u16_at(list.data(index), 8) == Some(0) && index + 1 < list.len().max(2);
            if left && has_text && used {
                self.paragraphs(&mut story, Kind::TextBoxes, range, &[])?;
            }
        }
        Ok(self.finish(story))
    }

    fn finish(&mut self, story: Story) -> Finished {
        let out = story.finish();
        self.next_id = out.next_id;
        self.written += out.xml.len();
        out
    }

    fn story(&mut self, kind: Kind, range: Range<usize>) -> Result<Finished, String> {
        let mut story = Story::new(self.next_id);
        self.paragraphs(&mut story, kind, range, &[])?;
        Ok(self.finish(story))
    }

    fn units(&self, range: Range<usize>) -> &'a [u16] {
        let end = range.end.min(self.text.units.len());
        self.text.units.get(range.start..end).unwrap_or_default()
    }

    fn paragraphs(
        &mut self,
        story: &mut Story,
        kind: Kind,
        range: Range<usize>,
        sections: &[Setup],
    ) -> Result<(), String> {
        let units = self.units(range.clone());
        let end = range.start + units.len();
        let mut at = range.start;
        let mut fields = Vec::new();
        let mut sections = sections.iter().peekable();
        self.old_list = None;
        while at < end {
            if self.is_full(story) {
                return Err(TOO_LONG.into());
            }
            while sections.next_if(|s| s.end <= at).is_some() {}
            let section_end = sections.peek().map(|s| s.end);
            let is_end = |at: usize, unit: u16| match unit {
                0x0d | 0x07 => true,
                0x0c => section_end == Some(at + 1) || self.text.para_ends_at(at),
                _ => false,
            };
            let rest = &units[at - range.start..];
            let length = rest
                .iter()
                .enumerate()
                .position(|(i, u)| is_end(at + i, *u));
            let mark = length.map_or(end, |length| at + length);
            let look = self.para(mark.min(end - 1));
            let chars = at..mark;
            self.inline(story, kind, chars, look.0.style, &mut fields);
            // Marks after the last character belong to the last paragraph.
            let last = mark + 1 >= end;
            self.marks_to(story, kind, mark + usize::from(last), look.0.style);
            if length.is_none() {
                self.end_para(story, &look.0, mark - 1, None);
                break;
            }
            // The last section's page setup is not in a paragraph.
            let page = sections.next_if(|s| s.end == mark + 1);
            let page = page.filter(|_| sections.peek().is_some());
            self.end(story, mark, look, page.map(|s| &s.page));
            at = mark + 1;
        }
        Ok(())
    }

    fn is_full(&self, story: &Story) -> bool {
        story.size() > MAX_OOXML_TEXT_CHARS
            || self.written + story.size() > MAX_XML
            || self.changes_read > MAX_CHANGES
    }

    /// The formatting of the paragraph that ends at the mark, and all changes that make it up.
    fn para(&mut self, mark: usize) -> (ParaLook, Vec<Vec<u8>>) {
        let said = self.text.para_at(mark);
        let own = self.file.main.get(said.changes).unwrap_or_default();
        let mut look = ParaLook {
            style: u16_at(own, 0).unwrap_or(0),
            ..ParaLook::default()
        };
        let own = own.get(2..).unwrap_or_default();
        let mut all = vec![if self.file.is_old() {
            old::translate(own)
        } else {
            own.to_vec()
        }];
        all.extend(self.piece_changes(said.piece));
        for changes in &all {
            apply_para(&mut look, changes);
        }
        for place in std::mem::take(&mut look.more).into_iter().take(4) {
            let size = u16_at(&self.file.data, place).unwrap_or(0);
            let changes = part(&self.file.data, place.saturating_add(2), size.into());
            apply_para(&mut look, changes);
            all.push(changes.to_vec());
        }
        self.changes_read += all.iter().map(Vec::len).sum::<usize>();
        super::styles::settle_frame(&mut look.para);
        look.para.style = self.styles.para_id(look.style);
        (look, all)
    }

    fn piece_changes(&self, changes: Changes) -> Option<Vec<u8>> {
        match changes {
            Changes::None => None,
            Changes::One(code, value) => {
                let code = if self.file.is_old() {
                    return Some(old::translate(&[code, value]));
                } else {
                    sprm::short_code(code)?
                };
                let [low, high] = code.to_le_bytes();
                Some(vec![low, high, value])
            }
            Changes::Shared(index) => {
                let changes = self.text.shared(self.file, index);
                Some(if self.file.is_old() {
                    old::translate(changes)
                } else {
                    changes.to_vec()
                })
            }
        }
    }

    fn end_para(
        &mut self,
        story: &mut Story,
        look: &ParaLook,
        mark: usize,
        page: Option<&Section>,
    ) {
        let mut para = look.para.clone();
        para.list = self.list(look);
        let chars = self.chars(mark, look.style).0;
        let section = page.map(Section::xml);
        story.end_para(look.depth, &para, &chars.out, section.as_deref());
    }

    fn end(
        &mut self,
        story: &mut Story,
        mark: usize,
        (mut look, changes): (ParaLook, Vec<Vec<u8>>),
        page: Option<&Section>,
    ) {
        let unit = self.units(mark..mark + 1).first().copied();
        let is_cell = unit == Some(0x07) || look.ends_inner_cell;
        if unit == Some(0x07) || look.ends_row || look.ends_inner_cell {
            look.depth = look.depth.max(1);
        }
        if look.ends_row {
            let mut row = rows::read(changes.iter().map(Vec::as_slice));
            row.change = self.chars(mark, look.style).0.out.change.clone();
            story.end_row(look.depth, row);
            return;
        }
        self.end_para(story, &look, mark, page);
        if is_cell {
            story.end_cell(look.depth);
        }
    }

    fn list(&mut self, look: &ParaLook) -> Option<(u32, u8)> {
        let (list, level) = self.styles.list(look.style);
        if look.list.is_some() || look.level.is_some() {
            let level = look.level.or(level).unwrap_or(0);
            let index = look.list.or(list)?;
            return self.lists.number(index, level);
        }
        let Some(numbering) = look.numbering.as_ref().filter(|_| look.numbering_kind > 0) else {
            self.old_list = None;
            return None;
        };
        let kind = look.numbering_kind;
        let level = if (1..=9).contains(&kind) { kind - 1 } else { 0 };
        let same = |old: &&(Vec<u8>, u8, u32)| old.0 == *numbering && old.1 == kind;
        if let Some(known) = self.old_list.as_ref().filter(same) {
            return Some((known.2, level));
        }
        if self.lists.uses.len() >= MAX_OLD_LISTS {
            return None;
        }
        let page = codepage::of_language(self.file.language);
        let read = old::numbering(numbering, kind, &self.styles.fonts, page);
        self.lists.uses.push(ListUse {
            list: self.lists.lists.len(),
            changes: Vec::new(),
        });
        self.lists.lists.push(List {
            levels: vec![read; usize::from(level) + 1],
        });
        let number = self.lists.uses.len() as u32;
        self.old_list = Some((numbering.clone(), kind, number));
        Some((number, level))
    }

    fn stamp(&mut self, by: ChangedBy) -> Arc<Stamp> {
        let authors = &self.authors;
        let stamp = self.stamps.entry(by).or_insert_with(|| {
            Arc::new(Stamp {
                author: authors.get(usize::from(by.0)).cloned().unwrap_or_default(),
                date: details::date(by.1),
            })
        });
        stamp.clone()
    }

    /// The look of a character, and where the next one with another look may start.
    fn chars(&mut self, at: usize, style: u16) -> (Rc<CharsHere>, usize) {
        let (said, end) = self.text.chars_at(at);
        let key = (said, style);
        if let Some(known) = self.looks.get(&key) {
            return (known.clone(), end);
        }
        let own = self
            .file
            .main
            .get(key.0.changes.clone())
            .unwrap_or_default();
        let own = if self.file.is_old() {
            old::translate(own)
        } else {
            own.to_vec()
        };
        let piece = self.piece_changes(key.0.piece).unwrap_or_default();
        self.changes_read += own.len() + piece.len();
        let look = self.styles.chars(&[&own, &piece], style);
        let change = Change {
            inserted: look.inserted.map(|by| self.stamp(by)),
            deleted: look.deleted.map(|by| self.stamp(by)),
        };
        let page = look
            .font
            .and_then(|f| self.styles.fonts.page(f))
            .or_else(|| look.language.map(codepage::of_language))
            .unwrap_or_else(|| codepage::of_language(self.file.language));
        let here = Rc::new(CharsHere {
            out: Look::new(&look.chars, change),
            look,
            page,
        });
        if self.looks.len() >= MAX_LOOKS {
            self.looks.clear();
        }
        self.looks.insert(key, here.clone());
        (here, end)
    }

    /// Writes the marks up to a place in the text.
    fn marks_to(&mut self, story: &mut Story, kind: Kind, at: usize, style: u16) {
        let start = self.file.story(kind).0;
        while let Some(place) = self.marks.range(start..=at).next().map(|m| *m.0) {
            let mut marks = self.marks.remove(&place).unwrap_or_default();
            marks.sort();
            for mark in marks {
                match mark {
                    Mark::BeginBookmark(id) => story.begin_bookmark(id, &self.bookmarks[id]),
                    Mark::EndBookmark(id) => story.end_bookmark(id),
                    Mark::BeginComment(id) => story.begin_comment(id),
                    Mark::EndComment(id) => story.end_comment(id),
                    Mark::Comment(id) => story.comment_reference(id),
                    Mark::Note(footnote, id, custom) => {
                        let look = self.chars(place, style).0;
                        story.note_reference(footnote, id, custom, &look.out);
                    }
                }
            }
        }
    }

    /// Writes the characters of a paragraph.
    fn inline(
        &mut self,
        story: &mut Story,
        kind: Kind,
        range: Range<usize>,
        style: u16,
        fields: &mut Vec<Field>,
    ) {
        let mut at = range.start;
        while at < range.end && !self.is_full(story) {
            self.marks_to(story, kind, at, style);
            let (here, end) = self.chars(at, style);
            let next = self.marks.range(at + 1..).next().map_or(end, |m| *m.0);
            let end = end.min(next).min(range.end).max(at + 1);
            let units = self.units(at..end);
            let mut index = 0;
            while index < units.len() && !self.is_full(story) {
                let plain = units[index..]
                    .iter()
                    .position(|u| is_special(*u, &here.look));
                let to = plain.map_or(units.len(), |p| index + p);
                if to > index {
                    let in_code = matches!(fields.last(), Some(Field::PlainCode(_)));
                    if !in_code {
                        let text = self.decode(&units[index..to], here.page);
                        story.text(&text, &here.out);
                    }
                    index = to;
                    continue;
                }
                let ahead = self.units(at + index..range.end);
                self.special(story, kind, at + index, ahead, &here, fields);
                index += 1;
            }
            at = end;
        }
    }

    fn decode(&self, units: &[u16], page: u16) -> String {
        if self.file.bytes_as_text {
            let bytes: Vec<u8> = units.iter().map(|u| *u as u8).collect();
            return codepage::decode(&bytes, page).into_owned();
        }
        let chars = char::decode_utf16(units.iter().copied());
        chars.map(|c| c.unwrap_or('\u{fffd}')).collect()
    }

    fn special(
        &mut self,
        story: &mut Story,
        kind: Kind,
        at: usize,
        ahead: &[u16],
        here: &CharsHere,
        fields: &mut Vec<Field>,
    ) {
        let (look, out) = (&here.look, &here.out);
        let hidden = matches!(fields.last(), Some(Field::PlainCode(_)));
        match ahead[0] {
            0x13 => fields.push(self.begin_field(story, ahead, here, hidden)),
            0x14 => match fields.last_mut() {
                Some(Field::Kept) => story.separate_field(out),
                Some(field) => {
                    if let Field::PlainCode(Some(value)) = field {
                        story.text(value, out);
                    }
                    *field = Field::Plain;
                }
                None => {}
            },
            0x15 => match fields.pop() {
                Some(Field::Kept) => story.end_field(out),
                Some(Field::PlainCode(Some(value))) => story.text(&value, out),
                _ => {}
            },
            // A picture is looked at even in the code of a field, where forms have their settings.
            0x01 if look.is_form => {
                let value = look
                    .picture
                    .and_then(|p| details::form_value(self.file, p as usize));
                if let (Some(value), Some(Field::PlainCode(shown))) = (value, fields.last_mut()) {
                    *shown = Some(value);
                }
            }
            _ if hidden => {}
            _ if look.symbol.is_some() => {
                if let Some((font, code)) = look.symbol {
                    let name = self.styles.fonts.name(font);
                    story.symbol(name.as_deref().unwrap_or("Symbol"), code, out);
                }
            }
            0x01 if look.is_object => self.has_objects = true,
            0x01 => self.picture(story, kind, look.picture, out),
            0x02 => match kind {
                Kind::Footnotes => story.note_mark(true, out),
                Kind::Endnotes => story.note_mark(false, out),
                _ => {}
            },
            0x08 => self.shape(story, kind, at, out),
            0x0b => story.text("\n", out),
            0x0c => story.text("\u{c}", out),
            0x0e => story.text("\u{b}", out),
            0x1e => story.text("\u{2011}", out),
            0x1f => story.text("\u{ad}", out),
            _ => {}
        }
    }

    /// Opens a field. Some only make sense together with things that don't come along; their
    /// result does.
    fn begin_field(
        &self,
        story: &mut Story,
        ahead: &[u16],
        here: &CharsHere,
        hidden: bool,
    ) -> Field {
        let code = &ahead[1..ahead.len().min(40)];
        let code = self.decode(code, here.page);
        let name = code.split_whitespace().next().unwrap_or_default();
        let plain = ["FORMCHECKBOX", "FORMDROPDOWN", "EMBED", "SHAPE", "CONTROL"];
        if hidden || plain.iter().any(|p| name.eq_ignore_ascii_case(p)) {
            return Field::PlainCode(None);
        }
        story.begin_field(&here.out);
        Field::Kept
    }

    /// Puts a drawing in the text together with what its text boxes need.
    fn draw(&self, story: &mut Story, boxes: usize, taken: usize, drawing: &Drawing, look: &Look) {
        let texts = &self.boxes[boxes];
        for index in &texts.taken.borrow()[taken..] {
            let text = &texts.list[*index];
            story.take_in(Finished {
                xml: String::new(),
                media: text.media.clone(),
                next_id: text.next_id,
            });
        }
        story.drawing(drawing, look);
    }

    fn picture(&mut self, story: &mut Story, kind: Kind, place: Option<u32>, look: &Look) {
        let Some(place) = place.map(|p| p as usize) else {
            return;
        };
        let boxes = usize::from(kind == Kind::Headers);
        let taken = self.boxes[boxes].taken.borrow().len();
        if !self.inline.contains_key(&place) {
            let (media, texts) = (&mut self.media, &self.boxes[boxes]);
            let drawing = self.drawings.inline(place, media, texts);
            self.inline.insert(place, drawing);
        }
        if let Some(Some(drawing)) = self.inline.get(&place) {
            self.draw(story, boxes, taken, drawing, look);
        }
    }

    fn shape(&mut self, story: &mut Story, kind: Kind, at: usize, look: &Look) {
        let Some(spot) = self.spots.get(&at) else {
            return;
        };
        let Some(shape) = self.drawings.shape(spot.shape) else {
            return;
        };
        let boxes = usize::from(kind == Kind::Headers);
        let taken = self.boxes[boxes].taken.borrow().len();
        let [left, top, right, bottom] = spot.area.map(|v| i64::from(v) * EMU_PER_TWIP);
        let (media, texts) = (&mut self.media, &self.boxes[boxes]);
        let drawing = shape.draw(right - left, bottom - top, media, texts);
        let Some(mut drawing) = drawing else {
            return;
        };
        let bits = |from: u16, count: u16| (spot.flags >> from) & ((1 << count) - 1);
        let [across, down] = shape.position();
        // Newer settings of the shape say more than the place in the text does.
        let horizontal = Place {
            from: match (across.1, bits(1, 2)) {
                (Some(0), _) | (None, 0) => "margin",
                (Some(1), _) | (None, 1) => "page",
                (Some(3), _) => "character",
                _ => "column",
            },
            position: match across.0 {
                Some(1) => Position::Align("left"),
                Some(2) => Position::Align("center"),
                Some(3) => Position::Align("right"),
                Some(4) => Position::Align("inside"),
                Some(5) => Position::Align("outside"),
                _ => Position::Offset(left),
            },
        };
        let vertical = Place {
            from: match (down.1, bits(3, 2)) {
                (Some(0), _) | (None, 0) => "margin",
                (Some(1), _) | (None, 1) => "page",
                (Some(3), _) => "line",
                _ => "paragraph",
            },
            position: match down.0 {
                Some(1) => Position::Align("top"),
                Some(2) => Position::Align("center"),
                Some(3) => Position::Align("bottom"),
                Some(4) => Position::Align("inside"),
                Some(5) => Position::Align("outside"),
                _ => Position::Offset(top),
            },
        };
        drawing.anchor = Some(Anchor {
            horizontal,
            vertical,
            wrap: match bits(5, 4) {
                1 => "TopAndBottom",
                3 => "None",
                4 => "Tight",
                5 => "Through",
                _ => "Square",
            },
            side: match bits(9, 4) {
                1 => "left",
                2 => "right",
                3 => "largest",
                _ => "bothSides",
            },
            behind: bits(14, 1) == 1,
            distance: shape.distance(),
            order: shape.order(),
            locked: bits(15, 1) == 1,
        });
        self.draw(story, boxes, taken, &drawing, look);
    }
}

/// Whether a character stands for something other than itself.
fn is_special(unit: u16, look: &CharLook) -> bool {
    match unit {
        0x01 | 0x02 | 0x05 | 0x08 | 0x13..=0x15 | 0x28 if look.special => true,
        0x13..=0x15 | 0x0b | 0x0c | 0x0e | 0x1e | 0x1f => true,
        _ => false,
    }
}

/// The text of the body and notes, without field codes.
pub fn plain(file: &File, text: &Text) -> String {
    let mut out = String::new();
    for kind in [
        Kind::Body,
        Kind::Footnotes,
        Kind::Endnotes,
        Kind::Comments,
        Kind::TextBoxes,
    ] {
        let (start, length) = file.story(kind);
        let end = (start + length).min(text.units.len());
        let units = text.units.get(start..end).unwrap_or_default();
        let decoded = if file.bytes_as_text {
            let bytes: Vec<u8> = units.iter().map(|u| *u as u8).collect();
            codepage::decode(&bytes, codepage::of_language(file.language)).into_owned()
        } else {
            String::from_utf16_lossy(units)
        };
        // For each open field, whether its result has begun.
        let mut fields = Vec::new();
        for c in decoded.chars() {
            match c {
                '\u{13}' => fields.push(false),
                '\u{14}' => fields.iter_mut().last().into_iter().for_each(|f| *f = true),
                '\u{15}' => drop(fields.pop()),
                _ if fields.contains(&false) => {}
                '\r' | '\u{b}' | '\u{c}' | '\u{e}' => out.push('\n'),
                '\u{7}' | '\t' => out.push('\t'),
                '\u{1e}' => out.push('-'),
                '\0'..='\u{1f}' => {}
                c => out.push(c),
            }
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}
