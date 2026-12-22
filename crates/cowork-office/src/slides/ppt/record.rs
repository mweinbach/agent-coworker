//! The records that PowerPoint 97-2003 files are made of.

/// One record. A length that runs past the end is cut there.
#[derive(Debug, Clone, Copy)]
pub struct Record<'a> {
    pub kind: u16,
    pub instance: u16,
    pub data: &'a [u8],
}

pub fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..)?
        .first_chunk()
        .copied()
        .map(u16::from_le_bytes)
}

pub fn i16_at(data: &[u8], at: usize) -> Option<i16> {
    u16_at(data, at).map(u16::cast_signed)
}

pub fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..)?
        .first_chunk()
        .copied()
        .map(u32::from_le_bytes)
}

pub fn i32_at(data: &[u8], at: usize) -> Option<i32> {
    u32_at(data, at).map(u32::cast_signed)
}

/// The record at an offset, and where the next one starts.
pub fn record_at(data: &[u8], at: usize) -> Option<(Record<'_>, usize)> {
    let start = at.checked_add(8)?;
    let length = u32_at(data, at.checked_add(4)?)? as usize;
    let end = start.checked_add(length)?.min(data.len());
    let record = Record {
        kind: u16_at(data, at + 2)?,
        instance: u16_at(data, at)? >> 4,
        data: data.get(start..end)?,
    };
    Some((record, end))
}

/// The records in `data`, one after the other.
pub fn records(data: &[u8]) -> impl Iterator<Item = Record<'_>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let (record, end) = record_at(data, at)?;
        at = end;
        Some(record)
    })
}

impl<'a> Record<'a> {
    pub fn children(&self) -> impl Iterator<Item = Record<'a>> + use<'a> {
        records(self.data)
    }

    pub fn child(&self, kind: u16) -> Option<Record<'a>> {
        self.children().find(|r| r.kind == kind)
    }

    pub fn child_of(&self, kind: u16, instance: u16) -> Option<Record<'a>> {
        self.children()
            .find(|r| r.kind == kind && r.instance == instance)
    }

    pub fn named(&self, kind: u16) -> impl Iterator<Item = Record<'a>> + use<'a> {
        self.children().filter(move |r| r.kind == kind)
    }

    pub fn u8(&self, at: usize) -> Option<u8> {
        self.data.get(at).copied()
    }

    pub fn u16(&self, at: usize) -> Option<u16> {
        u16_at(self.data, at)
    }

    pub fn i16(&self, at: usize) -> Option<i16> {
        i16_at(self.data, at)
    }

    pub fn u32(&self, at: usize) -> Option<u32> {
        u32_at(self.data, at)
    }

    pub fn i32(&self, at: usize) -> Option<i32> {
        i32_at(self.data, at)
    }

    /// The record as UTF-16 text, up to the first zero.
    pub fn text(&self) -> String {
        utf16(self.data)
    }

    /// The text of the string record with this instance number.
    pub fn string(&self, instance: u16) -> Option<String> {
        self.child_of(CSTRING, instance).map(|r| r.text())
    }
}

pub const CSTRING: u16 = 4026;

pub fn utf16(data: &[u8]) -> String {
    let units = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c));
    char::decode_utf16(units.take_while(|u| *u != 0))
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}
