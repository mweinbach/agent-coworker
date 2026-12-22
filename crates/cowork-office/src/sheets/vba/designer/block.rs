//! The pieces that every control is saved with: a block of values, texts, pictures, and fonts.
//!
//! A block starts with a version, its size, and a mask that tells which values follow. Values of up
//! to four bytes come first, each at a multiple of its own size. Longer ones come after them, each
//! at a multiple of four.

use encoding_rs::Encoding;

use super::model::{Font, OleColor, Picture, TextAlign};

pub(super) type Result<T> = std::result::Result<T, &'static str>;

pub(super) const DAMAGED: &str = "The form is damaged and cannot be read.";
/// Versions of the blocks.
pub(super) const CONTROL: u16 = 0x0200;
pub(super) const FORM: u16 = 0x0400;
pub(super) const SITE: u16 = 0x0000;
pub(super) const PICTURE_ID: [u8; 16] =
    *b"\x04\x52\xE3\x0B\x91\x8F\xCE\x11\x9D\xE3\0\xAA\0\x4B\xB8\x51";
pub(super) const FONT_ID: [u8; 16] =
    *b"\x03\x52\xE3\x0B\x91\x8F\xCE\x11\x9D\xE3\0\xAA\0\x4B\xB8\x51";
const TEXT_FONT_ID: [u8; 16] = *b"\x20\x09\xC2\xAF\x4E\xDA\xCE\x11\xB9\x43\0\xAA\0\x68\x87\xB4";
pub(super) const PICTURE_MARK: u32 = 0x746C;
/// A text has this bit when it is saved with one byte for each letter.
pub(super) const ONE_BYTE: u32 = 0x8000_0000;
/// Nothing on a screen is larger or further away, in points.
pub(super) const MAX_POINTS: f32 = 20_000.0;
const MAX_FONT_SIZE: f32 = 1638.0;

/// Hundredths of a millimeter to points.
pub(super) fn points(hundredths: i32) -> f32 {
    let points = f64::from(hundredths) * 72.0 / 2540.0;
    (points as f32).clamp(-MAX_POINTS, MAX_POINTS)
}

/// The width and height of something, which are never less than nothing.
pub(super) fn size((width, height): (i32, i32)) -> (f32, f32) {
    (points(width.max(0)), points(height.max(0)))
}

/// Bytes that are read from front to back.
#[derive(Clone, Copy)]
pub(super) struct Bytes<'a>(pub &'a [u8]);

impl<'a> Bytes<'a> {
    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or(DAMAGED)?;
        self.0 = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (taken, rest) = self.0.split_first_chunk().ok_or(DAMAGED)?;
        self.0 = rest;
        Ok(*taken)
    }

    pub fn byte(&mut self) -> Result<u8> {
        self.array().map(|[byte]| byte)
    }

    pub fn short(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn long(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }
}

/// The values of one block. They must be asked for in the order of the file.
pub(super) struct Block<'a> {
    bytes: &'a [u8],
    at: usize,
    mask: u64,
}

impl<'a> Block<'a> {
    /// Takes a block out of a stream. The mask has four or eight bytes.
    pub fn open(from: &mut Bytes<'a>, version: u16, mask_size: usize) -> Result<Self> {
        let all = from.0;
        if from.short()? != version {
            return Err(DAMAGED);
        }
        let size = usize::from(from.short()?);
        let mask = from.take(size)?.get(..mask_size).ok_or(DAMAGED)?;
        let mask = mask.iter().rev().fold(0, |m, b| m << 8 | u64::from(*b));
        Ok(Self {
            bytes: &all[..4 + size],
            at: 4 + mask_size,
            mask,
        })
    }

    pub fn has(&self, bit: u32) -> bool {
        self.mask >> bit & 1 == 1
    }

    /// The next bytes, from a multiple of `step` on.
    pub fn take(&mut self, count: usize, step: usize) -> Result<&'a [u8]> {
        let start = self.at.next_multiple_of(step);
        let end = start.checked_add(count).ok_or(DAMAGED)?;
        let taken = self.bytes.get(start..end).ok_or(DAMAGED)?;
        self.at = end;
        Ok(taken)
    }

    pub fn byte(&mut self, bit: u32) -> Result<Option<u8>> {
        if !self.has(bit) {
            return Ok(None);
        }
        Ok(Some(self.take(1, 1)?[0]))
    }

    pub fn short(&mut self, bit: u32) -> Result<Option<u16>> {
        if !self.has(bit) {
            return Ok(None);
        }
        Bytes(self.take(2, 2)?).short().map(Some)
    }

    pub fn long(&mut self, bit: u32) -> Result<Option<u32>> {
        if !self.has(bit) {
            return Ok(None);
        }
        Bytes(self.take(4, 4)?).long().map(Some)
    }

    /// Two numbers: a size or a place.
    pub fn pair(&mut self, bit: u32) -> Result<Option<(i32, i32)>> {
        if !self.has(bit) {
            return Ok(None);
        }
        let mut bytes = Bytes(self.take(8, 4)?);
        Ok(Some((bytes.long()? as i32, bytes.long()? as i32)))
    }

    /// A text whose length was among the short values.
    pub fn text(&mut self, length: Option<u32>) -> Result<String> {
        let Some(length) = length else {
            return Ok(String::new());
        };
        let bytes = self.take((length & !ONE_BYTE) as usize, 4)?;
        Ok(decode(bytes, length & ONE_BYTE != 0))
    }

    /// Texts in a row, each with its own length. `size` is how many bytes they have together.
    pub fn texts(&mut self, size: Option<u32>) -> Result<Vec<String>> {
        let mut bytes = Bytes(self.take(size.unwrap_or(0) as usize, 4)?);
        let mut texts = Vec::new();
        while !bytes.0.is_empty() {
            // The length counts letters here, not bytes.
            let length = bytes.long()?;
            let is_short = length & ONE_BYTE != 0;
            let length = (length & !ONE_BYTE) as usize * if is_short { 1 } else { 2 };
            texts.push(decode(bytes.take(length)?, is_short));
            let padding = length.next_multiple_of(4) - length;
            bytes.take(padding.min(bytes.0.len()))?;
        }
        Ok(texts)
    }
}

/// The text of UTF-16 letters, or of their lower bytes when all the upper ones are zero.
fn decode(bytes: &[u8], is_one_byte: bool) -> String {
    if is_one_byte {
        return bytes.iter().map(|b| char::from(*b)).collect();
    }
    let letters = bytes
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair));
    char::decode_utf16(letters)
        .map(|letter| letter.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

pub(super) fn letter(number: Option<u16>) -> Option<char> {
    number
        .filter(|n| *n != 0)
        .and_then(|n| char::from_u32(n.into()))
}

/// Puts a color in place of the default, when the file has one that means something.
pub(super) fn set_color(color: &mut OleColor, number: Option<u32>) {
    if let Some(found) = number.and_then(OleColor::from_ole) {
        *color = found;
    }
}

/// Replaces the default with a value of the file. A number that means nothing is left out.
pub(super) fn set<T>(target: &mut T, number: Option<impl Into<i64>>, from: fn(i32) -> Option<T>) {
    let number = number.and_then(|n| i32::try_from(n.into()).ok());
    if let Some(value) = number.and_then(from) {
        *target = value;
    }
}

pub(super) fn picture(from: &mut Bytes) -> Result<Option<Picture>> {
    if from.take(16)? != PICTURE_ID || from.long()? != PICTURE_MARK {
        return Err(DAMAGED);
    }
    let size = from.long()? as usize;
    let bytes = from.take(size)?;
    Ok((!bytes.is_empty()).then(|| Picture::new(bytes)))
}

/// The font of a form, which is saved in one of two ways.
pub(super) fn form_font(from: &mut Bytes, encoding: &'static Encoding) -> Result<Font> {
    let kind = from.take(16)?;
    if kind == TEXT_FONT_ID {
        return Ok(text_font(from)?.0);
    }
    if kind != FONT_ID || from.byte()? != 1 {
        return Err(DAMAGED);
    }
    let char_set = from.short()? as u8;
    let flags = from.byte()?;
    let weight = from.short()?;
    let size = from.long()? as f32 / 10_000.0;
    let length = from.byte()?;
    let name = encoding
        .decode_without_bom_handling(from.take(length.into())?)
        .0
        .into_owned();
    Ok(font(name, size, weight, flags.into(), char_set))
}

/// The font and the side of the text of a control.
pub(super) fn text_font(from: &mut Bytes) -> Result<(Font, TextAlign)> {
    let usual = Font::default();
    let mut block = Block::open(from, CONTROL, 4)?;
    let name = block.long(0)?;
    let flags = block.long(1)?.unwrap_or(0);
    let twips = block.long(2)?;
    let char_set = block.byte(4)?.unwrap_or(usual.char_set);
    block.byte(5)?;
    let align = match block.byte(6)? {
        Some(2) => TextAlign::Right,
        Some(3) => TextAlign::Center,
        _ => TextAlign::Left,
    };
    let weight = block.short(7)?.unwrap_or(usual.weight);
    let name = match name {
        Some(_) => block.text(name)?,
        None => usual.name,
    };
    let size = twips.map_or(usual.size, |twips| twips as f32 / 20.0);
    Ok((font(name, size, weight, flags, char_set), align))
}

fn font(name: String, size: f32, weight: u16, flags: u32, char_set: u8) -> Font {
    let is_bold = flags & 1 != 0;
    Font {
        name,
        size: size.clamp(1.0, MAX_FONT_SIZE),
        // 0 leaves the choice to the app.
        weight: match weight {
            _ if is_bold => weight.clamp(700, 1000),
            0 => 400,
            _ => weight.min(1000),
        },
        is_italic: flags & 2 != 0,
        is_underlined: flags & 4 != 0,
        is_struck: flags & 8 != 0,
        char_set,
    }
}
