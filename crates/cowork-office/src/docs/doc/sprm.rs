//! Property changes: a code and a value each, one after the other.

use super::bytes::{part, u8_at, u16_at};

/// One change of a property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sprm<'a> {
    pub code: u16,
    /// The value, without the size in front of it when it has one.
    pub value: &'a [u8],
}

impl Sprm<'_> {
    pub fn byte(&self) -> u8 {
        u8_at(self.value, 0).unwrap_or(0)
    }

    pub fn on(&self) -> bool {
        self.byte() != 0
    }

    pub fn word(&self) -> u16 {
        u16_at(self.value, 0).unwrap_or_else(|| self.byte().into())
    }

    pub fn number(&self) -> i32 {
        i32::from(self.word().cast_signed())
    }
}

/// The changes in `data`. Stops at the first one that makes no sense.
pub fn read(data: &[u8]) -> impl Iterator<Item = Sprm<'_>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let code = u16_at(data, at)?;
        at += 2;
        let (skip, size) = match code >> 13 {
            0 | 1 => (0, 1),
            2 | 4 | 5 => (0, 2),
            3 => (0, 4),
            7 => (0, 3),
            _ => match code {
                // Table definitions can be longer than a byte can say.
                0xd606 | 0xd608 => (2, usize::from(u16_at(data, at)?).saturating_sub(1)),
                0xc615 if data.get(at) == Some(&255) => {
                    let removed = usize::from(u8_at(data, at + 1)?);
                    let added = usize::from(u8_at(data, at + 2 + removed * 4)?);
                    (1, 2 + removed * 4 + added * 3)
                }
                _ => (1, usize::from(u8_at(data, at)?)),
            },
        };
        let value = part(data, at + skip, size);
        if value.len() < size {
            return None;
        }
        at += skip + size;
        Some(Sprm { code, value })
    })
}

/// The change that a number stands for when a whole piece of text has only one.
pub fn short_code(index: u8) -> Option<u16> {
    Some(match index {
        0x04 => 0x2602,
        0x05 => 0x2461,
        0x07 => 0x2405,
        0x08 => 0x2406,
        0x09 => 0x2407,
        0x0c => 0x260a,
        0x0d => 0x2470,
        0x0e => 0x240c,
        0x18 => 0x2416,
        0x19 => 0x2417,
        0x1d => 0x261b,
        0x25 => 0x2423,
        0x2c => 0x242a,
        0x33 => 0x2431,
        0x41 => 0x0800,
        0x42 => 0x0801,
        0x43 => 0x0802,
        0x47 => 0x0806,
        0x4b => 0x080a,
        0x4d => 0x2a0c,
        0x4e => 0x0858,
        0x53 => 0x2a33,
        0x55 => 0x0835,
        0x56 => 0x0836,
        0x57 => 0x0837,
        0x58 => 0x0838,
        0x59 => 0x0839,
        0x5a => 0x083a,
        0x5b => 0x083b,
        0x5c => 0x083c,
        0x5e => 0x2a3e,
        0x62 => 0x2a42,
        0x68 => 0x2a48,
        0x73 => 0x2a53,
        0x74 => 0x0854,
        0x75 => 0x0855,
        0x76 => 0x0856,
        0x78 => 0x2640,
        _ => return None,
    })
}
