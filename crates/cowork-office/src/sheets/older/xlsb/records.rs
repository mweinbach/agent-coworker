//! The records of a binary part, and the values that many of them have.

use crate::sheets::model::{Area, MAX_COLS, MAX_ROWS};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::formula::Tokens;

/// Ranges that one record may have.
const MAX_AREAS: usize = 1 << 16;

#[derive(Debug, Clone, Copy)]
pub struct Record<'a> {
    pub kind: u16,
    pub data: &'a [u8],
}

impl<'a> Record<'a> {
    pub fn bytes(&self) -> Bytes<'a> {
        Bytes(self.data)
    }
}

/// Goes through the records of a part, up to the first one that is cut off.
pub struct Records<'a>(Bytes<'a>);

impl<'a> Records<'a> {
    pub fn new(part: &'a [u8]) -> Self {
        Self(Bytes(part))
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Record<'a>;

    fn next(&mut self) -> Option<Record<'a>> {
        let b = &mut self.0;
        let mut kind = u16::from(b.u8()?);
        if kind & 0x80 != 0 {
            kind = kind & 0x7F | u16::from(b.u8()? & 0x7F) << 7;
        }
        // Seven bits of the size in each byte, and whether there is another one.
        let mut size = 0;
        for shift in [0, 7, 14, 21] {
            let part = b.u8()?;
            size |= usize::from(part & 0x7F) << shift;
            if part & 0x80 == 0 {
                break;
            }
        }
        let data = b.take(size)?;
        Some(Record { kind, data })
    }
}

/// Text with its length in front.
pub fn text(b: &mut Bytes<'_>) -> Option<String> {
    let count = b.len32()?;
    b.wide(count)
}

/// Text that can be missing, which is not the same as empty.
pub fn maybe_text(b: &mut Bytes<'_>) -> Option<Option<String>> {
    if b.0.starts_with(&[0xFF; 4]) {
        b.skip(4)?;
        return Some(None);
    }
    text(b).map(Some)
}

pub fn read_area(b: &mut Bytes<'_>) -> Option<Area> {
    let (top, bottom) = (b.u32()?, b.u32()?);
    let (left, right) = (b.u32()?, b.u32()?);
    let is_fine = top <= bottom && left <= right && bottom < MAX_ROWS && right < MAX_COLS;
    is_fine.then(|| Area::new((top, left), (bottom, right)))
}

pub fn read_areas(b: &mut Bytes<'_>) -> Option<Vec<Area>> {
    let count = b.len32()?;
    let bytes = b.take(count.checked_mul(16)?)?;
    let areas = bytes.as_chunks::<16>().0.iter().take(MAX_AREAS);
    Some(areas.filter_map(|a| read_area(&mut Bytes(a))).collect())
}

pub fn read_formula<'a>(b: &mut Bytes<'a>) -> Option<Tokens<'a>> {
    let size = b.len32()?;
    let tokens = b.take(size)?;
    let size = b.len32()?;
    Some(Tokens {
        tokens,
        extra: b.take(size)?,
    })
}

/// What stands in front of records that newer versions added.
#[derive(Default)]
pub struct Newer<'a> {
    pub areas: Vec<Area>,
    pub formulas: Vec<Tokens<'a>>,
    pub link: Option<String>,
}

impl<'a> Newer<'a> {
    pub fn read(b: &mut Bytes<'a>) -> Option<Self> {
        let flags = b.u32()?;
        let mut own = Self::default();
        if flags & 1 != 0 {
            let count = b.len32()?;
            b.skip(count.checked_mul(20)?)?;
        }
        if flags & 2 != 0 {
            let count = b.u32()?;
            for _ in 0..count {
                b.skip(4)?;
                own.areas.extend(read_areas(b)?);
                if own.areas.len() > MAX_AREAS {
                    return None;
                }
            }
        }
        if flags & 4 != 0 {
            let count = b.u32()?;
            for _ in 0..count {
                b.skip(4)?;
                let (tokens, extra) = (b.len32()?, b.len32()?);
                own.formulas.push(Tokens {
                    tokens: b.take(tokens)?,
                    extra: b.take(extra)?,
                });
            }
        }
        if flags & 8 != 0 {
            own.link = maybe_text(b)?;
        }
        Some(own)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_sizes_have_one_byte_or_more() {
        let mut part = vec![0x07, 2, 1, 2, 0x9D, 0x01, 0x80, 0x01];
        part.extend([9; 128]);
        // A record that is cut off is not read.
        part.extend([0x01, 5, 1]);
        let records: Vec<_> = Records::new(&part)
            .map(|r| (r.kind, r.data.len()))
            .collect();
        assert_eq!(records, [(7, 2), (157, 128)]);
    }

    #[test]
    fn ranges_outside_of_a_sheet_are_left_out() {
        let area = |v: [u32; 4]| v.map(u32::to_le_bytes).concat();
        let list = [
            &2u32.to_le_bytes()[..],
            &area([0, 1, 2, 3]),
            &area([0, MAX_ROWS, 0, 0]),
        ]
        .concat();
        let areas = read_areas(&mut Bytes(&list)).unwrap();
        assert_eq!(areas, [Area::new((0, 2), (1, 3))]);
        assert!(read_areas(&mut Bytes(&u32::MAX.to_le_bytes())).is_none());
    }
}
