//! Notes on cells, and the conversations that newer programs keep there.
//!
//! Notes are changed in the workbook in memory at once, since macros often write many of them.

use serde_json::{Value as Json, json};

use super::super::convert::to_long;
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::shape_looks::Part;
use super::{By, Range, Thing, no_member, object};
use crate::sheets::model::{Area, Comment, Remark};

const MAX_TEXT: usize = 32_767;
/// The size of the box of a new note in points.
const USUAL: (f32, f32) = (108.0, 59.25);
const NO_TALKS: &str =
    "Macros cannot write comments with replies here. Use Range.AddComment, which adds a note.";

fn feature(feature: Feature) -> Res {
    object(Thing::Feature(feature))
}

/// The size of a box that shows all of its text, about as Excel makes it.
fn fitting(text: &str) -> (f32, f32) {
    let widest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    let lines = text.lines().count().max(1);
    let width = (widest as f32 * 5.5 + 10.0).clamp(20.0, 2_000.0);
    (width, (lines as f32 * 12.0 + 6.0).clamp(15.0, 2_000.0))
}

/// Puts a text into another one. Without a start it takes the place of all of it.
pub(super) fn spliced(old: &str, new: &str, start: Option<i32>, overwrites: bool) -> String {
    let Some(start) = start else {
        return new.to_owned();
    };
    let old: Vec<char> = old.chars().collect();
    let start = usize::try_from(start - 1).unwrap_or(0).min(old.len());
    let end = match overwrites {
        true => (start + new.chars().count()).min(old.len()),
        false => start,
    };
    let (before, after) = (old[..start].iter(), old[end..].iter());
    before
        .copied()
        .chain(new.chars())
        .chain(after.copied())
        .collect()
}

impl Machine<'_> {
    pub(super) fn comment_on(&mut self, sheet: u32, cell: Area) -> Res<Option<&mut Comment>> {
        let index = self.excel.book.index(sheet)?;
        let mut notes = self.excel.book.model.sheets[index].comments.iter_mut();
        Ok(notes.find(|c| (c.row, c.col) == (cell.top, cell.left)))
    }

    fn known_comment(&mut self, range: &Range) -> Res<Comment> {
        let cell = range.first()?;
        let found = self.comment_on(range.sheet, cell)?;
        found
            .cloned()
            .ok_or_else(|| Fault::with(424, "The note was deleted."))
    }

    /// Range.Comment and Range.CommentThreaded.
    pub(super) fn comment_of(&mut self, range: &Range, is_talk: bool) -> Res {
        let cell = range.first()?;
        let found = self.comment_on(range.sheet, cell)?;
        match found {
            Some(note) if !is_talk || !note.talk.is_empty() => {
                let own = Area::cell(cell.top, cell.left);
                let own = self.excel.new_range(range.sheet, vec![own], By::Cells);
                object(match is_talk {
                    true => Thing::Feature(Feature::Talk(own)),
                    false => Thing::Comment(own),
                })
            }
            _ => Ok(Value::Nothing),
        }
    }

    /// Writes one part of a note down, together with those before it when they are about the same.
    fn log_note(&mut self, sheet: u32, cell: Area, key: &str, value: Json) -> Res<()> {
        let range = self.excel.book.name(sheet, cell)?;
        self.excel.book.guard_part(sheet, "objects")?;
        let last = self.excel.book.last_logged().filter(|at| {
            let op = self.excel.book.logged(*at);
            op["op"] == "note"
                && op["range"] == range.as_str()
                && op.get("text") != Some(&Json::Null)
        });
        match last {
            Some(at) => self.excel.book.revise(at, |op| op[key] = value),
            None => {
                let mut op = json!({"op": "note", "range": range});
                op[key] = value;
                self.excel.book.note(op);
                Ok(())
            }
        }
    }

    fn check_note(note: &Comment) -> Res<()> {
        match note.talk.is_empty() {
            true => Ok(()),
            false => Err(Fault::excel(
                "The cell has a comment with replies, which macros cannot change here. Delete it to add a note.",
            )),
        }
    }

    fn write_note(&mut self, range: &Range, text: &str) -> Res<()> {
        if text.chars().count() > MAX_TEXT {
            return Err(Fault::excel(format!(
                "A note has at most {MAX_TEXT} characters."
            )));
        }
        let cell = range.first()?;
        let cell = Area::cell(cell.top, cell.left);
        let known = self.comment_on(range.sheet, cell)?;
        if let Some(note) = &known {
            Self::check_note(note)?;
        }
        self.log_note(range.sheet, cell, "text", text.into())?;
        if let Some(note) = self.comment_on(range.sheet, cell)? {
            note.text = text.to_owned();
            return Ok(());
        }
        let index = self.excel.book.index(range.sheet)?;
        self.excel.book.model.sheets[index].comments.push(Comment {
            row: cell.top,
            col: cell.left,
            text: text.to_owned(),
            ..Comment::default()
        });
        Ok(())
    }

    /// Range.AddComment, NoteText, and the members that remove notes.
    pub(super) fn range_notes(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        match name {
            "addcomment" => {
                let [text] = args.bind(["text"])?;
                let text = match text.is_missing() {
                    true => String::new(),
                    false => self.text(&text)?,
                };
                let cell = range.first()?;
                let is_one =
                    cell.cells() == 1 || self.excel.book.sheet(range.sheet)?.merges.contains(&cell);
                if !is_one || range.all()?.len() > 1 {
                    return Err(Fault::excel("A note belongs to one cell."));
                }
                if self.comment_on(range.sheet, cell)?.is_some() {
                    return Err(Fault::excel(
                        "The cell has a note already. Change it with Comment.Text or delete it first.",
                    ));
                }
                self.write_note(range, &text)?;
                self.comment_of(range, false)
            }
            "notetext" => {
                let [text, start, length] = args.bind(["text", "start", "length"])?;
                let cell = range.first()?;
                let old = self.comment_on(range.sheet, cell)?.map(|c| c.text.clone());
                let old = old.unwrap_or_default();
                let start = self.long(&start, 1)?.max(1);
                if text.is_missing() {
                    let length = usize::try_from(self.long(&length, 255)?).unwrap_or(0);
                    let part = old.chars().skip(start as usize - 1).take(length);
                    return Ok(part.collect::<String>().into());
                }
                let text = self.text(&text)?;
                let start = Some(start).filter(|s| *s > 1);
                self.write_note(range, &spliced(&old, &text, start, true))?;
                Ok(text.into())
            }
            "clearcomments" | "clearnotes" => {
                for area in range.all()? {
                    self.remove_notes(range.sheet, area)?;
                }
                Ok(Value::Empty)
            }
            _ => Err(Fault::with(438, NO_TALKS)),
        }
    }

    pub(super) fn remove_notes(&mut self, sheet: u32, area: Area) -> Res<()> {
        let index = self.excel.book.index(sheet)?;
        let notes = &mut self.excel.book.model.sheets[index].comments;
        let is_inside = |c: &Comment| area.contains(c.row, c.col);
        if !notes.iter().any(is_inside) {
            return Ok(());
        }
        self.excel.book.guard_part(sheet, "objects")?;
        self.excel.book.model.sheets[index]
            .comments
            .retain(|c| !is_inside(c));
        let range = self.excel.book.name(sheet, area)?;
        self.excel
            .book
            .note(json!({"op": "note", "range": range, "text": null}));
        Ok(())
    }

    /// The cells with notes in reading order, or only those with a conversation.
    fn noted(&mut self, sheet: u32, only_talks: bool) -> Res<Vec<Area>> {
        let notes = self.excel.book.sheet(sheet)?.comments.iter();
        let fits = notes.filter(|c| !only_talks || !c.talk.is_empty());
        let mut cells: Vec<(u32, u32)> = fits.map(|c| (c.row, c.col)).collect();
        cells.sort_unstable();
        Ok(cells.into_iter().map(|(r, c)| Area::cell(r, c)).collect())
    }

    fn noted_item(&mut self, sheet: u32, only_talks: bool, args: &Args) -> Res<Range> {
        let [index] = args.bind(["index"])?;
        let index = self.long(&index, 1)?;
        let cells = self.noted(sheet, only_talks)?;
        let cell = usize::try_from(index - 1).ok().and_then(|i| cells.get(i));
        let cell = *cell.ok_or_else(|| Fault::with(9, "The sheet has no such comment."))?;
        Ok(self.excel.new_range(sheet, vec![cell], By::Cells))
    }

    pub(super) fn notes_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.noted(sheet, false)?.len().into()),
            "" | "item" => {
                let cell = self.noted_item(sheet, false, args)?;
                object(Thing::Comment(cell))
            }
            "parent" => object(Thing::Sheet(sheet)),
            _ => no_member(),
        }
    }

    pub(super) fn talks_get(&mut self, sheet: u32, name: &str, args: &Args) -> Res {
        match name {
            "count" => Ok(self.noted(sheet, true)?.len().into()),
            "" | "item" => {
                let cell = self.noted_item(sheet, true, args)?;
                feature(Feature::Talk(cell))
            }
            "parent" => object(Thing::Sheet(sheet)),
            _ => no_member(),
        }
    }

    pub(super) fn comment_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let note = self.known_comment(range)?;
        match name {
            "" | "text" => {
                let [text, start, overwrite] = args.bind(["text", "start", "overwrite"])?;
                if text.is_missing() {
                    return Ok(note.text.into());
                }
                let text = self.text(&text)?;
                let start = match start.is_missing() {
                    true => None,
                    false => Some(self.long(&start, 1)?),
                };
                let overwrites = self.truth(&overwrite, false)?;
                let new = spliced(&note.text, &text, start, overwrites);
                self.write_note(range, &new)?;
                Ok(new.into())
            }
            "author" => Ok(note.author.into()),
            "visible" => Ok(note.is_shown.into()),
            "shape" => feature(Feature::NoteBox(range.clone())),
            "parent" => object(Thing::Range(range.clone())),
            "delete" => {
                self.remove_notes(range.sheet, range.first()?)?;
                Ok(Value::Empty)
            }
            "next" | "previous" => {
                let cell = range.first()?;
                let cells = self.noted(range.sheet, false)?;
                let own = cells.iter().position(|c| *c == cell);
                let next = own.and_then(|at| match name {
                    "next" => cells.get(at + 1),
                    _ => at.checked_sub(1).and_then(|at| cells.get(at)),
                });
                match next {
                    Some(next) => {
                        let next = self.excel.new_range(range.sheet, vec![*next], By::Cells);
                        object(Thing::Comment(next))
                    }
                    None => Ok(Value::Nothing),
                }
            }
            _ => no_member(),
        }
    }

    pub(super) fn comment_put(&mut self, range: &Range, name: &str, value: &Value) -> Res<()> {
        let note = self.known_comment(range)?;
        match name {
            "visible" => {
                Self::check_note(&note)?;
                let is_shown = self.truth(value, false)?;
                let cell = range.first()?;
                self.log_note(range.sheet, cell, "visible", is_shown.into())?;
                if let Some(note) = self.comment_on(range.sheet, cell)? {
                    note.is_shown = is_shown;
                }
                Ok(())
            }
            _ => no_member(),
        }
    }

    pub(super) fn note_box_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let note = self.known_comment(range)?;
        let (width, height) = note.size.unwrap_or(USUAL);
        match name {
            "width" => Ok(f64::from(width).into()),
            "height" => Ok(f64::from(height).into()),
            "left" | "top" => {
                let cell = Thing::Range(range.clone());
                let place = self.excel_get(&cell, name, &Args::default())?;
                let place = super::super::convert::to_double(&place)?;
                // The box is beside its cell.
                let beside = self.excel_get(&cell, "width", &Args::default())?;
                let beside = super::super::convert::to_double(&beside)? + 11.0;
                Ok((place + if name == "left" { beside } else { 0.0 }).into())
            }
            "textframe" | "textframe2" | "characters" | "textrange" => {
                let part = match name.starts_with("textframe") {
                    true => Part::Frame,
                    false => self.letters(args)?,
                };
                let own = Thing::Feature(Feature::NoteBox(range.clone()));
                feature(Feature::ShapePart(Box::new(own), part))
            }
            "visible" => Ok(note.is_shown.into()),
            "type" => Ok(Value::Long(4)),
            "name" => Ok("Comment".into()),
            "scalewidth" | "scaleheight" => {
                let [factor, ..] = args.bind(["factor", "relativetooriginalsize", "scale"])?;
                let factor = self.number(&factor)?;
                let (key, old) = match name {
                    "scalewidth" => ("width", width),
                    _ => ("height", height),
                };
                self.note_box_put(range, key, &(f64::from(old) * factor).into())?;
                Ok(Value::Empty)
            }
            "parent" => object(Thing::Comment(range.clone())),
            "select" | "incrementleft" | "incrementtop" | "zorder" => {
                args.all();
                Ok(Value::Empty)
            }
            "fill" | "line" | "shadow" | "threed" | "placement" | "autoshapetype" => {
                self.excel.note(NOTE_LOOKS);
                object(Thing::Decoration)
            }
            _ => no_member(),
        }
    }

    pub(super) fn note_box_put(&mut self, range: &Range, name: &str, value: &Value) -> Res<()> {
        let note = self.known_comment(range)?;
        match name {
            "width" | "height" => {
                Self::check_note(&note)?;
                let points = self.points(value)?;
                let cell = range.first()?;
                self.log_note(range.sheet, cell, name, points.into())?;
                if let Some(note) = self.comment_on(range.sheet, cell)? {
                    let size = note.size.get_or_insert(USUAL);
                    match name {
                        "width" => size.0 = points as f32,
                        _ => size.1 = points as f32,
                    }
                }
                Ok(())
            }
            "visible" => self.comment_put(range, name, value),
            "left" | "top" | "placement" | "autoshapetype" | "name" | "locked"
            | "alternativetext" | "lockaspectratio" => {
                self.excel.note(NOTE_LOOKS);
                Ok(())
            }
            _ => no_member(),
        }
    }

    /// The text of the box of a note, and whether the box takes its size from it.
    pub(super) fn note_text_get(&mut self, range: &Range) -> Res<String> {
        Ok(self.known_comment(range)?.text)
    }

    pub(super) fn note_text_put(&mut self, range: &Range, text: &str) -> Res<()> {
        self.write_note(range, text)
    }

    pub(super) fn fit_note(&mut self, range: &Range) -> Res<()> {
        let (width, height) = fitting(&self.known_comment(range)?.text);
        self.note_box_put(range, "width", &f64::from(width).into())?;
        self.note_box_put(range, "height", &f64::from(height).into())
    }

    fn remark(&mut self, range: &Range, at: usize) -> Res<Remark> {
        let note = self.known_comment(range)?;
        let remark = note.talk.into_iter().nth(at);
        remark.ok_or_else(|| Fault::with(424, "The comment was deleted."))
    }

    pub(super) fn talk_get(&mut self, range: &Range, at: usize, name: &str, args: &Args) -> Res {
        let remark = self.remark(range, at)?;
        match name {
            "" | "text" => match args.is_empty() {
                true => Ok(remark.text.into()),
                false => Err(Fault::with(438, NO_TALKS)),
            },
            "author" => feature(Feature::Writer(range.clone(), at)),
            "date" => {
                let date = remark
                    .date
                    .get(..19)
                    .unwrap_or(&remark.date)
                    .replace('T', " ");
                let date = super::super::convert::to_date(&date.as_str().into());
                Ok(date.map_or_else(|_| remark.date.into(), Value::Date))
            }
            "resolved" => Ok(remark.is_done.into()),
            "replies" if at == 0 && args.is_empty() => feature(Feature::Replies(range.clone())),
            "replies" if at == 0 => self.replies_get(range, "item", args),
            "parent" if at == 0 => object(Thing::Range(range.clone())),
            "parent" => feature(Feature::Talk(range.clone())),
            "delete" if at == 0 => {
                self.remove_notes(range.sheet, range.first()?)?;
                Ok(Value::Empty)
            }
            "addreply" | "delete" => Err(Fault::with(438, NO_TALKS)),
            _ => no_member(),
        }
    }

    pub(super) fn replies_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let count = self.known_comment(range)?.talk.len().saturating_sub(1);
        match name {
            "count" => Ok(count.into()),
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.plain(index)?;
                let at = usize::try_from(to_long(&index)?).unwrap_or(0);
                match (1..=count).contains(&at) {
                    true => feature(Feature::Reply(range.clone(), at)),
                    false => Err(Fault::new(9)),
                }
            }
            "parent" => feature(Feature::Talk(range.clone())),
            _ => no_member(),
        }
    }

    pub(super) fn writer_get(&mut self, range: &Range, at: usize, name: &str) -> Res {
        match name {
            "" | "name" => Ok(self.remark(range, at)?.author.into()),
            _ => no_member(),
        }
    }
}

pub(super) const NOTE_LOOKS: &str = "The places and colors of the boxes of notes stay as they are.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_put_into_each_other() {
        assert_eq!(spliced("abcdef", "XY", None, true), "XY");
        assert_eq!(spliced("abcdef", "XY", Some(3), false), "abXYcdef");
        assert_eq!(spliced("abcdef", "XY", Some(3), true), "abXYef");
        assert_eq!(spliced("ab", "XY", Some(9), false), "abXY");
    }
}
