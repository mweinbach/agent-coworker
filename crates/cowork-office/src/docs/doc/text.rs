//! The text of the file, which is stored in pieces, and the formatting of each stretch of it.

use std::ops::Range;

use super::bytes::{Plc, part, u8_at, u16_at, u32_at};
use super::file::{DAMAGED, File, Table};

/// Characters read from one file, all inner documents together.
const MAX_CHARS: usize = 32 * 1024 * 1024;
const PAGE: usize = 512;

/// A stretch of bytes in the main stream with the same formatting.
#[derive(Debug, Clone)]
struct Format {
    bytes: Range<usize>,
    /// The bytes that say what it is.
    changes: Range<usize>,
}

/// A stretch of text that is stored in one place.
#[derive(Debug)]
struct Piece {
    chars: Range<usize>,
    offset: usize,
    wide: bool,
    /// Which of the shared changes applies to all of it.
    changes: Changes,
}

/// Formatting that fast saving put on a whole piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Changes {
    #[default]
    None,
    /// One property and its value.
    One(u8, u8),
    /// An entry in the list of shared changes.
    Shared(u16),
}

/// Where the formatting of a character is said.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Said {
    pub changes: Range<usize>,
    pub piece: Changes,
}

#[derive(Debug)]
struct Run {
    end: usize,
    said: Said,
}

#[derive(Debug)]
pub struct Text {
    /// Characters as 16-bit units, or bytes for files from before Unicode.
    pub units: Vec<u16>,
    pieces: Vec<Piece>,
    paras: Vec<Format>,
    runs: Vec<Run>,
    /// The changes that pieces share, as places in the table stream.
    shared: Vec<Range<usize>>,
}

/// Windows-1252 as this format uses it: the codes with no character stand for themselves.
fn unit(byte: u8) -> u16 {
    super::super::codepage::western(byte) as u16
}

impl Text {
    pub fn read(file: &File) -> Result<Self, String> {
        let (pieces, shared) = pieces(file)?;
        let mut units = Vec::new();
        for piece in &pieces {
            // A piece that lies outside the file reads as nothing, but keeps its place.
            let count = piece.chars.len();
            if units.len() + count > MAX_CHARS {
                return Err("The document has too much text.".into());
            }
            let end = units.len() + count;
            if piece.wide {
                let bytes = part(&file.main, piece.offset, count * 2);
                let read = bytes.as_chunks::<2>().0;
                units.extend(read.iter().map(|c| u16::from_le_bytes(*c)));
            } else if file.bytes_as_text {
                let read = part(&file.main, piece.offset, count);
                units.extend(read.iter().map(|b| u16::from(*b)));
            } else {
                let read = part(&file.main, piece.offset, count);
                units.extend(read.iter().map(|b| unit(*b)));
            }
            units.resize(end, 0);
        }
        let chars = formats(file, Table::CharFormats);
        let runs = runs(&pieces, &chars);
        Ok(Self {
            units,
            paras: formats(file, Table::ParaFormats),
            pieces,
            runs,
            shared,
        })
    }

    fn piece(&self, at: usize) -> Option<&Piece> {
        let index = self.pieces.partition_point(|p| p.chars.end <= at);
        self.pieces.get(index)
    }

    /// The formatting of the character and where the next one with other formatting starts.
    pub fn chars_at(&self, at: usize) -> (Said, usize) {
        let index = self.runs.partition_point(|r| r.end <= at);
        match self.runs.get(index) {
            Some(run) => (run.said.clone(), run.end),
            None => (Said::default(), self.units.len().max(at + 1)),
        }
    }

    /// The formatting of the paragraph that ends with this character.
    pub fn para_at(&self, at: usize) -> Said {
        let Some(piece) = self.piece(at) else {
            return Said::default();
        };
        let place = piece.place(at);
        Said {
            changes: find(&self.paras, place).map_or(0..0, |f| f.changes.clone()),
            piece: piece.changes,
        }
    }

    /// Whether the formatting of paragraphs changes right after this character.
    pub fn para_ends_at(&self, at: usize) -> bool {
        self.piece(at).is_some_and(|piece| {
            let place = piece.place(at);
            let size = if piece.wide { 2 } else { 1 };
            find(&self.paras, place).is_some_and(|f| f.bytes.end == place + size)
        })
    }

    pub fn shared<'a>(&self, file: &'a File, index: u16) -> &'a [u8] {
        let range = self.shared.get(usize::from(index)).cloned();
        range
            .and_then(|range| file.table_stream().get(range))
            .unwrap_or_default()
    }
}

impl Piece {
    fn place(&self, at: usize) -> usize {
        let index = at.saturating_sub(self.chars.start);
        self.offset + if self.wide { index * 2 } else { index }
    }

    fn bytes(&self) -> Range<usize> {
        self.offset..self.place(self.chars.end)
    }
}

fn find(formats: &[Format], place: usize) -> Option<&Format> {
    let index = formats.partition_point(|f| f.bytes.end <= place);
    formats.get(index).filter(|f| f.bytes.contains(&place))
}

type Pieces = (Vec<Piece>, Vec<Range<usize>>);

fn pieces(file: &File) -> Result<Pieces, String> {
    let (start, length) = file.place(Table::Pieces);
    let clx = part(file.table_stream(), start, length);
    let mut shared = Vec::new();
    let mut at = 0;
    while u8_at(clx, at) == Some(1) {
        let size = usize::from(u16_at(clx, at + 1).ok_or(DAMAGED)?);
        shared.push(start + at + 3..start + (at + 3 + size).min(clx.len()));
        at += 3 + size;
    }
    let all = file.text_end();
    if u8_at(clx, at) != Some(2) {
        // Only the older layout can do without a list of pieces.
        if !file.is_old() {
            return Err(DAMAGED.into());
        }
        let offset = u32_at(&file.main, 0x18).ok_or(DAMAGED)? as usize;
        let piece = Piece {
            chars: 0..all.min(MAX_CHARS + 1),
            offset,
            wide: false,
            changes: Changes::None,
        };
        return Ok((vec![piece], shared));
    }
    let size = u32_at(clx, at + 1).ok_or(DAMAGED)? as usize;
    let list = Plc::new(part(clx, at + 5, size), 8);
    let mut out: Vec<Piece> = Vec::with_capacity(list.len());
    for index in 0..list.len() {
        let range = list.range(index);
        let from = out.last().map_or(0, |p| p.chars.end);
        // Positions that do not follow each other belong to a damaged list.
        if range.is_empty() || range.start != from {
            continue;
        }
        let entry = list.data(index);
        let place = u32_at(entry, 2).ok_or(DAMAGED)?;
        let (offset, wide) = if file.is_old() {
            (place as usize, false)
        } else if place & 0x4000_0000 != 0 {
            ((place & 0x3fff_ffff) as usize / 2, false)
        } else {
            ((place & 0x3fff_ffff) as usize, true)
        };
        let changes = match u16_at(entry, 6).unwrap_or(0) {
            0 => Changes::None,
            word if word & 1 == 0 => Changes::One((word >> 1) as u8 & 0x7f, (word >> 8) as u8),
            word => Changes::Shared(word >> 1),
        };
        out.push(Piece {
            chars: range,
            offset,
            wide,
            changes,
        });
    }
    if out.is_empty() {
        return Err(DAMAGED.into());
    }
    Ok((out, shared))
}

/// The formatting of characters or paragraphs, which is kept in pages of 512 bytes.
fn formats(file: &File, table: Table) -> Vec<Format> {
    let list = file.table(table);
    let old = file.is_old();
    let paras = matches!(table, Table::ParaFormats);
    let width = if old { 2 } else { 4 };
    let bins = Plc::new(list, width);
    let mut pages: Vec<usize> = (0..bins.len())
        .filter_map(|index| {
            let entry = bins.data(index);
            Some(if old {
                usize::from(u16_at(entry, 0)?)
            } else {
                (u32_at(entry, 0)? & 0x003f_ffff) as usize
            })
        })
        .collect();
    // Some versions leave the end of the list out; its pages follow the last one it names.
    if old {
        let (count, first) = if paras {
            (0x190, 0x18c)
        } else {
            (0x18e, 0x18a)
        };
        let read = |at| usize::from(u16_at(&file.main, at).unwrap_or(0));
        let last = pages.last().map_or_else(|| read(first), |p| p + 1);
        let missing = read(count).saturating_sub(pages.len());
        pages.extend(last..last + missing);
    }
    pages.sort_unstable();
    pages.dedup();
    let mut out = Vec::new();
    for page in pages {
        let start = page * PAGE;
        let Some(data) = file.main.get(start..start + PAGE) else {
            continue;
        };
        let count = usize::from(data[PAGE - 1]);
        // What comes after the positions: a place in the page, and for paragraphs their height.
        let entry = match (paras, old) {
            (false, _) => 1,
            (true, true) => 7,
            (true, false) => 13,
        };
        for index in 0..count {
            let position = |i: usize| u32_at(data, i * 4).unwrap_or(0) as usize;
            let bytes = position(index)..position(index + 1);
            let place = usize::from(u8_at(data, (count + 1) * 4 + index * entry).unwrap_or(0)) * 2;
            if bytes.is_empty() || (count + 1) * 4 + index * entry >= PAGE {
                continue;
            }
            let length = |at: usize| usize::from(u8_at(data, at).unwrap_or(0));
            let (from, size) = match (place, paras) {
                (0, _) => (0, 0),
                (_, false) => (place + 1, length(place)),
                (_, true) if old => (place + 1, length(place) * 2),
                (_, true) if length(place) == 0 => (place + 2, length(place + 1) * 2),
                (_, true) => (place + 1, length(place) * 2 - 1),
            };
            let to = (from + size).min(PAGE - 1);
            out.push(Format {
                bytes,
                changes: start + from..start + to.max(from),
            });
        }
    }
    out.sort_by_key(|f| f.bytes.start);
    // Stretches that overlap would make looking them up depend on luck.
    let mut end = 0;
    out.retain(|f| {
        let fits = f.bytes.start >= end;
        if fits {
            end = f.bytes.end;
        }
        fits
    });
    out
}

/// The formatting of characters in the order of the text.
fn runs(pieces: &[Piece], formats: &[Format]) -> Vec<Run> {
    let mut out = Vec::new();
    for piece in pieces {
        let bytes = piece.bytes();
        let size = if piece.wide { 2 } else { 1 };
        let mut at = piece.chars.start;
        let mut index = formats.partition_point(|f| f.bytes.end <= bytes.start);
        let mut add = |end: usize, changes: Range<usize>| {
            out.push(Run {
                end,
                said: Said {
                    changes,
                    piece: piece.changes,
                },
            });
        };
        while at < piece.chars.end {
            let Some(format) = formats.get(index).filter(|f| f.bytes.start < bytes.end) else {
                add(piece.chars.end, 0..0);
                break;
            };
            let char_of =
                |byte: usize| piece.chars.start + byte.saturating_sub(bytes.start).div_ceil(size);
            let from = char_of(format.bytes.start).min(piece.chars.end);
            if from > at {
                add(from, 0..0);
                at = from;
            }
            let to = char_of(format.bytes.end).min(piece.chars.end);
            if to > at {
                add(to, format.changes.clone());
                at = to;
            }
            index += 1;
        }
    }
    out
}
