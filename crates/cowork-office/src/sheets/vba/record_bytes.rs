//! LSet between records of different types, which copies the bytes of one into the other.

use std::rc::Rc;

use super::byte_text::{decode, to_bytes};
use super::fault::{Fault, Res};
use super::value::{Array, Record, Type, Value, check_memory};

/// Adds the bytes of a value of a type that always has the same size. Numbers start at a place that
/// their size divides, as they do in memory.
fn write(value: &Value, out: &mut Vec<u8>) -> Res<()> {
    let mut put = |bytes: &[u8]| {
        out.resize(out.len().next_multiple_of(bytes.len()), 0);
        out.extend_from_slice(bytes);
    };
    match value {
        Value::Bool(v) => put(&(-i16::from(*v)).to_le_bytes()),
        Value::Byte(v) => put(&[*v]),
        Value::Integer(v) => put(&v.to_le_bytes()),
        Value::Long(v) => put(&v.to_le_bytes()),
        Value::LongLong(v) | Value::Currency(v) => put(&v.to_le_bytes()),
        Value::Single(v) => put(&v.to_le_bytes()),
        Value::Double(v) | Value::Date(v) => put(&v.to_le_bytes()),
        Value::Text(_) => to_bytes(value)?.chunks(2).for_each(put),
        Value::Array(array) if array.is_fixed => {
            check_memory(array.values().len() * 8)?;
            array.values().iter().try_for_each(|v| write(v, out))?;
        }
        Value::Record(record) => record.values().iter().try_for_each(|v| write(v, out))?,
        _ => return Err(no_size()),
    }
    Ok(())
}

fn no_size() -> Box<Fault> {
    Fault::with(
        13,
        "LSet needs types whose fields always have the same size.",
    )
}

/// The next bytes, or those that the value has when there are no more.
fn take<const N: usize>(old: [u8; N], bytes: &[u8], at: &mut usize) -> [u8; N] {
    let start = at.next_multiple_of(N);
    *at = start + N;
    std::array::from_fn(|i| bytes.get(start + i).copied().unwrap_or(old[i]))
}

/// The value with the bytes at a place, which goes on.
fn read(value: &Value, bytes: &[u8], at: &mut usize) -> Res {
    Ok(match value {
        Value::Bool(v) => {
            let old = (-i16::from(*v)).to_le_bytes();
            Value::Bool(i16::from_le_bytes(take(old, bytes, at)) != 0)
        }
        Value::Byte(v) => Value::Byte(take([*v], bytes, at)[0]),
        Value::Integer(v) => Value::Integer(i16::from_le_bytes(take(v.to_le_bytes(), bytes, at))),
        Value::Long(v) => Value::Long(i32::from_le_bytes(take(v.to_le_bytes(), bytes, at))),
        Value::LongLong(v) => Value::LongLong(i64::from_le_bytes(take(v.to_le_bytes(), bytes, at))),
        Value::Currency(v) => Value::Currency(i64::from_le_bytes(take(v.to_le_bytes(), bytes, at))),
        Value::Single(v) => Value::Single(f32::from_le_bytes(take(v.to_le_bytes(), bytes, at))),
        Value::Double(v) => Value::Double(f64::from_le_bytes(take(v.to_le_bytes(), bytes, at))),
        Value::Date(v) => Value::Date(f64::from_le_bytes(take(v.to_le_bytes(), bytes, at))),
        Value::Text(_) => {
            let mut new = to_bytes(value)?;
            for pair in new.as_chunks_mut::<2>().0 {
                *pair = take(*pair, bytes, at);
            }
            Value::text(decode(&new))
        }
        Value::Array(array) if array.is_fixed => {
            let mut new = Array::clone(array);
            for place in 0..new.values().len() {
                new.change(place, |v| {
                    *v = read(v, bytes, at)?;
                    Ok(())
                })?;
            }
            Value::Array(Rc::new(new))
        }
        Value::Record(record) => {
            let mut new = Record::clone(record);
            for place in 0..new.values().len() {
                new.change(place, |v| {
                    *v = read(v, bytes, at)?;
                    Ok(())
                })?;
            }
            Value::Record(Rc::new(new))
        }
        _ => return Err(no_size()),
    })
}

/// The record that `LSet target = source` gives.
pub fn overlay(target: &Rc<Record>, source: &Rc<Record>) -> Res {
    let has_texts = |r: &Record| r.kind.fields.iter().any(|f| f.1 == Type::String);
    if has_texts(target) || has_texts(source) {
        return Err(no_size());
    }
    let mut bytes = Vec::new();
    write(&Value::Record(source.clone()), &mut bytes)?;
    read(&Value::Record(target.clone()), &bytes, &mut 0)
}
