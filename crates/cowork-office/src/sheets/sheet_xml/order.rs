//! Puts the rows of an area in another order, for sorting.
//!
//! The rows of a new block can come from anywhere in the sheet. Their text is collected for some
//! blocks at a time, so that a sort of a million rows needs little more memory than its result.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use memchr::memmem;

use super::super::model::{Area, parse_row};
use super::super::read_cells::{Scan, Tags};
use super::{Block, Opened, RawCell, RawRow, SheetXml, Source, Text, read_rows};

/// Text of rows that is collected at a time.
const TEXT_AT_ONCE: usize = if cfg!(test) { 100_000 } else { 64 << 20 };

/// Where the rows of a range go.
pub struct Order {
    top: u32,
    /// The new row of each old one.
    to: Vec<u32>,
}

impl Order {
    /// From the old rows in their new order. They start at `top` and each comes once.
    pub fn new(top: u32, rows: &[u32]) -> Self {
        let mut to = vec![top; rows.len()];
        for (new, old) in (top..).zip(rows) {
            to[(old - top) as usize] = new;
        }
        Self { top, to }
    }

    /// The new row of a row, which is the same outside the range.
    pub fn place(&self, row: u32) -> u32 {
        let at = row.checked_sub(self.top).map(|at| at as usize);
        at.and_then(|at| self.to.get(at)).copied().unwrap_or(row)
    }

    pub fn moves(&self, row: u32) -> bool {
        self.place(row) != row
    }

    /// The rows that go somewhere else, from old to new.
    pub fn moved(&self) -> impl Iterator<Item = (u32, u32)> {
        let rows = (self.top..).zip(self.to.iter().copied());
        rows.filter(|(from, to)| from != to)
    }
}

/// Rows of one block that go to some other blocks.
#[derive(Default)]
struct Taken {
    text: Arc<String>,
    /// The new and the old row, and its text.
    rows: Vec<(u32, u32, Range<usize>)>,
}

impl Block {
    /// The text of the rows that go to a range of rows.
    fn rows_for(&self, area: Area, order: &Order, wanted: &Range<u32>, tags: &Tags) -> Taken {
        let is_wanted = |row: &u32| {
            (area.top..=area.bottom).contains(row)
                && order.moves(*row)
                && wanted.contains(&order.place(*row))
        };
        let mut rows = Vec::new();
        let mut out = String::new();
        self.text.with(|text| {
            let mut take = |row: Option<u32>, range: Range<usize>| {
                if let Some(row) = row.filter(is_wanted) {
                    let start = out.len();
                    out.push_str(&text[range]);
                    rows.push((order.place(row), row, start..out.len()));
                }
            };
            let mut last = (None, 0);
            let open = format!("<{}", tags.row);
            for at in memmem::find_iter(text.as_bytes(), &open) {
                let mut scan = Scan::new(text);
                scan.at = at;
                if !scan.open(&tags.row) {
                    continue;
                }
                let mut row = None;
                scan.attributes(|name, value| {
                    if name == "r" {
                        row = parse_row(value.trim());
                    }
                });
                take(last.0, last.1..at);
                last = (row, at);
            }
            take(last.0, last.1..text.len());
        });
        let text = Arc::new(out);
        Taken { text, rows }
    }

    /// The block with the rows that go to it, which are sorted.
    fn with_rows(
        &self,
        area: Area,
        order: &Order,
        rows: &[(u32, u32, usize, Range<usize>)],
        taken: &[Taken],
        prefix: &str,
        shift: &impl Fn(&str, i64) -> String,
    ) -> Result<Text, String> {
        let mut own = Opened::clone(&*self.look());
        self.check()?;
        for (_, data) in own
            .rows
            .range_mut(area.top..=area.bottom)
            .filter(|(row, _)| order.moves(**row))
        {
            data.cells
                .retain(|col, _| !(area.left..=area.right).contains(col));
        }
        for (to, from, place, range) in rows {
            let text = &taken[*place].text;
            let (read, _) = read_rows(text, range.clone(), usize::MAX)?;
            let source = Opened {
                text: text.clone(),
                rows: read,
            };
            let by = i64::from(*to) - i64::from(*from);
            let mut cells: BTreeMap<u32, RawCell> = BTreeMap::new();
            for data in source.rows.values() {
                for (&col, cell) in data.cells.range(area.left..=area.right) {
                    let changed = source
                        .has_formula(cell)
                        .then(|| source.with_formula((*from, col), cell, |f| Some(shift(f, by))));
                    let cell = changed.flatten().unwrap_or_else(|| match &cell.source {
                        Source::Read(range) => RawCell {
                            source: Source::From(text.clone(), range.clone()),
                            at: cell.at,
                        },
                        _ => cell.clone(),
                    });
                    cells.insert(col, cell);
                }
            }
            if !cells.is_empty() {
                let row = own.rows.entry(*to).or_insert_with(|| RawRow::new(prefix));
                row.cells.append(&mut cells);
            }
        }
        Ok(Text::of(own.write()))
    }
}

impl SheetXml {
    /// Moves the cells of an area to other rows. Formulas are as far from the cells they name as
    /// before: `shift` gets their text and the number of rows they moved.
    pub fn reorder(
        &mut self,
        area: Area,
        order: &Order,
        shift: impl Fn(&str, i64) -> String + Sync,
    ) -> Result<(), String> {
        self.split_large();
        self.close_blocks();
        let tags = Tags::new(self.prefix());
        let prefix = self.prefix().to_owned();
        let all = self.blocks_in(&(area.top..=area.bottom));
        let blocks = &self.blocks[all.clone()];
        blocks.iter().try_for_each(Block::check)?;
        // Rows without a block of their own belong to the one before them.
        let start_of = |at: usize| match blocks.get(at) {
            Some(block) if at > 0 => block.first,
            Some(_) => 0,
            None => u32::MAX,
        };
        let mut new = Vec::with_capacity(blocks.len());
        while new.len() < blocks.len() {
            let start = new.len();
            let mut size = 0;
            let some = blocks[start..].iter().take_while(|block| {
                size += block.text.len();
                size <= TEXT_AT_ONCE
            });
            let end = start + some.count().max(1);
            let wanted = start_of(start)..start_of(end);
            let taken =
                crate::parallel::map(blocks, |block| block.rows_for(area, order, &wanted, &tags));
            let mut rows: Vec<(u32, u32, usize, Range<usize>)> = Vec::new();
            for (place, taken) in taken.iter().enumerate() {
                let own = taken.rows.iter();
                rows.extend(own.map(|(to, from, range)| (*to, *from, place, range.clone())));
            }
            rows.sort_unstable_by_key(|r| r.0);
            let numbers: Vec<usize> = (start..end).collect();
            let built = crate::parallel::map(&numbers, |&at| {
                let from = rows.partition_point(|r| r.0 < start_of(at));
                let to = rows.partition_point(|r| r.0 < start_of(at + 1));
                let block = &blocks[at];
                let text =
                    block.with_rows(area, order, &rows[from..to], &taken, &prefix, &shift)?;
                let mut block = Block::new(block.first, text);
                block.pack()?;
                Ok(block)
            });
            for block in built {
                new.push(block.map_err(|e: String| e)?);
            }
        }
        let mut new = new.into_iter();
        for block in &mut self.blocks[all] {
            let mut built = new.next().expect("one for each");
            // A row can be put in front of the first one.
            built.first = block.first.min(built.first);
            *block = built;
        }
        Ok(())
    }
}
