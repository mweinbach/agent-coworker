//! The packing of [MS-OVBA] 2.4.1, which the streams of a VBA project use for text and lists.

use super::{DAMAGED, TOO_LARGE};

/// A packed chunk holds this much at most.
const CHUNK: usize = 4096;
/// How many earlier places with the same three bytes are compared.
const MAX_TRIES: usize = 64;

/// How many bits of a copy are for the distance. It is more the further the chunk has come.
fn distance_bits(done: usize) -> u32 {
    let mut bits = 4;
    while (1usize << bits) < done {
        bits += 1;
    }
    bits
}

/// Unpacks a stream. `left` is how much all streams together may still give.
pub fn unpack(bytes: &[u8], left: &mut usize) -> Result<Vec<u8>, String> {
    let Some((1, mut rest)) = bytes.split_first().map(|(first, rest)| (*first, rest)) else {
        return Err(DAMAGED.into());
    };
    let mut out = Vec::new();
    while let Some((head, tail)) = rest.split_first_chunk::<2>() {
        let head = u16::from_le_bytes(*head);
        if head >> 12 & 7 != 3 {
            break;
        }
        // The size counts from the head on, and the last chunk of a cut file is short.
        let size = (usize::from(head & 0x0FFF) + 1).min(tail.len());
        let (chunk, next) = tail.split_at(size);
        let start = out.len();
        if head >> 15 == 0 {
            out.extend_from_slice(&chunk[..chunk.len().min(CHUNK)]);
        } else {
            unpack_chunk(chunk, &mut out)?;
        }
        *left = left.checked_sub(out.len() - start).ok_or(TOO_LARGE)?;
        rest = next;
    }
    Ok(out)
}

fn unpack_chunk(chunk: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    let start = out.len();
    let mut at = 0;
    while let Some(&flags) = chunk.get(at) {
        at += 1;
        for bit in 0..8 {
            if at >= chunk.len() {
                return Ok(());
            }
            let done = out.len() - start;
            if flags >> bit & 1 == 0 {
                if done >= CHUNK {
                    return Err(DAMAGED.into());
                }
                out.push(chunk[at]);
                at += 1;
                continue;
            }
            let token = chunk.get(at..at + 2).ok_or(DAMAGED)?;
            let token = u16::from_le_bytes([token[0], token[1]]);
            at += 2;
            let bits = distance_bits(done);
            let length = usize::from(token & (0xFFFF >> bits)) + 3;
            let distance = usize::from(token >> (16 - bits)) + 1;
            if distance > done || done + length > CHUNK {
                return Err(DAMAGED.into());
            }
            for _ in 0..length {
                out.push(out[out.len() - distance]);
            }
        }
    }
    Ok(())
}

/// Packs a stream.
pub fn pack(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![1];
    for chunk in bytes.chunks(CHUNK) {
        let packed = pack_chunk(chunk);
        if packed.len() <= CHUNK {
            // The size is of the head and the chunk, less three.
            out.extend((0xB000 | (packed.len() as u16 - 1)).to_le_bytes());
            out.extend(packed);
        } else {
            // One that would grow is stored as it is, and always whole.
            out.extend((0x3000 | (CHUNK as u16 - 1)).to_le_bytes());
            out.extend(chunk);
            out.resize(out.len() + CHUNK - chunk.len(), 0);
        }
    }
    out
}

fn pack_chunk(chunk: &[u8]) -> Vec<u8> {
    const NONE: u16 = u16::MAX;
    let key = |at: usize| {
        let three = &chunk[at..at + 3];
        (usize::from(three[0]) << 6 ^ usize::from(three[1]) << 3 ^ usize::from(three[2])) & 0xFFF
    };
    // The last place with each key, and before each place the one before it.
    let mut last = [NONE; 0x1000];
    let mut before = [NONE; CHUNK];
    let mut out = Vec::with_capacity(chunk.len() / 2);
    let mut at = 0;
    while at < chunk.len() {
        let flags_at = out.len();
        out.push(0);
        for bit in 0..8 {
            if at >= chunk.len() {
                break;
            }
            let bits = distance_bits(at);
            let most = (0xFFFF >> bits) + 3;
            let most = most.min(chunk.len() - at);
            let (mut length, mut distance) = (0, 0);
            if at + 3 <= chunk.len() {
                let mut from = last[key(at)];
                for _ in 0..MAX_TRIES {
                    if from == NONE || length == most {
                        break;
                    }
                    let place = usize::from(from);
                    let own = chunk[at..at + most].iter();
                    let same = own.zip(&chunk[place..]).take_while(|(a, b)| a == b).count();
                    if same > length {
                        (length, distance) = (same, at - place);
                    }
                    from = before[place];
                }
            }
            let step = if length >= 3 {
                out[flags_at] |= 1 << bit;
                let token = (distance - 1) << (16 - bits) | (length - 3);
                out.extend((token as u16).to_le_bytes());
                length
            } else {
                out.push(chunk[at]);
                1
            };
            for place in at..at + step {
                if place + 3 <= chunk.len() {
                    before[place] = last[key(place)];
                    last[key(place)] = place as u16;
                }
            }
            at += step;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(bytes: &[u8]) -> Vec<u8> {
        let packed = pack(bytes);
        let mut left = bytes.len() + CHUNK;
        let mut back = unpack(&packed, &mut left).unwrap();
        // A last chunk that would grow is filled up.
        assert!(back.split_off(bytes.len()).iter().all(|b| *b == 0));
        assert!(back == bytes);
        packed
    }

    /// The examples of the specification.
    #[test]
    fn known_text_is_packed_as_described() {
        let none = b"abcdefghijklmnopqrstuv.";
        let expected = b"\x01\x19\xB0\x00abcdefgh\x00ijklmnop\x00qrstuv.";
        assert_eq!(round_trip(none), expected);
        let normal = b"#aaabcdefaaaaghijaaaaaklaaamnopqaaaaaaaaaaaarstuvwxyzaaa";
        let expected = b"\x01\x2F\xB0\x00#aaabcde\x82f\x00\x70aghij\x01\x38\x08akl\x00\x30mnop\x06q\x02\x70\x04\x10rstuv\x10wxyz\x00\x3C\x00";
        let mut left = CHUNK;
        assert_eq!(unpack(expected, &mut left).unwrap(), normal);
        round_trip(normal);
        let most = [b'a'; 73];
        assert_eq!(round_trip(&most), b"\x01\x03\xB0\x02a\x45\x00");
    }

    #[test]
    fn everything_comes_back() {
        let mut seed = 0x9E37_79B9_u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        assert_eq!(pack(&[]), [1]);
        for size in [1, 2, 3, 4, 3_700, 4_095, 4_096, 4_097, 9_000, 20_000] {
            for letters in [1, 2, 5, 60, 256] {
                let bytes: Vec<u8> = (0..size).map(|_| (random() % letters) as u8).collect();
                round_trip(&bytes);
            }
        }
        let code = "    Cells(row, 1).Value = Cells(row, 2).Value\r\n".repeat(400);
        assert!(round_trip(code.as_bytes()).len() < code.len() / 10);
    }

    #[test]
    fn damaged_streams_never_panic() {
        let packed = pack("Sub Hello()\r\nEnd Sub\r\n".repeat(300).as_bytes());
        let mut seed = 7_u32;
        for _ in 0..3_000 {
            let mut bytes = packed.clone();
            for _ in 0..4 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = (seed >> 8) as usize % bytes.len();
                bytes[at] = seed as u8;
            }
            bytes.truncate((seed >> 4) as usize % (packed.len() * 2));
            let mut left = 1 << 16;
            if let Ok(out) = unpack(&bytes, &mut left) {
                assert_eq!(out.len() + left, 1 << 16);
            }
        }
        let mut left = 100;
        assert_eq!(unpack(&packed, &mut left).unwrap_err(), TOO_LARGE);
    }
}
