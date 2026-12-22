//! Cuts drawn text into its words and letters, for effects that move them one after another.

use super::stage::Lines;
use crate::render::text::GlyphRun;
use crate::render::{Op, Rect, bounds};

/// Where a piece of text is in all of its shape's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    /// The number of its first letter and of its word, without spaces.
    pub letter: usize,
    pub word: usize,
    /// Its characters from the first to the last. A new paragraph counts as one.
    pub chars: (usize, usize),
}

/// The spots of all characters of a text, and which of them is each paragraph.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spots {
    paragraphs: Vec<Vec<(char, Spot)>>,
}

impl Spots {
    pub fn of(paragraphs: impl IntoIterator<Item = String>) -> Self {
        let mut next = Spot {
            letter: 0,
            word: 0,
            chars: (0, 0),
        };
        let mut read = |text: String| -> Vec<(char, Spot)> {
            let mut in_word = false;
            let out = text.chars().map(|c| {
                if c.is_whitespace() {
                    next.word += usize::from(in_word);
                    in_word = false;
                } else {
                    in_word = true;
                }
                let own = (c, next);
                next.letter += usize::from(in_word);
                next.chars = (next.chars.0 + 1, next.chars.1 + 1);
                own
            });
            let out = out.collect();
            next.word += usize::from(in_word);
            next.chars = (next.chars.0 + 1, next.chars.1 + 1);
            out
        };
        Self {
            paragraphs: paragraphs.into_iter().map(&mut read).collect(),
        }
    }

    /// The first and last letter or word of some paragraphs, or of all.
    pub fn ends(&self, paragraphs: Option<(usize, usize)>) -> Option<(Spot, Spot)> {
        let own = self.paragraphs.iter().enumerate();
        let own = own.filter(|(n, _)| paragraphs.is_none_or(|(a, b)| (a..=b).contains(n)));
        let mut own = own.flat_map(|(_, p)| p).filter(|(c, _)| !c.is_whitespace());
        let first = own.next()?.1;
        Some((first, own.next_back().map_or(first, |(_, spot)| *spot)))
    }

    pub fn paragraph(&self, number: usize) -> &[(char, Spot)] {
        self.paragraphs.get(number).map_or(&[], Vec::as_slice)
    }
}

/// Some neighbouring letters, with what draws them.
#[derive(Debug, Clone)]
pub struct Bit {
    pub spot: Spot,
    pub ops: Vec<Op>,
    /// The room of the letters on each of their lines.
    cells: Vec<Rect>,
}

impl Bit {
    /// The letters without what is drawn behind or below them.
    pub fn text(&self) -> String {
        let runs = self.ops.iter().filter_map(|op| match op {
            Op::Glyphs(run) => Some(run.text.as_str()),
            _ => None,
        });
        runs.collect()
    }

    fn add(&mut self, other: Self) {
        self.spot.chars.1 = other.spot.chars.1;
        self.ops.extend(other.ops);
        for cell in other.cells {
            match self.cells.last_mut().filter(|last| is_beside(last, &cell)) {
                Some(last) => {
                    let right = (last.x + last.w).max(cell.x + cell.w);
                    last.x = last.x.min(cell.x);
                    last.w = right - last.x;
                }
                None => self.cells.push(cell),
            }
        }
    }
}

/// Whether two cells are next to each other on one line.
fn is_beside(a: &Rect, b: &Rect) -> bool {
    let gap = (b.x - a.x - a.w).max(a.x - b.x - b.w);
    (a.y - b.y).abs() < a.h * 0.5 && gap < a.h * 0.5
}

/// One glyph run as single letters. `source` is what the file says after the letters before.
fn letters(run: &GlyphRun, source: &mut &[(char, Spot)], out: &mut Vec<Bit>) {
    let mut glyphs = run.glyphs.clone();
    glyphs.sort_by_key(|glyph| glyph.text);
    let mut chunks = glyphs.chunk_by(|a, b| a.text == b.text).peekable();
    while let Some(own) = chunks.next() {
        let to = chunks
            .peek()
            .map_or(run.text.len(), |next| next[0].text as usize);
        let text = run.text.get(own[0].text as usize..to);
        let text = text.unwrap_or_default();
        let is_space = text.chars().all(char::is_whitespace);
        let left = own.iter().map(|g| g.x).fold(f32::INFINITY, f32::min);
        let width: f32 = own.iter().map(|g| g.advance).sum();
        let cell = Rect::new(run.x + left, run.y - run.size, width, run.size * 1.4);
        if is_space {
            // A line below the text goes on below its spaces.
            if let Some(last) = out.last_mut().and_then(|bit| bit.cells.last_mut())
                && is_beside(last, &cell)
            {
                let right = (last.x + last.w).max(cell.x + cell.w);
                last.x = last.x.min(cell.x);
                last.w = right - last.x;
            }
            continue;
        }
        // Spaces at the end of a line are in the file, but not drawn.
        let spaces = source.iter().take_while(|(c, _)| c.is_whitespace()).count();
        *source = &source[spaces..];
        let count = text.chars().count().min(source.len());
        let (known, rest) = source.split_at(count);
        *source = rest;
        let last = out.last().map(|bit| bit.spot);
        let Some(mut spot) = known.first().map(|(_, spot)| *spot).or(last) else {
            continue;
        };
        if let Some((_, end)) = known.last() {
            spot.chars.1 = end.chars.1;
        }
        let glyphs = own.iter().map(|glyph| crate::render::text::Glyph {
            text: 0,
            x: glyph.x - left,
            ..*glyph
        });
        out.push(Bit {
            spot,
            ops: vec![Op::Glyphs(GlyphRun {
                glyphs: glyphs.collect(),
                text: text.to_owned(),
                x: run.x + left,
                width,
                ..run.clone()
            })],
            cells: vec![cell],
        });
    }
}

/// Cuts a paragraph wherever `key` changes from one letter to the next. Its bullet goes with the
/// first letter.
pub fn cut<K: PartialEq>(
    ops: &[Op],
    lines: &Lines,
    source: &[(char, Spot)],
    key: impl Fn(&Spot) -> K,
) -> Vec<Bit> {
    let all = ops.get(lines.ops.clone()).unwrap_or_default();
    let (bullet, all) = all.split_at(lines.bullet.min(all.len()));
    let mut source = source;
    let mut singles: Vec<Bit> = Vec::new();
    for op in all {
        if let Op::Glyphs(run) = op {
            letters(run, &mut source, &mut singles);
        }
    }
    let mut out: Vec<Bit> = Vec::new();
    for single in singles {
        match out
            .last_mut()
            .filter(|last| key(&last.spot) == key(&single.spot))
        {
            Some(last) => last.add(single),
            None => out.push(single),
        }
    }
    // Lines and colors behind the text are shared out. Colors come before their letters.
    let mut has_letters = false;
    for op in all {
        match op {
            Op::Glyphs(_) => has_letters = true,
            Op::Link { .. } => {}
            op => {
                let Some(area) = bounds(std::slice::from_ref(op)) else {
                    continue;
                };
                for bit in &mut out {
                    let is_here = |cell: &&Rect| {
                        let middle = area.y + area.h / 2.0;
                        // The room of a line reaches a little over its ends.
                        let over = (cell.x + cell.w).min(area.x + area.w) - cell.x.max(area.x);
                        (cell.y..cell.y + cell.h).contains(&middle)
                            && over > (cell.h * 0.1).min(cell.w.min(area.w) / 2.0)
                    };
                    let Some(cell) = bit.cells.iter().find(is_here) else {
                        continue;
                    };
                    let part = Op::Group {
                        transform: crate::render::Transform::identity(),
                        clip: Rect::new(cell.x, area.y, cell.w, area.h.max(0.1)).to_path(),
                        opacity: 1.0,
                        ops: vec![op.clone()],
                    };
                    let at = if has_letters { bit.ops.len() } else { 0 };
                    bit.ops.insert(at, part);
                }
            }
        }
    }
    if let Some(first) = out.first_mut() {
        first.ops.splice(0..0, bullet.iter().cloned());
    }
    out
}
