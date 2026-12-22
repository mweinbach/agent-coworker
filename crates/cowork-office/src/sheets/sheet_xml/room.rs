//! Keeps the memory of a change low that goes through a whole sheet.
//!
//! A block that is taken apart takes many times the memory of its text. Changes mostly go from the
//! top to the bottom, so only the last few blocks stay apart, and the others go back to text.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::super::packed::Packed;
use super::super::rows::{self, Rows};
use super::{Block, LARGE_BLOCK_ROWS, Opened, SheetXml, Text};

/// Blocks that are taken apart at a time, at first.
const FEW: usize = if cfg!(test) { 2 } else { 48 };

/// A block's rows, while they are taken apart.
#[derive(Debug, Default)]
pub struct Slot {
    opened: Mutex<Option<Arc<Opened>>>,
    /// Whether this happened before.
    again: AtomicBool,
}

impl Clone for Slot {
    fn clone(&self) -> Self {
        Self {
            opened: Mutex::new(self.get()),
            again: AtomicBool::new(self.again.load(Ordering::Relaxed)),
        }
    }
}

impl Slot {
    pub fn get(&self) -> Option<Arc<Opened>> {
        self.opened.lock().expect("nothing panics here").clone()
    }

    fn is_empty(&self) -> bool {
        self.opened.lock().expect("nothing panics here").is_none()
    }

    pub fn get_or_set(&self, open: impl FnOnce() -> Opened) -> Arc<Opened> {
        if let Some(opened) = self.get() {
            return opened;
        }
        let opened = Arc::new(open());
        *self.opened.lock().expect("nothing panics here") = Some(opened.clone());
        opened
    }

    pub fn get_mut(&mut self) -> Option<&mut Opened> {
        let opened = self.opened.get_mut().expect("nothing panics here");
        opened.as_mut().map(Arc::make_mut)
    }

    pub fn set(&mut self, opened: Opened) {
        *self.opened.get_mut().expect("nothing panics here") = Some(Arc::new(opened));
    }

    pub fn take(&mut self) -> Option<Opened> {
        let opened = self.opened.get_mut().expect("nothing panics here").take();
        opened.map(Arc::unwrap_or_clone)
    }

    pub fn clear(&self) {
        *self.opened.lock().expect("nothing panics here") = None;
    }
}

/// How many blocks may be taken apart. A change that jumps back and forth gets more, since taking
/// them apart again and again would take too long.
#[derive(Debug)]
pub struct Room {
    limit: AtomicUsize,
    opened: AtomicUsize,
    again: AtomicUsize,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            limit: AtomicUsize::new(FEW),
            opened: AtomicUsize::new(0),
            again: AtomicUsize::new(0),
        }
    }
}

impl Clone for Room {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Room {
    /// Counts a block that will be taken apart.
    fn enter(&self, slot: &Slot) {
        if slot.again.swap(true, Ordering::Relaxed) {
            self.again.fetch_add(1, Ordering::Relaxed);
        }
        self.opened.fetch_add(1, Ordering::Relaxed);
    }

    fn is_full(&self) -> bool {
        self.opened.load(Ordering::Relaxed) > self.limit.load(Ordering::Relaxed)
    }

    /// Starts to count again, with `left` blocks that are still taken apart.
    fn empty(&self, left: usize) {
        self.opened.store(left, Ordering::Relaxed);
        let limit = self.limit.load(Ordering::Relaxed);
        if self.again.swap(0, Ordering::Relaxed) > limit / 2 {
            self.limit.store(limit * 2, Ordering::Relaxed);
        }
    }
}

impl Text {
    pub fn draft(text: &str) -> Self {
        Self::Draft(Arc::new(Packed::quick(text.as_bytes())))
    }
}

impl Block {
    /// Compresses the text, which has to be what goes into the file.
    pub fn pack(&mut self) -> Result<Arc<Packed>, String> {
        if let Text::Packed(packed) = &self.text {
            return Ok(packed.clone());
        }
        let packed = Arc::new(self.text.with(|text| Packed::new(text.as_bytes())));
        self.text = Text::Packed(packed.clone());
        Ok(packed)
    }

    /// Turns the rows back to text. Rows that cannot be read stay as they are.
    pub fn close(&mut self) {
        if self.is_ahead() {
            let text = self.write();
            if self.failed.get().is_some() {
                return;
            }
            let read = std::mem::take(&mut self.read);
            self.replace(Text::draft(&text));
            self.read = read;
        }
        self.opened.clear();
    }
}

impl SheetXml {
    /// Before a block is taken apart to look at it. Only blocks without changes can make room, and
    /// the others do with the next change.
    pub(super) fn make_room(&self, at: usize) {
        let Some(block) = self.blocks.get(at).filter(|b| b.opened.is_empty()) else {
            return;
        };
        self.room.enter(&block.opened);
        if self.room.is_full() {
            let (edited, others): (Vec<_>, Vec<_>) = self.blocks.iter().partition(|b| b.edited);
            others.iter().for_each(|b| b.opened.clear());
            if edited.len() < FEW / 2 {
                self.room.empty(edited.len() + 1);
            }
        }
    }

    /// Before a block is taken apart to change it.
    pub(super) fn make_room_mut(&mut self, at: usize) {
        let Some(block) = self.blocks.get(at) else {
            return;
        };
        if block.opened.is_empty() {
            self.room.enter(&block.opened);
        }
        let is_large = |b: &mut Block| {
            let opened = b.opened.get_mut();
            opened.is_some_and(|o| o.rows.len() > 2 * LARGE_BLOCK_ROWS)
        };
        // Rows that are added at the end all go into the last block.
        if self.room.is_full() || self.blocks.last_mut().is_some_and(is_large) {
            self.split_large();
            self.close_blocks();
            self.room.empty(1);
        }
    }

    /// Turns all rows back to text.
    pub(super) fn close_blocks(&mut self) {
        let mut open: Vec<&mut Block> = self
            .blocks
            .iter_mut()
            .filter(|b| b.is_ahead() || !b.opened.is_empty())
            .collect();
        crate::parallel::map_mut(&mut open, |block| block.close());
    }

    /// Gives up its hold on the rows it has read, so that the workbook made of them can change them
    /// without a copy. Returns the places of the blocks and the numbers of their rows.
    pub fn lend_rows(&mut self) -> Vec<(usize, u64)> {
        let blocks = self.blocks.iter_mut().enumerate();
        let lent = blocks.filter_map(|(at, block)| {
            // Rows of another state of the file would be copied anyway.
            let read = Arc::get_mut(block.read.get_mut()?)?;
            Some((at, read.lend()?.id()))
        });
        lent.collect()
    }

    /// Takes back the rows that are still the same. The others are read again from the text.
    pub fn take_back(&mut self, lent: Vec<(usize, u64)>, rows: &Rows) {
        let known: HashMap<u64, &Arc<rows::Block>> =
            rows.blocks().iter().map(|b| (b.id(), b)).collect();
        for (at, id) in lent {
            let block = &mut self.blocks[at];
            let read = block.read.get_mut().and_then(Arc::get_mut);
            match (read, known.get(&id)) {
                (Some(read), Some(rows)) => read.take_back(Arc::clone(rows)),
                _ => block.read = OnceLock::new(),
            }
        }
    }

    /// Forgets the text of a sheet whose rows are all read, because it can be loaded from the file
    /// again. False for a sheet with text that is not simply a piece of its part.
    pub fn forget_text(&mut self) -> bool {
        let is_piece = |b: &Block| {
            matches!(b.text, Text::Plain(..)) && !b.is_ahead() && b.read.get().is_some()
        };
        if !self.blocks.iter().all(is_piece) {
            return false;
        }
        for block in &mut self.blocks {
            if let Text::Plain(_, range) = &block.text {
                block.text = Text::Stored(range.clone());
            }
            block.opened.clear();
        }
        true
    }

    pub fn needs_text(&self) -> bool {
        let mut blocks = self.blocks.iter();
        blocks.any(|b| matches!(b.text, Text::Stored(_)))
    }

    /// Gives a sheet its text again, which has to be that of the same part.
    pub fn load_text(&mut self, text: &str) -> Result<(), String> {
        let loaded = crate::parallel::map_mut(&mut self.blocks, |block| {
            if let Text::Stored(range) = &block.text {
                let own = text.get(range.clone());
                let own = own.ok_or("The file is not the one that was opened.")?;
                block.text = Text::Packed(Arc::new(Packed::new(own.as_bytes())));
            }
            Ok(())
        });
        loaded.into_iter().collect()
    }
}
