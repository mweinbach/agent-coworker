//! Smaller tables of the file: settings, properties, comments, bookmarks, and form fields.

use super::super::codepage;
use super::super::wml::Properties;
use super::bytes::{Plc, part, strings, u8_at, u16_at, u32_at, wide_text};
use super::file::{File, Table};
use super::streams::Streams;

/// Names and titles longer than this are cut.
const MAX_NAME: usize = 1000;

/// A date and time in the form `2020-01-31T12:00:00Z`. Files don't say the time zone.
pub fn date(value: u32) -> Option<String> {
    let bits = |from: u32, count: u32| (value >> from) & ((1 << count) - 1);
    let (minute, hour, day, month) = (bits(0, 6), bits(6, 5), bits(11, 5), bits(16, 4));
    let valid = minute < 60 && hour < 24 && day > 0 && (1..=12).contains(&month);
    valid.then(|| {
        let year = 1900 + bits(20, 9);
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:00Z")
    })
}

/// Document settings that change how it looks or how it is edited.
#[derive(Debug, Default)]
pub struct Settings {
    pub even_and_odd: bool,
    pub mirror_margins: bool,
    pub track_changes: bool,
    pub gutter_at_top: bool,
    pub tab_width: Option<i32>,
    /// Number formats of footnotes and endnotes.
    pub note_formats: [Option<u8>; 2],
    /// The first stories of the headers that older versions have, a bit for each.
    pub separators: u8,
}

impl Settings {
    pub fn read(file: &File) -> Self {
        let data = file.table(Table::Settings);
        let byte = |at| u8_at(data, at).unwrap_or(0);
        let format = |at| u16_at(data, at).and_then(|f| u8::try_from(f).ok());
        Self {
            even_and_odd: byte(0) & 1 != 0,
            mirror_margins: byte(6) & 0x20 != 0,
            track_changes: byte(5) & 0x80 != 0,
            gutter_at_top: byte(83) & 0x80 != 0,
            tab_width: u16_at(data, 10).map(i32::from).filter(|t| *t > 0),
            note_formats: if file.is_old() {
                [None, None]
            } else {
                [format(492), format(494)]
            },
            separators: byte(1),
        }
    }
}

/// Names of the people who made tracked changes.
pub fn change_authors(file: &File) -> Vec<String> {
    let names = strings(file.table(Table::ChangeAuthors), file.is_old());
    names.into_iter().map(|n| cut(n.0)).collect()
}

fn cut(mut name: String) -> String {
    if let Some((end, _)) = name.char_indices().nth(MAX_NAME) {
        name.truncate(end);
    }
    name
}

/// What the file says about a comment, apart from its text.
#[derive(Debug, Default)]
pub struct CommentHead {
    /// The place of its mark in the text.
    pub mark: usize,
    /// The text it is about.
    pub range: Option<(usize, usize)>,
    pub author: String,
    pub initials: String,
    pub date: Option<String>,
}

pub fn comments(file: &File) -> Vec<CommentHead> {
    let old = file.is_old();
    let list = Plc::new(file.table(Table::CommentMarks), if old { 20 } else { 30 });
    let authors = authors(file.table(Table::CommentAuthors), old);
    let dates = file.table(Table::CommentDates);
    let names = strings(file.table(Table::CommentRangeNames), false);
    let starts = Plc::new(file.table(Table::CommentRangeStarts), 4);
    let ends = Plc::new(file.table(Table::CommentRangeEnds), 0);
    let ranges: std::collections::HashMap<u32, (usize, usize)> = names
        .iter()
        .enumerate()
        .filter_map(|(index, (_, extra))| {
            let end = usize::from(u16_at(starts.data(index), 0)?);
            let range = (starts.position(index)?, ends.position(end)?);
            Some((u32_at(extra, 2)?, range))
        })
        .collect();
    let read = (0..list.len()).filter_map(|index| {
        let data = list.data(index);
        let (initials, author, tag) = if old {
            let length = usize::from(u8_at(data, 0)?).min(9);
            let text = codepage::decode(part(data, 1, length), codepage::WESTERN);
            (text.into_owned(), u16_at(data, 10)?, None)
        } else {
            let length = usize::from(u16_at(data, 0)?).min(9);
            (
                wide_text(data, 2, length),
                u16_at(data, 20)?,
                u32_at(data, 26),
            )
        };
        Some(CommentHead {
            mark: list.position(index)?,
            range: tag
                .and_then(|t| ranges.get(&t).copied())
                .filter(|(from, to)| from < to),
            author: authors
                .get(usize::from(author))
                .cloned()
                .unwrap_or_default(),
            initials,
            date: u32_at(dates, index * 18).and_then(date),
        })
    });
    read.collect()
}

fn authors(data: &[u8], old: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let (name, size) = if old {
            let length = usize::from(data[at]);
            let text = codepage::decode(part(data, at + 1, length), codepage::WESTERN);
            (text.into_owned(), 1 + length)
        } else {
            let length = usize::from(u16_at(data, at).unwrap_or(0));
            (wide_text(data, at + 2, length), 2 + length * 2)
        };
        out.push(cut(name));
        at += size;
    }
    out
}

/// Name, start, and end of each bookmark.
pub fn bookmarks(file: &File) -> Vec<(String, usize, usize)> {
    let names = strings(file.table(Table::BookmarkNames), file.is_old());
    let starts = Plc::new(
        file.table(Table::BookmarkStarts),
        if file.is_old() { 2 } else { 4 },
    );
    let ends = Plc::new(file.table(Table::BookmarkEnds), 0);
    let read = names
        .into_iter()
        .enumerate()
        .filter_map(|(index, (name, _))| {
            let from = starts.position(index)?;
            let to = ends.position(u16_at(starts.data(index), 0)?.into())?;
            (from <= to && !name.is_empty()).then(|| (cut(name), from, to))
        });
    read.collect()
}

/// What a check box or drop-down list in a form shows. Other fields have their text in the
/// document.
pub fn form_value(file: &File, place: usize) -> Option<String> {
    let data = part(&file.data, place, 0x4000);
    let data = data.get(usize::from(u16_at(data, 4)?)..)?;
    let flags = u16_at(data, 4)?;
    let kind = flags & 3;
    if !matches!(kind, 1 | 2) {
        return None;
    }
    let skip = |at: usize| Some(at + 4 + usize::from(u16_at(data, at)?) * 2);
    let mut at = skip(10)?;
    let usual = u16_at(data, at)?;
    // 25 means that nobody chose anything yet.
    let value = match (flags >> 2) & 0x1f {
        25 => usual,
        value => value,
    };
    if kind == 1 {
        return Some(if value == 1 { "\u{2612}" } else { "\u{2610}" }.into());
    }
    at += 2;
    for _ in 0..5 {
        at = skip(at)?;
    }
    let choices = strings(data.get(at..)?, false);
    choices.into_iter().nth(value.into()).map(|c| c.0)
}

/// Title, author, and so on, from the stream that all older Office files have.
pub fn properties(bytes: &[u8]) -> Properties {
    let streams = Streams::open(bytes);
    let data = streams.and_then(|s| s.read("\u{5}SummaryInformation"));
    let data = data.unwrap_or_default();
    let start = u32_at(&data, 44).unwrap_or(0) as usize;
    let set = data.get(start..).unwrap_or_default();
    let count = u32_at(set, 4).unwrap_or(0).min(100) as usize;
    let find = |id: u32| {
        let index = (0..count).find(|i| u32_at(set, 8 + i * 8) == Some(id))?;
        set.get(u32_at(set, 12 + index * 8)? as usize..)
    };
    let page = find(1).and_then(|v| u16_at(v, 4)).unwrap_or(1252);
    let text = |id| {
        let Some(value) = find(id) else {
            return String::new();
        };
        let length = u32_at(value, 4).unwrap_or(0) as usize;
        let text = match u16_at(value, 0) {
            Some(30) => codepage::decode(part(value, 8, length), page).into_owned(),
            Some(31) => wide_text(value, 8, length),
            _ => String::new(),
        };
        cut(text.trim_end_matches('\0').to_owned())
    };
    Properties {
        title: text(2),
        subject: text(3),
        author: text(4),
        keywords: text(5),
    }
}
