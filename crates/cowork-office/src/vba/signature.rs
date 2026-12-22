//! Whether the macros of an older file carry a digital signature.

use std::io::{Cursor, Read as _};

const MAX_BYTES: u64 = 16 << 20;
/// The property that holds the signature.
const SIGNATURE: u32 = 0x18;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}

/// The signature is among the properties of the file rather than in the project.
pub fn is_signed(ole: &[u8]) -> bool {
    let read = || {
        let mut file = cfb::CompoundFile::open(Cursor::new(ole)).ok()?;
        let stream = file.open_stream("/\u{5}DocumentSummaryInformation").ok()?;
        let mut data = Vec::new();
        stream.take(MAX_BYTES).read_to_end(&mut data).ok()?;
        let set = data.get(u32_at(&data, 44)? as usize..)?;
        let count = u32_at(set, 4)?.min(1_000) as usize;
        let at = (0..count).find(|i| u32_at(set, 8 + i * 8) == Some(SIGNATURE))?;
        // The type and size come before the content.
        u32_at(set, u32_at(set, 12 + at * 8)? as usize + 4)
    };
    read().is_some_and(|size| size > 0)
}
