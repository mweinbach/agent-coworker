//! The rows of a sheet, in blocks that copies of a workbook share.
//!
//! A sheet can have a million rows. Copying a workbook copies only pointers to its blocks, and a
//! change copies only the block it is in, so earlier states cost little to keep.

use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use super::formula::BlockUses;
use super::model::{Area, Cell, Row};

/// Rows in one block, unless a reader made it.
const BLOCK_ROWS: usize = 512;

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Default)]
pub struct Block {
    /// Another number whenever the cells change. Moving all of them does not count.
    id: u64,
    /// Sorted by row, never empty.
    rows: Vec<(u32, Row)>,
    facts: OnceLock<Facts>,
    uses: OnceLock<BlockUses>,
}

/// What is asked about whole sheets again and again.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub used: Option<Area>,
    pub stored: Option<Area>,
    pub cells: usize,
    pub has_formulas: bool,
    pub has_errors: bool,
}

impl Block {
    /// None when there are no rows.
    pub fn new(rows: Vec<(u32, Row)>) -> Option<Self> {
        debug_assert!(rows.is_sorted_by(|a, b| a.0 < b.0));
        (!rows.is_empty()).then(|| Self {
            id: next_id(),
            rows,
            ..Self::default()
        })
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The same cells further down, or up.
    pub fn moved(&self, by: i64) -> Self {
        let place = |row: u32| (i64::from(row) + by) as u32;
        let rows = self.rows.iter();
        Self {
            id: self.id,
            rows: rows.map(|(r, row)| (place(*r), row.clone())).collect(),
            ..Self::default()
        }
    }

    pub fn rows(&self) -> &[(u32, Row)] {
        &self.rows
    }

    pub fn first(&self) -> u32 {
        self.rows[0].0
    }

    pub fn last(&self) -> u32 {
        self.rows[self.rows.len() - 1].0
    }

    pub fn facts(&self) -> &Facts {
        self.facts.get_or_init(|| {
            let mut facts = Facts::default();
            for (row, data) in &self.rows {
                facts.cells += data.cells.len();
                let grow = |area: &mut Option<Area>, col: u32| {
                    let cell = Area::cell(*row, col);
                    *area = Some(area.map_or(cell, |a| a.union(cell)));
                };
                if let (Some(first), Some(last)) = (data.cells.first(), data.cells.last()) {
                    grow(&mut facts.stored, first.0);
                    grow(&mut facts.stored, last.0);
                }
                let has_content = |c: &&(u32, Cell)| c.1.has_content();
                if let Some(first) = data.cells.iter().find(has_content) {
                    grow(&mut facts.used, first.0);
                }
                if let Some(last) = data.cells.iter().rfind(has_content) {
                    grow(&mut facts.used, last.0);
                }
                for (_, cell) in &data.cells {
                    facts.has_formulas |= cell.formula.is_some();
                    facts.has_errors |= matches!(cell.value, super::model::Value::Error(_));
                }
            }
            facts
        })
    }

    /// What the formulas of the block name, found once by the calculation.
    pub fn uses(&self, find: impl FnOnce(&Self) -> BlockUses) -> &BlockUses {
        self.uses.get_or_init(|| find(self))
    }

    /// The rows, about to change.
    pub fn rows_mut(&mut self) -> &mut Vec<(u32, Row)> {
        self.id = next_id();
        self.facts = OnceLock::new();
        self.uses = OnceLock::new();
        &mut self.rows
    }
}

#[derive(Debug, Clone, Default)]
pub struct Rows {
    /// Sorted, without overlaps.
    blocks: Vec<Arc<Block>>,
}

impl PartialEq for Rows {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl Rows {
    /// The blocks have to be in order.
    pub fn from_blocks(blocks: Vec<Arc<Block>>) -> Self {
        debug_assert!(blocks.is_sorted_by(|a, b| a.last() < b.first()));
        Self { blocks }
    }

    pub fn blocks(&self) -> &[Arc<Block>] {
        &self.blocks
    }

    /// The block a row is in or belongs to. Zero when it comes before all others.
    fn block_of(&self, row: u32) -> usize {
        self.blocks
            .partition_point(|b| b.first() <= row)
            .saturating_sub(1)
    }

    fn find(&self, row: u32) -> Option<(usize, usize)> {
        let block = self.block_of(row);
        let rows = self.blocks.get(block)?.rows();
        let at = rows.binary_search_by_key(&row, |r| r.0).ok()?;
        Some((block, at))
    }

    pub fn len(&self) -> usize {
        self.blocks.iter().map(|b| b.rows.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn cell_count(&self) -> usize {
        self.blocks.iter().map(|b| b.facts().cells).sum()
    }

    pub fn get(&self, row: u32) -> Option<&Row> {
        let (block, at) = self.find(row)?;
        Some(&self.blocks[block].rows[at].1)
    }

    pub fn last(&self) -> Option<(u32, &Row)> {
        let (row, data) = self.blocks.last()?.rows.last()?;
        Some((*row, data))
    }

    /// The row, added when missing.
    pub fn row_mut(&mut self, row: u32) -> &mut Row {
        if self.blocks.last().is_none_or(|b| {
            let is_full = b.rows.len() >= BLOCK_ROWS;
            is_full && b.last() < row
        }) {
            let block = Block::new(vec![(row, Row::default())]);
            self.blocks.extend(block.map(Arc::new));
        }
        let mut block = self.block_of(row);
        let found = self.blocks[block].rows.binary_search_by_key(&row, |r| r.0);
        let mut at = found.unwrap_or_else(|at| at);
        if found.is_err() {
            let rows = Arc::make_mut(&mut self.blocks[block]).rows_mut();
            rows.insert(at, (row, Row::default()));
            if rows.len() > 2 * BLOCK_ROWS {
                let half = rows.len() / 2;
                let rest = Block::new(rows.split_off(half));
                self.blocks.splice(block + 1..block + 1, rest.map(Arc::new));
                if at >= half {
                    (block, at) = (block + 1, at - half);
                }
            }
        }
        &mut Arc::make_mut(&mut self.blocks[block]).rows_mut()[at].1
    }

    pub fn insert(&mut self, row: u32, data: Row) {
        *self.row_mut(row) = data;
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (u32, &Row)> {
        self.blocks
            .iter()
            .flat_map(|b| b.rows.iter().map(|(row, data)| (*row, data)))
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Row> {
        self.iter().map(|r| r.1)
    }

    fn blocks_in(&self, range: &RangeInclusive<u32>) -> std::ops::Range<usize> {
        let start = self.blocks.partition_point(|b| b.last() < *range.start());
        let end = self.blocks.partition_point(|b| b.first() <= *range.end());
        start..end.max(start)
    }

    pub fn range(
        &self,
        range: RangeInclusive<u32>,
    ) -> impl DoubleEndedIterator<Item = (u32, &Row)> {
        self.blocks[self.blocks_in(&range)]
            .iter()
            .flat_map(move |b| {
                let start = b.rows.partition_point(|r| r.0 < *range.start());
                let end = b.rows.partition_point(|r| r.0 <= *range.end());
                b.rows[start..end.max(start)]
                    .iter()
                    .map(|(row, data)| (*row, data))
            })
    }

    /// Rows about to change. Copies the blocks they are in when something else uses those too.
    pub fn range_mut(
        &mut self,
        range: RangeInclusive<u32>,
    ) -> impl Iterator<Item = (u32, &mut Row)> {
        let blocks = self.blocks_in(&range);
        self.blocks[blocks].iter_mut().flat_map(move |b| {
            let rows = Arc::make_mut(b).rows_mut();
            let start = rows.partition_point(|r| r.0 < *range.start());
            let end = rows.partition_point(|r| r.0 <= *range.end());
            rows[start..end.max(start)]
                .iter_mut()
                .map(|(row, data)| (*row, data))
        })
    }

    /// Takes out the given row and all rows below it.
    pub fn split_off(&mut self, row: u32) -> Vec<(u32, Row)> {
        let at = self.blocks.partition_point(|b| b.last() < row);
        let mut below = Vec::new();
        for block in self.blocks.split_off(at) {
            let mut block = Arc::unwrap_or_clone(block);
            let start = block.rows.partition_point(|r| r.0 < row);
            below.extend(block.rows_mut().drain(start..));
            if !block.rows.is_empty() {
                self.blocks.push(Arc::new(block));
            }
        }
        below
    }

    /// Changes the formulas for which `change` gives a new one. Blocks without such formulas stay
    /// shared.
    pub fn change_formulas(&mut self, change: impl Fn(&str) -> Option<String>) {
        for block in &mut self.blocks {
            if !block.facts().has_formulas {
                continue;
            }
            let mut changed = Vec::new();
            for (row, (_, data)) in block.rows.iter().enumerate() {
                for (at, (_, cell)) in data.cells.iter().enumerate() {
                    if let Some(new) = cell.formula.as_deref().and_then(&change) {
                        changed.push((row, at, new));
                    }
                }
            }
            if !changed.is_empty() {
                let rows = Arc::make_mut(block).rows_mut();
                for (row, at, new) in changed {
                    rows[row].1.cells[at].1.formula = Some(new.into());
                }
            }
        }
    }

    pub fn retain(&mut self, mut keep: impl FnMut(u32, &Row) -> bool) {
        for block in &mut self.blocks {
            let rows = Arc::make_mut(block).rows_mut();
            rows.retain(|(row, data)| keep(*row, data));
        }
        self.blocks.retain(|b| !b.rows.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::sheets::model::Value;

    #[test]
    fn rows_stay_in_order_whatever_the_order_they_come_in() {
        let mut rows = Rows::default();
        let mut known = BTreeMap::new();
        let mut seed = 7u32;
        for i in 0..6000 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let row = if i % 3 == 0 { i } else { seed >> 8 & 0xFFFF };
            rows.row_mut(row).cell_mut(1).value = Value::Number(f64::from(i));
            known.insert(row, f64::from(i));
        }
        let value = |row: &Row| row.cell(1).map(|c| c.value.clone());
        assert_eq!(rows.len(), known.len());
        assert!(rows.iter().map(|r| r.0).eq(known.keys().copied()));
        for range in [0..=0, 10..=2000, 30_000..=70_000, 80_000..=90_000] {
            let found: Vec<_> = rows
                .range(range.clone())
                .map(|r| (r.0, value(r.1)))
                .collect();
            let wanted: Vec<_> = known
                .range(range)
                .map(|r| (*r.0, Some(Value::Number(*r.1))))
                .collect();
            assert_eq!(found, wanted);
        }
        rows.retain(|row, _| row % 2 == 0);
        assert!(rows.iter().all(|r| r.0 % 2 == 0));
        assert!(rows.get(1).is_none());
    }

    #[test]
    fn rows_can_be_split_and_formulas_changed_without_touching_copies() {
        let mut rows = Rows::default();
        for row in 0..2000 {
            rows.row_mut(row).cell_mut(0).value = Value::Number(1.0);
        }
        rows.row_mut(700).cell_mut(1).formula = Some("A1".into());
        let old = rows.clone();
        rows.change_formulas(|f| (f == "A1").then(|| "A2".into()));
        let formula = |rows: &Rows| rows.get(700)?.cell(1)?.formula.clone();
        assert_eq!(formula(&rows).as_deref(), Some("A2"));
        assert_eq!(formula(&old).as_deref(), Some("A1"));
        assert!(Arc::ptr_eq(&rows.blocks()[0], &old.blocks()[0]));
        for at in [1999, 1024, 700, 0] {
            let below = rows.split_off(at);
            assert_eq!(below.first().map(|r| r.0), Some(at));
            assert_eq!(rows.last().map(|r| r.0), at.checked_sub(1));
            assert_eq!(rows.len() as u32, at);
        }
        assert!(rows.is_empty() && old.len() == 2000);
        assert!(rows.split_off(5).is_empty());
    }

    #[test]
    fn a_change_leaves_copies_and_their_blocks_alone() {
        let mut rows = Rows::default();
        for row in 0..5000 {
            rows.row_mut(row).cell_mut(0).value = Value::Number(1.0);
        }
        assert_eq!(
            rows.blocks()[0].facts().used,
            Some(Area::new((0, 0), (511, 0)))
        );
        let old = rows.clone();
        rows.row_mut(3).cell_mut(4).value = Value::Number(2.0);
        assert!(old.get(3).unwrap().cell(4).is_none());
        assert_eq!(
            rows.blocks()[0].facts().used,
            Some(Area::new((0, 0), (511, 4)))
        );
        let shared = |(a, b): (&Arc<Block>, &Arc<Block>)| Arc::ptr_eq(a, b);
        assert!(
            rows.blocks()[1..]
                .iter()
                .zip(&old.blocks()[1..])
                .all(shared)
        );
    }
}
