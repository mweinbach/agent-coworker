//! Reads the numbers and text of a record, which can end early in a damaged file.

/// What is left of a record. Every read takes its part off the front, or fails.
#[derive(Debug, Clone, Copy, Default)]
pub struct Bytes<'a>(pub &'a [u8]);

impl<'a> Bytes<'a> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (own, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(own)
    }

    pub fn skip(&mut self, count: usize) -> Option<()> {
        self.take(count).map(|_| ())
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (own, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*own)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|b| b[0])
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn i16(&mut self) -> Option<i16> {
        self.array().map(i16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_le_bytes)
    }

    pub fn f64(&mut self) -> Option<f64> {
        self.array().map(f64::from_le_bytes)
    }

    /// A count or a size, as an index.
    pub fn len16(&mut self) -> Option<usize> {
        self.u16().map(usize::from)
    }

    pub fn len32(&mut self) -> Option<usize> {
        self.u32().map(|n| n as usize)
    }

    /// Text with this many characters of two bytes.
    pub fn wide(&mut self, count: usize) -> Option<String> {
        let units = self.take(count.checked_mul(2)?)?;
        let (units, _) = units.as_chunks();
        let units = units.iter().map(|c| u16::from_le_bytes(*c));
        Some(
            char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect(),
        )
    }

    /// Text with this many characters of one byte, the first 256 of Unicode.
    pub fn narrow(&mut self, count: usize) -> Option<String> {
        Some(self.take(count)?.iter().map(|b| char::from(*b)).collect())
    }

    /// The text of an .xls: a flag for wide characters, and then the characters.
    pub fn text(&mut self, count: usize) -> Option<String> {
        match self.u8()? & 1 {
            0 => self.narrow(count),
            _ => self.wide(count),
        }
    }

    /// The text of an .xls with its length in front.
    pub fn long_text(&mut self) -> Option<String> {
        let count = self.len16()?;
        self.text(count)
    }
}

/// A number in four bytes: a whole one or the first half of a longer one, maybe times a hundred.
pub fn packed_number(raw: u32) -> f64 {
    let value = if raw & 2 != 0 {
        f64::from(raw.cast_signed() >> 2)
    } else {
        f64::from_bits(u64::from(raw & !3) << 32)
    };
    if raw & 1 != 0 { value / 100.0 } else { value }
}

/// Which error a code stands for.
pub fn error_name(code: u8) -> &'static str {
    match code {
        0x00 => "#NULL!",
        0x07 => "#DIV/0!",
        0x17 => "#REF!",
        0x1D => "#NAME?",
        0x24 => "#NUM!",
        0x2A => "#N/A",
        0x2B => "#GETTING_DATA",
        0x2C => "#SPILL!",
        0x31 => "#CALC!",
        _ => "#VALUE!",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_past_the_end_fails_and_takes_nothing() {
        let mut bytes = Bytes(&[1, 0, 2]);
        assert_eq!(bytes.u16(), Some(1));
        assert_eq!(bytes.u16(), None);
        assert_eq!(bytes.wide(usize::MAX), None);
        assert_eq!(bytes.u8(), Some(2));
        assert!(bytes.is_empty());
        assert_eq!(Bytes(&[1, 0xE9, 0]).text(1).as_deref(), Some("é"));
        assert_eq!(
            Bytes(&[2, 0, 0, b'a', b'b']).long_text().as_deref(),
            Some("ab")
        );
    }

    #[test]
    fn packed_numbers_have_four_forms() {
        for (raw, value) in [
            (0x3FF0_0000, 1.0),
            (0x3FF0_0001, 0.01),
            (12_345 << 2 | 2, 12_345.0),
            (12_345 << 2 | 3, 123.45),
            ((-5i32 << 2 | 2).cast_unsigned(), -5.0),
        ] {
            assert_eq!(packed_number(raw), value);
        }
    }
}
