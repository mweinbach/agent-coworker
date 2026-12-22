//! The records of an .xls: a number for the kind, a length, and the contents.

use crate::sheets::older::bytes::Bytes;

pub const FORMULA: u16 = 0x0006;
pub const EOF: u16 = 0x000A;
pub const CONTINUE: u16 = 0x003C;
pub const BEGIN: u16 = 0x0809;

/// The newer records repeat their kind and more at the start.
pub const NEWER_HEADER: usize = 12;

/// A record, and the ones after it that continue it because it was too long.
#[derive(Debug, Clone, Copy)]
pub struct Record<'a> {
    pub kind: u16,
    /// Where it starts in the stream.
    pub place: usize,
    pub data: &'a [u8],
    more: &'a [u8],
}

fn split<'a>(stream: &mut &'a [u8]) -> Option<(u16, &'a [u8])> {
    let mut bytes = Bytes(stream);
    let kind = bytes.u16()?;
    let length = bytes.len16()?;
    // The last record of a damaged file can be cut short.
    let length = length.min(bytes.0.len());
    let data = bytes.take(length)?;
    *stream = bytes.0;
    Some((kind, data))
}

impl<'a> Record<'a> {
    pub fn bytes(&self) -> Bytes<'a> {
        Bytes(self.data)
    }

    /// The contents of one of the newer records, without its header.
    pub fn newer(&self) -> Bytes<'a> {
        Bytes(self.data.get(NEWER_HEADER..).unwrap_or_default())
    }

    /// The contents of the record and of those that continue it.
    pub fn pieces(&self) -> impl Iterator<Item = &'a [u8]> + use<'a> {
        let mut more = self.more;
        std::iter::once(self.data).chain(std::iter::from_fn(move || split(&mut more).map(|r| r.1)))
    }

    /// Everything in one piece.
    pub fn joined(&self) -> Vec<u8> {
        self.pieces().flatten().copied().collect()
    }
}

/// The records from a place in the stream on.
#[derive(Debug, Clone)]
pub struct Records<'a> {
    stream: &'a [u8],
    rest: &'a [u8],
}

impl<'a> Records<'a> {
    pub fn at(stream: &'a [u8], place: usize) -> Self {
        Self {
            stream,
            rest: stream.get(place..).unwrap_or_default(),
        }
    }

    pub fn place(&self) -> usize {
        self.stream.len() - self.rest.len()
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Record<'a>;

    fn next(&mut self) -> Option<Record<'a>> {
        let place = self.place();
        let (kind, data) = split(&mut self.rest)?;
        let start = self.rest;
        loop {
            let mut after = self.rest;
            match split(&mut after) {
                Some((CONTINUE, _)) => self.rest = after,
                _ => break,
            }
        }
        Some(Record {
            kind,
            place,
            data,
            more: &start[..start.len() - self.rest.len()],
        })
    }
}

/// Reads across the end of a record into the ones that continue it.
pub struct Joined<'a, I> {
    own: Bytes<'a>,
    rest: I,
}

impl<'a, I: Iterator<Item = &'a [u8]>> Joined<'a, I> {
    pub fn new(mut pieces: I) -> Self {
        Self {
            own: Bytes(pieces.next().unwrap_or_default()),
            rest: pieces,
        }
    }

    fn fill(&mut self) -> Option<()> {
        while self.own.is_empty() {
            self.own = Bytes(self.rest.next()?);
        }
        Some(())
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.fill()?;
        self.own.u8()
    }

    pub fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from(self.u16()?) | u32::from(self.u16()?) << 16)
    }

    pub fn skip(&mut self, mut count: usize) -> Option<()> {
        while count > 0 {
            self.fill()?;
            let own = count.min(self.own.0.len());
            self.own.skip(own)?;
            count -= own;
        }
        Some(())
    }

    /// Text with this many characters. Where it goes on in the next record, that one says anew
    /// whether its characters are wide.
    pub fn text(&mut self, mut count: usize, mut is_wide: bool) -> Option<String> {
        let mut units = Vec::with_capacity(count.min(1 << 15));
        loop {
            let size = if is_wide { 2 } else { 1 };
            let own = count.min(self.own.0.len() / size);
            let bytes = self.own.take(own * size)?;
            if is_wide {
                let (pairs, _) = bytes.as_chunks();
                units.extend(pairs.iter().map(|p| u16::from_le_bytes(*p)));
            } else {
                units.extend(bytes.iter().map(|b| u16::from(*b)));
            }
            count -= own;
            if count == 0 {
                return Some(String::from_utf16_lossy(&units));
            }
            self.own = Bytes(self.rest.next()?);
            is_wide = self.own.u8()? & 1 != 0;
        }
    }
}

/// Areas as many records list them: a count, and then rows and columns of two bytes each.
pub fn read_areas(bytes: &mut Bytes<'_>) -> Vec<crate::sheets::model::Area> {
    let count = bytes.len16().unwrap_or(0);
    (0..count).map_while(|_| read_area(bytes)).collect()
}

pub fn read_area(bytes: &mut Bytes<'_>) -> Option<crate::sheets::model::Area> {
    let (top, bottom) = (bytes.u16()?, bytes.u16()?);
    let (left, right) = (bytes.u16()?, bytes.u16()?);
    Some(whole(top, bottom, left, right))
}

/// An area with one byte for each column.
pub fn read_small_area(bytes: &mut Bytes<'_>) -> Option<crate::sheets::model::Area> {
    let (top, bottom) = (bytes.u16()?, bytes.u16()?);
    let (left, right) = (bytes.u8()?, bytes.u8()?);
    Some(whole(top, bottom, left.into(), right.into()))
}

/// Whole rows and columns stay whole, although the new sheets are larger.
fn whole(top: u16, bottom: u16, left: u16, right: u16) -> crate::sheets::model::Area {
    use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};
    let mut area = Area::new((top.into(), left.into()), (bottom.into(), right.into()));
    if area.top == 0 && area.bottom == 0xFFFF {
        area.bottom = MAX_ROWS - 1;
    }
    if area.left == 0 && area.right == 0xFF {
        area.right = MAX_COLS - 1;
    }
    area.right = area.right.min(MAX_COLS - 1);
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend((data.len() as u16).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn text_goes_on_in_the_next_record() {
        let stream = [
            record(1, b"abc"),
            record(CONTINUE, &[1, b'd', 0, 0xAC, 0x20]),
            record(CONTINUE, b"\0ef"),
            record(EOF, &[]),
        ]
        .concat();
        let mut records = Records::at(&stream, 0);
        let first = records.next().unwrap();
        assert_eq!(records.next().unwrap().kind, EOF);
        assert!(records.next().is_none());
        let mut joined = Joined::new(first.pieces());
        assert_eq!(joined.text(7, false).as_deref(), Some("abcd€ef"));
        assert_eq!(joined.u8(), None);
        assert_eq!(first.joined().len(), 11);
    }

    #[test]
    fn a_record_can_be_cut_short() {
        let mut records = Records::at(&[6, 0, 9, 0, 1, 2], 0);
        assert_eq!(records.next().unwrap().data, [1, 2]);
        assert!(records.next().is_none());
        assert!(Records::at(&[1], 5).next().is_none());
    }
}
