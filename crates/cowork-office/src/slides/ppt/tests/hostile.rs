//! Damaged files: they may fail to open, but nothing may panic, hang, or grow without end.

use super::*;

/// A small generator, so the same files are tried on every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }
}

#[test]
fn damaged_files_never_panic() {
    let good = everything().write();
    let (mut random, mut opened) = (Random(0x5eed_1234_9876_4321), 0);
    // Where the content is. Damage elsewhere mostly stops the container from opening.
    let start = 512;
    for round in 0..1_500 {
        let mut bytes = good.clone();
        for _ in 0..=round % 12 {
            let at = start + random.below(bytes.len() - start);
            let value = random.next();
            match value % 4 {
                0 => bytes[at] = (value >> 8) as u8,
                1 => bytes[at] = 0xff,
                2 => bytes[at] = bytes[at].wrapping_add(1),
                _ => {
                    let from = start + random.below(bytes.len() - start);
                    let length = random.below(64).min(bytes.len() - at.max(from));
                    bytes.copy_within(from..from + length, at);
                }
            }
        }
        if round % 50 == 0 {
            bytes.truncate(start + random.below(bytes.len() - start));
        }
        if let Ok(made) = convert(&bytes) {
            opened += 1;
            let bytes = made.deck.save().unwrap();
            Deck::open(&bytes).unwrap();
        }
    }
    assert!(opened > 500, "only {opened} files opened");
}

#[test]
fn a_group_inside_itself_a_thousand_times_is_cut_off() {
    let mut inner = Shape::new(1, 0x900, [0, 0, 10, 10]).write();
    for _ in 0..1_000 {
        inner = group(&Shape::new(0, 0x901, [0, 0, 10, 10]).flagged(1), &[inner]);
    }
    convert(&shapes(&[inner]).write()).unwrap();
}

#[test]
fn one_slide_listed_thousands_of_times_is_refused() {
    let full: Vec<Vec<u8>> = (0..400)
        .map(|i| Shape::new(1, 0x900 + i, [0, 0, 10, 10]).write())
        .collect();
    let mut made = shapes(&full);
    let entry = |number: u32| atom(1011, &longs(&[300, 4, 0, number, 0]));
    let entries: Vec<Vec<u8>> = (0..9_000).map(|i| entry(1_000 + i)).collect();
    // The document's own list is the first one, so the slides go there.
    made.slides[0].outline = entries;
    let problem = convert(&made.write()).err().unwrap();
    assert!(problem.contains("too large"), "{problem}");
}
