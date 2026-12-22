//! Text by its bytes, as LeftB, MidB, ChrB, and arrays of bytes see it.
//!
//! VBA keeps text as numbers of two bytes, and lets macros take it apart in the middle of a letter.
//! What is no text after that is kept as bytes until it becomes text again.

use std::rc::Rc;

use super::convert::to_text;
use super::fault::{Fault, Res};
use super::value::{Array, Charge, Dimension, Type, Value, check_memory};

/// Bytes of a text that do not make letters, such as one half of a letter.
#[derive(Debug)]
pub struct Bytes {
    data: Box<[u8]>,
    _charge: Charge,
}

impl std::ops::Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.data
    }
}

/// The text of bytes. Half a letter at the end and what is not a letter get a sign of their own.
pub fn decode(bytes: &[u8]) -> String {
    let units = bytes.chunks(2).map(|pair| match pair {
        [low, high] => u16::from_le_bytes([*low, *high]),
        [low] => u16::from(*low),
        _ => 0,
    });
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// Bytes as a value: a text when they are one.
pub fn from_bytes(bytes: Vec<u8>) -> Res {
    check_memory(bytes.len() * 2)?;
    let (units, half) = bytes.as_chunks();
    let units = units.iter().map(|pair| u16::from_le_bytes(*pair));
    if half.is_empty()
        && let Ok(text) = char::decode_utf16(units).collect::<Result<String, _>>()
    {
        return Ok(Value::text(text));
    }
    Ok(Value::Bytes(Rc::new(Bytes {
        _charge: Charge::new(bytes.len() + 48),
        data: bytes.into(),
    })))
}

/// Whether an array has nothing but bytes, so that it can stand for a text.
pub fn is_byte_array(array: &Array) -> bool {
    array.element == Type::Byte && array.dimensions.len() == 1
}

pub fn of_array(array: &Array) -> Vec<u8> {
    let byte = |v: &Value| match v {
        Value::Byte(v) => *v,
        _ => 0,
    };
    array.values().iter().map(byte).collect()
}

/// The bytes of a value that is used as a text.
pub fn to_bytes(value: &Value) -> Res<Vec<u8>> {
    Ok(match value {
        Value::Bytes(bytes) => bytes.to_vec(),
        Value::Array(array) if is_byte_array(array) => of_array(array),
        value => {
            let text = to_text(value)?;
            check_memory(text.len() * 2)?;
            text.encode_utf16().flat_map(u16::to_le_bytes).collect()
        }
    })
}

/// An array of bytes, as an assignment of a text to one makes it.
pub fn to_array(bytes: &[u8]) -> Res {
    let count = u32::try_from(bytes.len()).map_err(|_| Fault::new(6))?;
    let mut array = Array::list(0, bytes.iter().map(|b| Value::Byte(*b)).collect())?;
    array.dimensions = vec![Dimension { lower: 0, count }];
    array.element = Type::Byte;
    Ok(Value::Array(Rc::new(array)))
}
