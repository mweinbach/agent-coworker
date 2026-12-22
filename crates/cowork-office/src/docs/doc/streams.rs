//! The streams inside a compound file, the container of older Office files.
//!
//! The `cfb` crate refuses files whose small-stream table is wrong, even when nothing uses it. The
//! ones that macOS writes are like that, so this reader takes what it can find instead.

use std::collections::{HashMap, HashSet};

use super::bytes::{part, u8_at, u16_at, u32_at, wide_text};

pub const OLE: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
/// Largest stream that is read.
const MAX_STREAM: usize = 200 * 1024 * 1024;
/// Numbers from here on stand for the end of a chain and the like.
const LAST_SECTOR: u32 = 0xffff_fff9;
const ENTRY: usize = 128;
const SMALL_SECTOR: usize = 64;

pub struct Streams<'a> {
    bytes: &'a [u8],
    sector: usize,
    /// For each sector, the one that follows it.
    next: Vec<u32>,
    small_next: Vec<u32>,
    /// The stream that all small streams are in.
    small: Vec<u8>,
    small_limit: usize,
    /// First sector and size of the streams that are in no folder.
    entries: HashMap<String, (u32, usize)>,
}

/// The sectors of a chain, which ends when it leaves the table or has come around.
fn chain(next: &[u32], first: u32) -> impl Iterator<Item = usize> {
    let mut at = first;
    let mut left = next.len();
    std::iter::from_fn(move || {
        if at >= LAST_SECTOR || left == 0 {
            return None;
        }
        let here = at as usize;
        at = next.get(here).copied().unwrap_or(LAST_SECTOR);
        left -= 1;
        Some(here)
    })
}

fn numbers(bytes: &[u8]) -> impl Iterator<Item = u32> {
    let numbers = bytes.as_chunks::<4>().0.iter();
    numbers.map(|n| u32::from_le_bytes(*n))
}

impl<'a> Streams<'a> {
    pub fn open(bytes: &'a [u8]) -> Option<Self> {
        if !bytes.starts_with(OLE) {
            return None;
        }
        let sector = match u16_at(bytes, 30)? {
            9 => 512,
            12 => 4096,
            _ => return None,
        };
        let mut out = Self {
            bytes,
            sector,
            next: Vec::new(),
            small_next: Vec::new(),
            small: Vec::new(),
            small_limit: u32_at(bytes, 56)? as usize,
            entries: HashMap::new(),
        };
        // The first places of the table are in the head of the file, more in a chain of their own.
        let mut tables: Vec<u32> = numbers(part(bytes, 76, 436)).collect();
        let mut more = u32_at(bytes, 68)?;
        let sectors = bytes.len() / sector;
        let mut seen = HashSet::new();
        while more < LAST_SECTOR && seen.insert(more) {
            let mut places: Vec<u32> = numbers(out.sector(more as usize)).collect();
            more = places.pop().unwrap_or(LAST_SECTOR);
            tables.extend(places);
        }
        tables.retain(|t| *t < LAST_SECTOR);
        // Files over 7 MB that macOS writes do not say where the rest of the table is. They have it
        // all in one place, so it goes on after the last known sector. It can miss the last sectors
        // of the file, which are read on their own then.
        let count = (u32_at(bytes, 44)? as usize).min(sectors);
        if u32_at(bytes, 72) == Some(0)
            && let (Some(first), Some(last)) = (tables.first().copied(), tables.last().copied())
            && last as usize == first as usize + tables.len() - 1
        {
            tables.extend((first..).take(count).skip(tables.len()));
        }
        for table in tables.into_iter().take(sectors) {
            out.next.extend(numbers(out.sector(table as usize)));
            if out.next.len() >= sectors {
                break;
            }
        }
        out.small_next = numbers(&out.large(u32_at(bytes, 60)?, MAX_STREAM)).collect();
        out.read_folder(u32_at(bytes, 48)?);
        Some(out)
    }

    fn sector(&self, index: usize) -> &'a [u8] {
        part(
            self.bytes,
            (index + 1).saturating_mul(self.sector),
            self.sector,
        )
    }

    fn large(&self, first: u32, size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for sector in chain(&self.next, first) {
            out.extend(self.sector(sector));
            if out.len() >= size.min(MAX_STREAM) {
                break;
            }
        }
        out.truncate(size);
        out
    }

    fn read_folder(&mut self, first: u32) {
        let list = self.large(first, MAX_STREAM);
        let entry = |index: usize| part(&list, index.saturating_mul(ENTRY), ENTRY);
        let place = |entry: &[u8]| Some((u32_at(entry, 116)?, u32_at(entry, 120)? as usize));
        let root = entry(0);
        if let Some((first, size)) = place(root) {
            self.small = self.large(first, size);
        }
        // Entries of a folder are a tree, with links to the left and right.
        let mut left: Vec<u32> = u32_at(root, 76).into_iter().collect();
        let mut seen = HashSet::new();
        while let Some(index) = left.pop() {
            if index >= LAST_SECTOR || !seen.insert(index) {
                continue;
            }
            let entry = entry(index as usize);
            left.extend(u32_at(entry, 68).into_iter().chain(u32_at(entry, 72)));
            let length = usize::from(u16_at(entry, 64).unwrap_or(0)) / 2;
            let name = wide_text(entry, 0, length.saturating_sub(1).min(31));
            if u8_at(entry, 66) == Some(2)
                && let Some(place) = place(entry)
            {
                self.entries.insert(name, place);
            }
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (first, size) = *self.entries.get(name)?;
        if size >= self.small_limit {
            return Some(self.large(first, size));
        }
        let mut out = Vec::new();
        for sector in chain(&self.small_next, first) {
            out.extend(part(&self.small, sector * SMALL_SECTOR, SMALL_SECTOR));
            if out.len() >= size {
                break;
            }
        }
        out.truncate(size);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file over 7 MB the way macOS writes it: the sectors of the table are in a row, the head
    /// does not say where those that it has no room for are, and the last sectors are in no table.
    #[test]
    fn a_large_file_from_a_mac_opens() {
        const DATA: usize = 14_200;
        const TABLES: usize = DATA / 128 + 1;
        let folder = DATA + TABLES;
        let mut bytes = vec![0; (folder + 2) * 512];
        let put = |bytes: &mut [u8], at: usize, value: usize| {
            bytes[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
        };
        bytes[..8].copy_from_slice(OLE);
        bytes[30] = 9;
        put(&mut bytes, 44, TABLES);
        put(&mut bytes, 48, folder.max(TABLES * 128));
        put(&mut bytes, 56, 4096);
        put(&mut bytes, 60, 0xffff_fffe);
        put(&mut bytes, 68, 0xffff_fffe);
        for index in 0..109 {
            put(&mut bytes, 76 + index * 4, DATA + index);
        }
        for sector in 0..TABLES * 128 {
            let next = if sector + 1 < DATA {
                sector + 1
            } else {
                0xffff_fffe
            };
            put(&mut bytes, (DATA + 1) * 512 + sector * 4, next);
            if sector < DATA {
                put(&mut bytes, (sector + 1) * 512, sector);
            }
        }
        let folder = folder.max(TABLES * 128);
        bytes.resize((folder + 2) * 512, 0);
        let root = (folder + 1) * 512;
        put(&mut bytes, root + 76, 1);
        put(&mut bytes, root + 116, 0xffff_fffe);
        let entry = root + ENTRY;
        for (index, unit) in "Text".encode_utf16().enumerate() {
            bytes[entry + index * 2..][..2].copy_from_slice(&unit.to_le_bytes());
        }
        bytes[entry + 64] = 10;
        bytes[entry + 66] = 2;
        put(&mut bytes, entry + 68, 0xffff_ffff);
        put(&mut bytes, entry + 72, 0xffff_ffff);
        put(&mut bytes, entry + 120, DATA * 512);

        let text = Streams::open(&bytes).unwrap().read("Text").unwrap();
        assert_eq!(text.len(), DATA * 512);
        let last = u32_at(&text, (DATA - 1) * 512);
        assert_eq!(last, Some(DATA as u32 - 1));
    }
}
