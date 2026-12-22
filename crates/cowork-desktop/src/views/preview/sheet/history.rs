//! Earlier states of the file, for undo.
//!
//! A workbook can have a hundred megabytes, and most changes leave nearly all of it as it is. Large
//! files are kept in pieces that states share. The pieces end where the contents say so, and not at
//! fixed places, so that they are the same again after something in front of them became longer.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use super::select::Cell;

const MAX_STEPS: usize = 100;
/// Memory for all states together. The last one is kept whatever its size.
const MAX_BYTES: usize = 256 * 1024 * 1024;
/// Smaller files are kept in one piece.
const MIN_SPLIT: usize = 1024 * 1024;
const MIN_PIECE: usize = 16 * 1024;
const MAX_PIECE: usize = 256 * 1024;
/// Zero bits that end a piece, for 64 KB on average.
const END: u64 = 0xFFFF << 40;

/// The contents of a file.
#[derive(Clone, Default)]
pub(super) struct Stored(Vec<Arc<[u8]>>);

/// Random numbers for each byte, the same in every run.
const fn mix() -> [u64; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut z = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        table[i] = z ^ (z >> 31);
        i += 1;
    }
    table
}

/// The length of the first piece.
fn cut(bytes: &[u8]) -> usize {
    static MIX: [u64; 256] = mix();
    let mut hash = 0u64;
    let most = bytes.len().min(MAX_PIECE);
    for (i, byte) in bytes[..most].iter().enumerate().skip(MIN_PIECE) {
        hash = (hash << 1).wrapping_add(MIX[usize::from(*byte)]);
        if hash & END == 0 {
            return i + 1;
        }
    }
    most
}

impl Stored {
    /// Keeps a file. Pieces that `near` has too are shared with it.
    pub fn new(bytes: &Arc<[u8]>, near: &Self) -> Self {
        if bytes.len() < MIN_SPLIT {
            return Self(vec![bytes.clone()]);
        }
        let hasher = RandomState::new();
        let known: HashMap<u64, &Arc<[u8]>> =
            near.0.iter().map(|p| (hasher.hash_one(&**p), p)).collect();
        let mut pieces = Vec::new();
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            let (piece, after) = rest.split_at(cut(rest));
            let same = known
                .get(&hasher.hash_one(piece))
                .filter(|p| ****p == *piece);
            pieces.push(match same {
                Some(same) => Arc::clone(same),
                None => piece.into(),
            });
            rest = after;
        }
        Self(pieces)
    }

    pub fn bytes(&self) -> Arc<[u8]> {
        match &*self.0 {
            [whole] => whole.clone(),
            pieces => pieces.concat().into(),
        }
    }
}

/// The file before a change, and what was chosen then.
pub(super) struct Step {
    pub file: Stored,
    pub sheet: String,
    pub anchor: Cell,
    pub head: Cell,
}

pub(super) fn add_step(steps: &mut Vec<Step>, step: Step) {
    steps.push(step);
    let mut seen = HashSet::new();
    let mut used = 0;
    let kept = steps
        .iter()
        .rev()
        .take(MAX_STEPS)
        .take_while(|step| {
            let is_last = used == 0;
            let new = step.file.0.iter().filter(|p| seen.insert(p.as_ptr()));
            used += new.map(|p| p.len()).sum::<usize>();
            is_last || used <= MAX_BYTES
        })
        .count();
    steps.drain(..steps.len() - kept);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random(len: usize) -> Vec<u8> {
        let mut seed = 5u64;
        let next = |_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        };
        (0..len).map(next).collect()
    }

    fn step(file: Stored) -> Step {
        Step {
            file,
            sheet: String::new(),
            anchor: (0, 0),
            head: (0, 0),
        }
    }

    #[test]
    fn states_of_a_large_file_share_what_did_not_change() {
        let first = random(6_000_000);
        let mut second = first.clone();
        second.splice(2_000_000..2_000_010, *b"a longer piece of text");
        let (first, second): (Arc<[u8]>, Arc<[u8]>) = (first.into(), second.into());
        let one = Stored::new(&first, &Stored::default());
        let two = Stored::new(&second, &one);
        assert!(one.bytes() == first && two.bytes() == second);
        assert!(one.0.len() > 40);
        let known: HashSet<_> = one.0.iter().map(|p| p.as_ptr()).collect();
        let new = two.0.iter().filter(|p| !known.contains(&p.as_ptr()));
        assert!(new.map(|p| p.len()).sum::<usize>() <= 2 * MAX_PIECE);
        // Bytes that are all the same never end a piece on their own.
        let flat: Arc<[u8]> = vec![0; 3_000_000].into();
        assert!(Stored::new(&flat, &one).bytes() == flat);
    }

    #[test]
    fn the_last_step_stays_and_old_ones_make_room() {
        let mut steps = Vec::new();
        let huge = |byte: u8| Stored(vec![vec![byte; MAX_BYTES / 2 + 1].into()]);
        add_step(&mut steps, step(huge(1)));
        add_step(&mut steps, step(huge(2)));
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].file.0[0][0], 2);
        add_step(
            &mut steps,
            step(Stored(vec![vec![3; 2 * MAX_BYTES].into()])),
        );
        assert_eq!(steps.len(), 1);
        let small = Stored(vec![vec![4; 10].into()]);
        let mut steps = Vec::new();
        for _ in 0..150 {
            add_step(&mut steps, step(small.clone()));
        }
        assert_eq!(steps.len(), MAX_STEPS);
    }
}
