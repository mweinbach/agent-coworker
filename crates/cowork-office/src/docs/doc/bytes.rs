//! Little-endian numbers and the tables that .doc files are made of.

pub fn u8_at(data: &[u8], at: usize) -> Option<u8> {
    data.get(at).copied()
}

pub fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(bytes.try_into().ok()?))
}

pub fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

pub fn i16_at(data: &[u8], at: usize) -> Option<i16> {
    u16_at(data, at).map(u16::cast_signed)
}

pub fn i32_at(data: &[u8], at: usize) -> Option<i32> {
    u32_at(data, at).map(u32::cast_signed)
}

/// The bytes from `at`, at most `length` of them.
pub fn part(data: &[u8], at: usize, length: usize) -> &[u8] {
    let end = at.saturating_add(length).min(data.len());
    data.get(at..end).unwrap_or_default()
}

/// A list of positions with something about each stretch between two of them.
#[derive(Debug, Clone, Copy)]
pub struct Plc<'a> {
    data: &'a [u8],
    count: usize,
    size: usize,
}

impl<'a> Plc<'a> {
    /// `size` is the size of what is said about each stretch.
    pub fn new(data: &'a [u8], size: usize) -> Self {
        Self {
            data,
            count: data.len().saturating_sub(4) / (4 + size),
            size,
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// The position with this index; there is one more than there are stretches.
    pub fn position(&self, index: usize) -> Option<usize> {
        if index > self.count {
            return None;
        }
        Some(u32_at(self.data, index * 4)? as usize)
    }

    /// The stretch with this index. Empty when the file is damaged.
    pub fn range(&self, index: usize) -> std::ops::Range<usize> {
        let from = self.position(index).unwrap_or(0);
        let to = self.position(index + 1).unwrap_or(0);
        from..to.max(from)
    }

    pub fn data(&self, index: usize) -> &'a [u8] {
        part(
            self.data,
            (self.count + 1) * 4 + index * self.size,
            self.size,
        )
    }
}

/// Text stored as 16-bit characters.
pub fn wide_text(data: &[u8], at: usize, count: usize) -> String {
    let units = part(data, at, count.saturating_mul(2)).as_chunks::<2>().0;
    char::decode_utf16(units.iter().map(|c| u16::from_le_bytes(*c)))
        .map(|c| c.unwrap_or('\u{fffd}'))
        .collect()
}

/// A list of strings, each with `extra` bytes after it. `old` files have byte strings.
pub fn strings(data: &[u8], old: bool) -> Vec<(String, &[u8])> {
    let mut out = Vec::new();
    if old {
        // Starts with its whole size.
        let end = usize::from(u16_at(data, 0).unwrap_or(0)).min(data.len());
        let mut at = 2;
        while at < end {
            let length = usize::from(data[at]);
            let text = part(data, at + 1, length);
            out.push((text.iter().map(|b| char::from(*b)).collect(), &[][..]));
            at += 1 + length;
        }
        return out;
    }
    let wide = u16_at(data, 0) == Some(0xffff);
    let mut at = if wide { 2 } else { 0 };
    let count = u16_at(data, at).unwrap_or(0);
    let extra = usize::from(u16_at(data, at + 2).unwrap_or(0));
    at += 4;
    for _ in 0..count {
        let (length, size) = if wide {
            let Some(length) = u16_at(data, at) else {
                break;
            };
            at += 2;
            (usize::from(length), usize::from(length) * 2)
        } else {
            let Some(length) = u8_at(data, at) else { break };
            at += 1;
            (usize::from(length), usize::from(length))
        };
        let text = if wide {
            wide_text(data, at, length)
        } else {
            let text = part(data, at, length);
            text.iter().map(|b| char::from(*b)).collect()
        };
        out.push((text, part(data, at + size, extra)));
        at += size + extra;
    }
    out
}
